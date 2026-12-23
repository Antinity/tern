//! Choosing a moment: scheduled messages and reminders.

use std::time::Duration;

use chrono::{Datelike, Days, Local, TimeZone, Timelike, Weekday};
use gpui::{
    AnyElement, App, AppContext, Context, DismissEvent, Entity, FocusHandle, Focusable, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Render, Styled, StatefulInteractiveElement, Subscription, SystemNotification, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::input::{InputEvent, TextareaState};

use super::{area, cancel, problem};
use crate::hub::ActiveHub;
use crate::model::*;
use crate::settings::ActiveSettings;
use crate::store::name_mentions;
use crate::ui::chat::composer::text::{outgoing, relink};
use crate::theme::ActiveLook;
use crate::ui::kit::*;
use crate::ui::{fmt, nav};

// ---- a moment -----------------------------------------------------------------------------------

/// A day from today, and a time on the clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Moment {
    day: u64,
    hour: u32,
    minute: u32,
}

/// `day` days after the day of `now`, at that time; a time skipped by summer time moves an hour on.
fn stamp(day: u64, hour: u32, minute: u32, now: i64) -> i64 {
    let date = fmt::local(now).date_naive().checked_add_days(Days::new(day));
    let at = |h: u32| date.and_then(|d| d.and_hms_opt(h, minute, 0)).and_then(|t| Local.from_local_datetime(&t).earliest());
    at(hour).or_else(|| at(hour + 1)).map_or(now, |t| t.timestamp())
}

impl Moment {
    fn of(ts: i64, now: i64) -> Self {
        let t = fmt::local(ts);
        let day = (t.date_naive() - fmt::local(now).date_naive()).num_days().max(0) as u64;
        Self { day, hour: t.hour(), minute: t.minute() }
    }
    fn at(self, now: i64) -> i64 {
        stamp(self.day, self.hour, self.minute, now)
    }
}

/// The moments people mean most often.
fn quick(now: i64) -> Vec<(&'static str, i64)> {
    let mut out = vec![("In 1 hour", now + 3600)];
    let evening = stamp(0, 19, 0, now);
    if evening > now + 1800 {
        out.push(("This evening", evening));
    }
    out.push(("Tomorrow morning", stamp(1, 9, 0, now)));
    let to_monday = 7 - fmt::local(now).weekday().num_days_from_monday() as u64;
    // On a Sunday, Monday is tomorrow and already offered.
    if fmt::local(now).weekday() != Weekday::Sun {
        out.push(("Monday", stamp(to_monday, 9, 0, now)));
    }
    out
}

// ---- the dialog ---------------------------------------------------------------------------------

enum What {
    /// `text` may still be changed; people and the answered message stay those of `written`.
    Send { written: Written, text: Entity<TextareaState> },
    Remind { chat: String, id: String, text: String },
}

pub struct Later {
    what: What,
    when: Moment,
    /// Something to focus when there is no text to edit.
    focus: FocusHandle,
    error: Option<String>,
    _sub: Option<Subscription>,
}
impl gpui::EventEmitter<DismissEvent> for Later {}
impl Focusable for Later {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.what {
            What::Send { text, .. } => text.focus_handle(cx),
            What::Remind { .. } => self.focus.clone(),
        }
    }
}

fn first_offer(now: i64) -> Moment {
    Moment::of(now + 3600, now)
}

pub fn schedule(written: Written, window: &mut Window, cx: &mut App) -> Entity<Later> {
    cx.new(|cx| {
        let text = cx.new(|cx| TextareaState::new(window, cx).placeholder("Message").default_value(written.text.clone()));
        let sub = cx.subscribe_in(&text, window, |this: &mut Later, _, e: &InputEvent, window, cx| match e {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter { secondary: true, .. } => this.go(window, cx),
            _ => {}
        });
        Later { what: What::Send { written, text }, when: first_offer(now()), focus: cx.focus_handle(), error: None, _sub: Some(sub) }
    })
}

