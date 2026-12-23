//! Puts Tern on a computer and takes it off again: `tern.exe --install` and `tern.exe --uninstall`.
//!
//! All of it is for one Windows account, so that nobody needs to be an administrator. The windows are in
//! `ui/install.rs`; with `--quiet` there is none. With `--update` a setup that Tern has fetched itself (`update.rs`)
//! takes the place of the one that is running, and opens it again.

use std::fs::{self, File};
use std::io::{self, Read as _, Write as _};
use std::os::windows::ffi::OsStringExt as _;
use std::os::windows::fs::{FileTypeExt as _, OpenOptionsExt as _};
use std::os::windows::io::AsRawHandle as _;
use std::os::windows::process::CommandExt as _;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{anyhow, bail, ensure};
use windows::Win32::Foundation::{HANDLE, HANDLE_FLAG_INHERIT, PROPERTYKEY, SetHandleInformation};
use windows::Win32::Storage::FileSystem::{DELETE, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_DELETE_ON_CLOSE};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile, STGM_READ, STGM_READWRITE,
};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;
use windows::Win32::System::Variant::VT_LPWSTR;
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Programs, IShellLinkW, KF_FLAG_DEFAULT, SHGetKnownFolderPath, SHStrDupW, SLGP_RAWPATH, ShellLink,
};
use windows::core::{GUID, HSTRING, Interface as _};

use crate::platform::{self, APP_ID, PORTABLE, PRODUCT};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const EXE: &str = "tern.exe";
/// What is copied along with the program, where it is there, with the files in the folder of licences.
const NOTICES: [&str; 3] = ["README.md", "LICENSE", "THIRD_PARTY.md"];
const LICENCES: &str = "licenses";
/// Says which files are ours, so that uninstalling never takes anything else along.
const LIST: &str = "installed.txt";
/// Where new files wait until all of them are there, and where old ones go to make room. Both are in the
/// folder of the program, because moving a file to another disk would mean copying it.
const FRESH: &str = "tern.new";
const ASIDE: &str = "tern.old";
/// How long a running Tern gets to store what arrived last and close its connection.
const PATIENCE: Duration = Duration::from_secs(15);
/// The same when it is updated. Everything is in place by then and nobody sits in front of an installer, so a slow
/// computer may take its time.
const MORE_PATIENCE: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Job {
    Install,
    Uninstall,
}

/// What is being done, for whoever is watching.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    /// A running Tern was asked to quit.
    Closing,
    /// How much has been copied, from 0 to 1.
    Copying(f32),
    /// Shortcuts and entries are made or removed, which is over at once.
    Finishing,
}

/// Tern does not make room for the installer, not even when it is asked.
#[derive(Debug)]
struct StillRunning;
impl std::error::Error for StillRunning {}
impl std::fmt::Display for StillRunning {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Tern is still running. Quit it from its icon beside the clock, then try again.")
    }
}

/// Why Windows did not do something with a file, for the end of a sentence.
pub fn reason(error: &io::Error) -> String {
    match (error.raw_os_error(), error.kind()) {
        // A sharing or lock violation.
        (Some(32 | 33), _) => "another program is using it.".into(),
        (_, io::ErrorKind::PermissionDenied) => "Windows does not allow it.".into(),
        (_, io::ErrorKind::StorageFull) => "the disk is full.".into(),
        _ => {
            let text = error.to_string();
            let text = text.split(" (os error").next().unwrap_or(&text).trim_end_matches('.');
            format!("{text}.")
        }
    }
}

// ---- without a window ---------------------------------------------------------------------------

/// Installs or uninstalls for a script. 0 is done, 2 is that a running Tern did not quit, 1 everything else.
pub fn quietly(job: Job, dir: Option<PathBuf>) -> i32 {
    let done = match job {
        Job::Install => install(&Plan::new(dir), &|_| {}),
        Job::Uninstall => home().and_then(|dir| {
            let notes = uninstall(&dir, false, &|_| {})?;
            finish(&dir)?;
            Ok(notes)
        }),
    };
    match done {
        Ok(notes) => {
            notes.iter().for_each(|n| log::warn!("{n}"));
            0
        }
        Err(error) => {
            log::error!("{error:#}");
            if error.is::<StillRunning>() { 2 } else { 1 }
        }
    }
}

// ---- installing ---------------------------------------------------------------------------------

/// Where Tern goes and what leads to it.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub dir: PathBuf,
    pub menu: bool,
    pub desktop: bool,
    pub sign_in: bool,
}

impl Plan {
    /// Everything as it is when Tern is installed already, and otherwise as most people want it.
    pub fn new(dir: Option<PathBuf>) -> Self {
        let before = installed();
        let there = |link: Option<PathBuf>| before.is_none() || link.is_some_and(|l| l.is_file());
        Self {
            menu: there(link_in(&FOLDERID_Programs)),
            desktop: there(link_in(&FOLDERID_Desktop)),
            sign_in: platform::starts_with_windows(),
            dir: dir.map(|d| std::path::absolute(&d).unwrap_or(d)).or(before.map(|b| b.dir)).unwrap_or_else(usual_place),
        }
    }
}

fn usual_place() -> PathBuf {
    let local = directories::BaseDirs::new().map(|d| d.data_local_dir().to_owned()).unwrap_or_default();
    local.join("Programs").join(PRODUCT.as_str())
}

/// Where Tern goes when somebody picks this folder: into one of its own in it, unless it is that already.
pub fn place(chosen: PathBuf) -> PathBuf {
    let named = chosen.file_name().is_some_and(|n| n.eq_ignore_ascii_case(PRODUCT.as_str()));
    if named || chosen.join(LIST).is_file() { chosen } else { chosen.join(PRODUCT.as_str()) }
}

/// A Tern that was installed before.
pub struct Installed {
    pub dir: PathBuf,
    pub version: String,
}

pub fn installed() -> Option<Installed> {
    let dir = PathBuf::from(registry::text(&entry_key(), "InstallLocation")?);
    dir.join(LIST).is_file().then(|| Installed { dir, version: registry::text(&entry_key(), "DisplayVersion").unwrap_or_default() })
}

