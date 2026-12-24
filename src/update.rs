//! Finds newer versions of Tern, fetches them when asked to, and lets them take the place of this one.
//!
//! A release announces itself with two files beside its setup (`update/news.rs`), signed with a key of which this
//! program has the public half. Tern looks for them soon after its start and every six hours. What was fetched waits
//! in the folder of the profile, with the announcement beside it, and everything is checked again each time it is
//! used: nothing that somebody else put there is ever started. The setup then does the rest (`install::update`).
//!
//! What people see of it is in `ui/update.rs`.

mod http;
mod news;
#[cfg(test)]
mod tests;

use std::fs::{self, File};
use std::io::{self, Read as _, Seek as _, Write as _};
use std::os::windows::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui::{App, AppContext, AsyncApp, Context, Entity, EventEmitter, Global, Task, WeakEntity};
use sha2::Digest as _;

use self::http::Trouble;
pub use self::news::News;
use crate::install::{self, Kind, VERSION};
use crate::model::now;
use crate::settings::ActiveSettings;

/// The public half of the key that releases are signed with. `setup/src/bin/release.rs` makes the two.
const KEY: &str = include_str!("../setup/update.pub");
const RELEASES: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/releases");

/// When Tern looks for the first time after its start, and how long after that the next times.
const SOON: Duration = Duration::from_secs(20);
const OFTEN: Duration = Duration::from_secs(6 * 60 * 60);
/// Where there was no network yet, as just after signing in, it is worth another try before that.
const AGAIN: Duration = Duration::from_secs(10 * 60);
/// A timer stands still while the computer sleeps, so the clock is looked at more often than anything is due.
const GLANCE: Duration = Duration::from_secs(60);

/// The folder in that of the profile, and the file in it that says why installing did not work.
const FOLDER: &str = "update";
const REPORT: &str = "failed.txt";

// ---- what is known ------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// Nothing newer than this Tern is known.
    Newest,
    Available(News),
    /// With how many bytes have arrived.
    Fetching(News, u64),
    /// It is here, and waits until Tern may close for it.
    Ready(News),
    /// The setup is at work. It asks Tern to quit when everything is in place.
    Installing(News),
    /// What went wrong, as a sentence. The setup may be `here` all the same, and only has to be started again.
    Failed { news: News, here: bool, why: String },
}

/// What can happen to it.
#[derive(Clone, Debug, PartialEq)]
enum Event {
    /// Somebody looked, and this is what is newer than this Tern.
    Looked(Option<News>),
    Fetch,
    Arrived(u64),
    Fetched,
    Stopped,
    Install,
    Failed(String),
    /// What was here is not what it was, and has to be fetched again.
    Spoilt(String),
}

impl State {
    /// What comes of it. Whatever does not fit, such as a piece of a download that was stopped, changes nothing.
    fn after(self, event: Event) -> Self {
        match (self, event) {
            // What has begun is brought to its end first. The next look finds what is newer still.
            (state @ (Self::Fetching(..) | Self::Installing(_)), Event::Looked(_)) => state,
            // A release that was taken back is not offered any more, not even when it is here already.
            (_, Event::Looked(None)) => Self::Newest,
            (Self::Ready(old), Event::Looked(Some(news))) if old == news => Self::Ready(old),
            (Self::Failed { news: old, here: true, why }, Event::Looked(Some(news))) if old == news => Self::Failed { news, here: true, why },
            (_, Event::Looked(Some(news))) => Self::Available(news),
            (Self::Available(news) | Self::Failed { news, .. }, Event::Fetch) => Self::Fetching(news, 0),
            (Self::Fetching(news, _), Event::Arrived(bytes)) => Self::Fetching(news, bytes),
            (Self::Fetching(news, _), Event::Fetched) => Self::Ready(news),
            (Self::Fetching(news, _), Event::Stopped) => Self::Available(news),
            (Self::Fetching(news, _), Event::Failed(why)) => Self::Failed { news, here: false, why },
            (Self::Ready(news) | Self::Failed { news, here: true, .. }, Event::Install) => Self::Installing(news),
            (Self::Installing(news), Event::Failed(why)) => Self::Failed { news, here: true, why },
            (Self::Installing(news), Event::Spoilt(why)) => Self::Failed { news, here: false, why },
            (state, _) => state,
        }
    }
}

