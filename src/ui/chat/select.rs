//! Selecting messages: one by one, all between two, all there are, or with a box drawn over them.
//!
//! A sheet lies above the messages. While they are being selected it takes every press, so that nothing in a
//! bubble opens. Otherwise it only listens, and a box begins where a press is not meant for anything else.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use gpui::{
    AnyElement, App, BorderStyle, Bounds, Context, CursorStyle, DispatchPhase, FontWeight, HitboxBehavior, IntoElement, ListOffset,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, Styled, Window, canvas, deferred, div,
    point, prelude::FluentBuilder, px,
};
use gpui_base::GlobalState;

use super::pick::{self, Place, Spot, Way};
use super::{Conversation, Row, delete, is_held, name_text, set_choosing};
use crate::hub::ActiveHub;
use crate::model::*;
use crate::motion;
use crate::settings::ActiveSettings;
use crate::theme::{Effect, Look};
use crate::ui::kit::*;
use crate::ui::settings::steady;
use crate::ui::glass::{self, Part};
use crate::ui::{dialogs, fmt, nav};
use crate::wa::Command;

/// A press becomes a box once the pointer is this far from it.
const SLACK: f64 = 6.;
/// However long a frame took, the conversation moves by no more than this many seconds' worth.
const STEP: f32 = 0.05;

/// Where things were in the last frame, as far as a box has to know.
#[derive(Default)]
pub struct Drawn {
    /// The conversation itself.
    pub view: Bounds<Pixels>,
    /// What stands for a message: its bubble or, in a look without bubbles, its row.
    pub bubbles: HashMap<String, Bounds<Pixels>>,
    /// Everything that a press on it is meant for.
    pub solid: Vec<Bounds<Pixels>>,
}

/// The button is down: this is a box, or may still become one.
pub struct Band {
    /// Where it began, in the conversation and not in the window: a row, by its key because others may be added
    /// above it, and how far below its upper edge.
    key: String,
    row: usize,
    y: f32,
    press: Point<Pixels>,
    at: Point<Pixels>,
    /// It is a box by now.
    on: bool,
    /// What was selected when it began; `None` when nothing was being selected.
    before: Option<HashSet<String>>,
    /// Of the messages it covers the one nearest to the pointer.
    end: Option<String>,
    /// Where the bubbles are that have been on screen since, by the key of their row.
    places: HashMap<String, Place>,
    /// When the conversation was last moved by it.
    moved: Instant,
    /// How high the strip below the conversation was. The composer may be higher than the bar that takes its
    /// place, and the messages must not move away from under the pointer.
    foot: Pixels,
}

fn way(window: &Window) -> Way {
    let keys = window.modifiers();
    Way::of(keys.control, keys.shift)
}

impl Conversation {
    // ---- what is selected ---------------------------------------------------------------------

    /// Starts, changes or ends selecting. The bar for it takes the place of the composer, so the keyboard
    /// moves along.
    pub(super) fn choose(&mut self, to: Option<HashSet<String>>, window: &mut Window, cx: &mut Context<Self>) {
        set_choosing(&self.jid, to.is_some(), cx);
        match (&self.chosen, &to) {
            (None, Some(_)) => self.focus.focus(window, cx),
            (Some(_), None) => self.focus_composer(window, cx),
            _ => {}
        }
        if to.is_none() {
            (self.band, self.turned, self.away) = (None, None, vec![]);
        }
        self.chosen = to;
        cx.notify();
    }

    /// Starts selecting with one message, or an album.
    pub(super) fn choose_from(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.choose(Some(HashSet::new()), window, cx);
        self.toggle(id, cx);
    }

    /// The messages of a row that can be selected: those of an album together, a notice or what is not sent yet
    /// not at all.
    fn choosable(&self, row: usize) -> Vec<String> {
        match self.rows.get(row) {
            Some(Row::Msg { at, count, .. }) => self.msgs[*at..at + count].iter().filter(|m| !is_held(m)).map(|m| m.id.clone()).collect(),
            _ => vec![],
        }
    }

