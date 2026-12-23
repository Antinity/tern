//! Things made in a dialog and sent: polls, places and status updates.

use gpui::{
    App, AppContext, Context, DismissEvent, Entity, FontWeight, IntoElement, ParentElement, Render, Styled, Subscription, Window, div,
    prelude::FluentBuilder, px,
};
use gpui_component::input::{InputEvent, InputState, TextareaState};

use super::{area, cancel, dialog_view, labelled, problem};
use crate::hub::ActiveHub;
use crate::theme::ActiveLook;
use crate::ui::kit::*;
use crate::ui::nav;
use crate::wa::Command;

// ---- polls --------------------------------------------------------------------------------------

const MOST_OPTIONS: usize = 12;

pub struct Poll {
    chat: String,
    question: Entity<InputState>,
    options: Vec<Entity<InputState>>,
    multiple: bool,
    subs: Vec<Subscription>,
}
dialog_view!(Poll, question);

pub fn poll(chat: String, window: &mut Window, cx: &mut App) -> Entity<Poll> {
    cx.new(|cx| {
        let question = cx.new(|cx| InputState::new(window, cx).placeholder("Ask something"));
        let sub = cx.subscribe_in(&question, window, |this: &mut Poll, _, e: &InputEvent, window, cx| match e {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter { .. } => this.enter(None, window, cx),
            _ => {}
        });
        let mut this = Poll { chat, question, options: vec![], multiple: true, subs: vec![sub] };
        for _ in 0..3 {
            this.add(window, cx);
        }
        this
    })
}

/// The answers worth sending, or what is wrong with them.
fn answers(raw: &[String]) -> Result<Vec<String>, &'static str> {
    let list: Vec<String> = raw.iter().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect();
    let mut seen = std::collections::HashSet::new();
    if !list.iter().all(|o| seen.insert(o.to_lowercase())) {
        return Err("Two options are the same.");
    }
    Ok(list)
}

impl Poll {
    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.options.len();
        let option = cx.new(|cx| InputState::new(window, cx).placeholder(format!("Option {}", n + 1)));
        self.subs.push(cx.subscribe_in(&option, window, move |this, _, e: &InputEvent, window, cx| match e {
            InputEvent::Change => {
                // There is always one empty line to type the next option in.
                let full = this.options.last().is_some_and(|o| !o.read(cx).value().is_empty());
                if full && this.options.len() < MOST_OPTIONS {
                    this.add(window, cx)
                }
                cx.notify()
            }
            InputEvent::PressEnter { secondary: true, .. } => this.send(cx),
            InputEvent::PressEnter { .. } => this.enter(Some(n), window, cx),
            _ => {}
        }));
        self.options.push(option);
    }

    fn values(&self, cx: &App) -> Vec<String> {
        self.options.iter().map(|o| o.read(cx).value().to_string()).collect()
    }

    /// Enter goes to the next empty line, and sends from the last one.
    fn enter(&mut self, from: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let here_is_empty = from.and_then(|i| self.options.get(i)).is_some_and(|o| o.read(cx).value().is_empty());
        let next = self.options.iter().find(|o| o.read(cx).value().is_empty()).cloned();
        match next {
            Some(next) if !here_is_empty => next.update(cx, |n, cx| n.focus(window, cx)),
            _ => self.send(cx),
        }
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        let question = self.question.read(cx).value().trim().to_owned();
        let Ok(options) = answers(&self.values(cx)) else { return };
        if question.is_empty() || options.len() < 2 {
            return;
        }
        cx.hub().read(cx).send(Command::SendPoll { chat: self.chat.clone(), question, options, multiple: self.multiple });
        cx.emit(DismissEvent)
    }
}

impl Render for Poll {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let answers = answers(&self.values(cx));
        let ready = !self.question.read(cx).value().trim().is_empty() && answers.as_ref().is_ok_and(|a| a.len() >= 2);
        let entity = cx.entity();
        dialog("New poll", 440., cx)
            .child(labelled("Question", field(&self.question, None, cx), cx))
            .child(labelled("Options", col().gap(px(6.)).children(self.options.iter().map(|o| field(o, Some("circle-dashed"), cx))), cx).mt(px(4.)))
            .when_some(answers.err(), |d, e| d.child(problem(e, cx)))
            .child(
                row().mt(px(4.)).gap(px(12.)).child(grow().text_size(px(13.)).child("Allow several answers")).child(switch(
                    "multiple",
                    "Allow several answers",
                    self.multiple,
                    move |on, _, cx| {
                        entity.update(cx, |this, cx| {
                            this.multiple = on;
                            cx.notify()
                        })
                    },
                )),
            )
            .action(cancel(cx))
            .action(button("send", "Send poll").primary().disabled(!ready).on_click(cx.listener(|this, _, _, cx| this.send(cx))))
    }
}

