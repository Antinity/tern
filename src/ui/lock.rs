//! The passcode screen.

use gpui::{Context, IntoElement, Render, Window};

use crate::ui::kit::*;

pub struct Lock {}
impl Lock {
    pub fn new(_: &mut Window, _: &mut Context<Self>) -> Self {
        Self {}
    }
}
impl Render for Lock {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        col()
    }
}
