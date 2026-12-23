//! Dialogs that make or change one thing.

use gpui::{App, Window};

pub fn new_chat(_: &mut Window, _: &mut App) {}
pub fn new_group(_: &mut Window, _: &mut App) {}
/// Picks chats to forward these messages to.
pub fn forward(_chat: String, _ids: Vec<String>, _: &mut Window, _: &mut App) {}
pub fn poll(_chat: String, _: &mut Window, _: &mut App) {}
pub fn contact(_chat: String, _: &mut Window, _: &mut App) {}
pub fn location(_chat: String, _: &mut Window, _: &mut App) {}
/// Sends `text` later; asks for the time.
pub fn schedule(_chat: String, _text: String, _: &mut Window, _: &mut App) {}
/// Reminds about a message at a chosen time.
pub fn remind(_chat: String, _id: String, _: &mut Window, _: &mut App) {}
pub fn mute(_chat: String, _: &mut Window, _: &mut App) {}
pub fn folders(_chat: Option<String>, _: &mut Window, _: &mut App) {}
/// The look of one conversation.
pub fn chat_look(_chat: String, _: &mut Window, _: &mut App) {}
pub fn export(_chat: String, _: &mut Window, _: &mut App) {}
pub fn stats(_chat: String, _: &mut Window, _: &mut App) {}
pub fn new_status(_: &mut Window, _: &mut App) {}
