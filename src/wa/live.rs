//! The worker that speaks to WhatsApp through `whatsapp-rust`.
//!
//! One loop owns the connection and takes commands and library events in order. The store is
//! written before anything else happens, so slow network work can run beside the loop: whatever
//! it finds is written to the store too, and an event tells the interface to look again.

mod actions;
mod calls;
mod channels;
pub mod faces;
mod history;
mod incoming;
pub mod media;
mod notice;
mod preview;
mod send;
#[cfg(test)]
mod tests;
mod viewers;

pub use channels::channel_code;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use parking_lot::{Mutex, RwLock};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;
use whatsapp_rust::pair_code::PairCodeOptions;
use whatsapp_rust::prelude::*;
use whatsapp_rust::{HookResult, InboundDurabilityHook, PresencePolicy};
use whatsapp_rust::wacore_binary::JidExt;
use whatsapp_rust::wacore::store::DevicePropsOverride;

use super::{Command, Commands, Event as Out, Events, Paths, Policy, convert, tidy};
// Named, because the library's prelude has a `Connection` too.
use crate::model::Connection;
use crate::model::*;
use crate::store::Store;

/// Shown for a message whose keys have not arrived; a later copy with the same id replaces it.
const WAITING: &str = "Waiting for this message. Open WhatsApp on your phone.";
/// Set in the store when the session file could not be deleted while it was still open.
const DEAD_SESSION: &str = "session_dead";

/// WhatsApp is asked again about somebody a message waits for when it has said nothing for this long.
const ASK_AGAIN: Duration = Duration::from_secs(15 * 60);

/// The number of no connection, for when what one says about itself does not matter any more.
const NOBODY: u64 = 0;

/// What the library hands over, with the number of the connection it came from.
type FromLibrary = (u64, Inbound, Arc<Client>);

enum Inbound {
    Event(Arc<Event>),
    /// Messages the server forgets once they are acknowledged, which happens after the answer.
    Messages(Vec<InboundMessage>, oneshot::Sender<()>),
}

/// Holds an acknowledgement back until the messages are in the archive, so that neither a crash nor
/// a full disk loses one: the server sends them again.
struct Commit {
    generation: u64,
    to: UnboundedSender<FromLibrary>,
}

#[whatsapp_rust::async_trait]
impl InboundDurabilityHook for Commit {
    async fn on_messages(&self, client: Arc<Client>, batch: &[InboundMessage]) -> HookResult<()> {
        let (done, stored) = oneshot::channel();
        let _ = self.to.send((self.generation, Inbound::Messages(batch.to_vec(), done), client));
        stored.await.map_err(|_| "the messages could not be stored".into())
    }
}

#[derive(Default)]
struct State {
    qr: Option<String>,
    code: Option<String>,
    /// The call that is shown.
    call: Option<calls::Running>,
    /// Calls that came during another one and ring on the phone only, by their id.
    elsewhere: HashMap<String, CallEntry>,
    /// Chats waiting for older messages from the phone, with the request's serial.
    older: HashMap<String, u64>,
    serial: u64,
    downloading: HashSet<(String, String)>,
    /// Read receipts that could not be sent while offline: chat, message, sender.
    reads: Vec<(String, String, String)>,
    /// The chat the person looked at last.
    open: Option<String>,
    /// Whose about text has been looked up since Tern started.
    abouts: HashSet<String>,
    channels: channels::Channels,
    /// People a message waits for, and when WhatsApp was asked about them on this connection.
    asked: HashMap<String, Instant>,
    /// Who is online, as far as WhatsApp says so.
    online: HashSet<String>,
    /// Who has written or read something since this was last looked at, and so is there as well.
    active: HashSet<String>,
    /// Old files are being removed.
    tidying: bool,
    /// A problem that retrying will not solve; keeps its text on screen.
    fatal: bool,
    /// There is a session that WhatsApp knows, rather than one that waits for its code to be scanned.
    linked: bool,
}

