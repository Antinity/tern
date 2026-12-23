//! An offline account: the same commands and events as the real one, answered from a script.
//!
//! `TERN_DEMO_STILL=1` keeps everybody quiet, `TERN_DEMO_CALL=1` lets the phone ring once (`video` for a
//! video call), `TERN_DEMO_PAIRING=1` stops at the pairing screen with an empty archive, and with
//! `TERN_DEMO_KEYLESS=1` GIFs wait for a key first, as they do for everybody else.

mod calls;
mod channels;
mod media;
mod seed;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use anyhow::Result;
use parking_lot::Mutex;
use tokio::time::{Instant, sleep};

use super::convert::first_url;
use super::live::media::prepare;
use super::{Command, Commands, Event, Events, GroupChange, MemberChange, Upload, tidy};
use crate::model::*;
use crate::store::{Flag, NewMessage, Store};
use seed::{ME, MY_NAME, Script};
pub use media::{CLIPS, clip};

const PRIVACY: [(&str, &str); 7] = [
    ("last", "contacts"),
    ("online", "match_last_seen"),
    ("profile", "contacts"),
    ("status", "contacts"),
    ("readreceipts", "all"),
    ("groupadd", "contacts"),
    ("calladd", "all"),
];
const CALLER: &str = "DEMORING";

#[derive(Clone, Copy, PartialEq)]
enum Ring {
    Voice,
    Video,
}

/// Knobs from the environment, passed in so tests do not depend on it.
#[derive(Clone, Copy, Default)]
struct Mode {
    still: bool,
    call: Option<Ring>,
    pairing: bool,
}

struct Demo {
    store: Arc<Store>,
    events: Events,
    script: Script,
    dir: PathBuf,
    mode: Mode,
    state: Mutex<State>,
    count: AtomicU32,
}

#[derive(Default)]
struct State {
    open: String,
    groups: HashMap<String, GroupInfo>,
    links: HashMap<String, String>,
    /// Chats where somebody is already writing an answer.
    answering: HashSet<String>,
    /// For how many seconds a message has been waiting for these people to come online.
    awaited: HashMap<String, u32>,
    call: Option<calls::Running>,
}

fn set(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| !v.is_empty() && v != "0")
}

pub fn is_keyless() -> bool {
    set("TERN_DEMO_KEYLESS")
}

pub async fn run(store: Arc<Store>, events: Events, rx: Commands) {
    let call = set("TERN_DEMO_CALL").then(|| if std::env::var("TERN_DEMO_CALL").is_ok_and(|v| v == "video") { Ring::Video } else { Ring::Voice });
    let mode = Mode { still: set("TERN_DEMO_STILL"), call, pairing: set("TERN_DEMO_PAIRING") };
    serve(store, events, rx, mode, std::env::temp_dir().join("tern-demo")).await
}

async fn serve(store: Arc<Store>, events: Events, mut rx: Commands, mode: Mode, dir: PathBuf) {
    let demo = Arc::new(Demo {
        store,
        events,
        script: Script::read(now()),
        dir,
        mode,
        state: Default::default(),
        count: AtomicU32::new(0),
    });
    if mode.pairing {
        demo.pairing(None);
    } else {
        demo.events.emit(Event::Connection(Connection::Connecting));
        let seeding = demo.clone();
        let done = tokio::task::spawn_blocking(move || seed::seed(&seeding.store, &seeding.script, &seeding.dir)).await;
        if let Ok(Err(error)) = done {
            log::error!("the demo account could not be filled: {error:#}");
            demo.events.emit(Event::Error(
                "The demo account could not be filled completely. Check that the disk has space and start Tern again.".into(),
            ));
        }
        demo.groups();
        demo.events.emit(Event::Connection(Connection::Online));
        demo.events.emit(Event::Me(demo.me()));
        demo.events.emit(Event::Chats);
        if let Some(ring) = mode.call {
            demo.ring(ring == Ring::Video);
        }
    }

    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let mut next_life = Instant::now() + Duration::from_secs(25);
    let mut told = 0;
    loop {
        tokio::select! {
            command = rx.recv() => match command {
                None | Some(Command::Shutdown) => return,
                Some(command) => {
                    if let Err(error) = demo.handle(command) {
                        log::warn!("demo command failed: {error:#}");
                        demo.events.emit(Event::Error("That did not work. Please try again.".into()));
                    }
                }
            },
            _ = tick.tick(), if !mode.pairing => {
                if let Err(error) = demo.send_due() {
                    log::warn!("scheduled messages could not be sent: {error:#}");
                }
                if !mode.still && Instant::now() >= next_life {
                    next_life = Instant::now() + Duration::from_secs(150 + rand::random::<u64>() % 120);
                    demo.life(told);
                    told += 1;
                }
            }
        }
    }
}

fn number() -> u64 {
    rand::random()
}

fn seconds(s: f32) -> Duration {
    Duration::from_secs_f32(s)
}

impl Demo {
    fn me(&self) -> Me {
        Me { jid: ME.into(), lid: String::new(), name: self.store.get("me_name").unwrap_or_else(|| MY_NAME.into()) }
    }

    fn pairing(&self, code: Option<String>) {
        // Shaped like the real thing, but signed by nobody.
        let qr = "2@DEMOdemoDEMOdemoDEMOdemoDEMOdemoDEMOdemo0123456789,\
                  dGVybi1kZW1vLW5vdC1hLXJlYWwta2V5LTAwMDAwMDA=,dGVybi1kZW1vLW5vdC1hLXJlYWwta2V5LTExMTExMTE=,\
                  dGVybi1kZW1vLW5vdC1hLXJlYWwta2V5LTIyMjIyMjI=,1";
        self.events.emit(Event::Connection(Connection::Pairing { qr: Some(qr.into()), code }));
    }

    fn groups(&self) {
        let mut state = self.state.lock();
        for chat in &self.script.chats {
            if let Some(mut info) = chat.group(&self.script) {
                if let Ok(Some(c)) = self.store.chat(ME, &chat.jid) {
                    (info.subject, info.ephemeral) = (c.name, c.ephemeral);
                }
                state.groups.insert(chat.jid.clone(), info);
            }
        }
    }

    /// Messages of a chat changed, and with them its line in the chat list.
    fn changed(&self, chat: &str) {
        self.events.emit(Event::Messages(chat.to_owned()));
        self.events.emit(Event::Chats);
    }

    /// Runs `work` after a pause; failures are only logged because nobody is waiting for them.
    fn later(self: &Arc<Self>, after: f32, work: impl FnOnce(&Arc<Demo>) -> Result<()> + Send + 'static) {
        let demo = self.clone();
        tokio::spawn(async move {
            sleep(seconds(after)).await;
            if let Err(error) = work(&demo) {
                log::warn!("demo follow-up failed: {error:#}");
            }
        });
    }

    fn draft(&self, chat: &str, kind: Kind, text: &str) -> Result<NewMessage> {
        let ephemeral = self.store.chat(ME, chat)?.map_or(0, |c| c.ephemeral);
        Ok(NewMessage {
            id: format!("3EB0{:016X}", number()),
            chat: chat.to_owned(),
            sender: ME.into(),
            from_me: true,
            ts: now(),
            kind,
            text: text.to_owned(),
            detail: Detail { ephemeral, ..Default::default() },
            ..Default::default()
        })
    }

