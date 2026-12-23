//! The interface: actions, key bindings, and the screens.

pub mod call;
pub mod chat;
pub mod dialogs;
pub mod extras;
pub mod fmt;
pub mod glass;
pub mod info;
pub mod install;
pub mod kit;
pub mod lists;
pub mod lock;
pub mod nav;
pub mod onboarding;
pub mod palette;
pub mod picker;
pub mod profile;
pub mod settings;
pub mod shell;
pub mod sidebar;
pub mod viewer;
pub mod zoom;

use gpui::{App, KeyBinding, WindowAppearance, actions};
use gpui_component::{Theme, ThemeMode};

use crate::settings::ActiveSettings;
use crate::theme::{ActiveLook, Look, LookGlobal};

actions!(
    tern,
    [
        OpenPalette, NewChat, NewGroup, SearchAll, SearchChat, NextChat, PreviousChat, NextUnread, ToggleInfo, ArchiveChat,
        MuteChat, PinChat, MarkUnread, OpenSettings, OpenStudio, OpenShortcuts, LockNow, ToggleDiscreet, ToggleSidebar,
        ZoomIn, ZoomOut, ZoomReset, ShowChats, ShowStatus, ShowCalls, ShowStarred, Close, Quit
    ]
);

/// Every shortcut, once: the bindings, the palette and the shortcuts page all read this.
pub const KEYS: &[(&str, &str, &str)] = &[
    ("Find", "ctrl-k", "Go to a chat or command"),
    ("Find", "ctrl-shift-f", "Search all messages"),
    ("Find", "ctrl-f", "Search in this chat"),
    ("Chats", "ctrl-n", "New chat"),
    ("Chats", "ctrl-shift-n", "New group"),
    ("Chats", "ctrl-tab", "Next chat"),
    ("Chats", "ctrl-shift-tab", "Previous chat"),
    ("Chats", "alt-shift-down", "Next unread chat"),
    ("Chats", "ctrl-shift-i", "Chat info"),
    ("Chats", "ctrl-e", "Archive chat"),
    ("Chats", "ctrl-shift-m", "Mute chat"),
    ("Chats", "ctrl-shift-p", "Pin chat"),
    ("Chats", "ctrl-shift-u", "Mark as unread"),
    ("Writing", "ctrl-b", "Bold"),
    ("Writing", "ctrl-i", "Italic"),
    ("Writing", "ctrl-shift-x", "Strikethrough"),
    ("Writing", "ctrl-shift-c", "Code"),
    ("View", "ctrl-1", "Chats"),
    ("View", "ctrl-2", "Status"),
    ("View", "ctrl-3", "Calls"),
    ("View", "ctrl-4", "Starred messages"),
    ("View", "ctrl-,", "Settings"),
    ("View", "ctrl-shift-a", "Appearance studio"),
    ("View", "ctrl-/", "Keyboard shortcuts"),
    ("View", "ctrl-\\", "Show or hide the chat list"),
    ("View", "ctrl-+", "Zoom in"),
    ("View", "ctrl--", "Zoom out"),
    ("View", "ctrl-0", "Actual size"),
    ("Privacy", "ctrl-shift-l", "Lock Tern"),
    ("Privacy", "ctrl-shift-h", "Discreet mode"),
    ("App", "ctrl-q", "Quit"),
];

/// "ctrl-shift-f" as people write it: "Ctrl+Shift+F".
pub fn key_label(key: &str) -> String {
    let (mods, last) = match key.strip_suffix('-') {
        Some(rest) => (rest.trim_end_matches('-'), "-"),
        None => key.rsplit_once('-').unwrap_or(("", key)),
    };
    let word = |w: &str| match w {
        "down" => "Down".to_owned(),
        "up" => "Up".to_owned(),
        w if w.len() == 1 => w.to_uppercase(),
        w => w[..1].to_uppercase() + &w[1..],
    };
    mods.split('-').filter(|m| !m.is_empty()).map(word).chain([word(last)]).collect::<Vec<_>>().join("+")
}