    pub(super) fn toggle(&mut self, id: &str, cx: &mut Context<Self>) {
        let ids = self.row_of(id).map(|row| self.choosable(row)).unwrap_or_default();
        if let Some(set) = self.chosen.as_ref().filter(|_| !ids.is_empty()) {
            self.chosen = Some(Way::Turn.over(set, &[ids]));
            self.turned = Some(id.to_owned());
            cx.notify();
        }
    }

    /// Selects everything from the message that was turned last to this one.
    fn choose_up_to(&mut self, id: &str, cx: &mut Context<Self>) {
        let (Some(set), Some(to)) = (&self.chosen, self.row_of(id)) else { return };
        let from = self.turned.as_ref().and_then(|id| self.row_of(id)).unwrap_or(to);
        let rows: Vec<_> = (from.min(to)..=from.max(to)).map(|row| self.choosable(row)).collect();
        self.chosen = Some(Way::Add.over(set, &rows));
        self.turned = Some(id.to_owned());
        cx.notify();
    }

    /// Selects all that are loaded.
    pub(super) fn choose_all(&mut self, cx: &mut Context<Self>) {
        let Some(set) = self.chosen.as_ref().filter(|_| self.band.is_none()) else { return };
        let rows: Vec<_> = (0..self.rows.len()).map(|row| self.choosable(row)).collect();
        self.chosen = Some(Way::Add.over(set, &rows));
        cx.notify();
    }

    /// The messages that are selected, oldest first.
    pub(super) fn picked(&self) -> Vec<Arc<Message>> {
        let Some(set) = &self.chosen else { return vec![] };
        let mut list: Vec<_> = self.away.iter().chain(&self.msgs).filter(|m| set.contains(&m.id)).cloned().collect();
        if !self.away.is_empty() {
            list.sort_by_key(|m| m.ts);
        }
        list
    }

    // ---- the box ------------------------------------------------------------------------------

    fn message_at(&self, y: Pixels) -> Option<Arc<Message>> {
        let (row, _) = self.glide.borrow().at(y)?;
        match self.rows.get(row)? {
            Row::Msg { at, count, .. } => Some(self.msgs[at + count - 1].clone()),
            _ => None,
        }
    }

    fn press(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let choosing = self.chosen.is_some();
        if e.button == MouseButton::Right && choosing {
            if let Some(m) = self.message_at(e.position.y) {
                self.menu(&m, e.position.into(), window, cx);
            }
            return cx.stop_propagation();
        }
        if e.button != MouseButton::Left {
            return;
        }
        if choosing {
            cx.stop_propagation();
            window.prevent_default();
            self.focus.focus(window, cx);
        } else if e.click_count > 1 || self.ctx.drawn.borrow().solid.iter().any(|b| b.contains(&e.position)) {
            return;
        } else {
            // Text would be selected from the nearest line on.
            GlobalState::suppress_text_selection(cx);
        }
        let Some((row, y)) = self.glide.borrow().near(e.position.y) else { return };
        let Some(key) = self.keys.get(row).cloned() else { return };
        self.band = Some(Band {
            key,
            row,
            y,
            press: e.position,
            at: e.position,
            on: false,
            before: self.chosen.clone(),
            end: None,
            places: HashMap::new(),
            moved: Instant::now(),
            foot: window.viewport_size().height - self.ctx.drawn.borrow().view.bottom(),
        });
    }

    /// `above`: the pointer is on the sheet.
    fn moved(&mut self, e: &MouseMoveEvent, above: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(band) = &mut self.band else {
            // The rows do not feel the pointer below the sheet, but it still uncovers them in discreet mode.
            if self.chosen.is_some() {
                let hover = above.then_some(e.position.y).and_then(|y| self.message_at(y)).map(|m| m.id.clone());
                if self.hover != hover {
                    self.hover = hover;
                    cx.notify();
                }
            }
            return;
        };
        if e.pressed_button != Some(MouseButton::Left) {
            // It was let go where this window could not hear it.
            return self.end_band(window, cx);
        }
        band.at = e.position;
        if !band.on {
            if (e.position - band.press).magnitude() <= SLACK {
                return;
            }
            (band.on, band.moved) = (true, Instant::now());
            (self.who, self.who_next, self.hover) = (None, None, None);
            if self.chosen.is_none() {
                self.choose(Some(HashSet::new()), window, cx);
            }
        }
        // Nothing else lights up on the way.
        cx.stop_propagation();
        cx.notify();
    }