    fn quote(&self, chat: &str, id: Option<String>) -> Result<Option<Quote>> {
        let Some(id) = id else { return Ok(None) };
        let found = match self.store.message(chat, &id)? {
            Some(m) => Some(m),
            // An answer to a status update.
            None => self.store.message(STATUS_CHAT, &id)?,
        };
        Ok(found.map(|m| Quote {
            id: m.id,
            sender: m.sender,
            sender_name: m.sender_name,
            from_me: m.from_me,
            kind: m.kind,
            text: m.text,
        }))
    }

    fn notice(&self, chat: &str, text: &str) -> Result<()> {
        let mut m = self.draft(chat, Kind::Notice, text)?;
        m.detail.ephemeral = 0;
        m.status = Delivery::Read;
        self.store.insert(&m, false, false)?;
        self.changed(chat);
        Ok(())
    }

    fn others(&self, chat: &str) -> Vec<String> {
        match ChatKind::of(chat) {
            ChatKind::Group => {
                let members = self.info(chat).map(|g| g.members).unwrap_or_default();
                members.into_iter().filter(|m| !m.me).map(|m| m.jid).collect()
            }
            _ if chat == ME => vec![],
            _ => vec![chat.to_owned()],
        }
    }

    /// Files my message and lets it travel: sent, delivered, read, and perhaps answered.
    fn post(self: &Arc<Self>, m: NewMessage) -> Result<()> {
        self.store.insert(&m, false, false)?;
        self.changed(&m.chat);
        self.travel(m.chat, m.id);
        Ok(())
    }

    fn travel(self: &Arc<Self>, chat: String, id: String) {
        let demo = self.clone();
        tokio::spawn(async move {
            if let Err(error) = demo.deliver(&chat, &id).await {
                log::warn!("demo delivery failed: {error:#}");
            }
        });
    }

    async fn deliver(self: &Arc<Self>, chat: &str, id: &str) -> Result<()> {
        let blocked = self.store.blocked()?.iter().any(|b| b == chat);
        for (pause, status) in [(0.4, Delivery::Sent), (0.5, Delivery::Delivered), (1.1, Delivery::Read)] {
            sleep(seconds(pause)).await;
            if status > Delivery::Sent && blocked {
                return Ok(());
            }
            self.store.set_status(chat, id, status)?;
            if status > Delivery::Sent {
                for who in self.others(chat) {
                    self.store.set_receipt(chat, id, &who, status, now())?;
                }
            }
            self.changed(chat);
        }
        self.answer(chat, id).await
    }

    async fn answer(self: &Arc<Self>, chat: &str, id: &str) -> Result<()> {
        let nth = self.count.fetch_add(1, Ordering::Relaxed);
        let group = ChatKind::of(chat) == ChatKind::Group;
        let others = self.others(chat);
        if self.mode.still || others.is_empty() || (chat == STATUS_CHAT) || (group && !nth.is_multiple_of(3)) {
            return Ok(());
        }
        // The message may have been taken back while it was being read.
        if self.store.message(chat, id)?.is_none_or(|m| m.deleted) {
            return Ok(());
        }
        if !self.state.lock().answering.insert(chat.to_owned()) {
            return Ok(());
        }
        let who = others[number() as usize % others.len()].clone();
        let mut lines = self.script.chats.iter().find(|c| c.jid == chat).map(|c| c.replies()).unwrap_or_default();
        if lines.is_empty() {
            lines = ["Got it, thanks!", "Sounds good 👍", "Let me check and I'll tell you", "Haha, okay"].map(String::from).to_vec();
        }
        let line = lines[nth as usize % lines.len()].clone();
        sleep(seconds(0.7)).await;
        let result = if group && nth.is_multiple_of(2) {
            self.store.react(chat, id, &who, "👍", now()).map(|_| {
                self.events.emit(Event::Reacted { chat: chat.into(), id: id.into(), who: who.clone(), emoji: "👍".into() });
                self.changed(chat);
            })
        } else {
            self.say(chat, &who, &line).await
        };
        self.state.lock().answering.remove(chat);
        result
    }

    /// Somebody types for a moment and sends a line.
    async fn say(&self, chat: &str, who: &str, line: &str) -> Result<()> {
        let activity = |activity| self.events.emit(Event::Activity { chat: chat.into(), who: who.into(), activity });
        activity(Activity::Typing);
        sleep(seconds(2.)).await;
        activity(Activity::Idle);
        let mut m = self.draft(chat, Kind::Text, line)?;
        (m.sender, m.from_me, m.status) = (who.to_owned(), false, Delivery::Delivered);
        self.store.insert(&m, true, false)?;
        self.changed(chat);
        self.events.emit(Event::Arrived { chat: chat.into(), id: m.id, mentions_me: false });
        Ok(())
    }

    fn life(self: &Arc<Self>, told: usize) {
        let open = self.state.lock().open.clone();
        let lines = &self.script.idle;
        let Some((chat, line)) = (0..lines.len()).map(|i| &lines[(told + i) % lines.len()]).find(|(c, _)| *c != open) else {
            return;
        };
        let (demo, chat, line) = (self.clone(), chat.clone(), line.clone());
        tokio::spawn(async move {
            if let Err(error) = demo.say(&chat, &chat, &line).await {
                log::warn!("demo message failed: {error:#}");
            }
        });
    }

    /// Always the same answer for the same person, so screenshots can be repeated.
    fn presence(chat: &str) -> Presence {
        let seed = user_of(chat).bytes().map(u32::from).sum::<u32>();
        match seed % 4 {
            0 => Presence::Hidden,
            1 | 2 => Presence::Online,
            _ => Presence::LastSeen(now() - 60 * (4 + seed as i64 % 170)),
        }
    }

    /// Whether a message that waits for this person can go. Those who were here lately come back after a moment.
    fn is_there(&self, chat: &str) -> bool {
        match Self::presence(chat) {
            Presence::Online => true,
            Presence::LastSeen(_) if !self.mode.still => {
                let waited = {
                    let mut state = self.state.lock();
                    let waited = state.awaited.entry(chat.to_owned()).or_default();
                    *waited += 1;
                    *waited
                };
                if waited == 6 {
                    self.events.emit(Event::Presence { jid: chat.to_owned(), presence: Presence::Online });
                }
                waited > 6
            }
            _ => false,
        }
    }

    /// Removes old files when that has just been asked for, or a day after the last time.
    fn tidy(&self, days: i64) -> Result<()> {
        if tidy::is_due(tidy::last(&self.store).as_ref(), days, now()) {
            // All files of this account were written when it was made.
            let (_, chats) = tidy::run(&self.store, &self.dir, days, Duration::ZERO, now())?;
            chats.into_iter().for_each(|chat| self.events.emit(Event::Messages(chat)));
            self.events.emit(Event::Chats);
        }
        Ok(())
    }

    fn send_due(self: &Arc<Self>) -> Result<()> {
        for due in self.store.scheduled()?.into_iter().filter(|s| s.at <= now() || (s.online && self.is_there(&s.chat))) {
            if self.store.take_scheduled(due.id)? {
                self.handle(Command::Send { chat: due.chat, text: due.text, quote: due.quote, mentions: due.mentions, preview: false })?;
            }
        }
        Ok(())
    }

