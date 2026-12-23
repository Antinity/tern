//! Which messages are worth interrupting someone for, telling Windows about them, and doing what is asked of them there.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui::{AnyWindowHandle, App, Global, SystemNotification, SystemNotificationAction, Window};

use crate::hub::{ActiveHub, Hub, HubEvent};
use crate::model::*;
use crate::platform::APP_ID;
use crate::settings::{ActiveSettings, Once, Settings, SettingsGlobal};
use crate::store::name_mentions;
use crate::toast::{Said, Toast, Toasts, Verb, short};
use crate::ui::sidebar::row::clean;
use crate::ui::{dialogs, fmt, nav, popout, shell};
use crate::wa::Command;

/// How long one notification is enough, in the chats where one is.
const ENOUGH: i64 = 10 * 60;

/// Everything the decision depends on.
pub struct Facts<'a> {
    pub chat: &'a Chat,
    pub text: &'a str,
    pub mentions_me: bool,
    /// It answers a message of mine.
    pub quotes_me: bool,
    /// When this chat was last announced, if nobody has looked since.
    pub told: Option<i64>,
    /// The chat is on screen in the window in front.
    pub seen: bool,
    pub now: i64,
    pub hour: u32,
}

pub fn should_notify(s: &Settings, f: &Facts) -> bool {
    if !s.notify || f.seen || f.chat.jid == STATUS_CHAT {
        return false;
    }
    // Channels are muted until somebody unmutes one, and nothing else brings a post through.
    if f.chat.is_channel() {
        return !f.chat.is_muted(f.now) && !s.is_quiet(f.hour);
    }
    let keyword = names_any(f.text, &s.keywords);
    match f.chat.alert {
        AlertRule::Never => return false,
        AlertRule::Always => return true,
        // Being mentioned brings a message through a mute, but not through the focus hours, in this
        // chat or any other.
        AlertRule::MentionsOnly => return keyword || (f.mentions_me && !s.is_quiet(f.hour)),
        AlertRule::Default => {}
    }
    if keyword {
        return true;
    }
    let muted = f.chat.is_muted(f.now) && !f.mentions_me;
    let group_off = f.chat.is_group() && !s.notify_groups && !f.mentions_me;
    let enough = is_enough(s, f.chat, f.told, f.now) && !f.mentions_me && !f.quotes_me;
    !muted && !f.chat.archived && !group_off && !enough && !s.is_quiet(f.hour)
}

/// Whether the last notification of a chat has to do for now.
fn is_enough(s: &Settings, chat: &Chat, told: Option<i64>, now: i64) -> bool {
    let counts = match s.notify_once {
        Once::Off => false,
        Once::Groups => chat.is_group(),
        Once::All => true,
    };
    counts && told.is_some_and(|at| (0..ENOUGH).contains(&(now - at)))
}

/// Whether one of the words stands in the text as a word: "art" is not in "party".
fn names_any(text: &str, words: &[String]) -> bool {
    use unicode_segmentation::UnicodeSegmentation;
    if words.is_empty() {
        return false;
    }
    let text = text.to_lowercase();
    // Where Unicode says that words begin, which also works for scripts without spaces.
    let edges: HashSet<usize> = text.split_word_bound_indices().map(|(at, _)| at).chain([text.len()]).collect();
    words.iter().map(|w| w.trim().to_lowercase()).filter(|w| !w.is_empty()).any(|word| {
        let mut from = 0;
        while let Some(at) = text[from..].find(&word).map(|i| from + i) {
            if edges.contains(&at) && edges.contains(&(at + word.len())) {
                return true;
            }
            from = at + text[at..].chars().next().map_or(1, char::len_utf8);
        }
        false
    })
}

/// A reaction matters less than a message: only a chat that may always ring brings it through.
fn should_notify_reaction(s: &Settings, chat: &Chat, told: Option<i64>, now: i64, hour: u32) -> bool {
    s.notify
        && s.notify_reactions
        && match chat.alert {
            AlertRule::Always => true,
            AlertRule::Never | AlertRule::MentionsOnly => false,
            AlertRule::Default => {
                let group_off = chat.is_group() && !s.notify_groups;
                !chat.is_muted(now) && !chat.archived && !group_off && !s.is_quiet(hour) && !is_enough(s, chat, told, now)
            }
        }
}

// ---- what Windows shows of ours -------------------------------------------------------------------

/// How many messages of a chat one notification has room for.
const LINES: usize = 3;