    fn let_go(&mut self, e: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(band) = &mut self.band else { return };
        band.at = e.position;
        if band.on {
            return self.end_band(window, cx);
        }
        self.band = None;
        let Some(m) = self.message_at(e.position.y).filter(|_| self.chosen.is_some()) else { return };
        if e.modifiers.shift { self.choose_up_to(&m.id, cx) } else { self.toggle(&m.id, cx) }
    }

    /// Ends a box: what it covers stays the way it is.
    fn end_band(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sweep(way(window));
        let Some(band) = self.band.take().filter(|b| b.on) else { return };
        self.turned = band.end.or(self.turned.take());
        // A box on the bare paper was no wish to select anything.
        if band.before.is_none() && self.chosen.as_ref().is_some_and(HashSet::is_empty) {
            self.choose(None, window, cx);
        }
        cx.notify();
    }

    /// Ends a box as if it had never been drawn. False when there is none.
    pub(super) fn drop_band(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(band) = self.band.take().filter(|b| b.on) else { return false };
        self.choose(band.before, window, cx);
        true
    }

    /// Goes on with a box, once for every frame: moves the conversation when the pointer is near one of its
    /// edges, and selects what the box covers by now.
    pub(super) fn follow_band(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(band) = self.band.as_mut().filter(|b| b.on) else { return };
        let view = self.ctx.drawn.borrow().view;
        let took = std::mem::replace(&mut band.moved, Instant::now()).elapsed().as_secs_f32().min(STEP);
        let speed = pick::drift(band.at.y.into(), band.press.y.into(), view.top().into(), view.bottom().into());
        if speed != 0. {
            self.nudge(px(speed * took), view, cx);
            window.request_animation_frame();
        }
        self.sweep(way(window));
    }

    /// Moves the conversation a little, up when `by` is negative.
    pub(super) fn nudge(&mut self, by: Pixels, view: Bounds<Pixels>, cx: &mut Context<Self>) {
        // At the end the list counts from below its last row, not from the top of what is on screen.
        if by < px(0.)
            && self.list.logical_scroll_top().item_ix >= self.rows.len()
            && let Some((row, hidden)) = self.glide.borrow().top(view)
        {
            self.list.scroll_to(ListOffset { item_ix: row, offset_in_item: px(hidden) });
        }
        // It only knows how high the rows are that it has laid out; the others follow with the next frames.
        let known = -self.list.scroll_px_offset_for_scrollbar().y;
        self.list.scroll_by(by.max(-known));
        let top = self.list.logical_scroll_top().item_ix;
        let seen = self.glide.borrow().seen(view).len();
        self.scrolled(top..top + seen, cx);
    }

    /// Selects what the box covers.
    fn sweep(&mut self, way: Way) {
        let Some(mut band) = self.band.take_if(|b| b.on) else { return };
        let (glide, drawn) = (self.glide.clone(), self.ctx.drawn.clone());
        let (glide, drawn) = (glide.borrow(), drawn.borrow());
        for row in glide.seen(drawn.view) {
            let Some(Row::Msg { at, count, .. }) = self.rows.get(row) else { continue };
            if let Some(b) = drawn.bubbles.get(&self.msgs[at + count - 1].id) {
                let top = glide.top_of(row);
                let place = Place { left: b.left().into(), right: b.right().into(), top: f32::from(b.top()) - top, bottom: f32::from(b.bottom()) - top };
                band.places.insert(self.keys[row].clone(), place);
            }
        }
        // Should the row have gone, the one in its place will do.
        band.row = self.keys.iter().position(|k| *k == band.key).unwrap_or(band.row.min(self.keys.len().saturating_sub(1)));
        let edge = band.at.y.max(drawn.view.top()).min(drawn.view.bottom());
        if let Some((row, y)) = glide.near(edge) {
            let from = Spot { row: band.row, y: band.y, x: band.press.x.into() };
            let to = Spot { row, y, x: band.at.x.into() };
            let rows = pick::touched(from, to, |row| band.places.get(self.keys.get(row)?).copied());
            let covered: Vec<_> = rows.into_iter().map(|row| self.choosable(row)).filter(|ids| !ids.is_empty()).collect();
            let up = (to.row, to.y) < (from.row, from.y);
            let end = if up { covered.first() } else { covered.last() };
            band.end = end.and_then(|ids| ids.last()).cloned();
            self.chosen = Some(way.over(band.before.as_ref().unwrap_or(&HashSet::new()), &covered));
        }
        self.band = Some(band);
    }