    fn handle(self: &Arc<Self>, command: Command) -> Result<()> {
        let Some(command) = self.handle_channel(command)? else { return Ok(()) };
        let store = &self.store;
        match command {
            Command::Policy(policy) => {
                crate::call::prefer(policy.calls);
                if let Some(days) = policy.remove_files {
                    self.later(0.5, move |demo| demo.tidy(days));
                }
            }
            Command::Front(_) | Command::Face { .. } | Command::Typing { .. } | Command::Played { .. } | Command::Shutdown => {}
            // Done already, by the way of channels.
            Command::FindChannel(_) | Command::FollowChannel(_) | Command::UnfollowChannel(_) => {}
            Command::PairWithPhone(_) => self.pairing(Some("TERN2468".into())),
            Command::Reconnect if self.mode.pairing => self.pairing(None),
            Command::Reconnect => {
                self.events.emit(Event::Connection(Connection::Connecting));
                self.later(1., |demo| {
                    demo.events.emit(Event::Connection(Connection::Online));
                    Ok(())
                });
            }
            Command::Logout => {
                self.events.emit(Event::Connection(Connection::LoggedOut("You logged out on this computer. Link it again to continue.".into())))
            }
            Command::Open(chat) => self.open(chat),
            Command::MarkRead(chat) => {
                store.mark_read(&chat)?;
                self.events.emit(Event::Chats);
            }
            Command::MarkUnread(chat) => self.flag(&chat, Flag::MarkedUnread, true)?,
            Command::Send { chat, text, quote, mentions, preview } => {
                let mut m = self.draft(&chat, Kind::Text, &text)?;
                m.detail.quote = self.quote(&chat, quote)?;
                m.detail.mentions = mentions.iter().map(|j| (user_of(j).to_owned(), store.name_of(j))).collect();
                if let Some(url) = first_url(&text).filter(|_| preview) {
                    let host = url.split('/').nth(2).unwrap_or_default().trim_start_matches("www.").to_owned();
                    m.detail.link = Some(Link { url, title: host, description: String::new() });
                }
                self.post(m)?;
            }
            Command::Answer { chat, id, answer } => {
                let card = store.message(&chat, &id)?.and_then(|m| m.detail.card);
                if let Some(label) = card.as_ref().and_then(|c| c.answer(answer)) {
                    let mut m = self.draft(&chat, Kind::Text, label)?;
                    m.detail.quote = self.quote(&chat, Some(id))?;
                    self.post(m)?;
                }
            }
            Command::SendMedia { chat, upload, quote } => {
                let demo = self.clone();
                // Reading and shrinking a picture takes long enough to hold up everything else.
                tokio::task::spawn_blocking(move || {
                    if let Err(error) = demo.send_media(&chat, upload, quote) {
                        log::warn!("demo upload failed: {error:#}");
                        demo.events.emit(Event::Error(error.to_string()));
                    }
                });
            }
            Command::SendPoll { chat, question, options, multiple } => {
                let mut m = self.draft(&chat, Kind::Poll, &question)?;
                m.detail.poll = Some(Poll { options, selectable: if multiple { 0 } else { 1 } });
                self.post(m)?;
            }
            Command::SendContact { chat, name, phone } => {
                let mut m = self.draft(&chat, Kind::Contact, &name)?;
                m.detail.contacts = vec![ContactCard { name, phone }];
                self.post(m)?;
            }
            Command::SendLocation { chat, lat, lon, name } => {
                let mut m = self.draft(&chat, Kind::Location, &name)?;
                m.detail.location = Some(Location { lat, lon, name, address: String::new() });
                self.post(m)?;
            }
            Command::Retry { chat, id } => {
                store.update_detail(&chat, &id, |d| d.error = None)?;
                store.set_status(&chat, &id, Delivery::Pending)?;
                self.changed(&chat);
                self.travel(chat, id);
            }
            Command::Edit { chat, id, text, mentions } => {
                store.edit(&chat, &id, &text, now())?;
                let named = mentions.iter().map(|jid| (user_of(jid).to_owned(), store.name_of(jid))).collect();
                store.update_detail(&chat, &id, |d| d.mentions = named)?;
                self.changed(&chat);
            }
            Command::Revoke { chat, id } => {
                store.revoke(&chat, &id, false)?;
                self.changed(&chat);
            }
            Command::DeleteForMe { chat, id } => {
                store.delete_message(&chat, &id)?;
                self.changed(&chat);
            }
            Command::React { chat, id, emoji } => {
                store.react(&chat, &id, ME, &emoji, now())?;
                self.changed(&chat);
            }
            Command::Star { chat, id, on } => {
                store.set_starred(&chat, &id, on)?;
                self.changed(&chat);
            }
            Command::PinMessage { chat, id, on } => {
                store.set_message_pinned(&chat, &id, on)?;
                self.notice(&chat, if on { "You pinned a message" } else { "You unpinned a message" })?;
            }
            Command::Vote { chat, id, options } => {
                store.vote(&chat, &id, ME, &options, now())?;
                self.changed(&chat);
            }
            Command::Forward { from, ids, to } => {
                for chat in &to {
                    for id in &ids {
                        let Some(old) = store.message(&from, id)?.filter(|m| m.kind != Kind::ViewOnce) else { continue };
                        let mut m = self.draft(chat, old.kind, &old.text)?;
                        let ephemeral = m.detail.ephemeral;
                        m.detail = Detail { quote: None, error: None, forwarded: true, ephemeral, post: None, ..old.detail };
                        m.thumb = store.thumb(&from, id)?;
                        m.raw = store.raw(&from, id)?;
                        // A file of its own, so freeing the space of one chat leaves the other alone.
                        let name = m.raw.as_deref().and_then(|r| std::str::from_utf8(r).ok());
                        if let (Some(name), Some(media)) = (name, m.detail.media.as_mut().filter(|f| f.path.is_some())) {
                            media.path = Some(media::place_for(&self.dir, name, &m.id)?.to_string_lossy().into_owned());
                        }
                        self.post(m)?;
                    }
                }
            }
            Command::PinChat { chat, on } => {
                store.set_pinned(&chat, if on { now() } else { 0 })?;
                self.events.emit(Event::Chats);
            }
            Command::Archive { chat, on } => {
                if on {
                    store.set_pinned(&chat, 0)?;
                }
                self.flag(&chat, Flag::Archived, on)?;
            }
            Command::Mute { chat, until } => {
                store.set_muted(&chat, until)?;
                self.events.emit(Event::Chats);
            }
            Command::Clear { chat } => {
                store.clear_chat(&chat, false)?;
                self.changed(&chat);
            }
            Command::DeleteChat { chat } => {
                store.delete_chat(&chat)?;
                self.changed(&chat);
            }
            Command::Ephemeral { chat, seconds } => {
                store.set_ephemeral(&chat, seconds)?;
                let info = self.state.lock().groups.get_mut(&chat).map(|g| {
                    g.ephemeral = seconds;
                    g.clone()
                });
                if let Some(info) = info {
                    self.events.emit(Event::Group(info));
                }
                let text = match seconds {
                    0 => "You turned off disappearing messages.".to_owned(),
                    s if s < 172_800 => format!("You turned on disappearing messages. New messages will disappear after {} hours.", s / 3600),
                    s => format!("You turned on disappearing messages. New messages will disappear after {} days.", s / 86_400),
                };
                self.notice(&chat, &text)?;
            }
            Command::Download { chat, id } => self.later(0.6, move |demo| demo.download(&chat, &id)),
            Command::Older(chat) => self.later(1., move |demo| demo.older(chat)),
            Command::Group(group) => {
                let info = self.info(&group)?;
                self.events.emit(Event::Group(info));
            }
            Command::ChangeGroup { group, change } => self.change_group(group, change)?,
            Command::CreateGroup { subject, members } => {
                let jid = format!("12036399{:010}@g.us", number() % 10_000_000_000);
                store.set_chat_name(&jid, &subject)?;
                let mut info = GroupInfo { jid: jid.clone(), subject: subject.clone(), created: now(), i_am_admin: true, ..Default::default() };
                info.members.push(Member { jid: ME.into(), name: self.me().name, admin: true, owner: true, me: true });
                info.members.extend(members.iter().map(|j| self.member(j)));
                self.state.lock().groups.insert(jid.clone(), info);
                self.notice(&jid, &format!("You created group “{subject}”"))?;
                self.events.emit(Event::OpenChat(jid));
            }
            Command::LeaveGroup(group) => {
                let mut info = self.info(&group)?;
                info.members.retain(|m| !m.me);
                info.i_am_admin = false;
                self.state.lock().groups.insert(group.clone(), info.clone());
                self.notice(&group, "You left")?;
                self.events.emit(Event::Group(info));
            }
            Command::InviteLink { group, reset } => {
                let link = {
                    let mut state = self.state.lock();
                    if reset {
                        state.links.remove(&group);
                    }
                    let fresh = || format!("https://chat.whatsapp.com/DEMO{:016x}xy", number());
                    state.links.entry(group.clone()).or_insert_with(fresh).clone()
                };
                self.events.emit(Event::InviteLink { group, link });
            }
            Command::JoinGroup(invite) => self.join(&invite)?,
            Command::Block { jid, on } => {
                let mut list = store.blocked()?;
                list.retain(|j| *j != jid);
                if on {
                    list.push(jid);
                }
                store.set_blocked(&list)?;
                self.events.emit(Event::Chats);
            }
            Command::FindNumber(query) => self.later(0.5, move |demo| {
                let digits: String = query.chars().filter(char::is_ascii_digit).collect();
                let jid = format!("{digits}@s.whatsapp.net");
                let known = demo.store.contact(&jid)?.is_some();
                let exists = digits.len() >= 7 && (known || digits.bytes().last().is_some_and(|d| d % 2 == 0));
                demo.events.emit(Event::Number { query, jid: exists.then_some(jid) });
                Ok(())
            }),
            Command::PostStatus(text) => self.post(self.draft(STATUS_CHAT, Kind::Text, &text)?)?,
            Command::SetName(name) => {
                store.set("me_name", &name)?;
                self.events.emit(Event::Me(self.me()));
            }
            Command::SetAbout(about) => {
                store.set("me_about", &about)?;
                store.set_about(ME, &about)?;
                self.events.emit(Event::Me(self.me()));
            }
            Command::SetPhoto(path) => {
                self.photo(ME, path)?;
                self.events.emit(Event::Me(self.me()));
            }
            Command::LoadPrivacy => self.events.emit(Event::Privacy(self.privacy())),
            Command::SetPrivacy { category, value } => {
                let mut list = self.privacy();
                list.retain(|(c, _)| *c != category);
                list.push((category, value));
                store.set("demo_privacy", &serde_json::to_string(&list)?)?;
                self.events.emit(Event::Privacy(list));
            }
            Command::Call { chat, video } => self.place_call(chat, video)?,
            Command::AnswerCall { id, video } => self.answer_call(&id, video),
            Command::RejectCall(id) | Command::HangUp(id) => self.end_call(&id)?,
            Command::MuteCall { id, on } => self.mute_call(&id, on),
            Command::CameraCall { id, on } => self.camera_call(&id, on),
        }
        Ok(())
    }