struct Notices {
    toasts: Toasts,
    /// What was done with them, until somebody listens.
    said: Option<async_channel::Receiver<Said>>,
    /// Those that are on the screen or in the list Windows keeps, by what they are about.
    told: HashMap<String, Told>,
    /// Answers that are on their way: their chat, what they say, and since when. Tern is hidden as a rule, and
    /// nobody would see there that one could not be sent.
    answers: Vec<(String, String, i64)>,
}
impl Global for Notices {}

struct Told {
    chat: String,
    what: What,
    /// It says who and what, which nobody may read any more once Tern is locked.
    open: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum What {
    /// The newest messages by their ids, as they are read there. `counted` when the chat says they are unread, so
    /// that they have been read once it does not.
    Messages { list: Vec<(String, String)>, counted: bool },
    Reaction { id: String, who: String, emoji: String },
    /// `here` when the chat was open already, so that opening it does not count as having seen the reminder.
    /// `unless` for one that would have gone away with an answer.
    Reminder { id: String, text: String, unless: bool, here: bool },
    /// An answer that could not be sent.
    Failed { id: String, text: String },
}

impl What {
    /// Where a click leads.
    fn id(&self) -> &str {
        match self {
            What::Messages { list, .. } => list.last().map(|(id, _)| id.as_str()).unwrap_or_default(),
            What::Reaction { id, .. } | What::Reminder { id, .. } | What::Failed { id, .. } => id,
        }
    }
}

pub fn install(cx: &mut App) {
    let hub = cx.hub();
    let (tell, said) = async_channel::unbounded();
    let root = hub.read(cx).root.clone();
    // Every account has a folder of its own, and is told apart by it.
    let toasts = Toasts::start(&APP_ID, &root.to_string_lossy(), root.join("toasts"), tell);
    cx.set_global(Notices { toasts, said: Some(said), told: HashMap::new(), answers: vec![] });
    cx.subscribe(&hub, |_, event, cx| match event {
        HubEvent::Arrived { chat, id, mentions_me } => arrived(chat, id, *mentions_me, cx),
        HubEvent::Reacted { chat, id, who, emoji } => reacted(chat, id, who, emoji, cx),
        HubEvent::Messages(chat) => follow_answers(chat, cx),
        _ => {}
    })
    .detach();
    cx.observe(&hub, |_, cx| settle(cx)).detach();
    cx.observe_global::<SettingsGlobal>(settle).detach();
    cx.on_app_quit(|cx| {
        cx.global::<Notices>().toasts.clear();
        async {}
    })
    .detach();
}

/// Does what is asked of notifications from now on. `window` is the main one.
pub fn listen(window: &Window, cx: &mut App) {
    let main = window.window_handle();
    let Some(said) = cx.global_mut::<Notices>().said.take() else { return };
    cx.spawn(async move |cx| {
        while let Ok(said) = said.recv().await {
            cx.update(|cx| heard(said, main, cx));
        }
    })
    .detach();
    // From those that went the way of the toolkit.
    cx.on_system_notification_response(move |r, cx| {
        let Some(told) = cx.global::<Notices>().told.get(&*r.tag) else { return };
        let (chat, id) = (told.chat.clone(), told.what.id().to_owned());
        let verb = Verb::of(r.action_id.as_deref().unwrap_or_default());
        heard(Said::Did { about: r.tag.to_string(), chat, id, verb, text: String::new() }, main, cx);
    });
}

/// Whether a notification may not say who it is about and what was said.
pub fn hides(chat: &str, cx: &App) -> bool {
    let hub = cx.hub();
    let hub = hub.read(cx);
    must_hide(cx.settings(), hub.chat(chat).is_some_and(|c| c.locked), hub.locked)
}

fn must_hide(s: &Settings, locked_chat: bool, locked_tern: bool) -> bool {
    !s.notify_preview || s.discreet || locked_chat || locked_tern
}

/// The message, when it is worth interrupting for.
pub fn worth(chat_jid: &str, id: &str, mentions_me: bool, cx: &App) -> Option<(Arc<Chat>, Message)> {
    let hub = cx.hub();
    let h = hub.read(cx);
    let (chat, m) = (h.chat(chat_jid)?, h.store.message(chat_jid, id).ok()??);
    let now = now();
    let facts = Facts {
        chat: &chat,
        text: &m.text,
        mentions_me,
        quotes_me: m.detail.quote.as_ref().is_some_and(|q| q.from_me),
        // More than one asks about the same message.
        told: h.told.get(chat_jid).filter(|(_, by)| by != id).map(|(at, _)| *at),
        seen: h.open_chat() == Some(chat_jid),
        now,
        hour: chrono::Timelike::hour(&crate::ui::fmt::local(now)),
    };
    // It may have been deleted again while it was on its way.
    (!m.deleted && should_notify(cx.settings(), &facts)).then_some((chat, m))
}

/// What a message says in one line of a notification.
fn line(m: &Message, group: bool) -> String {
    let said = clean(&name_mentions(&m.text, &m.detail.mentions)).trim().to_owned();
    let said = if said.is_empty() { m.kind.label().to_owned() } else { said };
    if group { format!("{}: {said}", short(&m.sender_name, 40)) } else { said }
}

fn arrived(chat_jid: &str, id: &str, mentions_me: bool, cx: &mut App) {
    let Some((chat, m)) = worth(chat_jid, id, mentions_me, cx) else { return };
    remember(chat_jid, id, cx);
    let about = format!("chat {chat_jid}");
    let before = match cx.try_global::<Notices>().and_then(|n| n.told.get(&about)).map(|t| &t.what) {
        Some(What::Messages { list, .. }) => list.clone(),
        _ => vec![],
    };
    let list = joined(before, (m.id.clone(), line(&m, chat.is_group())), chat.unread as usize);
    show(about, chat_jid, What::Messages { list, counted: chat.unread > 0 }, false, cx);
    sound(cx);
}

/// The messages a notification tells of when one more has come and `unread` have not been read. The older ones
/// get one line each, so that the newest is always seen.
fn joined(mut list: Vec<(String, String)>, new: (String, String), unread: usize) -> Vec<(String, String)> {
    list.retain(|(id, _)| *id != new.0);
    let room = LINES.min(unread.max(1)) - 1;
    list.drain(..list.len().saturating_sub(room));
    for (_, text) in &mut list {
        *text = short(&text.replace('\n', " "), 42);
    }
    list.push((new.0, short(&new.1, 200)));
    list
}

/// The chat has been announced, which may be enough for a while.
fn remember(chat: &str, id: &str, cx: &mut App) {
    cx.hub().update(cx, |h, _| h.told.insert(chat.to_owned(), (now(), id.to_owned())));
}

fn reacted(chat_jid: &str, id: &str, who: &str, emoji: &str, cx: &mut App) {
    let hub = cx.hub();
    let h = hub.read(cx);
    let s = cx.settings();
    let Some(chat) = h.chat(chat_jid) else { return };
    let now = now();
    let hour = chrono::Timelike::hour(&crate::ui::fmt::local(now));
    let told = h.told.get(chat_jid).map(|(at, _)| *at);
    if emoji.is_empty() || h.open_chat() == Some(chat_jid) || !should_notify_reaction(s, &chat, told, now, hour) {
        return;
    }
    remember(chat_jid, id, cx);
    let what = What::Reaction { id: id.to_owned(), who: who.to_owned(), emoji: emoji.to_owned() };
    show(format!("reaction {chat_jid}"), chat_jid, what, false, cx);
    sound(cx);
}

/// Says that it is time for something that was put off until now.
pub fn remind(chat: &str, id: &str, text: &str, unless: bool, cx: &mut App) {
    let here = cx.hub().read(cx).open_chat() == Some(chat);
    let what = What::Reminder { id: id.to_owned(), text: text.to_owned(), unless, here };
    show(format!("reminder {chat} {id}"), chat, what, false, cx);
}

/// What a real one looks like, from somebody made up. What is done with it changes nothing.
pub fn sample(cx: &mut App) {
    let said = "This is what a message looks like".to_owned();
    show("sample".into(), "", What::Messages { list: vec![(String::new(), said)], counted: false }, false, cx);
    sound(cx);
}

/// Gives one to Windows. `quiet` for one that takes the place of another without showing itself again.
fn show(about: String, chat: &str, what: What, quiet: bool, cx: &mut App) {
    if !cx.has_global::<Notices>() {
        return;
    }
    let told = Told { chat: chat.to_owned(), open: !hides(chat, cx), what };
    let toast = Toast { quiet, ..compose(&about, &told, cx) };
    let notices = cx.global_mut::<Notices>();
    notices.told.insert(about, told);
    notices.toasts.show(toast);
}

/// What a notification says and what can be done with it, as things are now.
fn compose(about: &str, told: &Told, cx: &App) -> Toast {
    let hub = cx.hub();
    let hub = hub.read(cx);
    let chat = hub.chat(&told.chat);
    let base = Toast { about: about.to_owned(), chat: told.chat.clone(), id: told.what.id().to_owned(), title: "Tern".into(), ..Default::default() };
    // Whoever stands before a locked Tern can neither read here nor put anything off.
    let later = if hub.locked { vec![] } else { vec![(Verb::Done, "Done"), (Verb::Later, "In an hour")] };
    if !told.open {
        let line = match &told.what {
            What::Messages { list, .. } if list.len() > 1 => "New messages",
            What::Messages { .. } => "New message",
            What::Reaction { .. } => "New reaction",
            What::Failed { .. } => "Your answer was not sent",
            What::Reminder { .. } => return Toast { title: "Reminder".into(), lines: vec!["About a message".into()], stays: !later.is_empty(), buttons: later, ..base },
        };
        return Toast { lines: vec![line.into()], ..base };
    }
    let name = short(&if about == "sample" { "Maya".to_owned() } else { hub.name(&told.chat) }, 80);
    let face = |chat: Option<&Arc<Chat>>| chat.and_then(|c| c.avatar.clone()).map(Into::into);
    match &told.what {
        What::Messages { list, .. } => {
            let unread = chat.as_ref().map_or(0, |c| c.unread as usize);
            let photo = hub.store.message(&told.chat, told.what.id()).ok().flatten().filter(|m| m.has_thumb && m.kind.is_visual());
            Toast {
                title: name,
                lines: list.iter().map(|(_, text)| text.clone()).collect(),
                note: if unread > list.len() { fmt::plural(unread, "new message") } else { String::new() },
                face: face(chat.as_ref()),
                photo: photo.and_then(|m| hub.store.thumb(&m.chat, &m.id).ok().flatten()),
                field: can_answer(&told.chat, hub),
                buttons: vec![(Verb::Read, "Mark as read")],
                ..base
            }
        }
        What::Reaction { who, emoji, .. } => {
            let person = hub.store.contact(who).ok().flatten().and_then(|p| p.avatar).map(Into::into);
            Toast { title: short(&hub.name(who), 80), lines: vec![format!("Reacted {} to your message", short(emoji, 4))], face: person.or_else(|| face(chat.as_ref())), ..base }
        }
        What::Failed { text, .. } => {
            let line = short(&text.replace('\n', " "), 120);
            Toast { title: format!("Not sent to {name}"), lines: vec![line], face: face(chat.as_ref()), ..base }
        }
        What::Reminder { text, unless, .. } => {
            let line = short(&text.replace('\n', " "), 120);
            Toast { title: format!("{}: {name}", if *unless { "No answer yet" } else { "Reminder" }), lines: vec![line], face: face(chat.as_ref()), stays: true, buttons: later, ..base }
        }
    }
}

/// Whether I may write in this chat. What is not known about a group does not speak against it.
fn can_answer(chat: &str, hub: &Hub) -> bool {
    match ChatKind::of(chat) {
        ChatKind::Direct => !hub.blocked.contains(chat),
        ChatKind::Group => hub.groups.get(chat).is_none_or(|g| may_write(g, |jid| hub.is_me(jid))),
        _ => false,
    }
}
fn may_write(g: &GroupInfo, is_me: impl Fn(&str) -> bool) -> bool {
    let inside = g.members.is_empty() || g.members.iter().any(|m| m.me || is_me(&m.jid));
    !g.left && inside && (!g.announce || g.i_am_admin)
}

/// Takes away what has been read, here or on the phone, and what may not be said any more.
fn settle(cx: &mut App) {
    // This runs whenever anything changes, and mostly there is nothing.
    if cx.try_global::<Notices>().is_none_or(|n| n.told.is_empty()) {
        return;
    }
    let hub = cx.hub();
    let (mut read, mut cover) = (vec![], vec![]);
    for (about, told) in &cx.global::<Notices>().told {
        let h = hub.read(cx);
        let seen = !told.chat.is_empty() && h.open_chat() == Some(&told.chat);
        let done = match told.what {
            What::Messages { counted, .. } => seen || (counted && h.chat(&told.chat).is_none_or(|c| c.unread == 0 && !c.marked_unread)),
            What::Reaction { .. } | What::Failed { .. } => seen,
            What::Reminder { here, .. } => seen && !here,
        };
        if done {
            read.push(about.clone())
        } else if told.open && hides(&told.chat, cx) {
            cover.push(about.clone())
        }
    }
    for about in read {
        forget(&about, cx);
    }
    for about in cover {
        if let Some(told) = cx.global_mut::<Notices>().told.remove(&about) {
            show(about, &told.chat, told.what, true, cx);
        }
    }
}

/// Looks at an answer until it has gone out, and says so when it could not.
fn follow_answers(chat: &str, cx: &mut App) {
    if cx.global::<Notices>().answers.iter().all(|(to, ..)| to != chat) {
        return;
    }
    let page = cx.hub().read(cx).store.page_before(chat, None, 30).unwrap_or_default();
    let mut failed = vec![];
    cx.global_mut::<Notices>().answers.retain(|(to, text, since)| to != chat || match outcome(&page, text, *since) {
        Some((id, Delivery::Failed)) => {
            failed.push(What::Failed { id: id.to_owned(), text: text.clone() });
            false
        }
        Some((_, status)) => status == Delivery::Pending,
        None => true,
    });
    for what in failed {
        show(format!("failed {chat} {}", what.id()), chat, what, false, cx);
    }
}

/// What became of the text I sent at that time.
fn outcome<'a>(page: &'a [Message], text: &str, since: i64) -> Option<(&'a str, Delivery)> {
    // The clocks of this computer and of WhatsApp are not quite the same.
    let mine = page.iter().rev().find(|m| m.from_me && m.text == text && m.ts >= since - 60);
    mine.map(|m| (m.id.as_str(), m.status))
}

