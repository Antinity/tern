//! The panes that share the chat list's place: status updates, calls, starred messages.

use gpui::{Context, IntoElement, Render, Window};

use crate::ui::kit::*;

macro_rules! pane {
    ($name:ident) => {
        pub struct $name {}
        impl $name {
            pub fn new(_: &mut Window, _: &mut Context<Self>) -> Self {
                Self {}
            }
        }
        impl Render for $name {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                col()
            }
        }
    };
}
pane!(StatusPane);
pane!(CallsPane);
pane!(StarredPane);
