//! Emoji and stickers.

use gpui::{App, Context, DismissEvent, EventEmitter, FocusHandle, Focusable, IntoElement, Render, Window};

use crate::ui::kit::*;

#[derive(Clone, Debug, PartialEq)]
pub enum Picked {
    Emoji(String),
    /// Path of a sticker on this computer.
    Sticker(String),
}

pub struct Picker {
    focus: FocusHandle,
}
impl EventEmitter<DismissEvent> for Picker {}
impl EventEmitter<Picked> for Picker {}
impl Focusable for Picker {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl Picker {
    /// `stickers` adds the sticker tab; without it this only picks an emoji and closes.
    pub fn new(_stickers: bool, _: &mut Window, cx: &mut Context<Self>) -> Self {
        Self { focus: cx.focus_handle() }
    }
}
impl Render for Picker {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        col()
    }
}
