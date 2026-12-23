//! Status updates: who posted what in the last day, and the story view that shows them.

mod story;

use std::collections::HashSet;

use gpui::{
    AnyElement, AppContext, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, Render, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};

use self::story::{Seen, Story};
use super::{header, nothing};
use crate::hub::{ActiveHub, Hub, HubEvent};
use crate::model::*;
use crate::settings::ActiveSettings;
use crate::theme::ActiveLook;
use crate::ui::kit::{self, *};
use crate::ui::nav::{self, Place};
use crate::ui::sidebar::row::{frame, line, lines, when, words};
use crate::ui::{dialogs, fmt};

/// Where the ids of updates already looked at are remembered.
const SEEN: &str = "status_seen";

/// One person's updates, oldest first.
#[derive(Clone, Debug, PartialEq)]
pub struct Person {
    pub jid: String,
    pub name: String,
    pub avatar: Option<String>,
    pub mine: bool,
    pub updates: Vec<Message>,
}

impl Person {
    fn seen(&self, seen: &HashSet<String>) -> usize {
        self.updates.iter().filter(|m| seen.contains(&m.id)).count()
    }
    /// The first update that was not looked at yet, or the first of all.
    fn first(&self, seen: &HashSet<String>) -> usize {
        self.updates.iter().position(|m| !seen.contains(&m.id)).unwrap_or(0)
    }
    fn last_ts(&self) -> i64 {
        self.updates.last().map_or(0, |m| m.ts)
    }
}

pub fn read_seen(hub: &Hub) -> HashSet<String> {
    hub.store.get(SEEN).and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default()
}

/// Remembers one more update. Only ids that still exist are kept, or the list would grow for ever.
pub fn mark_seen(hub: &Hub, id: &str) {
    let mut seen = read_seen(hub);
    if !seen.insert(id.to_owned()) {
        return;
    }
    if let Ok(all) = hub.store.statuses() {
        seen.retain(|s| all.iter().any(|m| m.id == *s));
    }
    let saved = serde_json::to_string(&seen).map_err(anyhow::Error::from).and_then(|v| hub.store.set(SEEN, &v));
    if let Err(error) = saved {
        log::error!("remembering a status: {error:#}");
    }
}

/// Collects updates per person, those posted to most recently first.
fn group(list: Vec<Message>) -> Vec<Person> {
    let mut people: Vec<Person> = vec![];
    for m in list {
        match people.iter_mut().find(|p| if m.from_me { p.mine } else { !p.mine && p.jid == m.sender }) {
            Some(p) => p.updates.push(m),
            None => people.push(Person {
                jid: m.sender.clone(),
                name: if m.from_me { "My status".into() } else { m.sender_name.clone() },
                avatar: None,
                mine: m.from_me,
                updates: vec![m],
            }),
        }
    }
    people.sort_by_key(|p| std::cmp::Reverse(p.last_ts()));
    people
}

pub struct StatusPane {
    people: Vec<Person>,
    seen: HashSet<String>,
    failed: bool,
}