pub fn remind(chat: String, id: String, _: &mut Window, cx: &mut App) -> Entity<Later> {
    let message = cx.hub().read(cx).store.message(&chat, &id).ok().flatten();
    let text = message.map_or_else(String::new, |m| if m.text.is_empty() { m.kind.label().to_owned() } else { m.text });
    cx.new(|cx| Later { what: What::Remind { chat, id, text }, when: first_offer(now()), focus: cx.focus_handle(), error: None, _sub: None })
}

struct Waiting {
    id: i64,
    chat: String,
    text: String,
    at: i64,
}

impl Later {
    fn waiting(&self, cx: &App) -> Vec<Waiting> {
        let hub = cx.hub();
        let hub = hub.read(cx);
        let store = hub.store.clone();
        let named = |s: &Scheduled| {
            let people: Vec<_> = s.mentions.iter().map(|jid| (user_of(jid).to_owned(), hub.name(jid))).collect();
            name_mentions(&s.text, &people)
        };
        match &self.what {
            What::Send { written, .. } => store
                .scheduled()
                .unwrap_or_default()
                .into_iter()
                .filter(|s| s.chat == written.chat)
                .map(|s| Waiting { id: s.id, text: named(&s), chat: s.chat, at: s.at })
                .collect(),
            What::Remind { .. } => store
                .reminders()
                .unwrap_or_default()
                .into_iter()
                .map(|r| Waiting { id: r.id, chat: r.chat, text: r.text, at: r.at })
                .collect(),
        }
    }

    fn remove(&mut self, id: i64, cx: &mut Context<Self>) {
        let store = cx.hub().read(cx).store.clone();
        let done = match self.what {
            What::Send { .. } => store.take_scheduled(id).map(|_| ()),
            What::Remind { .. } => store.remove_reminder(id),
        };
        self.error = done.err().map(|e| format!("This could not be deleted: {e}"));
        cx.notify();
    }

    fn ready(&self, now: i64, cx: &App) -> bool {
        self.when.at(now) > now
            && match &self.what {
                What::Send { text, .. } => !text.read(cx).value().trim().is_empty(),
                What::Remind { .. } => true,
            }
    }

    fn go(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = now();
        if !self.ready(now, cx) {
            return;
        }
        let at = self.when.at(now);
        let store = cx.hub().read(cx).store.clone();
        let (done, said) = match &self.what {
            What::Send { written, text } => {
                let text = text.read(cx).value();
                let (text, mentions) = outgoing(&text, &relink(&text, &written.people));
                (store.schedule(&written.chat, &text, &mentions, written.quote.as_deref(), at), "Will be sent")
            }
            What::Remind { chat, id, text } => (store.remind(chat, id, text, at), "You will be reminded"),
        };
        match done {
            Ok(()) => {
                let when = fmt::ahead(at, now, cx.settings().clock_24h);
                nav::toast(nav::Toast::new(format!("{said} {when}")).icon("clock"), window, cx);
                cx.emit(DismissEvent)
            }
            Err(e) => {
                self.error = Some(format!("This could not be saved: {e}"));
                cx.notify()
            }
        }
    }

    fn shift(&mut self, hours: i32, minutes: i32, cx: &mut Context<Self>) {
        self.when.hour = (self.when.hour as i32 + hours).rem_euclid(24) as u32;
        // Steps land on round minutes: 14:52 goes to 14:55, not 14:57.
        if minutes != 0 {
            let m = self.when.minute as i32;
            let next = if minutes > 0 { (m / 5 + 1) * 5 } else { (m + 4) / 5 * 5 - 5 };
            self.when.minute = next.rem_euclid(60) as u32;
        }
        cx.notify();
    }

    fn stepper(&self, id: &'static str, label: &'static str, text: String, step: (i32, i32), cx: &mut Context<Self>) -> AnyElement {
        let t = cx.look().t.clone();
        let (h, m) = step;
        row()
            .h(px(STRIP))
            .px(px(2.))
            .gap(px(2.))
            .rounded(px(8.))
            .bg(t.field)
            .child(icon_button((id, 0usize), "minus-bold", format!("{label} earlier")).size(28., 12.).on_click(cx.listener(move |this, _, _, cx| this.shift(-h, -m, cx))))
            .child(div().w(px(46.)).text_center().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(text))
            .child(icon_button((id, 1usize), "plus-bold", format!("{label} later")).size(28., 12.).on_click(cx.listener(move |this, _, _, cx| this.shift(h, m, cx))))
            .into_any_element()
    }
}