struct Live {
    paths: Arc<Paths>,
    store: Arc<Store>,
    events: Events,
    policy: RwLock<Policy>,
    client: RwLock<Option<Arc<Client>>>,
    online: AtomicBool,
    /// The archive refused a read or a write since this was last looked at.
    trouble: AtomicBool,
    /// The person has been told that messages cannot be stored.
    warned: AtomicBool,
    /// Names could be looked up at the last try.
    network: AtomicBool,
    /// Tern's window is in front.
    front: AtomicBool,
    me: RwLock<Me>,
    state: Mutex<State>,
    /// Files are prepared one at a time, in the order they were attached.
    prepare: tokio::sync::Mutex<()>,
    /// One lock per chat keeps its messages in order on the wire.
    outbox: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    faces: Mutex<faces::Faces>,
    /// Held while a profile picture is asked for.
    asking: tokio::sync::Mutex<()>,
    /// Goes up when an account is forgotten, so that nothing of it is written afterwards.
    epoch: AtomicU64,
    /// History for the importer, with the epoch it belongs to.
    history: UnboundedSender<(u64, Arc<Event>)>,
}

/// Logs a library error at debug level and replaces it with a sentence for people.
trait Say<T> {
    fn say(self, text: &str) -> Result<T>;
}

impl<T, E: std::fmt::Display> Say<T> for std::result::Result<T, E> {
    fn say(self, text: &str) -> Result<T> {
        self.map_err(|error| {
            log::debug!("{text} ({error})");
            anyhow!("{text}")
        })
    }
}

/// What the loop must do with the connection after a library event.
enum After {
    Nothing,
    /// Stop and wait for the person to ask again.
    Stop,
    /// The phone removed this device: stop and delete the session.
    Forget,
}

pub async fn run(
    paths: Arc<Paths>,
    store: Arc<Store>,
    policy: Policy,
    events: Events,
    mut rx: Commands,
) -> Result<()> {
    for dir in [paths.media(), paths.avatars()] {
        std::fs::create_dir_all(&dir)
            .say("Tern cannot create its data folder. Check that the disk is not full and that you may write to it.")?;
    }
    let me = Me {
        jid: store.get("me").unwrap_or_default(),
        lid: store.get("me_lid").unwrap_or_default(),
        name: store.get("me_name").unwrap_or_default(),
    };
    let (history, history_rx) = unbounded_channel();
    let app = Arc::new(Live {
        paths,
        store,
        events,
        policy: RwLock::new(policy),
        client: RwLock::new(None),
        online: AtomicBool::new(false),
        trouble: AtomicBool::new(false),
        warned: AtomicBool::new(false),
        network: AtomicBool::new(true),
        front: AtomicBool::new(false),
        me: RwLock::new(me.clone()),
        state: Mutex::default(),
        prepare: Default::default(),
        outbox: Mutex::default(),
        faces: Mutex::default(),
        asking: Default::default(),
        epoch: AtomicU64::new(0),
        history,
    });
    if !me.jid.is_empty() {
        app.emit(Out::Me(me));
    }
    let (older, begun) = (app.clone(), std::time::SystemTime::now());
    tokio::task::spawn_blocking(move || {
        tidy::leftovers(&older.store, &older.paths.media(), begun);
        older.read_again()
    });
    tokio::spawn(history::importer(app.clone(), history_rx));

    let (lib_tx, mut lib_rx) = unbounded_channel::<FromLibrary>();
    // Events of a connection that has been replaced are told apart by its number.
    let mut generation = 1;
    let mut bot = app.start(generation, &lib_tx).await;
    let mut tick = tokio::time::interval(Duration::from_secs(5));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut ticks = 0u32;
    let mut unreachable = 0u32;
    let mut last = now();
    loop {
        tokio::select! {
            command = rx.recv() => match command {
                None | Some(Command::Shutdown) => break,
                Some(Command::Reconnect) => {
                    app.stop(bot.take(), &mut lib_rx).await;
                    generation += 1;
                    bot = app.start(generation, &lib_tx).await;
                }
                Some(Command::Logout) => {
                    let client = app.client.read().clone();
                    if let Some(client) = client {
                        let _ = app.attend(tokio::time::timeout(Duration::from_secs(8), client.logout()), &mut lib_rx).await;
                    }
                    app.stop(bot.take(), &mut lib_rx).await;
                    app.forget_everything().await;
                    generation += 1;
                    bot = app.start(generation, &lib_tx).await;
                }
                Some(Command::PairWithPhone(phone)) => {
                    if bot.is_none() {
                        generation += 1;
                        bot = app.start(generation, &lib_tx).await;
                    }
                    let app = app.clone();
                    tokio::spawn(async move {
                        if let Err(error) = app.pair(&phone).await {
                            app.emit(Out::Error(error.to_string()));
                        }
                    });
                }
                Some(command) => app.launch(command).await,
            },
            Some(item) = lib_rx.recv() => match app.take_in(item, generation) {
                After::Nothing => {}
                After::Stop => app.stop(bot.take(), &mut lib_rx).await,
                After::Forget => {
                    app.stop(bot.take(), &mut lib_rx).await;
                    app.clear_session().await;
                }
            },
            _ = tick.tick() => {
                ticks += 1;
                app.housekeeping(ticks.is_multiple_of(12)).await;
                let waiting = bot.is_some() && app.has_session() && !app.is_online() && !app.state.lock().fatal;
                unreachable = if waiting { unreachable + 1 } else { 0 };
                if unreachable == 4 {
                    app.emit(Out::Connection(Connection::Offline("WhatsApp cannot be reached. Trying again…".into())));
                }
                // The clock runs on while the computer sleeps; no connection survives that, and
                // without a word it takes a minute to notice.
                let slept = now() - std::mem::replace(&mut last, now()) > 60;
                if slept && app.has_session() {
                    tokio::spawn(app.clone().reconnect_now());
                } else if waiting {
                    tokio::spawn(app.clone().look_for_network());
                }
            }
        }
    }
    let _ = tokio::task::spawn_blocking(super::wait_for_files).await;
    app.stop(bot.take(), &mut lib_rx).await;
    app.keep(app.store.checkpoint());
    Ok(())
}