fn forget(about: &str, cx: &mut App) -> Option<Told> {
    let notices = cx.global_mut::<Notices>();
    let told = notices.told.remove(about);
    notices.toasts.hide(about);
    cx.dismiss_system_notification(about).detach();
    told
}

// ---- what is done with them -----------------------------------------------------------------------

#[derive(Debug, PartialEq)]
enum Deed {
    Open,
    Send(String),
    /// Something was written that may not go out from here. It is kept and the chat is shown.
    Keep(String),
    Read,
    Later,
    Nothing,
}

/// What comes of a button. Tern may have been locked, or the chat closed to me, since the notification was made.
fn deed(verb: Verb, text: &str, hidden: bool, locked: bool, can_answer: bool) -> Deed {
    let text = text.trim();
    match verb {
        Verb::Open => Deed::Open,
        Verb::Reply if text.is_empty() => Deed::Open,
        Verb::Reply if hidden || !can_answer => Deed::Keep(text.to_owned()),
        Verb::Reply => Deed::Send(text.to_owned()),
        Verb::Done => Deed::Nothing,
        Verb::Read | Verb::Later if locked => Deed::Open,
        Verb::Read => Deed::Read,
        Verb::Later => Deed::Later,
    }
}

fn heard(said: Said, main: AnyWindowHandle, cx: &mut App) {
    let (about, chat, id, verb, text) = match said {
        Said::Did { about, chat, id, verb, text } => (about, chat, id, verb, text),
        Said::Gone { about, id } => {
            // Another one about the same may have come after it.
            if cx.global::<Notices>().told.get(&about).is_some_and(|t| t.what.id() == id) {
                forget(&about, cx);
            }
            return;
        }
        Said::Failed(toast) => return plainly(toast, cx),
    };
    // Another one about the same may wait behind it, with something in it that nobody has seen yet.
    let newest = cx.global::<Notices>().told.get(&about).is_some_and(|t| t.what.id() == id);
    let told = if newest { forget(&about, cx) } else { None };
    if chat.is_empty() {
        return;
    }
    let hub = cx.hub();
    let (locked, can_answer) = (hub.read(cx).locked, can_answer(&chat, hub.read(cx)));
    match deed(verb, &text, hides(&chat, cx), locked, can_answer) {
        Deed::Nothing => {}
        Deed::Read => {
            if newest {
                hub.read(cx).send(Command::MarkRead(chat))
            }
        }
        Deed::Send(text) => {
            // In a group others may have written meanwhile, and nobody would know what it answers.
            let quote = (ChatKind::of(&chat) == ChatKind::Group).then_some(id);
            let preview = cx.settings().link_previews;
            let answers = &mut cx.global_mut::<Notices>().answers;
            answers.retain(|(.., since)| now() - since < 86_400);
            answers.push((chat.clone(), text.clone(), now()));
            hub.update(cx, |h, cx| {
                h.send(Command::Send { chat: chat.clone(), text, quote, mentions: vec![], preview });
                if newest {
                    h.mark_read(&chat, cx)
                }
            });
        }
        Deed::Later => {
            if let Some(Told { what: What::Reminder { text, unless, .. }, .. }) = told {
                dialogs::remind_again(&chat, &id, &text, unless, cx)
            }
        }
        Deed::Open => open(chat, id, None, main, cx),
        Deed::Keep(text) => open(chat, id, Some(text), main, cx),
    }
}

