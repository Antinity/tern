//! Going to a day: a small calendar that knows on which days something was written in this chat.
//!
//! Opened from the search bar, from the day that floats over the messages, from a day between them, and with a
//! shortcut. It asks the archive only about the month it shows.

use std::sync::Arc;

use chrono::{Datelike, Days, Local, Months, NaiveDate, TimeZone, Weekday};
use gpui::{
    AnyElement, App, AppContext, Bounds, Context, DismissEvent, EventEmitter, FocusHandle, Focusable, FontWeight, InteractiveElement, IntoElement,
    KeyDownEvent, ListOffset, MouseMoveEvent, ParentElement, Pixels, Render, Role, Stateful, StatefulInteractiveElement, Styled, WeakEntity, Window,
    div, point, prelude::FluentBuilder, px, size,
};

use super::{Conversation, Row, same_day};
use crate::hub::ActiveHub;
use crate::model::now;
use crate::store::Store;
use crate::theme::ActiveLook;
use crate::ui::kit::*;
use crate::ui::{fmt, nav};

const CELL: f32 = 36.;
const APART: f32 = 2.;
const PAD: f32 = 12.;
/// Seven days beside each other, and the border.
const WIDE: f32 = 7. * CELL + 6. * APART + 2. * PAD + 2.;

// ---- days ---------------------------------------------------------------------------------------

fn day_of(ts: i64) -> NaiveDate {
    fmt::local(ts).date_naive()
}
/// The first moment of a day; where summer time begins at midnight, that is an hour later.
fn begins(day: NaiveDate) -> i64 {
    let at = |hour| day.and_hms_opt(hour, 0, 0).and_then(|t| Local.from_local_datetime(&t).earliest());
    at(0).or_else(|| at(1)).map_or(0, |t| t.timestamp())
}
fn first_of(day: NaiveDate) -> NaiveDate {
    day.with_day(1).unwrap_or(day)
}
fn after(day: NaiveDate, days: u64) -> NaiveDate {
    day.checked_add_days(Days::new(days)).unwrap_or(day)
}
/// The days of a month, and how many places stay free before the first when weeks begin on `start`.
fn sheet(month: NaiveDate, start: Weekday) -> (usize, Vec<NaiveDate>) {
    let first = first_of(month);
    let blank = first.weekday().days_since(start) as usize;
    (blank, first.iter_days().take_while(|d| d.month() == first.month()).collect())
}

/// What a key does to the day it is on.
fn moved(day: NaiveDate, key: &str, shift: bool) -> Option<NaiveDate> {
    let months = Months::new(if shift { 12 } else { 1 });
    match key {
        "left" => day.pred_opt(),
        "right" => day.succ_opt(),
        "up" => day.checked_sub_days(Days::new(7)),
        "down" => day.checked_add_days(Days::new(7)),
        "pageup" => day.checked_sub_months(months),
        "pagedown" => day.checked_add_months(months),
        _ => None,
    }
}

/// Where a day leads: to its first message, on a day without any to the next one that has some, and after the last
/// one back to that. The id of the message, and its time.
fn target(store: &Store, chat: &str, day: NaiveDate) -> Option<(String, i64)> {
    let first = |ts| store.first_from(chat, ts).ok().flatten();
    first(begins(day)).or_else(|| first(begins(day_of(store.reach(chat).ok()??.1))))
}

// ---- the calendar -------------------------------------------------------------------------------

pub struct Dates {
    chat: WeakEntity<Conversation>,
    jid: String,
    store: Arc<Store>,
    /// The first day with a message, and today.
    from: NaiveDate,
    to: NaiveDate,
    start: Weekday,
    /// The day the keyboard or the pointer is on. Its month is the one that is shown.
    at: NaiveDate,
    /// The month that has been looked through, and which of its days have messages.
    known: NaiveDate,
    filled: Vec<bool>,
    goal: Option<(String, i64)>,
    focus: FocusHandle,
}
impl EventEmitter<DismissEvent> for Dates {}
impl Focusable for Dates {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Dates {
    fn new(chat: WeakEntity<Conversation>, jid: String, day: i64, cx: &mut Context<Self>) -> Self {
        let store = cx.hub().read(cx).store.clone();
        let today = day_of(now());
        let from = store.reach(&jid).ok().flatten().map_or(today, |(first, _)| day_of(first)).min(today);
        let start = crate::platform::week_starts();
        let mut this =
            Self { chat, jid, store, from, to: today, start, at: today, known: NaiveDate::MIN, filled: vec![], goal: None, focus: cx.focus_handle() };
        this.go(day_of(day));
        this
    }