// ---- places -------------------------------------------------------------------------------------

/// Reads "52.37, 4.89", a geo: link, or a link copied from OpenStreetMap or Google Maps.
pub fn parse_place(text: &str) -> Option<(f64, f64)> {
    let text = text.trim();
    let valid = |lat: f64, lon: f64| (lat.abs() <= 90. && lon.abs() <= 180.).then_some((lat, lon));
    let number = |s: &str| -> Option<f64> {
        let s = s.trim_start();
        let end = s.char_indices().find(|(i, c)| !(c.is_ascii_digit() || *c == '.' || (*i == 0 && (*c == '-' || *c == '+')))).map_or(s.len(), |(i, _)| i);
        s[..end].parse().ok()
    };
    let pair = |s: &str, between: &[&str]| -> Option<(f64, f64)> {
        between.iter().find_map(|sep| {
            let (a, b) = s.split_once(sep)?;
            // Everything before the separator must be the number, or this is not the pair.
            let lat = a.trim().parse().ok()?;
            valid(lat, number(b)?)
        })
    };
    let after = |key: &str| text.find(key).map(|i| &text[i + key.len()..]);
    if text.contains("://") || text.starts_with("geo:") {
        // The pin of a Google place is more exact than the middle of its map, so it comes first.
        if let (Some(lat), Some(lon)) = (after("!3d"), after("!4d")) {
            return valid(number(lat)?, number(lon)?);
        }
        if let (Some(lat), Some(lon)) = (after("mlat="), after("mlon=")) {
            return valid(number(lat)?, number(lon)?);
        }
        if let Some(rest) = after("#map=") {
            return pair(rest.split_once('/')?.1, &["/"]);
        }
        return ["geo:", "/@", "?q=", "&q=", "query=", "?ll=", "&ll=", "place/", "search/"]
            .iter()
            .filter_map(|k| after(k))
            .find_map(|rest| pair(rest, &[",+", "%2C", "%2c", ","]));
    }
    pair(text, &[",", ";", " "])
}

pub struct Place {
    chat: String,
    name: Entity<InputState>,
    at: Entity<InputState>,
    _subs: Vec<Subscription>,
}
dialog_view!(Place, at);

pub fn location(chat: String, window: &mut Window, cx: &mut App) -> Entity<Place> {
    cx.new(|cx| {
        let at = cx.new(|cx| InputState::new(window, cx).placeholder("52.3731, 4.8922 or a map link"));
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Name, for example Station entrance"));
        let subs = [&at, &name]
            .map(|input| {
                cx.subscribe_in(input, window, |this: &mut Place, _, e: &InputEvent, _, cx| match e {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter { .. } => this.send(cx),
                    _ => {}
                })
            })
            .into();
        Place { chat, name, at, _subs: subs }
    })
}

impl Place {
    fn send(&mut self, cx: &mut Context<Self>) {
        let Some((lat, lon)) = parse_place(&self.at.read(cx).value()) else { return };
        let name = self.name.read(cx).value().trim().to_owned();
        cx.hub().read(cx).send(Command::SendLocation { chat: self.chat.clone(), lat, lon, name });
        cx.emit(DismissEvent)
    }
}