/// Events about the connection itself. They mean nothing once it has been replaced or closed.
fn about_connection(event: &Event) -> bool {
    matches!(
        event,
        Event::PairingQrCode(_)
            | Event::PairingCode(_)
            | Event::PairingCodeError(_)
            | Event::PairingQrCodesExhausted(_)
            | Event::QrScannedWithoutMultidevice(_)
            | Event::PairSuccess(_)
            | Event::PairError(_)
            | Event::Connected(_)
            | Event::Disconnected(_)
            | Event::LoggedOut(_)
            | Event::ClientOutdated(_)
            | Event::StreamReplaced(_)
            | Event::TemporaryBan(_)
            | Event::ConnectFailure(_)
    )
}

impl Live {
    // ---- connection -----------------------------------------------------------------------

    /// This computer is linked, so there is something to wait for when there is no connection.
    fn has_session(&self) -> bool {
        self.state.lock().linked
    }

    /// Handles one thing from the library.
    fn take_in(self: &Arc<Self>, (from, inbound, client): FromLibrary, generation: u64) -> After {
        match inbound {
            Inbound::Messages(batch, done) => self.commit(&batch, &client, done),
            // Of a connection that was replaced, everything but its own state still counts.
            Inbound::Event(event) if from == generation || !(about_connection(&event) || self.me().is_empty()) => {
                return self.on_event(event, client);
            }
            Inbound::Event(_) => {}
        }
        After::Nothing
    }

    /// Stores messages and says so. Without an answer they stay on the server.
    fn commit(self: &Arc<Self>, batch: &[InboundMessage], client: &Arc<Client>, done: oneshot::Sender<()>) {
        // Logged out in the meantime: these belong to nobody here.
        if self.me().is_empty() {
            return;
        }
        self.trouble.store(false, Ordering::Relaxed);
        for message in batch {
            self.on_message(message, !message.info.is_offline, client);
        }
        let stored = !self.trouble.load(Ordering::Relaxed);
        if stored {
            let _ = done.send(());
        }
        // Once, until it works again.
        if !self.warned.swap(!stored, Ordering::Relaxed) && !stored {
            self.emit(Out::Error("New messages cannot be saved. Make room on the disk, then reconnect to get them.".into()));
        }
    }

