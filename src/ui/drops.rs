//! Files that are dragged over a window: where they would land, shown for as long as they are over it.

use gpui::{App, ExternalPaths, InteractiveElement, IntoElement, ParentElement, Styled, Window, deferred, div, px};

use super::kit::*;
use super::nav::{self, Toast};
use crate::motion;
use crate::theme::{Effect, Look};

/// The target is above menus and dialogs, and below the window buttons.
const LAYER: usize = 50;

/// Whether files are over a window. GPUI says that something is being dragged, and what it is only while it moves.
#[derive(Default)]
pub struct Files(bool);

impl Files {
    /// Files have moved over the window.
    pub fn moved(&mut self) {
        self.0 = true
    }

    /// Whether they still are. They may have been dropped, or taken away again.
    pub fn are_here(&mut self, cx: &App) -> bool {
        self.0 &= cx.has_active_drag();
        self.0
    }
}

/// Covers the window and frames what files land in wherever they are dropped: the conversation between `left` and
/// `right`, below its header. `no` is why they land nowhere.
pub fn target(
    (left, right): (f32, f32),
    no: Option<String>,
    take: impl Fn(&ExternalPaths, &mut Window, &mut App) + 'static,
    look: &Look,
    cx: &App,
) -> impl IntoElement {
    let t = &look.t;
    let (glyph, title, text, line) = match no {
        None => ("paperclip", "Drop to add to this chat".to_owned(), "You can add a few words before you send it.", t.accent),
        Some(why) => ("prohibit", why, "", t.line),
    };
    let frame = div()
        .absolute()
        .top(px(BAR + 8.))
        .bottom(px(8.))
        .left(px(left + 8.))
        .right(px(right + 8.))
        .rounded(px(12.))
        .border_2()
        .border_color(line)
        .bg(t.chat)
        .child(empty(glyph, title, text, cx));
    let frame = motion::enter(frame, "target-in", Effect::Fade, 0., 120, look);
    deferred(div().absolute().inset_0().size_full().occlude().on_drop(take).child(frame)).with_priority(LAYER)
}

/// Says why files that were dropped have gone nowhere.
pub fn refuse(why: String, window: &mut Window, cx: &mut App) {
    nav::toast(Toast::new(why).icon("info").slot("files"), window, cx)
}