    fn flag(&self, chat: &str, flag: Flag, on: bool) -> Result<()> {
        self.store.set_flag(chat, flag, on)?;
        self.events.emit(Event::Chats);
        Ok(())
    }

    fn open(self: &Arc<Self>, chat: String) {
        self.state.lock().open = chat.clone();
        if ChatKind::of(&chat) != ChatKind::Direct || chat == ME {
            if let Some(info) = self.state.lock().groups.get(&chat).cloned() {
                self.events.emit(Event::Group(info));
            }
            return;
        }
        let presence = Self::presence(&chat);
        self.later(0.3, move |demo| {
            demo.events.emit(Event::Presence { jid: chat, presence });
            Ok(())
        });
    }

    fn send_media(self: &Arc<Self>, chat: &str, upload: Upload, quote: Option<String>) -> Result<()> {
        let mut m = self.draft(chat, Kind::Image, "")?;
        m.detail.quote = self.quote(chat, quote)?;
        let folder = self.dir.join("media");
        std::fs::create_dir_all(&folder)?;
        if let Upload::Sticker { path } = &upload {
            self.store.use_sticker(&path.to_string_lossy())?;
        }
        let fetched = if let Upload::Gif { path } = &upload { Some(path.clone()) } else { None };
        let ready = prepare(upload, &folder, &m.id)?;
        // It was only written to be sent.
        fetched.map(std::fs::remove_file).transpose()?;
        let mut media = ready.media;
        (m.kind, m.text, m.thumb) = (ready.kind, ready.caption, ready.thumb);
        if ready.once {
            (m.kind, m.text) = (Kind::ViewOnce, String::new());
            // Nothing has to be uploaded, so the copy made for that is of no use from the start.
            if let Some(copy) = media.path.take().map(PathBuf::from).filter(|p| p.starts_with(&folder)) {
                std::fs::remove_file(copy)?;
            }
        }
        m.detail.media = Some(media);
        self.post(m)
    }

    fn download(&self, chat: &str, id: &str) -> Result<()> {
        let raw = self.store.raw(chat, id)?.and_then(|r| String::from_utf8(r).ok());
        match raw.filter(|r| r != media::MISSING).map(|name| media::place_for(&self.dir, &name, id)) {
            Some(Ok(path)) => {
                self.store.update_detail(chat, id, |d| {
                    if let Some(m) = &mut d.media {
                        m.path = Some(path.to_string_lossy().into_owned());
                    }
                })?;
                self.changed(chat);
            }
            failed => {
                if let Some(Err(error)) = failed {
                    log::warn!("demo file could not be written: {error:#}");
                }
                self.events.emit(Event::DownloadFailed {
                    chat: chat.into(),
                    id: id.into(),
                    error: "This file is no longer on WhatsApp's servers. Ask the sender to send it again.".into(),
                });
            }
        }
        Ok(())
    }

    fn older(&self, chat: String) -> Result<()> {
        let key = format!("demo_older:{chat}");
        let others = self.others(&chat);
        let oldest = self.store.oldest(&chat)?;
        let (Some((_, _, first)), None, false) = (oldest, self.store.get(&key), others.is_empty()) else {
            self.events.emit(Event::Older { chat, found: false });
            return Ok(());
        };
        let lines = &self.script.older;
        // Three evenings, about ten minutes apart from line to line.
        let start = first - 4 * 86_400;
        self.store.batch(|tx| {
            for (i, (mine, text)) in lines.iter().enumerate() {
                let sender = if *mine { ME.to_owned() } else { others[i / 6 % others.len()].clone() };
                tx.insert(&NewMessage {
                    id: format!("3EB0AAAA{:04}{i:04}", first % 10_000),
                    chat: chat.clone(),
                    sender,
                    from_me: *mine,
                    ts: start + (i / 14) as i64 * 86_400 + (i % 14) as i64 * 540,
                    text: text.clone(),
                    status: Delivery::Read,
                    ..Default::default()
                })?;
            }
            Ok(())
        })?;
        self.store.set(&key, "1")?;
        self.changed(&chat);
        self.events.emit(Event::Older { chat, found: true });
        Ok(())
    }