    async fn start(self: &Arc<Self>, generation: u64, events: &UnboundedSender<FromLibrary>) -> Option<BotHandle> {
        let is_dead = || self.store.get(DEAD_SESSION).is_some_and(|v| v == "1");
        if is_dead() {
            self.clear_session().await;
            // Somebody has logged out of it, and it would bring their account back.
            if is_dead() {
                self.emit(Out::Connection(Connection::Offline("The last session is still being closed. Try again in a moment.".into())));
                return None;
            }
        }
        {
            let mut state = self.state.lock();
            // Whoever waits for older messages is told in time that none came.
            let State { reads, older, serial, open, channels, .. } = std::mem::take(&mut *state);
            *state = State { reads, older, serial, open, channels, ..Default::default() };
        }
        // Such a session can only be linked anew. The messages do not depend on it.
        if crate::store::is_damaged(&self.paths.session()) {
            log::error!("the session is damaged; this computer has to be linked again");
            self.keep(crate::store::set_aside(&self.paths.session()));
        }
        let linked = !self.me().is_empty() && self.paths.session().exists();
        self.state.lock().linked = linked;
        self.emit(Out::Connection(if linked {
            Connection::Connecting
        } else {
            Connection::Pairing { qr: None, code: None }
        }));
        match self.build(generation, events.clone()).await {
            Ok(bot) => {
                *self.client.write() = Some(bot.client());
                Some(bot.spawn())
            }
            Err(error) => {
                log::error!("the session could not be opened: {error:#}");
                self.emit(Out::Connection(Connection::Offline(
                    "The session on this computer could not be opened. Reconnect to try again, or log out to start over.".into(),
                )));
                None
            }
        }
    }

    async fn build(&self, generation: u64, events: UnboundedSender<FromLibrary>) -> Result<Bot> {
        let session = self.paths.session();
        let store = SqliteStore::open(session.to_string_lossy().as_ref()).await?;
        let props = DevicePropsOverride::new()
            .with_os("Tern (Windows)")
            .with_platform_type(wa::device_props::PlatformType::DESKTOP);
        Ok(Bot::builder()
            .with_backend(store)
            .with_device_props(props)
            .with_presence_policy(PresencePolicy::Manual)
            .with_inbound_durability_hook(Commit { generation, to: events.clone() })
            .with_history_sync_capture_hook(history::Capture(self.paths.root.join(history::SPOOL)))
            .on_event(move |event: Arc<Event>, client: Arc<Client>| {
                let _ = events.send((generation, Inbound::Event(event), client));
                std::future::ready(())
            })
            .build()
            .await?)
    }

    /// Closes the connection. What had arrived is still stored, and the library waits for that.
    async fn stop(self: &Arc<Self>, bot: Option<BotHandle>, from: &mut UnboundedReceiver<FromLibrary>) {
        self.abandon_call().await;
        self.online.store(false, Ordering::Relaxed);
        *self.client.write() = None;
        if let Some(bot) = bot
            && self.attend(tokio::time::timeout(Duration::from_secs(2), bot.shutdown()), from).await.is_err()
        {
            log::warn!("the connection did not close in time");
        }
        while let Ok(item) = from.try_recv() {
            self.take_in(item, NOBODY);
        }
    }

    /// Does something that ends the connection, without leaving the library waiting for its messages
    /// to be stored: until they are, it does not finish either.
    async fn attend<T>(self: &Arc<Self>, work: impl Future<Output = T>, from: &mut UnboundedReceiver<FromLibrary>) -> T {
        let mut work = std::pin::pin!(work);
        loop {
            tokio::select! {
                done = &mut work => return done,
                Some(item) = from.recv() => { self.take_in(item, NOBODY); }
            }
        }
    }