/// How many bytes are going to be copied.
pub fn size() -> u64 {
    let Ok(exe) = std::env::current_exe() else { return 0 };
    parts(&exe).iter().filter_map(|(from, _)| from.metadata().ok()).map(|m| m.len()).sum()
}

/// Copies this Tern to where the plan says and makes what leads to it. Up to the moment when all new files are
/// in place, whatever goes wrong leaves everything as it was. What is not perfect after that is told in words.
pub fn install(plan: &Plan, tell: &dyn Fn(Step)) -> anyhow::Result<Vec<String>> {
    let from = std::env::current_exe()?;
    let exe = plan.dir.join(EXE);
    let before = installed().filter(|b| !same(&b.dir, &plan.dir));
    ensure!(PORTABLE.is_none(), "This is the portable Tern, which works without being installed. To install Tern, download its setup.");
    // Not over the Tern that is doing this.
    let bytes = if same(&from, &exe) {
        size()
    } else {
        ensure!(!plan.dir.join("portable").is_file(), "{} has a portable Tern in it. Choose another folder.", plan.dir.display());
        if let Some(file) = in_the_way(&plan.dir, &parts(&from)) {
            bail!("{} is there already and not one of Tern's files. Choose another folder.", file.display());
        }
        for old in before.iter().map(|b| b.dir.join(EXE)).chain([exe.clone()]) {
            close(&old, tell)?;
        }
        copy_all(&parts(&from), &plan.dir, true, tell)?
    };

    tell(Step::Finishing);
    let mut notes = vec![];
    let mut also = |what: &str, done: anyhow::Result<()>| {
        if let Err(error) = done {
            log::warn!("{what}: {error:#}");
            notes.push(format!("{what}: {error}"));
        }
    };
    for (id, wanted, what) in [
        (&FOLDERID_Programs, plan.menu, "The Start menu could not be changed"),
        (&FOLDERID_Desktop, plan.desktop, "The desktop could not be changed"),
    ] {
        also(what, set_link(id, &exe, wanted));
    }
    also("Tern cannot start with Windows", platform::start_at_sign_in(&exe, plan.sign_in));
    let listed = entry(&plan.dir, bytes).into_iter().try_for_each(|(name, value)| registry::set(&entry_key(), name, value));
    also("Windows does not show Tern in its list of apps", listed.map_err(Into::into));
    // It has moved.
    if let Some(before) = before {
        remove_files(&before.dir, false);
    }
    // Opening the new one would only bring the other one forward.
    if platform::is_running("main") {
        notes.push("Another Tern is running. Quit it from its icon beside the clock before you open this one.".into());
    }
    Ok(notes)
}

/// Asks a running Tern to quit, and says that it is waiting only if there is one.
fn close(exe: &Path, tell: &dyn Fn(Step)) -> anyhow::Result<()> {
    if !platform::ask_to_quit(exe, Duration::ZERO) {
        tell(Step::Closing);
        ensure!(platform::ask_to_quit(exe, PATIENCE), StillRunning);
    }
    // One from before there was an installer does not listen, but Windows keeps its file from being written.
    let mut open = fs::OpenOptions::new();
    for _ in 0..20 {
        match open.write(true).open(exe) {
            Err(error) if error.raw_os_error() == Some(32) => std::thread::sleep(Duration::from_millis(100)),
            _ => return Ok(()),
        }
    }
    Err(StillRunning.into())
}

/// A file with the name of one of ours in a folder that is no Tern's. It is somebody's own, perhaps the README of
/// a project, and must not be replaced.
fn in_the_way(dir: &Path, parts: &[(PathBuf, PathBuf)]) -> Option<PathBuf> {
    let ours = dir.join(EXE).is_file() || dir.join(LIST).is_file();
    parts.iter().map(|(_, name)| dir.join(name)).find(|place| !ours && place.exists())
}

/// The files that make a Tern: where they are, and what they are called in its folder.
fn parts(exe: &Path) -> Vec<(PathBuf, PathBuf)> {
    let folder = exe.parent().unwrap_or(Path::new(""));
    let mut names: Vec<PathBuf> = NOTICES.iter().map(PathBuf::from).collect();
    let licences = fs::read_dir(folder.join(LICENCES)).into_iter().flatten().flatten();
    names.extend(licences.map(|l| Path::new(LICENCES).join(l.file_name())));
    let notices = names.into_iter().map(|n| (folder.join(&n), n)).filter(|(from, _)| from.is_file());
    [(exe.to_owned(), PathBuf::from(EXE))].into_iter().chain(notices).collect()
}

/// Copies the files beside their places first, and then puts them there together. Says how many bytes it was. What
/// is `listed` can be uninstalled again; a portable Tern goes with its folder.
fn copy_all(parts: &[(PathBuf, PathBuf)], dir: &Path, listed: bool, tell: &dyn Fn(Step)) -> anyhow::Result<u64> {
    let fresh = dir.join(FRESH);
    let done = (|| {
        let _ = remove_tree(&fresh);
        let failed = |path: &Path, error: io::Error| anyhow!("{} could not be written: {}", path.display(), reason(&error));
        fs::create_dir_all(&fresh).map_err(|e| failed(dir, e))?;
        let total = parts.iter().filter_map(|(from, _)| from.metadata().ok()).map(|m| m.len()).sum::<u64>().max(1);
        let mut copied = 0;
        tell(Step::Copying(0.));
        for (from, name) in parts {
            let to = fresh.join(name);
            to.parent().map_or(Ok(()), fs::create_dir_all).map_err(|e| failed(&to, e))?;
            let moved = |n: u64| {
                copied += n;
                tell(Step::Copying(copied as f32 / total as f32))
            };
            copy(from, &to, moved).map_err(|e| failed(&dir.join(name), e))?;
        }
        let names: Vec<PathBuf> = parts.iter().map(|(_, n)| n.clone()).chain(listed.then(|| LIST.into())).collect();
        if listed {
            fs::write(fresh.join(LIST), list(&names)).map_err(|e| failed(&dir.join(LIST), e))?;
        }

        let old = own_files(&fs::read_to_string(dir.join(LIST)).unwrap_or_default());
        // What an earlier update left may still be there, because something still uses it.
        let aside = (0..).map(|n| dir.join(format!("{ASIDE}{n}"))).find(|p| !p.exists()).expect("a free name");
        swap(dir, &fresh, &aside, &names).map_err(|(path, e)| anyhow!("{} could not be replaced: {}", path.display(), reason(&e)))?;
        for gone in old.iter().filter(|o| !names.contains(o)) {
            let _ = fs::remove_file(dir.join(gone));
        }
        remove_soon(&aside);
        Ok(copied)
    })();
    let _ = remove_tree(&fresh);
    // Nothing but an empty folder may be left of an attempt that failed, and then not even that.
    let _ = fs::remove_dir(dir);
    done
}

