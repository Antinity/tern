//! Photos and videos, large.

use gpui::{App, Context, DismissEvent, EventEmitter, FocusHandle, Focusable, IntoElement, Render, Window};

use crate::ui::kit::*;

pub struct Viewer {
    focus: FocusHandle,
}
impl EventEmitter<DismissEvent> for Viewer {}
impl Focusable for Viewer {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl Viewer {
    pub fn new(_chat: String, _id: String, _: &mut Window, cx: &mut Context<Self>) -> Self {
        Self { focus: cx.focus_handle() }
    }
}
impl Render for Viewer {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        col()
    }
}
