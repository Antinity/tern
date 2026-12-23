//! Starred messages of every chat, as cards that lead back to where they were said.

use std::collections::HashMap;

use gpui::{
    AnyElement, App, AppContext, Context, Entity, FontWeight, InteractiveElement, IntoElement, ListAlignment, ListState,
    ParentElement, Render, Role, SharedString, StatefulInteractiveElement, Styled, Window, div, list, prelude::FluentBuilder, px,
};
use gpui_component::input::{Escape, InputEvent, InputState};

use super::{header, nothing};
use crate::hub::{ActiveHub, HubEvent};
use crate::model::*;
use crate::settings::ActiveSettings;
use crate::store::name_mentions;
use crate::theme::ActiveLook;
use crate::ui::fmt;
use crate::ui::kit::*;
use crate::ui::nav;
use crate::ui::sidebar::row::line;
use crate::wa::Command;

pub struct StarredPane {
    input: Entity<InputState>,
    query: String,
    all: Vec<Message>,
    /// Which of `all` match the search, in order.
    shown: Vec<usize>,
    chats: HashMap<String, (String, Option<String>)>,
    state: ListState,
    failed: bool,
}

/// What a card says: the words, or what the message is.
fn said(m: &Message) -> String {
    let text = name_mentions(&m.text, &m.detail.mentions);
    let text = text.trim();
    if !text.is_empty() {
        return text.replace("```", "");
    }
    match &m.detail.media {
        Some(f) if !f.file_name.is_empty() => f.file_name.clone(),
        Some(f) if f.seconds > 0 => format!("{}, {}", m.kind.label(), clock(f.seconds)),
        _ => m.kind.label().to_owned(),
    }
}