fn copy(from: &Path, to: &Path, mut moved: impl FnMut(u64)) -> io::Result<()> {
    let (mut source, mut target) = (File::open(from)?, File::create(to)?);
    let mut part = vec![0; 1 << 20];
    loop {
        let n = source.read(&mut part)?;
        if n == 0 {
            break;
        }
        target.write_all(&part[..n])?;
        moved(n as u64);
    }
    // Windows may put the name on the disk before the content, and a power cut in between would leave a
    // program full of zeros.
    target.sync_all()
}

/// Puts the files that wait in `fresh` into `dir`, all of them or none. What was there goes to `aside`, which
/// Windows allows even for a program that is running.
fn swap(dir: &Path, fresh: &Path, aside: &Path, names: &[PathBuf]) -> Result<(), (PathBuf, io::Error)> {
    let one = |name: &Path| -> io::Result<bool> {
        let (place, old) = (dir.join(name), aside.join(name));
        for folder in [place.parent(), old.parent()].into_iter().flatten() {
            fs::create_dir_all(folder)?;
        }
        let replaces = place.exists();
        if replaces {
            fs::rename(&place, &old)?;
        }
        let moved = fs::rename(fresh.join(name), &place);
        if moved.is_err() && replaces {
            fs::rename(&old, &place)?;
        }
        moved.map(|()| replaces)
    };
    let mut done = vec![];
    for name in names {
        match one(name) {
            Ok(replaced) => done.push((name, replaced)),
            Err(error) => {
                for (name, replaced) in done.into_iter().rev() {
                    let place = dir.join(name);
                    let _ = if replaced { fs::rename(aside.join(name), &place) } else { fs::remove_file(&place) };
                }
                remove_soon(aside);
                return Err((dir.join(name), error));
            }
        }
    }
    Ok(())
}

/// Removes a folder with everything in it, as far as that goes, and says what was in the way first.
///
/// The one of the standard library opens folders in a way that is refused below `%LOCALAPPDATA%\Programs` on
/// some computers, even for an empty folder.
pub fn remove_tree(dir: &Path) -> io::Result<()> {
    let mut done = Ok(());
    for file in fs::read_dir(dir)?.flatten() {
        let (path, kind) = (file.path(), file.file_type());
        done = done.and(match kind {
            Ok(k) if k.is_dir() => remove_tree(&path),
            // A link to a folder goes, and not what it leads to.
            Ok(k) if k.is_symlink_dir() => fs::remove_dir(&path),
            _ => fs::remove_file(&path),
        });
    }
    let last = fs::remove_dir(dir);
    done.and(last)
}

