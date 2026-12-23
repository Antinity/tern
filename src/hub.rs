//! The app's model: what every screen reads, and the one place commands leave from.
//!
//! The backend writes the archive first and then says what changed; the hub re-reads it and tells
//! the screens. Preferences that only concern this computer (folders, notes, looks) are written here.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{App, AppContext, Context, Entity, EventEmitter, Global, Task};

use crate::audio::{self, Player};
use crate::model::*;
use crate::settings::ActiveSettings;
use crate::store::{Flag, Store, name_mentions};
use crate::theme::ChatLook;
use crate::wa::{Backend, Command, Event, Policy, Upload};

/// What a screen may want to react to. The data itself is read from the hub or the store.
#[derive(Clone, Debug, PartialEq)]
pub enum HubEvent {
    /// The list of chats, or anything a row shows, changed.
    Chats,
    /// Messages of this chat were added, edited, delivered, downloaded or removed.
    Messages(String),
    Arrived { chat: String, id: String, mentions_me: bool },
    Reacted { chat: String, id: String, who: String, emoji: String },
    /// Someone started or stopped typing in this chat.
    Activity(String),
    Presence(String),
    Group(String),
    Connection,
    Older { chat: String, found: bool },
    InviteLink { group: String, link: String },
    Number { query: String, jid: Option<String> },
    ChannelFound { query: String, found: Result<Option<FoundChannel>, String> },
    Privacy,
    /// A call started, changed or ended.
    Call,
    /// Voice playback started, moved or stopped.
    Voice,
    OpenChat(String),
    DownloadFailed { chat: String, id: String, error: String },
    /// What was written to change a message in this chat waits in [`Hub::refused`].
    EditFailed(String),
    /// A message is being held back so it can still be taken back.
    Held(u64),
    Notice(String),
    Error(String),
}

/// A sent message inside its undo window.
pub struct Held {
    pub token: u64,
    pub written: Written,
    command: Command,
    _timer: Task<()>,
}

/// A change to a message that did not go through, to be tried again.
pub struct Refused {
    pub id: String,
    pub text: String,
    pub mentions: Vec<String>,
}

/// What is playing, if anything.
#[derive(Clone, Debug, PartialEq)]
pub struct NowPlaying {
    pub chat: String,
    pub id: String,
    pub seconds: u32,
}

pub struct Hub {
    pub store: Arc<Store>,
    pub demo: bool,
    pub root: PathBuf,
    backend: Backend,

    pub me: Me,
    pub connection: Connection,
    /// Percent done while the phone sends history.
    pub syncing: Option<u32>,
    pub chats: Vec<Arc<Chat>>,
    by_jid: HashMap<String, usize>,
    /// The channels I follow. They are in none of the lists and counts of chats.
    pub channels: Vec<Arc<Channel>>,
    pub folders: Vec<Folder>,
    pub blocked: HashSet<String>,
    pub presence: HashMap<String, Presence>,
    activity: HashMap<String, Vec<(String, Activity, Instant)>>,
    pub groups: HashMap<String, Arc<GroupInfo>>,
    pub privacy: Vec<(String, String)>,
    pub call: Option<Call>,
    downloading: HashSet<(String, String)>,
    pub held: Vec<Held>,
    /// The last one of every chat, until its composer takes it back.
    pub refused: HashMap<String, Refused>,
    next_token: u64,

    /// The conversation on screen in a focused window; its messages are read and never announced.
    open: Option<String>,
    /// Chats where somebody waits for an answer of mine.
    pub waiting: HashSet<String>,
    /// When a chat was last announced and for which message, until somebody has looked.
    pub told: HashMap<String, (i64, String)>,
    /// Tern waits for its passcode, and until then says nothing about anybody. The shell sets this.
    pub locked: bool,
    /// My own picture.
    pub face: Option<String>,
    /// Whose picture was missing on the screen, and when that was last said.
    faceless: RefCell<HashMap<String, Instant>>,
    /// Pictures that were looked for in the archive since it last changed.
    faces: RefCell<HashMap<String, Option<String>>>,

    player: Player,
    pub playing: Option<NowPlaying>,
    /// The note asked for last; reading it from the disk takes a moment.
    wanted: Option<(String, String)>,
    ticker: Option<Task<()>>,

    dirty_since: Option<Instant>,
    reload: Option<Task<()>>,
}

