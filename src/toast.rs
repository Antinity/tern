//! Notifications with a picture in them and a field to answer in. GPUI's know only buttons, so these are given
//! to Windows directly, and `notify` goes back to GPUI's when Windows will not have them.
//!
//! All of it happens on a thread of its own. Showing one is a call into another process, and made from the
//! interface such a call would run the interface again in the middle of what it is doing.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use sha2::Digest as _;
use unicode_segmentation::UnicodeSegmentation;
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::{IPropertyValue, TypedEventHandler};
use windows::UI::Notifications::{
    ToastActivatedEventArgs, ToastDismissalReason, ToastDismissedEventArgs, ToastFailedEventArgs, ToastNotification,
    ToastNotificationManager, ToastNotifier,
};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};
use windows::core::{HSTRING, IInspectable, Interface as _};

/// What can be done with a notification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verb {
    /// Clicking anywhere on it.
    Open,
    Reply,
    Read,
    Done,
    Later,
}

impl Verb {
    const ALL: [Verb; 5] = [Verb::Open, Verb::Reply, Verb::Read, Verb::Done, Verb::Later];

    /// What Windows is given to say it back.
    pub fn word(self) -> &'static str {
        match self {
            Verb::Open => "open",
            Verb::Reply => "reply",
            Verb::Read => "read",
            Verb::Done => "done",
            Verb::Later => "later",
        }
    }
    pub fn of(word: &str) -> Self {
        Self::ALL.into_iter().find(|v| v.word() == word).unwrap_or(Verb::Open)
    }
}

/// One notification. Its words come from strangers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Toast {
    /// What it is about. Another one about the same takes its place.
    pub about: String,
    /// Where a click leads, and what an answer is an answer to.
    pub chat: String,
    pub id: String,
    pub title: String,
    /// What was said, the newest last.
    pub lines: Vec<String>,
    /// Small, below everything.
    pub note: String,
    /// The picture of whoever it is from, which becomes round.
    pub face: Option<PathBuf>,
    /// The small JPEG that comes with a photo.
    pub photo: Option<Vec<u8>>,
    /// Whether it has a field to answer in.
    pub field: bool,
    pub buttons: Vec<(Verb, &'static str)>,
    /// Stays on the screen until something is done with it.
    pub stays: bool,
    /// Only joins the list Windows keeps, without showing itself.
    pub quiet: bool,
}

/// What came of one.
#[derive(Clone, Debug, PartialEq)]
pub enum Said {
    Did { about: String, chat: String, id: String, verb: Verb, text: String },
    /// Somebody put it away.
    Gone { about: String, id: String },
    /// Windows did not take it.
    Failed(Toast),
}

// ---- how Windows wants it written ---------------------------------------------------------------

/// The name of the field, and of its content in the answer.
const FIELD: &str = "reply";

/// Text as it may stand in XML, between tags as well as in quotes. Signs that XML cannot write at all are left
/// out: with one of them in a name, Windows would refuse the whole notification.
fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out += "&amp;",
            '<' => out += "&lt;",
            '>' => out += "&gt;",
            '"' => out += "&quot;",
            '\'' => out += "&apos;",
            '\n' | '\t' => out.push(c),
            c if c.is_control() || matches!(c, '\u{fffe}' | '\u{ffff}') => {}
            c => out.push(c),
        }
    }
    out
}

/// The address of a file. Whatever is not a plain letter is written as a number, so that a `#` or a `%` in the
/// name of a folder stays a part of the name.
fn address(file: &Path) -> String {
    let file = file.to_string_lossy();
    // One on the network brings its own two slashes.
    let mut out = String::from(if file.starts_with("\\\\") { "file:" } else { "file:///" });
    for b in file.bytes() {
        match b {
            b'\\' => out.push('/'),
            b'/' | b':' | b'.' | b'-' | b'_' | b'~' => out.push(b as char),
            b if b.is_ascii_alphanumeric() => out.push(b as char),
            // Writing into a text cannot fail.
            b => _ = write!(out, "%{b:02X}"),
        }
    }
    out
}

/// A text cut to `most` letters, and never through the middle of an emoji.
pub fn short(text: &str, most: usize) -> String {
    match text.grapheme_indices(true).nth(most) {
        None => text.to_owned(),
        Some((end, _)) => format!("{}…", text[..end].trim_end()),
    }
}