    fn go(&mut self, day: NaiveDate) {
        self.at = day.clamp(self.from, self.to);
        self.goal = target(&self.store, &self.jid, self.at);
        let month = first_of(self.at);
        if self.known != month {
            let days = sheet(month, self.start).1;
            let spans: Vec<_> = days.iter().map(|d| (begins(*d), begins(after(*d, 1)))).collect();
            self.filled = self.store.filled(&self.jid, &spans).unwrap_or_else(|error| {
                log::error!("reading the days of a chat: {error:#}");
                vec![false; days.len()]
            });
            self.known = month;
        }
    }

    fn turn(&mut self, months: i32, cx: &mut Context<Self>) {
        let by = Months::new(months.unsigned_abs());
        let day = if months < 0 { self.at.checked_sub_months(by) } else { self.at.checked_add_months(by) };
        self.go(day.unwrap_or(self.at));
        cx.notify();
    }

    fn choose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, _)) = self.goal.clone() else { return };
        cx.emit(DismissEvent);
        let chat = self.chat.clone();
        window.defer(cx, move |window, cx| {
            chat.update(cx, |c, cx| c.go_to_day(&id, window, cx)).ok();
        });
    }

    /// What choosing this day does, in words.
    fn says(&self) -> (String, bool) {
        match &self.goal {
            Some((_, ts)) if day_of(*ts) == self.at => (self.at.format("%A, %-d %B").to_string(), true),
            Some((_, ts)) => (format!("Nothing here, goes to {}", fmt::date(*ts)), false),
            None => ("No messages in this chat yet".into(), false),
        }
    }

    fn cell(&self, day: NaiveDate, filled: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.look().t.clone();
        let (on, today, ahead) = (day == self.at, day == self.to, day < self.from || day > self.to);
        let ink = match () {
            _ if on => t.accent_text,
            _ if today => t.accent_ink,
            _ if filled => t.text,
            _ => t.text3,
        };
        let said = format!("{}{}", day.format("%A, %-d %B %Y"), if today { ", today" } else { "" });
        let said = match (filled, on) {
            (true, _) => said,
            (_, true) => format!("{said}. {}", self.says().0),
            _ => format!("{said}, no messages"),
        };
        let el = div()
            .id(("day", day.day() as usize))
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .size(px(CELL))
            .rounded(px(CELL / 2.))
            .border_1()
            .border_color(if today && !on { t.accent.opacity(0.55) } else { gpui::transparent_black() })
            .when(on, |el| el.bg(t.fill))
            .text_size(px(13.))
            .font_weight(if filled || today { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
            .text_color(ink)
            .role(Role::Button)
            .aria_label(said)
            .when(on, |el| el.aria_active_descendant())
            .child(day.day().to_string())
            .when(filled, |el| el.child(div().absolute().bottom(px(4.)).size(px(4.)).rounded(px(2.)).bg(if on { t.accent_text } else { t.accent })));
        if ahead {
            return el.opacity(0.4).into_any_element();
        }
        el.cursor_pointer()
            // Only a moving pointer chooses; a month that turns below a resting one must not.
            .on_mouse_move(cx.listener(move |this, _: &MouseMoveEvent, _, cx| {
                if this.at != day {
                    this.go(day);
                    cx.notify()
                }
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.go(day);
                this.choose(window, cx)
            }))
            .into_any_element()
    }
}

impl Render for Dates {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.look().clone();
        let t = look.t.clone();
        let month = first_of(self.at);
        let (blank, days) = sheet(month, self.start);
        let names = (0..7).map(|i| after(self.start_day(), i).format("%a").to_string());
        let filled = self.filled.clone();
        let free = (0..blank).map(|_| div().size(px(CELL)).into_any_element());
        let mut cells = free.chain(days.into_iter().enumerate().map(|(i, day)| self.cell(day, filled.get(i) == Some(&true), cx)));
        // Always six weeks, so that nothing jumps while the months go by.
        let weeks: Vec<_> = (0..6).map(|_| row().h(px(CELL)).gap(px(APART)).children(cells.by_ref().take(7).collect::<Vec<_>>())).collect();
        let (said, there) = self.says();
        surface(&look)
            .id("dates")
            .track_focus(&self.focus)
            .role(Role::Dialog)
            .aria_label("Go to a day")
            .w(px(WIDE))
            .p(px(PAD))
            .gap(px(6.))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                let k = &e.keystroke;
                match k.key.as_str() {
                    // A focused arrow above keeps its own Enter.
                    "enter" | "space" if this.focus.is_focused(window) => this.choose(window, cx),
                    "home" => this.go(this.from),
                    "end" => this.go(this.to),
                    key => match moved(this.at, key, k.modifiers.shift) {
                        Some(day) => this.go(day),
                        None => return,
                    },
                }
                cx.stop_propagation();
                cx.notify()
            }))
            .child(
                row()
                    .h(px(32.))
                    .child(grow().pl(px(9.)).text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).child(month.format("%B %Y").to_string()))
                    .child(
                        icon_button("month-before", "caret-left", "Month before").keys("Page Up").size(32., 16.).disabled(month <= first_of(self.from)).on_click(cx.listener(|this, _, _, cx| this.turn(-1, cx))),
                    )
                    .child(
                        icon_button("month-after", "caret-right", "Month after").keys("Page Down").size(32., 16.).disabled(month >= first_of(self.to)).on_click(cx.listener(|this, _, _, cx| this.turn(1, cx))),
                    ),
            )
            .child(row().gap(px(APART)).children(names.map(|name| div().w(px(CELL)).text_center().text_size(px(11.)).line_height(px(16.)).text_color(t.text3).child(name))))
            .child(col().gap(px(APART)).children(weeks))
            .child(div().h(px(1.)).mt(px(2.)).bg(t.line))
            .child(
                read("says", said.clone())
                    .px(px(4.))
                    .pt(px(2.))
                    .text_center()
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_color(if there { t.text } else { t.text2 })
                    .child(said),
            )
    }
}

