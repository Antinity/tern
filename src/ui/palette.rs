//! Ctrl+K: go to a chat, run a command, find a message.

mod commands;
mod score;

use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, App, AppContext, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, HighlightStyle,
    InteractiveElement, IntoElement, MouseMoveEvent, ParentElement, Render, Role, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Task, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::input::{Enter, Escape, Input, InputEvent, InputState, MoveDown, MoveUp};

use self::commands::{Cmd, all, recall, remember};
use self::score::{Match, score};
use crate::hub::ActiveHub;
use crate::model::*;
use crate::settings::ActiveSettings;
use crate::store::{SearchFilter, name_mentions};
use crate::theme::ActiveLook;
use crate::ui::fmt;
use crate::ui::kit::{self, *};
use crate::ui::nav;
use crate::ui::sidebar::row::{clean, first_name, line, words};
use crate::ui::sidebar::excerpt;

const MESSAGES: usize = 8;
const ROW: f32 = 44.;
/// Pictures of the results; the sign in front of the field is centred on them, and the text you type starts
/// where the names start.
const FACE: f32 = 28.;

enum Target {
    Chat(Arc<Chat>),
    Person(Contact),
    Command(usize),
    Message(Box<Message>),
}

struct Item {
    target: Target,
    /// The characters of the title that matched, as byte ranges.
    found: Match,
}

pub struct Palette {
    input: Entity<InputState>,
    commands: Vec<Cmd>,
    people: Vec<Contact>,
    messages: Vec<Message>,
    items: Vec<Item>,
    at: usize,
    scroll: ScrollHandle,
    searching: Option<Task<()>>,
}

impl EventEmitter<DismissEvent> for Palette {}
impl Focusable for Palette {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.read(cx).focus_handle(cx)
    }
}

