//! The call log, by day.

use std::collections::HashMap;

use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ListAlignment, ListState, MouseButton, MouseDownEvent,
    ParentElement, Render, Role, SharedString, StatefulInteractiveElement, Styled, Window, div, list, prelude::FluentBuilder, px,
};

use super::{header, nothing};
use crate::hub::{ActiveHub, HubEvent};
use crate::model::*;
use crate::settings::ActiveSettings;
use crate::theme::ActiveLook;
use crate::ui::fmt;
use crate::ui::kit::*;
use crate::ui::nav;
use crate::ui::sidebar::row::{chat_menu, frame, line};

enum Row {
    Day(String),
    /// A call, and how many like it came right before it.
    Call(CallEntry, usize),
}

pub struct CallsPane {
    rows: Vec<Row>,
    /// Name and picture per chat, read once rather than for every row drawn.
    faces: HashMap<String, (String, Option<String>)>,
    state: ListState,
    missed_only: bool,
    failed: bool,
}

/// Puts a heading over every day and folds repeated calls into one row.
fn group(calls: Vec<CallEntry>, now: i64) -> Vec<Row> {
    let mut rows: Vec<Row> = vec![];
    let mut day = String::new();
    for c in calls {
        let d = fmt::day(c.ts, now);
        if d != day {
            rows.push(Row::Day(d.clone()));
            day = d;
        } else if let Some(Row::Call(last, n)) = rows.last_mut()
            && (&last.chat, last.missed, last.from_me, last.video) == (&c.chat, c.missed, c.from_me, c.video)
        {
            *n += 1;
            continue;
        }
        rows.push(Row::Call(c, 1));
    }
    rows
}

impl CallsPane {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hub = cx.hub();
        cx.subscribe_in(&hub, window, |this, _, event: &HubEvent, _, cx| {
            if matches!(event, HubEvent::Chats | HubEvent::Ringing) {
                this.read(cx)
            }
        })
        .detach();
        let mut this =
            Self { rows: vec![], faces: HashMap::new(), state: ListState::new(0, ListAlignment::Top, px(400.)), missed_only: false, failed: false };
        this.read(cx);
        this
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        let hub = cx.hub();
        let hub = hub.read(cx);
        let calls = match hub.store.calls() {
            Ok(calls) => calls,
            Err(error) => {
                log::error!("reading calls: {error:#}");
                self.failed = true;
                cx.notify();
                return;
            }
        };
        self.failed = false;
        self.faces = calls
            .iter()
            .map(|c| {
                let face = match hub.chat(&c.chat) {
                    Some(chat) => chat.avatar.clone(),
                    None => hub.store.contact(&c.chat).ok().flatten().and_then(|p| p.avatar),
                };
                (c.chat.clone(), (hub.name(&c.chat), face))
            })
            .collect();
        let missed = self.missed_only;
        let before = self.rows.len();
        self.rows = group(calls.into_iter().filter(|c| !missed || c.missed).collect(), now());
        if self.rows.len() == before {
            self.state.remeasure();
        } else {
            self.state.reset(self.rows.len());
        }
        cx.notify();
    }

    fn row(&self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let look = cx.look().clone();
        let t = look.t.clone();
        let (call, times) = match self.rows.get(i) {
            Some(Row::Call(c, n)) => (c, *n),
            Some(Row::Day(day)) => {
                return heading(day.clone(), cx).px(px(18.)).pt(px(if i == 0 { 2. } else { 14. })).pb(px(6.)).into_any_element();
            }
            None => return div().into_any_element(),
        };
        let blank = (phone_label(&call.chat), None);
        let (name, face) = self.faces.get(&call.chat).unwrap_or(&blank);
        let shown = private(name, cx);
        let (glyph, what) = match (call.missed, call.from_me) {
            (true, true) => ("arrow-up-right", "No answer"),
            (true, false) => ("arrow-down-left", "Missed"),
            (false, true) => ("arrow-up-right", "Outgoing"),
            (false, false) => ("arrow-down-left", "Incoming"),
        };
        let bad = call.missed && !call.from_me;
        let ink = if bad { t.danger } else { t.text2 };
        let what = format!("{what} {} call", if call.video { "video" } else { "voice" });
        let inner = row()
            .size_full()
            .min_w_0()
            .gap(px(12.))
            .child(avatar(&call.chat, name, face.as_deref(), f32::from(look.row_avatar())))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.))
                    .child(
                        row()
                            .gap(px(5.))
                            .text_size(px(14.))
                            .line_height(px(20.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if bad { t.danger } else { t.text })
                            .child(line(shown.clone()))
                            .when(times > 1, |el| el.child(div().flex_none().font_weight(FontWeight::NORMAL).child(format!("({times})")))),
                    )
                    .child(
                        row()
                            .gap(px(4.))
                            .text_size(px(12.5))
                            .line_height(px(18.))
                            .text_color(t.text2)
                            .child(icon(glyph, 13., ink))
                            .child(line(what.clone())),
                    ),
            )
            .child(
                row()
                    .flex_none()
                    .gap(px(10.))
                    .child(div().text_size(px(11.5)).text_color(t.text3).child(fmt::time(call.ts, cx.settings().clock_24h)))
                    .child(icon(if call.video { "video-camera" } else { "phone" }, 17., t.text3)),
            );
        let (jid, menu) = (call.chat.clone(), call.chat.clone());
        frame(&look, false, false, "call", inner)
            .id(SharedString::from(call.id.clone()))
            .cursor_pointer()
            .role(Role::ListItem)
            .aria_label(format!("{shown}, {what}"))
            .on_click(move |_, window, cx| nav::open_chat(jid.clone(), window, cx))
            .on_mouse_down(MouseButton::Right, move |e: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                if let Some(chat) = cx.hub().read(cx).chat(&menu) {
                    let menu = chat_menu(&chat, cx);
                    nav::menu(menu, e.position, window, cx)
                }
            })
            .into_any_element()
    }
}

