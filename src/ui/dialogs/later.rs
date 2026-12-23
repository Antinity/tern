//! Choosing a moment: scheduled messages and reminders.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use chrono::{Datelike, Days, Local, TimeZone, Timelike, Weekday};
use gpui::{
    AnyElement, App, AppContext, Context, DismissEvent, Entity, FocusHandle, Focusable, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Render, Role, Styled, StatefulInteractiveElement, Subscription, SystemNotification, Window, div,
    prelude::FluentBuilder, px,
};
use gpui_component::input::{InputEvent, TextareaState};

use super::{area, cancel, caret_to_end, labelled, problem};
use crate::hub::ActiveHub;
use crate::model::*;
use crate::settings::ActiveSettings;
use crate::store::name_mentions;
use crate::ui::chat::composer::text::{outgoing, relink};
use crate::theme::ActiveLook;
use crate::ui::kit::*;
use crate::ui::sidebar::row::{clean, first_name};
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

    /// Later or earlier by some hours or steps of five minutes. The whole moment moves, so that ten to
    /// twelve and a quarter of an hour is tomorrow. It never goes back to before today.
    fn moved(self, hours: i64, fives: i64, now: i64) -> Self {
        let at = self.at(now) + hours * 3600;
        // Steps land on round minutes: 14:52 goes to 14:55, not 14:57.
        let at = match fives {
            0 => at,
            1.. => (at.div_euclid(300) + fives) * 300,
            _ => ((at + 299).div_euclid(300) + fives) * 300,
        };
        if at < stamp(0, 0, 0, now) { self } else { Self::of(at, now) }
    }
}

/// An hour from now, to the nearest minute.
fn in_an_hour(now: i64) -> i64 {
    (now + 3630).div_euclid(60) * 60
}

/// The moments people mean most often.
fn quick(now: i64) -> Vec<(&'static str, i64)> {
    let mut out = vec![("In 1 hour", in_an_hour(now))];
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
    /// `text` may still be changed; people and the answered message stay those of `written`. `online`: whether to
    /// wait for this person to be there, and nothing where that means nothing.
    Send { written: Written, text: Entity<TextareaState>, online: Option<bool> },
    /// `unless`: whether an answer makes it superfluous, and nothing where nobody answers.
    Remind { chat: String, id: String, text: String, unless: Option<bool> },
}

pub struct Later {
    what: What,
    when: Moment,
    /// When the dialog was opened: the quick choices stay what they were then.
    opened: i64,
    /// Something to focus when there is no text to edit.
    focus: FocusHandle,
    error: Option<String>,
    /// Told when the message has been scheduled, so that it leaves the field it was written in.
    then: Option<Box<dyn FnOnce(&mut Window, &mut App)>>,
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
    Moment::of(in_an_hour(now), now)
}

pub fn schedule(written: Written, then: impl FnOnce(&mut Window, &mut App) + 'static, window: &mut Window, cx: &mut App) -> Entity<Later> {
    cx.new(|cx| {
        let text = cx.new(|cx| TextareaState::new(window, cx).placeholder("Message").default_value(written.text.clone()));
        caret_to_end(&text, window, cx);
        let sub = cx.subscribe_in(&text, window, |this: &mut Later, _, e: &InputEvent, window, cx| match e {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter { secondary: true, .. } => this.go(window, cx),
            _ => {}
        });
        let now = now();
        let person = ChatKind::of(&written.chat) == ChatKind::Direct && !cx.hub().read(cx).is_me(&written.chat);
        Later {
            what: What::Send { written, text, online: person.then_some(false) },
            when: first_offer(now),
            opened: now,
            focus: cx.focus_handle(),
            error: None,
            then: Some(Box::new(then)),
            _sub: Some(sub),
        }
    })
}

