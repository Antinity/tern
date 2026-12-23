//! Where messages are written: text, attachments, voice notes, replies and edits.

use std::path::PathBuf;

use gpui::{Context, EventEmitter, IntoElement, Render, Window};

use crate::model::Message;
use crate::ui::kit::*;

#[derive(Clone, Debug, PartialEq)]
pub enum ComposerEvent {
    /// Something was sent: the conversation scrolls to the end.
    Sent,
    /// Up was pressed in an empty composer: edit my last message.
    EditLast,
}

pub struct Composer {}
impl EventEmitter<ComposerEvent> for Composer {}

impl Composer {
    /// Starts with the chat's saved draft and keeps it saved while typing.
    pub fn new(_chat: String, _: &mut Window, _: &mut Context<Self>) -> Self {
        Self {}
    }
    pub fn focus(&mut self, _: &mut Window, _: &mut Context<Self>) {}
    /// Puts text in at the cursor.
    pub fn insert(&mut self, _text: &str, _: &mut Window, _: &mut Context<Self>) {}
    /// Offers files for sending in a tray above the text, each with a preview.
    pub fn attach(&mut self, _paths: Vec<PathBuf>, _: &mut Window, _: &mut Context<Self>) {}
    /// The next message answers this one.
    pub fn reply_to(&mut self, _message: Message, _: &mut Window, _: &mut Context<Self>) {}
    /// Edits a message I sent instead of writing a new one.
    pub fn edit(&mut self, _message: Message, _: &mut Window, _: &mut Context<Self>) {}
    /// Leaves the innermost mode (popup, recording, edit, reply, attachments). False when there was none.
    pub fn escape(&mut self, _: &mut Window, _: &mut Context<Self>) -> bool {
        false
    }
}
impl Render for Composer {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        col()
    }
}
