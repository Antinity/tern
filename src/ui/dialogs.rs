//! Dialogs that make or change one thing.

mod choose;
mod compose;
mod later;
mod manage;
mod status;

use gpui::{
    AnyElement, App, Context, DismissEvent, Entity, EventEmitter, InteractiveElement, IntoElement, ParentElement, Role, SharedString, StatefulInteractiveElement,
    Styled, Window, div, px,
};
use gpui_component::input::{IndentInline, OutdentInline, Position, Textarea, TextareaState};

pub use later::{install_reminders, remind_again};

use super::kit::*;
use super::nav;
use crate::theme::ActiveLook;
use choose::{Choose, Job};

/// Every dialog closes by saying so, and hands the keyboard to its first field.
macro_rules! dialog_view {
    ($t:ty, $field:ident) => {
        impl gpui::EventEmitter<gpui::DismissEvent> for $t {}
        impl gpui::Focusable for $t {
            fn focus_handle(&self, cx: &gpui::App) -> gpui::FocusHandle {
                gpui::Focusable::focus_handle(self.$field.read(cx), cx)
            }
        }
    };
    ($t:ty) => {
        impl gpui::EventEmitter<gpui::DismissEvent> for $t {}
        impl gpui::Focusable for $t {
            fn focus_handle(&self, _: &gpui::App) -> gpui::FocusHandle {
                self.focus.clone()
            }
        }
    };
}
pub(super) use dialog_view;

pub fn new_chat(window: &mut Window, cx: &mut App) {
    Choose::open(Job::NewChat, window, cx)
}
pub fn new_group(window: &mut Window, cx: &mut App) {
    Choose::open(Job::NewGroup, window, cx)
}
/// Picks chats to forward these messages to.
pub fn forward(chat: String, ids: Vec<String>, window: &mut Window, cx: &mut App) {
    Choose::open(Job::Forward { chat, ids }, window, cx)
}
pub fn contact(chat: String, window: &mut Window, cx: &mut App) {
    Choose::open(Job::Contact { chat }, window, cx)
}
/// Picks people to add to a group I administer.
pub fn add_members(group: String, window: &mut Window, cx: &mut App) {
    Choose::open(Job::Members { group }, window, cx)
}
/// Joins a group from a pasted link.
pub fn join_group(window: &mut Window, cx: &mut App) {
    nav::dialog(manage::join(window, cx), window, cx)
}
pub fn poll(chat: String, window: &mut Window, cx: &mut App) {
    nav::dialog(compose::poll(chat, window, cx), window, cx)
}
pub fn location(chat: String, window: &mut Window, cx: &mut App) {
    nav::dialog(compose::location(chat, window, cx), window, cx)
}
pub fn new_status(window: &mut Window, cx: &mut App) {
    nav::dialog(status::status(window, cx), window, cx)
}
/// Whether a dialog takes files that are dropped on it.
pub fn takes_files(dialog: &gpui::AnyView) -> bool {
    dialog.entity_type() == std::any::TypeId::of::<status::Status>()
}
/// Sends what was written later; asks for the time. `then` runs once it has been scheduled.
pub fn schedule(written: crate::model::Written, then: impl FnOnce(&mut Window, &mut App) + 'static, window: &mut Window, cx: &mut App) {
    nav::dialog(later::schedule(written, then, window, cx), window, cx)
}
/// Reminds about a message at a chosen time.
pub fn remind(chat: String, id: String, window: &mut Window, cx: &mut App) {
    nav::dialog(later::remind(chat, id, window, cx), window, cx)
}
pub fn mute(chat: String, window: &mut Window, cx: &mut App) {
    nav::dialog(manage::mute(chat, cx), window, cx)
}
/// The folders one chat is in, or all folders when no chat is given.
pub fn folders(chat: Option<String>, window: &mut Window, cx: &mut App) {
    nav::dialog(manage::folders(chat, window, cx), window, cx)
}

/// The button that leaves a dialog without doing anything.
fn cancel<V: EventEmitter<DismissEvent>>(cx: &Context<V>) -> Button {
    button("cancel", "Cancel").on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)))
}

/// Below the last row of a list that runs to the end of a dialog.
const LIST_END: f32 = 8.;

/// A heading and what it is the heading of, closer to each other than to what else is there.
fn labelled(text: impl Into<gpui::SharedString>, what: impl IntoElement, cx: &App) -> gpui::Div {
    col().gap(px(6.)).child(heading(text, cx).line_height(px(16.))).child(what)
}

/// Puts the caret behind what a multi-line field holds, where writing goes on.
pub(super) fn caret_to_end(state: &Entity<TextareaState>, window: &mut Window, cx: &mut App) {
    state.update(cx, |s, cx| {
        let line = s.value().matches('\n').count() as u32;
        s.set_cursor_position(Position::new(line, u32::MAX), window, cx)
    })
}

/// A multi-line field in the same frame as [`field`]. The editor's own padding is as wide as the field's.
pub(super) fn area(state: &Entity<TextareaState>, height: f32, label: &'static str, cx: &App) -> gpui::Div {
    div()
        .w_full()
        .h(px(height))
        .rounded(px(8.))
        .bg(cx.look().t.field)
        .text_size(px(13.))
        // Tab leads on from it, as from every other field; it never types anything.
        .capture_action(|_: &IndentInline, window, cx| {
            cx.stop_propagation();
            window.focus_next(cx)
        })
        .capture_action(|_: &OutdentInline, window, cx| {
            cx.stop_propagation();
            window.focus_prev(cx)
        })
        .child(Textarea::new(state).appearance(false).bordered(false).text_size(px(13.)).line_height(px(18.)).h(px(height)).aria_label(label))
}

/// Why something cannot go ahead, right where it was typed.
pub(super) fn problem(text: impl Into<SharedString>, cx: &App) -> AnyElement {
    let (t, text): (_, SharedString) = (&cx.look().t, text.into());
    // There can be more than one at a time.
    aloud(row().id(text.clone()).role(Role::Alert).aria_label(text.clone()), true)
        .items_start()
        .gap(px(6.))
        .text_size(px(12.))
        .line_height(px(17.))
        .text_color(t.danger)
        .child(row().h(px(17.)).child(icon("warning-circle", 15., t.danger)))
        .child(grow().child(words(text)))
        .into_any_element()
}