pub fn remind(chat: String, id: String, _: &mut Window, cx: &mut App) -> Entity<Later> {
    let message = cx.hub().read(cx).store.message(&chat, &id).ok().flatten();
    // The reminder shows this text later, when nobody can look up the numbers in it any more.
    let said = |m: Message| Some(clean(&name_mentions(&m.text, &m.detail.mentions))).filter(|t| !t.trim().is_empty()).unwrap_or_else(|| m.kind.label().to_owned());
    let mine = message.as_ref().is_some_and(|m| m.from_me);
    let text = message.map_or_else(String::new, said);
    let answers = matches!(ChatKind::of(&chat), ChatKind::Direct | ChatKind::Group) && !cx.hub().read(cx).is_me(&chat);
    let now = now();
    cx.new(|cx| Later {
        what: What::Remind { chat, id, text, unless: answers.then_some(mine) },
        when: first_offer(now),
        opened: now,
        focus: cx.focus_handle(),
        error: None,
        then: None,
        _sub: None,
    })
}

struct Waiting {
    id: i64,
    chat: String,
    text: String,
    at: i64,
    /// Not only for its time, but for somebody to be there or not to answer.
    until: bool,
}

/// How many reminders that were not needed are told about.
const SPARED: usize = 3;

/// Whether what is planned in one chat may be told of in another: what is behind the passcode stays there.
fn may_tell(of: &str, here: &str, hub: &crate::hub::Hub) -> bool {
    of == here || hub.chat(of).is_none_or(|c| !c.locked)
}

