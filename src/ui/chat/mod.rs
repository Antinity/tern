//! One conversation: header, messages, composer.

pub mod composer;

use std::path::PathBuf;

use gpui::{AnyElement, App, Context, IntoElement, ParentElement, Render, Styled, Window};

use crate::theme::Look;
use crate::ui::kit::*;

/// A few made-up messages drawn with `look`, for the appearance studio. Uses the real message
/// rendering, so what is shown is what will be.
pub fn preview(_look: &Look, _: &mut App) -> AnyElement {
    col().into_any_element()
}

pub struct Conversation {
    jid: String,
}

impl Conversation {
    /// Opens a chat, at one message when `at` is given.
    pub fn new(jid: String, _at: Option<String>, _: &mut Window, _: &mut Context<Self>) -> Self {
        Self { jid }
    }
    pub fn jid(&self) -> &str {
        &self.jid
    }
    /// Scrolls to a message, loading history around it when needed, and lights it up.
    pub fn reveal(&mut self, _id: &str, _: &mut Window, _: &mut Context<Self>) {}
    pub fn focus_composer(&mut self, _: &mut Window, _: &mut Context<Self>) {}
    /// Opens the search bar of this chat.
    pub fn search(&mut self, _: &mut Window, _: &mut Context<Self>) {}
    /// Puts text into the composer at the cursor.
    pub fn insert(&mut self, _text: &str, _: &mut Window, _: &mut Context<Self>) {}
    /// Offers files for sending, with a preview.
    pub fn attach(&mut self, _paths: Vec<PathBuf>, _: &mut Window, _: &mut Context<Self>) {}
    /// Leaves the innermost mode (selection, search, reply, edit). False when there was none.
    pub fn escape(&mut self, _: &mut Window, _: &mut Context<Self>) -> bool {
        false
    }
}

impl Render for Conversation {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        col().size_full().child(self.jid.clone())
    }
}