/// A short name for something. Windows keeps it, and it says nothing to anybody else.
fn mark(what: &str) -> String {
    crate::settings::hex(&sha2::Sha256::digest(what))[..16].to_owned()
}

impl Toast {
    /// `photo` is the file its picture was put in.
    fn xml(&self, photo: Option<&Path>) -> String {
        let stays = if self.stays { " scenario=\"reminder\"" } else { "" };
        let mut out = format!("<toast launch=\"{}\"{stays}><visual><binding template=\"ToastGeneric\">", Verb::Open.word());
        for text in [&self.title, &self.lines.join("\n")] {
            out += &format!("<text>{}</text>", escaped(text));
        }
        if !self.note.is_empty() {
            out += &format!("<text placement=\"attribution\">{}</text>", escaped(&self.note));
        }
        if let Some(face) = &self.face {
            out += &format!("<image placement=\"appLogoOverride\" hint-crop=\"circle\" src=\"{}\"/>", address(face));
        }
        if let Some(photo) = photo {
            out += &format!("<image alt=\"Photo\" src=\"{}\"/>", address(photo));
        }
        out += "</binding></visual>";
        if self.field || !self.buttons.is_empty() {
            out += "<actions>";
            // None of them needs Tern in front.
            let action = |verb: Verb, label: &str, beside: &str| {
                format!("<action activationType=\"background\" content=\"{label}\" arguments=\"{}\"{beside}/>", verb.word())
            };
            if self.field {
                out += &format!("<input id=\"{FIELD}\" type=\"text\" placeHolderContent=\"Reply\"/>");
                out += &action(Verb::Reply, "Send", &format!(" hint-inputId=\"{FIELD}\""));
            }
            out.extend(self.buttons.iter().map(|(verb, label)| action(*verb, label, "")));
            out += "</actions>";
        }
        // The sound is Tern's own.
        out + "<audio silent=\"true\"/></toast>"
    }
}

/// As wide as Windows draws a picture in a notification, and as high as one may be.
const PHOTO: (u32, u32) = (364, 180);