impl Dates {
    /// Some day a week begins with.
    fn start_day(&self) -> NaiveDate {
        let monday = NaiveDate::from_isoywd_opt(2026, 1, Weekday::Mon).unwrap_or(self.at);
        after(monday, self.start.num_days_from_monday() as u64)
    }
}

// ---- in the conversation --------------------------------------------------------------------------

impl Conversation {
    /// Opens the calendar beside what was clicked, or over the messages, at a day or at the one that is being read.
    pub fn dates(&mut self, at: Option<Bounds<Pixels>>, day: Option<i64>, window: &mut Window, cx: &mut Context<Self>) {
        let view = self.view();
        let over = || Bounds::new(point(view.center().x - px(WIDE / 2.), view.top()), size(px(WIDE), px(2.)));
        let day = day.or_else(|| self.day_in_sight()).unwrap_or_else(now);
        let (chat, jid) = (cx.weak_entity(), self.jid.clone());
        let dates = cx.new(|cx| Dates::new(chat, jid, day, cx));
        nav::popover(dates, at.unwrap_or_else(over), window, cx);
    }

    /// The day of the uppermost message on screen.
    fn day_in_sight(&self) -> Option<i64> {
        let first = self.glide.borrow().seen(self.view()).start;
        self.rows.iter().skip(first).find_map(|r| self.day_of_row(r))
    }

    pub(super) fn day_of_row(&self, row: &Row) -> Option<i64> {
        match row {
            Row::Day(ts) => Some(*ts),
            Row::Msg { at, .. } | Row::Notice(at) => self.msgs.get(*at).map(|m| m.ts),
            _ => None,
        }
    }

    /// Shows a day from its heading on. `id` is its first message, which lights up.
    fn go_to_day(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.reach_for(id, window, cx) {
            return;
        }
        let Some(row) = self.row_of(id) else { return };
        let ts = self.day_of_row(&self.rows[row]).unwrap_or_default();
        let heading = self.rows[..row].iter().rposition(|r| matches!(r, Row::Day(day) if same_day(*day, ts)));
        self.list.scroll_to(ListOffset { item_ix: heading.unwrap_or(row), offset_in_item: px(0.) });
        self.clear_of_head(window, cx);
        self.light(id, cx);
    }