    /// Deletes the session files. Windows refuses while a task still holds the database open, so
    /// this waits a little and otherwise leaves a mark for the next start.
    async fn clear_session(&self) {
        let session = self.paths.session();
        let mut left = true;
        for _ in 0..20 {
            left = false;
            for suffix in ["", "-wal", "-shm", "-journal"] {
                let mut path = session.clone().into_os_string();
                path.push(suffix);
                let path = std::path::PathBuf::from(path);
                left |= path.exists() && std::fs::remove_file(&path).is_err();
            }
            if !left {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        if left {
            log::warn!("the old session is still open; it is deleted at the next start");
        }
        self.keep(self.store.set(DEAD_SESSION, if left { "1" } else { "0" }));
    }

    /// Deletes the archive's content and all files that came with it.
    fn wipe(&self) {
        // First, so that an import that is still running stops at its next write.
        self.epoch.fetch_add(1, Ordering::SeqCst);
        self.keep(self.store.wipe());
        *self.faces.lock() = Default::default();
        {
            let mut state = self.state.lock();
            state.abouts.clear();
            state.channels.forget();
            (state.open, state.reads, state.older) = Default::default();
        }
        for dir in [self.paths.media(), self.paths.avatars(), self.paths.root.join(history::SPOOL)] {
            if let Err(error) = std::fs::remove_dir_all(&dir)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                log::warn!("a data folder could not be emptied: {error}");
            }
            let _ = std::fs::create_dir_all(&dir);
        }
    }

    async fn forget_everything(&self) {
        self.wipe();
        *self.me.write() = Me::default();
        self.clear_session().await;
        self.emit(Out::Me(Me::default()));
        self.emit(Out::Chats);
    }

    /// Between two attempts the library waits up to a quarter of an hour. That is pointless once
    /// there is a network again, which shows in names that can be looked up after they could not.
    async fn look_for_network(self: Arc<Self>) {
        let there = tokio::net::lookup_host(("web.whatsapp.com", 443)).await.is_ok();
        if !self.network.swap(there, Ordering::Relaxed) && there {
            self.reconnect_now().await;
        }
    }

    async fn reconnect_now(self: Arc<Self>) {
        let client = self.client.read().clone();
        if let Some(client) = client {
            client.reconnect_immediately().await;
        }
    }

    async fn pair(&self, phone: &str) -> Result<()> {
        let digits: String = phone.chars().filter(char::is_ascii_digit).collect();
        let digits = digits.trim_start_matches('0').to_owned();
        if !(7..=15).contains(&digits.len()) {
            return Err(anyhow!("That does not look like a phone number. Include the country code, for example +31 6 1234 5678."));
        }
        let client = self.client.read().clone().ok_or_else(|| anyhow!("There is no connection to WhatsApp. Reconnect and try again."))?;
        client
            .wait_for_socket_ready(Duration::from_secs(20))
            .await
            .say("WhatsApp cannot be reached. Check your internet connection and try again.")?;
        let options = PairCodeOptions { phone_number: digits, ..Default::default() };
        let code = client
            .pair_with_code(options)
            .await
            .say("WhatsApp did not give a code for this number. Check the number, wait a minute and try again.")?;
        self.show_pairing(|s| s.code = Some(code));
        Ok(())
    }

    fn show_pairing(&self, change: impl FnOnce(&mut State)) {
        let mut state = self.state.lock();
        state.linked = false;
        change(&mut state);
        self.emit(Out::Connection(Connection::Pairing { qr: state.qr.clone(), code: state.code.clone() }));
    }

    /// Runs once per connection, after the server has accepted this device.
    async fn on_connected(self: Arc<Self>, client: Arc<Client>) {
        self.remember_me(client.pn(), client.lid(), &client.push_name());
        self.online.store(true, Ordering::Relaxed);
        {
            let mut state = self.state.lock();
            state.fatal = false;
            state.online.clear();
        }
        self.emit(Out::Connection(Connection::Online));
        self.show_presence(&client).await;

        let reads = std::mem::take(&mut self.state.lock().reads);
        self.send_reads(&client, reads).await;
        self.deliver_waiting();
        tokio::spawn(self.clone().on_connected_channels());
        match client.groups().list_participating().await {
            Ok(groups) => {
                for group in groups {
                    let jid = group.id.to_string();
                    if let Some(subject) = group.subject.filter(|s| !s.is_empty())
                        && self.store.chat(&self.me(), &jid).ok().flatten().is_some_and(|c| c.name != subject)
                    {
                        self.keep(self.store.set_chat_name(&jid, &subject));
                    }
                }
                self.emit(Out::Chats);
            }
            Err(error) => log::debug!("groups could not be listed: {error}"),
        }
        self.load_blocked(&client).await;
        self.more_faces();
    }

    /// Online only while Tern is in front: it runs all day beside the clock, and as long as a
    /// computer is online the phone does not announce new messages.
    async fn show_presence(&self, client: &Client) {
        let result = if self.appears_online() {
            client.presence().set_available().await
        } else {
            client.presence().set_unavailable().await
        };
        // WhatsApp tells those who are away less about others, so what it said before says nothing now.
        self.state.lock().asked.clear();
        if let Err(error) = result {
            log::debug!("presence was not sent: {error}");
        }
    }

    fn appears_online(&self) -> bool {
        self.policy.read().appear_online && self.front.load(Ordering::Relaxed)
    }

    fn remember_me(&self, pn: Option<Jid>, lid: Option<Jid>, name: &str) {
        let Some(pn) = pn else { return };
        let jid = bare(&pn.to_string());
        let old = self.me.read().clone();
        if !old.jid.is_empty() && old.jid != jid {
            // Another account's messages must never mix with this one's.
            log::info!("a different account was linked; clearing the previous archive");
            self.wipe();
            self.emit(Out::Chats);
        }
        let lid = lid.map(|l| bare(&l.to_string())).unwrap_or(old.lid);
        let name = if name.is_empty() { old.name } else { name.to_owned() };
        let me = Me { jid, lid, name };
        *self.me.write() = me.clone();
        for (key, value) in [("me", &me.jid), ("me_lid", &me.lid), ("me_name", &me.name)] {
            self.keep(self.store.set(key, value));
        }
        if !me.lid.is_empty() {
            self.keep(self.store.learn_alias(&me.lid, &me.jid));
        }
        self.emit(Out::Me(me));
    }

    // ---- helpers --------------------------------------------------------------------------

    fn emit(&self, event: Out) {
        self.events.emit(event);
    }

    /// New content in a chat also moves it in the list.
    fn changed(&self, chat: &str) {
        self.emit(Out::Messages(chat.to_owned()));
        self.emit(Out::Chats);
    }

    /// Store errors mean a full or failing disk; nothing better can be done than say so.
    fn keep<T>(&self, result: Result<T>) -> Option<T> {
        result
            .inspect_err(|error| {
                self.trouble.store(true, Ordering::Relaxed);
                log::error!("the archive could not be read or written: {error:#}");
            })
            .ok()
    }

    fn is_online(&self) -> bool {
        self.online.load(Ordering::Relaxed)
    }

    fn client(&self) -> Result<Arc<Client>> {
        self.client
            .read()
            .clone()
            .filter(|_| self.is_online())
            .ok_or_else(|| anyhow!("You are offline. Try again when Tern has reconnected."))
    }

    fn me(&self) -> String {
        self.me.read().jid.clone()
    }

    fn canonical(&self, jid: &Jid) -> String {
        self.store.canonical(&jid.to_string())
    }

    /// Files the pair when the two forms are one hidden id and one phone number.
    fn learn(&self, a: &Jid, b: Option<&Jid>) {
        let Some(b) = b else { return };
        let (lid, pn) = if a.is_lid() && b.is_pn() {
            (a, b)
        } else if a.is_pn() && b.is_lid() {
            (b, a)
        } else {
            return;
        };
        let (lid, pn) = (bare(&lid.to_string()), bare(&pn.to_string()));
        if self.keep(self.store.learn_alias(&lid, &pn)) == Some(true) {
            self.emit(Out::Chats);
            // The chat on screen has just become part of another one.
            if self.state.lock().open.take_if(|open| *open == lid).is_some() {
                self.emit(Out::OpenChat(pn));
            }
        }
    }

    fn name(&self, jid: &str) -> String {
        if jid == self.me() { "You".into() } else { self.store.name_of(jid) }
    }

    /// Starts a command here and moves it to its own task at the first wait. What it writes to
    /// the store before that, and its place in the queues, therefore follow the order of the
    /// commands.
    async fn launch(self: &Arc<Self>, command: Command) {
        let app = self.clone();
        let mut work: std::pin::Pin<Box<dyn Future<Output = ()> + Send>> = Box::pin(async move {
            if let Err(error) = app.act(command).await {
                app.emit(Out::Error(error.to_string()));
            }
        });
        if futures::poll!(work.as_mut()).is_pending() {
            tokio::spawn(work);
        }
    }

    /// Gives messages of businesses their buttons that came before Tern could show them.
    fn read_again(&self) {
        const DONE: &str = "cards";
        if self.store.get(DONE).is_some() {
            return;
        }
        let read = |raw: &[u8]| match convert::parse(&convert::decode(raw)?) {
            convert::Parsed::Message(body) => Some(body).filter(|b| b.detail.card.is_some()),
            _ => None,
        };
        if let Some(n) = self.keep(self.store.read_again(read)) {
            self.keep(self.store.set(DONE, "1"));
            if n > 0 {
                self.emit(Out::Chats);
            }
        }
    }

    async fn housekeeping(self: &Arc<Self>, each_minute: bool) {
        if !self.me.read().jid.is_empty() {
            let plans = self.keep(self.store.scheduled()).unwrap_or_default();
            self.look_out(&plans);
            let there = self.who_is_there();
            for due in plans.into_iter().filter(|s| s.at <= now() || (s.online && there.contains(&s.chat))) {
                if self.keep(self.store.take_scheduled(due.id)) == Some(true) {
                    if due.at < now() - send::FRESH {
                        self.came_too_late(due);
                        continue;
                    }
                    let preview = self.policy.read().link_previews;
                    // Not through the queue, where closing the app could come before it.
                    self.launch(Command::Send { chat: due.chat, text: due.text, quote: due.quote, mentions: due.mentions, preview }).await;
                }
            }
        }
        if each_minute && let Some((chats, files)) = self.keep(self.store.purge_expired()) && !chats.is_empty() {
            for chat in chats {
                self.emit(Out::Messages(chat));
            }
            self.emit(Out::Chats);
            self.discard(Ok(files));
        }
        if each_minute {
            self.trim_channels();
            self.tidy();
        }
    }

    /// Asks WhatsApp about everybody a message waits for: once on every connection, when Tern comes to the front or
    /// leaves it, and otherwise only now and then.
    fn look_out(self: &Arc<Self>, plans: &[Scheduled]) {
        let Ok(client) = self.client() else { return };
        let mut people: Vec<String> = plans.iter().filter(|p| p.online).map(|p| p.chat.clone()).collect();
        people.dedup();
        {
            let asked = &mut self.state.lock().asked;
            people.retain(|who| asked.get(who).is_none_or(|at| at.elapsed() >= ASK_AGAIN));
            asked.extend(people.iter().map(|who| (who.clone(), Instant::now())));
        }
        if people.is_empty() {
            return;
        }
        tokio::spawn(async move {
            for who in people {
                let Ok(jid) = parse_jid(&who) else { continue };
                follow(&client, &jid).await;
                tokio::time::sleep(Duration::from_millis(400)).await;
            }
        });
    }

    /// Everybody who is online, or did something since the last call that only somebody who is there does.
    fn who_is_there(&self) -> HashSet<String> {
        let mut state = self.state.lock();
        let mut there = std::mem::take(&mut state.active);
        there.extend(state.online.iter().cloned());
        there
    }

    /// Removes downloaded files that have grown old, once a day and beside everything else.
    fn tidy(self: &Arc<Self>) {
        let Some(days) = self.policy.read().remove_files else { return };
        if !tidy::is_due(tidy::last(&self.store).as_ref(), days, now()) || std::mem::replace(&mut self.state.lock().tidying, true) {
            return;
        }
        let app = self.clone();
        tokio::task::spawn_blocking(move || {
            if let Some((_, chats)) = app.keep(tidy::run(&app.store, &app.paths.media(), days, tidy::LATELY, now())) {
                chats.into_iter().for_each(|chat| app.emit(Out::Messages(chat)));
                app.emit(Out::Chats);
            }
            app.state.lock().tidying = false;
        });
    }

    /// Deletes files that no message uses any more. Only Tern's own copies: a very large file is
    /// sent from where it is, and that one is the person's.
    fn discard(self: &Arc<Self>, files: Result<Vec<String>>) {
        let files = self.keep(files).unwrap_or_default();
        if files.is_empty() {
            return;
        }
        let app = self.clone();
        tokio::task::spawn_blocking(move || {
            for file in files {
                let path = std::path::Path::new(&file);
                if path.starts_with(app.paths.media())
                    && app.keep(app.store.needs_file(&file)) == Some(false)
                    && let Err(error) = std::fs::remove_file(path)
                {
                    log::debug!("a file could not be deleted: {error}");
                }
            }
        });
    }
}

/// The hidden id of a person who is known by number, as soon as WhatsApp has told it. It uses that itself by now, and
/// sometimes refuses to say of the number what it says of the hidden id.
async fn hidden(client: &Client, jid: &Jid) -> Option<Jid> {
    let known = if jid.is_pn() { client.get_lid_pn_entry(jid).await.ok().flatten() } else { None };
    known.map(|pair| Jid::lid(&*pair.lid))
}

/// Asks to be told when somebody is online.
async fn follow(client: &Client, jid: &Jid) {
    for jid in hidden(client, jid).await.iter().chain([jid]) {
        if let Err(error) = client.presence().subscribe(jid).await {
            log::debug!("presence was not requested: {error}");
        }
    }
}

/// Reads a JID; the interface only hands back what the store gave it, so failure is unusual.
fn parse_jid(jid: &str) -> Result<Jid> {
    jid.parse::<Jid>().ok().filter(|j| !j.user.is_empty()).ok_or_else(|| anyhow!("This chat has an address WhatsApp does not know."))
}