// ---- looking and fetching -----------------------------------------------------------------------

/// Asks for a newer version than `than`.
fn look(releases: &str, key: &str, than: &str) -> Result<Option<News>, String> {
    let get = |name: &str, most: u64| {
        let mut out = vec![];
        let answer = http::get(&format!("{releases}/latest/download/{name}"))?;
        answer.take(most).read_to_end(&mut out).map_err(|e| Trouble::of(&e))?;
        Ok(out)
    };
    let both = get(news::FILE, 64 * 1024).and_then(|text| Ok((text, get(news::SIGNATURE, 1024)?)));
    match both {
        Ok((text, signature)) => {
            let news = news::read(&text, &signature, key)?;
            Ok(news::is_newer(&news.version, than).then_some(news))
        }
        // The last release was made before Tern could do this, or nobody may see the page yet.
        Err(Trouble::Missing) => Ok(None),
        Err(trouble) => Err(trouble.to_string()),
    }
}

/// Whether this is the file that was announced, from its first byte to its last.
fn is_right(file: &mut File, news: &News) -> io::Result<bool> {
    if file.metadata()?.len() != news.size {
        return Ok(false);
    }
    file.rewind()?;
    let (mut hash, mut part) = (sha2::Sha256::new(), vec![0; 1 << 20]);
    loop {
        match file.read(&mut part)? {
            0 => return Ok(crate::settings::hex(&hash.finalize()) == news.sha256),
            n => hash.update(&part[..n]),
        }
    }
}

const WRONG: &str = "What arrived is not what was announced, so it was deleted. Try again.";

/// Fetches the setup into `dir`. The announcement goes there last: where it is, all of it is.
fn fetch(releases: &str, news: &News, dir: &Path, stop: &AtomicBool, tell: &dyn Fn(u64)) -> Result<(), String> {
    let failed = |error: io::Error| format!("It could not be saved: {}", install::reason(&error));
    let _ = install::remove_tree(dir);
    fs::create_dir_all(dir).map_err(failed)?;
    // One that was stopped may still be writing its last piece.
    let part = dir.join(format!("{:08x}.part", rand::random::<u32>()));
    let arrived = (|| {
        let mut answer = http::get(&format!("{releases}/download/v{}/{}", news.version, news.file)).map_err(|t| t.to_string())?;
        let mut file = File::options().read(true).write(true).create_new(true).open(&part).map_err(failed)?;
        let (mut here, mut told, mut piece) = (0, 0, vec![0; 64 * 1024]);
        loop {
            let n = answer.read(&mut piece).map_err(|e| Trouble::of(&e).to_string())?;
            here += n as u64;
            if n == 0 || here > news.size || stop.load(Ordering::Relaxed) {
                break;
            }
            file.write_all(&piece[..n]).map_err(failed)?;
            // Often enough for a bar that grows smoothly.
            if here * 200 / news.size > told {
                told = here * 200 / news.size;
                tell(here);
            }
        }
        file.sync_all().map_err(failed)?;
        if here < news.size && !stop.load(Ordering::Relaxed) {
            return Err("The connection was lost. Try again.".into());
        }
        if is_right(&mut file, news).map_err(failed)? { Ok(()) } else { Err(WRONG.to_owned()) }
    })();
    let kept = arrived.and_then(|()| {
        fs::rename(&part, dir.join(&news.file)).map_err(failed)?;
        fs::write(dir.join(news::SIGNATURE), &news.raw[1]).map_err(failed)?;
        fs::write(dir.join(news::FILE), &news.raw[0]).map_err(failed)
    });
    if kept.is_err() {
        let _ = fs::remove_file(&part);
    }
    kept
}

// ---- installing ---------------------------------------------------------------------------------