impl Render for Place {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.look().t.clone();
        let text = self.at.read(cx).value();
        let found = parse_place(&text);
        dialog("Send a location", 440., cx)
            .child(labelled("Place", field(&self.at, Some("map-pin"), cx), cx))
            .when(found.is_none() && !text.trim().is_empty(), |d| {
                d.child(problem("This is not a place yet. Use latitude and longitude, or a full link from OpenStreetMap or Google Maps.", cx))
            })
            .when(text.trim().is_empty(), |d| {
                d.child(hint("Copy a link from OpenStreetMap or Google Maps, or type latitude and longitude.", cx))
            })
            .child(labelled("Name (optional)", field(&self.name, None, cx), cx).mt(px(4.)))
            // Below the name, so that Tab goes from one field to the other.
            .when_some(found, |d, (lat, lon)| {
                d.child(
                    row()
                        .gap(px(10.))
                        .p(px(10.))
                        .rounded(px(8.))
                        .bg(t.accent.opacity(0.1))
                        .child(icon("map-pin-fill", 20., t.accent_ink))
                        .child(grow().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(format!("{lat:.5}, {lon:.5}")))
                        .child(button("check", "Check on map").quiet().small().on_click(move |_, _, cx| {
                            cx.open_url(&format!("https://www.openstreetmap.org/?mlat={lat}&mlon={lon}#map=16/{lat}/{lon}"))
                        })),
                )
            })
            .action(cancel(cx))
            .action(button("send", "Send location").primary().disabled(found.is_none()).on_click(cx.listener(|this, _, _, cx| this.send(cx))))
    }
}

// ---- status -------------------------------------------------------------------------------------

const LONGEST_STATUS: usize = 700;

pub struct Status {
    text: Entity<TextareaState>,
    _sub: Subscription,
}
dialog_view!(Status, text);

pub fn status(window: &mut Window, cx: &mut App) -> Entity<Status> {
    cx.new(|cx| {
        let text = cx.new(|cx| TextareaState::new(window, cx).placeholder("What is new?"));
        let sub = cx.subscribe_in(&text, window, |this: &mut Status, _, e: &InputEvent, window, cx| match e {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter { secondary: true, .. } => this.post(window, cx),
            _ => {}
        });
        Status { text, _sub: sub }
    })
}

impl Status {
    fn post(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.text.read(cx).value().trim().to_owned();
        if text.is_empty() || text.chars().count() > LONGEST_STATUS {
            return;
        }
        cx.hub().read(cx).send(Command::PostStatus(text));
        nav::toast(nav::Toast::new("Status posted").icon("circle-dashed"), window, cx);
        cx.emit(DismissEvent)
    }
}

impl Render for Status {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.look().t.clone();
        let text = self.text.read(cx).value();
        let n = text.chars().count();
        let over = n > LONGEST_STATUS;
        dialog("New status", 440., cx)
            .child(area(&self.text, 170., "Status text", cx))
            .child(
                row()
                    .gap(px(12.))
                    .child(grow().child(hint("Your contacts can see it for 24 hours.", cx)))
                    .child(div().text_size(px(12.)).text_color(if over { t.danger } else { t.text3 }).child(format!("{n} / {LONGEST_STATUS}"))),
            )
            .action(row().flex_1().gap(px(6.)).child(keycap("Ctrl+Enter", cx)).child(hint("to post", cx)))
            .action(cancel(cx))
            .action(
                button("post", "Post status")
                    .primary()
                    .disabled(over || text.trim().is_empty())
                    .on_click(cx.listener(|this, _, window, cx| this.post(window, cx))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_from_text_and_links() {
        let amsterdam = Some((52.3731, 4.8922));
        for text in [
            "52.3731, 4.8922",
            "52.3731 4.8922",
            "geo:52.3731,4.8922?z=15",
            "https://www.openstreetmap.org/#map=17/52.3731/4.8922",
            "https://www.openstreetmap.org/?mlat=52.3731&mlon=4.8922#map=16/1/2",
            "https://www.google.com/maps/@52.3731,4.8922,15z",
            "https://www.google.com/maps/place/Dam/@52.1,4.1,17z/data=!3m1!4b1!4m6!3m5!8m2!3d52.3731!4d4.8922",
            "https://maps.google.com/?q=52.3731,4.8922",
            "https://www.google.com/maps/search/?api=1&query=52.3731%2C4.8922",
        ] {
            assert_eq!(parse_place(text), amsterdam, "{text}");
        }
        assert_eq!(parse_place("-33.8568, 151.2153"), Some((-33.8568, 151.2153)));
    }

    #[test]
    fn what_is_not_a_place() {
        for text in ["", "Amsterdam", "52.3", "91, 4", "52, 181", "https://maps.app.goo.gl/abc", "https://www.google.com/maps/place/Dam+Square"] {
            assert_eq!(parse_place(text), None, "{text}");
        }
    }

    #[test]
    fn poll_answers_are_trimmed_and_distinct() {
        let raw = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(answers(&raw(&[" Yes ", "", "No"])), Ok(raw(&["Yes", "No"])));
        assert!(answers(&raw(&["Yes", "yes "])).is_err());
    }
}