    fn member(&self, jid: &str) -> Member {
        Member { jid: jid.to_owned(), name: self.store.name_of(jid), admin: false, owner: false, me: jid == ME }
    }

    /// Groups made in an earlier run are only known by name; whoever wrote in them is a member.
    fn info(&self, group: &str) -> Result<GroupInfo> {
        if let Some(info) = self.state.lock().groups.get(group) {
            return Ok(info.clone());
        }
        let mut info = GroupInfo { jid: group.to_owned(), i_am_admin: true, ..Default::default() };
        if let Some(chat) = self.store.chat(ME, group)? {
            (info.subject, info.ephemeral) = (chat.name, chat.ephemeral);
        }
        info.members.push(Member { jid: ME.into(), name: self.me().name, admin: true, owner: true, me: true });
        for m in self.store.page_before(group, None, 200)? {
            if !info.members.iter().any(|k| k.jid == m.sender) {
                info.members.push(self.member(&m.sender));
            }
        }
        self.state.lock().groups.insert(group.to_owned(), info.clone());
        Ok(info)
    }

    fn change_group(&self, group: String, change: GroupChange) -> Result<()> {
        let mut info = self.info(&group)?;
        let names = |jids: &[String]| jids.iter().map(|j| self.store.name_of(j)).collect::<Vec<_>>().join(", ");
        let notice = match change {
            GroupChange::Subject(subject) => {
                self.store.set_chat_name(&group, &subject)?;
                info.subject = subject.clone();
                format!("You changed the group name to “{subject}”")
            }
            GroupChange::Description(text) => {
                info.description = text;
                "You changed the group description".into()
            }
            GroupChange::Announce(on) => {
                info.announce = on;
                if on { "Only admins can send messages now" } else { "Everyone can send messages now" }.into()
            }
            GroupChange::Locked(on) => {
                info.locked = on;
                if on { "Only admins can edit the group info now" } else { "Everyone can edit the group info now" }.into()
            }
            GroupChange::Photo(path) => {
                self.photo(&group, Some(path))?;
                "You changed the group photo".into()
            }
            GroupChange::Members(change, jids) => {
                let who = names(&jids);
                match change {
                    MemberChange::Add => {
                        for jid in &jids {
                            if !info.members.iter().any(|m| m.jid == *jid) {
                                info.members.push(self.member(jid));
                            }
                        }
                        format!("You added {who}")
                    }
                    MemberChange::Remove => {
                        info.members.retain(|m| !jids.contains(&m.jid));
                        format!("You removed {who}")
                    }
                    MemberChange::Promote | MemberChange::Demote => {
                        let admin = change == MemberChange::Promote;
                        info.members.iter_mut().filter(|m| jids.contains(&m.jid)).for_each(|m| m.admin = admin);
                        if admin { format!("{who} is now an admin") } else { format!("{who} is no longer an admin") }
                    }
                }
            }
        };
        self.state.lock().groups.insert(group.clone(), info.clone());
        self.notice(&group, &notice)?;
        self.events.emit(Event::Group(info));
        Ok(())
    }

    fn join(&self, invite: &str) -> Result<()> {
        let code = invite.trim().trim_end_matches('/').rsplit('/').next().unwrap_or_default();
        if code.len() < 10 {
            self.events.emit(Event::Error("That invite link is not valid. Ask for a new one and try again.".into()));
            return Ok(());
        }
        let host = self.script.people.get("ingrid").map(|p| p.jid.clone()).unwrap_or_default();
        let known = self.store.gallery(&host, &[Kind::Invite], 20)?.into_iter().find_map(|m| m.detail.link.filter(|l| l.url.contains(code)));
        let subject = known.map_or_else(|| "New neighbours".to_owned(), |l| l.title);
        let tail = code.bytes().fold(7u64, |h, b| h.wrapping_mul(31).wrapping_add(b as u64)) % 10_000_000_000;
        let jid = format!("12036388{tail:010}@g.us");
        if self.store.chat(ME, &jid)?.is_none() {
            self.store.set_chat_name(&jid, &subject)?;
            let mut members = vec![self.member(&host), Member { name: self.me().name, ..self.member(ME) }];
            (members[0].admin, members[0].owner) = (true, true);
            let info = GroupInfo { jid: jid.clone(), subject, created: now() - 86_400, members, ..Default::default() };
            self.state.lock().groups.insert(jid.clone(), info);
            self.notice(&jid, "You joined using an invite link")?;
        }
        self.events.emit(Event::OpenChat(jid));
        Ok(())
    }

    fn photo(&self, jid: &str, path: Option<PathBuf>) -> Result<()> {
        let Some(path) = path else { return self.store.set_avatar(jid, None, None) };
        let Some((_, _, small)) = std::fs::read(&path).ok().and_then(|b| media::thumb(&b)) else {
            self.events.emit(Event::Error("That picture could not be read. Choose a JPEG, PNG or WebP file.".into()));
            return Ok(());
        };
        // A new name each time, or the old picture would stay in the image cache.
        let id = format!("{:016x}", number());
        let folder = self.dir.join("avatar");
        std::fs::create_dir_all(&folder)?;
        let to = folder.join(format!("{id}.jpg"));
        std::fs::write(&to, small)?;
        self.store.set_avatar(jid, Some(&to.to_string_lossy()), Some(&id))?;
        self.events.emit(Event::Chats);
        Ok(())
    }