impl Render for CallsPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let missed = self.missed_only;
        let body = if self.failed {
            nothing("warning-circle", "The call log could not be read", "Close Tern and open it again to try once more.", cx).into_any_element()
        } else if self.rows.is_empty() && missed {
            nothing("phone", "No missed calls", "Calls you did not answer show up here.", cx).into_any_element()
        } else if self.rows.is_empty() {
            nothing("phone", "No calls yet", "Calls ring here, and are answered on your phone. This list remembers them.", cx).into_any_element()
        } else {
            list(self.state.clone(), cx.processor(|this, i: usize, _, cx| this.row(i, cx))).flex_1().min_h_0().w_full().into_any_element()
        };
        let set = |on: bool| {
            cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, _, cx| {
                this.missed_only = on;
                this.read(cx)
            })
        };
        let (all, only) = (set(false), set(true));
        col()
            .size_full()
            .child(header("Calls", div(), window, cx))
            .child(
                row()
                    .flex_none()
                    .gap(px(6.))
                    .px(px(12.))
                    .pb(px(10.))
                    .child(chip("all", "All", !missed, cx).on_click(all))
                    .child(chip("missed", "Missed", missed, cx).on_click(only)),
            )
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(chat: &str, ts: i64, missed: bool) -> CallEntry {
        CallEntry { id: ts.to_string(), chat: chat.into(), ts, video: false, from_me: false, missed }
    }

    #[test]
    fn calls_fold_only_when_alike_and_on_the_same_day() {
        let now = fmt::next_at(12, 0, 1_700_000_000);
        let rows = group(
            vec![
                call("a", now - 60, true),
                call("a", now - 120, true),
                call("a", now - 180, false),
                call("a", now - 86_400, false),
            ],
            now,
        );
        let shape: Vec<String> = rows
            .iter()
            .map(|r| match r {
                Row::Day(d) => d.clone(),
                Row::Call(c, n) => format!("{}x{n}", c.missed),
            })
            .collect();
        assert_eq!(shape, ["Today", "truex2", "falsex1", "Yesterday", "falsex1"]);
    }
}
