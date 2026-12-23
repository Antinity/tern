//! Which messages are worth interrupting someone for, and telling Windows about them.

use std::collections::HashSet;
use std::sync::Arc;

use gpui::{App, SystemNotification, SystemNotificationAction};

use crate::hub::{ActiveHub, HubEvent};
use crate::model::*;
use crate::settings::{ActiveSettings, Settings};
use crate::store::name_mentions;

/// Everything the decision depends on.
pub struct Facts<'a> {
    pub chat: &'a Chat,
    pub text: &'a str,
    pub mentions_me: bool,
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
    !muted && !f.chat.archived && !group_off && !s.is_quiet(f.hour)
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
fn should_notify_reaction(s: &Settings, chat: &Chat, now: i64, hour: u32) -> bool {
    s.notify
        && s.notify_reactions
        && match chat.alert {
            AlertRule::Always => true,
            AlertRule::Never | AlertRule::MentionsOnly => false,
            AlertRule::Default => {
                !chat.is_muted(now) && !chat.archived && (s.notify_groups || !chat.is_group()) && !s.is_quiet(hour)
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
        seen: h.open_chat() == Some(chat_jid),
        now,
        hour: chrono::Timelike::hour(&crate::ui::fmt::local(now)),
    };
    // It may have been deleted again while it was on its way.
    (!m.deleted && should_notify(cx.settings(), &facts)).then_some((chat, m))
}

fn arrived(chat_jid: &str, id: &str, mentions_me: bool, cx: &mut App) {
    let Some((chat, m)) = worth(chat_jid, id, mentions_me, cx) else { return };
    let hidden = hides(chat_jid, cx);
    let what = if m.text.is_empty() { m.kind.label().to_owned() } else { name_mentions(&m.text, &m.detail.mentions) };
    let (title, body) = match (hidden, chat.is_group()) {
        (true, _) => ("Tern".to_owned(), "New message".to_owned()),
        (false, true) => (chat.name.clone(), format!("{}: {what}", m.sender_name)),
        (false, false) => (chat.name.clone(), what),
    };
    show(tag(chat_jid, id), title, body, !hidden, cx);
}

fn reacted(chat_jid: &str, id: &str, who: &str, emoji: &str, cx: &mut App) {
    let hub = cx.hub();
    let h = hub.read(cx);
    let s = cx.settings();
    let Some(chat) = h.chat(chat_jid) else { return };
    let now = now();
    let hour = chrono::Timelike::hour(&crate::ui::fmt::local(now));
    if emoji.is_empty() || h.open_chat() == Some(chat_jid) || !should_notify_reaction(s, &chat, now, hour) {
        return;
    }
    let hidden = hides(chat_jid, cx);
    let (title, body) =
        if hidden { ("Tern".to_owned(), "New reaction".to_owned()) } else { (h.name(who), format!("Reacted {emoji} to your message")) };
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
        should_notify(s, &Facts { chat, text, mentions_me, seen: false, now: 100, hour })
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
        assert!(should_notify_reaction(&s, &c, 100, 23));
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
        assert!(should_notify_reaction(&s, &c, 100, 12));
        assert!(!should_notify_reaction(&s, &c, 100, 23));
        for quiet in [Chat { archived: true, ..chat() }, Chat { muted_until: i64::MAX, ..chat() }, Chat { alert: AlertRule::Never, ..chat() }] {
            assert!(!should_notify_reaction(&s, &quiet, 100, 12));
        }
        assert!(!should_notify_reaction(&Settings { notify_groups: false, ..Default::default() }, &c, 100, 12));
    }

    #[test]
    fn nothing_is_announced_that_is_being_read() {
        let c = chat();
        let f = Facts { chat: &c, text: "hi", mentions_me: true, seen: true, now: 0, hour: 12 };
        assert!(!should_notify(&Settings::default(), &f));
    }
}