impl EventEmitter<HubEvent> for Hub {}

struct HubGlobal(Entity<Hub>);
impl Global for HubGlobal {}

pub trait ActiveHub {
    fn hub(&self) -> Entity<Hub>;
}
impl ActiveHub for App {
    fn hub(&self) -> Entity<Hub> {
        self.global::<HubGlobal>().0.clone()
    }
}

/// How long a "typing…" lasts when the other side never says it stopped.
const TYPING_TTL: Duration = Duration::from_secs(12);
/// How often the same missing picture is asked for again. The backend knows when that makes sense.
const FACELESS: Duration = Duration::from_secs(30);
/// Reading every chat is cheap but not free, and a history sync announces thousands of changes.
const RELOAD_EVERY: Duration = Duration::from_millis(120);
/// Whoever has waited longer than this for an answer does not any more.
const PATIENCE: i64 = 14 * 86_400;

impl Hub {
    pub fn install(
        store: Arc<Store>,
        backend: Backend,
        events: async_channel::Receiver<Event>,
        root: PathBuf,
        demo: bool,
        cx: &mut App,
    ) -> Entity<Hub> {
        let hub = cx.new(|cx| {
            cx.spawn(async move |this, cx| {
                while let Ok(first) = events.recv().await {
                    let mut batch = vec![first];
                    while let Ok(next) = events.try_recv() {
                        batch.push(next);
                    }
                    if this.update(cx, |hub: &mut Hub, cx| hub.apply(batch, cx)).is_err() {
                        break;
                    }
                }
            })
            .detach();
            let mut hub = Hub {
                me: Me {
                    jid: store.get("me").unwrap_or_default(),
                    lid: store.get("me_lid").unwrap_or_default(),
                    name: store.get("me_name").unwrap_or_default(),
                },
                store,
                demo,
                root,
                backend,
                connection: Connection::Starting,
                syncing: None,
                chats: vec![],
                by_jid: HashMap::new(),
                channels: vec![],
                folders: vec![],
                blocked: HashSet::new(),
                presence: HashMap::new(),
                activity: HashMap::new(),
                groups: HashMap::new(),
                privacy: vec![],
                call: None,
                downloading: HashSet::new(),
                held: vec![],
                refused: HashMap::new(),
                next_token: 1,
                open: None,
                waiting: HashSet::new(),
                told: HashMap::new(),
                // Until the window is there, which may be after the first messages.
                locked: cx.settings().lock_code.is_some(),
                face: None,
                faceless: RefCell::default(),
                faces: RefCell::default(),
                player: Player::default(),
                playing: None,
                wanted: None,
                ticker: None,
                dirty_since: None,
                reload: None,
            };
            hub.reload_chats(cx);
            hub
        });
        cx.set_global(HubGlobal(hub.clone()));
        hub
    }

    pub fn send(&self, command: Command) {
        self.backend.send(command);
    }

    /// The picture of a person or a group as it is by now. Lists and dialogs hold on to what they read when they
    /// were opened, and this is where the rest comes from.
    pub fn face_of(&self, jid: &str) -> Option<String> {
        if let Some(face) = self.chat(jid).and_then(|c| c.avatar.clone()) {
            return Some(face);
        }
        let look = || self.store.contact(jid).ok().flatten().and_then(|c| c.avatar);
        self.faces.borrow_mut().entry(jid.to_owned()).or_insert_with(look).clone()
    }

    /// Somebody is about to be drawn without a picture. This comes from every frame that shows them, and is
    /// passed on now and then.
    pub fn miss_face(&self, jid: &str) {
        if !["@s.whatsapp.net", "@lid", "@g.us"].iter().any(|kind| jid.ends_with(kind)) {
            return;
        }
        let mut faceless = self.faceless.borrow_mut();
        if faceless.get(jid).is_none_or(|said| said.elapsed() > FACELESS) {
            faceless.insert(jid.to_owned(), Instant::now());
            // WhatsApp answers for strangers when it hears which group one shares with them.
            let shared = self.open.as_ref().filter(|open| {
                let group = self.groups.get(*open);
                open.ends_with("@g.us") && *open != jid && group.is_none_or(|g| g.members.iter().any(|m| m.jid == jid))
            });
            self.send(Command::Face { who: jid.to_owned(), group: shared.cloned() });
        }
    }