    /// A day on its chip, which opens the calendar.
    pub(super) fn day_chip(&self, chip: Stateful<gpui::Div>, ts: i64, cx: &mut Context<Self>) -> Stateful<gpui::Div> {
        let t = self.ctx.look.t.clone();
        let (at, track) = anchor();
        let label = format!("{}, go to a day", fmt::day(ts, now()));
        chip.relative()
            .cursor_pointer()
            .border_1()
            .border_color(gpui::transparent_black())
            .hover(move |s| s.text_color(t.text))
            .active(|s| s.opacity(0.8))
            .role(Role::Button)
            .aria_label(label)
            .child(track)
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                if this.chosen.is_none() {
                    this.dates(Some(at.get()), Some(ts), window, cx)
                }
            }))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::store::NewMessage;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn months_begin_below_the_right_weekday() {
        // 1 December 2026 is a Tuesday.
        assert_eq!((sheet(d(2026, 12, 23), Weekday::Mon).0, sheet(d(2026, 12, 23), Weekday::Sun).0, sheet(d(2026, 12, 1), Weekday::Tue).0), (1, 2, 0));
        for (month, days) in [(d(2026, 12, 9), 31), (d(2026, 2, 28), 28), (d(2028, 2, 1), 29)] {
            let all = sheet(month, Weekday::Mon).1;
            assert_eq!((all.len(), all[0].day()), (days, 1));
        }
        for month in 1..=12 {
            for start in [Weekday::Mon, Weekday::Sat, Weekday::Sun] {
                let (blank, days) = sheet(d(2027, month, 5), start);
                assert!(blank < 7 && blank + days.len() <= 42, "six weeks are enough");
            }
        }
    }

    #[test]
    fn keys_go_by_days_weeks_months_and_years() {
        let day = d(2026, 12, 31);
        for (key, shift, to) in [
            ("left", false, d(2026, 12, 30)), ("right", false, d(2027, 1, 1)), ("up", false, d(2026, 12, 24)), ("down", false, d(2027, 1, 7)),
            ("pageup", false, d(2026, 11, 30)), ("pagedown", false, d(2027, 1, 31)), ("pageup", true, d(2025, 12, 31)),
        ] {
            assert_eq!(moved(day, key, shift), Some(to), "{key}");
        }
        assert_eq!((moved(day, "a", false), moved(day, "tab", false)), (None, None));
    }

    #[test]
    fn a_day_is_as_long_as_it_is() {
        for day in d(2026, 1, 1).iter_days().take(730) {
            let hours = (begins(after(day, 1)) - begins(day)) as f64 / 3600.;
            assert!((22.5..=25.5).contains(&hours), "{day}: {hours}");
            assert!(day_of(begins(day)) == day && day_of(begins(after(day, 1)) - 1) == day, "{day}");
        }
    }

    #[test]
    fn days_without_messages_lead_to_the_next_and_the_last_ones_back() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let chat = "2@s.whatsapp.net";
        assert_eq!(target(&store, chat, d(2026, 3, 1)), None);
        for (id, day, hour) in [("a", d(2024, 3, 5), 23), ("b", d(2026, 3, 5), 0), ("c", d(2026, 3, 5), 9), ("d", d(2026, 3, 9), 20), ("e", d(2026, 3, 9), 21)] {
            let ts = begins(day) + hour * 3600;
            store.insert(&NewMessage { id: id.into(), chat: chat.into(), ts, ..Default::default() }, false, false).unwrap();
        }
        let leads = |day| target(&store, chat, day).map(|t| t.0).unwrap();
        assert_eq!((leads(d(2020, 1, 1)), leads(d(2024, 3, 5))), ("a".into(), "a".into()));
        assert_eq!((leads(d(2024, 3, 6)), leads(d(2026, 3, 5)), leads(d(2026, 3, 6))), ("b".into(), "b".into(), "d".into()));
        assert_eq!(leads(d(2026, 12, 23)), "d", "the first of the last day there is");
    }
}