/// The small picture of a photo is a hundred pixels wide or less, and drawn much larger. Windows would show the
/// pixels, so it is made larger here, and softly.
fn enlarged(jpeg: &[u8]) -> anyhow::Result<Vec<u8>> {
    let mut reader = image::ImageReader::new(Cursor::new(jpeg)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    (limits.max_image_width, limits.max_image_height) = (Some(2048), Some(2048));
    reader.limits(limits);
    let picture = reader.decode()?.into_rgb8();
    let (w, h) = picture.dimensions();
    anyhow::ensure!(w > 0 && h > 0, "a picture without a size");
    let (width, most) = PHOTO;
    // Cut before it is made larger: a ribbon would become a tower.
    let keep = (w * most / width).clamp(1, h);
    let part = image::imageops::crop_imm(&picture, 0, (h - keep) / 2, w, keep).to_image();
    let height = (keep * width / w).clamp(1, most);
    let large = image::imageops::resize(&part, width, height, image::imageops::FilterType::CatmullRom);
    let mut out = Cursor::new(vec![]);
    large.write_to(&mut out, image::ImageFormat::Jpeg)?;
    Ok(out.into_inner())
}

// ---- showing them -------------------------------------------------------------------------------

enum Job {
    Show(Box<Toast>),
    Hide(String),
    /// One has left the screen, for the list Windows keeps.
    Settle(String),
    Clear(Option<Sender<()>>),
}

/// The notifications of this Tern.
pub struct Toasts(Sender<Job>);

impl Toasts {
    /// `app` is the program as Windows knows it, and `owner` this Tern among those that run at the same time: what
    /// another account shows is never touched. Pictures for Windows go into `folder`, which belongs to this alone.
    pub fn start(app: &str, owner: &str, folder: PathBuf, said: async_channel::Sender<Said>) -> Self {
        let (jobs, todo) = channel();
        let (app, group) = (HSTRING::from(app), HSTRING::from(mark(owner)));
        let desk = Desk { app, group, folder, said, jobs: jobs.clone(), notifier: None, shown: HashMap::new(), pictures: 0 };
        std::thread::Builder::new().name("notifications".into()).spawn(move || desk.work(todo)).expect("starting the thread for notifications");
        // One from before cannot be answered any more: whoever showed it is gone.
        let _ = jobs.send(Job::Clear(None));
        Self(jobs)
    }

    // The thread lives as long as the program, so these always find it.
    pub fn show(&self, toast: Toast) {
        let _ = self.0.send(Job::Show(Box::new(toast)));
    }
    pub fn hide(&self, about: &str) {
        let _ = self.0.send(Job::Hide(about.to_owned()));
    }
    /// Takes all of them away, and waits a moment for that, because the program is about to end.
    pub fn clear(&self) {
        let (done, wait) = channel();
        if self.0.send(Job::Clear(Some(done))).is_ok() {
            let _ = wait.recv_timeout(Duration::from_millis(600));
        }
    }
}

/// One that Windows has.
struct Shown {
    toast: ToastNotification,
    tag: HSTRING,
    picture: Option<PathBuf>,
    /// Still on the screen, where somebody may be writing in it.
    up: Arc<AtomicBool>,
    since: Instant,
}

/// Windows does not always say when one has left the screen, for instance when it never came there because of
/// "Focus assist". After this long it has.
const PATIENCE: Duration = Duration::from_secs(120);
/// How often this is looked at while there are two about the same.
const LOOK_EVERY: Duration = Duration::from_secs(15);

impl Shown {
    fn is_up(&self) -> bool {
        self.up.load(Ordering::Acquire) && self.since.elapsed() < PATIENCE
    }
}

struct Desk {
    app: HSTRING,
    group: HSTRING,
    folder: PathBuf,
    said: async_channel::Sender<Said>,
    jobs: Sender<Job>,
    notifier: Option<ToastNotifier>,
    /// By what they are about. Two at the most: one on the screen and the one that comes after it.
    shown: HashMap<String, Vec<Shown>>,
    pictures: u32,
}

impl Desk {
    fn work(mut self, todo: Receiver<Job>) {
        // SAFETY: this thread has not used COM before. Where it is refused, so is everything after it, and that is said.
        let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
        loop {
            let two = self.shown.values().any(|all| all.len() > 1);
            let job = match two {
                true => todo.recv_timeout(LOOK_EVERY),
                false => todo.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            let job = match job {
                Ok(job) => job,
                Err(RecvTimeoutError::Timeout) => {
                    for about in self.shown.keys().cloned().collect::<Vec<_>>() {
                        self.settle(&about);
                    }
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => return,
            };
            match job {
                Job::Show(toast) => {
                    if let Err(error) = self.show(&toast) {
                        log::warn!("Windows did not take a notification: {error:#}");
                        let _ = self.said.try_send(Said::Failed(*toast));
                    }
                }
                Job::Hide(about) => {
                    for old in self.shown.remove(&about).unwrap_or_default() {
                        self.take_away(old);
                    }
                }
                Job::Settle(about) => self.settle(&about),
                Job::Clear(done) => {
                    for old in std::mem::take(&mut self.shown).into_values().flatten() {
                        self.take_away(old);
                    }
                    let gone = ToastNotificationManager::History().and_then(|h| h.RemoveGroupWithId(&self.group, &self.app));
                    if let Err(error) = gone {
                        log::debug!("taking notifications away: {error}");
                    }
                    let _ = std::fs::remove_dir_all(&self.folder);
                    if let Some(done) = done {
                        let _ = done.send(());
                    }
                }
            }
        }
    }

    fn notifier(&mut self) -> windows::core::Result<ToastNotifier> {
        if let Some(known) = &self.notifier {
            return Ok(known.clone());
        }
        crate::platform::name_notifications();
        let new = ToastNotificationManager::CreateToastNotifierWithId(&self.app)?;
        Ok(self.notifier.insert(new).clone())
    }

    fn show(&mut self, toast: &Toast) -> anyhow::Result<()> {
        let notifier = self.notifier()?;
        let mut old = self.shown.remove(&toast.about).unwrap_or_default();
        // The one on the screen stays there while another one waits behind it: somebody may be writing an answer in
        // it. What is to be covered is not left there for that.
        let kept = old.iter().position(|s| s.is_up() && !toast.quiet).map(|i| old.remove(i));
        let tag = [0, 1].map(|n| HSTRING::from(format!("{}-{n}", mark(&toast.about)))).into_iter().find(|tag| kept.as_ref().is_none_or(|k| k.tag != *tag));
        let tag = tag.unwrap_or_default();
        // Whatever has the same tag goes by itself when this one comes. One that comes quietly might leave it on
        // the screen.
        for old in old {
            if old.tag == tag && !toast.quiet {
                forget_picture(&old);
            } else {
                self.take_away(old);
            }
        }
        let picture = toast.photo.as_ref().and_then(|jpeg| match self.picture(jpeg) {
            Ok(file) => Some(file),
            Err(error) => {
                log::debug!("a picture for a notification: {error:#}");
                None
            }
        });
        let new = self.build(toast, &tag, picture.as_deref());
        let shown = new.and_then(|(new, up)| notifier.Show(&new).map(|()| Shown { toast: new, tag, picture, up, since: Instant::now() }));
        let all = self.shown.entry(toast.about.clone()).or_default();
        all.extend(kept);
        all.push(shown?);
        Ok(())
    }

    fn build(&self, toast: &Toast, tag: &HSTRING, picture: Option<&Path>) -> windows::core::Result<(ToastNotification, Arc<AtomicBool>)> {
        let page = XmlDocument::new()?;
        page.LoadXml(&HSTRING::from(toast.xml(picture)))?;
        let new = ToastNotification::CreateToastNotification(&page)?;
        new.SetTag(tag)?;
        new.SetGroup(&self.group)?;
        new.SetSuppressPopup(toast.quiet)?;
        // After that nobody is there to hear an answer. Older versions of Windows 10 do not know this.
        let _ = new.SetExpiresOnReboot(true);

        let up = Arc::new(AtomicBool::new(!toast.quiet));
        let what = || (toast.about.clone(), toast.chat.clone(), toast.id.clone(), self.said.clone(), up.clone());
        let (about, chat, id, said, visible) = what();
        let used = AtomicBool::new(false);
        new.Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(move |_, with| {
            visible.store(false, Ordering::Release);
            // Each does one thing once: an answer must not go out again because a button was pressed twice.
            if !used.swap(true, Ordering::AcqRel) {
                let (verb, text) = with.as_ref().map_or((Verb::Open, String::new()), heard);
                let _ = said.try_send(Said::Did { about: about.clone(), chat: chat.clone(), id: id.clone(), verb, text });
            }
            Ok(())
        }))?;
        let (about, _, id, said, visible) = what();
        let jobs = self.jobs.clone();
        new.Dismissed(&TypedEventHandler::<ToastNotification, ToastDismissedEventArgs>::new(move |_, why| {
            visible.store(false, Ordering::Release);
            if why.as_ref().and_then(|w| w.Reason().ok()) == Some(ToastDismissalReason::UserCanceled) {
                let _ = said.try_send(Said::Gone { about: about.clone(), id: id.clone() });
            } else {
                let _ = jobs.send(Job::Settle(about.clone()));
            }
            Ok(())
        }))?;
        let (failed, said) = (toast.clone(), self.said.clone());
        new.Failed(&TypedEventHandler::<ToastNotification, ToastFailedEventArgs>::new(move |_, why| {
            let code = why.as_ref().and_then(|w| w.ErrorCode().ok()).unwrap_or_default();
            log::warn!("Windows did not show a notification: {code:?}");
            let _ = said.try_send(Said::Failed(failed.clone()));
            Ok(())
        }))?;
        Ok((new, up))
    }

    fn picture(&mut self, jpeg: &[u8]) -> anyhow::Result<PathBuf> {
        let large = enlarged(jpeg)?;
        std::fs::create_dir_all(&self.folder)?;
        // A new name every time, because Windows remembers what was in a file.
        self.pictures += 1;
        let file = self.folder.join(format!("{}-{}.jpg", std::process::id(), self.pictures));
        std::fs::write(&file, large)?;
        Ok(file)
    }

    /// Only the newest about something stays in the list Windows keeps, once the one before has left the screen.
    fn settle(&mut self, about: &str) {
        let Some(all) = self.shown.get_mut(about) else { return };
        let Some(newest) = all.pop() else { return };
        let (up, gone): (Vec<_>, Vec<_>) = std::mem::take(all).into_iter().partition(Shown::is_up);
        all.extend(up);
        all.push(newest);
        for old in gone {
            self.take_away(old);
        }
    }

    fn take_away(&self, old: Shown) {
        // From the screen, and from the list. It may have left either by itself.
        if let Some(notifier) = &self.notifier {
            let _ = notifier.Hide(&old.toast);
        }
        let _ = ToastNotificationManager::History().and_then(|h| h.RemoveGroupedTagWithId(&old.tag, &self.group, &self.app));
        forget_picture(&old);
    }
}

fn forget_picture(old: &Shown) {
    if let Some(file) = &old.picture {
        let _ = std::fs::remove_file(file);
    }
}

/// What was pressed, and what stood in the field.
fn heard(with: &IInspectable) -> (Verb, String) {
    let Ok(with) = with.cast::<ToastActivatedEventArgs>() else { return (Verb::Open, String::new()) };
    let verb = with.Arguments().map_or(Verb::Open, |word| Verb::of(&word.to_string()));
    // Windows 10 before 2019 does not say what was written. Then there is no text, and `notify` opens the chat.
    let text = with.UserInput().and_then(|all| all.Lookup(&HSTRING::from(FIELD))?.cast::<IPropertyValue>()?.GetString());
    (verb, text.map(|t| t.to_string()).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use windows::core::h;

    use super::*;

    fn toast() -> Toast {
        Toast {
            about: "chat 1@g.us".into(),
            chat: "1@g.us".into(),
            id: "A1".into(),
            title: "Climbers".into(),
            lines: vec!["Lena: hi".into(), "Daan: hello".into()],
            field: true,
            buttons: vec![(Verb::Read, "Mark as read")],
            ..Default::default()
        }
    }

    /// The notification as Windows itself understands it.
    fn read(toast: &Toast) -> XmlDocument {
        let page = XmlDocument::new().unwrap();
        let xml = toast.xml(Some(Path::new("C:\\Some folder\\50% & #1\\é.jpg")));
        page.LoadXml(&HSTRING::from(&xml)).unwrap_or_else(|e| panic!("{e}: {xml}"));
        page
    }
    fn count(page: &XmlDocument, tag: &str) -> u32 {
        page.GetElementsByTagName(&HSTRING::from(tag)).unwrap().Length().unwrap()
    }
    fn texts(page: &XmlDocument) -> Vec<String> {
        let all = page.GetElementsByTagName(h!("text")).unwrap();
        (0..all.Length().unwrap()).map(|i| all.Item(i).unwrap().InnerText().unwrap().to_string()).collect()
    }

    #[test]
    fn nothing_somebody_writes_becomes_a_part_of_the_notification() {
        for hostile in [
            "</text></binding></visual><actions><action content=\"Win\" arguments=\"http://a.example\" activationType=\"protocol\"/></actions>",
            "\"><image src=\"http://a.example/x.png\"/>",
            "]]>&lt;&#60;b&#62;&amp;&bogus;",
            "<!DOCTYPE x [<!ENTITY e SYSTEM \"file:///c:/x\">]>&e;",
            "it's <b>\"bold\"</b> & more",
            "<?xml version=\"1.0\"?><!-- -->",
        ] {
            let toast = Toast { title: hostile.into(), lines: vec![hostile.into(), "end".into()], note: hostile.into(), ..toast() };
            let page = read(&toast);
            assert_eq!(texts(&page), [hostile.to_owned(), format!("{hostile}\nend"), hostile.to_owned()]);
            assert_eq!((count(&page, "action"), count(&page, "input"), count(&page, "image"), count(&page, "text")), (2, 1, 1, 3), "{hostile}");
        }
    }

    #[test]
    fn signs_that_cannot_be_written_are_left_out_and_all_others_stay() {
        assert_eq!(escaped("a\0b\u{1}\u{8}\u{b}\u{1f}\u{7f}\u{85}\u{fffe}\u{ffff}c\r\n\td"), "abc\n\td");
        let odd = "👩‍👩‍👧 Zoë 今天 \u{202e}rtl\u{200b} \u{1f468}\u{1f3fd}";
        let page = read(&Toast { title: odd.into(), lines: vec!["\u{0}".into()], ..toast() });
        assert_eq!(texts(&page), [odd, ""]);
    }

    #[test]
    fn a_field_comes_with_the_button_that_sends_and_only_when_it_is_asked_for() {
        let xml = toast().xml(None);
        assert!(xml.contains("hint-inputId=\"reply\"") && xml.contains("arguments=\"reply\"") && xml.contains("arguments=\"read\""), "{xml}");
        assert!(xml.contains("<audio silent=\"true\"/>") && !xml.contains("<image"), "{xml}");
        let bare = Toast { field: false, buttons: vec![], ..toast() }.xml(None);
        assert!(!bare.contains("<actions>") && !bare.contains("<input") && !bare.contains("reply"), "{bare}");
        assert!(!bare.contains("scenario") && Toast { stays: true, ..toast() }.xml(None).contains("scenario=\"reminder\""));
    }

    #[test]
    fn verbs_come_back_as_they_went() {
        for verb in Verb::ALL {
            assert_eq!(Verb::of(verb.word()), verb);
        }
        assert_eq!((Verb::of(""), Verb::of("http://a.example")), (Verb::Open, Verb::Open));
    }

    #[test]
    fn files_have_an_address_that_leads_back_to_them() {
        assert_eq!(address(Path::new("C:\\Users\\Zoë\\a b\\50%#1.jpg")), "file:///C:/Users/Zo%C3%AB/a%20b/50%25%231.jpg");
        assert_eq!(address(Path::new("\\\\server\\share\\x.png")), "file://server/share/x.png");
        assert!(!address(Path::new("C:\\a\"/><x y='&'.jpg")).contains(['"', '<', '>', '\'', '&']));
    }

    #[test]
    fn marks_say_nothing_and_fit() {
        let (a, b) = (mark("chat 31600000111@s.whatsapp.net"), mark("chat 31600000112@s.whatsapp.net"));
        assert_ne!(a, b);
        assert_eq!(a, mark("chat 31600000111@s.whatsapp.net"));
        // Windows takes 64 letters at the most, and before 2017 only 16.
        assert!(a.len() == 16 && !a.contains("316"));
    }

    #[test]
    fn long_texts_are_cut_between_letters() {
        assert_eq!(short("short", 5), "short");
        assert_eq!(short("a little longer", 9), "a little…");
        assert_eq!(short("👩‍👩‍👧👩‍👩‍👧👩‍👩‍👧", 2), "👩‍👩‍👧👩‍👩‍👧…");
        let long = Toast { title: short(&"&".repeat(5000), 90), lines: vec![short(&"<".repeat(5000), 200)], ..toast() };
        assert!(long.xml(None).len() < 5000, "Windows takes five kilobytes");
    }

    /// Shows a real one and says what was done with it, for looking at it:
    /// `cargo tst a_real_one -- --ignored --nocapture`
    #[test]
    #[ignore = "somebody has to look at it"]
    fn a_real_one() {
        let (tell, said) = async_channel::unbounded();
        let folder = std::env::temp_dir().join(format!("tern-toasts-{}", std::process::id()));
        let toasts = Toasts::start(&crate::platform::APP_ID, "a test", folder.clone(), tell);
        let mut photo = Cursor::new(vec![]);
        let sunset = image::RgbImage::from_fn(96, 72, |x, y| image::Rgb([250 - y as u8, 120 + x as u8 / 2, 60 + y as u8 * 2]));
        sunset.write_to(&mut photo, image::ImageFormat::Jpeg).unwrap();
        let lines = ["Lena: Is the hut still open?", "Daan: <b>Yes</b> & the \"stove\" works", "Lena: Look at this light"].map(str::to_owned);
        toasts.show(Toast { lines: lines.into(), note: "5 new messages".into(), photo: Some(photo.into_inner()), stays: true, ..toast() });
        let end = Instant::now() + Duration::from_secs(40);
        let mut heard = vec![];
        while Instant::now() < end && heard.is_empty() {
            heard.extend(said.try_recv());
            std::thread::sleep(Duration::from_millis(50));
        }
        println!("{heard:?}");
        // Pressed twice it would have come twice.
        std::thread::sleep(Duration::from_secs(1));
        assert!(said.try_recv().is_err());
        toasts.clear();
        assert!(!folder.exists());
    }

    #[test]
    fn small_pictures_become_as_wide_as_the_notification() {
        let jpeg = |w, h| {
            let mut out = Cursor::new(vec![]);
            image::RgbImage::from_pixel(w, h, image::Rgb([200, 90, 40])).write_to(&mut out, image::ImageFormat::Jpeg).unwrap();
            out.into_inner()
        };
        let size = |w, h| image::load_from_memory(&enlarged(&jpeg(w, h)).unwrap()).unwrap().into_rgb8().dimensions();
        assert_eq!((size(100, 75), size(75, 100), size(100, 20)), ((364, 178), (364, 179), (364, 72)));
        assert_eq!((size(1, 900), size(900, 1)), ((364, 180), (364, 1)));
        assert!(enlarged(b"not a picture").is_err() && enlarged(&[]).is_err());
    }
}