impl Render for Later {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.look().t.clone();
        let now = now();
        let h24 = cx.settings().clock_24h;
        let at = self.when.at(now);
        let sending = matches!(self.what, What::Send { .. });
        let top = match &self.what {
            What::Send { text, .. } => area(text, 92., "Message", cx).into_any_element(),
            What::Remind { text, .. } => row()
                .gap(px(10.))
                .p(px(10.))
                .rounded(px(8.))
                .bg(t.field)
                .child(icon("alarm", 18., t.accent_ink))
                .child(grow().max_h(px(54.)).overflow_hidden().text_size(px(13.)).line_height(px(18.)).child(shown(text, cx)))
                .into_any_element(),
        };
        let chosen_day = self.when.day;
        let days = (0..7u64).map(|d| {
            let label = match d {
                0 => "Today".to_owned(),
                1 => "Tomorrow".to_owned(),
                _ => fmt::local(stamp(d, 12, 0, now)).format("%a %-d").to_string(),
            };
            chip(("day", d), label, chosen_day == d, cx).px(px(10.)).on_click(cx.listener(move |this, _, _, cx| {
                this.when.day = d;
                cx.notify()
            }))
        });
        let days: Vec<_> = days.collect();
        let quick: Vec<_> = quick(now)
            .into_iter()
            .enumerate()
            .map(|(i, (label, ts))| {
                let m = Moment::of(ts, now);
                chip(("quick", i), label, self.when == m, cx).on_click(cx.listener(move |this, _, _, cx| {
                    this.when = m;
                    cx.notify()
                }))
            })
            .collect();
        let hour = if h24 { format!("{:02}", self.when.hour) } else { format!("{} {}", (self.when.hour + 11) % 12 + 1, if self.when.hour < 12 { "AM" } else { "PM" }) };
        let clock = row()
            .gap(px(8.))
            .child(self.stepper("hour", "Hour", hour, (1, 0), cx))
            .child(div().font_weight(FontWeight::BOLD).text_color(t.text3).child(":"))
            .child(self.stepper("minute", "Minute", format!("{:02}", self.when.minute), (0, 1), cx))
            .child(grow().text_right().child(if at > now {
                hint(fmt::ahead(at, now, h24), cx)
            } else {
                hint("This time has passed", cx).text_color(t.danger)
            }));
        let waiting = self.waiting(cx);
        let title = if sending { "Schedule message" } else { "Remind me" };
        let ready = self.ready(now, cx);
        let listed = (!waiting.is_empty()).then(|| {
            let hub = cx.hub();
            col()
                .gap(px(6.))
                .mt(px(6.))
                .child(heading(if sending { "Already scheduled here" } else { "Other reminders" }, cx))
                .children(waiting.into_iter().map(|w| {
                    let id = w.id;
                    let name = hub.read(cx).name(&w.chat);
                    let when = fmt::ahead(w.at, now, h24);
                    let about = if sending { when } else { format!("{}, {when}", private(&name, cx)) };
                    row()
                        .gap(px(8.))
                        .pl(px(9.))
                        .pr(px(3.))
                        .py(px(5.))
                        .rounded(px(10.))
                        .border_1()
                        .border_color(t.line)
                        .child(
                            grow()
                                .child(div().text_size(px(13.)).line_height(px(18.)).overflow_hidden().whitespace_nowrap().text_ellipsis().child(shown(&w.text.replace('\n', " "), cx)))
                                .child(hint(about, cx)),
                        )
                        .child(icon_button(("drop", id as u64), "trash", "Delete").size(28., 16.).on_click(cx.listener(move |this, _, _, cx| this.remove(id, cx))))
                }))
        });
        div()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, e: &gpui::KeyDownEvent, window, cx| {
                // A focused button keeps its own Enter.
                if e.keystroke.key == "enter" && this.focus.is_focused(window) {
                    this.go(window, cx)
                }
            }))
            .child(
                dialog(title, 460., cx)
                    .child(top)
                    .child(row().flex_wrap().gap(px(6.)).children(quick))
                    .child(heading("Day and time", cx).mt(px(4.)))
                    .child(row().flex_wrap().gap(px(6.)).children(days))
                    .child(clock)
                    .when_some(self.error.clone(), |d, e| d.child(problem(e, cx)))
                    .when_some(listed, |d, l| d.child(l))
                    .action(cancel(cx))
                    .action(
                        button("go", if sending { "Schedule" } else { "Remind me" })
                            .primary()
                            .disabled(!ready)
                            .on_click(cx.listener(|this, _, window, cx| this.go(window, cx))),
                    ),
            )
    }
}

