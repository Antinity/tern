//! The call log, by day.

use std::collections::HashMap;
use std::time::Duration;

use gpui::{
    AnyElement, App, Context, FocusHandle, FontWeight, InteractiveElement, IntoElement, KeyDownEvent, ListAlignment, ListState,
    MouseButton, MouseDownEvent, ParentElement, Render, Role, SharedString, StatefulInteractiveElement, Styled, Task, Window, div, list,
    prelude::FluentBuilder, px,
};

use super::{header, nothing};
use crate::hub::{ActiveHub, HubEvent};
use crate::model::*;
use crate::settings::ActiveSettings;
use crate::theme::ActiveLook;
use crate::ui::kit::*;
use crate::ui::settings::steady;
use crate::ui::sidebar::row::{beside, chat_menu, frame, line};
use crate::ui::{call, dialogs, fmt, nav};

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
    focus: FocusHandle,
    /// The row the arrows are on.
    at: Option<usize>,
    /// The list was reached with Tab, so its first call says so while none is chosen.
    ready: bool,
    /// The row under the pointer, which offers to call back.
    over: Option<usize>,
    /// Counts the seconds of the call that is going on.
    second: Option<Task<()>>,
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
            if matches!(event, HubEvent::Chats | HubEvent::Call) {
                this.read(cx)
            }
        })
        .detach();
        let mut this = Self {
            rows: vec![],
            faces: HashMap::new(),
            state: ListState::new(0, ListAlignment::Top, px(400.)),
            missed_only: false,
            failed: false,
            focus: cx.focus_handle().tab_stop(true).tab_index(0),
            at: None,
            ready: false,
            over: None,
            second: None,
        };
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
        // A locked chat is not even hinted at outside of its own place, as in the search.
        let calls: Vec<CallEntry> = calls.into_iter().filter(|c| !hub.chat(&c.chat).is_some_and(|k| k.locked)).collect();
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
            (self.at, self.over) = (None, None);
        }
        cx.notify();
    }

    /// The call that is going on, one step of the grid high; a click brings its window to the front.
    fn current(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some((who, state)) = call::status(cx) else {
            self.second = None;
            return None;
        };
        self.second = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(500)).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        }));
        let t = cx.look().t.clone();
        Some(
            row()
                .id("current-call")
                .flex_none()
                .h(px(STRIP))
                .mx(px(GUTTER))
                .my(px(GAP))
                .px(px(9.))
                .gap(px(8.))
                .rounded(px(8.))
                .border_1()
                .border_color(gpui::transparent_black())
                .bg(t.fill)
                .text_color(t.accent_text)
                .font_weight(FontWeight::MEDIUM)
                .cursor_pointer()
                .tab_index(0)
                .focus_visible(ring(t.accent_text))
                .hover(|s| s.opacity(0.92))
                .role(Role::Button)
                .aria_label(format!("{who}, {state}. Show the call"))
                .on_click(|_, _, cx| call::raise(cx))
                .child(icon("phone-fill", 16., t.accent_text))
                .child(line(words(format!("{who},"))))
                .child(div().flex_none().font_features(steady()).child(state))
                .into_any_element(),
        )
    }

    fn call_at(&self, i: Option<usize>) -> Option<&CallEntry> {
        match self.rows.get(i?)? {
            Row::Call(c, _) => Some(c),
            Row::Day(_) => None,
        }
    }

    /// The row the keyboard acts on.
    fn marked(&self) -> Option<usize> {
        self.at.or_else(|| step(&self.rows, None, 1).filter(|_| self.ready))
    }

    fn open_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.marked() else { return };
        let Some(place) = self.state.bounds_for_item(row) else { return };
        if let Some(chat) = self.call_at(Some(row)).and_then(|c| cx.hub().read(cx).chat(&c.chat)) {
            self.at = Some(row);
            nav::menu(chat_menu(&chat, cx), beside(place, cx.look()), window, cx)
        }
    }

    fn key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // A button in a row that has the keyboard is pressed by Enter itself.
        if !self.focus.is_focused(window) {
            return;
        }
        match e.keystroke.key.as_str() {
            "down" => self.at = step(&self.rows, self.marked(), 1),
            "up" => self.at = step(&self.rows, self.marked(), -1),
            "enter" => match self.call_at(self.marked()) {
                Some(c) => nav::open_chat(c.chat.clone(), window, cx),
                None => return,
            },
            "menu" => self.open_menu(window, cx),
            "f10" if e.keystroke.modifiers.shift => self.open_menu(window, cx),
            _ => return,
        }
        if let Some(i) = self.at {
            self.state.scroll_to_reveal_item(i)
        }
        cx.stop_propagation();
        cx.notify()
    }

    fn row(&self, i: usize, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let look = cx.look().clone();
        let t = look.t.clone();
        let (call, times) = match self.rows.get(i) {
            Some(Row::Call(c, n)) => (c, *n),
            // The first day is on the line of the filters' next neighbour, as high as one step of the grid.
            Some(Row::Day(day)) => {
                return row().h(px(if i == 0 { BEAT } else { 40. })).px(px(GUTTER)).child(heading(day.clone(), cx)).into_any_element();
            }
            None => return div().into_any_element(),
        };
        let blank = (phone_label(&call.chat), None);
        let (name, face) = self.faces.get(&call.chat).unwrap_or(&blank);
        let hidden = private(name, cx);
        let (glyph, what) = match (call.missed, call.from_me) {
            (true, true) => ("arrow-up-right", "No answer"),
            (true, false) => ("arrow-down-left", "Missed"),
            (false, true) => ("arrow-up-right", "Outgoing"),
            (false, false) => ("arrow-down-left", "Incoming"),
        };
        let bad = call.missed && !call.from_me;
        let ink = if bad { t.danger } else { t.text2 };
        let what = format!("{what} {} call", if call.video { "video" } else { "voice" });
        let chosen = self.marked() == Some(i) && self.focus.contains_focused(window, cx);
        let offers = chosen || self.over == Some(i);
        let when = fmt::time(call.ts, cx.settings().clock_24h);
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
                            .h(px(20.))
                            .gap(px(5.))
                            .text_size(px(14.))
                            .line_height(px(20.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if bad { t.danger } else { t.text })
                            .child(line(shown(name, cx)))
                            .when(times > 1, |el| el.child(div().flex_none().font_weight(FontWeight::NORMAL).child(format!("({times})")))),
                    )
                    .child(
                        row()
                            .h(px(19.))
                            .gap(px(4.))
                            .text_size(px(13.))
                            .line_height(px(19.))
                            .text_color(t.text2)
                            .child(icon(glyph, 14., ink))
                            .child(line(what.clone())),
                    ),
            )
            .map(|el| if offers { el.child(call_back(&call.chat)) } else { el.child(ended(when.clone(), call.video, &t)) });
        let (jid, menu) = (call.chat.clone(), call.chat.clone());
        frame(&look, false, chosen, "call", inner)
            .id(SharedString::from(call.id.clone()))
            .cursor_pointer()
            .role(Role::ListItem)
            .aria_label(format!("{hidden}, {what}, {when}"))
            .when(chosen, |el| el.aria_active_descendant())
            .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                if *over {
                    this.over = Some(i)
                } else if this.over == Some(i) {
                    this.over = None
                }
                cx.notify()
            }))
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

