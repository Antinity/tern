//! The panes that share the chat list's place: status updates, calls, starred messages.

mod calls;
mod starred;
mod status;

pub use calls::CallsPane;
pub use starred::StarredPane;
pub use status::StatusPane;

use gpui::{App, InteractiveElement, IntoElement, ParentElement, Styled, Window, WindowControlArea, div, px};

use crate::ui::kit::*;
use crate::ui::shell::BAR;
use crate::ui::sidebar::{list_end, open_now};

/// The strip at the top of a pane: its title, and what can be done there.
fn header(name: &'static str, actions: impl IntoElement, window: &Window, cx: &App) -> impl IntoElement {
    row()
        .flex_none()
        .h(px(BAR))
        .gap(px(8.))
        .pl(px(16.))
        .pr(px(12.) + list_end(open_now(cx).is_some(), window, cx))
        .window_control_area(WindowControlArea::Drag)
        .child(title(name, cx))
        .child(grow())
        .child(actions)
}

/// A pane's empty state, a little above the middle where the eye rests.
fn nothing(glyph: &str, title: &'static str, text: impl Into<gpui::SharedString>, cx: &App) -> impl IntoElement {
    div().flex_1().min_h_0().pb(px(56.)).child(empty(glyph, title, text, cx))
}
