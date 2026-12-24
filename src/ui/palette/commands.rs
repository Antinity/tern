//! Every command the palette offers.

use std::rc::Rc;

use gpui::{Action, App, SharedString, Window};

use crate::hub::{ActiveHub, Hub};
use crate::settings::{ActiveSettings, Settings, change};
use crate::theme::{ActiveLook, Mode, Palette, Style};
use crate::ui::settings::{Section, looks};
use crate::ui::*;

/// The commands used last, newest first, are offered first the next time.
const USED: &str = "palette_used";
/// What is offered before anything has been used.
const FIRST: [&str; 6] = ["New chat", "Search all messages", "Next unread chat", "Appearance studio", "Discreet mode", "Settings"];

pub struct Cmd {
    pub icon: &'static str,
    pub title: SharedString,
    pub hint: SharedString,
    /// Other words that find it.
    pub words: &'static [&'static str],
    pub keys: Option<SharedString>,
    /// For something that is on or off: which it is now.
    pub on: Option<bool>,
    pub run: Rc<dyn Fn(&mut Window, &mut App)>,
}

fn act<A: Action>(icon: &'static str, title: &'static str, hint: &'static str, words: &'static [&'static str], action: A, cx: &App) -> Cmd {
    Cmd {
        icon,
        title: title.into(),
        hint: hint.into(),
        words,
        keys: Some(keys::of::<A>(cx)).filter(|keys| !keys.is_empty()),
        on: None,
        run: Rc::new(move |window, cx| window.dispatch_action(action.boxed_clone(), cx)),
    }
}

/// Something in the settings that is on or off.
fn toggle(icon: &'static str, title: &'static str, hint: &'static str, words: &'static [&'static str], on: bool, flip: fn(&mut Settings)) -> Cmd {
    Cmd {
        icon,
        title: title.into(),
        hint: hint.into(),
        words,
        keys: None,
        on: Some(on),
        run: Rc::new(move |_, cx| {
            change(cx, flip);
            cx.hub().read(cx).sync_policy(cx)
        }),
    }
}

fn pick(icon: &'static str, title: String, hint: &'static str, words: &'static [&'static str], on: bool, set: impl Fn(&mut Settings) + 'static) -> Cmd {
    Cmd {
        icon,
        title: title.into(),
        hint: if on { "In use now".into() } else { hint.into() },
        words,
        keys: None,
        on: None,
        run: Rc::new(move |_, cx| change(cx, |s| set(s))),
    }
}

pub fn all(cx: &App) -> Vec<Cmd> {
    let s = cx.settings();
    let look = cx.look();
    let mut out = vec![
        act("note-pencil", "New chat", "Write to someone", &["compose", "message", "start"], NewChat, cx),
        act("users-three", "New group", "Bring people together", &["create", "team"], NewGroup, cx),
        act("magnifying-glass", "Search all messages", "In every chat", &["find"], SearchAll, cx),
        act("magnifying-glass", "Search in this chat", "In the open chat", &["find"], SearchChat, cx),
        act("calendar-blank", "Go to a day", "In the open chat", &["calendar", "date", "jump", "month", "year"], GoToDay, cx),
        act("envelope-simple", "Next unread chat", "", &["new messages"], NextUnread, cx),
        act("arrow-down", "Next chat", "", &["down"], NextChat, cx),
        act("arrow-up", "Previous chat", "", &["up"], PreviousChat, cx),
        act("info", "Chat info", "For the open chat", &["details", "contact", "panel"], ToggleInfo, cx),
        act("archive", "Archive or unarchive chat", "For the open chat", &["hide"], ArchiveChat, cx),
        act("bell-slash", "Mute or unmute chat", "For the open chat", &["silence", "quiet", "notifications"], MuteChat, cx),
        act("push-pin", "Pin or unpin chat", "For the open chat", &["top", "keep"], PinChat, cx),
        act("envelope-simple", "Mark as unread", "For the open chat", &["later"], MarkUnread, cx),
        act("chat-circle", "Chats", "Show the list", &["go"], ShowChats, cx),
        act("circle-dashed", "Updates", "Status and channels", &["status", "stories", "channels", "news"], ShowStatus, cx),
        act("phone", "Calls", "The call log", &["missed", "history"], ShowCalls, cx),
        act("star", "Starred messages", "", &["favourites", "saved", "bookmarks"], ShowStarred, cx),
        act("gear-six", "Settings", "", &["preferences", "options"], OpenSettings, cx),
        act("palette", "Appearance studio", "Colours, bubbles, motion", &["theme", "look", "style", "customise"], OpenStudio, cx),
        act("keyboard", "Keyboard shortcuts", "", &["keys", "help"], OpenShortcuts, cx),
        act("sidebar-simple", "Show or hide the chat list", "", &["sidebar", "toggle"], ToggleSidebar, cx),
        act("magnifying-glass-plus", "Zoom in", "", &["larger", "bigger", "size"], ZoomIn, cx),
        act("magnifying-glass-minus", "Zoom out", "", &["smaller", "size"], ZoomOut, cx),
        act("magnifying-glass", "Actual size", "", &["reset zoom", "normal"], ZoomReset, cx),
        act("lock-key", "Lock Tern", "", &["passcode", "secure"], LockNow, cx),
        act("sign-out", "Quit", "Stop Tern completely", &["exit", "close"], Quit, cx),
    ];
    let mut discreet =
        act("eye-slash", "Discreet mode", if s.discreet { "On" } else { "Hide names and text" }, &["privacy", "hide", "blur"], ToggleDiscreet, cx);
    discreet.on = Some(s.discreet);
    out.push(discreet);
    out.extend([
        toggle("checks", "Send read receipts", "Others see that you read", &["ghost", "blue ticks", "seen"], s.send_read, |s| s.send_read = !s.send_read),
        toggle("ghost", "Show when I am typing", "Others see typing…", &["ghost", "typing indicator"], s.send_typing, |s| s.send_typing = !s.send_typing),
        toggle("eye", "Appear online", "Others see you are here", &["ghost", "invisible", "last seen", "presence"], s.appear_online, |s| {
            s.appear_online = !s.appear_online
        }),
        toggle("trash", "Keep deleted messages", "Show what others took back", &["anti delete", "revoked"], s.keep_deleted, |s| {
            s.keep_deleted = !s.keep_deleted
        }),
        toggle("bell", "Show notifications", "For new messages", &["alerts", "silence"], s.notify, |s| s.notify = !s.notify),
        toggle("moon", "Focus hours", "", &["quiet hours", "do not disturb", "night"], s.focus_hours, |s| s.focus_hours = !s.focus_hours),
    ]);
    for (section, icon, name) in [
        (Section::Account, "user", "Account"),
        (Section::Chats, "chat-circle", "Chats"),
        (Section::Notifications, "bell", "Notifications"),
        (Section::Privacy, "shield-check", "Privacy"),
        (Section::Storage, "hard-drives", "Storage"),
        (Section::About, "info", "About"),
    ] {
        out.push(Cmd {
            icon,
            title: format!("Settings: {name}").into(),
            hint: SharedString::default(),
            words: &["preferences", "options"],
            keys: None,
            on: None,
            run: Rc::new(move |window, cx| nav::shell(window, cx, move |s, window, cx| s.open_settings(section, window, cx))),
        });
    }
    for (&mode, icon) in Mode::ALL.iter().zip(["desktop", "sun", "moon"]) {
        let title = format!("Mode: {}", mode.label());
        out.push(pick(icon, title, "Light or dark", &["theme", "dark mode", "light mode"], look.a.mode == mode, move |s| s.appearance.mode = mode));
    }
    for &style in Style::ALL {
        let title = format!("Style: {}", style.label());
        let words = &["theme", "look", "skin"];
        // As in the studio, which leaves alone what belongs to the person.
        out.push(pick("paint-brush", title, "Changes the whole look", words, looks::active_style(&look.a) == Some(style), move |s| {
            s.appearance = looks::keep_personal(style.appearance(), &s.appearance)
        }));
    }
    for &palette in Palette::ALL {
        let title = format!("Palette: {}", palette.label());
        out.push(pick("swatches", title, "Changes only the colours", &["theme", "colour", "color"], look.a.palette == palette, move |s| {
            s.appearance.palette = palette;
            s.appearance.accent = None;
        }));
    }
    out
}

fn used(hub: &Hub) -> Vec<String> {
    hub.store.get(USED).and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default()
}

/// The order commands are offered in without a query: used lately, then the useful, then the rest.
pub fn recall(all: &[Cmd], hub: &Hub) -> Vec<usize> {
    order(&all.iter().map(|c| c.title.as_ref()).collect::<Vec<_>>(), &used(hub))
}

fn order(titles: &[&str], used: &[String]) -> Vec<usize> {
    let named = used.iter().map(String::as_str).chain(FIRST).filter_map(|t| titles.iter().position(|x| *x == t));
    let mut out: Vec<usize> = vec![];
    for i in named.chain(0..titles.len()) {
        if !out.contains(&i) {
            out.push(i);
        }
    }
    out
}

pub fn remember(title: &str, hub: &Hub) {
    let mut list = used(hub);
    list.retain(|t| t != title);
    list.insert(0, title.to_owned());
    list.truncate(4);
    let saved = serde_json::to_string(&list).map_err(anyhow::Error::from).and_then(|v| hub.store.set(USED, &v));
    if let Err(error) = saved {
        log::error!("remembering a command: {error:#}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn used_commands_come_first_and_none_is_lost() {
        let titles = ["Quit", "Settings", "New chat", "Calls"];
        let got = order(&titles, &["Calls".into(), "Gone".into()]);
        assert_eq!(got, [3, 2, 1, 0]);
    }

    #[test]
    fn first_commands_exist() {
        let source = include_str!("commands.rs");
        for title in FIRST {
            assert!(source.matches(&format!("\"{title}\"")).count() > 1, "{title}");
        }
    }
}