/// Removes a folder now, or leaves it to the next start of Tern: a program that has just ended is let go of a
/// moment later, and a virus scanner may be looking at it.
fn remove_soon(folder: &Path) {
    for _ in 0..10 {
        if remove_tree(folder).is_ok() || !folder.exists() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Removes what an update had to leave in the folder of this Tern.
pub fn tidy() {
    let Ok(dir) = home() else { return };
    if kind(&dir) == Kind::Loose && !dir.join(LIST).is_file() {
        return;
    }
    let old = fs::read_dir(dir).into_iter().flatten().flatten().filter(|f| is_aside(&f.file_name().to_string_lossy()));
    old.for_each(|f| drop(remove_tree(&f.path())));
}

fn is_aside(name: &str) -> bool {
    name.strip_prefix(ASIDE).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

// ---- updating in place --------------------------------------------------------------------------

/// What kind of Tern is in a folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Installed,
    Portable,
    /// Somebody built it or copied it there, and only they know how the next one gets there.
    Loose,
}

pub fn kind(dir: &Path) -> Kind {
    match () {
        _ if platform::portable_data(&dir.join(EXE)).is_some() => Kind::Portable,
        _ if installed().is_some_and(|i| same(&i.dir, dir)) => Kind::Installed,
        _ => Kind::Loose,
    }
}

/// Puts this Tern in the place of the one in `dir`, and opens it for every profile that was running there. The answer
/// is that of [`quietly`], and what went wrong is in `report` afterwards, if anything did.
///
/// The files change places while the old Tern still runs, which Windows allows. So it is gone for no longer than the
/// new one takes to open, and where the disk is full or somebody holds a file it has never been away.
pub fn update(dir: &Path, report: &Path) -> i32 {
    let done = std::env::current_exe().map_err(Into::into).and_then(|from| replace(&parts(&from), dir)).and_then(|()| reopen(dir));
    let Err(error) = done else { return 0 };
    log::error!("{error:#}");
    // It is read in a narrow column, by somebody who knows where Tern is.
    let why = error.to_string().replace(&format!("{}\\", dir.display()), "");
    if let Err(error) = fs::write(report, why) {
        log::error!("nobody will know: {error}");
    }
    if error.is::<StillRunning>() { 2 } else { 1 }
}

fn replace(parts: &[(PathBuf, PathBuf)], dir: &Path) -> anyhow::Result<()> {
    let kind = kind(dir);
    ensure!(kind != Kind::Loose, "{} has no Tern in it that a setup may replace.", dir.display());
    let bytes = copy_all(parts, dir, kind == Kind::Installed, &|_| {})?;
    if kind == Kind::Installed {
        // The shortcuts lead to the right place already. This says the new version and size.
        let listed = entry(dir, bytes).into_iter().try_for_each(|(name, value)| registry::set(&entry_key(), name, value));
        if let Err(error) = listed {
            log::warn!("Windows shows the old version in its list of apps: {error}");
        }
    }
    Ok(())
}

/// Asks every Tern in `dir` to quit, and opens those again that did.
fn reopen(dir: &Path) -> anyhow::Result<()> {
    let exe = dir.join(EXE);
    let gone = platform::ask_to_quit(&exe, MORE_PATIENCE);
    let data = platform::portable_data(&exe).map_or_else(platform::data_root, Ok)?;
    let mut opened = Ok(());
    for words in take_notes(&data) {
        opened = opened.and(open_with(dir, &words));
    }
    ensure!(gone, StillRunning);
    opened.map_err(|e| anyhow!("The new Tern is in place but did not open: {}", reason(&e)))
}

/// In the folder of a profile, what its Tern wants to be opened again with: one word on every line.
const NOTE: &str = "again.txt";

/// Left by a Tern that makes room for an installer.
pub fn leave_note(root: &Path, words: &[String]) -> io::Result<()> {
    fs::write(root.join(NOTE), words.join("\n"))
}

/// An installer with a window opens nothing by itself, so its notes are still there at the next start.
pub fn forget_note(root: &Path) {
    let _ = fs::remove_file(root.join(NOTE));
}

/// Reads the notes of all profiles in `data`, which are gone after that.
pub fn take_notes(data: &Path) -> Vec<Vec<String>> {
    let notes = fs::read_dir(data).into_iter().flatten().flatten().filter_map(|profile| {
        let words = fs::read_to_string(profile.path().join(NOTE)).ok()?;
        forget_note(&profile.path());
        Some(words.lines().map(str::to_owned).collect())
    });
    notes.collect()
}

// ---- uninstalling -------------------------------------------------------------------------------

/// The folder this program is in.
pub fn home() -> anyhow::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    exe.parent().map(Path::to_owned).ok_or_else(|| anyhow!("Windows did not say where Tern is."))
}

/// Takes Tern away, except for the program file, which is running and goes with [`finish`]. What could not be
/// removed is told in words.
pub fn uninstall(dir: &Path, with_data: bool, tell: &dyn Fn(Step)) -> anyhow::Result<Vec<String>> {
    ensure!(dir.join(LIST).is_file(), "This Tern was not installed, so there is nothing to uninstall. To remove it, delete its folder.");
    let exe = dir.join(EXE);
    if !platform::ask_to_quit(&exe, Duration::ZERO) {
        tell(Step::Closing);
        ensure!(platform::ask_to_quit(&exe, PATIENCE), StillRunning);
    }
    let data = platform::data_root()?;
    if with_data {
        // One that was started from another folder uses the same messages.
        let profiles = fs::read_dir(&data).into_iter().flatten().flatten().filter_map(|d| d.file_name().into_string().ok());
        ensure!(!profiles.into_iter().any(|p| platform::is_running(&p)), "Another Tern is using your messages. Quit it from its icon beside the clock, then try again.");
    }

    tell(Step::Finishing);
    let mut notes = vec![];
    for id in [&FOLDERID_Programs, &FOLDERID_Desktop] {
        if let Err(error) = set_link(id, &exe, false) {
            notes.push(format!("A shortcut could not be removed: {error}"));
        }
    }
    let starts = platform::sign_in_command().unwrap_or_default().to_lowercase();
    if starts.starts_with(&quoted(&exe).to_lowercase()) {
        let _ = platform::start_at_sign_in(&exe, false);
    }
    if with_data {
        let emoji = platform::emoji_dir()?;
        for folder in [&data, &emoji] {
            if let Err(error) = remove_tree(folder)
                && error.kind() != io::ErrorKind::NotFound
            {
                notes.push(format!("{} could not be deleted completely: {}", folder.display(), reason(&error)));
            }
        }
        // The folder around it, if nothing else is in there.
        let _ = emoji.parent().map(fs::remove_dir);
    }
    remove_files(dir, true);
    registry::remove(&format!("Software\\Classes\\AppUserModelId\\{}", *APP_ID));
    registry::remove(&entry_key());
    Ok(notes)
}

/// Removes what the installer put into a folder, and the folder if nothing else is in it.
fn remove_files(dir: &Path, except_program: bool) {
    let list = fs::read_to_string(dir.join(LIST)).unwrap_or_default();
    let files = own_files(&list);
    for file in files.iter().filter(|f| !except_program || f.as_os_str() != EXE) {
        let _ = fs::remove_file(dir.join(file));
    }
    let left = fs::read_dir(dir).into_iter().flatten().flatten().filter(|f| is_aside(&f.file_name().to_string_lossy()));
    left.for_each(|f| drop(remove_tree(&f.path())));
    // A folder with anything in it is refused by Windows, which is what keeps other people's files safe.
    for folder in files.iter().filter_map(|f| f.parent()).filter(|f| !f.as_os_str().is_empty()) {
        let _ = fs::remove_dir(dir.join(folder));
    }
    let _ = fs::remove_dir(dir);
}

fn list(names: &[PathBuf]) -> String {
    let mut out = String::from("# What the installer of Tern put here. Uninstalling removes these files and no others.\r\n");
    for name in names {
        out += &format!("{}\r\n", name.display());
    }
    out
}

/// The files in such a list. A name that leads out of the folder is none of ours, whoever wrote it there.
fn own_files(list: &str) -> Vec<PathBuf> {
    list.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.contains(':'))
        .map(PathBuf::from)
        .filter(|p| p.components().all(|c| matches!(c, Component::Normal(_))))
        .collect()
}