impl StarredPane {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hub = cx.hub();
        cx.subscribe_in(&hub, window, |this, _, event: &HubEvent, _, cx| {
            if matches!(event, HubEvent::Messages(_) | HubEvent::Chats) {
                this.read(cx)
            }
        })
        .detach();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search starred messages"));
        cx.subscribe_in(&input, window, |this, input, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.query = input.read(cx).value().trim().to_owned();
                this.filter(cx)
            }
        })
        .detach();
        let mut this = Self {
            input,
            query: String::new(),
            all: vec![],
            shown: vec![],
            chats: HashMap::new(),
            state: ListState::new(0, ListAlignment::Top, px(400.)),
            failed: false,
        };
        this.read(cx);
        this
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        let hub = cx.hub();
        let hub = hub.read(cx);
        match hub.store.starred() {
            Ok(list) if list == self.all && !self.failed => return,
            Ok(list) => (self.all, self.failed) = (list, false),
            Err(error) => {
                log::error!("reading starred messages: {error:#}");
                self.failed = true;
            }
        }
        self.chats = self
            .all
            .iter()
            .map(|m| (m.chat.clone(), (hub.name(&m.chat), hub.chat(&m.chat).and_then(|c| c.avatar.clone()))))
            .collect();
        self.filter(cx);
    }

    fn filter(&mut self, cx: &mut Context<Self>) {
        let q = &self.query;
        self.shown = (0..self.all.len())
            .filter(|&i| {
                let m = &self.all[i];
                q.is_empty()
                    || !find_all(&said(m), q).is_empty()
                    || !find_all(&m.sender_name, q).is_empty()
                    || self.chats.get(&m.chat).is_some_and(|c| !find_all(&c.0, q).is_empty())
            })
            .collect();
        self.state.reset(self.shown.len());
        cx.notify();
    }

    fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |s, cx| s.set_value("", window, cx));
        self.query.clear();
        self.filter(cx);
    }

    fn card(&self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(m) = self.shown.get(i).and_then(|&i| self.all.get(i)) else { return div().into_any_element() };
        let look = cx.look().clone();
        let t = look.t.clone();
        let blank = (phone_label(&m.chat), None);
        let (chat, face) = self.chats.get(&m.chat).unwrap_or(&blank);
        let hidden = cx.settings().discreet;
        let mark = |text: &str, cx: &App| {
            if hidden { SharedString::from(private(text, cx)).into_any_element() } else { marked(text, &self.query, cx).into_any_element() }
        };
        // In a direct chat the other name is already in the title.
        let who = match (m.from_me, m.chat.ends_with("@g.us")) {
            (true, _) => Some("You".to_owned()),
            (false, true) => Some(private(&m.sender_name, cx)),
            (false, false) => None,
        };
        let title = private(chat, cx);
        let (open, star) = ((m.chat.clone(), m.id.clone()), (m.chat.clone(), m.id.clone()));
        div()
            .w_full()
            // The cards have the edges of the search field above them.
            .px(px(GUTTER))
            .pb(px(8.))
            .child(
                col()
                    .id(SharedString::from(format!("{}/{}", m.chat, m.id)))
                    .group("card")
                    .w_full()
                    .gap(px(6.))
                    .p(px(11.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(t.line)
                    .bg(t.text.opacity(if look.dark { 0.035 } else { 0.018 }))
                    .cursor_pointer()
                    .tab_index(0)
                    .focus_visible(move |s| s.border_color(t.accent))
                    .hover(move |s| s.bg(t.hover))
                    .active(move |s| s.bg(t.press))
                    .role(Role::ListItem)
                    .aria_label(format!("Starred message in {title}"))
                    .child(
                        row()
                            .gap(px(8.))
                            .child(avatar(&m.chat, chat, face.as_deref(), 22.))
                            .child(line(mark(chat, cx)).flex_1().font_weight(FontWeight::SEMIBOLD))
                            .child(
                                div()
                                    .relative()
                                    .top(drop(13., 11.5))
                                    .flex_none()
                                    .text_size(px(11.5))
                                    .text_color(t.text3)
                                    .child(fmt::row(m.ts, now(), cx.settings().clock_24h)),
                            )
                            // The star, not its button, ends where the text below ends.
                            .child(
                                div().mr(px(-5.)).ml(px(-3.)).child(
                                    icon_button("unstar", "star-fill", "Remove star")
                                        .size(24., 14.)
                                        .color(t.warning)
                                        .on_click(move |_, _, cx| {
                                            let (chat, id) = star.clone();
                                            cx.hub().read(cx).send(Command::Star { chat, id, on: false })
                                        }),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .text_color(t.text2)
                            .line_height(px(18.))
                            .when_some(who, |el, who| {
                                el.child(div().text_size(px(12.)).font_weight(FontWeight::MEDIUM).text_color(t.text3).child(line(words(who))))
                            })
                            .child(
                                div()
                                    .flex()
                                    .gap(px(6.))
                                    .when_some(m.kind.icon(), |el, g| el.child(div().pt(px(1.5)).child(icon(g, 15., t.text3))))
                                    .child(grow().line_clamp(3).text_color(t.text).child(mark(&said(m), cx))),
                            ),
                    )
                    .on_click(move |_, window, cx| nav::open_message(open.0.clone(), open.1.clone(), window, cx)),
            )
            .into_any_element()
    }
}

impl Render for StarredPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = if self.failed {
            nothing("warning-circle", "Starred messages could not be read", "Open this pane again to try once more.", cx).into_any_element()
        } else if self.all.is_empty() {
            nothing("star", "No starred messages", "Right-click a message and choose Star to keep it here.", cx).into_any_element()
        } else if self.shown.is_empty() {
            nothing("magnifying-glass", "No results", "No starred message has these words.", cx).into_any_element()
        } else {
            list(self.state.clone(), cx.processor(|this, i: usize, _, cx| this.card(i, cx))).flex_1().min_h_0().w_full().into_any_element()
        };
        let searching = !self.query.is_empty();
        col().size_full().child(header("Starred", div(), window, cx)).when(!self.all.is_empty(), |el| {
            el.child(
                div()
                    .flex_none()
                    .px(px(GUTTER))
                    .pb(px(12.))
                    .when(searching, |el| {
                        el.capture_action(cx.listener(|this, _: &Escape, window, cx| {
                            cx.stop_propagation();
                            this.clear(window, cx)
                        }))
                    })
                    .child(field(&self.input, Some("magnifying-glass"), cx).pr(px(5.)).when(searching, |el| {
                        el.child(
                            icon_button("clear", "x-bold", "Clear search")
                                .size(24., 11.)
                                .round()
                                .on_click(cx.listener(|this, _, window, cx| this.clear(window, cx))),
                        )
                    })),
            )
        })
        .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_say_something_for_every_message() {
        let mut m = Message {
            id: "1".into(),
            chat: "a".into(),
            sender: String::new(),
            sender_name: String::new(),
            from_me: false,
            ts: 0,
            kind: Kind::Voice,
            text: String::new(),
            status: Delivery::Read,
            starred: true,
            pinned: false,
            deleted: false,
            edited: false,
            detail: Detail { media: Some(Media { seconds: 65, ..Default::default() }), ..Default::default() },
            reactions: vec![],
            votes: vec![],
            has_thumb: false,
        };
        assert_eq!(said(&m), "Voice message, 1:05");
        m.kind = Kind::Document;
        m.detail.media = Some(Media { file_name: "plan.pdf".into(), ..Default::default() });
        assert_eq!(said(&m), "plan.pdf");
        m.text = "hello @31".into();
        m.detail.mentions = vec![("31".into(), "Lena".into())];
        assert_eq!(said(&m), "hello @Lena");
    }
}
