//! Choosing people or chats: new chat, new group, forward, share a contact, add members.

use std::collections::HashSet;

use gpui::{
    AnyElement, App, AppContext, Context, DismissEvent, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    Render, Role, ScrollStrategy, SharedString, StatefulInteractiveElement, Styled, Subscription, UniformListScrollHandle, Window,
    div, prelude::FluentBuilder, px, uniform_list,
};
use gpui_component::input::{Escape, InputEvent, InputState, MoveDown, MoveUp};

use super::{LIST_END, cancel, dialog_view, problem};
use crate::hub::{ActiveHub, HubEvent};
use crate::model::*;
use crate::theme::ActiveLook;
use crate::ui::kit::*;
use crate::ui::{Close, fmt, nav};
use crate::wa::{Command, GroupChange, MemberChange};

const ROW: f32 = 52.;
/// WhatsApp refuses to forward to more chats than this at once.
const FORWARD_LIMIT: usize = 5;
/// Nor does it take longer names for groups.
const LONGEST_SUBJECT: usize = 100;

#[derive(Clone, PartialEq)]
pub enum Job {
    NewChat,
    NewGroup,
    Forward { chat: String, ids: Vec<String> },
    Contact { chat: String },
    Members { group: String },
}

impl Job {
    fn many(&self) -> bool {
        matches!(self, Job::NewGroup | Job::Forward { .. } | Job::Members { .. })
    }
    fn title(&self) -> String {
        match self {
            Job::NewChat => "New chat".into(),
            Job::NewGroup => "New group".into(),
            Job::Forward { ids, .. } if ids.len() > 1 => format!("Forward {} messages", ids.len()),
            Job::Forward { .. } => "Forward message".into(),
            Job::Contact { .. } => "Share a contact".into(),
            Job::Members { .. } => "Add members".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Person {
    pub jid: String,
    pub name: String,
    pub about: String,
    pub avatar: Option<String>,
}

#[derive(Clone, PartialEq)]
enum Item {
    Group,
    Number,
    Link,
    /// The typed digits, offered as a number to look up.
    Lookup(String),
    /// A pasted invite link.
    Join(String),
    Person(Person),
}

pub struct Choose {
    job: Job,
    query: Entity<InputState>,
    name: Entity<InputState>,
    all: Vec<Person>,
    items: Vec<Item>,
    chosen: Vec<Person>,
    at: usize,
    /// The arrows moved the cursor since the last pick, so Enter picks again instead of finishing.
    moved: bool,
    scroll: UniformListScrollHandle,
    /// The second step of a new group.
    naming: bool,
    looking: Option<String>,
    error: Option<SharedString>,
    /// One more was asked for than can be forwarded to.
    refused: bool,
    _subs: Vec<Subscription>,
}
dialog_view!(Choose, query);

/// People first by how recently we wrote, then everybody else by name.
fn everyone(job: &Job, cx: &App) -> Vec<Person> {
    let hub = cx.hub();
    let h = hub.read(cx);
    let chats = matches!(job, Job::Forward { .. });
    let taken: HashSet<String> = match job {
        Job::Members { group } => h.groups.get(group).map(|g| g.members.iter().map(|m| m.jid.clone()).collect()).unwrap_or_default(),
        _ => HashSet::new(),
    };
    let mut seen = HashSet::new();
    let mut out = vec![];
    let contacts = h.store.contacts().unwrap_or_default();
    // The chat with myself is a place to write to, but I am nobody to add or to share.
    let myself = matches!(job, Job::NewChat | Job::Forward { .. });
    // A contact is a number, and of some people in groups WhatsApp does not say theirs.
    let shareable = |jid: &str| !matches!(job, Job::Contact { .. }) || !jid.ends_with("@lid");
    // Locked chats are not even hinted at, so they must not come back as contacts either.
    seen.extend(h.chats.iter().filter(|c| c.locked).map(|c| c.jid.clone()));
    for c in h.chats.iter().filter(|c| c.kind == ChatKind::Direct || (chats && c.kind == ChatKind::Group)) {
        if (!myself && h.is_me(&c.jid)) || taken.contains(&c.jid) || !shareable(&c.jid) || !seen.insert(c.jid.clone()) {
            continue;
        }
        let about = if c.is_group() {
            "Group".to_owned()
        } else {
            contacts.iter().find(|p| p.jid == c.jid).map(|p| p.about.clone()).filter(|a| !a.is_empty()).unwrap_or_else(|| phone_label(&c.jid))
        };
        out.push(Person { jid: c.jid.clone(), name: h.name(&c.jid), about, avatar: c.avatar.clone() });
    }
    for c in contacts {
        if h.is_me(&c.jid) || taken.contains(&c.jid) || !shareable(&c.jid) || !seen.insert(c.jid.clone()) {
            continue;
        }
        let about = if c.about.is_empty() { phone_label(&c.jid) } else { c.about };
        out.push(Person { jid: c.jid, name: c.name, about, avatar: c.avatar });
    }
    out
}

/// The people a query means: by any word of the name, or by the digits of the number.
fn matching(all: &[Person], query: &str) -> Vec<Person> {
    let q = folded(query);
    if q.is_empty() {
        return all.to_vec();
    }
    let digits: String = q.chars().filter(char::is_ascii_digit).collect();
    let rank = |p: &Person| {
        let name = folded(&p.name);
        if name.starts_with(&q) {
            Some(0)
        } else if name.split_whitespace().any(|w| w.starts_with(&q)) {
            Some(1)
        } else if name.contains(&q) || (digits.len() >= 3 && !p.jid.ends_with("@g.us") && user_of(&p.jid).contains(&digits)) {
            Some(2)
        } else {
            None
        }
    };
    let mut found: Vec<_> = all.iter().filter_map(|p| Some((rank(p)?, p))).collect();
    found.sort_by_key(|(r, _)| *r);
    found.into_iter().map(|(_, p)| p.clone()).collect()
}

/// The digits of something that can only be a phone number.
pub fn phone_digits(text: &str) -> Option<String> {
    let text = text.trim();
    let plain = text.chars().all(|c| c.is_ascii_digit() || " +-().".contains(c));
    let digits: String = text.chars().filter(char::is_ascii_digit).collect();
    let digits = digits.strip_prefix("00").map(str::to_owned).unwrap_or(digits);
    (plain && (7..=15).contains(&digits.len())).then_some(digits)
}

/// The code at the end of a group's invite link.
pub fn invite_code(text: &str) -> Option<String> {
    let rest = text.trim().split_once("chat.whatsapp.com/")?.1;
    let rest = rest.strip_prefix("invite/").unwrap_or(rest);
    let code: String = rest.chars().take_while(char::is_ascii_alphanumeric).collect();
    (code.len() >= 16).then_some(code)
}

impl Choose {
    pub fn open(job: Job, window: &mut Window, cx: &mut App) {
        let view = cx.new(|cx| Self::new(job, window, cx));
        nav::dialog(view, window, cx)
    }

    fn new(job: Job, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hint = match job {
            Job::NewChat => "Name or phone number",
            Job::Forward { .. } => "Search chats and people",
            _ => "Search people",
        };
        let query = cx.new(|cx| InputState::new(window, cx).placeholder(hint));
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Group name"));
        let hub = cx.hub();
        let subs = vec![
            cx.subscribe_in(&query, window, |this, _, e: &InputEvent, window, cx| match e {
                InputEvent::Change => {
                    this.error = None;
                    this.looking = None;
                    this.at = 0;
                    this.refresh(cx)
                }
                InputEvent::PressEnter { secondary, .. } => {
                    if *secondary || (this.job.many() && !this.moved && this.query.read(cx).value().is_empty() && !this.chosen.is_empty()) {
                        this.go(window, cx)
                    } else {
                        this.pick(this.at, window, cx)
                    }
                }
                _ => {}
            }),
            cx.subscribe_in(&name, window, |this, _, e: &InputEvent, window, cx| match e {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } => this.go(window, cx),
                _ => {}
            }),
            cx.subscribe_in(&hub, window, |this, _, e: &HubEvent, window, cx| match e {
                HubEvent::Number { query, jid } => {
                    let asked: String = query.chars().filter(char::is_ascii_digit).collect();
                    if this.looking.as_deref() != Some(asked.as_str()) {
                        return;
                    }
                    this.looking = None;
                    match jid {
                        Some(jid) => {
                            nav::open_chat(jid.clone(), window, cx);
                            cx.emit(DismissEvent)
                        }
                        None => this.error = Some(format!("{} is not on WhatsApp. Check the country code.", phone_label(&asked)).into()),
                    }
                    cx.notify()
                }
                HubEvent::Error(text) if this.looking.take().is_some() => {
                    this.error = Some(text.clone().into());
                    cx.notify()
                }
                HubEvent::Chats => {
                    this.all = everyone(&this.job, cx);
                    this.refresh(cx)
                }
                _ => {}
            }),
        ];
        let mut this = Self {
            all: everyone(&job, cx),
            job,
            query,
            name,
            items: vec![],
            chosen: vec![],
            at: 0,
            moved: false,
            scroll: UniformListScrollHandle::new(),
            naming: false,
            looking: None,
            error: None,
            refused: false,
            _subs: subs,
        };
        this.refresh(cx);
        this
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let q = self.query.read(cx).value().to_string();
        self.items = vec![];
        if self.job == Job::NewChat {
            if q.trim().is_empty() {
                self.items.extend([Item::Group, Item::Number, Item::Link]);
            } else if let Some(code) = invite_code(&q) {
                self.items.push(Item::Join(code));
            } else if let Some(digits) = phone_digits(&q) {
                self.items.push(Item::Lookup(digits));
            }
        }
        self.items.extend(matching(&self.all, &q).into_iter().map(Item::Person));
        self.at = self.at.min(self.items.len().saturating_sub(1));
        cx.notify();
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        if self.items.is_empty() {
            return;
        }
        self.at = (self.at as isize + by).rem_euclid(self.items.len() as isize) as usize;
        self.moved = true;
        self.scroll.scroll_to_item(self.at, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn pick(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.items.get(i).cloned() else { return };
        self.at = i;
        self.moved = false;
        match item {
            Item::Group => {
                cx.emit(DismissEvent);
                super::new_group(window, cx)
            }
            Item::Link => {
                cx.emit(DismissEvent);
                super::join_group(window, cx)
            }
            Item::Number => {
                self.query.update(cx, |q, cx| {
                    q.set_value("+", window, cx);
                    q.focus(window, cx)
                });
                self.refresh(cx)
            }
            Item::Lookup(digits) => {
                if self.looking.is_none() {
                    self.error = None;
                    cx.hub().read(cx).send(Command::FindNumber(digits.clone()));
                    self.looking = Some(digits);
                }
            }
            Item::Join(code) => {
                cx.hub().read(cx).send(Command::JoinGroup(format!("https://chat.whatsapp.com/{code}")));
                nav::toast(nav::Toast::new("Asking to join the group").icon("users-three"), window, cx);
                cx.emit(DismissEvent)
            }
            Item::Person(p) => self.pick_person(p, window, cx),
        }
        cx.notify();
    }

    fn pick_person(&mut self, p: Person, window: &mut Window, cx: &mut Context<Self>) {
        match &self.job {
            Job::NewChat => {
                nav::open_chat(p.jid, window, cx);
                cx.emit(DismissEvent)
            }
            Job::Contact { chat } => {
                let phone = phone_label(&p.jid);
                cx.hub().read(cx).send(Command::SendContact { chat: chat.clone(), name: p.name, phone });
                cx.emit(DismissEvent)
            }
            _ => {
                if let Some(i) = self.chosen.iter().position(|c| c.jid == p.jid) {
                    self.chosen.remove(i);
                    (self.error, self.refused) = (None, false);
                } else if self.is_full() {
                    self.refused = true;
                } else {
                    self.chosen.push(p);
                    self.query.update(cx, |q, cx| {
                        q.set_value("", window, cx);
                        q.focus(window, cx)
                    });
                    self.refresh(cx)
                }
            }
        }
    }

    /// As many are chosen as WhatsApp forwards to at once.
    fn is_full(&self) -> bool {
        matches!(self.job, Job::Forward { .. }) && self.chosen.len() >= FORWARD_LIMIT
    }

    fn drop_chosen(&mut self, jid: &str, cx: &mut Context<Self>) {
        self.chosen.retain(|c| c.jid != jid);
        (self.error, self.refused) = (None, false);
        cx.notify();
    }

    /// From the name of a new group to its members again.
    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.naming = false;
        self.query.update(cx, |q, cx| q.focus(window, cx));
        cx.notify()
    }

    fn go(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.chosen.is_empty() {
            return;
        }
        let to: Vec<String> = self.chosen.iter().map(|c| c.jid.clone()).collect();
        let hub = cx.hub();
        match &self.job {
            Job::NewGroup if !self.naming => {
                self.naming = true;
                self.name.update(cx, |n, cx| n.focus(window, cx));
                cx.notify();
                return;
            }
            Job::NewGroup => {
                let subject = self.name.read(cx).value().trim().to_owned();
                if subject.is_empty() || subject.chars().count() > LONGEST_SUBJECT {
                    return;
                }
                hub.read(cx).send(Command::CreateGroup { subject, members: to });
                nav::toast(nav::Toast::new("Creating the group").icon("users-three"), window, cx);
            }
            Job::Forward { chat, ids } => {
                let text = match self.chosen.as_slice() {
                    [one] => format!("Forwarded to {}", private(&one.name, cx)),
                    many => format!("Forwarded to {}", fmt::plural(many.len(), "chat")),
                };
                hub.read(cx).send(Command::Forward { from: chat.clone(), ids: ids.clone(), to });
                nav::toast(nav::Toast::new(text).icon("share-fat"), window, cx);
            }
            Job::Members { group } => {
                let change = GroupChange::Members(MemberChange::Add, to);
                hub.read(cx).send(Command::ChangeGroup { group: group.clone(), change });
            }
            Job::NewChat | Job::Contact { .. } => return,
        }
        cx.emit(DismissEvent)
    }

    fn row(&self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.look().t.clone();
        let Some(item) = self.items.get(i) else { return div().into_any_element() };
        let sign = |name: &str| {
            div()
                .size(px(36.))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .rounded(px(18.))
                .bg(t.accent.opacity(0.16))
                .child(icon(name, 18., t.accent_ink))
                .into_any_element()
        };
        let (face, name, about): (AnyElement, SharedString, SharedString) = match item {
            Item::Group => (sign("users-three"), "New group".into(), "Choose people, then a name".into()),
            Item::Number => (sign("hash"), "Message a number".into(), "Somebody who is not in your contacts".into()),
            Item::Link => (sign("link"), "Join with invite link".into(), "Paste a link to a group".into()),
            Item::Lookup(d) => (sign("phone"), phone_label(d).into(), if self.looking.is_some() { "Looking it up" } else { "Message this number" }.into()),
            Item::Join(_) => (sign("users-three"), "Join this group".into(), "Opens the group from the link".into()),
            Item::Person(p) => (
                avatar(&p.jid, &p.name, p.avatar.as_deref(), 36.).into_any_element(),
                private(&p.name, cx).into(),
                private(&p.about, cx).lines().next().unwrap_or_default().to_owned().into(),
            ),
        };
        let many = self.job.many();
        let on = matches!(item, Item::Person(p) if self.chosen.iter().any(|c| c.jid == p.jid));
        let q = self.query.read(cx).value().to_string();
        let hover = t.hover;
        let over = self.is_full() && !on;
        row()
            .id(("choice", i))
            .h(px(ROW))
            .w_full()
            .px(px(8.))
            .gap(px(12.))
            .rounded(px(10.))
            .cursor_pointer()
            .role(if many { Role::CheckBox } else { Role::ListItem })
            .aria_label(name.clone())
            .when(many, |el| el.aria_toggled(on.into()))
            .when(self.at == i, |el| el.bg(t.press))
            .when(self.at != i, |el| el.hover(move |s| s.bg(hover)))
            .child(face)
            .child(
                grow()
                    .child(
                        div()
                            .text_size(px(14.))
                            .line_height(px(19.))
                            .font_weight(FontWeight::MEDIUM)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(marked(&name, &q, cx)),
                    )
                    .when(!about.is_empty(), |el| el.child(hint(about, cx).overflow_hidden().whitespace_nowrap().text_ellipsis())),
            )
            .when(matches!(item, Item::Lookup(_)) && self.looking.is_some(), |el| el.child(spinner(16., t.accent_ink, cx)))
            .when(many, |el| el.child(tick(on, cx)))
            .when(over, |el| el.opacity(0.45))
            .on_click(cx.listener(move |this, _, window, cx| this.pick(i, window, cx)))
            .into_any_element()
    }

    fn chips(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.look().t.clone();
        row()
            .id("chosen")
            .flex_wrap()
            .gap(px(6.))
            .max_h(px(96.))
            .overflow_y_scroll()
            .children(self.chosen.iter().enumerate().map(|(i, p)| {
                let jid = p.jid.clone();
                chip(("chosen", i), "", true, cx)
                    .pl(px(2.))
                    .pr(px(8.))
                    .aria_label(format!("Remove {}", p.name))
                    .child(avatar(&p.jid, &p.name, p.avatar.as_deref(), 22.))
                    .child(div().max_w(px(130.)).overflow_hidden().text_ellipsis().child(shown(&p.name, cx)))
                    .child(icon("x-bold", 10., t.accent_ink))
                    .on_click(cx.listener(move |this, _, _, cx| this.drop_chosen(&jid, cx)))
            }))
            .into_any_element()
    }
}

/// A round check mark, empty or filled.
pub fn tick(on: bool, cx: &App) -> gpui::Div {
    let t = &cx.look().t;
    div()
        .size(px(20.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(10.))
        .border_1()
        .map(|el| if on { el.bg(t.accent).border_color(t.accent).child(icon("check-bold", 11., t.accent_text)) } else { el.border_color(t.text3) })
}

impl Render for Choose {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let room = f32::from(window.viewport_size().height) - 340.;
        // As high as everybody needs, whoever the search leaves, so that nothing moves while it is typed in.
        let most = self.all.len() + if self.job == Job::NewChat { 3 } else { 0 };
        let height = (most.max(4) as f32 * ROW).min(room.clamp(ROW * 2., ROW * 6.5));
        let n = self.chosen.len();
        let body = if self.naming {
            let name = self.name.read(cx).value();
            let long = name.trim().chars().count() > LONGEST_SUBJECT;
            dialog("Name the group", 420., cx)
                .child(field(&self.name, Some("users-three"), cx))
                .when_some(long.then(|| problem("A group name can have up to 100 characters.", cx)), |d, p| d.child(p))
                .child(heading(fmt::plural(n, "member"), cx))
                .child(self.chips(cx))
                .action(button("back", "Back").on_click(cx.listener(|this, _, window, cx| this.back(window, cx))))
                .action(
                    button("create", "Create group")
                        .primary()
                        .disabled(name.trim().is_empty() || long || n == 0)
                        .on_click(cx.listener(|this, _, window, cx| this.go(window, cx))),
                )
        } else {
            let list: AnyElement = if self.items.is_empty() {
                let (title, text) = if self.all.is_empty() {
                    ("No contacts yet", "People appear here once your phone has shared them.")
                } else {
                    ("Nobody found", "Try another name, or type a full phone number with its country code.")
                };
                div().h(px(height)).mb(px(-BODY_END)).child(empty("magnifying-glass", title, text, cx)).into_any_element()
            } else {
                uniform_list("people", self.items.len(), cx.processor(|this, range: std::ops::Range<usize>, _, cx| range.map(|i| this.row(i, cx)).collect::<Vec<_>>()))
                    .track_scroll(&self.scroll)
                    .h(px(height))
                    .pb(px(LIST_END))
                    .mx(px(-8.))
                    .mb(px(-BODY_END))
                    .into_any_element()
            };
            let mut d = dialog(self.job.title(), 420., cx).child(field(&self.query, Some("magnifying-glass"), cx));
            if n > 0 {
                d = d.child(self.chips(cx));
            }
            if let Some(e) = self.error.clone() {
                d = d.child(problem(e, cx));
            }
            if self.is_full() {
                let most = format!("You can forward to {FORWARD_LIMIT} chats at a time.");
                d = d.child(if self.refused { problem(format!("{most} Remove one to choose another."), cx) } else { hint(most, cx).into_any_element() });
            }
            d = d.child(list);
            if self.job.many() {
                let label = match &self.job {
                    Job::NewGroup => "Next".to_owned(),
                    Job::Members { .. } => format!("Add {}", if n > 0 { fmt::plural(n, "member") } else { "members".into() }),
                    _ if n > 1 => format!("Forward to {n}"),
                    _ => "Forward".to_owned(),
                };
                d = d.action(cancel(cx)).action(
                    button("go", label).primary().disabled(n == 0).on_click(cx.listener(|this, _, window, cx| this.go(window, cx))),
                );
            }
            d
        };
        div()
            // Escape in the second step goes back to the first, and nobody chosen is lost.
            .when(self.naming, |el| {
                el.capture_action(cx.listener(|this, _: &Escape, window, cx| {
                    cx.stop_propagation();
                    this.back(window, cx)
                }))
                .on_action(cx.listener(|this, _: &Close, window, cx| this.back(window, cx)))
            })
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                if !this.naming {
                    this.step(1, cx);
                    cx.stop_propagation()
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                if !this.naming {
                    this.step(-1, cx);
                    cx.stop_propagation()
                }
            }))
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(jid: &str, name: &str) -> Person {
        Person { jid: jid.into(), name: name.into(), about: String::new(), avatar: None }
    }

    #[test]
    fn numbers_are_recognised_however_they_are_written() {
        assert_eq!(phone_digits("+31 6 1234-5678").as_deref(), Some("31612345678"));
        assert_eq!(phone_digits("0031612345678").as_deref(), Some("31612345678"));
        assert_eq!(phone_digits("(555) 123.4567").as_deref(), Some("5551234567"));
        assert_eq!(phone_digits("Maya 612345678"), None);
        assert_eq!(phone_digits("12345"), None);
    }

    #[test]
    fn invite_links() {
        assert_eq!(invite_code("https://chat.whatsapp.com/ABCDEFGHIJKLMNOPQRSTUV?x=1").as_deref(), Some("ABCDEFGHIJKLMNOPQRSTUV"));
        assert_eq!(invite_code("chat.whatsapp.com/invite/ABCDEFGHIJKLMNOPQRSTUV").as_deref(), Some("ABCDEFGHIJKLMNOPQRSTUV"));
        assert_eq!(invite_code("https://example.com/ABCDEFGHIJKLMNOPQRSTUV"), None);
        assert_eq!(invite_code("chat.whatsapp.com/short"), None);
    }

    #[test]
    fn the_start_of_a_name_comes_before_its_middle() {
        let all = [person("1@s.whatsapp.net", "Joanna"), person("2@s.whatsapp.net", "Mary Ann"), person("316123@s.whatsapp.net", "Anna")];
        let names = |q: &str| matching(&all, q).into_iter().map(|p| p.name).collect::<Vec<_>>();
        assert_eq!(names("ann"), ["Anna", "Mary Ann", "Joanna"]);
        assert_eq!(names("6123"), ["Anna"]);
        assert_eq!(names("ánna"), ["Anna", "Joanna"]);
        assert_eq!(names("").len(), 3);
    }
}