/// Lets a copy of this program among the temporary files remove the last file, once this process has ended.
pub fn finish(dir: &Path) -> io::Result<()> {
    let folder = std::env::temp_dir().join(format!("Tern-Uninstall-{:x}-{:x}", std::process::id(), rand::random::<u32>()));
    fs::create_dir(&folder)?;
    let copy = folder.join(EXE);
    fs::copy(std::env::current_exe()?, &copy)?;
    // Nobody is there to remove the copy after it. Windows does that when the last handles to the file and to its
    // folder are closed, which the copy inherits and hands on, see `sweep`. A folder only goes when it is empty,
    // and handles are closed from the lowest one up, so that of the folder has to be the higher one.
    let file = goes_when_closed(&copy)?;
    let mut folders = vec![goes_when_closed(&folder)?];
    while folders.last().is_some_and(|f| f.as_raw_handle() < file.as_raw_handle()) {
        folders.push(goes_when_closed(&folder)?);
    }
    for held in [Some(&file), folders.last()].into_iter().flatten() {
        // SAFETY: the handle is open.
        unsafe { SetHandleInformation(HANDLE(held.as_raw_handle()), HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT) }?;
    }
    // Not from the folder that has to go.
    let mut command = detached(&copy);
    command.arg("--sweep").arg(dir).current_dir(std::env::temp_dir()).spawn()?;
    Ok(())
}

fn goes_when_closed(path: &Path) -> io::Result<File> {
    let flags = FILE_FLAG_DELETE_ON_CLOSE | FILE_FLAG_BACKUP_SEMANTICS;
    fs::OpenOptions::new().access_mode(DELETE.0).custom_flags(flags.0).open(path)
}

/// What the copy does: waits for the uninstaller to end, which is when its file can be removed.
pub fn sweep(dir: &Path) {
    let exe = dir.join(EXE);
    for _ in 0..600 {
        // Tern was installed again in the meantime.
        if dir.join(LIST).exists() {
            break;
        }
        let gone = fs::remove_file(&exe).is_ok() || !exe.exists();
        // Somebody may still be looking at the folder, and what else is in it is not ours.
        let left = fs::read_dir(dir).is_ok_and(|mut files| files.next().is_some());
        if gone && (left || fs::remove_dir(dir).is_ok() || !dir.exists()) {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    // A program that runs is not deleted, not even when it is the last to close its own file. So a program of
    // Windows inherits the handles and closes them two seconds later, when this one is gone.
    let windows = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into()));
    let _ = detached(&windows.join("System32\\ping.exe")).args(["-n", "3", "127.0.0.1"]).creation_flags(CREATE_NO_WINDOW.0).spawn();
}

/// Starts Tern where it was installed.
pub fn open(dir: &Path) -> io::Result<()> {
    open_with(dir, &[])
}

fn open_with(dir: &Path, words: &[String]) -> io::Result<()> {
    // Not in the folder this was unpacked to, which could not be removed then.
    detached(&dir.join(EXE)).args(words).current_dir(dir).spawn().map(drop)
}

/// A program that keeps nothing of this one open, such as the pipe a script reads our words from.
pub fn detached(exe: &Path) -> Command {
    let mut command = Command::new(exe);
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    command
}

// ---- what leads to Tern -------------------------------------------------------------------------

fn same(a: &Path, b: &Path) -> bool {
    let plain = |p: &Path| fs::canonicalize(p).unwrap_or_else(|_| p.to_owned()).to_string_lossy().to_lowercase();
    plain(a) == plain(b)
}

fn quoted(path: &Path) -> String {
    format!("\"{}\"", path.display())
}

fn entry_key() -> String {
    format!("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\{}", *PRODUCT)
}

/// What Windows shows in its list of apps and what it starts from there.
fn entry(dir: &Path, bytes: u64) -> Vec<(&'static str, registry::Value)> {
    use registry::Value::{Number, Text};
    let exe = dir.join(EXE);
    vec![
        ("DisplayName", Text(PRODUCT.clone())),
        ("DisplayVersion", Text(VERSION.into())),
        ("Publisher", Text("Lakshya Kumar".into())),
        ("DisplayIcon", Text(format!("{},0", exe.display()))),
        ("InstallLocation", Text(dir.display().to_string())),
        ("EstimatedSize", Number((bytes / 1024) as u32)),
        ("UninstallString", Text(format!("{} --uninstall", quoted(&exe)))),
        ("QuietUninstallString", Text(format!("{} --uninstall --quiet", quoted(&exe)))),
        ("URLInfoAbout", Text("https://github.com/Antinity/tern".into())),
        ("NoModify", Number(1)),
        ("NoRepair", Number(1)),
    ]
}

/// Our shortcut in one of the folders of Windows.
fn link_in(id: &GUID) -> Option<PathBuf> {
    // SAFETY: Windows allocates the text, and it is given back after it has been copied.
    let folder = unsafe {
        let text = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let folder = std::ffi::OsString::from_wide(text.as_wide());
        CoTaskMemFree(Some(text.0.cast()));
        folder
    };
    Some(Path::new(&folder).join(format!("{}.lnk", *PRODUCT)))
}

/// Makes a shortcut to `exe`, or removes it. One that leads to another Tern is not ours to remove.
fn set_link(id: &GUID, exe: &Path, wanted: bool) -> anyhow::Result<()> {
    let link = link_in(id).ok_or_else(|| anyhow!("Windows did not say where it is."))?;
    // SAFETY: COM is ended again on this thread if it began here.
    let began = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    let done = if wanted {
        fs::create_dir_all(link.parent().unwrap_or(&link)).map_err(Into::into).and_then(|()| Ok(write_link(&link, exe)?))
    } else if leads_to(&link).is_some_and(|to| same(&to, exe)) {
        fs::remove_file(&link).map_err(|e| anyhow!(reason(&e)))
    } else {
        Ok(())
    };
    if began {
        // SAFETY: as above.
        unsafe { CoUninitialize() };
    }
    done
}