/// Brings Tern to the front with a message in sight. `written` is put where it can still be sent.
fn open(chat: String, id: String, written: Option<String>, main: AnyWindowHandle, cx: &mut App) {
    if popout::raise(&chat, Some(id.clone()), written.clone(), cx) {
        return;
    }
    main.update(cx, |_, window, cx| {
        shell::bring_back(window, cx);
        if let Some(text) = written {
            nav::write(chat.clone(), text, window, cx);
        }
        nav::open_message(chat, id, window, cx);
    })
    .ok();
}

/// The same without a picture and a field, by way of the toolkit.
fn plainly(toast: Toast, cx: &App) {
    let action = |(verb, label): &(Verb, &'static str)| SystemNotificationAction { id: verb.word().into(), label: (*label).into() };
    cx.show_system_notification(SystemNotification {
        tag: toast.about.into(),
        title: toast.title.into(),
        body: toast.lines.join("\n").into(),
        actions: toast.buttons.iter().map(action).collect(),
    });
}

/// GPUI asks Windows for notifications without a sound, so it is Tern's own. Nobody in a call wants to hear it.
pub fn sound(cx: &App) {
    if cx.settings().notify_sound && cx.hub().read(cx).call.is_none() {
        crate::call::message()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat() -> Chat {
        Chat {
            jid: "1@g.us".into(),
            name: "Climbers".into(),
            kind: ChatKind::Group,
            last_ts: 0,
            preview: None,
            unread: 0,
            marked_unread: false,
            mentions: 0,
            pinned: 0,
            archived: false,
            muted_until: 0,
            locked: false,
            favorite: false,
            avatar: None,
            draft: String::new(),
            draft_quote: None,
            note: String::new(),
            folders: vec![],
            ephemeral: 0,
            appearance: None,
            alert: AlertRule::Default,
        }
    }
    fn ask(s: &Settings, chat: &Chat, text: &str, mentions_me: bool, hour: u32) -> bool {
        should_notify(s, &Facts { chat, text, mentions_me, quotes_me: false, told: None, seen: false, now: 100, hour })
    }

    #[test]
    fn muting_yields_to_mentions_and_keywords() {
        let s = Settings { keywords: vec!["Urgent".into()], ..Default::default() };
        let mut c = chat();
        assert!(ask(&s, &c, "hi", false, 12));
        c.muted_until = i64::MAX;
        assert!(!ask(&s, &c, "hi", false, 12));
        assert!(ask(&s, &c, "hi", true, 12));
        assert!(ask(&s, &c, "this is URGENT", false, 12));
        c.alert = AlertRule::Never;
        assert!(!ask(&s, &c, "urgent", true, 12));
    }

    #[test]
    fn a_channel_is_silent_unless_it_was_unmuted() {
        let s = Settings { keywords: vec!["storm".into()], focus_hours: true, focus_from: 22, focus_to: 7, ..Default::default() };
        let c = Chat { jid: "1@newsletter".into(), kind: ChatKind::Channel, muted_until: i64::MAX, ..chat() };
        assert!(!ask(&s, &c, "A storm is coming", true, 12));
        let c = Chat { muted_until: 0, ..c };
        assert!(ask(&s, &c, "The first boat", false, 12) && !ask(&s, &c, "The first boat", false, 23));
    }

    #[test]
    fn focus_hours_are_quiet_unless_a_chat_may_always_ring() {
        let s = Settings { focus_hours: true, focus_from: 22, focus_to: 7, ..Default::default() };
        let mut c = chat();
        assert!(!ask(&s, &c, "hi", false, 23));
        c.alert = AlertRule::Always;
        assert!(ask(&s, &c, "hi", false, 23));
        assert!(should_notify_reaction(&s, &c, None, 100, 23));
        c.alert = AlertRule::MentionsOnly;
        assert!(!ask(&s, &c, "hi", true, 23) && ask(&s, &c, "hi", true, 12));
    }

    #[test]
    fn mentions_wait_for_the_end_of_the_focus_hours_everywhere() {
        let s = Settings { focus_hours: true, focus_from: 22, focus_to: 7, keywords: vec!["fire".into()], ..Default::default() };
        for alert in [AlertRule::Default, AlertRule::MentionsOnly] {
            let c = Chat { alert, ..chat() };
            assert!(ask(&s, &c, "hi", true, 12) && !ask(&s, &c, "hi", true, 23), "{alert:?}");
            assert!(ask(&s, &c, "Fire!", false, 23), "{alert:?}");
        }
    }

    #[test]
    fn keywords_are_whole_words() {
        let has = |text: &str, word: &str| names_any(text, &[word.to_owned()]);
        assert!(has("Modern ART, tonight", "art") && has("art", " Art ") && has("the (art)", "art"));
        assert!(!has("party at the start", "art") && !has("artist", "art"));
        // The first place it is found need not be the right one.
        assert!(has("party art", "art"));
        assert!(has("learn C++ now", "c++") && has("on sale today", "sale today") && !has("wholesale today", "sale today"));
        assert!(has("今天会议取消", "会议") && has("Zoë kommt", "zoë"));
        assert!(!has("anything", "  ") && !names_any("anything", &[]));
    }

    #[test]
    fn a_locked_tern_names_nobody() {
        let s = Settings::default();
        assert!(!must_hide(&s, false, false));
        assert!(must_hide(&s, false, true) && must_hide(&s, true, false));
        assert!(must_hide(&Settings { notify_preview: false, ..Default::default() }, false, false));
        assert!(must_hide(&Settings { discreet: true, ..Default::default() }, false, false));
    }

    #[test]
    fn an_answer_goes_out_only_where_it_may() {
        let reply = |text: &str, hidden, locked, may| deed(Verb::Reply, text, hidden, locked, may);
        assert_eq!(reply(" on my way \n", false, false, true), Deed::Send("on my way".into()));
        // Written while Tern was still open: it is not lost, and it is not sent.
        assert_eq!(reply("on my way", true, true, true), Deed::Keep("on my way".into()));
        assert_eq!(reply("on my way", true, false, true), Deed::Keep("on my way".into()));
        assert_eq!(reply("on my way", false, false, false), Deed::Keep("on my way".into()));
        assert_eq!((reply(" \n", false, false, true), reply("", true, true, true)), (Deed::Open, Deed::Open));
        assert_eq!((deed(Verb::Read, "", false, false, true), deed(Verb::Later, "", true, false, true)), (Deed::Read, Deed::Later));
        // A locked Tern asks for the passcode before anything is done.
        assert_eq!((deed(Verb::Read, "", true, true, true), deed(Verb::Later, "", true, true, true)), (Deed::Open, Deed::Open));
        assert_eq!((deed(Verb::Done, "", true, true, true), deed(Verb::Open, "x", false, false, true)), (Deed::Nothing, Deed::Open));
    }

    #[test]
    fn an_answer_is_followed_by_what_it_says() {
        let m = |id: &str, from_me: bool, ts: i64, text: &str, status: Delivery| Message {
            id: id.into(),
            chat: "1@g.us".into(),
            sender: "a".into(),
            sender_name: "Lena".into(),
            from_me,
            ts,
            kind: Kind::Text,
            text: text.into(),
            status,
            starred: false,
            pinned: false,
            deleted: false,
            edited: false,
            detail: Detail::default(),
            reactions: vec![],
            votes: vec![],
            has_thumb: false,
        };
        let page = [
            m("1", true, 100, "ok", Delivery::Failed),
            m("2", false, 1000, "ok", Delivery::Delivered),
            m("3", true, 1001, "ok", Delivery::Pending),
            m("4", true, 1002, "later", Delivery::Failed),
        ];
        assert_eq!(outcome(&page, "ok", 1000), Some(("3", Delivery::Pending)), "not one from before, nor what others say");
        assert_eq!(outcome(&page, "later", 1000), Some(("4", Delivery::Failed)));
        assert_eq!((outcome(&page[..2], "ok", 1000), outcome(&page, "no", 1000)), (None, None));
    }

    #[test]
    fn groups_that_only_listen_have_no_field() {
        let me = |is_me| Member { jid: "1@s.whatsapp.net".into(), name: "Me".into(), admin: false, owner: false, me: is_me };
        let group = GroupInfo {
            jid: "1@g.us".into(),
            subject: "Climbers".into(),
            description: String::new(),
            created: 0,
            members: vec![me(true)],
            announce: false,
            locked: false,
            i_am_admin: false,
            ephemeral: 0,
            left: false,
        };
        let may = |g: &GroupInfo| may_write(g, |_| false);
        assert!(may(&group) && may(&GroupInfo { members: vec![], ..group.clone() }));
        assert!(!may(&GroupInfo { announce: true, ..group.clone() }) && may(&GroupInfo { announce: true, i_am_admin: true, ..group.clone() }));
        assert!(!may(&GroupInfo { left: true, ..group.clone() }) && !may(&GroupInfo { members: vec![me(false)], ..group }));
    }

    #[test]
    fn messages_of_a_chat_are_told_together_and_the_newest_is_always_seen() {
        let new = |n: usize| (n.to_string(), format!("Lena: message\nnumber {n}, {}", "and so on ".repeat(30)));
        let mut list = vec![];
        for n in 1..=5 {
            list = joined(list, new(n), n);
        }
        assert_eq!(list.iter().map(|m| m.0.as_str()).collect::<Vec<_>>(), ["3", "4", "5"]);
        assert!(list[..2].iter().all(|m| m.1.chars().count() <= 43 && !m.1.contains('\n')) && list[2].1.chars().count() > 150);
        // What was read on the phone meanwhile is not told again, and the same message not twice.
        assert_eq!(joined(list.clone(), new(6), 1).len(), 1);
        assert_eq!(joined(list.clone(), new(5), 5).iter().filter(|m| m.0 == "5").count(), 1);
        // One that nobody counts, such as in a chat that is marked as read by hand.
        assert_eq!(joined(vec![], new(7), 0).len(), 1);
    }

    #[test]
    fn reactions_are_as_quiet_as_messages() {
        let s = Settings { focus_hours: true, focus_from: 22, focus_to: 7, ..Default::default() };
        let c = chat();
        assert!(should_notify_reaction(&s, &c, None, 100, 12));
        assert!(!should_notify_reaction(&s, &c, None, 100, 23));
        for quiet in [Chat { archived: true, ..chat() }, Chat { muted_until: i64::MAX, ..chat() }, Chat { alert: AlertRule::Never, ..chat() }] {
            assert!(!should_notify_reaction(&s, &quiet, None, 100, 12));
        }
        assert!(!should_notify_reaction(&Settings { notify_groups: false, ..Default::default() }, &c, None, 100, 12));
    }

    #[test]
    fn a_busy_chat_is_announced_once_until_somebody_looks() {
        let once = |notify_once| Settings { notify_once, keywords: vec!["fire".into()], ..Default::default() };
        let (group, direct) = (chat(), Chat { jid: "2@s.whatsapp.net".into(), kind: ChatKind::Direct, ..chat() });
        fn hi(chat: &Chat, told: Option<i64>) -> Facts<'_> {
            Facts { chat, text: "hi", mentions_me: false, quotes_me: false, told, seen: false, now: 5000, hour: 12 }
        }
        let comes = |s: &Settings, chat: &Chat, told| should_notify(s, &hi(chat, told));
        for (s, groups, all) in [(once(Once::Off), false, false), (once(Once::Groups), true, false), (once(Once::All), true, true)] {
            assert_eq!((!comes(&s, &chat(), Some(4990)), !comes(&s, &direct, Some(4990))), (groups, all), "{:?}", s.notify_once);
            assert!(comes(&s, &chat(), None) && comes(&s, &direct, None), "the first one, or somebody has looked");
            assert!(comes(&s, &chat(), Some(5000 - ENOUGH)), "ten minutes are over");
            assert!(comes(&s, &chat(), Some(9000)), "the clock was set back");
        }
        let s = once(Once::All);
        for (what, f) in [
            ("mention", Facts { mentions_me: true, ..hi(&group, Some(4990)) }),
            ("answer", Facts { quotes_me: true, ..hi(&direct, Some(4990)) }),
            ("keyword", Facts { text: "Fire!", ..hi(&group, Some(4990)) }),
        ] {
            assert!(should_notify(&s, &f), "{what}");
        }
        assert!(comes(&s, &Chat { alert: AlertRule::Always, ..chat() }, Some(4990)), "that was asked for");
        assert!(!should_notify_reaction(&s, &chat(), Some(4990), 5000, 12) && should_notify_reaction(&once(Once::Off), &chat(), Some(4990), 5000, 12));
    }

    #[test]
    fn nothing_is_announced_that_is_being_read() {
        let c = chat();
        let f = Facts { chat: &c, text: "hi", mentions_me: true, quotes_me: true, told: None, seen: true, now: 0, hour: 12 };
        assert!(!should_notify(&Settings::default(), &f));
    }
}