/// The end of a row at rest: the time on the line of the name, and below it what kind of call it was.
fn ended(when: String, video: bool, t: &crate::theme::Tokens) -> gpui::Div {
    col()
        .flex_none()
        .items_end()
        .gap(px(1.))
        // Centred, smaller text stands higher than the name; this puts both on one baseline.
        .child(div().h(px(20.)).line_height(px(20.)).pt(px(1.)).text_size(px(12.)).text_color(t.text3).child(when))
        .child(row().h(px(19.)).child(icon(if video { "video-camera" } else { "phone" }, 16., t.text3)))
}

/// The end of a row in use: buttons to call back, on the line through its middle, with the outer glyph on
/// the gutter.
fn call_back(chat: &str) -> gpui::Div {
    let call = |video: bool| {
        let chat = chat.to_owned();
        move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| call::place(&chat, video, window, cx)
    };
    row()
        .flex_none()
        .gap(px(2.))
        .mr(px(EDGE - GUTTER))
        .child(icon_button("voice-call", "phone", "Voice call").on_click(call(false)))
        .child(icon_button("video-call", "video-camera", "Video call").on_click(call(true)))
}

/// The next call in a direction; days are stepped over.
fn step(rows: &[Row], from: Option<usize>, by: isize) -> Option<usize> {
    let mut i = from.map_or(if by > 0 { 0 } else { rows.len() as isize - 1 }, |i| i as isize + by);
    while let Some(row) = usize::try_from(i).ok().and_then(|i| rows.get(i)) {
        if matches!(row, Row::Call(..)) {
            return Some(i as usize);
        }
        i += by;
    }
    from
}

impl Render for CallsPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let missed = self.missed_only;
        self.ready = self.focus.is_focused(window) && window.last_input_was_keyboard();
        let body = if self.failed {
            nothing("warning-circle", "The call log could not be read", "Close Tern and open it again to try once more.", cx).into_any_element()
        } else if self.rows.is_empty() && missed {
            nothing("phone", "No missed calls", "Calls you did not answer show up here.", cx).into_any_element()
        } else if self.rows.is_empty() {
            nothing("phone", "No calls yet", "Call somebody with the phone button above or in their chat. This list remembers every call.", cx).into_any_element()
        } else {
            div()
                .id("calls")
                .flex_1()
                .min_h_0()
                .w_full()
                .track_focus(&self.focus)
                .role(Role::List)
                .aria_label("Calls")
                .on_key_down(cx.listener(Self::key))
                .child(list(self.state.clone(), cx.processor(|this, i: usize, window, cx| this.row(i, window, cx))).size_full())
                .into_any_element()
        };
        let set = |on: bool| {
            cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, _, cx| {
                this.missed_only = on;
                this.read(cx)
            })
        };
        let (all, only) = (set(false), set(true));
        let new = icon_button("new-call", "phone-plus", "Call somebody")
            .on_bar()
            .on_click(|_, window, cx| dialogs::new_chat(window, cx));
        col()
            .size_full()
            .child(header("Calls", new, cx))
            .child(
                row()
                    .flex_none()
                    .h(px(STRIP))
                    .mb(px(GAP))
                    .gap(px(6.))
                    .px(px(GUTTER))
                    .child(chip("all", "All", !missed, cx).on_click(all))
                    .child(chip("missed", "Missed", missed, cx).on_click(only)),
            )
            .children(self.current(cx))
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

        // The arrows go from call to call and stop at the ends.
        assert_eq!(step(&rows, None, 1), Some(1));
        assert_eq!(step(&rows, Some(2), 1), Some(4));
        assert_eq!(step(&rows, Some(4), -1), Some(2));
        assert_eq!((step(&rows, Some(4), 1), step(&rows, Some(1), -1)), (Some(4), Some(1)));
        assert_eq!(step(&rows, None, -1), Some(4));
        assert_eq!(step(&[], None, 1), None);
    }
}