/// Starts the setup in `dir` for the folder `home` and waits for it. It ends after this Tern has when all is well, so
/// whoever hears the answer hears what went wrong.
///
/// The setup is checked once more, through a handle that lets nobody write to it, rename it or put another one in its
/// place until it runs.
fn hand_over(dir: &Path, news: &News, home: &Path) -> Event {
    use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;
    let setup = dir.join(&news.file);
    let held = File::options().read(true).share_mode(FILE_SHARE_READ.0).open(&setup);
    let right = held.and_then(|mut file| Ok((is_right(&mut file, news)?, file)));
    let held = match right {
        Ok((true, file)) => file,
        Ok((false, _)) => return Event::Spoilt("What was downloaded has changed since, so it was not started. Try again.".into()),
        Err(error) => return Event::Spoilt(format!("What was downloaded cannot be read: {}", install::reason(&error))),
    };
    let report = dir.join(REPORT);
    let _ = fs::remove_file(&report);
    let mut command = install::detached(&setup);
    command.arg("--quiet").arg("--dir").arg(home).arg("--update").arg(&report);
    let mut setup = match command.current_dir(std::env::temp_dir()).spawn() {
        Ok(setup) => setup,
        Err(error) => return Event::Failed(format!("The setup did not start: {}", install::reason(&error))),
    };
    drop(held);
    let code = setup.wait().ok().and_then(|status| status.code());
    let said = fs::read_to_string(&report).unwrap_or_default();
    Event::Failed(match said.trim() {
        "" if code == Some(0) => "It is in place, but this Tern is still running. Quit it, then open it again.".into(),
        "" => format!("The setup ended without saying why ({}). Try again.", code.unwrap_or(-1)),
        said => said.to_owned(),
    })
}

// ---- what an earlier start left -----------------------------------------------------------------

#[derive(Debug, PartialEq)]
enum Left {
    Nothing,
    Ready(News),
    Failed(News, String),
    /// This is the first start of the version that was waiting there.
    Installed(News),
}

/// Looks at what is in the folder, and removes what is of no more use.
fn recall(dir: &Path, key: &str, version: &str) -> Left {
    let read = |name: &str| fs::read(dir.join(name)).unwrap_or_default();
    let news = news::read(&read(news::FILE), &read(news::SIGNATURE), key).ok();
    if let Some(news) = &news
        && news::is_newer(&news.version, version)
        && File::open(dir.join(&news.file)).and_then(|mut f| is_right(&mut f, news)).unwrap_or(false)
    {
        return match fs::read_to_string(dir.join(REPORT)) {
            Ok(why) => Left::Failed(news.clone(), why.trim().to_owned()),
            Err(_) => Left::Ready(news.clone()),
        };
    }
    // This one first, so that nothing is said twice even if the setup, which may not have ended yet, stays.
    let _ = fs::remove_file(dir.join(news::FILE));
    match news {
        Some(news) if news::numbers(&news.version) == news::numbers(version) => Left::Installed(news),
        _ => Left::Nothing,
    }
}

