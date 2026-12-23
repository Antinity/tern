//! Linking an account: a code to scan, or a number to type.

use gpui::{Context, IntoElement, Render, Window};

use crate::ui::kit::*;

pub struct Onboarding {}
impl Onboarding {
    pub fn new(_: &mut Window, _: &mut Context<Self>) -> Self {
        Self {}
    }
}
impl Render for Onboarding {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        col()
    }
}
