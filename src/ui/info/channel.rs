//! The page of a channel: what it is about, how many follow it, and the link to pass on.

use std::sync::Arc;

use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};

use super::about::chevron;
use super::{Info, Page, gap, line};
use crate::model::*;
use crate::ui::kit::*;
use crate::ui::lists::{ask_unfollow, copy_link};
use crate::ui::{extras, fmt};

impl Info {
    pub(super) fn channel(&mut self, channel: &Arc<Channel>, cx: &mut Context<Self>) -> AnyElement {
        let Channel { chat, facts } = &**channel;
        let jid = chat.jid.clone();
        let created = (facts.created > 0).then(|| format!("Created {}", fmt::day(facts.created, now()).replacen("Today", "today", 1).replacen("Yesterday", "yesterday", 1)));
        let about = facts.about.trim();
        let starred = if self.starred == 0 { String::new() } else { self.starred.to_string() };
        let link = facts.link().map(|l| l.trim_start_matches("https://").to_owned()).unwrap_or_default();
        let (page, look, gone, shared) = (Page::Starred(jid.clone()), jid.clone(), jid.clone(), facts.clone());
        col()
            .id("about")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .child(
                col()
                    .flex_none()
                    .pb(px(20.))
                    .child(self.portrait(&jid, &chat.name, None, cx))
                    .child(self.quick(&jid, cx))
                    .child(
                        col()
                            .px(px(GUTTER))
                            .pt(px(12.))
                            .gap(px(4.))
                            .child(row().h(px(26.)).child(heading("Description", cx)))
                            .child(if about.is_empty() {
                                hint("This channel has no description.", cx).into_any_element()
                            } else {
                                div().text_size(px(13.)).line_height(px(19.)).child(shown(about, cx)).into_any_element()
                            })
                            .when_some(created, |el, c| el.child(hint(c, cx).pt(px(2.)))),
                    )
                    .child(gap(cx))
                    .child(
                        line("channel-link", "link", "Copy link", link, false, cx)
                            .child(icon("copy", 14., crate::theme::ActiveLook::look(&**cx).t.text3))
                            .on_click(move |_, window, cx| copy_link(&shared, window, cx)),
                    )
                    .child(gap(cx))
                    .child(self.media_strip(&jid, cx))
                    .child(line("starred", "star", "Starred posts", starred, false, cx).child(chevron(cx)).on_click(cx.listener(move |this, _, window, cx| this.go(page.clone(), window, cx))))
                    .child(gap(cx))
                    .child(
                        line("look", "palette", "Look of this channel", if chat.appearance.is_some() { "Custom" } else { "Default" }, false, cx)
                            .child(chevron(cx))
                            .on_click(move |_, window, cx| extras::chat_look(look.clone(), window, cx)),
                    )
                    .child(gap(cx))
                    .child(line("unfollow", "sign-out", "Unfollow", "", true, cx).on_click(move |_, window, cx| ask_unfollow(gone.clone(), window, cx))),
            )
            .into_any_element()
    }
}
