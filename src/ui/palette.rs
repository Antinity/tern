//! Ctrl+K: go to a chat, run a command, find a message.

use gpui::{App, Context, DismissEvent, EventEmitter, FocusHandle, Focusable, IntoElement, Render, Window};

use crate::ui::kit::*;

pub struct Palette {
    focus: FocusHandle,
}
impl EventEmitter<DismissEvent> for Palette {}
impl Focusable for Palette {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl Palette {
    pub fn new(_: &mut Window, cx: &mut Context<Self>) -> Self {
        Self { focus: cx.focus_handle() }
    }
}
impl Render for Palette {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        col()
    }
}
