//! Who reacted with what: a small card beside the reactions of a message, which the pointer can enter.

use std::time::Duration;

use gpui::{
    AnyElement, App, Bounds, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, Pixels, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, anchored, deferred, div, point, prelude::FluentBuilder, px,
};

use super::{Conversation, bubble};
use crate::model::{Message, Reaction};
use crate::motion;
use crate::ui::fmt;
use crate::ui::kit::*;

const REST: Duration = Duration::from_millis(250);
/// Long enough to cross the gap between the reactions and the card.
const LEAVE: Duration = Duration::from_millis(220);
const ROW: f32 = 40.;

/// The card and what it stands beside.
pub struct Who {
    id: String,
    at: Bounds<Pixels>,
    /// The pointer is on the card, which is heard before it is heard to have left the reactions.
    entered: bool,
}

/// One line per person: me first, then those who chose the same together, the most used first.
fn people(list: &[Reaction]) -> Vec<&Reaction> {
    let order: Vec<String> = bubble::tally(list).into_iter().map(|t| t.0).collect();
    let mut out: Vec<&Reaction> = list.iter().filter(|r| !r.emoji.is_empty()).collect();
    out.sort_by_key(|r| (!r.from_me, order.iter().position(|e| *e == r.emoji)));
    out
}

impl Conversation {
    /// Shows who reacted to a message, when the pointer rests there or at once.
    pub(super) fn who(&mut self, id: &str, at: Bounds<Pixels>, at_once: bool, cx: &mut Context<Self>) {
        let shown = self.who.as_ref().filter(|w| w.id == id);
        let who = Who { id: id.to_owned(), at, entered: shown.is_some_and(|w| w.entered) };
        if at_once || shown.is_some() {
            (self.who, self.who_next) = (Some(who), None);
            return cx.notify();
        }
        self.who_after(REST, Some(who), cx);
    }

    /// The pointer left the reactions or the card.
    pub(super) fn unwho(&mut self, cx: &mut Context<Self>) {
        self.who_after(LEAVE, None, cx);
    }

    fn who_after(&mut self, wait: Duration, who: Option<Who>, cx: &mut Context<Self>) {
        self.who_next = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update(cx, |this, cx| {
                if who.is_some() || this.who.as_ref().is_some_and(|w| !w.entered) {
                    this.who = who;
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    pub(super) fn who_card(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let who = self.who.as_ref()?;
        let m = self.msgs.iter().find(|m| m.id == who.id)?.clone();
        let look = self.ctx.look.on_glass();
        // A channel says how many, and nobody who.
        let (n, rows): (usize, Vec<_>) = if m.is_post() {
            let marks = bubble::marks(&m);
            (marks.iter().map(|k| k.count).sum::<u64>() as usize, marks.into_iter().enumerate().map(|(i, k)| self.counted(i, k, &m)).collect())
        } else {
            let list = people(&m.reactions);
            (list.len(), list.into_iter().enumerate().map(|(i, r)| self.reactor(i, r, &m, cx)).collect())
        };
        if rows.is_empty() {
            return None;
        }
        let card = surface(&look)
            .id("who")
            .occlude()
            .w(px(264.))
            .p(px(4.))
            .role(Role::Dialog)
            .aria_label("Reactions")
            .on_hover(cx.listener(|this, on: &bool, _, cx| {
                if let Some(who) = &mut this.who {
                    who.entered = *on;
                }
                if *on { this.who_next = None } else { this.unwho(cx) }
            }))
            .child(row().h(px(28.)).px(px(8.)).child(heading(fmt::plural(n, "reaction"), cx)))
            .child(col().id("who-list").max_h(px(6. * ROW + ROW / 2.)).overflow_y_scroll().children(rows));
        let (at, view) = (who.at, window.viewport_size());
        let (below, left) = (at.bottom() < view.height * 0.6, !bubble::on_right(&look, m.from_me));
        let (corner, x, y) = match (below, left) {
            (true, true) => (gpui::Anchor::TopLeft, at.left(), at.bottom() + px(6.)),
            (true, false) => (gpui::Anchor::TopRight, at.right(), at.bottom() + px(6.)),
            (false, true) => (gpui::Anchor::BottomLeft, at.left(), at.top() - px(6.)),
            (false, false) => (gpui::Anchor::BottomRight, at.right(), at.top() - px(6.)),
        };
        let card = motion::enter(card, SharedString::from(format!("who-{}", m.id)), look.a.motion.popover, 0., 160, &look);
        Some(deferred(anchored().anchor(corner).position(point(x, y)).snap_to_window_with_margin(px(8.)).child(card)).into_any_element())
    }

    fn reactor(&self, i: usize, r: &Reaction, m: &std::sync::Arc<Message>, cx: &App) -> AnyElement {
        let name = if r.from_me { "You".to_owned() } else { private(&r.sender_name, cx) };
        let face = avatar(&r.sender, &r.sender_name, self.ctx.face(&r.sender, cx).as_deref(), 28.);
        self.line(i, Some(face.into_any_element()), name, "Click to remove", r.emoji.clone(), r.from_me, m)
    }

    fn counted(&self, i: usize, k: bubble::Mark, m: &std::sync::Arc<Message>) -> AnyElement {
        self.line(i, None, fmt::thousands(k.count as usize), "With yours. Click to remove", k.emoji, k.mine, m)
    }

    /// A line of the card. With one of mine it can be clicked, which `how` explains.
    #[allow(clippy::too_many_arguments)]
    fn line(&self, i: usize, face: Option<AnyElement>, title: String, how: &'static str, emoji: String, mine: bool, m: &std::sync::Arc<Message>) -> AnyElement {
        let t = &self.ctx.look.t;
        let msg = m.clone();
        row()
            .id(("reactor", i))
            .flex_none()
            .h(px(ROW))
            .px(px(8.))
            .gap(px(10.))
            .rounded(px(8.))
            .children(face)
            .child(
                grow()
                    .child(div().overflow_hidden().whitespace_nowrap().text_ellipsis().text_size(px(13.)).line_height(px(18.)).font_weight(FontWeight::MEDIUM).text_color(t.text).child(words(title)))
                    .when(mine, |el| el.child(div().text_size(px(11.)).line_height(px(14.)).text_color(t.text2).child(how))),
            )
            .child(crate::ui::kit::emoji(emoji.clone(), 20.))
            .when(mine, |el| {
                el.border_1()
                    .border_color(gpui::transparent_black())
                    .px(px(7.))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.hover))
                    .active(|s| s.bg(t.press))
                    .tab_index(0)
                    .focus_visible(|s| s.border_color(t.accent))
                    .role(Role::Button)
                    .aria_label("Remove my reaction")
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        bubble::react(&msg, &emoji, cx)
                    })
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn i_come_first_and_the_same_emoji_stay_together() {
        let r = |who: &str, emoji: &str, me| Reaction { sender: who.into(), sender_name: who.into(), emoji: emoji.into(), from_me: me };
        let list = [r("a", "👍", false), r("b", "😂", false), r("c", "👍", false), r("me", "😂", true), r("d", "", false), r("e", "😂", false)];
        assert_eq!(people(&list).iter().map(|r| r.sender.as_str()).collect::<Vec<_>>(), ["me", "b", "e", "a", "c"]);
    }
}