impl StatusPane {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hub = cx.hub();
        cx.subscribe_in(&hub, window, |this, _, event: &HubEvent, _, cx| {
            let ours = match event {
                HubEvent::Chats | HubEvent::Connection => true,
                HubEvent::Messages(chat) => chat == STATUS_CHAT,
                _ => false,
            };
            if ours {
                this.read(cx)
            }
        })
        .detach();
        let mut this = Self { people: vec![], seen: HashSet::new(), failed: false };
        this.read(cx);
        this
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        let hub = cx.hub();
        let hub = hub.read(cx);
        self.seen = read_seen(hub);
        match hub.store.statuses() {
            Ok(list) => {
                self.failed = false;
                self.people = group(list);
                for p in &mut self.people {
                    let jid = if p.mine { &hub.me.jid } else { &p.jid };
                    p.avatar = hub.store.contact(jid).ok().flatten().and_then(|c| c.avatar);
                }
            }
            Err(error) => {
                log::error!("reading status updates: {error:#}");
                self.failed = true;
            }
        }
        cx.notify();
    }

    /// Opens the stories at one person. The following people come after, like turning a page.
    fn open(&mut self, jid: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(start) = self.people.iter().find(|p| p.jid == jid) else { return };
        let done = |p: &Person| p.seen(&self.seen) == p.updates.len();
        let queue: Vec<Person> = if start.mine {
            vec![start.clone()]
        } else {
            // Unseen ones lead to unseen ones, seen ones to seen ones.
            self.people.iter().filter(|p| !p.mine && done(p) == done(start)).cloned().collect()
        };
        let at = queue.iter().position(|p| p.jid == jid).unwrap_or(0);
        let first = queue[at].first(&self.seen);
        let story = cx.new(|cx| Story::new(queue, at, first, window, cx));
        // The rings change while the stories are watched.
        cx.subscribe(&story, |this, _, _: &Seen, cx| {
            this.seen = read_seen(cx.hub().read(cx));
            cx.notify()
        })
        .detach();
        self.seen = read_seen(cx.hub().read(cx));
        nav::shell(window, cx, move |s, window, cx| s.layers.update(cx, |l, cx| l.push(Place::Full, story, window, cx)));
    }

    fn person(&self, p: &Person, cx: &mut Context<Self>) -> AnyElement {
        let look = cx.look().clone();
        let t = look.t.clone();
        let (total, seen) = (p.updates.len(), p.seen(&self.seen));
        let Some(last) = p.updates.last() else { return div().into_any_element() };
        let name = if p.mine { p.name.clone() } else { private(&p.name, cx) };
        let size = f32::from(look.row_avatar());
        let time = fmt::row(last.ts, now(), cx.settings().clock_24h);
        let (first, second, between) = lines(&look);
        let what = shown(&words(last.kind, &last.text), cx);
        let inner = row()
            .size_full()
            .min_w_0()
            .gap(px(12.))
            .child(avatar(&p.jid, &p.name, p.avatar.as_deref(), size).ring(total, if p.mine { total } else { seen }))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(between))
                    .child(
                        row()
                            .h(px(first))
                            .gap(px(8.))
                            .child(line(kit::words(name.clone())).flex_1().text_size(px(14.)).line_height(px(first)).font_weight(FontWeight::MEDIUM))
                            .child(when(time, t.text3)),
                    )
                    .child(
                        row()
                            .h(px(second))
                            .gap(px(4.))
                            .text_size(px(13.))
                            .line_height(px(second))
                            .text_color(t.text2)
                            .when_some(last.kind.icon(), |el, g| el.child(icon(g, 14., t.text3)))
                            .child(line(what)),
                    ),
            );
        let jid = p.jid.clone();
        frame(&look, false, false, "status", inner)
            .id(SharedString::from(format!("status-{}", p.jid)))
            .cursor_pointer()
            .tab_index(0)
            .rounded(px(12.))
            .focus_visible(move |s| s.bg(t.press))
            .role(Role::Button)
            .aria_label(format!("{name}, {}, {} new", fmt::plural(total, "update"), total - seen))
            .on_click(cx.listener(move |this, _, window, cx| this.open(&jid, window, cx)))
            .into_any_element()
    }

    /// The row to post with, until there is something of mine to show.
    fn first_post(&self, cx: &mut Context<Self>) -> AnyElement {
        let look = cx.look().clone();
        let t = look.t.clone();
        let hub = cx.hub();
        let hub = hub.read(cx);
        let face = hub.store.contact(&hub.me.jid).ok().flatten().and_then(|c| c.avatar);
        let size = f32::from(look.row_avatar());
        let (first, second, between) = lines(&look);
        let inner = row()
            .size_full()
            .min_w_0()
            .gap(px(12.))
            .child(
                div().relative().flex_none().child(avatar(&hub.me.jid, &hub.me.name, face.as_deref(), size)).child(
                    div()
                        .absolute()
                        .right(px(-2.))
                        .bottom(px(-2.))
                        .size(px(19.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(10.))
                        .border_2()
                        .border_color(t.sidebar)
                        .bg(t.accent)
                        .child(icon("plus-bold", 10., t.accent_text)),
                ),
            )
            .child(
                grow()
                    .flex()
                    .flex_col()
                    .gap(px(between))
                    .child(div().text_size(px(14.)).line_height(px(first)).font_weight(FontWeight::MEDIUM).child("My status"))
                    .child(line("Share something for a day").text_size(px(13.)).line_height(px(second)).text_color(t.text2)),
            );
        frame(&look, false, false, "status", inner)
            .id("post")
            .cursor_pointer()
            .tab_index(0)
            .rounded(px(12.))
            .focus_visible(move |s| s.bg(t.press))
            .role(Role::Button)
            .aria_label("Add a status")
            .on_click(|_, window, cx| dialogs::new_status(window, cx))
            .into_any_element()
    }
}