    /// The sheet above the messages, and the box on it.
    pub(super) fn sheet(&self, look: &Look, cx: &mut Context<Self>) -> impl IntoElement {
        let (glide, drawn, view) = (self.glide.clone(), self.ctx.drawn.clone(), cx.entity().downgrade());
        let choosing = self.chosen.is_some();
        let band = self.band.as_ref().filter(|b| b.on).map(|b| (b.row, b.y, b.press.x, b.at));
        let (hand, accent) = (self.hover.is_some(), look.t.accent);
        // Nothing in the whole window lights up while a box is drawn, wherever the pointer goes.
        let cover = |_: Bounds<Pixels>, window: &mut Window, _: &mut App| {
            window.insert_hitbox(Bounds::new(Point::default(), window.viewport_size()), HitboxBehavior::BlockMouseExceptScroll);
        };
        let sheet = canvas(
            move |place, window, _| {
                drawn.borrow_mut().view = place;
                window.insert_hitbox(place, if choosing { HitboxBehavior::BlockMouseExceptScroll } else { HitboxBehavior::Normal })
            },
            move |place, sheet, window, _| {
                if let Some((row, y, x, at)) = band {
                    // Its beginning may have left the screen; the lines there are then just outside.
                    let within = |y: Pixels| y.max(place.top() - px(8.)).min(place.bottom() + px(8.));
                    let from = point(x, within(px(glide.borrow().top_of(row) + y)));
                    let to = point(at.x, within(at.y));
                    let area = Bounds::from_corners(point(from.x.min(to.x), from.y.min(to.y)), point(from.x.max(to.x), from.y.max(to.y)));
                    let area = window.pixel_snap_bounds(area);
                    window.paint_quad(gpui::quad(area, px(2.), accent.opacity(0.16), px(1.), accent.opacity(0.85), BorderStyle::Solid));
                    window.set_window_cursor_style(CursorStyle::Arrow);
                } else if choosing {
                    window.set_cursor_style(if hand { CursorStyle::PointingHand } else { CursorStyle::Arrow }, &sheet);
                }
                let (pressed, on) = (view.clone(), sheet.clone());
                window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble && on.is_hovered(window) {
                        pressed.update(cx, |v, cx| v.press(e, window, cx)).ok();
                    }
                });
                // Heard before anything else, wherever the pointer has gone.
                let (moved, released) = (view.clone(), view);
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        let above = sheet.is_hovered(window);
                        moved.update(cx, |v, cx| v.moved(e, above, window, cx)).ok();
                    }
                });
                window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture && e.button == MouseButton::Left {
                        released.update(cx, |v, cx| v.let_go(e, window, cx)).ok();
                    }
                });
            },
        );
        div()
            .absolute()
            .inset_0()
            .child(sheet.size_full())
            .when(band.is_some(), |el| el.child(deferred(canvas(cover, |_, _, _, _| {}))))
    }

    // ---- what is done with them ---------------------------------------------------------------

    pub(super) fn delete_picked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        delete::ask(self.picked(), window, cx)
    }

    /// Takes the place of the composer.
    pub(super) fn selection_bar(&self, look: &Look, cx: &mut Context<Self>) -> AnyElement {
        let t = &look.t;
        let list: Rc<[Arc<Message>]> = self.picked().into();
        let none = list.is_empty();
        // What can be opened once is only there to be deleted.
        let to_star: Vec<Arc<Message>> = list.iter().filter(|m| m.kind.can_be_kept()).cloned().collect();
        let all_starred = !to_star.is_empty() && to_star.iter().all(|m| m.starred);
        let live: Vec<String> = to_star.iter().filter(|m| !m.deleted).map(|m| m.id.clone()).collect();
        let (to_copy, jid) = (list.clone(), self.jid.clone());
        let view = cx.entity().downgrade();
        let done = move |window: &mut Window, cx: &mut App| {
            view.update(cx, |v, cx| v.choose(None, window, cx)).ok();
        };
        let (d1, d2, d3) = (done.clone(), done.clone(), done);
        let foot = self.band.as_ref().filter(|b| b.on).map(|b| b.foot);
        let bar = row()
            .flex_none()
            .w_full()
            .h(px(FOOT))
            .pl(px(EDGE))
            .pr(px(GUTTER))
            .gap(px(4.))
            .child(icon_button("choose-end", "x", "Stop selecting").keys("Esc").on_click(cx.listener(|this, _, window, cx| this.choose(None, window, cx))))
            .child(
                grow()
                    .flex()
                    .flex_wrap()
                    .gap_x(px(12.))
                    .h(px(18.))
                    .line_height(px(18.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .font_features(steady())
                            .text_color(t.text)
                            .child(format!("{} selected", list.len())),
                    )
                    // Nobody would find the keys, and only now can they be tried. Where there is no room for this
                    // beside the number it goes to a second line, which is not seen.
                    .when(foot.is_some(), |el| {
                        el.child(div().flex_none().text_size(px(12.)).text_color(t.text3).child("Ctrl only selects, Shift only deselects"))
                    }),
            )
            .child(icon_button("choose-star", if all_starred { "star-fill" } else { "star" }, if all_starred { "Remove stars" } else { "Star" }).disabled(to_star.is_empty()).on_click(move |_, window, cx| {
                for m in &to_star {
                    cx.hub().read(cx).send(Command::Star { chat: m.chat.clone(), id: m.id.clone(), on: !all_starred });
                }
                d1(window, cx)
            }))
            .child(icon_button("choose-copy", "copy", "Copy").disabled(none).on_click(move |_, window, cx| {
                let many = to_copy.len() > 1;
                let h24 = cx.settings().clock_24h;
                let text = to_copy.iter().filter(|m| !name_text(m).is_empty()).map(|m| {
                    if many { format!("[{}] {}: {}", fmt::moment(m.ts, now(), h24), if m.from_me { "You" } else { &m.sender_name }, name_text(m)) } else { name_text(m) }
                });
                nav::copy(text.collect::<Vec<_>>().join("\n"), if many { "Messages" } else { "Message" }, window, cx);
                d2(window, cx)
            }))
            .when(ChatKind::of(&self.jid) != ChatKind::Channel, |el| {
                el.child(icon_button("choose-delete", "trash", "Delete").keys("Del").disabled(none).on_click(cx.listener(|this, _, window, cx| this.delete_picked(window, cx))))
            })
            .child(button("choose-forward", "Forward").primary().icon("share-fat").disabled(live.is_empty()).on_click(move |_, window, cx| {
                // The dialog gives the keyboard back to where it was, so that is decided first.
                d3(window, cx);
                dialogs::forward(jid.clone(), live.clone(), window, cx)
            }));
        col()
            .relative()
            .flex_none()
            .w_full()
            .when_some(foot, |el, high| el.min_h(high))
            .justify_end()
            .map(|el| if look.on_glass { el.child(glass::sheet(Part::Strip, 0., look)) } else { el.bg(t.panel) })
            .child(hairline(cx).absolute().top_0().left_0())
            .child(motion::enter(bar, "selection-bar", Effect::Fade, 0., 140, look))
            .into_any_element()
    }
}