/// The first name of somebody in a sentence.
fn called(chat: &str, cx: &App) -> String {
    let name = cx.hub().read(cx).name(chat);
    private(first_name(&name), cx)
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
                .map(|s| Waiting { id: s.id, text: named(&s), chat: s.chat, at: s.at, until: s.online })
                .collect(),
            What::Remind { chat, .. } => store
                .reminders()
                .unwrap_or_default()
                .into_iter()
                .filter(|r| may_tell(&r.chat, chat, hub))
                .map(|r| Waiting { id: r.id, chat: r.chat, text: r.text, at: r.at, until: r.unless })
                .collect(),
        }
    }

    /// Takes one from the list at once; the indicator can put it back.
    fn remove(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        type Back = Box<dyn Fn() -> anyhow::Result<()>>;
        let store = cx.hub().read(cx).store.clone();
        let (gone, said): (anyhow::Result<Option<Back>>, _) = match self.what {
            What::Send { .. } => {
                let row = store.scheduled().unwrap_or_default().into_iter().find(|s| s.id == id);
                // It may have been sent a moment ago, and then there is nothing to put back.
                let gone = store.take_scheduled(id).map(|there| {
                    let store = store.clone();
                    let again = move |s: &Scheduled| {
                        let quote = s.quote.as_deref();
                        if s.online { store.schedule_online(&s.chat, &s.text, &s.mentions, quote, s.at) } else { store.schedule(&s.chat, &s.text, &s.mentions, quote, s.at) }
                    };
                    row.filter(|_| there).map(|s| Box::new(move || again(&s)) as Back)
                });
                (gone, "Scheduled message deleted")
            }
            What::Remind { .. } => {
                let row = store.reminders().unwrap_or_default().into_iter().find(|r| r.id == id);
                let gone = store.remove_reminder(id).map(|()| {
                    let store = store.clone();
                    row.map(|r| Box::new(move || store.remind(&r.chat, &r.message, &r.text, r.at, r.unless)) as Back)
                });
                (gone, "Reminder deleted")
            }
        };
        self.error = gone.as_ref().err().map(|e| format!("This could not be deleted: {e}"));
        if let Ok(Some(back)) = gone {
            let dialog = cx.weak_entity();
            let undo = move |window: &mut Window, cx: &mut App| {
                if let Err(e) = back() {
                    nav::toast(nav::Toast::error(format!("This could not be put back: {e}")), window, cx)
                }
                dialog.update(cx, |_, cx| cx.notify()).ok();
            };
            nav::toast(nav::Toast::new(said).icon("trash").lasts(Duration::from_secs(8)).action("Undo", undo), window, cx);
        }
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
        let when = fmt::ahead(at, now, cx.settings().clock_24h);
        let store = cx.hub().read(cx).store.clone();
        let (done, said) = match &self.what {
            What::Send { written, text, online } => {
                let text = text.read(cx).value();
                let (text, mentions) = outgoing(&text, &relink(&text, &written.people));
                let quote = written.quote.as_deref();
                if *online == Some(true) {
                    let said = format!("Will be sent when {} is online, at the latest {when}", called(&written.chat, cx));
                    (store.schedule_online(&written.chat, &text, &mentions, quote, at), said)
                } else {
                    (store.schedule(&written.chat, &text, &mentions, quote, at), format!("Will be sent {when}"))
                }
            }
            What::Remind { chat, id, text, unless } => {
                let unless = *unless == Some(true);
                (store.remind(chat, id, text, at, unless), format!("You will be reminded {when}{}", if unless { ", unless somebody answers" } else { "" }))
            }
        };
        match done {
            Ok(()) => {
                nav::toast(nav::Toast::new(said).icon("clock"), window, cx);
                if let Some(then) = self.then.take() {
                    window.defer(cx, then);
                }
                cx.emit(DismissEvent)
            }
            Err(e) => {
                self.error = Some(format!("This could not be saved: {e}"));
                cx.notify()
            }
        }
    }

    /// Chooses between a time and the moment the person is there, which is worth waiting for until tomorrow.
    fn await_them(&mut self, on: bool, cx: &mut Context<Self>) {
        if let What::Send { online: Some(online), .. } = &mut self.what
            && *online != on
        {
            *online = on;
            let now = now();
            self.when = if on { Moment::of(now + 86_400, now) } else { first_offer(now) };
            cx.notify();
        }
    }

    /// How well waiting for this person can work.
    fn about_them(chat: &str, cx: &App) -> String {
        let name = called(chat, cx);
        match cx.hub().read(cx).presence.get(chat) {
            Some(Presence::Online) => format!("{name} is online now, so it leaves at once."),
            Some(Presence::Hidden) => format!("{name} does not show being online. Tern only notices when {name} writes or reads something, and otherwise sends it at this time."),
            _ if !cx.settings().appear_online => {
                format!("While you do not appear online yourself, WhatsApp hardly says who is. It leaves when {name} writes or reads something, at the latest at this time.")
            }
            _ => format!("Leaves as soon as {name} is seen online, writes or reads something. Tern only learns that of people who show it, and best while its window is in front."),
        }
    }

    fn shift(&mut self, hours: i64, fives: i64, cx: &mut Context<Self>) {
        self.when = self.when.moved(hours, fives, now());
        cx.notify();
    }

    /// The next seven days in one row: what they are called, and which day of the month.
    fn days(&self, now: i64, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.look().t.clone();
        row()
            .gap(px(4.))
            .children((0..7u64).map(|d| {
                let date = fmt::local(stamp(d, 12, 0, now));
                let (on, hover, ring) = (self.when.day == d, t.press, t.accent);
                let name = if d == 0 { "Today".to_owned() } else { date.format("%a").to_string() };
                col()
                    .id(("day", d))
                    .flex_1()
                    .h(px(48.))
                    .items_center()
                    .justify_center()
                    .rounded(px(10.))
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .bg(if on { t.accent.opacity(0.16) } else { t.field })
                    .text_color(if on { t.accent_ink } else { t.text })
                    .cursor_pointer()
                    .tab_index(0)
                    .focus_visible(move |s| s.border_color(ring))
                    .when(!on, |el| el.hover(move |s| s.bg(hover)))
                    .role(Role::RadioButton)
                    .aria_selected(on)
                    .aria_label(date.format("%A, %-d %B").to_string())
                    .child(div().text_size(px(11.)).line_height(px(15.)).text_color(if on { t.accent_ink } else { t.text2 }).child(name))
                    .child(div().text_size(px(15.)).line_height(px(20.)).font_weight(FontWeight::SEMIBOLD).child(date.format("%-d").to_string()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.when.day = d;
                        cx.notify()
                    }))
            }))
            .into_any_element()
    }

    fn stepper(&self, id: &'static str, label: &'static str, text: String, step: (i64, i64), cx: &mut Context<Self>) -> AnyElement {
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
        let view = cx.entity();
        let online = if let What::Send { online, .. } = &self.what { *online } else { None };
        let top = match &self.what {
            What::Send { text, written, .. } => col()
                .gap(px(12.))
                .child(area(text, 92., "Message", cx))
                .when_some(online, |el, on| {
                    let view = view.clone();
                    el.child(segmented("way", ["At a time", "When they are online"], on as usize, move |i, _, cx| view.update(cx, |this, cx| this.await_them(i == 1, cx))))
                        .when(on, |el| el.child(hint(Self::about_them(&written.chat, cx), cx).mt(px(-4.))))
                })
                .into_any_element(),
            What::Remind { text, .. } => row()
                .gap(px(10.))
                .p(px(10.))
                .rounded(px(8.))
                .bg(t.field)
                .child(icon("alarm", 18., t.accent_ink))
                .child(grow().max_h(px(54.)).overflow_hidden().text_size(px(13.)).line_height(px(18.)).child(shown(text, cx)))
                .into_any_element(),
        };
        let quick: Vec<_> = quick(self.opened)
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
        let days = self.days(now, cx);
        let waiting = self.waiting(cx);
        let title = if sending { "Schedule" } else { "Remind me" };
        let ready = self.ready(now, cx);
        let unless = match &self.what {
            What::Remind { chat, unless: Some(on), .. } => Some((*on, ChatKind::of(chat) == ChatKind::Group, called(chat, cx))),
            _ => None,
        };
        let unless = unless.map(|(on, group, name)| {
            let (label, about) = if group {
                ("Not if somebody answers", "An answer to this message, or one that names you, takes the reminder away".to_owned())
            } else {
                ("Not if there is an answer", format!("Goes away by itself when {name} writes back or reacts"))
            };
            let change = move |on: bool, _: &mut Window, cx: &mut App| {
                view.update(cx, |this, cx| {
                    if let What::Remind { unless, .. } = &mut this.what {
                        *unless = Some(on);
                        cx.notify()
                    }
                })
            };
            row().mt(px(4.)).gap(px(12.)).child(grow().child(div().text_size(px(13.)).line_height(px(18.)).child(label)).child(hint(about, cx))).child(switch("unless", label, on, change))
        });
        let mut spared = vec![];
        if let What::Remind { chat, .. } = &self.what {
            let hub = cx.hub();
            let hub = hub.read(cx);
            spared = hub.store.spared().unwrap_or_default();
            spared.retain(|r| may_tell(&r.chat, chat, hub));
        }
        let spared = (!spared.is_empty()).then(|| {
            col().gap(px(4.)).mt(px(6.)).child(heading("Not needed any more", cx).line_height(px(16.))).children(spared.into_iter().take(SPARED).enumerate().map(|(i, r)| {
                let when = fmt::moment(r.at, now, h24).replacen("Today", "today", 1).replacen("Yesterday", "yesterday", 1);
                let who = if ChatKind::of(&r.chat) == ChatKind::Group { format!("Answered in {}", called(&r.chat, cx)) } else { format!("{} answered", called(&r.chat, cx)) };
                let text = private(&r.text.replace('\n', " "), cx);
                let line = hint(format!("{who} {when}: {text}"), cx).overflow_hidden().whitespace_nowrap().text_ellipsis();
                row().id(("spared", i)).tooltip(tip(text, None)).gap(px(6.)).child(icon("check", 13., t.text3)).child(grow().child(line))
            }))
        });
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
                    let about = match (sending, w.until) {
                        (true, false) => when,
                        (true, true) => format!("When {} is online, at the latest {when}", private(first_name(&name), cx)),
                        (false, until) => format!("{}, {when}{}", private(&name, cx), if until { ", unless somebody answers" } else { "" }),
                    };
                    let text = private(&w.text, cx);
                    row()
                        .id(("waiting", id as u64))
                        // One line is shown here, and all of it to whoever rests on it.
                        .tooltip(tip(text.clone(), None))
                        .gap(px(8.))
                        .pl(px(9.))
                        .pr(px(3.))
                        .py(px(5.))
                        .rounded(px(10.))
                        .border_1()
                        .border_color(t.line)
                        .child(
                            grow()
                                .child(div().text_size(px(13.)).line_height(px(18.)).overflow_hidden().whitespace_nowrap().text_ellipsis().child(words(text.replace('\n', " "))))
                                .child(hint(about, cx)),
                        )
                        .child(icon_button(("drop", id as u64), "trash", "Delete").size(28., 16.).on_click(cx.listener(move |this, _, window, cx| this.remove(id, window, cx))))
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
                    .child(labelled(if online == Some(true) { "At the latest" } else { "Day and time" }, days, cx).mt(px(4.)))
                    .child(clock)
                    .when_some(unless, |d, u| d.child(u))
                    .when_some(self.error.clone(), |d, e| d.child(problem(e, cx)))
                    .when_some(listed, |d, l| d.child(l))
                    .when_some(spared, |d, s| d.child(s))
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

/// Whether a reminder that an answer makes superfluous may be shown, which has been due for `waited`. After a night
/// the answer may be among the messages that are only just coming in; without a connection none will.
fn is_certain(waited: Duration, online: bool) -> bool {
    waited >= LOOK_EVERY * if online { 2 } else { 8 }
}

/// Watches the clock for reminders for as long as the window lives. Ones that came due while Tern was
/// closed are shown at once.
pub fn install_reminders(window: &mut Window, cx: &mut App) {
    window
        .spawn(cx, async move |cx| {
            // Since when each of the reminders that may be superfluous is known to be due.
            let mut since = HashMap::new();
            loop {
                if cx.update(|window, cx| fire_due(&mut since, window, cx)).is_err() {
                    break;
                }
                cx.background_executor().timer(LOOK_EVERY).await;
            }
        })
        .detach();
}

fn fire_due(since: &mut HashMap<i64, Instant>, window: &mut Window, cx: &mut App) {
    let (store, online) = {
        let hub = cx.hub();
        let h = hub.read(cx);
        (h.store.clone(), h.is_online())
    };
    let now = now();
    let mut due = match store.reminders() {
        Ok(list) => list,
        Err(error) => return log::error!("reading reminders: {error:#}"),
    };
    due.retain(|r| r.at <= now);
    since.retain(|id, _| due.iter().any(|r| r.id == *id));
    due.retain(|r| !r.unless || is_certain(since.entry(r.id).or_insert_with(Instant::now).elapsed(), online));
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
        let hidden = locked || cx.settings().discreet;
        let short: String = r.text.replace('\n', " ").chars().take(90).collect();
        let (title, body) = if crate::notify::hides(&r.chat, cx) {
            ("Reminder".to_owned(), "About a message".to_owned())
        } else {
            (format!("{}: {name}", if r.unless { "No answer yet" } else { "Reminder" }), short.clone())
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
    fn steps_carry_over_the_hour_and_the_day() {
        let now = at(23, 14, 20);
        let from = |d, h, m| Moment { day: d, hour: h, minute: m };
        assert_eq!(from(0, 14, 52).moved(0, 1, now), from(0, 14, 55));
        assert_eq!(from(0, 14, 52).moved(0, -1, now), from(0, 14, 50));
        assert_eq!(from(0, 14, 55).moved(0, 1, now), from(0, 15, 0));
        assert_eq!(from(0, 15, 0).moved(0, -1, now), from(0, 14, 55));
        assert_eq!(from(0, 23, 55).moved(0, 1, now), from(1, 0, 0));
        assert_eq!(from(0, 23, 30).moved(1, 0, now), from(1, 0, 30));
        assert_eq!(from(1, 0, 10).moved(-1, 0, now), from(0, 23, 10));
        // Not to yesterday, which could only be a mistake.
        assert_eq!(from(0, 0, 0).moved(0, -1, now), from(0, 0, 0));
    }

    #[test]
    fn an_answer_that_is_on_its_way_is_waited_for() {
        let after = |seconds| Duration::from_secs(seconds);
        assert!(!is_certain(after(0), true) && !is_certain(after(29), true) && is_certain(after(30), true));
        assert!(!is_certain(after(60), false) && is_certain(after(120), false));
    }

    #[test]
    fn an_hour_from_now_is_to_the_nearest_minute() {
        for seconds in 0..60 {
            let left = in_an_hour(at(23, 14, 20) + seconds) - (at(23, 14, 20) + seconds);
            assert!((3570..=3630).contains(&left), "{seconds}: {left}");
        }
    }

    #[test]
    fn a_moment_survives_the_round_trip() {
        let now = at(23, 22, 30);
        let m = Moment::of(now + 7200, now);
        assert_eq!(m, Moment { day: 1, hour: 0, minute: 30 });
        assert_eq!(m.at(now), now + 7200);
    }
}
