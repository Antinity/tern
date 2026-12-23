//! The panel at the right: a chat's details, media, starred messages, one message's receipts.

use gpui::{Context, DismissEvent, EventEmitter, IntoElement, Render, Window};

use crate::ui::kit::*;

#[derive(Clone, Debug, PartialEq)]
pub enum Page {
    /// A chat, group or person.
    Chat(String),
    /// Photos, documents and links of a chat.
    Media(String),
    Starred(String),
    /// Who received and read one message, and its earlier versions.
    Message { chat: String, id: String },
}

pub struct Info {
    page: Page,
}
impl EventEmitter<DismissEvent> for Info {}
impl Info {
    pub fn new(page: Page, _: &mut Window, _: &mut Context<Self>) -> Self {
        Self { page }
    }
    pub fn page(&self) -> &Page {
        &self.page
    }
}
impl Render for Info {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        col()
    }
}