impl Render for StatusPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mine = match self.people.iter().find(|p| p.mine) {
            Some(p) => self.person(p, cx),
            None => self.first_post(cx),
        };
        let (old, new): (Vec<_>, Vec<_>) =
            self.people.iter().filter(|p| !p.mine).partition(|p| p.seen(&self.seen) == p.updates.len());
        let (old, new): (Vec<_>, Vec<_>) =
            (old.into_iter().map(|p| self.person(p, cx)).collect(), new.into_iter().map(|p| self.person(p, cx)).collect());
        let add = icon_button("new-status", "pencil-simple-line", "New status")
            .on_bar()
            .on_click(|_, window, cx| dialogs::new_status(window, cx));
        let label = |text: &'static str| heading(text, cx).px(px(GUTTER)).pt(px(16.)).pb(px(4.));
        let none = old.is_empty() && new.is_empty();
        col().size_full().child(header("Status", add, window, cx)).child(
            col()
                .id("statuses")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .pb(px(12.))
                .child(mine)
                .when(!new.is_empty(), |el| el.child(label("Recent updates")).children(new))
                .when(!old.is_empty(), |el| el.child(label("Viewed")).children(old))
                .when(none && self.failed, |el| {
                    el.child(nothing("warning-circle", "Updates could not be read", "Open Tern again to try once more.", cx))
                })
                .when(none && !self.failed, |el| {
                    el.child(nothing("circle-dashed", "No updates today", "What your contacts share shows up here for 24 hours.", cx))
                }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn post(id: &str, sender: &str, ts: i64, mine: bool) -> Message {
        Message {
            id: id.into(),
            chat: STATUS_CHAT.into(),
            sender: sender.into(),
            sender_name: sender.to_uppercase(),
            from_me: mine,
            ts,
            kind: Kind::Text,
            text: "hi".into(),
            status: Delivery::Read,
            starred: false,
            pinned: false,
            deleted: false,
            edited: false,
            detail: Detail::default(),
            reactions: vec![],
            votes: vec![],
            has_thumb: false,
        }
    }

    #[test]
    fn updates_are_grouped_newest_person_first() {
        let people = group(vec![post("1", "a", 10, false), post("2", "b", 20, false), post("3", "me", 25, true), post("4", "a", 30, false)]);
        assert_eq!(people.iter().map(|p| p.jid.as_str()).collect::<Vec<_>>(), ["a", "me", "b"]);
        assert_eq!(people[0].updates.len(), 2);
        assert!(people[1].mine);
        let seen = HashSet::from(["1".to_owned()]);
        assert_eq!((people[0].seen(&seen), people[0].first(&seen)), (1, 1));
        let all = HashSet::from(["1".to_owned(), "4".to_owned()]);
        assert_eq!(people[0].first(&all), 0);
    }
}