// ---- when the moment comes ------------------------------------------------------------------------

const LOOK_EVERY: Duration = Duration::from_secs(15);

/// Watches the clock for reminders for as long as the window lives. Ones that came due while Tern was
/// closed are shown at once.
pub fn install_reminders(window: &mut Window, cx: &mut App) {
    window
        .spawn(cx, async move |cx| {
            loop {
                if cx.update(|window, cx| fire_due(window, cx)).is_err() {
                    break;
                }
                cx.background_executor().timer(LOOK_EVERY).await;
            }
        })
        .detach();
}

fn fire_due(window: &mut Window, cx: &mut App) {
    let store = cx.hub().read(cx).store.clone();
    let now = now();
    let due = match store.reminders() {
        Ok(list) => list.into_iter().filter(|r| r.at <= now),
        Err(error) => return log::error!("reading reminders: {error:#}"),
    };
    for r in due {
        // Deleted first: a reminder that cannot be deleted would come back every fifteen seconds.
        if let Err(error) = store.remove_reminder(r.id) {
            log::error!("finishing a reminder: {error:#}");
            continue;
        }
        let hub = cx.hub();
        let (name, locked) = {
            let h = hub.read(cx);
            (h.name(&r.chat), h.chat(&r.chat).is_some_and(|c| c.locked))
        };
        let s = cx.settings();
        let hidden = locked || s.discreet;
        let short: String = r.text.replace('\n', " ").chars().take(90).collect();
        let (title, body) = if hidden || !s.notify_preview {
            ("Reminder".to_owned(), "About a message".to_owned())
        } else {
            (format!("Reminder: {name}"), short.clone())
        };
        // Same tag as a message notification, so a click opens the message.
        let tag = format!("{}\n{}", r.chat, r.message);
        cx.show_system_notification(SystemNotification { tag: tag.into(), title: title.into(), body: body.into(), actions: vec![] });
        let text = if hidden { "Reminder about a message".to_owned() } else { format!("{name}: {short}") };
        let (chat, id) = (r.chat, r.message);
        let toast = nav::Toast::new(text)
            .icon("alarm")
            .lasts(Duration::from_secs(20))
            .action("Show", move |window, cx| nav::open_message(chat.clone(), id.clone(), window, cx));
        nav::toast(toast, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(d: u32, h: u32, m: u32) -> i64 {
        Local.with_ymd_and_hms(2026, 12, d, h, m, 0).earliest().map_or(0, |t| t.timestamp())
    }

    #[test]
    fn quick_choices_depend_on_the_day() {
        // A Wednesday at noon.
        let names = |now| quick(now).into_iter().map(|q| q.0).collect::<Vec<_>>();
        assert_eq!(names(at(23, 12, 0)), ["In 1 hour", "This evening", "Tomorrow morning", "Monday"]);
        assert_eq!(names(at(23, 21, 0)), ["In 1 hour", "Tomorrow morning", "Monday"]);
        assert_eq!(names(at(27, 12, 0)), ["In 1 hour", "This evening", "Tomorrow morning"]);
        assert_eq!(quick(at(23, 12, 0))[3].1, at(28, 9, 0));
        assert_eq!(quick(at(21, 12, 0))[3].1, at(28, 9, 0), "a Monday offers the next one");
        assert!(quick(at(23, 23, 50)).iter().all(|q| q.1 > at(23, 23, 50)));
    }

    #[test]
    fn a_moment_survives_the_round_trip() {
        let now = at(23, 22, 30);
        let m = Moment::of(now + 7200, now);
        assert_eq!(m, Moment { day: 1, hour: 0, minute: 30 });
        assert_eq!(m.at(now), now + 7200);
    }
}