fn bind(cx: &mut App) {
    let all = Some("Tern");
    cx.bind_keys([
        KeyBinding::new("ctrl-k", OpenPalette, all),
        KeyBinding::new("ctrl-shift-f", SearchAll, all),
        KeyBinding::new("ctrl-f", SearchChat, all),
        KeyBinding::new("ctrl-n", NewChat, all),
        KeyBinding::new("ctrl-shift-n", NewGroup, all),
        KeyBinding::new("ctrl-tab", NextChat, all),
        KeyBinding::new("ctrl-shift-tab", PreviousChat, all),
        KeyBinding::new("alt-shift-down", NextUnread, all),
        KeyBinding::new("ctrl-shift-i", ToggleInfo, all),
        KeyBinding::new("ctrl-e", ArchiveChat, all),
        KeyBinding::new("ctrl-shift-m", MuteChat, all),
        KeyBinding::new("ctrl-shift-p", PinChat, all),
        KeyBinding::new("ctrl-shift-u", MarkUnread, all),
        KeyBinding::new("ctrl-1", ShowChats, all),
        KeyBinding::new("ctrl-2", ShowStatus, all),
        KeyBinding::new("ctrl-3", ShowCalls, all),
        KeyBinding::new("ctrl-4", ShowStarred, all),
        KeyBinding::new("ctrl-,", OpenSettings, all),
        KeyBinding::new("ctrl-shift-a", OpenStudio, all),
        KeyBinding::new("ctrl-/", OpenShortcuts, all),
        KeyBinding::new("ctrl-\\", ToggleSidebar, all),
        KeyBinding::new("ctrl-=", ZoomIn, all),
        KeyBinding::new("ctrl-+", ZoomIn, all),
        KeyBinding::new("ctrl-shift-=", ZoomIn, all),
        KeyBinding::new("ctrl-shift-+", ZoomIn, all),
        KeyBinding::new("ctrl--", ZoomOut, all),
        KeyBinding::new("ctrl-0", ZoomReset, all),
        KeyBinding::new("ctrl-shift-l", LockNow, all),
        KeyBinding::new("ctrl-shift-h", ToggleDiscreet, all),
        KeyBinding::new("escape", Close, all),
        KeyBinding::new("ctrl-q", Quit, all),
    ]);
}

pub fn init(cx: &mut App) {
    gpui_component::init(cx);
    let dark = is_dark(cx.window_appearance());
    let still = !crate::platform::animations_on();
    cx.set_global(LookGlobal(Look::resolve(&cx.settings().appearance, dark, still)));
    apply_look(cx);
    bind(cx);
}

/// Inter, with an emoji font of our own behind it: the one in Windows 10 stopped in 2020, and shows
/// an empty box for every emoji phones have gained since.
pub fn font() -> gpui::Font {
    gpui::Font {
        fallbacks: Some(gpui::FontFallbacks::from_fonts(vec!["Twemoji Mozilla".into(), "Segoe UI".into()])),
        ..gpui::font("Inter")
    }
}

pub fn is_dark(a: WindowAppearance) -> bool {
    matches!(a, WindowAppearance::Dark | WindowAppearance::VibrantDark)
}

/// Resolves the appearance again and hands the same colours to the text inputs, which draw with
/// gpui-component's theme.
pub fn apply_look(cx: &mut App) {
    let dark = is_dark(cx.window_appearance());
    let still = !crate::platform::animations_on();
    let look = Look::resolve(&cx.settings().appearance, dark, still);
    let t = look.t.clone();
    let is_dark = look.dark;
    cx.set_global(LookGlobal(look));
    crate::emoji::follow(cx);
    Theme::update(cx, |theme| {
        theme.mode = if is_dark { ThemeMode::Dark } else { ThemeMode::Light };
        theme.font_family = "Inter".into();
        theme.font_size = gpui::px(13.);
        theme.radius = gpui::px(8.);
        theme.radius_lg = gpui::px(12.);
        theme.focus_ring = false;
        let c = &mut theme.colors;
        c.background = t.sidebar;
        c.foreground = t.text;
        c.muted = t.field;
        c.muted_foreground = t.text3;
        c.primary = t.accent;
        c.primary_foreground = t.accent_text;
        c.accent = t.press;
        c.accent_foreground = t.text;
        c.popover = t.popover;
        c.popover_foreground = t.text;
        c.border = t.line;
        c.input = t.line;
        c.ring = t.accent;
        c.caret = t.accent_ink;
        c.selection = t.accent.opacity(if is_dark { 0.42 } else { 0.28 });
        c.link = t.link;
        c.scrollbar = gpui::transparent_black();
        c.scrollbar_thumb = t.text.opacity(0.22);
        c.scrollbar_thumb_hover = t.text.opacity(0.36);
        c.list_active = t.press;
        c.list_hover = t.hover;
        c.danger = t.danger;
    });
    let look = cx.look().clone();
    cx.set_reduce_motion(look.still);
    cx.refresh_windows();
}

#[cfg(test)]
mod tests {
    #[test]
    fn shortcuts_read_like_shortcuts() {
        assert_eq!(super::key_label("ctrl-shift-f"), "Ctrl+Shift+F");
        assert_eq!(super::key_label("ctrl--"), "Ctrl+-");
        assert_eq!(super::key_label("alt-shift-down"), "Alt+Shift+Down");
        assert_eq!(super::key_label("ctrl-,"), "Ctrl+,");
    }
}