impl Palette {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Go to a chat, or type > for commands"));
        cx.subscribe_in(&input, window, |this, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.at = 0;
                this.messages.clear();
                this.find(cx);
                this.find_messages(cx);
                this.scroll.scroll_to_item(0);
            }
        })
        .detach();
        let store = cx.hub().read(cx).store.clone();
        cx.spawn(async move |this, cx| {
            let people = cx.background_executor().spawn(async move { store.contacts().unwrap_or_default() }).await;
            this.update(cx, |this, cx| {
                this.people = people;
                this.find(cx)
            })
            .ok();
        })
        .detach();
        let mut this = Self {
            input,
            commands: all(cx),
            people: vec![],
            messages: vec![],
            items: vec![],
            at: 0,
            scroll: ScrollHandle::new(),
            searching: None,
        };
        this.find(cx);
        this
    }

    /// What was typed, and whether only commands are wanted.
    fn query(&self, cx: &App) -> (String, bool) {
        let value = self.input.read(cx).value();
        let text = value.trim_start();
        match text.strip_prefix('>') {
            Some(rest) => (rest.trim().to_owned(), true),
            None => (text.trim().to_owned(), false),
        }
    }

    fn find(&mut self, cx: &mut Context<Self>) {
        let (query, only) = self.query(cx);
        let hub = cx.hub();
        let hub = hub.read(cx);
        let plain = |target| Item { target, found: Match::default() };
        self.items = if query.is_empty() {
            let mut items = vec![];
            if !only {
                let mut recent: Vec<_> = hub.chats.iter().filter(|c| !c.locked && !c.archived).cloned().collect();
                recent.sort_by_key(|c| std::cmp::Reverse(c.last_ts));
                items.extend(recent.into_iter().take(6).map(|c| plain(Target::Chat(c))));
            }
            let order = recall(&self.commands, hub);
            let n = if only { order.len() } else { 6 };
            items.extend(order.into_iter().take(n).map(|i| plain(Target::Command(i))));
            items
        } else {
            let mut found: Vec<(i32, Item)> = vec![];
            if !only {
                for (i, c) in hub.chats.iter().filter(|c| !c.locked).enumerate() {
                    if let Some(m) = score(&c.name, &query) {
                        // Someone talked to lately is more likely meant.
                        let near = 60 - (i as i32).min(60) - if c.archived { 80 } else { 0 };
                        found.push((m.score + 40 + near, Item { target: Target::Chat(c.clone()), found: m }));
                    }
                }
                for c in &hub.channels {
                    if let Some(m) = score(&c.chat.name, &query) {
                        found.push((m.score + 20, Item { target: Target::Chat(c.chat.clone()), found: m }));
                    }
                }
                for p in &self.people {
                    if p.name.is_empty() || !p.jid.ends_with("@s.whatsapp.net") || hub.is_me(&p.jid) || hub.chat(&p.jid).is_some() {
                        continue;
                    }
                    if let Some(m) = score(&p.name, &query) {
                        found.push((m.score, Item { target: Target::Person(p.clone()), found: m }));
                    }
                }
            }
            for (i, c) in self.commands.iter().enumerate() {
                // The other words find a command, but never outrank one that is called so.
                let other = || c.words.iter().filter_map(|w| score(w, &query)).filter(|m| m.score > 700).map(|m| m.score / 2).max();
                if let Some(m) = score(&c.title, &query) {
                    found.push((m.score, Item { target: Target::Command(i), found: m }));
                } else if let Some(s) = other() {
                    found.push((s, Item { target: Target::Command(i), found: Match::default() }));
                }
            }
            found.sort_by_key(|(s, _)| std::cmp::Reverse(*s));
            found.truncate(if only { 60 } else { 12 });
            // The best result stays first; what is of its kind follows, or a heading would come twice.
            let mut kinds: Vec<&str> = vec![];
            for (_, i) in &found {
                if !kinds.contains(&group(&i.target)) {
                    kinds.push(group(&i.target))
                }
            }
            found.sort_by_key(|(_, i)| kinds.iter().position(|k| *k == group(&i.target)));
            found.into_iter().map(|(_, i)| i).collect()
        };
        self.items.extend(self.messages.iter().cloned().map(|m| plain(Target::Message(Box::new(m)))));
        self.at = self.at.min(self.items.len().saturating_sub(1));
        cx.notify();
    }

    fn find_messages(&mut self, cx: &mut Context<Self>) {
        let (query, only) = self.query(cx);
        // One letter finds far too much; one emoji, or one sign of Chinese, is a whole word.
        if only || query.len() < 2 {
            self.searching = None;
            return;
        }
        let store = cx.hub().read(cx).store.clone();
        self.searching = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(140)).await;
            let search = cx.background_executor().spawn(async move { store.search(&query, &SearchFilter::default(), MESSAGES) });
            let found = search.await.unwrap_or_else(|error| {
                log::error!("searching from the palette: {error:#}");
                vec![]
            });
            this.update(cx, |this, cx| {
                this.messages = found;
                this.searching = None;
                this.find(cx)
            })
            .ok();
        }));
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let n = self.items.len() as isize;
        if n == 0 {
            return;
        }
        self.at = (self.at as isize + by).rem_euclid(n) as usize;
        self.scroll.scroll_to_item(self.child_of(self.at));
        cx.notify();
    }

    /// Headings are children of the scroller too, so a row's place there is further down.
    fn child_of(&self, at: usize) -> usize {
        let mut headings = 0;
        let mut last = "";
        for item in self.items.iter().take(at + 1) {
            let g = group(&item.target);
            if g != last {
                headings += 1;
                last = g;
            }
        }
        // The first heading comes along, or the top of the list could never be reached again.
        if at == 0 { 0 } else { at + headings }
    }

    fn run(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.items.get(i) else { return };
        match &item.target {
            Target::Chat(c) => nav::open_chat(c.jid.clone(), window, cx),
            Target::Person(p) => nav::open_chat(p.jid.clone(), window, cx),
            Target::Message(m) => nav::open_message(m.chat.clone(), m.id.clone(), window, cx),
            Target::Command(i) => {
                let Some(c) = self.commands.get(*i) else { return };
                remember(&c.title, cx.hub().read(cx));
                let run = c.run.clone();
                cx.emit(DismissEvent);
                // Closing gives the keyboard back first; an action goes to whatever has it.
                window.defer(cx, move |window, cx| window.defer(cx, move |window, cx| run(window, cx)));
                return;
            }
        }
        cx.emit(DismissEvent);
    }

    /// What a row is called for a screen reader.
    fn spoken(&self, item: &Item, query: &str, cx: &App) -> String {
        match &item.target {
            Target::Chat(c) if c.unread > 0 => format!("{}, {} unread", private(&c.name, cx), fmt::badge(c.unread)),
            Target::Chat(c) => private(&c.name, cx),
            Target::Person(p) => private(&p.name, cx),
            Target::Command(n) => self.commands.get(*n).map_or_else(String::new, |c| match c.on {
                Some(on) => format!("{}, {}", c.title, if on { "on" } else { "off" }),
                None => c.title.to_string(),
            }),
            Target::Message(m) => {
                let place = private(&cx.hub().read(cx).name(&m.chat), cx);
                let what = if m.is_post() { "Post in the channel" } else { "Message in" };
                let who = if m.from_me { "you" } else { &m.sender_name };
                let from = if m.is_post() { String::new() } else { format!(" from {}", private(who, cx)) };
                format!("{what} {place}{from}: {}, {}", private(&found_in(m, query), cx), fmt::row(m.ts, now(), cx.settings().clock_24h))
            }
        }
    }

    fn row(&self, i: usize, item: &Item, query: &str, cx: &mut Context<Self>) -> AnyElement {
        let look = cx.look().clone();
        let t = look.t.clone();
        let on = i == self.at;
        let hidden = cx.settings().discreet;
        let glyph = |name: &str| {
            div()
                .size(px(FACE))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .rounded(px(8.))
                .bg(t.field)
                .child(icon(name, 16., t.text2))
                .into_any_element()
        };
        let lit = |text: &str| {
            if hidden {
                return SharedString::from(private(text, cx)).into_any_element();
            }
            let style = HighlightStyle { color: Some(t.accent_ink), font_weight: Some(FontWeight::SEMIBOLD), ..Default::default() };
            styled(text.to_owned().into(), item.found.ranges.iter().map(|r| (r.clone(), style)).collect()).into_any_element()
        };
        let (face, name, hint, end): (AnyElement, AnyElement, Option<AnyElement>, Option<AnyElement>) = match &item.target {
            Target::Chat(c) => {
                let about = match &c.preview {
                    _ if c.archived => "Archived".into(),
                    Some(p) if !p.deleted => private(&words(p.kind, &p.text), cx),
                    _ => String::new(),
                };
                let unread = (c.unread > 0).then(|| count(c.unread, c.is_muted(now()), cx).into_any_element());
                (avatar(&c.jid, &c.name, c.avatar.as_deref(), FACE).into_any_element(), lit(&c.name), Some(kit::words(about).into_any_element()), unread)
            }
            Target::Person(p) => {
                let about = private(&phone_label(&p.jid), cx);
                (avatar(&p.jid, &p.name, p.avatar.as_deref(), FACE).into_any_element(), lit(&p.name), Some(about.into_any_element()), None)
            }
            Target::Command(n) => {
                let Some(c) = self.commands.get(*n) else { return div().into_any_element() };
                let style = HighlightStyle { color: Some(t.accent_ink), font_weight: Some(FontWeight::SEMIBOLD), ..Default::default() };
                let name = styled(c.title.clone(), item.found.ranges.iter().map(|r| (r.clone(), style)).collect());
                let end = match (&c.keys, c.on) {
                    (Some(k), _) => Some(keycap(k.clone(), cx).into_any_element()),
                    (None, Some(true)) => Some(div().text_size(px(12.)).text_color(t.accent_ink).child("On").into_any_element()),
                    (None, Some(false)) => Some(div().text_size(px(12.)).text_color(t.text3).child("Off").into_any_element()),
                    _ => None,
                };
                (glyph(c.icon), name.into_any_element(), Some(c.hint.clone().into_any_element()), end)
            }
            Target::Message(m) => {
                let hub = cx.hub();
                let hub = hub.read(cx);
                let chat = hub.name(&m.chat);
                let face = hub.chat(&m.chat).and_then(|c| c.avatar.clone());
                let text = found_in(m, query);
                let who = match m.from_me {
                    true => "You: ".to_owned(),
                    false if m.chat.ends_with("@g.us") => format!("{}: ", private(first_name(&m.sender_name), cx)),
                    false => String::new(),
                };
                let body = if hidden { SharedString::from(private(&text, cx)).into_any_element() } else { marked(&text, query, cx).into_any_element() };
                let below = row().min_w_0().when(!who.is_empty(), |el| el.child(div().flex_none().child(kit::words(who)))).child(line(body)).into_any_element();
                let when = div().relative().top(drop(14., 12.)).text_size(px(12.)).text_color(t.text3).child(fmt::row(m.ts, now(), cx.settings().clock_24h));
                let name = row().gap(px(5.)).when(m.is_post(), |el| el.child(icon("megaphone-fill", 14., t.text3))).child(line(shown(&chat, cx)));
                (
                    avatar(&m.chat, &chat, face.as_deref(), FACE).into_any_element(),
                    name.into_any_element(),
                    Some(below),
                    Some(when.into_any_element()),
                )
            }
        };
        row()
            .id(("item", i))
            .flex_none()
            .h(px(ROW))
            .mx(px(8.))
            .px(px(8.))
            .gap(px(12.))
            .rounded(px(10.))
            .cursor_pointer()
            .when(on, |el| el.bg(t.selected))
            .active(move |s| s.bg(t.press))
            .role(Role::ListItem)
            .aria_label(self.spoken(item, query, cx))
            .aria_selected(on)
            .child(face)
            .child(line(name).max_w(px(300.)).flex_none().text_size(px(14.)).font_weight(FontWeight::MEDIUM))
            .child(grow().children(hint.map(|h| line(h).relative().top(drop(14., 12.)).text_size(px(12.)).text_color(t.text3))))
            .children(end.map(|e| div().flex_none().child(e)))
            // Only a moving pointer selects; the list scrolling under a resting one must not.
            .on_mouse_move(cx.listener(move |this, _: &MouseMoveEvent, _, cx| {
                if this.at != i {
                    this.at = i;
                    cx.notify()
                }
            }))
            .on_click(cx.listener(move |this, _, window, cx| this.run(i, window, cx)))
            .into_any_element()
    }
}

