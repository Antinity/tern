//! Every command the palette offers.

use std::rc::Rc;

use gpui::{Action, App, SharedString, Window};

use crate::hub::{ActiveHub, Hub};
use crate::settings::{ActiveSettings, Settings, change};
use crate::theme::{ActiveLook, Mode, Palette, Style};
use crate::ui::settings::Section;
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

fn act(icon: &'static str, title: &'static str, key: &str, hint: &'static str, words: &'static [&'static str], action: impl Action) -> Cmd {
    Cmd {
        icon,
        title: title.into(),
        hint: hint.into(),
        words,
        keys: (!key.is_empty()).then(|| key_label(key).into()),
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
        act("note-pencil", "New chat", "ctrl-n", "Write to someone", &["compose", "message", "start"], NewChat),
        act("users-three", "New group", "ctrl-shift-n", "Bring people together", &["create", "team"], NewGroup),
        act("magnifying-glass", "Search all messages", "ctrl-shift-f", "In every chat", &["find"], SearchAll),
        act("magnifying-glass", "Search in this chat", "ctrl-f", "In the open chat", &["find"], SearchChat),
        act("envelope-simple", "Next unread chat", "alt-shift-down", "", &["new messages"], NextUnread),
        act("arrow-down", "Next chat", "ctrl-tab", "", &["down"], NextChat),
        act("arrow-up", "Previous chat", "ctrl-shift-tab", "", &["up"], PreviousChat),
        act("info", "Chat info", "ctrl-shift-i", "For the open chat", &["details", "contact", "panel"], ToggleInfo),
        act("archive", "Archive or unarchive chat", "ctrl-e", "For the open chat", &["hide"], ArchiveChat),
        act("bell-slash", "Mute or unmute chat", "ctrl-shift-m", "For the open chat", &["silence", "quiet", "notifications"], MuteChat),
        act("push-pin", "Pin or unpin chat", "ctrl-shift-p", "For the open chat", &["top", "keep"], PinChat),
        act("envelope-simple", "Mark as unread", "ctrl-shift-u", "For the open chat", &["later"], MarkUnread),
        act("chat-circle", "Chats", "ctrl-1", "Show the list", &["go"], ShowChats),
        act("circle-dashed", "Status", "ctrl-2", "Updates from contacts", &["stories", "updates"], ShowStatus),
        act("phone", "Calls", "ctrl-3", "The call log", &["missed", "history"], ShowCalls),
        act("star", "Starred messages", "ctrl-4", "", &["favourites", "saved", "bookmarks"], ShowStarred),
        act("gear-six", "Settings", "ctrl-,", "", &["preferences", "options"], OpenSettings),
        act("palette", "Appearance studio", "ctrl-shift-a", "Colours, bubbles, motion", &["theme", "look", "style", "customise"], OpenStudio),
        act("keyboard", "Keyboard shortcuts", "ctrl-/", "", &["keys", "help"], OpenShortcuts),
        act("sidebar-simple", "Show or hide the chat list", "ctrl-\\", "", &["sidebar", "toggle"], ToggleSidebar),
        act("magnifying-glass-plus", "Zoom in", "ctrl-+", "", &["larger", "bigger", "size"], ZoomIn),
        act("magnifying-glass-minus", "Zoom out", "ctrl--", "", &["smaller", "size"], ZoomOut),
        act("magnifying-glass", "Actual size", "ctrl-0", "", &["reset zoom", "normal"], ZoomReset),
        act("lock-key", "Lock Tern", "ctrl-shift-l", "", &["passcode", "secure"], LockNow),
        act("sign-out", "Quit", "ctrl-q", "Stop Tern completely", &["exit", "close"], Quit),
    ];
    let mut discreet =
        act("eye-slash", "Discreet mode", "ctrl-shift-h", if s.discreet { "On" } else { "Hide names and text" }, &["privacy", "hide", "blur"], ToggleDiscreet);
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
        toggle("bell", "Notifications", "", &["alerts", "silence"], s.notify, |s| s.notify = !s.notify),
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
    for (&mode, icon) in Mode::ALL.iter().zip(["circle-dashed", "sun", "moon"]) {
        let title = format!("Mode: {}", mode.label());
        out.push(pick(icon, title, "Light or dark", &["theme", "dark mode", "light mode"], look.a.mode == mode, move |s| s.appearance.mode = mode));
    }
    for &style in Style::ALL {
        let title = format!("Style: {}", style.label());
        let words = &["theme", "look", "skin"];
        // Light or dark is chosen apart from the style.
        let mut whole = style.appearance();
        whole.mode = look.a.mode;
        out.push(pick("paint-brush", title, "Changes the whole look", words, whole == look.a, move |s| {
            let mode = s.appearance.mode;
            s.appearance = style.appearance();
            s.appearance.mode = mode;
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