/// Whatever somebody has changed about a shortcut that is there already stays, such as its icon.
fn write_link(link: &Path, exe: &Path) -> windows::core::Result<()> {
    /// Ties the shortcut to the windows and the notifications: `System.AppUserModel.ID`.
    const ID: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3), pid: 5 };
    // SAFETY: COM is initialised by the caller, and every text lives during the call it is given to.
    unsafe {
        let shell: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        let file: IPersistFile = shell.cast()?;
        // To be read only, it could not be saved again.
        if file.Load(&HSTRING::from(link), STGM_READWRITE).is_err() {
            shell.SetDescription(&HSTRING::from("WhatsApp, without a browser"))?;
            shell.SetIconLocation(&HSTRING::from(exe), 0)?;
        }
        shell.SetPath(&HSTRING::from(exe))?;
        shell.SetWorkingDirectory(&HSTRING::from(exe.parent().unwrap_or(exe)))?;
        let mut id = PROPVARIANT::default();
        // Given back by the value when it goes.
        let text = SHStrDupW(&HSTRING::from(APP_ID.as_str()))?;
        let inner = &mut *id.Anonymous.Anonymous;
        (inner.vt, inner.Anonymous.pwszVal) = (VT_LPWSTR, text);
        let about: IPropertyStore = shell.cast()?;
        about.SetValue(&ID, &id)?;
        about.Commit()?;
        file.Save(&HSTRING::from(link), true)
    }
}

/// Where a shortcut leads, if there is one.
fn leads_to(link: &Path) -> Option<PathBuf> {
    let mut path = [0u16; 1024];
    // SAFETY: as above.
    unsafe {
        let shell: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        shell.cast::<IPersistFile>().ok()?.Load(&HSTRING::from(link), STGM_READ).ok()?;
        shell.GetPath(&mut path, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32).ok()?;
    }
    let length = path.iter().position(|c| *c == 0).unwrap_or(path.len());
    Some(std::ffi::OsString::from_wide(&path[..length]).into())
}