    fn privacy(&self) -> Vec<(String, String)> {
        self.store
            .get("demo_privacy")
            .and_then(|j| serde_json::from_str(&j).ok())
            .unwrap_or_else(|| PRIVACY.iter().map(|(c, v)| (c.to_string(), v.to_string())).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{RemoveAfter, Settings};
    use crate::store::SearchFilter;
    use crate::wa::Policy;
    use tokio::sync::mpsc::unbounded_channel;

    fn folder(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("tern-demo-{name}-{}", std::process::id()))
    }

    fn seeded(name: &str) -> (Store, Script, PathBuf) {
        let store = Store::open(std::path::Path::new(":memory:")).unwrap();
        let (script, dir) = (Script::read(now()), folder(name));
        seed::seed(&store, &script, &dir).unwrap();
        (store, script, dir)
    }

    #[test]
    fn the_script_has_no_unreadable_lines() {
        assert_eq!(Script::read(now()).problems, Vec::<String>::new());
    }

    #[test]
    fn the_archive_looks_lived_in() {
        let (store, script, dir) = seeded("seed");
        let chats = store.chats(ME).unwrap();
        assert_eq!(chats.len(), 22);
        assert_eq!(chats[..3].iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["Kanaalstraat 14 🏠", "Noor Haddad", "Janssen & co"]);
        assert!(chats[3..].windows(2).all(|w| w[0].last_ts >= w[1].last_ts && w[0].pinned == 0));
        let count = |f: &dyn Fn(&Chat) -> bool| chats.iter().filter(|c| f(c)).count();
        assert_eq!(count(&|c| c.archived), 2);
        assert_eq!(count(&|c| c.locked), 1);
        assert_eq!(count(&|c| c.is_muted(now())), 1);
        assert_eq!(count(&|c| c.mentions > 0), 1);
        assert_eq!(count(&|c| c.marked_unread), 1);
        assert_eq!(count(&|c| !c.draft.is_empty()), 1);
        assert_eq!(count(&|c| !c.note.is_empty()), 1);
        assert!(count(&|c| c.favorite) >= 3 && count(&|c| c.unread > 0) >= 5);
        assert!(chats.iter().all(|c| c.last_ts <= now() && c.preview.is_some()));
        assert_eq!(store.folders().unwrap().len(), 2);
        let look = chats.iter().find_map(|c| c.appearance.clone()).unwrap();
        let look: crate::theme::ChatLook = serde_json::from_str(&look).unwrap();
        assert!(look.palette.is_some() && look.bubble.is_some() && look.wallpaper.is_some());
        for chat in &chats[..2] {
            assert!(store.page_before(&chat.jid, None, 1000).unwrap().len() >= 150, "{}", chat.name);
        }

        let mut all = Vec::new();
        for chat in &chats {
            all.extend(store.page_before(&chat.jid, None, 1000).unwrap());
        }
        for kind in [
            Kind::Text, Kind::Image, Kind::Video, Kind::Gif, Kind::Audio, Kind::Voice, Kind::Document, Kind::Sticker,
            Kind::Location, Kind::Contact, Kind::Poll, Kind::Event, Kind::Invite, Kind::Call, Kind::Notice, Kind::ViewOnce,
            Kind::Unsupported,
        ] {
            assert!(all.iter().any(|m| m.kind == kind), "{kind:?}");
        }
        assert!(all.iter().filter_map(|m| m.detail.media.as_ref()?.path.as_ref()).all(|p| std::path::Path::new(p).exists()));
        let has = |f: &dyn Fn(&Message) -> bool| all.iter().any(f);
        assert!(has(&|m| m.edited && !store.edits(&m.chat, &m.id).unwrap().is_empty()));
        assert!(has(&|m| m.status == Delivery::Failed && m.detail.error.is_some()));
        assert!(has(&|m| m.status == Delivery::Pending) && has(&|m| m.pinned) && has(&|m| m.starred) && has(&|m| m.deleted));
        assert!(has(&|m| m.votes.len() >= 3) && has(&|m| m.reactions.len() >= 3) && has(&|m| m.detail.forwarded));
        assert!(has(&|m| m.detail.quote.is_some()) && has(&|m| m.detail.ephemeral > 0) && has(&|m| m.detail.link.is_some() && m.has_thumb));
        assert!(!store.search("boiler", &SearchFilter::default(), 50).unwrap().is_empty());
        let channels = store.channels(ME).unwrap();
        assert_eq!(channels.iter().map(|c| c.chat.name.as_str()).collect::<Vec<_>>(), ["Museum of Slow Machines", "Noorderveer Ferries", "Hall Oost Climbing"]);
        assert!(channels.iter().all(|c| c.chat.last_ts <= now() && c.chat.preview.is_some() && c.chat.avatar.is_some() && c.facts.link().is_some()));
        assert_eq!(channels.iter().map(|c| (c.chat.unread, c.chat.is_muted(now()))).collect::<Vec<_>>(), [(2, true), (1, false), (0, true)]);
        assert!(store.statuses().unwrap().len() >= 6);
        assert!(store.calls().unwrap().len() >= 6);
        assert_eq!((store.scheduled().unwrap().len(), store.reminders().unwrap().len()), (1, 1));
        assert!(store.snippets().unwrap().len() >= 4 && store.stickers().unwrap().len() >= 7);
        assert!(store.contacts().unwrap().iter().filter(|c| c.avatar.is_some()).count() >= 8);

        // A second start leaves everything as it was.
        seed::seed(&store, &script, &dir).unwrap();
        assert_eq!(store.scheduled().unwrap().len(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    async fn wait(events: &async_channel::Receiver<Event>, what: impl Fn(&Event) -> bool) -> Event {
        tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                let event = events.recv().await.unwrap();
                if what(&event) {
                    return event;
                }
            }
        })
        .await
        .expect("the event never came")
    }

    #[tokio::test]
    async fn a_conversation_runs_offline() {
        let dir = folder("run");
        let store = Arc::new(Store::open(std::path::Path::new(":memory:")).unwrap());
        let (tx, rx) = unbounded_channel();
        let (etx, events) = async_channel::unbounded();
        let mode = Mode { still: true, ..Default::default() };
        let worker = tokio::spawn(serve(store.clone(), Events(etx), rx, mode, dir.clone()));
        let first = wait(&events, |e| matches!(e, Event::Error(_) | Event::Connection(Connection::Online))).await;
        assert_eq!(first, Event::Connection(Connection::Online));
        assert!(matches!(wait(&events, |e| matches!(e, Event::Me(_))).await, Event::Me(m) if m.jid == ME));

        let person = |key: &str| Script::read(now()).people[key].jid.clone();
        let last = |chat: &str| store.page_before(chat, None, 1).unwrap().pop().unwrap();
        let daniel = person("daniel");
        let before = store.page_before(&daniel, None, 1000).unwrap().len();
        tx.send(Command::Send { chat: daniel.clone(), text: "on my way".into(), quote: None, mentions: vec![], preview: true }).unwrap();
        let mut seen = vec![];
        while seen.last() != Some(&Delivery::Read) {
            wait(&events, |e| *e == Event::Messages(daniel.clone())).await;
            let status = last(&daniel).status;
            if seen.last() != Some(&status) {
                seen.push(status);
            }
        }
        assert_eq!(seen, [Delivery::Pending, Delivery::Sent, Delivery::Delivered, Delivery::Read]);
        assert_eq!(store.receipts(&daniel, &last(&daniel).id).unwrap().len(), 2);
        sleep(seconds(3.5)).await;
        assert_eq!(store.page_before(&daniel, None, 1000).unwrap().len(), before + 1);

        // The failed one goes out on the second try.
        let caleb = person("caleb");
        let failed = last(&caleb);
        assert_eq!(failed.status, Delivery::Failed);
        tx.send(Command::Retry { chat: caleb.clone(), id: failed.id.clone() }).unwrap();
        sleep(seconds(2.6)).await;
        assert_eq!((last(&caleb).status, last(&caleb).detail.error), (Delivery::Read, None));

        // A picture is copied, measured and gets a preview.
        let photo = media::place(&dir, "in", "photo/venue.jpg", "venue.jpg").unwrap();
        let upload = Upload::File { path: photo.clone(), caption: "tonight".into(), as_document: false, hd: false };
        tx.send(Command::SendMedia { chat: daniel.clone(), upload, quote: None }).unwrap();
        wait(&events, |e| *e == Event::Messages(daniel.clone())).await;
        let sent = last(&daniel);
        let file = sent.detail.media.unwrap();
        assert_eq!((sent.kind, sent.has_thumb, file.width, file.height), (Kind::Image, true, 1024, 683));

        // One to be viewed once leaves nothing behind, and cannot be passed on.
        let upload = Upload::File { path: photo, caption: "secret".into(), as_document: false, hd: false };
        tx.send(Command::SendMedia { chat: daniel.clone(), upload: Upload::Once(Box::new(upload)), quote: None }).unwrap();
        wait(&events, |e| *e == Event::Messages(daniel.clone()) && last(&daniel).kind == Kind::ViewOnce).await;
        let once = last(&daniel);
        assert_eq!((once.text.as_str(), once.has_thumb, once.detail.media.unwrap().path), ("", false, None));
        assert!(!dir.join("media").join(format!("{}.jpg", once.id)).exists());
        let before = store.page_before(&daniel, None, 1000).unwrap().len();
        tx.send(Command::Forward { from: daniel.clone(), ids: vec![once.id], to: vec![daniel.clone()] }).unwrap();

        // A photo in a status is there at once.
        let photo = media::place(&dir, "in", "photo/pug.jpg", "pug.jpg").unwrap();
        let upload = Upload::File { path: photo, caption: "new here".into(), as_document: false, hd: false };
        tx.send(Command::SendMedia { chat: STATUS_CHAT.into(), upload, quote: None }).unwrap();
        wait(&events, |e| *e == Event::Messages(STATUS_CHAT.into())).await;
        let mine = store.statuses().unwrap().into_iter().rfind(|m| m.from_me).unwrap();
        assert_eq!((mine.kind, mine.text.as_str(), mine.detail.media.unwrap().path.is_some()), (Kind::Image, "new here", true));
        assert_eq!(store.page_before(&daniel, None, 1000).unwrap().len(), before);

        // One file cannot be fetched, another arrives on request.
        for (key, works) in [("yuki", false), ("ingrid", true)] {
            let chat = person(key);
            let m = store.page_before(&chat, None, 100).unwrap().into_iter().find(|m| m.detail.media.as_ref().is_some_and(|m| m.path.is_none())).unwrap();
            tx.send(Command::Download { chat: chat.clone(), id: m.id.clone() }).unwrap();
            wait(&events, |e| if works { *e == Event::Messages(chat.clone()) } else { matches!(e, Event::DownloadFailed { .. }) }).await;
            assert_eq!(store.message(&chat, &m.id).unwrap().unwrap().detail.media.unwrap().path.is_some(), works);
        }

        for found in [true, false] {
            tx.send(Command::Older(daniel.clone())).unwrap();
            wait(&events, |e| *e == Event::Older { chat: daniel.clone(), found }).await;
        }
        for (query, exists) in [("+1 212 555 0188", true), ("+1 212 555 0187", false)] {
            tx.send(Command::FindNumber(query.into())).unwrap();
            wait(&events, |e| matches!(e, Event::Number { jid, .. } if jid.is_some() == exists)).await;
        }
        let answered = last(&daniel).id;
        store.schedule(&daniel, &format!("good morning @{}", user_of(&daniel)), std::slice::from_ref(&daniel), Some(&answered), now() - 1).unwrap();
        sleep(seconds(1.6)).await;
        let sent = last(&daniel);
        assert_eq!((sent.detail.quote.unwrap().id, sent.detail.mentions.len()), (answered, 1));

        // One waits for somebody who hides whether he is here, the other for somebody who does not.
        let there = Script::read(now()).people.values().map(|p| p.jid.clone()).find(|jid| *jid != daniel && Demo::presence(jid) == Presence::Online).unwrap();
        let hidden = Script::read(now()).people.values().map(|p| p.jid.clone()).find(|jid| Demo::presence(jid) == Presence::Hidden).unwrap();
        for who in [&there, &hidden] {
            store.schedule_online(who, "are you there?", &[], None, now() + 3600).unwrap();
        }
        sleep(seconds(1.6)).await;
        assert_eq!(last(&there).text, "are you there?");
        assert_eq!(store.scheduled().unwrap().into_iter().filter(|s| s.online).map(|s| s.chat).collect::<Vec<_>>(), [hidden]);

        // Old files go once that is wanted, and can be had again.
        let policy = |after| Policy::of(&Settings { remove_files: after, ..Default::default() });
        let noor = person("noor");
        let old = store.gallery(&noor, &[Kind::Image], 99).unwrap().into_iter().find(|m| m.ts < now() - 31 * 86_400).unwrap();
        tx.send(Command::Policy(policy(RemoveAfter::Never))).unwrap();
        tx.send(Command::Policy(policy(RemoveAfter::Month))).unwrap();
        wait(&events, |e| *e == Event::Messages(noor.clone())).await;
        let here = || store.message(&noor, &old.id).unwrap().unwrap().detail.media.unwrap().path.is_some();
        let done = tidy::last(&store).unwrap();
        assert!(!here() && done.files > 0 && done.bytes > 10_000, "{done:?}");
        tx.send(Command::Download { chat: noor.clone(), id: old.id.clone() }).unwrap();
        wait(&events, |e| *e == Event::Messages(noor.clone())).await;
        assert!(here());

        tx.send(Command::CreateGroup { subject: "Boat".into(), members: vec![daniel.clone()] }).unwrap();
        let Event::OpenChat(group) = wait(&events, |e| matches!(e, Event::OpenChat(_))).await else { unreachable!() };
        tx.send(Command::ChangeGroup { group: group.clone(), change: GroupChange::Subject("Big boat".into()) }).unwrap();
        wait(&events, |e| matches!(e, Event::Group(g) if g.subject == "Big boat" && g.members.len() == 2)).await;
        assert_eq!(store.chat(ME, &group).unwrap().unwrap().name, "Big boat");

        tx.send(Command::Shutdown).unwrap();
        worker.await.unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn channels_are_found_followed_read_and_left() {
        let dir = folder("channels");
        let store = Arc::new(Store::open(std::path::Path::new(":memory:")).unwrap());
        let (tx, rx) = unbounded_channel();
        let (etx, events) = async_channel::unbounded();
        let mode = Mode { still: true, ..Default::default() };
        let worker = tokio::spawn(serve(store.clone(), Events(etx), rx, mode, dir.clone()));
        wait(&events, |e| *e == Event::Connection(Connection::Online)).await;
        let names = || store.channels(ME).unwrap().into_iter().map(|c| c.chat.name.clone()).collect::<Vec<_>>();
        let museum = store.channels(ME).unwrap()[0].facts.clone();

        let look = |link: &str| tx.send(Command::FindChannel(link.to_owned())).unwrap();
        look(&museum.link().unwrap());
        let is_known = |e: &Event| matches!(e, Event::ChannelFound { found: Ok(Some(c)), .. } if c.followed && c.facts.name == museum.name);
        wait(&events, is_known).await;
        look("https://whatsapp.com/channel/0029VaSOMEbodyELSE12345");
        let Event::ChannelFound { found: Ok(Some(sky)), .. } = wait(&events, |e| matches!(e, Event::ChannelFound { .. })).await else { panic!("nothing found") };
        assert!(!sky.followed && sky.picture.is_some() && !names().contains(&sky.facts.name));
        let sky = sky.facts.jid;
        tx.send(Command::FollowChannel(sky.clone())).unwrap();
        wait(&events, |e| *e == Event::OpenChat(sky.clone())).await;
        let new = store.channels(ME).unwrap().into_iter().find(|c| c.chat.jid == sky).unwrap();
        assert!(new.chat.unread == 0 && new.chat.is_muted(now()) && new.chat.avatar.is_some());
        assert_eq!(store.page_before(&sky, None, 99).unwrap().len(), 3);

        // Older posts come once, and then there are none.
        let before = store.page_before(&museum.jid, None, 99).unwrap();
        for found in [true, false] {
            tx.send(Command::Older(museum.jid.clone())).unwrap();
            wait(&events, |e| *e == Event::Older { chat: museum.jid.clone(), found }).await;
        }
        let all = store.page_before(&museum.jid, None, 99).unwrap();
        assert!(all.len() == before.len() + 3 && all[0].ts < before[0].ts && all.iter().all(|m| m.is_post() && m.sender_name == museum.name));
        assert_eq!(store.channels(ME).unwrap().into_iter().find(|c| c.chat.jid == museum.jid).unwrap().chat.unread, 2, "old ones are not new");

        let post = before.iter().find(|m| m.kind == Kind::Text && m.reactions.is_empty()).unwrap();
        tx.send(Command::React { chat: museum.jid.clone(), id: post.id.clone(), emoji: "🎉".into() }).unwrap();
        wait(&events, |e| *e == Event::Messages(museum.jid.clone())).await;
        let liked = store.message(&museum.jid, &post.id).unwrap().unwrap();
        assert!(liked.reactions[0].from_me && liked.detail.post.unwrap().reactions.contains(&("🎉".to_owned(), 1)));
        // In a chat it is a message like any other.
        let daniel = Script::read(now()).people["daniel"].jid.clone();
        tx.send(Command::Forward { from: museum.jid.clone(), ids: vec![post.id.clone()], to: vec![daniel.clone()] }).unwrap();
        wait(&events, |e| *e == Event::Messages(daniel.clone())).await;
        let copy = store.page_before(&daniel, None, 1).unwrap().pop().unwrap();
        assert!(copy.detail.forwarded && copy.detail.post.is_none() && copy.text == post.text);

        tx.send(Command::UnfollowChannel(sky.clone())).unwrap();
        wait(&events, |e| *e == Event::Messages(sky.clone())).await;
        assert!(names().len() == 3 && store.page_before(&sky, None, 9).unwrap().is_empty());
        drop(tx);
        worker.await.unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn people_answer_and_call() {
        let dir = folder("talk");
        let store = Arc::new(Store::open(std::path::Path::new(":memory:")).unwrap());
        let (tx, rx) = unbounded_channel();
        let (etx, events) = async_channel::unbounded();
        let worker = tokio::spawn(serve(store.clone(), Events(etx), rx, Mode { call: Some(Ring::Voice), ..Default::default() }, dir.clone()));
        wait(&events, |e| *e == Event::Connection(Connection::Online)).await;
        let script = Script::read(now());
        let (daniel, noor, lena) = (&script.people["daniel"].jid, &script.people["noor"].jid, &script.people["lena"].jid);
        tx.send(Command::Send { chat: daniel.clone(), text: "18:30?".into(), quote: None, mentions: vec![], preview: false }).unwrap();
        // The answer and the call are timed separately, so either may come first.
        let (mut answer, mut call, mut typed) = (None, None, false);
        while answer.is_none() || call.is_none() {
            match wait(&events, |_| true).await {
                Event::Activity { chat, activity: Activity::Typing, .. } => typed |= chat == *daniel,
                Event::Arrived { chat, id, .. } if chat == *daniel => answer = Some(id),
                Event::Call(c) => call = Some(c.id),
                _ => {}
            }
        }
        assert!(typed && !store.message(daniel, &answer.unwrap()).unwrap().unwrap().from_me);
        let id = call.unwrap();
        tx.send(Command::RejectCall(id)).unwrap();
        // The line in the chat comes first, then the popup goes.
        wait(&events, |e| *e == Event::Messages(noor.clone())).await;
        wait(&events, |e| matches!(e, Event::CallGone(_))).await;
        assert!(!store.calls().unwrap()[0].missed, "I declined it, so I did not miss it");

        let photo = store.gallery(noor, &[Kind::Image], 1).unwrap().pop().unwrap();
        tx.send(Command::Forward { from: noor.clone(), ids: vec![photo.id], to: vec![lena.clone()] }).unwrap();
        wait(&events, |e| *e == Event::Messages(lena.clone())).await;
        let copy = store.page_before(lena, None, 1).unwrap().pop().unwrap();
        assert!(copy.detail.forwarded && copy.has_thumb && copy.detail.media.as_ref().unwrap().path != photo.detail.media.unwrap().path);
        drop(tx);
        worker.await.unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn a_call_is_placed_talked_in_and_ended() {
        let dir = folder("call");
        let store = Arc::new(Store::open(std::path::Path::new(":memory:")).unwrap());
        let (tx, rx) = unbounded_channel();
        let (etx, events) = async_channel::unbounded();
        let mode = Mode { still: true, ..Default::default() };
        let worker = tokio::spawn(serve(store.clone(), Events(etx), rx, mode, dir.clone()));
        wait(&events, |e| *e == Event::Connection(Connection::Online)).await;
        let yuki = Script::read(now()).people["yuki"].jid.clone();
        tx.send(Command::Call { chat: yuki.clone(), video: true }).unwrap();
        let mut steps = vec![];
        let call = loop {
            if let Event::Call(c) = wait(&events, |e| matches!(e, Event::Call(_))).await {
                assert!(c.chat == yuki && !c.incoming && c.camera);
                steps.push(c.phase.clone());
                if matches!(c.phase, CallPhase::Active { .. }) {
                    break c;
                }
            }
        };
        assert_eq!(steps[..3], [CallPhase::Calling { rings: false }, CallPhase::Calling { rings: true }, CallPhase::Connecting]);
        assert!(call.peer_camera);
        tokio::time::timeout(Duration::from_secs(5), async {
            while crate::call::theirs().is_none() || crate::call::mine().is_none() || crate::call::levels().1 == 0. {
                sleep(seconds(0.05)).await;
            }
        })
        .await
        .expect("both pictures and the level");
        // A second call has to wait.
        tx.send(Command::Call { chat: yuki.clone(), video: false }).unwrap();
        wait(&events, |e| matches!(e, Event::Error(_))).await;
        tx.send(Command::MuteCall { id: call.id.clone(), on: true }).unwrap();
        wait(&events, |e| matches!(e, Event::Call(c) if c.muted)).await;
        tx.send(Command::CameraCall { id: call.id.clone(), on: false }).unwrap();
        wait(&events, |e| matches!(e, Event::Call(c) if !c.camera)).await;
        tx.send(Command::HangUp(call.id.clone())).unwrap();
        wait(&events, |e| matches!(e, Event::Call(c) if c.phase == CallPhase::Ended("Call ended".into()))).await;
        wait(&events, |e| *e == Event::CallGone(call.id.clone())).await;
        let logged = &store.calls().unwrap()[0];
        assert!(logged.chat == yuki && logged.from_me && logged.video && !logged.missed);
        drop(tx);
        worker.await.unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn pairing_leaves_the_archive_empty() {
        let store = Arc::new(Store::open(std::path::Path::new(":memory:")).unwrap());
        let (tx, rx) = unbounded_channel();
        let (etx, events) = async_channel::unbounded();
        let mode = Mode { pairing: true, ..Default::default() };
        let worker = tokio::spawn(serve(store.clone(), Events(etx), rx, mode, folder("pair")));
        wait(&events, |e| matches!(e, Event::Connection(Connection::Pairing { qr: Some(_), .. }))).await;
        tx.send(Command::PairWithPhone("+1 555 0100".into())).unwrap();
        wait(&events, |e| matches!(e, Event::Connection(Connection::Pairing { code: Some(_), .. }))).await;
        assert!(store.chats(ME).unwrap().is_empty());
        drop(tx);
        worker.await.unwrap();
    }
}
