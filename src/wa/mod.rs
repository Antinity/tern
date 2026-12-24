//! The contract between the interface and whatever is talking to WhatsApp.

pub mod card;
pub mod convert;
pub mod demo;
pub mod live;
pub mod tidy;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::model::*;
use crate::store::Store;
pub use live::faces::largest;

/// Why WhatsApp does not talk to this Tern any more. Trying again is no help, a newer one is.
pub const OUTDATED: &str = "WhatsApp no longer accepts this version of Tern. Install the newest version.";

/// What the backend may do on its own, from the preferences.
#[derive(Clone, Debug, PartialEq)]
pub struct Policy {
    pub keep_deleted: bool,
    pub send_read: bool,
    pub send_typing: bool,
    pub appear_online: bool,
    pub link_previews: bool,
    pub auto_images: bool,
    pub auto_voice: bool,
    pub auto_video: bool,
    pub auto_documents: bool,
    pub auto_limit: u64,
    /// Downloaded files older than this many days are removed.
    pub remove_files: Option<i64>,
    pub calls: crate::call::Preferences,
}

impl Policy {
    pub fn of(s: &crate::settings::Settings) -> Self {
        Self {
            keep_deleted: s.keep_deleted,
            send_read: s.send_read,
            send_typing: s.send_typing,
            appear_online: s.appear_online,
            link_previews: s.link_previews,
            auto_images: s.auto_images,
            auto_voice: s.auto_voice,
            auto_video: s.auto_video,
            auto_documents: s.auto_documents,
            auto_limit: s.auto_limit_mb as u64 * 1_000_000,
            remove_files: s.remove_files.days(),
            calls: crate::call::Preferences {
                microphone: s.microphone.clone(),
                speaker: s.speaker.clone(),
                camera: s.camera.clone(),
                ringtone: s.ringtone,
                tone: s.ringtone_sound,
                volume: s.ringtone_volume,
            },
        }
    }

    pub fn downloads(&self, kind: Kind, size: u64) -> bool {
        size <= self.auto_limit
            && match kind {
                Kind::Image | Kind::Sticker => self.auto_images,
                Kind::Voice | Kind::Audio => self.auto_voice,
                Kind::Video | Kind::Gif => self.auto_video,
                Kind::Document => self.auto_documents,
                _ => false,
            }
    }
}

#[derive(Clone, Debug)]
pub enum Upload {
    /// Send as a photo or video when the type allows it. With `hd` a large photo keeps more of its size.
    File { path: PathBuf, caption: String, as_document: bool, hd: bool },
    Voice { ogg: Vec<u8>, seconds: u32, waveform: Vec<u8> },
    Sticker { path: PathBuf },
    /// An MP4 from GIPHY, which plays over and over without a sound.
    Gif { path: PathBuf },
    /// A photo, a video or a voice message that can be opened once.
    Once(Box<Upload>),
}