/// The words of a message that was found: around the match, or what it is.
fn found_in(m: &Message, query: &str) -> String {
    let text = name_mentions(&m.text, &m.detail.mentions);
    if text.trim().is_empty() { m.kind.label().to_owned() } else { excerpt(&clean(&text), query) }
}

fn group(target: &Target) -> &'static str {
    match target {
        Target::Message(_) => "Messages",
        Target::Command(_) => "Commands",
        Target::Chat(c) if c.is_channel() => "Channels",
        _ => "Chats",
    }
}

impl Render for Palette {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.look().clone();
        let t = look.t.clone();
        let (query, only) = self.query(cx);
        let view = window.viewport_size();
        let width = f32::from(view.width - px(48.)).min(620.);
        let height = f32::from(view.height - px(96.)).min(470.);
        // Sits a little above the middle, where the eye already is.
        let lift = ((f32::from(view.height) - height) / 2. - 88.).clamp(0., 90.);

        // Without a query the chats are the ones written in last.
        let recent = query.is_empty();
        let mut rows: Vec<AnyElement> = vec![];
        let mut last = "";
        for (i, item) in self.items.iter().enumerate() {
            let g = group(&item.target);
            if g != last {
                last = g;
                let label = match g {
                    "Chats" if recent => "Recent chats",
                    g => g,
                };
                rows.push(heading(label, cx).flex_none().px(px(GUTTER)).pt(px(if i == 0 { 2. } else { 12. })).pb(px(4.)).into_any_element());
            }
            rows.push(self.row(i, item, &query, cx));
        }
        let none = rows.is_empty();
        let marked = match self.items.get(self.at) {
            Some(item) => self.spoken(item, &query, cx),
            None if self.searching.is_some() => String::new(),
            None => "Nothing found".into(),
        };
        let foot = |key: &'static str, what: &'static str| {
            row().gap(px(6.)).child(keycap(key, cx)).child(div().text_size(px(12.)).text_color(t.text3).child(what))
        };
        surface(&look)
            .id("palette")
            .relative()
            .top(px(-lift))
            .w(px(width))
            .h(px(height))
            .rounded(px(16.))
            .shadow_xl()
            .overflow_hidden()
            .role(Role::Dialog)
            .aria_label("Go to a chat or command")
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                cx.stop_propagation();
                this.step(1, cx)
            }))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                cx.stop_propagation();
                this.step(-1, cx)
            }))
            .capture_action(cx.listener(|this, _: &Enter, window, cx| {
                cx.stop_propagation();
                this.run(this.at, window, cx)
            }))
            .capture_action(cx.listener(|_, _: &Escape, _, cx| {
                cx.stop_propagation();
                cx.emit(DismissEvent)
            }))
            .child(
                row()
                    .flex_none()
                    .h(px(BAR))
                    .px(px(GUTTER))
                    .gap(px(12.))
                    .child(row().flex_none().w(px(FACE)).justify_center().child(icon(if only { "command" } else { "magnifying-glass" }, 19., t.text3)))
                    .child(grow().child(Input::new(&self.input).appearance(false).bordered(false).px_0().text_size(px(15.)).line_height(px(20.))))
                    .when(self.searching.is_some(), |el| el.child(spinner(15., t.text3, cx))),
            )
            .child(hairline(cx))
            .child(
                col()
                    .id("palette-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .role(Role::List)
                    .aria_label("Results")
                    .py(px(10.))
                    .children(rows)
                    .when(none, |el| {
                        el.child(empty(
                            "magnifying-glass",
                            if only { "No such command" } else { "Nothing found" },
                            if only { "Remove the > to search chats and messages as well." } else { "Try a name, a word from a message, or > for commands." },
                            cx,
                        ))
                    }),
            )
            .child(hairline(cx))
            .child(
                row()
                    .flex_none()
                    .h(px(40.))
                    .px(px(GUTTER))
                    .gap(px(16.))
                    .child(foot("Enter", "Open"))
                    .child(foot(">", "Commands only"))
                    .child(foot("Esc", "Close")),
            )
            .child(say("marked", marked))
    }
}