    /// Tells the backend about changed preferences.
    pub fn sync_policy(&self, cx: &App) {
        self.send(Command::Policy(Policy::of(cx.settings())));
    }

    // ---- reading ----------------------------------------------------------------------------

    /// A chat, or what a channel has in common with one.
    pub fn chat(&self, jid: &str) -> Option<Arc<Chat>> {
        let chat = self.by_jid.get(jid).and_then(|&i| self.chats.get(i)).cloned();
        chat.or_else(|| self.channel(jid).map(|c| c.chat.clone()))
    }

    pub fn channel(&self, jid: &str) -> Option<&Arc<Channel>> {
        self.channels.iter().find(|c| c.chat.jid == jid)
    }

    /// A chat's or person's name, however little is known about them.
    pub fn name(&self, jid: &str) -> String {
        match self.chat(jid) {
            Some(c) if !c.name.is_empty() => c.name.clone(),
            _ if jid == self.me.jid && !self.me.name.is_empty() => self.me.name.clone(),
            _ => self.store.name_of(jid),
        }
    }

    pub fn is_me(&self, jid: &str) -> bool {
        !jid.is_empty() && (jid == self.me.jid || jid == self.me.lid)
    }

    pub fn is_online(&self) -> bool {
        self.connection == Connection::Online
    }

    /// Unread messages in chats that are neither muted, archived nor locked.
    pub fn unread_total(&self) -> u32 {
        let now = now();
        self.chats
            .iter()
            .filter(|c| !c.archived && !c.locked && (!c.is_muted(now) || c.mentions > 0))
            .map(|c| c.unread.max(c.marked_unread as u32))
            .sum()
    }

    /// Who is typing or recording here, newest first.
    pub fn activity(&self, chat: &str) -> Option<(&str, Activity)> {
        self.activity
            .get(chat)?
            .iter()
            .rev()
            .find(|(_, a, at)| *a != Activity::Idle && at.elapsed() < TYPING_TTL)
            .map(|(who, a, _)| (who.as_str(), *a))
    }

    pub fn chat_look(&self, jid: &str) -> ChatLook {
        self.chat(jid)
            .and_then(|c| c.appearance.as_deref().and_then(|j| serde_json::from_str(j).ok()))
            .unwrap_or_default()
    }

    pub fn is_downloading(&self, chat: &str, id: &str) -> bool {
        self.downloading.contains(&(chat.to_owned(), id.to_owned()))
    }

    /// Where pasted pictures, recordings and exports-in-progress are kept.
    pub fn media_dir(&self) -> PathBuf {
        self.root.join("media")
    }

    // ---- sending ----------------------------------------------------------------------------

