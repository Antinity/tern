//! Per-chat extras: its own look, its numbers, and taking it out as a file.

use gpui::{App, Window};

/// Chooses the look of one conversation, with a live preview.
pub fn chat_look(_chat: String, _: &mut Window, _: &mut App) {}
/// Saves a conversation as text, JSON or a web page.
pub fn export(_chat: String, _: &mut Window, _: &mut App) {}
/// Who writes how much, when, and about what kind of things.
pub fn stats(_chat: String, _: &mut Window, _: &mut App) {}
