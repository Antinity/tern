//! The interface: actions, key bindings, and the screens.

pub mod call;
pub mod chat;
pub mod dialogs;
pub mod drops;
pub mod editor;
pub mod extras;
pub mod fmt;
pub mod glass;
pub mod info;
pub mod install;
pub mod keys;
pub mod kit;
pub mod lists;
pub mod lock;
pub mod nav;
pub mod offline;
pub mod onboarding;
pub mod palette;
pub mod paste;
pub mod picker;
pub mod popout;
pub mod profile;
pub mod settings;
pub mod shell;
pub mod sidebar;
pub mod update;
pub mod viewer;
pub mod zoom;

use gpui::{App, WindowAppearance, actions};
use gpui_component::{Theme, ThemeMode};

use crate::settings::ActiveSettings;
use crate::theme::{ActiveLook, Look, LookGlobal};

actions!(
    tern,
    [
        OpenPalette, NewChat, NewGroup, SearchAll, SearchChat, GoToDay, NextChat, PreviousChat, NextUnread, ToggleInfo, ArchiveChat,
        MuteChat, PinChat, MarkUnread, OpenSettings, OpenStudio, OpenShortcuts, LockNow, ToggleDiscreet, ToggleSidebar,
        ZoomIn, ZoomOut, ZoomReset, ShowChats, ShowStatus, ShowCalls, ShowStarred, Bold, Italic, Strike, Code, Close, Quit
    ]
);

pub fn init(cx: &mut App) {
    gpui_component::init(cx);
    let dark = is_dark(cx.window_appearance());
    let still = !crate::platform::animations_on();
    cx.set_global(LookGlobal::new(Look::resolve(&cx.settings().appearance, dark, still)));
    apply_look(cx);
    keys::install(cx);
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
    cx.set_global(LookGlobal::new(look));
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
        c.primary = t.fill;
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