/// The part of the registry that belongs to this Windows account.
mod registry {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_DWORD, REG_SZ, RRF_RT_REG_SZ, RegDeleteTreeW, RegGetValueW, RegSetKeyValueW};
    use windows::core::HSTRING;

    #[derive(Debug, PartialEq)]
    pub enum Value {
        Text(String),
        Number(u32),
    }

    /// Writes a value, and makes the key if it is not there yet.
    pub fn set(key: &str, name: &str, value: Value) -> windows::core::Result<()> {
        let (kind, bytes) = match value {
            // With the zero at the end, which counts.
            Value::Text(text) => (REG_SZ, text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect::<Vec<_>>()),
            Value::Number(n) => (REG_DWORD, n.to_le_bytes().to_vec()),
        };
        let (key, name) = (HSTRING::from(key), HSTRING::from(name));
        // SAFETY: the bytes are as many as is said and outlive the call.
        unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &key, &name, kind.0, Some(bytes.as_ptr().cast()), bytes.len() as u32) }.ok()
    }

    pub fn text(key: &str, name: &str) -> Option<String> {
        let (key, name) = (HSTRING::from(key), HSTRING::from(name));
        let mut size = 0;
        // SAFETY: the first call only asks for the size, the second writes no more than that.
        unsafe {
            RegGetValueW(HKEY_CURRENT_USER, &key, &name, RRF_RT_REG_SZ, None, None, Some(&mut size)).ok().ok()?;
            let mut text = vec![0u16; size as usize / 2 + 1];
            RegGetValueW(HKEY_CURRENT_USER, &key, &name, RRF_RT_REG_SZ, None, Some(text.as_mut_ptr().cast()), Some(&mut size)).ok().ok()?;
            let length = text.iter().position(|c| *c == 0).unwrap_or(text.len());
            Some(String::from_utf16_lossy(&text[..length]))
        }
    }

    /// Removes a key with everything in it.
    pub fn remove(key: &str) {
        // SAFETY: the name is a valid string.
        let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(key)) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temp(PathBuf);
    impl Temp {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("tern-install-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn write(&self, name: &str, text: &str) -> PathBuf {
            let path = self.0.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, text).unwrap();
            path
        }
        fn read(&self, name: &str) -> Option<String> {
            fs::read_to_string(self.0.join(name)).ok()
        }
        /// Everything in it, with folders marked by a slash at the end.
        fn all(&self) -> Vec<String> {
            fn walk(dir: &Path, prefix: &str, out: &mut Vec<String>) {
                for e in fs::read_dir(dir).unwrap().flatten() {
                    let name = format!("{prefix}{}", e.file_name().to_string_lossy());
                    if e.path().is_dir() {
                        out.push(format!("{name}/"));
                        walk(&e.path(), &format!("{name}/"), out);
                    } else {
                        out.push(name);
                    }
                }
            }
            let mut out = vec![];
            walk(&self.0, "", &mut out);
            out.sort();
            out
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// A download: the program and what lies beside it.
    fn download(name: &str, version: &str, licences: &[&str]) -> Temp {
        let from = Temp::new(name);
        from.write(EXE, version);
        from.write("README.md", version);
        from.write("something else.txt", "not ours");
        for l in licences {
            from.write(&format!("licenses/{l}"), version);
        }
        from
    }
    fn copy_from(from: &Temp, to: &Temp) -> anyhow::Result<u64> {
        copy_all(&parts(&from.0.join(EXE)), &to.0, true, &|_| {})
    }

    #[test]
    fn installing_updating_and_uninstalling_leave_other_files_alone() {
        let (old, new) = (download("old", "1", &["Inter.txt", "gone.txt"]), download("new", "22", &["Inter.txt", "crates.txt"]));
        let to = Temp::new("to");
        to.write("my notes.txt", "mine");
        to.write("licenses/my own.txt", "mine");
        assert_eq!(copy_from(&old, &to).unwrap(), 4);
        assert_eq!(to.read(EXE).as_deref(), Some("1"));
        // An update brings what is new and takes what is gone, and leaves nothing of its own work behind.
        copy_from(&new, &to).unwrap();
        let licences = ["licenses/", "licenses/Inter.txt", "licenses/crates.txt", "licenses/my own.txt"];
        assert_eq!(to.all(), [&["README.md", "installed.txt"][..], &licences, &["my notes.txt", "tern.exe"]].concat());
        assert!(to.read(EXE).as_deref() == Some("22") && to.read("licenses/Inter.txt").as_deref() == Some("22"));

        remove_files(&to.0, true);
        assert_eq!(to.all(), ["licenses/", "licenses/my own.txt", "my notes.txt", "tern.exe"], "the program is still running");
        copy_from(&new, &to).unwrap();
        remove_files(&to.0, false);
        assert_eq!(to.all(), ["licenses/", "licenses/my own.txt", "my notes.txt"]);
    }

    #[test]
    fn a_folder_with_nothing_else_in_it_goes_too() {
        let (from, to) = (download("whole", "1", &["a.txt"]), Temp::new("gone"));
        copy_from(&from, &to).unwrap();
        fs::create_dir(to.0.join("tern.old3")).unwrap();
        remove_files(&to.0, false);
        assert!(!to.0.exists());
    }

    #[test]
    fn a_folder_goes_as_far_as_it_can_and_links_are_not_followed() {
        let (dir, other) = (Temp::new("tree"), Temp::new("linked"));
        other.write("precious.txt", "mine");
        for f in ["a.txt", "one/b.txt", "one/two/c.txt"] {
            dir.write(f, "x");
        }
        let link = Command::new("cmd").args(["/c", "mklink", "/J"]).arg(dir.0.join("one\\link")).arg(&other.0).output().unwrap();
        assert!(link.status.success(), "{link:?}");
        let held = fs::OpenOptions::new().read(true).share_mode(0).open(dir.0.join("one/b.txt")).unwrap();
        assert_eq!(remove_tree(&dir.0).unwrap_err().raw_os_error(), Some(32));
        assert_eq!(dir.all(), ["one/", "one/b.txt"]);
        drop(held);
        remove_tree(&dir.0).unwrap();
        assert!(!dir.0.exists());
        assert_eq!(other.all(), ["precious.txt"]);
    }

    #[test]
    fn a_failure_half_way_leaves_the_old_version() {
        let (old, new) = (download("before", "1", &["a.txt"]), download("after", "2", &["a.txt", "b.txt"]));
        let to = Temp::new("half");
        copy_from(&old, &to).unwrap();
        let before = to.all();
        // Nobody else may touch this one, not even to rename it. It is the last to be replaced but one.
        let held = fs::OpenOptions::new().read(true).share_mode(0).open(to.0.join("licenses/a.txt")).unwrap();
        let error = copy_from(&new, &to).unwrap_err().to_string();
        assert!(error.contains("a.txt") && error.ends_with("another program is using it."), "{error}");
        drop(held);
        assert_eq!(to.all(), before);
        assert!([EXE, "README.md", "licenses/a.txt"].iter().all(|f| to.read(f).as_deref() == Some("1")));
        // A first installation that fails leaves nothing.
        let fresh = Temp::new("fresh");
        let missing = [(fresh.0.join("no such file"), PathBuf::from(EXE))];
        assert!(copy_all(&missing, &fresh.0.join("Tern"), true, &|_| {}).is_err());
        assert_eq!(fresh.all(), Vec::<String>::new());
    }

    #[test]
    fn a_file_that_is_in_use_makes_room() {
        let (old, new) = (download("used", "1", &[]), download("using", "2", &[]));
        let to = Temp::new("aside");
        copy_from(&old, &to).unwrap();
        // As a program is held while it runs: it can be renamed but not removed.
        let share = windows::Win32::Storage::FileSystem::FILE_SHARE_READ | windows::Win32::Storage::FileSystem::FILE_SHARE_DELETE;
        let running = fs::OpenOptions::new().read(true).share_mode(share.0).open(to.0.join(EXE)).unwrap();
        copy_from(&new, &to).unwrap();
        assert_eq!(to.read(EXE).as_deref(), Some("2"));
        let mut kept = String::new();
        (&running).read_to_string(&mut kept).unwrap();
        assert_eq!(kept, "1");
    }

    #[test]
    fn a_portable_tern_is_replaced_and_stays_one() {
        let (new, to) = (download("next", "2", &["a.txt", "new.txt"]), Temp::new("portable"));
        for (name, text) in [(EXE, "1"), ("README.md", "1"), ("licenses/a.txt", "1"), ("portable", ""), ("data/main/archive.db", "mine"), ("notes.txt", "mine")] {
            to.write(name, text);
        }
        assert_eq!(kind(&to.0), Kind::Portable);
        replace(&parts(&new.0.join(EXE)), &to.0).unwrap();
        // No list, which would let the uninstaller of another Tern think that this one is its own.
        let all = ["README.md", "data/", "data/main/", "data/main/archive.db", "licenses/", "licenses/a.txt", "licenses/new.txt", "notes.txt", "portable", "tern.exe"];
        assert_eq!(to.all(), all);
        assert!([EXE, "README.md", "licenses/a.txt"].iter().all(|f| to.read(f).as_deref() == Some("2")));
        assert_eq!((to.read("data/main/archive.db").as_deref(), kind(&to.0)), (Some("mine"), Kind::Portable));
        // A file that somebody holds: nothing has changed, and the old one goes on.
        let held = fs::OpenOptions::new().read(true).share_mode(0).open(to.0.join("README.md")).unwrap();
        let error = replace(&parts(&download("third", "3", &[]).0.join(EXE)), &to.0).unwrap_err().to_string();
        assert!(error.contains("README.md") && error.ends_with("another program is using it."), "{error}");
        drop(held);
        assert!(to.all() == all && to.read(EXE).as_deref() == Some("2"));
    }

    #[test]
    fn a_folder_that_is_no_terns_is_left_alone() {
        let (new, to) = (download("other", "2", &[]), Temp::new("loose"));
        to.write(EXE, "somebody built this");
        assert_eq!(kind(&to.0), Kind::Loose);
        assert!(replace(&parts(&new.0.join(EXE)), &to.0).is_err());
        // Nor with a list in it, as long as Windows does not know it as the installed one.
        to.write(LIST, "tern.exe");
        assert_eq!(kind(&to.0), Kind::Loose);
        assert_eq!(to.read(EXE).as_deref(), Some("somebody built this"));
    }

    #[test]
    fn everybody_who_made_room_is_remembered_once() {
        let data = Temp::new("notes");
        for profile in ["main", "work", "demo", "asleep"] {
            data.write(&format!("{profile}/archive.db"), "");
        }
        let words = |line: &str| line.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
        for (profile, line) in [("main", ""), ("work", "--profile work --hidden"), ("demo", "--demo")] {
            leave_note(&data.0.join(profile), &words(line)).unwrap();
        }
        let mut notes = take_notes(&data.0);
        notes.sort();
        assert_eq!(notes, [words(""), words("--demo"), words("--profile work --hidden")]);
        assert_eq!(take_notes(&data.0), Vec::<Vec<String>>::new());
        leave_note(&data.0.join("main"), &[]).unwrap();
        forget_note(&data.0.join("main"));
        assert_eq!(take_notes(&data.0.join("nothing here")).len() + take_notes(&data.0).len(), 0);
    }

    #[test]
    fn a_list_never_leads_out_of_the_folder() {
        let names: Vec<PathBuf> = [EXE, "licenses\\Größe.txt", LIST].iter().map(PathBuf::from).collect();
        assert_eq!(own_files(&list(&names)), names);
        let odd = "# a remark\r\n\r\n..\\x\r\nlicenses\\..\\..\\x\r\nC:\\Windows\\x\r\nC:x\r\n\\x\r\n\\\\server\\share\\x\r\ntern.exe:stream\r\n./x\r\nREADME.md\r\n";
        assert_eq!(own_files(odd), [PathBuf::from("README.md")]);
    }

    #[test]
    fn only_our_own_leftovers_are_leftovers() {
        assert!(is_aside("tern.old0") && is_aside("tern.old12"));
        assert!(!is_aside("tern.old") && !is_aside("tern.old1.txt") && !is_aside("old") && !is_aside("tern.older"));
    }

    #[test]
    fn somebody_elses_readme_is_not_replaced() {
        let (from, to) = (download("from", "1", &[]), Temp::new("project"));
        let parts = parts(&from.0.join(EXE));
        to.write("notes.txt", "mine");
        assert_eq!(in_the_way(&to.0, &parts), None);
        let readme = to.write("README.md", "mine");
        assert_eq!(in_the_way(&to.0, &parts), Some(readme));
        to.write(EXE, "a Tern from before there was a setup");
        assert_eq!(in_the_way(&to.0, &parts), None);
    }

    #[test]
    fn tern_gets_a_folder_of_its_own() {
        let dir = Temp::new("place");
        let name = PRODUCT.as_str();
        assert_eq!(place(dir.0.clone()), dir.0.join(name));
        assert_eq!(place(dir.0.join(name.to_uppercase())), dir.0.join(name.to_uppercase()));
        dir.write(LIST, "");
        assert_eq!(place(dir.0.clone()), dir.0);
    }

    #[test]
    fn windows_is_told_how_to_uninstall() {
        use registry::Value::{Number, Text};
        let entry = entry(Path::new("C:\\Apps & more\\Größe, 1\\Tern"), 86 * 1024 * 1024 + 5);
        let get = |name: &str| &entry.iter().find(|(n, _)| *n == name).unwrap().1;
        let text = |s: &str| Text(s.into());
        assert_eq!(*get("UninstallString"), text("\"C:\\Apps & more\\Größe, 1\\Tern\\tern.exe\" --uninstall"));
        assert_eq!(*get("QuietUninstallString"), text("\"C:\\Apps & more\\Größe, 1\\Tern\\tern.exe\" --uninstall --quiet"));
        assert_eq!(*get("DisplayIcon"), text("C:\\Apps & more\\Größe, 1\\Tern\\tern.exe,0"));
        assert_eq!(*get("EstimatedSize"), Number(86 * 1024));
        assert_eq!(*get("DisplayVersion"), text(env!("CARGO_PKG_VERSION")));
    }

    #[test]
    fn the_registry_keeps_what_it_is_given() {
        let key = format!("Software\\Tern tests {}", std::process::id());
        assert_eq!(registry::text(&key, "a"), None);
        registry::set(&key, "a", registry::Value::Text("C:\\Größe".into())).unwrap();
        registry::set(&key, "b", registry::Value::Number(7)).unwrap();
        assert_eq!(registry::text(&key, "a").as_deref(), Some("C:\\Größe"));
        assert_eq!(registry::text(&key, "b"), None, "not a text");
        registry::remove(&key);
        assert_eq!(registry::text(&key, "a"), None);
    }

    #[test]
    fn a_shortcut_keeps_what_was_changed_about_it() {
        let dir = Temp::new("link");
        let (link, first, second) = (dir.0.join("Größe.lnk"), dir.write("one/tern.exe", ""), dir.write("two/tern.exe", ""));
        // SAFETY: COM ends with the thread of this test.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.unwrap();
        assert_eq!(leads_to(&link), None);
        write_link(&link, &first).unwrap();
        assert!(same(&leads_to(&link).unwrap(), &first));
        let open = || {
            // SAFETY: as in write_link.
            unsafe {
                let shell: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
                shell.cast::<IPersistFile>().unwrap().Load(&HSTRING::from(link.as_path()), STGM_READWRITE).unwrap();
                shell
            }
        };
        // SAFETY: as in write_link.
        unsafe {
            let shell = open();
            shell.SetArguments(&HSTRING::from("--profile work")).unwrap();
            shell.cast::<IPersistFile>().unwrap().Save(&HSTRING::from(link.as_path()), true).unwrap();
        }
        write_link(&link, &second).unwrap();
        assert!(same(&leads_to(&link).unwrap(), &second));
        let mut words = [0u16; 64];
        // SAFETY: as in write_link.
        let id = unsafe {
            let shell = open();
            shell.GetArguments(&mut words).unwrap();
            let id = PROPERTYKEY { fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3), pid: 5 };
            shell.cast::<IPropertyStore>().unwrap().GetValue(&id).unwrap().to_string()
        };
        assert_eq!(String::from_utf16_lossy(&words).trim_end_matches('\0'), "--profile work");
        assert_eq!(id, *APP_ID);
    }

    #[test]
    fn reasons_are_words() {
        let of = |code| reason(&io::Error::from_raw_os_error(code));
        assert_eq!(of(5), "Windows does not allow it.");
        assert_eq!(of(32), "another program is using it.");
        assert_eq!(of(112), "the disk is full.");
        assert!(!of(3).contains("os error") && of(3).ends_with('.') && !of(3).ends_with(".."));
    }
}