impl Upload {
    /// The file it is made from, when that may have been put there only for this.
    pub fn source(&self) -> Option<&std::path::Path> {
        match self {
            Self::File { path, .. } | Self::Gif { path } => Some(path),
            Self::Once(upload) => upload.source(),
            Self::Voice { .. } | Self::Sticker { .. } => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemberChange {
    Add,
    Remove,
    Promote,
    Demote,
}

#[derive(Clone, Debug)]
pub enum GroupChange {
    Subject(String),
    Description(String),
    Announce(bool),
    Locked(bool),
    Members(MemberChange, Vec<String>),
    Photo(PathBuf),
}

#[derive(Clone, Debug)]
pub enum Command {
    Policy(Policy),
    PairWithPhone(String),
    Reconnect,
    Logout,
    /// The conversation on screen; presence and pictures follow it.
    Open(String),
    /// Somebody is about to be shown without a picture, perhaps in a group.
    Face { who: String, group: Option<String> },
    /// Tern's window came to the front, or left it.
    Front(bool),
    MarkRead(String),
    MarkUnread(String),
    Send { chat: String, text: String, quote: Option<String>, mentions: Vec<String>, preview: bool },
    SendMedia { chat: String, upload: Upload, quote: Option<String> },
    SendPoll { chat: String, question: String, options: Vec<String>, multiple: bool },
    SendContact { chat: String, name: String, phone: String },
    SendLocation { chat: String, lat: f64, lon: f64, name: String },
    Retry { chat: String, id: String },
    /// `mentions` are the JIDs of everybody the new text names.
    Edit { chat: String, id: String, text: String, mentions: Vec<String> },
    Revoke { chat: String, id: String },
    DeleteForMe { chat: String, id: String },
    React { chat: String, id: String, emoji: String },
    Star { chat: String, id: String, on: bool },
    PinMessage { chat: String, id: String, on: bool },
    Vote { chat: String, id: String, options: Vec<String> },
    /// Presses a button of a business message; `answer` is its number.
    Answer { chat: String, id: String, answer: usize },
    Forward { from: String, ids: Vec<String>, to: Vec<String> },
    Typing { chat: String, activity: Activity },
    Played { chat: String, id: String },
    PinChat { chat: String, on: bool },
    Archive { chat: String, on: bool },
    Mute { chat: String, until: i64 },
    Clear { chat: String },
    DeleteChat { chat: String },
    Ephemeral { chat: String, seconds: u32 },
    Download { chat: String, id: String },
    Older(String),
    Group(String),
    ChangeGroup { group: String, change: GroupChange },
    CreateGroup { subject: String, members: Vec<String> },
    LeaveGroup(String),
    InviteLink { group: String, reset: bool },
    JoinGroup(String),
    Block { jid: String, on: bool },
    /// Looks a phone number up and answers with [`Event::Number`].
    FindNumber(String),
    PostStatus(String),
    /// Looks up the channel behind a link and answers with [`Event::ChannelFound`].
    FindChannel(String),
    FollowChannel(String),
    UnfollowChannel(String),
    SetName(String),
    SetAbout(String),
    SetPhoto(Option<PathBuf>),
    LoadPrivacy,
    SetPrivacy { category: String, value: String },
    /// Calls a person, or a group.
    Call { chat: String, video: bool },
    AnswerCall { id: String, video: bool },
    RejectCall(String),
    HangUp(String),
    MuteCall { id: String, on: bool },
    /// Turns my camera on or off during a call.
    CameraCall { id: String, on: bool },
    Shutdown,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Connection(Connection),
    Me(Me),
    /// The chat list as a whole may have changed.
    Chats,
    /// Messages of one chat changed: new, edited, delivered, downloaded.
    Messages(String),
    /// A live message arrived; the interface decides whether to announce it.
    Arrived { chat: String, id: String, mentions_me: bool },
    Reacted { chat: String, id: String, who: String, emoji: String },
    Activity { chat: String, who: String, activity: Activity },
    Presence { jid: String, presence: Presence },
    Group(GroupInfo),
    InviteLink { group: String, link: String },
    Number { query: String, jid: Option<String> },
    /// What the link leads to: nothing when there is no such channel, or why it could not be looked up.
    ChannelFound { query: String, found: Result<Option<FoundChannel>, String> },
    Privacy(Vec<(String, String)>),
    Syncing(Option<u32>),
    /// The phone answered a request for older messages.
    Older { chat: String, found: bool },
    OpenChat(String),
    /// The call as it is now, every time something about it changes.
    Call(Call),
    /// This call is gone, and what was said about its end has been read.
    CallGone(String),
    DownloadFailed { chat: String, id: String, error: String },
    /// A change to a message was refused; this is what it would have said.
    EditFailed { chat: String, id: String, text: String, mentions: Vec<String> },
    Notice(String),
    Error(String),
}

/// How many files are to be sent and are not in the archive yet: photos are made smaller first, which takes a moment
/// for each of them.
static UNFILED: AtomicUsize = AtomicUsize::new(0);

/// One of them. In the archive it is safe, and leaves after the next start if it has to.
struct Unfiled(());

impl Unfiled {
    fn new() -> Self {
        UNFILED.fetch_add(1, Ordering::SeqCst);
        Self(())
    }
}

impl Drop for Unfiled {
    fn drop(&mut self) {
        UNFILED.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Waits until all of them are safe, though not forever. Whoever ends Tern without this loses them. Blocking.
pub fn wait_for_files() {
    let end = Instant::now() + Duration::from_secs(30);
    while UNFILED.load(Ordering::SeqCst) > 0 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[derive(Clone)]
pub struct Backend(UnboundedSender<Command>);

impl Backend {
    pub fn send(&self, command: Command) {
        // The worker only goes away while the app is closing.
        let _ = self.0.send(command);
    }
}

pub struct Paths {
    pub root: PathBuf,
}

impl Paths {
    pub fn archive(&self) -> PathBuf {
        self.root.join("archive.db")
    }
    pub fn session(&self) -> PathBuf {
        self.root.join("session.db")
    }
    pub fn settings(&self) -> PathBuf {
        self.root.join("settings.json")
    }
    pub fn media(&self) -> PathBuf {
        self.root.join("media")
    }
    pub fn avatars(&self) -> PathBuf {
        self.root.join("avatars")
    }
}

#[derive(Clone)]
pub struct Events(async_channel::Sender<Event>);

impl Events {
    pub fn emit(&self, event: Event) {
        let _ = self.0.try_send(event);
    }
}

/// Starts the backend on its own thread.
pub fn start(paths: Arc<Paths>, store: Arc<Store>, policy: Policy, demo: bool) -> (Backend, async_channel::Receiver<Event>) {
    crate::call::prefer(policy.calls.clone());
    let (tx, rx) = unbounded_channel();
    let (etx, erx) = async_channel::unbounded();
    let events = Events(etx);
    std::thread::Builder::new()
        .name("backend".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("tern-net")
                .enable_all()
                .build()
                .expect("starting the network runtime");
            rt.block_on(async {
                if demo {
                    demo::run(store, events, rx).await
                } else {
                    let failed = events.clone();
                    if let Err(error) = live::run(paths, store, policy, events, rx).await {
                        log::error!("backend stopped: {error:#}");
                        failed.emit(Event::Connection(Connection::Offline(format!("{error:#}"))));
                    }
                }
            });
            rt.shutdown_timeout(std::time::Duration::from_secs(2));
        })
        .expect("starting the backend thread");
    (Backend(tx), erx)
}

pub type Commands = UnboundedReceiver<Command>;
