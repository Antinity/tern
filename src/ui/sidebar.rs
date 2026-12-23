//! The list of chats, its filters and the search across everything.

use gpui::{App, Context, IntoElement, Render, Window};

use crate::ui::kit::*;

pub struct Sidebar {}

impl Sidebar {
    pub fn new(_: &mut Window, _: &mut Context<Self>) -> Self {
        Self {}
    }
    pub fn focus_search(&mut self, _: &mut Window, _: &mut Context<Self>) {}
    /// The chats listed now, top to bottom, for moving with the keyboard.
    pub fn visible(&self, _: &App) -> Vec<String> {
        vec![]
    }
}
impl Render for Sidebar {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        col()
    }
}