    /// Sends text, or holds it for as long as it may still be taken back. The chat's draft is left
    /// alone: this is also how a status is answered.
    pub fn send_text(&mut self, chat: &str, text: String, quote: Option<String>, mentions: Vec<String>, cx: &mut Context<Self>) {
        let s = cx.settings();
        let (hold, preview) = (s.undo_send, s.link_previews);
        if hold == 0 {
            self.send(Command::Send { chat: chat.to_owned(), text, quote, mentions, preview });
            return;
        }
        let written = self.written(chat, &text, &mentions, quote.clone());
        let command = Command::Send { chat: chat.to_owned(), text, quote, mentions, preview };
        let token = self.next_token;
        self.next_token += 1;
        let wait = Duration::from_secs(hold as u64);
        let timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update(cx, |hub, cx| hub.release(token, cx)).ok();
        });
        self.held.push(Held { token, written, command, _timer: timer });
        cx.emit(HubEvent::Held(token));
    }

    /// The reverse of what a composer does when it sends: people get their names back.
    fn written(&self, chat: &str, text: &str, mentions: &[String], quote: Option<String>) -> Written {
        // The composer names people as the list of the group does.
        let members = self.groups.get(chat).map(|g| g.members.as_slice()).unwrap_or_default();
        let name = |jid: &String| members.iter().find(|m| m.jid == *jid).map_or_else(|| self.name(jid), |m| m.name.clone());
        let people: Vec<(String, String)> = mentions.iter().map(|jid| (name(jid), jid.clone())).collect();
        let named: Vec<_> = people.iter().map(|(name, jid)| (user_of(jid).to_owned(), name.clone())).collect();
        Written { chat: chat.to_owned(), text: name_mentions(text, &named), people, quote }
    }

    fn release(&mut self, token: u64, cx: &mut Context<Self>) {
        if let Some(i) = self.held.iter().position(|h| h.token == token) {
            let held = self.held.remove(i);
            self.backend.send(held.command);
            cx.notify();
        }
    }

    /// Takes a held message back, so it can be written again.
    pub fn take_back(&mut self, token: u64, cx: &mut Context<Self>) -> Option<Written> {
        let i = self.held.iter().position(|h| h.token == token)?;
        let held = self.held.remove(i);
        cx.notify();
        Some(held.written)
    }

    /// Nothing may be lost because the app is closing.
    pub fn flush(&mut self) {
        for held in self.held.drain(..) {
            self.backend.send(held.command);
        }
    }

    pub fn send_media(&self, chat: &str, upload: Upload, quote: Option<String>) {
        self.send(Command::SendMedia { chat: chat.to_owned(), upload, quote });
    }

    pub fn download(&mut self, chat: &str, id: &str, cx: &mut Context<Self>) {
        if self.downloading.insert((chat.to_owned(), id.to_owned())) {
            self.send(Command::Download { chat: chat.to_owned(), id: id.to_owned() });
            cx.emit(HubEvent::Messages(chat.to_owned()));
        }
    }

    // ---- what is on screen --------------------------------------------------------------------

    /// The conversation being looked at. Passing `None` when the window loses focus is what makes
    /// messages stay unread and get announced.
    pub fn set_open(&mut self, chat: Option<String>, cx: &mut Context<Self>) {
        if self.open == chat {
            return;
        }
        self.open = chat;
        if let Some(chat) = self.open.clone() {
            self.told.remove(&chat);
            self.send(Command::Open(chat.clone()));
            self.mark_read(&chat, cx);
        }
        // What was announced about it has been seen now.
        cx.notify();
    }

    pub fn set_locked_up(&mut self, on: bool, cx: &mut Context<Self>) {
        self.locked = on;
        cx.notify();
    }

    pub fn open_chat(&self) -> Option<&str> {
        self.open.as_deref()
    }

    pub fn mark_read(&mut self, chat: &str, _cx: &mut Context<Self>) {
        if self.chat(chat).is_some_and(|c| c.unread > 0 || c.marked_unread) {
            self.send(Command::MarkRead(chat.to_owned()));
        }
    }

    // ---- facts that stay on this computer -------------------------------------------------------

    fn local(&mut self, result: anyhow::Result<()>, cx: &mut Context<Self>) {
        match result {
            Ok(()) => self.reload_chats(cx),
            Err(error) => {
                log::error!("saving: {error:#}");
                cx.emit(HubEvent::Error(format!("This could not be saved: {error}")));
            }
        }
    }

    /// Keeps what is being written, and the message it answers. [`Chat::draft`] and
    /// [`Chat::draft_quote`] give both back.
    pub fn set_draft(&mut self, chat: &str, draft: &str, quote: Option<&str>, cx: &mut Context<Self>) {
        if self.chat(chat).is_some_and(|c| c.draft != draft || c.draft_quote.as_deref() != quote) {
            let r = self.store.set_draft(chat, draft, quote);
            self.local(r, cx);
        }
    }
    pub fn set_note(&mut self, chat: &str, note: &str, cx: &mut Context<Self>) {
        let r = self.store.set_note(chat, note);
        self.local(r, cx);
    }
    pub fn set_favorite(&mut self, chat: &str, on: bool, cx: &mut Context<Self>) {
        let r = self.store.set_flag(chat, Flag::Favorite, on);
        self.local(r, cx);
    }
    pub fn set_locked(&mut self, chat: &str, on: bool, cx: &mut Context<Self>) {
        let r = self.store.set_flag(chat, Flag::Locked, on);
        self.local(r, cx);
    }
    /// Nothing in this chat needs an answer, until something new comes; or it does after all.
    pub fn settle(&mut self, chat: &str, on: bool, cx: &mut Context<Self>) {
        let r = self.store.settle(chat, on);
        self.local(r, cx);
    }
    pub fn set_alert(&mut self, chat: &str, rule: AlertRule, cx: &mut Context<Self>) {
        let r = self.store.set_alert(chat, rule);
        self.local(r, cx);
    }
    pub fn set_chat_look(&mut self, chat: &str, look: &ChatLook, cx: &mut Context<Self>) {
        let json = (*look != ChatLook::default()).then(|| serde_json::to_string(look).unwrap_or_default());
        let r = self.store.set_chat_appearance(chat, json.as_deref());
        self.local(r, cx);
        cx.emit(HubEvent::Messages(chat.to_owned()));
    }
    pub fn add_folder(&mut self, name: &str, cx: &mut Context<Self>) -> Option<i64> {
        let id = self.store.add_folder(name);
        let out = id.as_ref().ok().copied();
        self.local(id.map(|_| ()), cx);
        out
    }
    pub fn remove_folder(&mut self, id: i64, cx: &mut Context<Self>) {
        let r = self.store.remove_folder(id);
        self.local(r, cx);
    }
    pub fn rename_folder(&mut self, id: i64, name: &str, cx: &mut Context<Self>) {
        let r = self.store.rename_folder(id, name);
        self.local(r, cx);
    }
    /// Puts a folder at `place` in the list, counted from 0.
    pub fn move_folder(&mut self, id: i64, place: usize, cx: &mut Context<Self>) {
        let r = self.store.move_folder(id, place);
        self.local(r, cx);
    }
    pub fn set_in_folder(&mut self, id: i64, chat: &str, on: bool, cx: &mut Context<Self>) {
        let r = self.store.set_in_folder(id, chat, on);
        self.local(r, cx);
    }

    // ---- voice notes --------------------------------------------------------------------------

    /// Plays a voice note, or pauses and resumes the one already playing.
    pub fn toggle_voice(&mut self, chat: &str, id: &str, path: &Path, cx: &mut Context<Self>) {
        let same = self.playing.as_ref().is_some_and(|p| p.id == id && p.chat == chat);
        if same && !self.player.finished() {
            if let Err(error) = self.player.toggle() {
                cx.emit(HubEvent::Error(format!("This could not be played: {error}")));
            }
            self.tick(cx);
            return;
        }
        let (chat, id, path) = (chat.to_owned(), id.to_owned(), path.to_owned());
        self.wanted = Some((chat.clone(), id.clone()));
        let speed = cx.settings().voice_speed;
        let decode = cx.background_spawn(async move {
            let samples = audio::decode(&path)?;
            let stretched = audio::stretch(&samples, speed);
            anyhow::Ok((samples, stretched))
        });
        cx.spawn(async move |this, cx| {
            let samples = decode.await;
            this.update(cx, |hub, cx| {
                // Another one was chosen meanwhile, or everything was stopped.
                if hub.wanted.take_if(|(c, i)| *c == chat && *i == id).is_none() {
                    return;
                }
                let started = samples.and_then(|(s, stretched)| {
                    let seconds = (s.len() as u32).div_ceil(audio::RATE);
                    hub.player.play_stretched(format!("{chat}/{id}"), Arc::new(s), stretched, speed)?;
                    Ok(seconds)
                });
                match started {
                    Ok(seconds) => {
                        hub.playing = Some(NowPlaying { chat: chat.clone(), id: id.clone(), seconds });
                        hub.send(Command::Played { chat, id });
                        hub.tick(cx);
                    }
                    Err(error) => cx.emit(HubEvent::Error(format!("This could not be played: {error}"))),
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn pause_voice(&mut self, cx: &mut Context<Self>) {
        self.player.pause();
        cx.emit(HubEvent::Voice);
        cx.notify();
    }

    pub fn stop_voice(&mut self, cx: &mut Context<Self>) {
        self.player.stop();
        self.playing = None;
        self.wanted = None;
        self.ticker = None;
        cx.emit(HubEvent::Voice);
        cx.notify();
    }

    pub fn seek_voice(&mut self, share: f32, cx: &mut Context<Self>) {
        self.player.seek(share);
        cx.emit(HubEvent::Voice);
        cx.notify();
    }

    pub fn set_voice_speed(&mut self, speed: f32, cx: &mut Context<Self>) {
        crate::settings::change(cx, |s| s.voice_speed = speed);
        let (key, samples) = (self.player.key.clone(), self.player.original());
        let stretched = cx.background_spawn(async move { audio::stretch(&samples, speed) });
        cx.spawn(async move |this, cx| {
            let stretched = stretched.await;
            this.update(cx, |hub, cx| {
                // Another note or another speed may have been chosen meanwhile.
                if hub.player.key == key && cx.settings().voice_speed == speed {
                    hub.player.set_speed(stretched, speed);
                    cx.emit(HubEvent::Voice);
                }
            })
            .ok();
        })
        .detach();
    }

    /// (share played, whether sound is coming out), for the note with this id.
    pub fn voice(&self, chat: &str, id: &str) -> Option<(f32, bool)> {
        self.playing
            .as_ref()
            .filter(|p| p.id == id && p.chat == chat)
            .map(|_| (self.player.progress(), self.player.is_playing()))
    }

    pub fn is_voice_playing(&self) -> bool {
        self.player.is_playing()
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        cx.emit(HubEvent::Voice);
        cx.notify();
        self.ticker = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(50)).await;
                let go_on = this.update(cx, |hub, cx| {
                    cx.emit(HubEvent::Voice);
                    cx.notify();
                    if hub.player.finished() {
                        hub.play_next(cx);
                        return false;
                    }
                    hub.player.is_playing()
                });
                if !matches!(go_on, Ok(true)) {
                    break;
                }
            }
        }));
    }

    /// Voice notes sent in a row play in a row.
    fn play_next(&mut self, cx: &mut Context<Self>) {
        let Some(done) = self.playing.take() else { return };
        let Ok(Some(last)) = self.store.message(&done.chat, &done.id) else { return };
        if let Ok(Some(m)) = self.store.next_message(&done.chat, &done.id)
            && m.kind == Kind::Voice
            && m.sender == last.sender
            && let Some(path) = m.detail.media.as_ref().and_then(|m| m.path.clone())
        {
            let (chat, id) = (m.chat.clone(), m.id.clone());
            self.toggle_voice(&chat, &id, Path::new(&path), cx);
        }
    }

    // ---- events ---------------------------------------------------------------------------------

    pub fn reload_chats(&mut self, cx: &mut Context<Self>) {
        self.dirty_since = Some(Instant::now());
        self.reload = None;
        self.faces.borrow_mut().clear();
        let has_unread = |hub: &Self, jid: &String| hub.chat(jid).is_some_and(|c| c.unread > 0);
        let unread: Vec<String> = self.told.keys().filter(|jid| has_unread(self, jid)).cloned().collect();
        match self.store.chats(&self.me.jid) {
            Ok(chats) => {
                self.chats = chats.into_iter().map(Arc::new).collect();
                self.by_jid = self.chats.iter().enumerate().map(|(i, c)| (c.jid.clone(), i)).collect();
            }
            Err(error) => log::error!("reading chats: {error:#}"),
        }
        match self.store.channels(&self.me.jid) {
            Ok(channels) => self.channels = channels.into_iter().map(Arc::new).collect(),
            Err(error) => log::error!("reading channels: {error:#}"),
        }
        // Read here or on another device: the next message is news again.
        self.told.retain(|jid, _| !unread.contains(jid) || self.by_jid.get(jid).is_some_and(|&i| self.chats[i].unread > 0));
        self.waiting = self.store.waiting(&self.me.jid, now() - PATIENCE).unwrap_or_default().into_iter().collect();
        self.face = self.store.contact(&self.me.jid).ok().flatten().and_then(|me| me.avatar);
        self.folders = self.store.folders().unwrap_or_default();
        self.blocked = self.store.blocked().unwrap_or_default().into_iter().collect();
        // What came in while the connection was gone is not announced one by one, but it is on
        // screen now. A chat marked as unread by hand stays that way.
        if let Some(open) = self.open.as_ref().filter(|open| self.chat(open).is_some_and(|c| c.unread > 0)) {
            self.send(Command::MarkRead(open.clone()));
        }
        cx.emit(HubEvent::Chats);
        cx.notify();
    }

    fn reload_soon(&mut self, cx: &mut Context<Self>) {
        if self.reload.is_some() {
            return;
        }
        let since = self.dirty_since.map_or(RELOAD_EVERY, |t| t.elapsed());
        if since >= RELOAD_EVERY {
            self.reload_chats(cx);
            return;
        }
        let wait = RELOAD_EVERY - since;
        self.reload = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update(cx, |hub, cx| hub.reload_chats(cx)).ok();
        }));
    }

    fn apply(&mut self, batch: Vec<Event>, cx: &mut Context<Self>) {
        let mut chats = false;
        let mut touched: Vec<String> = vec![];
        let mut later: Vec<HubEvent> = vec![];
        for event in batch {
            match event {
                Event::Chats => chats = true,
                Event::Messages(chat) => {
                    chats = true;
                    if !touched.contains(&chat) {
                        touched.push(chat);
                    }
                }
                Event::Connection(c) => {
                    self.connection = c;
                    later.push(HubEvent::Connection);
                }
                Event::Me(me) => {
                    self.me = me;
                    chats = true;
                    later.push(HubEvent::Connection);
                }
                Event::Arrived { chat, id, mentions_me } => later.push(HubEvent::Arrived { chat, id, mentions_me }),
                Event::Reacted { chat, id, who, emoji } => later.push(HubEvent::Reacted { chat, id, who, emoji }),
                Event::Activity { chat, who, activity } => {
                    let list = self.activity.entry(chat.clone()).or_default();
                    list.retain(|(w, _, at)| *w != who && at.elapsed() < TYPING_TTL);
                    if activity != Activity::Idle {
                        list.push((who, activity, Instant::now()));
                        // Nobody promises to say they stopped.
                        let chat = chat.clone();
                        cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(TYPING_TTL).await;
                            this.update(cx, |_, cx| {
                                cx.emit(HubEvent::Activity(chat));
                                cx.notify();
                            })
                            .ok();
                        })
                        .detach();
                    }
                    later.push(HubEvent::Activity(chat));
                }
                Event::Presence { jid, presence } => {
                    self.presence.insert(jid.clone(), presence);
                    later.push(HubEvent::Presence(jid));
                }
                Event::Group(info) => {
                    let jid = info.jid.clone();
                    self.groups.insert(jid.clone(), Arc::new(info));
                    later.push(HubEvent::Group(jid));
                }
                Event::InviteLink { group, link } => later.push(HubEvent::InviteLink { group, link }),
                Event::Number { query, jid } => later.push(HubEvent::Number { query, jid }),
                Event::ChannelFound { query, found } => later.push(HubEvent::ChannelFound { query, found }),
                Event::Privacy(list) => {
                    self.privacy = list;
                    later.push(HubEvent::Privacy);
                }
                Event::Syncing(p) => {
                    self.syncing = p;
                    later.push(HubEvent::Connection);
                }
                Event::Older { chat, found } => later.push(HubEvent::Older { chat, found }),
                Event::OpenChat(chat) => {
                    chats = true;
                    later.push(HubEvent::OpenChat(chat));
                }
                Event::Call(call) => {
                    self.call = Some(call);
                    later.push(HubEvent::Call);
                }
                Event::CallGone(id) => {
                    self.call.take_if(|c| c.id == id);
                    later.push(HubEvent::Call);
                }
                Event::DownloadFailed { chat, id, error } => {
                    self.downloading.remove(&(chat.clone(), id.clone()));
                    if !touched.contains(&chat) {
                        touched.push(chat.clone());
                    }
                    later.push(HubEvent::DownloadFailed { chat, id, error });
                }
                Event::EditFailed { chat, id, text, mentions } => {
                    self.refused.insert(chat.clone(), Refused { id, text, mentions });
                    later.push(HubEvent::EditFailed(chat));
                }
                Event::Notice(text) => later.push(HubEvent::Notice(text)),
                Event::Error(text) => later.push(HubEvent::Error(text)),
            }
        }
        for chat in &touched {
            self.settle_downloads(chat);
        }
        if chats {
            // A row must exist before a screen is told to open it.
            if later.iter().any(|e| matches!(e, HubEvent::OpenChat(_) | HubEvent::Arrived { .. })) {
                self.reload_chats(cx);
            } else {
                self.reload_soon(cx);
            }
        }
        if let Some(open) = self.open.clone()
            && touched.contains(&open)
        {
            self.mark_read(&open, cx);
        }
        for chat in touched {
            cx.emit(HubEvent::Messages(chat));
        }
        for event in later {
            cx.emit(event);
        }
        cx.notify();
    }

    /// A download is over once the file is there.
    fn settle_downloads(&mut self, chat: &str) {
        let store = self.store.clone();
        self.downloading.retain(|(c, id)| {
            c != chat
                || !store
                    .message(c, id)
                    .ok()
                    .flatten()
                    .is_some_and(|m| m.detail.media.is_some_and(|m| m.path.is_some()))
        });
    }
}