/// Removes what is in the folder now, and nothing that comes later. It may take a moment: the setup ends after the
/// Tern that it has opened again has begun.
fn clear(dir: &Path) {
    let old: Vec<PathBuf> = fs::read_dir(dir).into_iter().flatten().flatten().map(|f| f.path()).collect();
    for _ in 0..60 {
        if old.iter().filter(|f| fs::remove_file(f).is_err() && f.exists()).count() == 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    // Refused by Windows if there is something new in it.
    let _ = fs::remove_dir(dir);
}

// ---- the updater --------------------------------------------------------------------------------

/// Where news come from.
#[derive(Clone, Debug, PartialEq)]
enum Source {
    /// The address of the releases.
    Web(String),
    /// The demo account makes them up.
    MadeUp,
    /// Whoever builds Tern does not want it replaced.
    Nowhere,
}

fn source(demo: bool, test: Option<String>) -> Source {
    match test.filter(|at| at.starts_with("https://") || at.starts_with("http://127.0.0.1:")) {
        Some(at) => Source::Web(at.trim_end_matches('/').to_owned()),
        None if demo => Source::MadeUp,
        None if cfg!(debug_assertions) => Source::Nowhere,
        None => Source::Web(RELEASES.into()),
    }
}

/// What came of the last look.
#[derive(Clone, Debug, PartialEq)]
pub enum Looked {
    Never,
    Now,
    /// When that was, and what went wrong if anything did.
    At(i64, Option<String>),
}

pub struct Updater {
    pub state: State,
    pub looked: Looked,
    /// Since when there is something to say, for the way it comes in.
    pub since: Instant,
    source: Source,
    kind: Kind,
    /// The folder of the profile, and what this Tern was started with.
    root: PathBuf,
    words: Vec<String>,
    /// Looks for nothing by itself.
    quiet: bool,
    /// Hears what a download or the setup has to say. Nothing more arrives once it is gone.
    work: Option<Task<()>>,
    stop: Arc<AtomicBool>,
}

/// What the interface has to react to by itself.
#[derive(Clone, Debug)]
pub enum Told {
    /// It is here now, and people can be asked whether Tern may close for it.
    Fetched,
    /// This is the first start of a new version.
    Installed(News),
    /// The demo account has come to where Tern would close.
    Pretended,
}
impl EventEmitter<Told> for Updater {}

struct UpdaterGlobal(Entity<Updater>);
impl Global for UpdaterGlobal {}

pub trait ActiveUpdater {
    fn updater(&self) -> Entity<Updater>;
}
impl ActiveUpdater for App {
    fn updater(&self) -> Entity<Updater> {
        self.global::<UpdaterGlobal>().0.clone()
    }
}

/// `words` are what this Tern was started with. A `quiet` one looks for nothing by itself.
pub fn install(root: &Path, words: Vec<String>, demo: bool, quiet: bool, cx: &mut App) {
    let test = if cfg!(debug_assertions) { std::env::var("TERN_UPDATES").ok() } else { None };
    let updater = cx.new(|_| Updater {
        state: State::Newest,
        looked: Looked::Never,
        since: Instant::now(),
        source: source(demo, test),
        kind: install::kind(&install::home().unwrap_or_default()),
        root: root.to_owned(),
        words,
        quiet,
        work: None,
        stop: Arc::default(),
    });
    cx.set_global(UpdaterGlobal(updater));
}

impl Updater {
    /// Starts to look, now that somebody hears what comes of it.
    pub fn begin(&mut self, cx: &mut Context<Self>) {
        if matches!(self.source, Source::Web(_)) && !self.quiet {
            cx.spawn(Self::keep_looking).detach();
        }
    }

    async fn keep_looking(this: WeakEntity<Self>, cx: &mut AsyncApp) {
        let Ok(dir) = this.read_with(cx, |this, _| this.dir()) else { return };
        let left = cx.background_spawn(async move {
            let left = recall(&dir, KEY, VERSION);
            if !matches!(left, Left::Ready(_) | Left::Failed(..)) {
                std::thread::spawn(move || clear(&dir));
            }
            left
        });
        let left = left.await;
        let _ = this.update(cx, |this, cx| this.take_up(left, cx));

        let mut due = Instant::now() + SOON;
        loop {
            cx.background_executor().timer(due.saturating_duration_since(Instant::now()).min(GLANCE)).await;
            if Instant::now() < due {
                continue;
            }
            let Ok(look) = this.update(cx, |this, cx| cx.settings().look_for_updates.then(|| this.look(cx))) else { return };
            // Where nobody wants to know, this only waits for that to change.
            let answered = match look {
                Some(look) => look.await,
                None => false,
            };
            due = Instant::now() + if answered { OFTEN } else { AGAIN };
        }
    }

    /// Goes on where the last start ended.
    fn take_up(&mut self, left: Left, cx: &mut Context<Self>) {
        let state = match left {
            Left::Nothing => return,
            Left::Ready(news) => State::Ready(news),
            Left::Failed(news, why) => State::Failed { news, here: true, why },
            Left::Installed(news) => {
                log::info!("Tern {} is installed", news.version);
                return cx.emit(Told::Installed(news));
            }
        };
        self.turn(state, cx);
    }

    fn dir(&self) -> PathBuf {
        self.root.join(FOLDER)
    }

    fn turn(&mut self, state: State, cx: &mut Context<Self>) {
        if self.state == State::Newest {
            self.since = Instant::now();
        }
        match &state {
            _ if self.state == state => {}
            State::Available(news) => log::info!("Tern {} is available", news.version),
            State::Ready(news) => log::info!("Tern {} is downloaded", news.version),
            State::Installing(news) => log::info!("installing Tern {}", news.version),
            State::Failed { news, why, .. } => log::warn!("Tern {}: {why}", news.version),
            State::Newest | State::Fetching(..) => {}
        }
        // What waits there belongs to a version that is not wanted any more.
        let waited = matches!(self.state, State::Ready(_) | State::Failed { here: true, .. });
        if waited && matches!(state, State::Newest | State::Available(_)) {
            let dir = self.dir();
            std::thread::spawn(move || clear(&dir));
        }
        self.state = state;
        cx.notify();
    }

    fn on(&mut self, event: Event, cx: &mut Context<Self>) {
        let fetched = event == Event::Fetched;
        self.turn(self.state.clone().after(event), cx);
        if fetched && matches!(self.state, State::Ready(_)) {
            cx.emit(Told::Fetched);
        }
    }

    /// Whether anybody can be asked for something newer.
    pub fn can_look(&self) -> bool {
        self.source != Source::Nowhere && self.looked != Looked::Now && !matches!(self.state, State::Fetching(..) | State::Installing(_))
    }

    /// The page of a release, for a Tern that cannot be replaced where it is.
    pub fn page(&self, news: &News) -> Option<String> {
        let alone = self.kind == Kind::Loose && self.source != Source::MadeUp;
        alone.then(|| format!("{RELEASES}/tag/v{}", news.version))
    }

    /// Asks whether there is a newer version. The answer is whether anybody could be asked.
    pub fn look(&mut self, cx: &mut Context<Self>) -> Task<bool> {
        if !self.can_look() {
            return Task::ready(false);
        }
        let source = self.source.clone();
        self.looked = Looked::Now;
        cx.notify();
        let asked = cx.background_spawn(async move {
            match source {
                Source::Web(releases) => look(&releases, KEY, VERSION),
                _ => {
                    std::thread::sleep(Duration::from_millis(900));
                    Ok(Some(made_up()))
                }
            }
        });
        cx.spawn(async move |this, cx| {
            let answer = asked.await;
            let answered = answer.is_ok();
            let _ = this.update(cx, |this, cx| {
                this.looked = Looked::At(now(), answer.as_ref().err().cloned());
                match answer {
                    Ok(news) => this.on(Event::Looked(news), cx),
                    Err(why) => {
                        log::warn!("looking for updates: {why}");
                        cx.notify()
                    }
                }
            });
            answered
        })
    }

    /// The setting was changed. Turned on, it wants to know at once; turned off, it wants to hear no more of it.
    pub fn wanted(&mut self, on: bool, cx: &mut Context<Self>) {
        if on {
            self.look(cx).detach();
        } else if matches!(self.state, State::Available(_) | State::Failed { .. }) {
            self.turn(State::Newest, cx)
        }
    }

    /// Fetches the new version in the background.
    pub fn fetch(&mut self, cx: &mut Context<Self>) {
        // A button can be pressed twice before it is gone.
        if matches!(self.state, State::Fetching(..)) {
            return;
        }
        self.on(Event::Fetch, cx);
        let State::Fetching(news, _) = self.state.clone() else { return };
        let (told, heard) = async_channel::unbounded();
        self.stop = Arc::default();
        let (source, dir, stop) = (self.source.clone(), self.dir(), self.stop.clone());
        std::thread::spawn(move || {
            let tell = |bytes| {
                let _ = told.try_send(Event::Arrived(bytes));
            };
            let done = match source {
                Source::Web(releases) => fetch(&releases, &news, &dir, &stop, &tell),
                _ => {
                    for step in 1..=60 {
                        std::thread::sleep(Duration::from_millis(70));
                        tell(news.size * step / 60);
                    }
                    Ok(())
                }
            };
            let _ = told.try_send(done.map_or_else(Event::Failed, |()| Event::Fetched));
        });
        self.listen(heard, cx);
    }

    fn listen(&mut self, heard: async_channel::Receiver<Event>, cx: &mut Context<Self>) {
        self.work = Some(cx.spawn(async move |this, cx| {
            while let Ok(event) = heard.recv().await {
                if this.update(cx, |this, cx| this.on(event, cx)).is_err() {
                    break;
                }
            }
        }));
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        self.stop.store(true, Ordering::Relaxed);
        self.work = None;
        self.on(Event::Stopped, cx);
    }

    /// Lets the setup do its work, for which it asks this Tern to quit in a moment.
    pub fn install(&mut self, cx: &mut Context<Self>) {
        // Two setups would get in each other's way.
        if matches!(self.state, State::Installing(_)) {
            return;
        }
        self.on(Event::Install, cx);
        let State::Installing(news) = self.state.clone() else { return };
        if self.source == Source::MadeUp {
            self.work = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                let _ = this.update(cx, |this, cx| {
                    this.turn(State::Newest, cx);
                    cx.emit(Told::Pretended)
                });
            }));
            return;
        }
        // Also in case somebody quits it by hand meanwhile: they were promised that it opens again.
        let _ = self.root.parent().map(install::take_notes);
        self.leave_note(true);
        let (told, heard) = async_channel::unbounded();
        let dir = self.dir();
        std::thread::spawn(move || {
            let _ = told.try_send(match install::home() {
                Ok(home) => hand_over(&dir, &news, &home),
                Err(error) => Event::Failed(error.to_string()),
            });
        });
        self.listen(heard, cx);
    }

    /// Says how this Tern wants to be opened again, before it makes room for a setup.
    pub fn leave_note(&self, visible: bool) {
        let hidden = (!visible).then(|| "--hidden".to_owned());
        let words: Vec<String> = self.words.iter().cloned().chain(hidden).collect();
        if let Err(error) = install::leave_note(&self.root, &words) {
            log::warn!("this Tern will not be opened again: {error}");
        }
        if visible {
            crate::platform::give_way()
        }
    }

    /// Shows a state with made-up news in it, for pictures.
    #[cfg(feature = "shots")]
    pub fn pretend(&mut self, what: &str, cx: &mut Context<Self>) -> anyhow::Result<()> {
        let news = made_up();
        let failed = |here, why: &str| State::Failed { news: made_up(), here, why: why.into() };
        self.source = Source::MadeUp;
        self.state = match what {
            "none" => State::Newest,
            "available" => State::Available(news),
            "downloading" => State::Fetching(news, 12_300_000),
            "ready" => State::Ready(news),
            "installing" => State::Installing(news),
            "failed" => failed(false, &Trouble::Silence(0).to_string()),
            "not-installed" => failed(true, "README.md could not be replaced: another program is using it."),
            "installed" => {
                cx.emit(Told::Installed(news));
                State::Newest
            }
            other => anyhow::bail!("there is no such state as {other}"),
        };
        cx.notify();
        Ok(())
    }
}

/// The version after this one, as the demo account imagines it.
fn made_up() -> News {
    let [major, minor, ..] = news::numbers(VERSION).unwrap_or_default();
    let version = format!("{major}.{}.0", minor + 1);
    let notes = [
        "Photos open twice as fast, and large albums no longer make the conversation wait.",
        "Voice messages can be saved as a file.",
        "The search remembers what you looked for last.",
        "The list of chats keeps its place when a message arrives.",
    ];
    News {
        file: format!("Tern-Setup-{version}.exe"),
        version,
        notes: notes.map(String::from).to_vec(),
        size: 22_400_000,
        sha256: String::new(),
        raw: Default::default(),
    }
}
