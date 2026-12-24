//! The panes that share the chat list's place: updates, calls, starred messages.

mod calls;
mod channels;
mod starred;
mod status;

pub use calls::CallsPane;
pub use channels::{ask_unfollow, bar_buttons, channel_menu, copy_link, followers, mute as mute_channel, seal};
pub use starred::StarredPane;
pub use status::StatusPane;

use gpui::{App, IntoElement, ParentElement, Styled, div, px};

use crate::ui::kit::*;
use crate::ui::offline;
use crate::ui::shell::{lights_width, list_captions_width};

/// The strip at the top of a pane: its title, and what can be done there. Below it stands why there is no connection.
fn header(name: &'static str, actions: impl IntoElement, cx: &App) -> impl IntoElement {
    let bar = bar()
        .pl(px(GUTTER - BEARING) + lights_width(false, cx))
        .pr(px(EDGE) + list_captions_width(cx))
        .child(title(name, cx))
        .child(grow())
        .child(actions);
    col().flex_none().w_full().child(bar).children(offline::above_list(cx))
}

/// A pane's empty state, a little above the middle where the eye rests.
fn nothing(glyph: &str, title: &'static str, text: impl Into<gpui::SharedString>, cx: &App) -> impl IntoElement {
    div().flex_1().min_h_0().pb(px(56.)).child(empty(glyph, title, text, cx))
}
