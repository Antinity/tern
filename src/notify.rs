//! Which messages are worth interrupting someone for, and telling Windows about them.

use std::collections::HashSet;
use std::sync::Arc;

use gpui::{App, SystemNotification, SystemNotificationAction};

use crate::hub::{ActiveHub, HubEvent};
use crate::model::*;
use crate::settings::{ActiveSettings, Once, Settings};
use crate::store::name_mentions;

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

pub fn install(cx: &mut App) {
    let hub = cx.hub();
    cx.subscribe(&hub, |_, event, cx| match event {
        HubEvent::Arrived { chat, id, mentions_me } => arrived(chat, id, *mentions_me, cx),
        HubEvent::Reacted { chat, id, who, emoji } => reacted(chat, id, who, emoji, cx),
        _ => {}
    })
    .detach();
}

/// The tag carries where a click should lead.
fn tag(chat: &str, id: &str) -> String {
    format!("{chat}\n{id}")
}
pub fn parse_tag(tag: &str) -> Option<(&str, &str)> {
    tag.split_once('\n')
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

fn arrived(chat_jid: &str, id: &str, mentions_me: bool, cx: &mut App) {
    let Some((chat, m)) = worth(chat_jid, id, mentions_me, cx) else { return };
    remember(chat_jid, id, cx);
    let hidden = hides(chat_jid, cx);
    let what = if m.text.is_empty() { m.kind.label().to_owned() } else { name_mentions(&m.text, &m.detail.mentions) };
    let (title, body) = match (hidden, chat.is_group()) {
        (true, _) => ("Tern".to_owned(), "New message".to_owned()),
        (false, true) => (chat.name.clone(), format!("{}: {what}", m.sender_name)),
        (false, false) => (chat.name.clone(), what),
    };
    show(tag(chat_jid, id), title, body, !hidden, cx);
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
    let hidden = hides(chat_jid, cx);
    let (title, body) =
        if hidden { ("Tern".to_owned(), "New reaction".to_owned()) } else { (h.name(who), format!("Reacted {emoji} to your message")) };
    remember(chat_jid, id, cx);
    show(tag(chat_jid, id), title, body, false, cx);
}

fn show(tag: String, title: String, body: String, answer: bool, cx: &App) {
    let body: String = body.chars().take(220).collect();
    let actions = if answer {
        vec![SystemNotificationAction { id: "read".into(), label: "Mark as read".into() }]
    } else {
        vec![]
    };
    cx.show_system_notification(SystemNotification { tag: tag.into(), title: title.into(), body: body.into(), actions });
    sound(cx);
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
