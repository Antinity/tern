//! Settings: a list of sections at the left, the section at the right.

use gpui::{Context, IntoElement, Render, Window};

use crate::ui::kit::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Account,
    Appearance,
    Chats,
    Notifications,
    Privacy,
    Storage,
    Shortcuts,
    About,
}

pub struct SettingsPane {
    section: Section,
}
impl SettingsPane {
    pub fn new(section: Section, _: &mut Window, _: &mut Context<Self>) -> Self {
        Self { section }
    }
    pub fn show(&mut self, section: Section, _: &mut Window, cx: &mut Context<Self>) {
        self.section = section;
        cx.notify();
    }
}
impl Render for SettingsPane {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        col()
    }
}
