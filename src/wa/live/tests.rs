//! Drives the worker without a connection: what it files, and what it tells the interface.

use whatsapp_rust::HistorySyncCaptureHook;
use whatsapp_rust::types::events::LazyHistorySync;
use whatsapp_rust::types::message::MessageSource;

use super::*;
use crate::wa::{Upload, convert};

const ME: &str = "15550000001@s.whatsapp.net";
const MAYA: &str = "15550000002@s.whatsapp.net";
const MAYA_LID: &str = "900000000002@lid";
const GROUP: &str = "120363000000000001@g.us";

struct Fixture {
    app: Arc<Live>,
    client: Arc<Client>,
    events: async_channel::Receiver<Out>,
    root: Root,
}

/// The folder of a test, deleted when it is over.
struct Root(std::path::PathBuf);

impl std::ops::Deref for Root {
    type Target = std::path::Path;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        // Tasks hold on to the databases until the runtime of the test ends, which is after this.
        let root = std::mem::take(&mut self.0);
        std::thread::spawn(move || {
            for _ in 0..200 {
                if std::fs::remove_dir_all(&root).is_ok() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        });
    }
}

/// A worker with an account, and a client that is built but never connected.
async fn fixture(name: &str) -> Fixture {
    let root = std::env::temp_dir().join(format!("tern-live-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = Arc::new(Paths { root: root.clone() });
    for dir in [paths.media(), paths.avatars()] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let store = Arc::new(Store::open(&paths.archive()).unwrap());
    store.set("me", ME).unwrap();
    let session = paths.session().to_string_lossy().into_owned();
    let client = Bot::builder().with_backend(SqliteStore::open(&session).await.unwrap()).build().await.unwrap().client();
    let (etx, events) = async_channel::unbounded();
    let (history, _) = unbounded_channel();
    let policy = Policy::of(&crate::settings::Settings::default());
    let app = Arc::new(Live {
        paths,
        store,
        events: Events(etx),
        policy: RwLock::new(policy),
        client: RwLock::new(None),
        online: AtomicBool::new(false),
        trouble: AtomicBool::new(false),
        warned: AtomicBool::new(false),
        network: AtomicBool::new(true),
        front: AtomicBool::new(false),
        me: RwLock::new(Me { jid: ME.into(), ..Default::default() }),
        state: Mutex::default(),
        prepare: Default::default(),
        outbox: Mutex::default(),
        faces: Mutex::default(),
        asking: Default::default(),
        epoch: AtomicU64::new(0),
        history,
    });
    Fixture { app, client, events, root: Root(root) }
}

impl Fixture {
    fn inbound(&self, chat: &str, sender: &str, alt: Option<&str>, id: &str, ts: i64, message: wa::Message) -> InboundMessage {
        let source = MessageSource {
            chat: chat.parse().unwrap(),
            sender: sender.parse().unwrap(),
            sender_alt: alt.map(|a| a.parse().unwrap()),
            is_from_me: sender == ME,
            is_group: chat.ends_with("@g.us"),
            ..Default::default()
        };
        let info = MessageInfo {
            id: id.into(),
            source,
            push_name: "Maya".into(),
            timestamp: whatsapp_rust::wacore::time::from_secs(ts).unwrap(),
            ..Default::default()
        };
        InboundMessage::builder().message(Arc::new(message)).info(Arc::new(info)).build()
    }

    fn receive(&self, chat: &str, sender: &str, alt: Option<&str>, id: &str, ts: i64, message: wa::Message) {
        let inbound = self.inbound(chat, sender, alt, id, ts, message);
        let batch = MessageBatch::builder().messages(vec![inbound].into()).origin(BatchOrigin::Live).hook_committed(false).build();
        self.app.on_event(Arc::new(Event::Messages(batch)), self.client.clone());
    }

    fn drain(&self) -> Vec<Out> {
        std::iter::from_fn(|| self.events.try_recv().ok()).collect()
    }

    fn message(&self, chat: &str, id: &str) -> Message {
        self.app.store.message(chat, id).unwrap().unwrap()
    }
}

fn protocol(kind: wa::message::protocol_message::Type, id: &str, edited: Option<&str>) -> wa::Message {
    let mut key = wa::MessageKey::default();
    key.id = Some(id.into());
    let mut p = wa::message::ProtocolMessage::default();
    p.r#type = Some(kind);
    p.key = MessageField::some(key);
    if let Some(text) = edited {
        p.edited_message = MessageField::some(wa::Message::text(text));
    }
    let mut m = wa::Message::default();
    m.protocol_message = MessageField::some(p);
    m
}

fn reaction(id: &str, emoji: &str) -> wa::Message {
    let mut key = wa::MessageKey::default();
    key.id = Some(id.into());
    let mut r = wa::message::ReactionMessage::default();
    r.key = MessageField::some(key);
    r.text = Some(emoji.into());
    let mut m = wa::Message::default();
    m.reaction_message = MessageField::some(r);
    m
}

#[test]
fn jids_lose_devices_and_reject_nonsense() {
    assert_eq!(bare(&parse_jid("123:4@s.whatsapp.net").unwrap().to_string()), "123@s.whatsapp.net");
    assert!(parse_jid("12-34@g.us").unwrap().is_group());
    assert!(parse_jid("").is_err());
    assert!(parse_jid("@lid").is_err());
}

#[tokio::test]
async fn messages_are_acknowledged_only_once_they_are_stored() {
    let f = fixture("commit").await;
    // The library takes the hook with this kind of session.
    let (to, _from) = unbounded_channel();
    f.app.build(1, to).await.unwrap();

    let offer = |id: &str| {
        let (done, stored) = oneshot::channel();
        let batch = vec![f.inbound(MAYA, MAYA, None, id, 100, wa::Message::text("hi"))];
        f.app.take_in((7, Inbound::Messages(batch, done), f.client.clone()), 8);
        stored
    };
    // Also from a connection that has been replaced since.
    assert!(offer("A").await.is_ok());
    assert_eq!(f.message(MAYA, "A").text, "hi");
    let broken = archive_of(&f);
    broken.execute_batch("ALTER TABLE messages RENAME TO gone").unwrap();
    f.drain();
    assert!(offer("B").await.is_err(), "the server must keep what could not be stored");
    assert!(offer("B").await.is_err());
    assert_eq!(f.drain().iter().filter(|e| matches!(e, Out::Error(_))).count(), 1, "said once");
    broken.execute_batch("ALTER TABLE gone RENAME TO messages").unwrap();
    assert!(offer("B").await.is_ok());
    // After logging out nothing of the old account is stored any more.
    f.app.forget_everything().await;
    assert!(offer("C").await.is_err());
    assert!(f.app.store.message(MAYA, "C").unwrap().is_none());
}

/// A second way into the archive, to break it.
fn archive_of(f: &Fixture) -> rusqlite::Connection {
    rusqlite::Connection::open(f.app.paths.archive()).unwrap()
}

#[tokio::test]
async fn hidden_ids_are_filed_under_the_phone_number() {
    let f = fixture("lid").await;
    f.receive(MAYA_LID, "900000000002:3@lid", None, "A", 100, wa::Message::text("first"));
    assert!(f.app.store.chat(ME, MAYA_LID).unwrap().is_some());
    f.receive(MAYA_LID, MAYA_LID, Some("15550000002:3@s.whatsapp.net"), "B", 101, wa::Message::text("second"));
    let chat = f.app.store.chat(ME, MAYA).unwrap().unwrap();
    assert_eq!((chat.name.as_str(), chat.unread), ("Maya", 2));
    assert!(f.app.store.chat(ME, MAYA_LID).unwrap().is_none());
    assert_eq!(f.message(MAYA, "A").sender, MAYA);
    let arrived = f.drain().into_iter().filter(|e| matches!(e, Out::Arrived { .. })).count();
    assert_eq!(arrived, 2);
}

#[tokio::test]
async fn an_open_chat_follows_its_person() {
    let f = fixture("follow").await;
    f.receive(MAYA_LID, MAYA_LID, None, "A", 100, wa::Message::text("who am I?"));
    f.app.launch(Command::Open(MAYA_LID.into())).await;
    f.drain();
    f.receive(MAYA_LID, MAYA_LID, Some(MAYA), "B", 101, wa::Message::text("Maya"));
    assert!(f.drain().contains(&Out::OpenChat(MAYA.into())));
    // Written in the window that still showed the old chat.
    f.app.launch(Command::Send { chat: MAYA_LID.into(), text: "hi".into(), quote: None, mentions: vec![], preview: false }).await;
    assert!(f.app.store.chat(ME, MAYA_LID).unwrap().is_none());
    assert_eq!(f.app.store.page_before(MAYA, None, 9).unwrap().len(), 3);
}

#[tokio::test]
async fn a_timer_comes_with_the_first_message() {
    let f = fixture("timer").await;
    let mut context = wa::ContextInfo::default();
    context.expiration = Some(86_400);
    f.receive(MAYA, MAYA, None, "A", now(), wa::Message::text_with_context("hi", context));
    assert_eq!(f.app.store.chat(ME, MAYA).unwrap().unwrap().ephemeral, 86_400);
    f.app.launch(Command::Send { chat: MAYA.into(), text: "hello".into(), quote: None, mentions: vec![], preview: false }).await;
    let sent = f.app.store.page_before(MAYA, None, 1).unwrap().pop().unwrap();
    assert_eq!((sent.text.as_str(), sent.detail.ephemeral), ("hello", 86_400));
}

#[tokio::test]
async fn only_the_author_edits_and_deletes() {
    use wa::message::protocol_message::Type;
    let f = fixture("edit").await;
    f.receive(MAYA, MAYA, None, "A", 100, wa::Message::text("hello"));
    f.receive(MAYA, ME, None, "MINE", 101, wa::Message::text("mine"));
    f.receive(MAYA, MAYA, None, "E1", 102, protocol(Type::MESSAGE_EDIT, "A", Some("hello!")));
    f.receive(MAYA, MAYA, None, "E2", 103, protocol(Type::MESSAGE_EDIT, "MINE", Some("forged")));
    f.receive(MAYA, MAYA, None, "R2", 104, protocol(Type::REVOKE, "MINE", None));
    assert_eq!((f.message(MAYA, "A").text.as_str(), f.message(MAYA, "A").edited), ("hello!", true));
    let mine = f.message(MAYA, "MINE");
    assert_eq!((mine.text.as_str(), mine.deleted, mine.status), ("mine", false, Delivery::Sent));
    f.receive(MAYA, MAYA, None, "R1", 105, protocol(Type::REVOKE, "A", None));
    assert!(f.message(MAYA, "A").deleted && f.message(MAYA, "A").text.is_empty());
    assert_eq!(f.app.store.chat(ME, MAYA).unwrap().unwrap().unread, 1);
}

#[tokio::test]
async fn reactions_to_me_are_announced() {
    let f = fixture("react").await;
    f.receive(MAYA, MAYA, None, "A", 100, wa::Message::text("theirs"));
    f.receive(MAYA, ME, None, "B", 101, wa::Message::text("mine"));
    f.drain();
    f.receive(MAYA, MAYA, None, "R1", 102, reaction("A", "👍"));
    assert!(!f.drain().iter().any(|e| matches!(e, Out::Reacted { .. })));
    f.receive(MAYA, MAYA, None, "R2", 103, reaction("B", "❤️"));
    let expected = Out::Reacted { chat: MAYA.into(), id: "B".into(), who: MAYA.into(), emoji: "❤️".into() };
    assert!(f.drain().contains(&expected));
    assert_eq!(f.message(MAYA, "B").reactions.len(), 1);
}

#[tokio::test]
async fn posts_are_filed_with_their_channel_and_not_among_the_chats() {
    use whatsapp_rust::types::events::{NewsletterLiveUpdate, NewsletterLiveUpdateMessage, NewsletterLiveUpdateReaction};
    const CHANNEL: &str = "120363000000000009@newsletter";
    let f = fixture("channel").await;
    let post = |id: &str, ts, text: &str| f.receive(CHANNEL, CHANNEL, None, id, ts, wa::Message::text(text));
    post("A", 100, "I am followed by others");
    assert!(f.app.store.message(CHANNEL, "A").unwrap().is_none());
    f.app.store.follow(&ChannelFacts { jid: CHANNEL.into(), name: "Museum".into(), ..Default::default() }, None).unwrap();
    f.drain();
    post("B", 101, "Open until 17:00");
    assert!(f.drain().contains(&Out::Arrived { chat: CHANNEL.into(), id: "B".into(), mentions_me: false }));
    // A change comes as the same post in other words, and is no new one.
    post("B", 101, "Open until 18:00");
    assert!(!f.drain().iter().any(|e| matches!(e, Out::Arrived { .. })));
    let m = f.message(CHANNEL, "B");
    assert_eq!((m.text.as_str(), m.edited, m.sender_name.as_str(), m.is_post()), ("Open until 18:00", true, "Museum", true));
    assert_eq!(f.app.store.channels(ME).unwrap()[0].chat.unread, 1);
    assert!(f.app.store.chats(ME).unwrap().is_empty());

    // Its number is known from the next page of the history on, and then its reactions can be told apart.
    f.app.store.update_detail(CHANNEL, "B", |d| d.post = Some(Post { number: 118, ..Default::default() })).unwrap();
    let liked = NewsletterLiveUpdateReaction::builder().code("👍".to_owned()).count(12).build();
    let counts = |number, reactions| NewsletterLiveUpdateMessage::builder().server_id(number).reactions(reactions).build();
    let update = NewsletterLiveUpdate::builder().newsletter_jid(CHANNEL.parse::<Jid>().unwrap()).messages(vec![counts(118, vec![liked]), counts(7, vec![])]).build();
    f.app.on_event(Arc::new(Event::NewsletterLiveUpdate(update)), f.client.clone());
    assert_eq!(f.message(CHANNEL, "B").detail.post.unwrap().reactions, [("👍".to_owned(), 12)]);
    assert_eq!(f.drain(), [Out::Messages(CHANNEL.into())]);

    // Without a connection nothing pretends to have been sent, and a star needs none.
    f.app.launch(Command::React { chat: CHANNEL.into(), id: "B".into(), emoji: "🎉".into() }).await;
    f.app.launch(Command::Mute { chat: CHANNEL.into(), until: 0 }).await;
    f.app.launch(Command::Star { chat: CHANNEL.into(), id: "B".into(), on: true }).await;
    assert_eq!(f.drain().iter().filter(|e| matches!(e, Out::Error(_))).count(), 2);
    let m = f.message(CHANNEL, "B");
    assert!(m.reactions.is_empty() && m.starred && f.app.store.channels(ME).unwrap()[0].chat.is_muted(now()));
}

#[tokio::test]
async fn mentions_and_replies_in_groups_are_for_me() {
    let f = fixture("mention").await;
    let mut context = wa::ContextInfo::default();
    context.mentioned_jid = vec![ME.into()];
    f.receive(GROUP, MAYA, None, "A", 100, wa::Message::text_with_context("@15550000001 look", context));
    f.receive(GROUP, MAYA, None, "B", 101, wa::Message::text("no"));
    // Somebody whose number is not known must not be shown with a made-up one.
    let mut context = wa::ContextInfo::default();
    context.mentioned_jid = vec!["777000111@lid".into()];
    f.receive(GROUP, MAYA, None, "C", 102, wa::Message::text_with_context("@777000111 hi", context));
    assert_eq!(f.message(GROUP, "C").detail.mentions, [("777000111".to_owned(), "Unknown contact".to_owned())]);
    let flags: Vec<bool> =
        f.drain().into_iter().filter_map(|e| if let Out::Arrived { mentions_me, .. } = e { Some(mentions_me) } else { None }).collect();
    assert_eq!(flags, [true, false, false]);
    assert_eq!(f.app.store.chat(ME, GROUP).unwrap().unwrap().mentions, 1);
}

/// The stand-in for a message from Maya that could not be read yet.
fn unread(f: &Fixture, id: &str, ts: i64) {
    let row = crate::store::NewMessage {
        id: id.into(),
        chat: MAYA.into(),
        sender: MAYA.into(),
        ts,
        kind: Kind::Unsupported,
        text: WAITING.into(),
        ..Default::default()
    };
    f.app.store.insert(&row, true, false).unwrap();
}

#[tokio::test]
async fn edits_and_deletions_may_come_before_their_message() {
    use wa::message::protocol_message::Type;
    let f = fixture("early").await;
    f.receive(MAYA, MAYA, None, "E", 101, protocol(Type::MESSAGE_EDIT, "A", Some("hello!")));
    f.receive(MAYA, MAYA, None, "R", 102, protocol(Type::REVOKE, "B", None));
    f.receive(MAYA, MAYA, None, "F", 103, protocol(Type::MESSAGE_EDIT, "MINE", Some("forged")));
    f.receive(MAYA, MAYA, None, "G", 104, protocol(Type::REVOKE, "MINE", None));
    f.receive(MAYA, MAYA, None, "A", 100, wa::Message::text("hello"));
    f.receive(MAYA, MAYA, None, "B", 100, wa::Message::text("a mistake"));
    f.receive(MAYA, ME, None, "MINE", 100, wa::Message::text("mine"));
    assert_eq!((f.message(MAYA, "A").text.as_str(), f.message(MAYA, "A").edited), ("hello!", true));
    assert_eq!((f.message(MAYA, "B").text.as_str(), f.message(MAYA, "B").deleted), ("", true));
    assert_eq!((f.message(MAYA, "MINE").text.as_str(), f.message(MAYA, "MINE").deleted), ("mine", false));
    // The same when only a stand-in is there.
    unread(&f, "C", 105);
    f.receive(MAYA, MAYA, None, "H", 106, protocol(Type::MESSAGE_EDIT, "C", Some("fixed")));
    f.receive(MAYA, MAYA, None, "C", 105, wa::Message::text("typo"));
    assert_eq!((f.message(MAYA, "C").text.as_str(), f.message(MAYA, "C").kind), ("fixed", Kind::Text));
}

#[tokio::test]
async fn a_stand_in_goes_when_it_was_no_message() {
    let f = fixture("standin").await;
    f.receive(MAYA, ME, None, "MINE", 100, wa::Message::text("mine"));
    unread(&f, "A", 101);
    f.receive(MAYA, MAYA, None, "A", 101, reaction("MINE", "👍"));
    assert!(f.app.store.message(MAYA, "A").unwrap().is_none());
    assert_eq!(f.app.store.chat(ME, MAYA).unwrap().unwrap().unread, 0);
    assert_eq!(f.message(MAYA, "MINE").reactions.len(), 1);
}

#[tokio::test]
async fn a_late_key_replaces_the_placeholder() {
    let f = fixture("late").await;
    unread(&f, "A", 100);
    f.receive(MAYA, MAYA, None, "A", 100, wa::Message::text("here at last"));
    let m = f.message(MAYA, "A");
    assert_eq!((m.kind, m.text.as_str()), (Kind::Text, "here at last"));
    assert_eq!(f.app.store.chat(ME, MAYA).unwrap().unwrap().unread, 1);
}

#[tokio::test]
async fn messages_written_offline_wait_in_order() {
    let f = fixture("offline").await;
    f.receive(MAYA, MAYA, None, "Q", 100, wa::Message::text("question"));
    f.app
        .launch(Command::Send { chat: MAYA.into(), text: "one".into(), quote: Some("Q".into()), mentions: vec![], preview: true })
        .await;
    f.app.launch(Command::Send { chat: MAYA.into(), text: "two".into(), quote: None, mentions: vec![], preview: false }).await;
    let page = f.app.store.page_before(MAYA, None, 10).unwrap();
    assert_eq!(page.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(), ["question", "one", "two"]);
    assert!(page[1..].iter().all(|m| m.status == Delivery::Pending && m.from_me && m.sender == ME));
    let quote = page[1].detail.quote.as_ref().unwrap();
    assert_eq!((quote.sender_name.as_str(), quote.text.as_str()), ("Maya", "question"));
    let raw = convert::decode(&f.app.store.raw(MAYA, &page[1].id).unwrap().unwrap()).unwrap();
    assert_eq!(raw.context_info().unwrap().stanza_id.as_deref(), Some("Q"));
    assert!(!f.drain().iter().any(|e| matches!(e, Out::Error(_))));
}

#[tokio::test]
async fn offline_changes_stay_and_offline_requests_explain_themselves() {
    let f = fixture("changes").await;
    f.receive(MAYA, MAYA, None, "A", 100, wa::Message::text("hi"));
    f.drain();
    f.app.launch(Command::PinChat { chat: MAYA.into(), on: true }).await;
    f.app.launch(Command::Mute { chat: MAYA.into(), until: i64::MAX }).await;
    f.app.launch(Command::Star { chat: MAYA.into(), id: "A".into(), on: true }).await;
    f.app.launch(Command::MarkRead(MAYA.into())).await;
    let chat = f.app.store.chat(ME, MAYA).unwrap().unwrap();
    assert!(chat.pinned > 0 && chat.muted_until == i64::MAX && chat.unread == 0 && f.message(MAYA, "A").starred);
    assert!(!f.drain().iter().any(|e| matches!(e, Out::Error(_))));
    assert_eq!(f.app.state.lock().reads.len(), 1, "the receipt is kept for later");
    f.app.launch(Command::React { chat: MAYA.into(), id: "A".into(), emoji: "👍".into() }).await;
    assert!(f.message(MAYA, "A").reactions.is_empty(), "an unsent reaction is taken back");
    assert!(f.drain().iter().any(|e| matches!(e, Out::Error(text) if text.contains("offline"))));
}

#[tokio::test]
async fn a_refused_change_gives_its_words_back() {
    let f = fixture("refused-change").await;
    let (chat, id, text, mentions) = (MAYA.to_owned(), "1".to_owned(), "ask @15550000002".to_owned(), vec![MAYA.to_owned()]);
    assert!(f.app.act(Command::Edit { chat: chat.clone(), id: id.clone(), text: text.clone(), mentions: mentions.clone() }).await.is_err());
    let back = Out::EditFailed { chat, id, text, mentions };
    assert!(std::iter::from_fn(|| f.events.try_recv().ok()).any(|e| e == back));
}

#[tokio::test]
async fn attachments_and_forwards_are_filed_with_their_files() {
    let f = fixture("attach").await;
    let file = f.root.join("notes.pdf");
    std::fs::write(&file, b"%PDF").unwrap();
    let upload = Upload::File { path: file, caption: "read this".into(), as_document: false, hd: false };
    f.app.act(Command::SendMedia { chat: MAYA.into(), upload, quote: None }).await.unwrap();
    let sent = f.app.store.page_before(MAYA, None, 1).unwrap().pop().unwrap();
    let media = sent.detail.media.clone().unwrap();
    assert_eq!((sent.kind, sent.text.as_str(), media.file_name.as_str()), (Kind::Document, "read this", "notes.pdf"));
    assert!(media.path.as_ref().unwrap().starts_with(&*f.app.paths.media().to_string_lossy()));
    f.app.act(Command::Forward { from: MAYA.into(), ids: vec![sent.id], to: vec![GROUP.into()] }).await.unwrap();
    let copy = f.app.store.page_before(GROUP, None, 1).unwrap().pop().unwrap();
    assert!(copy.detail.forwarded && copy.status == Delivery::Pending);
    assert_eq!(copy.detail.media, Some(media));
}

/// A photo, as it lies on somebody's disk.
fn photo(at: std::path::PathBuf) -> Upload {
    image::RgbImage::from_pixel(60, 40, image::Rgb([200, 120, 40])).save(&at).unwrap();
    Upload::File { path: at, caption: "on the balcony".into(), as_document: false, hd: true }
}

#[tokio::test]
async fn what_can_be_viewed_once_is_gone_once_it_is_sent() {
    let f = fixture("once").await;
    let recording = Upload::Voice { ogg: b"OggS".to_vec(), seconds: 3, waveform: vec![1] };
    for (upload, mime) in [(photo(f.root.join("in.png")), "image/jpeg"), (recording, "audio/ogg; codecs=opus")] {
        f.app.act(Command::SendMedia { chat: MAYA.into(), upload: Upload::Once(Box::new(upload)), quote: None }).await.unwrap();
        let row = f.app.store.page_before(MAYA, None, 1).unwrap().pop().unwrap();
        let media = row.detail.media.clone().unwrap();
        assert_eq!((row.kind, row.text.as_str(), row.has_thumb, media.mime.as_str()), (Kind::ViewOnce, "", false, mime));
        // Until then it is needed, and it goes out with its words.
        let copy = std::path::PathBuf::from(media.path.unwrap());
        let raw = || convert::decode(&f.app.store.raw(MAYA, &row.id).unwrap().unwrap()).unwrap();
        assert!(copy.exists() && raw().is_view_once());
        assert_eq!(raw().image_message.as_option().map(|i| i.caption.as_deref()), (mime == "image/jpeg").then_some(Some("on the balcony")));

        f.app.let_go(&row);
        for _ in 0..40 {
            if !copy.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(!copy.exists(), "the copy stayed");
        assert_eq!(f.message(MAYA, &row.id).detail.media.unwrap().path, None);
        assert!(raw().is_view_once() && raw().image_message.as_option().is_none_or(|i| i.caption.is_none()));
        // Nor can it be passed on.
        f.drain();
        f.app.act(Command::Forward { from: MAYA.into(), ids: vec![row.id], to: vec![GROUP.into()] }).await.unwrap();
        assert!(f.app.store.page_before(GROUP, None, 1).unwrap().is_empty());
        assert!(f.drain().iter().any(|e| matches!(e, Out::Notice(_))));
    }
    assert!(f.root.join("in.png").exists(), "the photo on the disk is the person's own");
}

#[tokio::test]
async fn photos_and_videos_can_be_a_status_and_other_files_cannot() {
    let f = fixture("status").await;
    f.app.act(Command::SendMedia { chat: STATUS_CHAT.into(), upload: photo(f.root.join("in.png")), quote: None }).await.unwrap();
    let mine = f.app.store.statuses().unwrap().pop().unwrap();
    assert_eq!((mine.kind, mine.text.as_str(), mine.status, mine.from_me), (Kind::Image, "on the balcony", Delivery::Pending, true));
    let raw = convert::decode(&f.app.store.raw(STATUS_CHAT, &mine.id).unwrap().unwrap()).unwrap();
    let image = raw.image_message.as_option().unwrap();
    assert_eq!((image.caption.as_deref(), image.view_once, image.jpeg_thumbnail.is_some()), (Some("on the balcony"), None, true));
    assert!(f.drain().contains(&Out::Messages(STATUS_CHAT.into())), "it is shown before it is uploaded");

    let notes = f.root.join("notes.pdf");
    std::fs::write(&notes, b"%PDF").unwrap();
    let upload = Upload::File { path: notes, caption: String::new(), as_document: false, hd: false };
    assert!(f.app.act(Command::SendMedia { chat: STATUS_CHAT.into(), upload, quote: None }).await.is_err());
    assert_eq!(f.app.store.statuses().unwrap().len(), 1);
}

#[tokio::test]
async fn gifs_are_filed_as_such_and_the_file_they_came_in_goes() {
    let f = fixture("gif").await;
    let fetched = f.app.paths.media().join("gif-abc.mp4");
    std::fs::write(&fetched, include_bytes!("../../../assets/demo/clip/goat.mp4")).unwrap();
    f.app.act(Command::SendMedia { chat: MAYA.into(), upload: Upload::Gif { path: fetched.clone() }, quote: None }).await.unwrap();
    let sent = f.app.store.page_before(MAYA, None, 1).unwrap().pop().unwrap();
    let raw = convert::decode(&f.app.store.raw(MAYA, &sent.id).unwrap().unwrap()).unwrap();
    assert_eq!((sent.kind, raw.video_message.as_option().unwrap().gif_playback), (Kind::Gif, Some(true)));
    for _ in 0..40 {
        if !fetched.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(!fetched.exists() && std::path::Path::new(&sent.detail.media.unwrap().path.unwrap()).exists());
}

#[tokio::test]
async fn what_waited_for_days_is_not_sent_out_of_the_blue() {
    let f = fixture("stale").await;
    f.app.launch(Command::Send { chat: MAYA.into(), text: "now".into(), quote: None, mentions: vec![], preview: false }).await;
    let fresh = f.app.store.page_before(MAYA, None, 1).unwrap().pop().unwrap();
    let old = crate::store::NewMessage {
        id: "OLD".into(),
        chat: GROUP.into(),
        sender: ME.into(),
        from_me: true,
        ts: now() - 3 * 86_400,
        text: "three days ago".into(),
        ..Default::default()
    };
    f.app.store.insert(&old, false, false).unwrap();
    f.app.deliver_waiting();
    let stale = f.message(GROUP, "OLD");
    assert_eq!(stale.status, Delivery::Failed, "it can be sent again by hand");
    assert!(stale.detail.error.is_some());
    assert_eq!(f.message(MAYA, &fresh.id).status, Delivery::Pending);
}

#[tokio::test]
async fn a_refused_message_says_so() {
    use whatsapp_rust::types::events::ServerAck;
    let f = fixture("ack").await;
    f.app.launch(Command::Send { chat: MAYA.into(), text: "hi".into(), quote: None, mentions: vec![], preview: false }).await;
    let id = f.app.store.page_before(MAYA, None, 1).unwrap().pop().unwrap().id;
    let ack = |error: Option<&str>| {
        let ack = ServerAck::builder().id(id.clone()).class("message".into()).from(MAYA.parse().unwrap()).maybe_error(error.map(str::to_owned)).build();
        f.app.on_event(Arc::new(Event::ServerAck(ack)), f.client.clone());
    };
    // The refusal may come before the send call returns.
    ack(Some("479"));
    f.app.store.mark_sent(MAYA, &id).unwrap();
    let refused = f.message(MAYA, &id);
    assert_eq!(refused.status, Delivery::Failed);
    assert!(refused.detail.error.is_some());
}

#[tokio::test]
async fn waiting_for_the_code_is_not_a_lost_connection() {
    // The archive of this account is here, but the phone unlinked this computer.
    let f = fixture("relink").await;
    f.app.state.lock().linked = true;
    f.app.show_pairing(|s| s.qr = Some("2@code".into()));
    assert!(!f.app.has_session(), "or the code would be replaced by \"cannot be reached\" after 20 seconds");
}

/// The interface shows the reason as it is, and only offers to try again where that is something new.
#[tokio::test]
async fn a_refused_connection_has_a_reason_and_a_lost_one_has_none() {
    use whatsapp_rust::types::events::{ClientOutdated, ConnectFailure, ConnectFailureReason, Disconnected, StreamReplaced, TempBanReason, TemporaryBan};
    use whatsapp_rust::wacore::net::DisconnectReason;
    let f = fixture("reasons").await;
    let why = |event| {
        f.app.state.lock().fatal = false;
        f.app.on_event(Arc::new(event), f.client.clone());
        let mut said = f.drain().into_iter().filter_map(|out| if let Out::Connection(Connection::Offline(why)) = out { Some(why) } else { None });
        said.next_back().expect("it is said that the connection is gone")
    };
    f.app.online.store(true, Ordering::Relaxed);
    assert_eq!(why(Event::Disconnected(Disconnected::builder().reason(DisconnectReason::StreamEnded).build())), "");
    assert_eq!(why(Event::ClientOutdated(ClientOutdated::builder().build())), crate::wa::OUTDATED);
    let refused = |reason| Event::ConnectFailure(ConnectFailure::builder().reason(reason).build());
    let ban = TemporaryBan::builder().code(TempBanReason::SentToTooManyPeople).expire(Duration::from_secs(7_000)).build();
    for event in [Event::StreamReplaced(StreamReplaced::builder().build()), Event::TemporaryBan(ban.into()), refused(ConnectFailureReason::BadUserAgent)] {
        let why = why(event);
        assert!(why.starts_with(char::is_uppercase) && why.ends_with('.') && why.contains(". "), "{why}");
    }
}

#[tokio::test]
async fn i_am_only_online_while_tern_is_in_front() {
    let f = fixture("front").await;
    assert!(!f.app.appears_online(), "started beside the clock");
    f.app.launch(Command::Front(true)).await;
    assert!(f.app.appears_online());
    let policy = f.app.policy.read().clone();
    f.app.launch(Command::Policy(Policy { appear_online: false, ..policy.clone() })).await;
    assert!(!f.app.appears_online());
    f.app.launch(Command::Policy(policy)).await;
    f.app.launch(Command::Front(false)).await;
    assert!(!f.app.appears_online());
}

#[tokio::test]
async fn a_message_can_wait_until_somebody_is_there() {
    use whatsapp_rust::PresenceStatus::{Available, Unavailable};
    let f = fixture("there").await;
    let is = |status, who: &str| {
        let update = whatsapp_rust::types::events::PresenceUpdate::builder().from(who.parse().unwrap()).status(status).build();
        f.app.on_event(Arc::new(Event::Presence(update)), f.client.clone());
    };
    let plan = |text: &str, at: i64| f.app.store.schedule_online(MAYA, text, &[], None, now() + at).unwrap();
    let sent = async || {
        f.app.housekeeping(false).await;
        f.app.store.page_before(MAYA, None, 9).unwrap().into_iter().filter(|m| m.from_me).map(|m| m.text).collect::<Vec<_>>()
    };
    plan("one", 3600);
    assert!(sent().await.is_empty());
    is(Available, "15550000009@s.whatsapp.net");
    is(Unavailable, MAYA);
    assert!(sent().await.is_empty());
    is(Available, MAYA);
    assert_eq!(sent().await, ["one"]);
    plan("two", 3600);
    assert_eq!(sent().await, ["one", "two"], "she is still there");
    is(Unavailable, MAYA);
    plan("three", 3600);
    assert_eq!(sent().await.len(), 2);
    // Whoever writes is there, also when WhatsApp may not say so.
    f.receive(MAYA, MAYA, None, "A", now(), wa::Message::text("are you coming?"));
    assert_eq!(sent().await.len(), 3);
    plan("four", 3600);
    assert_eq!(sent().await.len(), 3, "that was a moment ago");
    plan("five", -1);
    assert_eq!(sent().await.last().map(String::as_str), Some("five"), "at the latest at this time");
    assert_eq!(f.app.store.scheduled().unwrap().len(), 1);
}

#[tokio::test]
async fn old_files_are_looked_through_once_a_day() {
    let f = fixture("tidy").await;
    f.app.housekeeping(true).await;
    assert!(!f.app.state.lock().tidying, "nobody asked for it");
    f.app.policy.write().remove_files = Some(30);
    f.app.housekeeping(false).await;
    assert!(!f.app.state.lock().tidying);
    f.app.housekeeping(true).await;
    while tidy::last(&f.app.store).is_none() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(tidy::last(&f.app.store).map(|t| (t.days, t.files)), Some((30, 0)));
}

#[tokio::test]
async fn polls_are_complete_before_they_are_sent() {
    let f = fixture("poll").await;
    for (multiple, selectable) in [(false, 1), (true, 3)] {
        let options = ["Yes", "No", " Maybe ", "No", ""].map(str::to_owned).to_vec();
        f.app.act(Command::SendPoll { chat: MAYA.into(), question: "Coming?".into(), options, multiple }).await.unwrap();
        let sent = f.app.store.page_before(MAYA, None, 1).unwrap().pop().unwrap();
        assert_eq!((sent.kind, sent.text.as_str(), sent.status), (Kind::Poll, "Coming?", Delivery::Pending));
        let poll = sent.detail.poll.unwrap();
        assert_eq!((poll.options, poll.selectable), (vec!["Yes".to_owned(), "No".into(), "Maybe".into()], selectable));
        // With its secret in place it goes out under the id of its row, however often that takes.
        assert!(f.app.poll_secret(MAYA, &sent.id).is_some());
    }
}

#[tokio::test]
async fn files_go_with_the_last_message_that_uses_them() {
    let f = fixture("files").await;
    let source = f.root.join("notes.pdf");
    std::fs::write(&source, b"%PDF").unwrap();
    let upload = Upload::File { path: source.clone(), caption: String::new(), as_document: false, hd: false };
    f.app.act(Command::SendMedia { chat: MAYA.into(), upload, quote: None }).await.unwrap();
    let sent = f.app.store.page_before(MAYA, None, 1).unwrap().pop().unwrap();
    let copy = std::path::PathBuf::from(sent.detail.media.unwrap().path.unwrap());
    f.app.act(Command::Forward { from: MAYA.into(), ids: vec![sent.id.clone()], to: vec![GROUP.into()] }).await.unwrap();
    let gone = || async {
        for _ in 0..40 {
            if !copy.exists() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        false
    };
    f.app.discard(f.app.store.delete_message(MAYA, &sent.id));
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(copy.exists(), "the forwarded copy still uses it");
    f.app.act(Command::DeleteChat { chat: GROUP.into() }).await.unwrap();
    assert!(gone().await);
    // The file that was attached is not Tern's to delete.
    f.app.discard(Ok(vec![source.to_string_lossy().into_owned()]));
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(source.exists());
}

/// zlib without compressing: stored blocks between the header and the checksum.
fn zlib(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let mut chunks = data.chunks(0xffff).peekable();
    while let Some(chunk) = chunks.next() {
        out.push(chunks.peek().is_none() as u8);
        out.extend((chunk.len() as u16).to_le_bytes());
        out.extend((!(chunk.len() as u16)).to_le_bytes());
        out.extend(chunk);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for v in data {
        a = (a + *v as u32) % 65521;
        b = (b + a) % 65521;
    }
    out.extend(((b << 16) | a).to_be_bytes());
    out
}

fn past(id: &str, from_me: bool, participant: Option<&str>, ts: u64, message: wa::Message) -> wa::HistorySyncMsg {
    let mut key = wa::MessageKey::default();
    key.id = Some(id.into());
    key.from_me = Some(from_me);
    key.participant = participant.map(Into::into);
    let mut info = wa::WebMessageInfo::default();
    info.key = MessageField::some(key);
    info.message = MessageField::some(message);
    info.message_timestamp = Some(ts);
    let mut out = wa::HistorySyncMsg::default();
    out.message = MessageField::some(info);
    out
}

/// After linking, most chats come in long after the connection is there. Their pictures used to be missing until
/// the next start, because only the chats of the moment of connecting were gone through.
#[tokio::test]
async fn chats_that_come_with_the_history_have_their_pictures_looked_up() {
    use whatsapp_rust::protobuf::Message as _;
    let f = fixture("faces").await;
    let (tx, rx) = unbounded_channel();
    tokio::spawn(history::importer(f.app.clone(), rx));

    let mut maya = wa::Conversation::default();
    maya.id = MAYA.into();
    maya.conversation_timestamp = Some(1_700_000_300);
    maya.messages = vec![past("A", false, None, 1_700_000_100, wa::Message::text("where are you?"))];
    let mut sync = wa::HistorySync::default();
    sync.conversations = vec![maya];
    let chunk = LazyHistorySync::new(zlib(&sync.encode_to_vec()).into(), 0, 0, None, None);
    assert_eq!(f.app.faces.lock().state(), (vec![], false, false));
    tx.send((0, Arc::new(Event::HistorySync(Box::new(chunk))))).unwrap();
    for _ in 0..200 {
        if f.app.faces.lock().state().1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(f.app.store.chats(ME).unwrap().len(), 1);
    assert_eq!(f.app.faces.lock().state(), (vec![], true, false), "nobody can ask yet, but they are not forgotten");

    // Somebody on the screen waits for the connection as well, and is known by one name only.
    f.app.launch(Command::Face { who: MAYA.into(), group: Some(GROUP.into()) }).await;
    f.app.launch(Command::Face { who: GROUP.into(), group: None }).await;
    f.app.launch(Command::Face { who: MAYA.into(), group: Some(GROUP.into()) }).await;
    assert_eq!(f.app.faces.lock().state().0, [GROUP, MAYA]);
    // Who has just been asked for would only push others out of the queue.
    f.app.store.set_avatar(MAYA, None, None).unwrap();
    f.app.faces.lock().next(Vec::new, |_| false);
    f.app.launch(Command::Face { who: MAYA.into(), group: Some(GROUP.into()) }).await;
    assert_eq!(f.app.faces.lock().state().0, [] as [&str; 0]);
    // An account that is forgotten leaves nothing to ask for, also when the screen still shows its people.
    f.app.launch(Command::Face { who: GROUP.into(), group: None }).await;
    f.app.wipe();
    *f.app.me.write() = Me::default();
    f.app.launch(Command::Face { who: GROUP.into(), group: None }).await;
    assert_eq!(f.app.faces.lock().state(), (vec![], false, false));
}

#[tokio::test]
async fn history_from_the_phone_fills_the_archive() {
    use whatsapp_rust::protobuf::Message as _;
    let f = fixture("history").await;

    // A chat the phone still calls by its hidden id, with an edit and a deletion in it.
    let mut maya = wa::Conversation::default();
    maya.id = MAYA_LID.into();
    maya.pn_jid = Some(MAYA.into());
    maya.unread_count = Some(1);
    maya.pinned = Some(1_700_000_500);
    maya.conversation_timestamp = Some(1_700_000_300);
    maya.messages = vec![
        past("A", false, None, 1_700_000_100, wa::Message::text("where are you?")),
        past("B", true, None, 1_700_000_200, wa::Message::text("almost there")),
        past("C", false, None, 1_700_000_250, protocol(wa::message::protocol_message::Type::REVOKE, "A", None)),
    ];
    // A group whose members are hidden, with a reaction on a message.
    let mut group = wa::Conversation::default();
    group.id = GROUP.into();
    group.name = Some("Climbers".into());
    group.archived = Some(true);
    group.conversation_timestamp = Some(1_700_000_400);
    let mut cheered = past("G1", false, Some(MAYA_LID), 1_700_000_400, wa::Message::text("Saturday?"));
    let mut key = wa::MessageKey::default();
    key.from_me = Some(true);
    let mut r = wa::Reaction::default();
    r.key = MessageField::some(key);
    r.text = Some("🧗".into());
    if let Some(info) = cheered.message.as_option_mut() {
        info.reactions = vec![r];
    }
    group.messages = vec![cheered];
    let mut broken = wa::Conversation::default();
    broken.id = "not a jid".into();

    let mut sync = wa::HistorySync::default();
    sync.conversations = vec![maya, broken, group];
    let mut name = wa::Pushname::default();
    name.id = Some(MAYA.into());
    name.pushname = Some("Maya de Vries".into());
    sync.pushnames = vec![name];
    let bytes = sync.encode_to_vec();

    // Taken in through the folder where chunks wait, as after a restart.
    let dir = f.root.join(history::SPOOL);
    let capture = history::Capture(dir.clone());
    let kind = wa::message::HistorySyncType::INITIAL_BOOTSTRAP;
    capture.on_history_sync(f.client.clone(), "id", Some(kind), &zlib(&bytes)).await.unwrap();
    std::fs::write(dir.join("half.part"), b"x").unwrap();
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
    let app = f.app.clone();
    tokio::task::spawn_blocking(move || app.resume()).await.unwrap();
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "nothing waits any more");

    let chats = f.app.store.chats(ME).unwrap();
    assert_eq!(chats.iter().map(|c| c.jid.as_str()).collect::<Vec<_>>(), [MAYA, GROUP], "the unreadable chat is skipped, the rest arrives");
    let maya = &chats[0];
    assert_eq!((maya.name.as_str(), maya.unread), ("Maya de Vries", 1));
    assert!(maya.pinned > 0 && chats[1].archived);
    assert_eq!(chats[1].name, "Climbers");
    assert!(f.message(MAYA, "A").deleted);
    let mine = f.message(MAYA, "B");
    assert_eq!((mine.from_me, mine.sender.as_str(), mine.status), (true, ME, Delivery::Sent));
    let asked = f.message(GROUP, "G1");
    assert_eq!(asked.sender, MAYA, "hidden members are filed under their number");
    assert_eq!(asked.reactions.iter().map(|r| (r.emoji.as_str(), r.from_me)).collect::<Vec<_>>(), [("🧗", true)]);

    // The same chats come again in later chunks, packed before Maya's message was read here.
    f.app.launch(Command::MarkRead(MAYA.into())).await;
    f.app.launch(Command::Archive { chat: GROUP.into(), on: false }).await;
    let import = |kind: i32, epoch: u64| {
        let (app, chunk) = (f.app.clone(), LazyHistorySync::new(zlib(&bytes).into(), 0, kind, None, None));
        tokio::task::spawn_blocking(move || app.import(&chunk, epoch))
    };
    import(3, 0).await.unwrap().unwrap();
    let chats = f.app.store.chats(ME).unwrap();
    assert_eq!((chats[0].unread, chats[1].archived), (0, false));

    // What is left of an import when the account is logged out stays out.
    f.app.wipe();
    assert!(import(0, 0).await.unwrap().is_err());
    assert!(f.app.store.chats(ME).unwrap().is_empty());
}

// ---- calls --------------------------------------------------------------------------------

fn offer(id: &str, from: &str, offline: bool) -> whatsapp_rust::types::call::IncomingCall {
    let from: Jid = from.parse().unwrap();
    let action = whatsapp_rust::types::call::CallAction::Offer {
        call_id: id.into(),
        call_creator: from.clone(),
        caller_pn: None,
        caller_country_code: None,
        device_class: None,
        joinable: false,
        is_video: true,
        audio: vec![],
        group_jid: None,
    };
    stanza(from, offline, action)
}

fn stanza(from: Jid, offline: bool, action: whatsapp_rust::types::call::CallAction) -> whatsapp_rust::types::call::IncomingCall {
    whatsapp_rust::types::call::IncomingCall::builder()
        .from(from)
        .stanza_id("S".into())
        .timestamp(whatsapp_rust::wacore::time::from_secs(now()).unwrap())
        .offline(offline)
        .notify("Maya".into())
        .action(action)
        .build()
}

fn hung_up(id: &str, from: &str, reason: Option<&str>) -> whatsapp_rust::types::call::IncomingCall {
    let from: Jid = from.parse().unwrap();
    let action = whatsapp_rust::types::call::CallAction::Terminate {
        call_id: id.into(),
        call_creator: from.clone(),
        reason: reason.map(Into::into),
        duration: None,
        audio_duration: None,
    };
    stanza(from, false, action)
}

impl Fixture {
    fn missed(&self, id: &str) -> bool {
        self.app.store.calls().unwrap().into_iter().find(|c| c.id == id).unwrap().missed
    }
}

#[tokio::test]
async fn a_call_rings_until_the_caller_gives_up() {
    let f = fixture("ring").await;
    f.app.on_call(&offer("C1", MAYA, false));
    let events = f.drain();
    let Some(Out::Call(call)) = events.iter().find(|e| matches!(e, Out::Call(_))) else { panic!("{events:?}") };
    assert_eq!((call.id.as_str(), call.chat.as_str(), call.name.as_str(), call.video), ("C1", MAYA, "Maya", true));
    assert_eq!(call.phase, CallPhase::Ringing);
    // The same offer again is no second call.
    f.app.on_call(&offer("C1", MAYA, false));
    assert!(f.drain().is_empty());

    f.app.on_call(&hung_up("C1", MAYA, None));
    let events = f.drain();
    assert!(matches!(&events[..], [Out::Call(c)] if c.phase == CallPhase::Ended("Missed call".into())), "{events:?}");
    assert!(f.missed("C1"));
    tokio::time::sleep(Duration::from_millis(2700)).await;
    assert_eq!(f.drain(), [Out::CallGone("C1".into())]);
}

#[tokio::test]
async fn a_call_taken_on_the_phone_is_not_missed() {
    let f = fixture("elsewhere").await;
    f.app.on_call(&offer("C1", MAYA, false));
    f.app.on_call(&hung_up("C1", MAYA, Some("accepted_elsewhere")));
    assert!(f.drain().iter().any(|e| matches!(e, Out::Call(c) if c.phase == CallPhase::Ended("Answered on another device".into()))));
    assert!(!f.missed("C1"));
}

#[tokio::test]
async fn a_second_call_is_left_to_the_phone() {
    let f = fixture("second").await;
    f.app.on_call(&offer("C1", MAYA, false));
    f.drain();
    f.app.on_call(&offer("C2", "15550000003@s.whatsapp.net", false));
    let events = f.drain();
    assert!(matches!(&events[..], [Out::Notice(text)] if text.contains("on your phone")), "{events:?}");
    assert!(f.missed("C2"));
    f.app.on_call(&hung_up("C2", "15550000003@s.whatsapp.net", Some("accepted_elsewhere")));
    assert!(!f.missed("C2") && f.drain().is_empty(), "the first call goes on");
}

#[tokio::test]
async fn old_calls_are_filed_and_do_not_ring() {
    let f = fixture("stale").await;
    f.app.on_call(&offer("C1", MAYA, true));
    assert!(f.missed("C1") && !f.drain().iter().any(|e| matches!(e, Out::Call(_))));
}

#[tokio::test]
async fn declining_works_at_once_and_calling_needs_a_connection() {
    let f = fixture("decline").await;
    f.app.on_call(&offer("C1", MAYA, false));
    f.drain();
    let offline = f.app.act(Command::RejectCall("C1".into())).await;
    assert!(offline.unwrap_err().to_string().contains("offline"));
    assert_eq!(f.drain(), [Out::CallGone("C1".into())]);
    assert!(!f.missed("C1"));

    let error = f.app.act(Command::Call { chat: MAYA.into(), video: false }).await.unwrap_err();
    assert!(error.to_string().contains("offline"));
    assert!(f.app.state.lock().call.is_none() && f.app.store.calls().unwrap().len() == 1);
    // Buttons of a call that is gone do nothing.
    f.app.act(Command::MuteCall { id: "C1".into(), on: true }).await.unwrap();
    f.app.act(Command::CameraCall { id: "C1".into(), on: true }).await.unwrap();
}

#[tokio::test]
async fn what_was_planned_for_days_ago_is_not_sent_out_of_the_blue() {
    let f = fixture("late").await;
    f.app.store.schedule(MAYA, "I am at your door", &[], None, now() - 2 * 86_400).unwrap();
    f.app.store.schedule_online(MAYA, "happy birthday", &[], None, now() - 3600).unwrap();
    f.app.housekeeping(false).await;
    let mut there = f.app.store.page_before(MAYA, None, 5).unwrap();
    there.sort_by(|a, b| a.text.cmp(&b.text));
    let said: Vec<_> = there.iter().map(|m| (m.text.as_str(), m.status, m.detail.error.is_some())).collect();
    assert_eq!(said, [("I am at your door", Delivery::Failed, true), ("happy birthday", Delivery::Pending, false)]);
    assert!(f.app.store.scheduled().unwrap().is_empty());
}

#[tokio::test]
async fn nothing_of_an_account_is_left_for_the_next_one() {
    let f = fixture("next").await;
    {
        let mut state = f.app.state.lock();
        state.open = Some(MAYA.into());
        state.reads.push((MAYA.into(), "1".into(), MAYA.into()));
        state.older.insert(MAYA.into(), 1);
    }
    f.app.wipe();
    let state = f.app.state.lock();
    assert!(state.open.is_none() && state.reads.is_empty() && state.older.is_empty());
}

#[test]
fn whoever_quits_waits_for_what_is_being_sent() {
    let begun = Instant::now();
    let photo = crate::wa::Unfiled::new();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(120));
        drop(photo);
    });
    crate::wa::wait_for_files();
    assert!(begun.elapsed() >= Duration::from_millis(120));
}
