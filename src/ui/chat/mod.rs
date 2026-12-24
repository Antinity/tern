//! One conversation: header, messages, composer.

pub mod composer;

mod bubble;
mod card;
mod dates;
mod delete;
mod flow;
pub(crate) mod media;
mod outline;
mod pick;
mod select;
pub mod text;
pub mod wallpaper;
mod who;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, App, AppContext, Bounds, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, Hsla,
    InteractiveElement, IntoElement, KeyDownEvent, ListAlignment, ListOffset, ListState, ParentElement, Pixels, Render, Rgba, Role, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Task, Window, canvas, div, prelude::FluentBuilder, px,
};
use gpui_component::input::{InputEvent, InputState, MovePageDown, MovePageUp, MoveToEnd, MoveToStart};

use self::bubble::{Ctx, State};
use self::composer::{Composer, ComposerEvent};
use crate::hub::{ActiveHub, Hub, HubEvent};
use crate::model::*;
use crate::motion;
use crate::settings::ActiveSettings;
use crate::theme::{ActiveLook, ComposerStyle, Look};
use crate::ui::info::Page;
use crate::ui::kit::*;
use crate::ui::nav::{Menu, MenuAt, Toast};
use crate::ui::picker::{self, Picked, Picker};
use crate::ui::glass::{self, Part};
use crate::ui::settings::steady;
use crate::ui::shell::{captions_width, chat_captions_width, lights_width};
use crate::ui::sidebar::row::{ask_clear, ask_delete, ask_leave, has_left};
use crate::ui::{ArchiveChat, GoToDay, PinChat, SearchChat, ToggleInfo, call, dialogs, extras, fmt, keys, nav, offline, popout};
use crate::wa::Command;

/// How much further out than its content a highlight reaches.
const REACH: f32 = 8.;
const PAGE: usize = 80;
/// More is read when only this many rows are left in the direction of scrolling.
const AHEAD: usize = 14;
/// How much of what is on screen a key moves; the rest stays, to find one's place by.
const STEP: f32 = 0.86;
/// The search looks things up once nothing was typed for this long.
const TYPED: Duration = Duration::from_millis(120);
/// Messages closer together than this look like one breath.
const RUN: i64 = 5 * 60;
const ALBUM: i64 = 2 * 60;
const EDIT_WINDOW: i64 = 15 * 60;

/// Paints a translucent colour onto an opaque one, for things that overlap others.
pub(super) fn over(top: Hsla, below: Hsla) -> Hsla {
    let (a, b): (Rgba, Rgba) = (top.into(), below.into());
    let mix = |x: f32, y: f32| x * a.a + y * (1. - a.a);
    Rgba { r: mix(a.r, b.r), g: mix(a.g, b.g), b: mix(a.b, b.b), a: 1. }.into()
}

// ---- rows -------------------------------------------------------------------------------------

/// One entry of the list. Messages are referred to by position in `msgs`.
#[derive(Clone, Debug, PartialEq)]
enum Row {
    Top,
    Day(i64),
    Unread(usize),
    Notice(usize),
    Msg { at: usize, count: usize, first: bool, last: bool },
}

impl Row {
    fn key(&self, msgs: &[Arc<Message>]) -> String {
        match self {
            Row::Top => "top".into(),
            Row::Day(ts) => format!("day {}", fmt::local(*ts).date_naive()),
            Row::Unread(_) => "unread".into(),
            Row::Notice(i) | Row::Msg { at: i, .. } => msgs[*i].id.clone(),
        }
    }
}

fn same_day(a: i64, b: i64) -> bool {
    fmt::local(a).date_naive() == fmt::local(b).date_naive()
}

fn joins_album(a: &Message, b: &Message) -> bool {
    let plain = |m: &Message| {
        matches!(m.kind, Kind::Image | Kind::Video) && m.text.is_empty() && !m.deleted && m.reactions.is_empty() && m.detail.quote.is_none() && m.status != Delivery::Failed
    };
    plain(a) && plain(b) && a.sender == b.sender && a.from_me == b.from_me && (b.ts - a.ts).abs() <= ALBUM
}

/// Turns messages into rows: days, the unread line, runs and albums. `unread` is the first unread id
/// and how many there were when the chat was opened.
fn arrange(msgs: &[Arc<Message>], unread: Option<&(String, usize)>) -> Vec<Row> {
    let mut out = vec![Row::Top];
    let mut i = 0;
    let mut day = None;
    while i < msgs.len() {
        let m = &msgs[i];
        let new_day = day.is_none_or(|d| !same_day(d, m.ts));
        if new_day {
            out.push(Row::Day(m.ts));
            day = Some(m.ts);
        }
        let line = unread.filter(|(id, _)| *id == m.id);
        if let Some((_, n)) = line {
            out.push(Row::Unread(*n));
        }
        if m.kind == Kind::Notice {
            out.push(Row::Notice(i));
            i += 1;
            continue;
        }
        let mut count = 1;
        while let Some(next) = msgs.get(i + count) {
            if !joins_album(&msgs[i + count - 1], next) || !same_day(m.ts, next.ts) || unread.is_some_and(|(id, _)| *id == next.id) {
                break;
            }
            count += 1;
        }
        if count < 3 {
            count = 1;
        }
        let run = |a: &Message, b: &Message| {
            b.kind != Kind::Notice && a.kind != Kind::Notice && a.sender == b.sender && a.from_me == b.from_me && (b.ts - a.ts).abs() < RUN && same_day(a.ts, b.ts)
        };
        let first = new_day || line.is_some() || i == 0 || !run(&msgs[i - 1], m);
        let end = i + count;
        let last = msgs.get(end).is_none_or(|n| !run(&msgs[end - 1], n) || unread.is_some_and(|(id, _)| *id == n.id));
        out.push(Row::Msg { at: i, count, first, last });
        i = end;
    }
    out
}

/// The part of `old` that has to be replaced to become `new`: (range in old, how many in new).
fn difference(old: &[String], new: &[String]) -> Option<(std::ops::Range<usize>, usize)> {
    if old == new {
        return None;
    }
    let head = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let tail = old[head..].iter().rev().zip(new[head..].iter().rev()).take_while(|(a, b)| a == b).count();
    Some((head..old.len() - tail, new.len() - head - tail))
}

// ---- messages that can still be undone ---------------------------------------------------------

/// Begins the id of a message that is not in the archive yet, because it can still be taken back.
const HELD: &str = "held-";

fn is_held(m: &Message) -> bool {
    m.id.starts_with(HELD)
}

/// What waits for its Undo to pass in this chat, as messages on their way. `known` are the ones shown now:
/// one that is among them stays the same.
fn held(jid: &str, known: &[Arc<Message>], cx: &App) -> Vec<Arc<Message>> {
    let hub = cx.hub();
    let hub = hub.read(cx);
    let of = |h: &crate::hub::Held| {
        let id = format!("{HELD}{}", h.token);
        if let Some(m) = known.iter().rev().find(|m| m.id == id) {
            return m.clone();
        }
        let w = &h.written;
        let (text, _) = composer::text::outgoing(&w.text, &composer::text::relink(&w.text, &w.people));
        let quoted = w.quote.as_ref().and_then(|id| [jid, STATUS_CHAT].iter().find_map(|chat| hub.store.message(chat, id).ok().flatten()));
        let detail = Detail {
            quote: quoted.map(|m| Quote { id: m.id, sender: m.sender, sender_name: m.sender_name, from_me: m.from_me, kind: m.kind, text: m.text }),
            mentions: w.people.iter().map(|(name, jid)| (user_of(jid).to_owned(), name.clone())).collect(),
            ..Default::default()
        };
        Arc::new(Message {
            id,
            chat: jid.to_owned(),
            sender: hub.me.jid.clone(),
            sender_name: "You".into(),
            from_me: true,
            ts: now(),
            kind: Kind::Text,
            text,
            status: Delivery::Pending,
            starred: false,
            pinned: false,
            deleted: false,
            edited: false,
            detail,
            reactions: vec![],
            votes: vec![],
            has_thumb: false,
        })
    };
    hub.held.iter().filter(|h| h.written.chat == jid).map(of).collect()
}

// ---- preview ----------------------------------------------------------------------------------

/// A few made-up messages drawn with `look`, for the appearance studio. Uses the real message
/// rendering, so what is shown is what will be.
pub fn preview(look: &Look, cx: &mut App) -> AnyElement {
    let ts = now() - now() % 3600 - 1800;
    let make = |id: &str, me: bool, minute: i64, text: &str| Message {
        id: format!("preview-{id}"),
        chat: "preview".into(),
        sender: if me { "me".into() } else { "31600000114@s.whatsapp.net".into() },
        sender_name: if me { "You".into() } else { "Lena".into() },
        from_me: me,
        ts: ts + minute * 60,
        kind: Kind::Text,
        text: text.into(),
        status: Delivery::Read,
        starred: false,
        pinned: false,
        deleted: false,
        edited: false,
        detail: Detail::default(),
        reactions: vec![],
        votes: vec![],
        has_thumb: false,
    };
    let mut plan = make("2", false, 0, "I'll bring the *big* thermos");
    plan.reactions = vec![Reaction { sender: "me".into(), sender_name: "You".into(), emoji: "❤️".into(), from_me: true }];
    let mut answer = make("3", true, 2, "Perfect, then I'll get the bread. See you at ten?");
    answer.detail.quote = Some(Quote {
        id: "preview-2".into(),
        sender: plan.sender.clone(),
        sender_name: "Lena".into(),
        from_me: false,
        kind: Kind::Text,
        text: plan.text.clone(),
    });
    let mut last = make("5", true, 9, "On my way");
    last.status = Delivery::Delivered;
    let msgs: Vec<_> = [make("1", false, 0, "Picnic tomorrow? The forecast is finally good"), plan, answer, make("4", true, 2, "The usual spot by the water"), make("6", false, 8, "Ten works 👌"), last]
        .into_iter()
        .map(Arc::new)
        .collect();
    let ctx = Ctx::new(look.clone(), None, true);
    let rows: Vec<_> = arrange(&msgs, None)
        .into_iter()
        .filter_map(|r| match r {
            Row::Msg { at, first, last, .. } => {
                let state = State { first, last, newest_own: at + 1 == msgs.len(), ..State::default() };
                Some(bubble::message(&ctx, &msgs[at], &[], &state, None, cx))
            }
            _ => None,
        })
        .collect();
    div().relative().w_full().overflow_hidden().child(wallpaper::paper(look)).child(col().relative().w_full().pt(px(6.)).pb(px(16.)).children(rows)).into_any_element()
}

// ---- calls from inside bubbles ------------------------------------------------------------------

/// While messages of a chat are being selected a click anywhere in it selects instead of opening things.
fn is_choosing(chat: &str, cx: &App) -> bool {
    cx.try_global::<Choosing>().is_some_and(|c| c.0.contains(chat))
}
fn set_choosing(chat: &str, on: bool, cx: &mut App) {
    let all = &mut cx.default_global::<Choosing>().0;
    if on { all.insert(chat.to_owned()) } else { all.remove(chat) };
}
/// The chats on screen in which messages are being selected; read by things inside bubbles.
#[derive(Default)]
struct Choosing(HashSet<String>);
impl gpui::Global for Choosing {}

/// Opens the chat with a phone number, asking WhatsApp for it when it is not known yet.
fn message_number(phone: &str, window: &mut Window, cx: &mut App) {
    let digits: String = phone.chars().filter(char::is_ascii_digit).collect();
    let jid = format!("{digits}@s.whatsapp.net");
    let hub = cx.hub();
    if hub.read(cx).chat(&jid).is_some() {
        nav::open_chat(jid, window, cx);
        return;
    }
    cx.set_global(Asked(Some(phone.to_owned())));
    hub.read(cx).send(Command::FindNumber(phone.to_owned()));
}
/// The number whose answer should open a chat; other screens look numbers up too.
struct Asked(Option<String>);
impl gpui::Global for Asked {}

// ---- quick reactions ----------------------------------------------------------------------------

struct Quick {
    message: Arc<Message>,
    at: Bounds<Pixels>,
    focus: FocusHandle,
}
impl EventEmitter<DismissEvent> for Quick {}
impl Focusable for Quick {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl Render for Quick {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.look().clone();
        let t = look.t.clone();
        let mine = self.message.reactions.iter().find(|r| r.from_me).map(|r| r.emoji.clone());
        let list = cx.settings().quick_reactions.clone();
        surface(&look).id("react").track_focus(&self.focus).role(Role::Dialog).aria_label("React").child(
            row()
                .p(px(4.))
                .gap(px(2.))
                .children(list.into_iter().enumerate().map(|(i, e)| {
                    let on = mine.as_deref() == Some(e.as_str());
                    let pick = e.clone();
                    div()
                        .id(("quick", i))
                        .size(px(36.))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .border_1()
                        .border_color(gpui::transparent_black())
                        .when(on, |el| el.bg(t.selected))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.hover))
                        .active(|s| s.bg(t.press))
                        .tab_index(0)
                        .focus_visible(ring(t.accent_ink))
                        .role(Role::Button)
                        .aria_label(format!("React with {e}"))
                        .aria_toggled(on.into())
                        .child(crate::ui::kit::emoji(e, 24.))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            bubble::react(&this.message, &pick, cx);
                            cx.emit(DismissEvent);
                        }))
                }))
                .child(icon_button("more-emoji", "plus", "More emoji").round().size(36., 18.).on_click(cx.listener(|this, _, window, cx| {
                    cx.emit(DismissEvent);
                    all_reactions(this.message.clone(), this.at, window, cx)
                }))),
        )
    }
}

/// Every emoji there is to react with, beside what they were asked from.
fn all_reactions(m: Arc<Message>, at: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
    let picker = cx.new(|cx| Picker::new(false, window, cx));
    cx.subscribe(&picker, move |_, picked: &Picked, cx| {
        if let Picked::Emoji(e) = picked {
            bubble::react(&m, e, cx)
        }
    })
    .detach();
    picker::open(picker, at, window, cx);
}

// ---- the conversation ---------------------------------------------------------------------------

struct Search {
    input: Entity<InputState>,
    query: String,
    /// Ids, newest first.
    hits: Vec<String>,
    at: usize,
    _typed: Subscription,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Past {
    /// The archive has more.
    Here,
    /// The archive is exhausted and the phone has been asked.
    Asked,
    Beginning,
}

pub struct Conversation {
    jid: String,
    ctx: Ctx,
    msgs: Vec<Arc<Message>>,
    rows: Vec<Row>,
    keys: Vec<String>,
    list: ListState,
    /// Older messages on their way up to make room.
    glide: Rc<RefCell<flow::Glide>>,
    /// How high the field that floats over the messages is, and the header where that does.
    foot: Rc<Cell<f32>>,
    head: Rc<Cell<f32>>,
    /// The first row that can be read, for this many more frames.
    top: Option<(usize, u8)>,
    unread: Option<(String, usize)>,
    past: Past,
    /// An old part of the chat is shown: the archive has newer messages than the last one here.
    below: bool,
    composer: Entity<Composer>,
    /// Has the keyboard while messages are being selected and there is no field to write in.
    focus: FocusHandle,
    chosen: Option<HashSet<String>>,
    /// The one that was selected or deselected last, where Shift+click goes on from.
    turned: Option<String>,
    /// Selected messages of a part of the chat that is not loaded any more.
    away: Vec<Arc<Message>>,
    band: Option<select::Band>,
    search: Option<Search>,
    /// Looks for what was typed last. A new one takes its place, and with it goes its answer.
    finding: Option<Task<()>>,
    flash: Option<String>,
    unflash: Option<Task<()>>,
    /// Arrived while the chat was open: these play their entrance.
    fresh: HashSet<String>,
    expanded: HashSet<String>,
    failed: HashMap<String, String>,
    hover: Option<String>,
    /// The day at the top while scrolling.
    day: Option<i64>,
    unday: Option<Task<()>>,
    /// The pointer is on it, and it stays.
    on_day: bool,
    waiting: usize,
    pin: usize,
    pins: Vec<Message>,
    opened: u64,
    /// It has a window of its own.
    alone: bool,
    /// The card with who reacted, and what the pointer is about to show or hide.
    who: Option<who::Who>,
    who_next: Option<Task<()>>,
    /// Counts the seconds of a call in this chat.
    second: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

impl Conversation {
    /// Opens a chat, at one message when `at` is given.
    pub fn new(jid: String, at: Option<String>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hub = cx.hub();
        let chat = hub.read(cx).chat(&jid);
        let unread = chat.as_ref().map_or(0, |c| c.unread as usize);
        let store = hub.read(cx).store.clone();
        let msgs = store.page_before(&jid, None, PAGE.max((unread + 30).min(600))).unwrap_or_else(|error| {
            log::error!("reading a chat: {error:#}");
            vec![]
        });
        let read = msgs.len();
        let mut msgs: Vec<Arc<Message>> = msgs.into_iter().map(Arc::new).collect();
        msgs.extend(held(&jid, &[], cx));
        // The line goes above the oldest unread message and stays there while the chat is open.
        let line = (unread > 0).then(|| msgs.iter().filter(|m| !m.from_me && m.kind != Kind::Notice).rev().take(unread).last()).flatten();
        let line = line.map(|m| (m.id.clone(), unread));
        let rows = arrange(&msgs, line.as_ref());
        let keys = rows.iter().map(|r| r.key(&msgs)).collect();
        let list = ListState::new(rows.len(), ListAlignment::Bottom, px(600.));
        if let Some(i) = rows.iter().position(|r| matches!(r, Row::Unread(_))) {
            list.scroll_to(ListOffset { item_ix: i.saturating_sub(1), offset_in_item: px(0.) });
        }
        let weak = cx.entity().downgrade();
        list.set_scroll_handler({
            let weak = weak.clone();
            move |e, _, cx| {
                // The list is still borrowed while it reports a scroll.
                let (weak, seen) = (weak.clone(), e.visible_range.clone());
                cx.defer(move |cx| {
                    weak.update(cx, |this, cx| this.scrolled(seen, cx)).ok();
                });
            }
        });
        let composer = cx.new(|cx| Composer::new(jid.clone(), window, cx));
        let subs = vec![
            cx.subscribe_in(&hub, window, Self::heard),
            cx.subscribe_in(&composer, window, |this, _, event: &ComposerEvent, window, cx| match event {
                ComposerEvent::Sent => {
                    this.go_to_end(cx);
                }
                ComposerEvent::EditLast => {
                    let last = this.msgs.iter().rev().find(|m| can_edit(m)).cloned();
                    if let Some(m) = last {
                        this.composer.update(cx, |c, cx| c.edit((*m).clone(), window, cx));
                    }
                }
            }),
        ];
        // Everything in a channel is by the channel, so its posts need no names.
        let group = !matches!(ChatKind::of(&jid), ChatKind::Direct | ChatKind::Channel);
        if group {
            hub.read(cx).send(Command::Group(jid.clone()));
        }
        set_choosing(&jid, false, cx);
        let past = if read < PAGE { Past::Asked } else { Past::Here };
        if past == Past::Asked {
            hub.read(cx).send(Command::Older(jid.clone()));
        }
        let mut this = Self {
            ctx: Ctx::new(cx.look().clone(), Some(weak), group),
            jid,
            msgs,
            rows,
            keys,
            list,
            glide: Rc::default(),
            foot: Rc::new(Cell::new(FOOT)),
            head: Rc::new(Cell::new(BAR)),
            top: None,
            unread: line,
            past,
            below: false,
            composer,
            focus: cx.focus_handle(),
            chosen: None,
            turned: None,
            away: vec![],
            band: None,
            search: None,
            finding: None,
            flash: None,
            unflash: None,
            fresh: HashSet::new(),
            expanded: HashSet::new(),
            failed: HashMap::new(),
            hover: None,
            day: None,
            unday: None,
            on_day: false,
            waiting: 0,
            pin: 0,
            pins: vec![],
            opened: now() as u64,
            alone: false,
            who: None,
            who_next: None,
            second: None,
            _subs: subs,
        };
        this.read_pins(cx);
        match at {
            Some(id) => this.reveal(&id, window, cx),
            None => {
                if let Some(i) = this.rows.iter().position(|r| matches!(r, Row::Unread(_))) {
                    this.begin_at(i.saturating_sub(1))
                }
            }
        }
        this
    }
    pub fn jid(&self) -> &str {
        &self.jid
    }
    fn is_channel(&self) -> bool {
        ChatKind::of(&self.jid) == ChatKind::Channel
    }
    /// It is all there is in its window (see `popout`).
    pub fn stand_alone(&mut self) {
        self.alone = true;
    }
    /// Another one takes over: the draft is saved now, and this one no longer changes it.
    pub fn hand_over(&mut self, cx: &mut Context<Self>) {
        self.composer.update(cx, |c, cx| c.hand_over(cx));
    }

    // ---- what happens -------------------------------------------------------------------------

    fn heard(&mut self, _: &Entity<Hub>, event: &HubEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            HubEvent::Messages(chat) if *chat == self.jid => self.refresh(cx),
            HubEvent::Held(token) if cx.hub().read(cx).held.iter().any(|h| h.token == *token && h.written.chat == self.jid) => self.refresh(cx),
            // What is not read from the archive cannot be counted there.
            HubEvent::Arrived { chat, .. } if *chat == self.jid && self.below => {
                self.waiting += 1;
                cx.notify();
            }
            HubEvent::Older { chat, found } if *chat == self.jid => {
                if *found {
                    self.past = Past::Here;
                    self.older(false, cx);
                } else {
                    self.past = Past::Beginning;
                    self.list.remeasure_items(0..1);
                }
                cx.notify();
            }
            HubEvent::DownloadFailed { chat, id, error } if *chat == self.jid => {
                self.failed.insert(id.clone(), error.clone());
                self.hold(id);
                self.remeasure(id);
                cx.notify();
            }
            HubEvent::Number { query, jid } => {
                let ours = cx.try_global::<Asked>().is_some_and(|a| a.0.as_ref() == Some(query));
                if ours {
                    cx.set_global(Asked(None));
                    match jid {
                        Some(jid) => nav::open_chat(jid.clone(), window, cx),
                        None => nav::toast(Toast::error("This number is not on WhatsApp."), window, cx),
                    }
                }
            }
            // It was unfollowed, here or on the phone.
            HubEvent::Chats if self.is_channel() && cx.hub().read(cx).channel(&self.jid).is_none() => {
                nav::shell(window, cx, |s, window, cx| s.close_chat(window, cx))
            }
            HubEvent::Chats => {
                self.ctx.faces.borrow_mut().clear();
                cx.notify();
            }
            HubEvent::Activity(chat) | HubEvent::Presence(chat) | HubEvent::Group(chat) if *chat == self.jid => cx.notify(),
            HubEvent::Voice | HubEvent::Connection | HubEvent::Call => cx.notify(),
            _ => {}
        }
    }

    fn read_pins(&mut self, cx: &App) {
        self.pins = cx.hub().read(cx).store.pinned_messages(&self.jid).unwrap_or_default();
        self.pin = self.pin.min(self.pins.len().saturating_sub(1));
    }

    fn at_end(&self) -> bool {
        self.list.is_scrolled_to_end() == Some(true) || self.list.logical_scroll_top().item_ix >= self.rows.len()
    }

    /// The last row is about to change its height because of `id`: the ones above will glide.
    fn hold(&self, id: &str) {
        if self.at_end() && self.row_of(id) == self.rows.len().checked_sub(1) {
            self.glide.borrow_mut().hold(&self.keys);
        }
    }

    /// Reads the shown part of the chat again and changes only what is different.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let hub = cx.hub();
        let store = hub.read(cx).store.clone();
        let filed = self.msgs.iter().rev().find(|m| !is_held(m));
        let next = match (self.msgs.first(), filed) {
            (Some(first), Some(last)) if self.below => store.page_between(&self.jid, first.ts, last.ts),
            (Some(first), Some(_)) => store.page_from(&self.jid, first.ts),
            _ => store.page_before(&self.jid, None, PAGE),
        };
        let next = match next {
            Ok(next) => next,
            Err(error) => {
                log::error!("reading a chat: {error:#}");
                return;
            }
        };
        let was_end = self.at_end();
        let known: HashMap<&str, &Arc<Message>> = self.msgs.iter().map(|m| (m.id.as_str(), m)).collect();
        let newest = filed.map_or(0, |m| m.ts);
        let mut arrived = vec![];
        let next: Vec<Arc<Message>> = next
            .into_iter()
            .map(|m| match known.get(m.id.as_str()) {
                Some(old) if ***old == m => (*old).clone(),
                Some(_) => Arc::new(m),
                None => {
                    if m.ts >= newest {
                        arrived.push((m.id.clone(), m.from_me));
                    }
                    Arc::new(m)
                }
            })
            .collect();
        let held = if self.below { vec![] } else { held(&self.jid, &self.msgs, cx) };
        arrived.extend(held.iter().filter(|m| !known.contains_key(m.id.as_str())).map(|m| (m.id.clone(), true)));
        let next: Vec<_> = next.into_iter().chain(held).collect();
        // My own message changes its id once the server has it, or once it cannot be undone any more;
        // that must not look like a new one.
        let gone: Vec<&Arc<Message>> = self.msgs.iter().filter(|m| m.from_me && m.status == Delivery::Pending).collect();
        for (id, me) in &arrived {
            let renamed = *me && gone.iter().any(|g| next.iter().any(|n| n.id == *id && n.text == g.text && n.kind == g.kind) && !next.iter().any(|n| n.id == g.id));
            if !renamed {
                self.fresh.insert(id.clone());
            }
        }
        for m in &next {
            if m.has_thumb && matches!(self.ctx.thumbs.borrow().get(&m.id), Some(None)) {
                self.ctx.thumbs.borrow_mut().remove(&m.id);
            }
            if m.detail.media.as_ref().is_some_and(|x| x.path.is_some()) {
                self.failed.remove(&m.id);
            }
        }
        // What is missing now has been deleted, unlike what is left behind on the way to another part of the chat.
        let away: HashSet<String> = self.away.iter().map(|m| m.id.clone()).collect();
        self.replace(next);
        self.away.retain(|m| away.contains(&m.id));
        self.read_pins(cx);
        // One that was shown already does not take whoever has scrolled up back to the end.
        let mine = arrived.iter().any(|(id, me)| *me && self.fresh.contains(id));
        let others = arrived.iter().filter(|a| !a.1).count();
        if mine {
            self.go_to_end(cx);
        } else if was_end && !self.below {
            self.list.scroll_to_end();
        } else {
            self.waiting += others;
        }
        cx.notify();
    }

    /// Puts new messages in place without moving what is being read.
    fn replace(&mut self, msgs: Vec<Arc<Message>>) {
        let rows = arrange(&msgs, self.unread.as_ref());
        let keys: Vec<String> = rows.iter().map(|r| r.key(&msgs)).collect();
        let top = self.list.logical_scroll_top();
        let anchor = self.keys.get(top.item_ix).cloned();
        let old: HashMap<&str, usize> = self.keys.iter().enumerate().map(|(i, k)| (k.as_str(), i)).collect();
        let shape = |rows: &[Row], msgs: &[Arc<Message>], i: usize| match &rows[i] {
            Row::Msg { at, count, first, last } => (msgs[*at..at + count].to_vec(), *first, *last),
            Row::Notice(at) => (vec![msgs[*at].clone()], false, false),
            _ => (vec![], false, false),
        };
        let changed: Vec<usize> = (0..rows.len())
            .filter(|&i| {
                old.get(keys[i].as_str()).is_some_and(|&o| {
                    let (a, b) = (shape(&self.rows, &self.msgs, o), shape(&rows, &msgs, i));
                    a.1 != b.1 || a.2 != b.2 || a.0.len() != b.0.len() || a.0.iter().zip(&b.0).any(|(x, y)| !Arc::ptr_eq(x, y))
                })
            })
            .collect();
        // Something new at the end, or a last row that changed, pushes the older ones up.
        let pushes = self.keys.last() != keys.last() || changed.last() == rows.len().checked_sub(1).as_ref();
        if pushes && self.at_end() {
            self.glide.borrow_mut().hold(&self.keys);
        }
        if let Some((range, n)) = difference(&self.keys, &keys) {
            self.list.splice(range, n);
            if let Some(i) = anchor.and_then(|k| keys.iter().position(|x| *x == k)) {
                self.list.scroll_to(ListOffset { item_ix: i, offset_in_item: top.offset_in_item });
            }
        }
        for i in changed {
            self.list.remeasure_items(i..i + 1);
        }
        let mut picked = self.picked();
        if !picked.is_empty() {
            let here: HashSet<&str> = msgs.iter().map(|m| m.id.as_str()).collect();
            picked.retain(|m| !here.contains(m.id.as_str()));
        }
        self.away = picked;
        // The row that begins below the header has another number now.
        self.top = self.top.and_then(|(row, frames)| {
            let key = self.keys.get(row)?;
            Some((keys.iter().position(|k| k == key)?, frames))
        });
        (self.msgs, self.rows, self.keys) = (msgs, rows, keys);
    }

    /// Reads on towards the oldest message. Those that are not here are asked for when somebody has `scrolled` there,
    /// and otherwise only while there is too little to scroll in: a chat must not fetch all it ever was by itself.
    fn older(&mut self, scrolled: bool, cx: &mut Context<Self>) {
        if self.past != Past::Here {
            return;
        }
        let hub = cx.hub();
        let store = hub.read(cx).store.clone();
        let before = self.msgs.first().map(|m| (m.ts, m.id.clone()));
        let page = store.page_before(&self.jid, before.as_ref().map(|(ts, id)| (*ts, id.as_str())), PAGE).unwrap_or_default();
        if page.len() < PAGE && (scrolled || self.msgs.len() + page.len() < AHEAD) {
            self.past = Past::Asked;
            hub.read(cx).send(Command::Older(self.jid.clone()));
        }
        if !page.is_empty() {
            let all = page.into_iter().map(Arc::new).chain(self.msgs.iter().cloned()).collect();
            self.replace(all);
        }
        cx.notify();
    }

    /// Reads on towards the newest message when an old part of the chat is shown.
    fn newer(&mut self, cx: &mut Context<Self>) {
        let Some(last) = self.msgs.last().filter(|_| self.below) else { return };
        let page = cx.hub().read(cx).store.page_after(&self.jid, Some((last.ts, &last.id)), PAGE).unwrap_or_default();
        self.below = page.len() == PAGE;
        // At its end the list would run along with what is added there; it has to stay with what is read.
        if self.list.logical_scroll_top().item_ix >= self.rows.len()
            && let Some((row, hidden)) = self.glide.borrow().top(self.list.viewport_bounds())
        {
            self.list.scroll_to(ListOffset { item_ix: row, offset_in_item: px(hidden) });
        }
        let mut all = self.msgs.clone();
        all.extend(page.into_iter().map(Arc::new));
        self.show(all, cx);
        cx.notify();
    }

    /// [`Self::replace`], with what can still be undone behind the newest message.
    fn show(&mut self, mut all: Vec<Arc<Message>>, cx: &App) {
        if !self.below {
            all.extend(held(&self.jid, &self.msgs, cx));
        }
        self.replace(all);
    }

    /// `seen` are the rows on screen.
    fn scrolled(&mut self, seen: Range<usize>, cx: &mut Context<Self>) {
        self.top = None;
        // What the card stood beside has moved away.
        (self.who, self.who_next) = (None, None);
        let Range { start: mut top, mut end } = seen;
        if top < AHEAD && self.past == Past::Here {
            let before = self.rows.len();
            self.older(true, cx);
            let more = self.rows.len().saturating_sub(before);
            (top, end) = (top + more, end + more);
        }
        if self.below && end + AHEAD > self.rows.len() {
            self.newer(cx);
        }
        if self.at_end() && !self.below {
            self.waiting = 0;
        }
        self.day = self.rows.iter().skip(top).find_map(|r| self.day_of_row(r));
        self.hide_day(cx);
        cx.notify();
    }

    /// Takes the day away that floats over the messages, once nothing has moved for a moment.
    fn hide_day(&mut self, cx: &mut Context<Self>) {
        self.unday = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(1100)).await;
            this.update(cx, |this, cx| {
                if !this.on_day {
                    this.day = None;
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    fn go_to_end(&mut self, cx: &mut Context<Self>) {
        self.top = None;
        self.waiting = 0;
        if self.below {
            let page = cx.hub().read(cx).store.page_before(&self.jid, None, PAGE).unwrap_or_default();
            (self.below, self.past) = (false, Past::Here);
            self.show(page.into_iter().map(Arc::new).collect(), cx);
        }
        self.list.scroll_to_end();
        cx.notify();
    }

    /// The first message there is on this computer.
    fn go_to_start(&mut self, cx: &mut Context<Self>) {
        if self.past == Past::Here {
            let page = cx.hub().read(cx).store.page_after(&self.jid, None, PAGE).unwrap_or_default();
            if page.first().is_some_and(|m| self.row_of(&m.id).is_none()) {
                self.below = page.len() == PAGE;
                self.show(page.into_iter().map(Arc::new).collect(), cx);
            }
        }
        self.list.scroll_to(ListOffset { item_ix: 0, offset_in_item: px(0.) });
        self.scrolled(0..1, cx);
    }

    /// How much of the upper end of the messages the header lies over.
    fn head_height(&self) -> f32 {
        if glass::is_on(&self.ctx.look) { self.head.get() } else { 0. }
    }

    /// Where messages can be read: the list without what the header lies over.
    fn view(&self) -> Bounds<Pixels> {
        let mut view = self.list.viewport_bounds();
        let head = px(self.head_height()).min(view.size.height);
        view.origin.y += head;
        view.size.height -= head;
        view
    }

    /// Lets a row be the first that can be read. The header may only be measured in the frame after this, or grow
    /// by a pinned message, so it holds for a few.
    fn begin_at(&mut self, row: usize) {
        self.list.scroll_to(ListOffset { item_ix: row, offset_in_item: px(0.) });
        self.top = Some((row, 3));
    }

    /// Moves by about what is on screen.
    fn page(&mut self, down: bool, cx: &mut Context<Self>) {
        let view = self.list.viewport_bounds();
        let by = self.view().size.height * STEP;
        let seen = self.glide.borrow().seen(view);
        if seen.is_empty() {
            return;
        }
        if down {
            // Rows further down may not have been measured yet, so only what is on screen is counted on.
            let Some((row, hidden)) = self.glide.borrow().at(view.top() + by) else { return self.go_to_end(cx) };
            self.list.scroll_to(ListOffset { item_ix: row, offset_in_item: px(hidden) });
            return self.scrolled(row..row + seen.len(), cx);
        }
        // At the end the list counts from below its last row, not from the top of what is on screen.
        let ends = self.list.logical_scroll_top().item_ix >= self.rows.len();
        let by = by + if ends { view.size.height } else { px(0.) };
        // Nor does it know the heights far above: it goes as far as it knows, and then on from there.
        let known = if ends { self.list.max_offset_for_scrollbar().y + view.size.height } else { -self.list.scroll_px_offset_for_scrollbar().y };
        self.list.scroll_by(-by.min(known - px(1.)).max(px(1.)));
        let top = self.list.logical_scroll_top().item_ix;
        self.scrolled(top..top + seen.len(), cx);
    }

    /// Between which heights messages can be read: the header and the field may lie over them.
    fn in_view(&self) -> (f32, f32) {
        let view = self.view();
        (view.top().into(), self.glide.borrow().end().unwrap_or(view.bottom().into()))
    }

    /// The message a row stands for.
    fn message_of(&self, row: usize) -> Option<&Arc<Message>> {
        match self.rows.get(row)? {
            Row::Msg { at, count, .. } => self.msgs.get(at + count - 1),
            _ => None,
        }
    }

    /// The row on screen that has the keyboard, or has something in it that does.
    fn row_in_use(&self, window: &Window, cx: &App) -> Option<usize> {
        let stops = self.ctx.stops.borrow();
        let on = |row: &usize| self.message_of(*row).and_then(|m| stops.get(&m.id)).is_some_and(|stop| stop.contains_focused(window, cx));
        self.glide.borrow().seen(self.list.viewport_bounds()).find(on)
    }

    /// Takes the keyboard to the message above or below. From one that is higher than the window the rest is shown
    /// first; and where it is on none, because that has been scrolled away, it begins with what is on screen. False
    /// when the keyboard is nowhere near: the arrows belong to the message field and to every other field.
    fn walk(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let now = self.row_in_use(window, cx);
        if now.is_none() && !self.focus.is_focused(window) {
            return false;
        }
        let (above, below) = self.in_view();
        let place = |row: usize| self.glide.borrow().place(row);
        let hidden = now.and_then(place).map_or(0., |(top, bottom)| if down { bottom - below } else { above - top });
        if hidden > 1. {
            let by = hidden.min((below - above) * STEP);
            self.nudge(px(if down { by } else { -by }), self.list.viewport_bounds(), cx);
            return true;
        }
        let next = match now {
            Some(row) => next_message(&self.rows, Some(row), down),
            None => {
                let whole = |row: &usize| self.message_of(*row).is_some() && place(*row).is_some_and(|(top, bottom)| top >= above - 1. && bottom <= below + 1.);
                let mut seen = self.glide.borrow().seen(self.list.viewport_bounds());
                if down { seen.find(whole) } else { seen.rfind(whole) }
            }
        };
        if let Some((row, id)) = next.and_then(|row| Some((row, self.message_of(row)?.id.clone()))) {
            self.bring(row, down, cx);
            self.ctx.stop(&id, cx).focus(window, cx);
        }
        true
    }

    /// Scrolls no further than it takes to have a message in sight, or its beginning when it is higher than that.
    fn bring(&mut self, row: usize, from_above: bool, cx: &mut Context<Self>) {
        let (above, below) = self.in_view();
        let place = |row: usize| self.glide.borrow().place(row);
        let first = if from_above { row } else { with_heading(&self.rows, row) };
        let seen = place(row).zip(place(first)).is_some_and(|((_, bottom), (top, _))| top >= above - 1. && bottom <= below + 1.);
        if seen {
            return;
        }
        let high = place(row).map(|(top, bottom)| bottom - top).or_else(|| self.list.bounds_for_item(row).map(|b| b.size.height.into()));
        let fits = |more: f32| high.is_some_and(|high| high + more <= below - above);
        let begins = if from_above && fits(0.) {
            self.list.scroll_to_reveal_item(row);
            None
        } else {
            // More than a day and a line above a message may be too much to have both in sight.
            let first = if fits(120.) { first } else { row };
            self.begin_at(first);
            Some(self.keys[first].clone())
        };
        let (top, rows) = (self.list.logical_scroll_top().item_ix, self.glide.borrow().seen(self.list.viewport_bounds()).len());
        self.scrolled(top..top + rows, cx);
        // That may have put older messages above it.
        if let Some(first) = begins.and_then(|key| self.keys.iter().position(|k| *k == key)) {
            self.begin_at(first)
        }
    }

    /// Keys that nothing with the keyboard has used: the arrows go from message to message, Page Up and Down, and
    /// Ctrl with Home or End, move the conversation. Whoever types a letter on a message or a button means to write.
    fn on_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &e.keystroke;
        match (k.key.as_str(), k.modifiers.control) {
            (key @ ("up" | "down"), _) if !k.modifiers.modified() && self.walk(key == "down", window, cx) => {}
            ("pageup", false) => self.page(false, cx),
            ("pagedown", false) => self.page(true, cx),
            ("home", true) => self.go_to_start(cx),
            ("end", true) => self.go_to_end(cx),
            ("a", true) if self.chosen.is_some() => self.choose_all(cx),
            ("delete", false) if self.chosen.is_some() && !self.is_channel() => self.delete_picked(window, cx),
            _ => {
                let held = k.modifiers.control || k.modifiers.alt || k.modifiers.platform;
                let letter = k.key_char.clone().filter(|c| !held && !c.trim().is_empty() && !c.contains(char::is_control));
                let written = self.composer.read(cx).focus_handle(cx).contains_focused(window, cx)
                    || self.search.as_ref().is_some_and(|s| s.input.read(cx).focus_handle(cx).contains_focused(window, cx));
                let Some(letter) = letter.filter(|_| !written && self.chosen.is_none() && !self.composer.read(cx).is_closed(cx)) else { return };
                self.focus_composer(window, cx);
                self.insert(&letter, window, cx);
            }
        }
        cx.stop_propagation();
    }

    /// Whether somebody is in the middle of writing something, to which keys such as Ctrl+Home belong.
    pub fn is_writing(&self, window: &Window, cx: &App) -> bool {
        let search = self.search.as_ref().is_some_and(|s| s.input.read(cx).focus_handle(cx).is_focused(window) && !s.input.read(cx).value().is_empty());
        search || (!self.composer.read(cx).is_blank(cx) && self.composer.read(cx).focus_handle(cx).is_focused(window))
    }

    fn row_of(&self, id: &str) -> Option<usize> {
        self.rows.iter().position(|r| match r {
            Row::Msg { at, count, .. } => self.msgs[*at..at + count].iter().any(|m| m.id == id),
            Row::Notice(at) => self.msgs[*at].id == id,
            _ => false,
        })
    }
    fn remeasure(&self, id: &str) {
        if let Some(i) = self.row_of(id) {
            self.list.remeasure_items(i..i + 1);
        }
    }

    /// Loads what is around a message, unless it is there already. False when it is not on this computer.
    fn reach_for(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.row_of(id).is_none() {
            let store = cx.hub().read(cx).store.clone();
            let Some(m) = store.message(&self.jid, id).ok().flatten() else {
                nav::toast(Toast::new("That message is not on this computer").icon("info"), window, cx);
                return false;
            };
            // Only what is around it: there may be a hundred thousand messages between then and now.
            let mut all = store.page_before(&self.jid, Some((m.ts, id)), PAGE / 2).unwrap_or_default();
            let after = store.page_after(&self.jid, Some((m.ts, id)), PAGE).unwrap_or_default();
            (self.below, self.past) = (after.len() == PAGE, Past::Here);
            all.push(m);
            all.extend(after);
            self.show(all.into_iter().map(Arc::new).collect(), cx);
        }
        true
    }

    /// Scrolls to a message, loading history around it when needed, and lights it up.
    pub fn reveal(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.top = None;
        if !self.reach_for(id, window, cx) {
            return;
        }
        let Some(i) = self.row_of(id) else { return };
        self.list.scroll_to(ListOffset { item_ix: i.saturating_sub(4), offset_in_item: px(0.) });
        self.centre(id.to_owned(), 3, window, cx);
        self.light(id, cx);
    }

    fn light(&mut self, id: &str, cx: &mut Context<Self>) {
        self.flash = Some(id.to_owned());
        self.unflash = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(1200)).await;
            this.update(cx, |this, cx| {
                this.flash = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Heights are only known once drawn, so the exact place is found a frame later.
    fn centre(&self, id: String, tries: u8, window: &mut Window, cx: &mut Context<Self>) {
        cx.on_next_frame(window, move |this, window, cx| {
            let Some(i) = this.row_of(&id) else { return };
            let view = this.view();
            match this.list.bounds_for_item(i) {
                Some(b) => this.list.scroll_by(b.center().y - view.center().y),
                None => this.list.scroll_to(ListOffset { item_ix: i, offset_in_item: px(0.) }),
            }
            if tries > 0 {
                this.centre(id, tries - 1, window, cx);
            }
            cx.notify();
        });
    }

    /// Whether this is what has the keyboard here when nothing in the conversation does.
    pub fn is_around(&self, handle: &FocusHandle) -> bool {
        self.focus == *handle
    }

    pub fn focus_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.update(cx, |c, cx| c.focus(window, cx));
    }

    /// Opens the search bar of this chat.
    pub fn search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search in this chat"));
            let typed = cx.subscribe_in(&input, window, |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    let query = input.read(cx).value().trim().to_owned();
                    this.find(query, window, cx);
                }
                InputEvent::PressEnter { shift, .. } => this.step(if *shift { -1 } else { 1 }, window, cx),
                _ => {}
            });
            self.search = Some(Search { input, query: String::new(), hits: vec![], at: 0, _typed: typed });
        }
        if let Some(s) = &self.search {
            let focus = s.input.read(cx).focus_handle(cx);
            focus.focus(window, cx);
        }
        cx.notify();
    }

    /// Looks for `query` once the typing pauses, and goes to its newest hit.
    fn find(&mut self, query: String, window: &mut Window, cx: &mut Context<Self>) {
        if query.is_empty() {
            self.finding = None;
            return self.found(query, vec![], window, cx);
        }
        let store = cx.hub().read(cx).store.clone();
        let filter = crate::store::SearchFilter { chat: Some(self.jid.clone()), ..Default::default() };
        self.finding = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(TYPED).await;
            let asked = query.clone();
            let hits = cx.background_spawn(async move { store.search(&asked, &filter, 500) }).await;
            let hits = hits.unwrap_or_else(|error| {
                log::error!("searching a chat: {error:#}");
                vec![]
            });
            this.update_in(cx, |this, window, cx| this.found(query, hits, window, cx)).ok();
        }));
    }

    fn found(&mut self, query: String, mut hits: Vec<Message>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = &mut self.search else { return };
        hits.sort_by_key(|m| std::cmp::Reverse(m.ts));
        s.hits = hits.into_iter().map(|m| m.id).collect();
        s.query = query.clone();
        s.at = 0;
        self.ctx.query = query;
        let first = s.hits.first().cloned();
        if let Some(id) = first {
            self.reveal(&id, window, cx);
        }
        cx.notify();
    }

    fn step(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.search.as_mut().filter(|s| !s.hits.is_empty()) else { return };
        s.at = (s.at as isize + by).rem_euclid(s.hits.len() as isize) as usize;
        let id = s.hits[s.at].clone();
        self.reveal(&id, window, cx);
    }

    fn end_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        (self.search, self.finding) = (None, None);
        self.ctx.query.clear();
        self.focus_composer(window, cx);
        cx.notify();
    }

    /// Puts text into the composer at the cursor.
    pub fn insert(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.update(cx, |c, cx| c.insert(text, window, cx));
    }
    /// Puts back a message that Undo kept from being sent.
    pub fn restore(&mut self, written: Written, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.update(cx, |c, cx| c.restore(written, window, cx));
        self.refresh(cx);
    }
    /// Files, a recording or a change to a message are waiting here to be sent.
    pub fn is_busy(&self, cx: &App) -> bool {
        self.composer.read(cx).is_busy()
    }
    /// Why files cannot be sent here, if they cannot.
    pub fn no_files(&self, cx: &App) -> Option<String> {
        self.composer.read(cx).why_closed(cx)
    }
    /// Offers files for sending, with a preview. That is above the field, which selecting messages takes away.
    pub fn attach(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.stop_choosing(window, cx);
        self.composer.update(cx, |c, cx| c.attach(paths, window, cx));
    }
    /// [`Self::attach`] for a picture Tern has just made, which goes again when it is not sent.
    pub fn attach_own(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.stop_choosing(window, cx);
        self.composer.update(cx, |c, cx| c.attach_own(path, window, cx));
    }
    fn stop_choosing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.chosen.is_some() {
            self.choose(None, window, cx);
        }
    }
    /// Leaves the innermost mode (selection, search, reply, edit). False when there was none.
    pub fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.drop_band(window, cx) {
            return true;
        }
        if self.who.take().is_some() {
            cx.notify();
            return true;
        }
        if self.chosen.is_some() {
            self.choose(None, window, cx);
            return true;
        }
        if self.search.is_some() {
            self.end_search(window, cx);
            return true;
        }
        // From a message back to writing, before anything is given up there.
        if self.ctx.on.is_some() && !self.composer.read(cx).is_closed(cx) {
            self.focus_composer(window, cx);
            return true;
        }
        self.composer.update(cx, |c, cx| c.escape(window, cx))
    }

    // ---- called by bubbles ----------------------------------------------------------------------

    fn hovered(&mut self, id: String, on: bool, cx: &mut Context<Self>) {
        if on {
            self.hover = Some(id);
        } else if self.hover.as_deref() == Some(&id) {
            self.hover = None;
        } else {
            return;
        }
        cx.notify();
    }
    fn expand(&mut self, id: String, cx: &mut Context<Self>) {
        self.hold(&id);
        self.remeasure(&id);
        self.expanded.insert(id);
        cx.notify();
    }
    fn reply(&mut self, m: &Arc<Message>, window: &mut Window, cx: &mut Context<Self>) {
        // Also asked for by a double click.
        if !can(m, self.ctx.group).reply {
            return;
        }
        let m = (**m).clone();
        self.composer.update(cx, |c, cx| {
            c.reply_to(m, window, cx);
            c.focus(window, cx)
        });
    }
    fn quick_reactions(&mut self, m: &Arc<Message>, at: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.new(|cx| Quick { message: m.clone(), at, focus: cx.focus_handle() });
        nav::popover(view, at, window, cx);
    }
    /// A message with the others of its album, which are drawn as one.
    fn together(&self, id: &str) -> Vec<Arc<Message>> {
        match self.row_of(id).map(|i| &self.rows[i]) {
            Some(Row::Msg { at, count, .. }) => self.msgs[*at..at + count].to_vec(),
            _ => vec![],
        }
    }
    /// Who chose this option of a poll, in words.
    fn voters(&self, id: &str, option: &str) -> String {
        let votes = self.msgs.iter().find(|m| m.id == id).map(|m| m.votes.as_slice()).unwrap_or_default();
        media::voters(votes, option)
    }

    /// The menu of a message, or of an album as a whole.
    fn menu(&mut self, m: &Arc<Message>, at: MenuAt, window: &mut Window, cx: &mut Context<Self>) {
        if is_held(m) {
            return self.held_menu(m, at, window, cx);
        }
        let all = self.together(&m.id);
        if all.len() < 2 {
            return self.menu_of_one(m, at, window, cx);
        }
        let to_forward: Vec<String> = all.iter().map(|m| m.id.clone()).collect();
        let (chat, last, view) = (m.chat.clone(), m.clone(), cx.entity().downgrade());
        let starred = all.iter().all(|m| m.starred);
        let (to_star, to_choose, to_delete) = (to_forward.clone(), m.id.clone(), all.clone());
        let (view2, chat2) = (view.clone(), chat.clone());
        let can = can(m, self.ctx.group);
        let menu = Menu::new()
            .label(bubble::in_album(&all))
            .when(can.reply, |menu| {
                menu.item("arrow-bend-up-left", "Reply", move |window, cx| {
                    view.update(cx, |v, cx| v.reply(&last, window, cx)).ok();
                })
            })
            .item("share-fat", "Forward", move |window, cx| dialogs::forward(chat.clone(), to_forward.clone(), window, cx))
            .item("star", if starred { "Remove stars" } else { "Star" }, move |_, cx| {
                for id in &to_star {
                    cx.hub().read(cx).send(Command::Star { chat: chat2.clone(), id: id.clone(), on: !starred });
                }
            })
            .item("check-square", "Select", move |window, cx| {
                view2.update(cx, |v, cx| v.choose_from(&to_choose, window, cx)).ok();
            })
            .when(can.delete, |menu| menu.line().item("trash", "Delete", move |window, cx| delete::ask(to_delete.clone(), window, cx)).danger());
        nav::menu(menu, at, window, cx);
    }

    /// For a message that can still be taken back there is little else to do.
    fn held_menu(&mut self, m: &Arc<Message>, at: MenuAt, window: &mut Window, cx: &mut Context<Self>) {
        let (id, words, view) = (m.id.clone(), name_text(m), cx.entity().downgrade());
        let menu = Menu::new()
            .item("arrow-counter-clockwise", "Undo sending", move |window, cx| {
                let token = id.trim_start_matches(HELD).parse().unwrap_or_default();
                if let Some(written) = cx.hub().update(cx, |h, cx| h.take_back(token, cx)) {
                    view.update(cx, |v, cx| v.restore(written, window, cx)).ok();
                }
            })
            .item("copy", "Copy", move |window, cx| nav::copy(words.clone(), "Message", window, cx));
        nav::menu(menu, at, window, cx);
    }

    fn menu_of_one(&mut self, m: &Arc<Message>, at: MenuAt, window: &mut Window, cx: &mut Context<Self>) {
        let s = cx.settings();
        let quick: Vec<SharedString> = s.quick_reactions.iter().cloned().map(Into::into).collect();
        let mine = m.reactions.iter().find(|r| r.from_me).map(|r| SharedString::from(r.emoji.clone()));
        let live = !m.deleted;
        let (chat, id) = (m.chat.clone(), m.id.clone());
        let file = m.detail.media.as_ref().and_then(|x| x.path.clone()).filter(|_| m.kind.can_be_kept());
        let send = |c: Command| move |_: &mut Window, cx: &mut App| cx.hub().read(cx).send(c.clone());
        let link = text::parse(&m.text, &[]).into_iter().flat_map(|b| b.spans).find_map(|s| match s.link {
            Some(text::Target::Url(u)) => Some(u),
            _ => None,
        });
        // What stands for a message that cannot be read is not its text.
        let words = if m.kind == Kind::Unsupported { String::new() } else { name_text(m) };
        let view = cx.entity().downgrade();
        let on_view = |f: fn(&mut Conversation, &Arc<Message>, &mut Window, &mut Context<Conversation>)| {
            let (view, m) = (view.clone(), m.clone());
            move |window: &mut Window, cx: &mut App| {
                view.update(cx, |v, cx| f(v, &m, window, cx)).ok();
            }
        };
        let (c1, i1, m1, m2) = (chat.clone(), id.clone(), m.clone(), m.clone());
        let can = can(m, self.ctx.group);
        let author = m.sender.clone();
        let menu = Menu::new()
            .when(live, |menu| {
                let (m, all) = (m.clone(), m.clone());
                let pick = move |e: SharedString, _: &mut Window, cx: &mut App| {
                    let c = Command::React { chat: m.chat.clone(), id: m.id.clone(), emoji: e.to_string() };
                    cx.hub().read(cx).send(c)
                };
                menu.emoji(quick, mine, pick, move |window, cx| all_reactions(all.clone(), at.bounds(), window, cx))
            })
            .when(can.reply, |menu| menu.item("arrow-bend-up-left", "Reply", on_view(|v, m, window, cx| v.reply(m, window, cx))))
            .when(can.reply_privately, |menu| menu.item("chat-circle", "Message privately", move |window, cx| nav::open_chat(author.clone(), window, cx)))
            .when(!words.is_empty(), |menu| menu.item("copy", "Copy", move |window, cx| nav::copy(words.clone(), "Message", window, cx)))
            .when(link.is_some(), |menu| {
                let link = link.unwrap_or_default();
                menu.item("link", "Copy link", move |window, cx| nav::copy(link.clone(), "Link", window, cx))
            })
            .when(can.edit, |menu| {
                menu.item("pencil-simple", "Edit", on_view(|v, m, window, cx| {
                    let m = (**m).clone();
                    v.composer.update(cx, |c, cx| {
                        c.edit(m, window, cx);
                        c.focus(window, cx)
                    })
                }))
            })
            .when(can.keep, |menu| {
                menu.item("share-fat", "Forward", {
                    let (c, i) = (chat.clone(), id.clone());
                    move |window, cx| dialogs::forward(c.clone(), vec![i.clone()], window, cx)
                })
                .item("star", if m.starred { "Remove star" } else { "Star" }, send(Command::Star { chat: chat.clone(), id: id.clone(), on: !m.starred }))
            })
            .when(can.pin, |menu| {
                menu.item("push-pin", if m.pinned { "Unpin" } else { "Pin" }, send(Command::PinMessage { chat: chat.clone(), id: id.clone(), on: !m.pinned }))
            })
            .item("check-square", "Select", on_view(|v, m, window, cx| v.choose_from(&m.id, window, cx)))
            .when(live, |menu| {
                let (c, i) = (chat.clone(), id.clone());
                menu.item("alarm", "Remind me", move |window, cx| dialogs::remind(c.clone(), i.clone(), window, cx))
            })
            .item("info", "Info", move |window, cx| nav::info(Page::Message { chat: c1.clone(), id: i1.clone() }, window, cx))
            .when(file.is_some(), |menu| {
                let file = file.unwrap_or_default();
                menu.line()
                    .item("floppy-disk", "Save as", move |window, cx| media::save_as(&m1, window, cx))
                    .item("folder", "Show in folder", move |_, _| media::show_in_folder(&file))
            })
            .when(can.delete, |menu| menu.line().item("trash", "Delete", move |window, cx| delete::ask(vec![m2.clone()], window, cx)).danger());
        nav::menu(menu, at, window, cx);
    }

    // ---- drawing ------------------------------------------------------------------------------

    fn second_line(&self, chat: Option<&Chat>, cx: &App) -> (String, bool) {
        let hub = cx.hub();
        let hub = hub.read(cx);
        if let Some((who, what)) = hub.activity(&self.jid) {
            let does = if what == Activity::Recording { "recording a voice message…" } else { "typing…" };
            let name = if self.ctx.group { format!("{} is ", private(&hub.name(who), cx)) } else { String::new() };
            return (format!("{name}{does}"), true);
        }
        if let Some(g) = hub.groups.get(&self.jid).filter(|g| !g.members.is_empty()) {
            let names: Vec<String> = g.members.iter().map(|m| if m.me { "You".to_owned() } else { private(m.name.split(' ').next().unwrap_or(&m.name), cx) }).collect();
            return (names.join(", "), false);
        }
        if let Some(channel) = hub.channel(&self.jid) {
            return (crate::ui::lists::followers(&channel.facts), false);
        }
        match hub.presence.get(&self.jid) {
            Some(Presence::Online) => return ("online".into(), false),
            Some(Presence::LastSeen(ts)) => return (fmt::last_seen(*ts, now(), cx.settings().clock_24h), false),
            _ => {}
        }
        let what = match chat.map(|c| c.kind) {
            Some(ChatKind::Group) => "Group",
            Some(ChatKind::Channel) => "Channel",
            Some(ChatKind::Broadcast) => "Broadcast list",
            _ if hub.is_me(&self.jid) => "Notes only you can see",
            _ => {
                // Not a second time when the number is all there is for a name.
                let phone = phone_label(&self.jid);
                let known = self.jid.ends_with("@lid") || hub.name(&self.jid) == phone;
                return (if known { String::new() } else { private(&phone, cx) }, false);
            }
        };
        (what.into(), false)
    }

    /// `on_top` when this is the window of one chat, and stays in front of all others.
    fn header(&self, look: &Look, narrow: bool, on_top: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &look.t;
        let chat = cx.hub().read(cx).chat(&self.jid);
        let name = cx.hub().read(cx).name(&self.jid);
        let (line, busy) = self.second_line(chat.as_deref(), cx);
        let muted = chat.as_ref().is_some_and(|c| c.is_muted(now()));
        let online = matches!(cx.hub().read(cx).presence.get(&self.jid), Some(Presence::Online));
        let sealed = cx.hub().read(cx).channel(&self.jid).is_some_and(|c| c.facts.verified);
        let quiet = muted && !self.is_channel();
        let (jid, jid2) = (self.jid.clone(), self.jid.clone());
        let hover = t.hover;
        let left = cx.hub().read(cx).groups.get(&self.jid).is_some_and(|g| has_left(g));
        let calls = chat.as_ref().is_none_or(|c| matches!(c.kind, ChatKind::Direct | ChatKind::Group)) && !left && !cx.hub().read(cx).is_me(&self.jid);
        let call = |video: bool| {
            let jid = self.jid.clone();
            move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| call::place(&jid, video, window, cx)
        };
        // What is left for the name beside the picture, the menu, the way back and three more buttons. Where that is
        // too little to read it, the three are in the menu.
        let across = match self.list.viewport_bounds().size.width {
            width if width > px(0.) => width,
            _ => px(f32::MAX),
        };
        // In a window of its own there is no list to go back to and nothing beside it.
        let (back, captions) = if self.alone { (false, captions_width(cx)) } else { (narrow, chat_captions_width(cx)) };
        let lights = if self.alone || narrow { lights_width(self.alone, cx) } else { px(0.) };
        let tight = across - captions - px(if narrow { 270. } else { 230. }) < px(80.);
        // The button around the name reaches 6 px out to both sides, so that the picture itself is on the gutter.
        bar()
            .pl(px(if back { EDGE } else { GUTTER - 7. }) + lights)
            .pr(px(EDGE) + captions)
            .gap(px(4.))
            .when(!look.on_glass, |el| el.bg(t.panel))
            .when(back, |el| el.child(icon_button("back", "caret-left", "Back to chats").on_bar().on_click(|_, window, cx| nav::leave_chat(window, cx))))
            .child(
                grow().child(
                    row()
                        .id("who")
                        .occlude()
                        .max_w_full()
                        .w(gpui::auto())
                        .gap(px(10.))
                        .px(px(6.))
                        .py(px(4.))
                        .rounded(px(10.))
                        .border_1()
                        .border_color(gpui::transparent_black())
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover))
                        .tab_index(0)
                        .focus_visible(ring(t.accent_ink))
                        .role(Role::Button)
                        .aria_label(format!("{name}, chat info"))
                        .child(avatar(&self.jid, &name, chat.as_ref().and_then(|c| c.avatar.as_deref()), 38.).online(online, t.panel))
                        .child(
                            grow()
                                .child(
                                    row()
                                        .gap(px(5.))
                                        .child(div().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().text_size(px(15.)).line_height(px(20.)).font_weight(FontWeight::SEMIBOLD).text_color(t.text).child(shown(&name, cx)))
                                        .when(sealed, |el| el.child(crate::ui::lists::seal(16., cx)))
                                        // Most channels are, and the button below says so.
                                        .when(quiet, |el| el.child(icon("bell-slash-fill", 13., t.text3))),
                                )
                                .when(!line.is_empty(), |el| {
                                    el.child(div().overflow_hidden().whitespace_nowrap().text_ellipsis().text_size(px(12.)).line_height(px(16.)).text_color(if busy { t.accent_ink } else { t.text2 }).child(words(line)))
                                }),
                        )
                        .on_click(move |_, window, cx| nav::info(Page::Chat(jid.clone()), window, cx)),
                ),
            )
            .when(calls && !tight, |el| {
                el.child(icon_button("video-call", "video-camera", "Video call").on_bar().on_click(call(true)))
                    .child(icon_button("voice-call", "phone", "Voice call").on_bar().on_click(call(false)))
            })
            .when(!tight, |el| {
                el.child(icon_button("find", "magnifying-glass", "Search in this chat").keys(&keys::of::<SearchChat>(cx)).on_bar().active(self.search.is_some()).on_click(cx.listener(|this, _, window, cx| {
                    if this.search.is_some() { this.end_search(window, cx) } else { this.search(window, cx) }
                })))
            })
            .when(self.alone, |el| {
                let (glyph, label) = if on_top { ("push-pin-fill", "Do not keep in front") } else { ("push-pin", "Keep in front") };
                el.child(icon_button("on-top", glyph, label).on_bar().active(on_top).on_click(|_, window, cx| popout::toggle_on_top(window, cx)))
            })
            .child(icon_button("chat-menu", "dots-three-vertical", "Chat menu").on_bar().on_open(move |at, window, cx| chat_menu(&jid2, at, tight.then_some(calls), window, cx)))
    }

    fn pinned(&self, look: &Look, cx: &mut Context<Self>) -> Option<AnyElement> {
        let m = self.pins.get(self.pin)?;
        let t = &look.t;
        let n = self.pins.len();
        let (id, chat, at) = (m.id.clone(), m.chat.clone(), self.pin);
        let unpin = m.id.clone();
        let text = bubble::summary(m.kind, &crate::store::name_mentions(&m.text, &m.detail.mentions));
        Some(
            row()
                .id("pinned")
                .flex_none()
                .h(px(STRIP))
                .mx(px(REACH))
                .pl(px(REACH - 1.))
                .rounded(px(10.))
                .border_1()
                .border_color(gpui::transparent_black())
                .gap(px(8.))
                .cursor_pointer()
                .hover(|s| s.bg(t.hover))
                .tab_index(0)
                .focus_visible(ring(t.accent_ink))
                .role(Role::Button)
                .aria_label(format!("Go to the pinned message: {}", private(&text, cx)))
                .child(col().gap(px(2.)).children((0..n.min(4)).map(|i| {
                    let on = i == at.min(3);
                    div().w(px(2.5)).h(px((22. - 2. * (n.min(4) - 1) as f32) / n.min(4) as f32)).rounded(px(2.)).bg(if on { t.accent } else { t.text.opacity(0.2) })
                })))
                .child(icon("push-pin-fill", 14., t.accent_ink))
                .child(
                    grow().overflow_hidden().whitespace_nowrap().text_ellipsis().text_size(px(13.)).line_height(px(18.)).text_color(t.text).child(shown(&text, cx)),
                )
                .when(n > 1, |el| el.child(div().flex_none().text_size(px(11.)).text_color(t.text3).child(format!("{} of {n}", at + 1))))
                .child(icon_button("unpin", "x", "Unpin").size(STRIP - 2., 14.).on_click(move |_, _, cx| {
                    cx.hub().read(cx).send(Command::PinMessage { chat: chat.clone(), id: unpin.clone(), on: false })
                }))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.reveal(&id, window, cx);
                    this.pin = (at + 1) % n;
                }))
                .into_any_element(),
        )
    }

    /// A call that is going on in this chat, for as long as it does: the way back to its window.
    fn call_strip(&mut self, look: &Look, cx: &mut Context<Self>) -> Option<AnyElement> {
        let hub = cx.hub();
        let phase = hub.read(cx).call.as_ref().filter(|c| c.chat == self.jid).map(|c| c.phase.clone());
        let status = phase.as_ref().filter(|p| !matches!(p, CallPhase::Ended(_))).and_then(|_| call::status(cx));
        let Some((who, state)) = status else {
            self.second = None;
            return None;
        };
        self.second = phase.and_then(|p| next_second(&p, chrono::Utc::now().timestamp_millis())).map(|wait| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                this.update(cx, |_, cx| cx.notify()).ok();
            })
        });
        let t = &look.t;
        let ink = t.accent_text;
        Some(
            row()
                .id("in-call")
                .flex_none()
                .w_full()
                .h(px(STRIP))
                .px(px(GUTTER))
                .gap(px(6.))
                .justify_center()
                .bg(t.fill)
                .border_1()
                .border_color(t.fill)
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(ink)
                .cursor_pointer()
                .hover(|s| s.opacity(0.92))
                .active(|s| s.opacity(0.84))
                .tab_index(0)
                .focus_visible(ring(ink))
                .role(Role::Button)
                .aria_label(format!("{who}, {state}, return to the call"))
                .child(icon("phone-fill", 14., ink))
                .child(div().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().child(words(format!("{who},"))))
                .child(div().flex_none().font_features(steady()).child(state))
                .child(div().flex_none().ml(px(8.)).font_weight(FontWeight::SEMIBOLD).underline().child("Return"))
                .on_click(|_, _, cx| call::raise(cx))
                .into_any_element(),
        )
    }

    fn connection(&self, look: &Look, cx: &App) -> Option<AnyElement> {
        let t = &look.t;
        let hub = cx.hub();
        let hub = hub.read(cx);
        let (text, busy, ink) = match (&hub.connection, hub.syncing) {
            (Connection::Online, None) => return None,
            (Connection::Online, Some(p)) => (format!("Getting your messages, {p}%"), true, t.text2),
            (Connection::Starting | Connection::Connecting, _) => ("Connecting".to_owned(), true, t.text2),
            // A screen reader says this by itself, because nobody goes looking for it.
            (Connection::Offline(why), _) if !why.is_empty() => {
                let strip = offline::strip(why, t.panel, look).a11y_synthetic_children(|b| b.parent_node().set_live(accesskit::Live::Polite));
                return Some(strip.into_any_element());
            }
            (Connection::Offline(_), _) if self.is_channel() => ("No connection. New posts come when it is back.".to_owned(), false, t.warning),
            (Connection::Offline(_), _) => ("No connection. What you send waits here until it is back.".to_owned(), false, t.warning),
            _ => ("This computer is not linked to a phone".to_owned(), false, t.warning),
        };
        // How much has come is not worth hearing every time it changes.
        let said = if busy { text.split(',').next().unwrap_or_default().to_owned() } else { text.clone() };
        Some(
            row()
                .flex_none()
                .w_full()
                .h(px(STRIP))
                .px(px(GUTTER))
                .gap(px(6.))
                .justify_center()
                .bg(over(ink.opacity(0.1), t.panel))
                .text_size(px(12.))
                .text_color(ink)
                .child(if busy { spinner(12., ink, cx) } else { icon("warning-circle", 13., ink).into_any_element() })
                .child(aloud(read("connection", said), false).min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().child(text))
                .into_any_element(),
        )
    }

    /// A voice note of another chat goes on playing; this keeps it in reach.
    fn player(&self, look: &Look, cx: &App) -> Option<AnyElement> {
        let hub = cx.hub();
        let hub = hub.read(cx);
        let p = hub.playing.clone().filter(|p| p.chat != self.jid)?;
        let (share, on) = hub.voice(&p.chat, &p.id)?;
        let t = &look.t;
        let name = private(&hub.name(&p.chat), cx);
        let (chat, id) = (p.chat.clone(), p.id.clone());
        let at = (share * p.seconds as f32) as u32;
        Some(
            row()
                .relative()
                .flex_none()
                .h(px(STRIP))
                .mx(px(REACH))
                .gap(px(8.))
                .child(icon_button("player", if on { "pause-fill" } else { "play-fill" }, if on { "Pause" } else { "Play" }).size(STRIP, 16.).color(t.accent_ink).on_click(move |_, _, cx| {
                    let hub = cx.hub();
                    let path = hub.read(cx).store.message(&p.chat, &p.id).ok().flatten().and_then(|m| m.detail.media).and_then(|m| m.path);
                    if let Some(path) = path {
                        hub.update(cx, |h, cx| h.toggle_voice(&p.chat, &p.id, std::path::Path::new(&path), cx))
                    }
                }))
                .child(
                    grow()
                        .id("player-name")
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(px(13.))
                        .text_color(t.text)
                        .cursor_pointer()
                        .child(words(name))
                        .on_click(move |_, window, cx| nav::open_message(chat.clone(), id.clone(), window, cx)),
                )
                .child(div().flex_none().text_size(px(11.)).text_color(t.text3).child(format!("{} / {}", clock(at), clock(p.seconds))))
                .child(media::speed_chip("player-speed".into(), cx.settings().voice_speed, t.text, t.field))
                .child(icon_button("player-close", "x", "Stop playing").size(STRIP, 14.).on_click(|_, _, cx| cx.hub().update(cx, |h, cx| h.stop_voice(cx))))
                .child(div().absolute().left(px(REACH)).right(px(REACH)).bottom(px(-3.)).h(px(2.)).rounded(px(1.)).bg(t.text.opacity(0.1)).child(div().h_full().rounded(px(1.)).bg(t.accent).w(gpui::relative(share.clamp(0., 1.)))))
                .into_any_element(),
        )
    }

    fn search_bar(&self, look: &Look, cx: &mut Context<Self>) -> Option<AnyElement> {
        let s = self.search.as_ref()?;
        let t = &look.t;
        let count = match (s.query.is_empty(), s.hits.len()) {
            (true, _) => String::new(),
            (_, 0) => "No matches".into(),
            (_, n) => format!("{} of {n}", s.at + 1),
        };
        let none = s.hits.is_empty();
        let view = cx.weak_entity();
        let el = row()
            .flex_none()
            .h(px(STRIP))
            .pl(px(GUTTER))
            .pr(px(EDGE))
            .gap(px(4.))
            .child(grow().mr(px(4.)).child(field(&s.input, Some("magnifying-glass"), cx)))
            .child(div().flex_none().text_right().mr(px(4.)).text_size(px(12.)).text_color(t.text2).child(count))
            .child(icon_button("dates", "calendar-blank", "Go to a day").keys(&keys::of::<GoToDay>(cx)).on_open(move |at, window, cx| {
                view.update(cx, |this, cx| this.dates(Some(at), None, window, cx)).ok();
            }))
            .child(icon_button("older-hit", "caret-up", "Older match").keys("Enter").disabled(none).on_click(cx.listener(|this, _, window, cx| this.step(1, window, cx))))
            .child(icon_button("newer-hit", "caret-down", "Newer match").keys("Shift+Enter").disabled(none).on_click(cx.listener(|this, _, window, cx| this.step(-1, window, cx))))
            .child(icon_button("end-search", "x", "Close search").keys("Esc").on_click(cx.listener(|this, _, window, cx| this.end_search(window, cx))));
        Some(motion::enter(el, "search-bar", crate::theme::Effect::Fade, 0., 140, look))
    }

    fn row(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let look = self.ctx.look.clone();
        let t = &look.t;
        let Some(row_) = self.rows.get(i).cloned() else { return div().into_any_element() };
        let chip = |text: String| {
            div().px(px(12.)).py(px(4.)).rounded(px(13.)).bg(over(t.other.opacity(0.92), t.chat)).shadow_xs().text_size(px(12.)).line_height(px(18.)).font_weight(FontWeight::MEDIUM).text_color(t.text2).child(words(text))
        };
        let pad = if i + 1 == self.rows.len() { 14. } else { 0. };
        match row_ {
            Row::Top => {
                // It ends below the header, when the conversation is at its beginning.
                let head = self.head_height();
                let el = row().w_full().h(px(48. + head)).pt(px(head)).justify_center();
                match self.past {
                    _ if self.msgs.is_empty() => el.h(px(1.)).into_any_element(),
                    Past::Here => el.into_any_element(),
                    Past::Asked => el.child(spinner(18., t.text3, cx)).into_any_element(),
                    Past::Beginning => el.text_size(px(12.)).text_color(t.text2).child("That is the beginning").into_any_element(),
                }
            }
            Row::Day(ts) => {
                let day = chip(fmt::day(ts, now())).px(px(11.)).py(px(3.)).id(("day", ts as u64));
                let day = self.day_chip(day, ts, cx).tab_index(0).focus_visible(ring(t.accent_ink));
                row().w_full().justify_center().pt(px(14.)).pb(px(4.)).child(day).into_any_element()
            }
            Row::Unread(n) => {
                // On a chip like the days, because nobody knows what the wallpaper behind it is like.
                let ink = crate::theme::readable(t.accent, over(t.other.opacity(0.92), t.chat), 4.5);
                let line = || div().flex_1().h(px(1.)).bg(t.accent.opacity(0.35));
                let text = fmt::plural(n, if self.is_channel() { "new post" } else { "unread message" });
                row()
                    .w_full()
                    .pt(px(14.))
                    .pb(px(4.))
                    .px(px(GUTTER))
                    .gap(px(12.))
                    .child(line())
                    .child(chip(text.clone()).font_weight(FontWeight::SEMIBOLD).text_color(ink).id("unread").role(Role::Label).aria_value(text))
                    .child(line())
                    .into_any_element()
            }
            Row::Notice(at) => {
                let m = &self.msgs[at];
                let text = private(&crate::store::name_mentions(&m.text, &m.detail.mentions), cx);
                row()
                    .w_full()
                    .justify_center()
                    .px(px(GUTTER))
                    .pt(px(8.))
                    .pb(px(pad))
                    .child(chip(text.clone()).font_weight(FontWeight::NORMAL).text_center().max_w(px(460.)).min_w_0().id(SharedString::from(m.id.clone())).role(Role::Label).aria_value(text))
                    .into_any_element()
            }
            Row::Msg { at, count, first, last } => {
                let m = self.msgs[at + count - 1].clone();
                let album: Vec<_> = if count > 1 { self.msgs[at..at + count].to_vec() } else { vec![] };
                let newest = self.msgs.iter().rev().find(|x| x.from_me).is_some_and(|x| x.id == m.id);
                let is = |id: &Option<String>| id.as_ref().is_some_and(|id| self.msgs[at..at + count].iter().any(|m| m.id == *id));
                let state = State {
                    first,
                    last,
                    hover: is(&self.hover),
                    selected: self.chosen.as_ref().map(|s| s.contains(&m.id)),
                    flash: is(&self.flash),
                    expanded: self.expanded.contains(&m.id),
                    newest_own: newest,
                    error: self.failed.get(&m.id).cloned(),
                };
                let el = bubble::message(&self.ctx, &m, &album, &state, Some(window), cx);
                let el = div().w_full().pb(px(pad)).child(el);
                if self.fresh.contains(&m.id) {
                    let effect = if m.from_me { look.a.motion.outgoing } else { look.a.motion.incoming };
                    let side = if bubble::on_right(&look, m.from_me) { 1. } else { -1. };
                    return motion::enter(el, SharedString::from(format!("new-{}", m.id)), effect, side, 220, &look);
                }
                el.into_any_element()
            }
        }
    }
}

/// The next message above or below a row, or the first one from that end when there is no row to begin with.
fn next_message(rows: &[Row], from: Option<usize>, down: bool) -> Option<usize> {
    let is = |i: &usize| matches!(rows[*i], Row::Msg { .. });
    match (from, down) {
        (Some(i), true) => (i + 1..rows.len()).find(is),
        (Some(i), false) => (0..i).rev().find(is),
        (None, true) => (0..rows.len()).find(is),
        (None, false) => (0..rows.len()).rev().find(is),
    }
}
/// The row to show a message from: the day or the unread line right above it comes along, because the keyboard
/// never stands on that.
fn with_heading(rows: &[Row], row: usize) -> usize {
    let above = rows[..row].iter().rev().take_while(|r| matches!(r, Row::Top | Row::Day(_) | Row::Unread(_))).count();
    row - above
}

/// How long the clock of a call stays right, once it runs.
fn next_second(phase: &CallPhase, now: i64) -> Option<Duration> {
    let CallPhase::Active { since } = phase else { return None };
    Some(Duration::from_millis((1000 - (now - since).max(0) % 1000) as u64))
}

/// What can be done with a message, apart from liking and copying it, which always works.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Can {
    reply: bool,
    reply_privately: bool,
    edit: bool,
    pin: bool,
    /// Forward or star it.
    keep: bool,
    delete: bool,
}

/// In a channel there is nobody to answer, and nothing of mine to change or to take back.
fn can(m: &Message, group: bool) -> Can {
    let (chat, live) = (!m.is_post(), !m.deleted);
    Can {
        reply: chat && live,
        reply_privately: chat && live && group && !m.from_me,
        edit: chat && can_edit(m),
        pin: chat && live,
        keep: live && m.kind.can_be_kept(),
        delete: chat,
    }
}

/// Text can be changed, and the words below a picture or video.
fn can_edit(m: &Message) -> bool {
    let words = m.kind == Kind::Text || (m.kind.is_visual() && !m.text.is_empty());
    m.from_me && words && !m.deleted && m.status >= Delivery::Sent && now() - m.ts < EDIT_WINDOW
}
/// The text to copy, with names where the wire has numbers.
fn name_text(m: &Message) -> String {
    crate::store::name_mentions(&m.text, &m.detail.mentions)
}

/// `also` is set when the header has no room for its buttons, and says whether calling is one of them.
fn chat_menu(jid: &str, at: Bounds<Pixels>, also: Option<bool>, window: &mut Window, cx: &mut App) {
    if let Some(channel) = cx.hub().read(cx).channel(jid).cloned() {
        return nav::menu(crate::ui::lists::channel_menu(&channel, Some(also.is_some()), cx), at, window, cx);
    }
    let Some(chat) = cx.hub().read(cx).chat(jid) else { return };
    let j = jid.to_owned();
    let with = |f: fn(String, &mut Window, &mut App)| {
        let j = j.clone();
        move |window: &mut Window, cx: &mut App| f(j.clone(), window, cx)
    };
    let send = |c: Command| move |_: &mut Window, cx: &mut App| cx.hub().read(cx).send(c.clone());
    let muted = chat.is_muted(now());
    let group = chat.is_group();
    let leaves = group && !cx.hub().read(cx).groups.get(jid).is_some_and(|g| has_left(g));
    let (own, on_top) = (popout::is_one(window, cx), popout::is_on_top(window, cx));
    let call = |video: bool| {
        let j = j.clone();
        move |window: &mut Window, cx: &mut App| call::place(&j, video, window, cx)
    };
    let menu = Menu::new()
        // In a low window the menu lies over the button that opened it, with its first entry below the pointer.
        .when(also.is_some(), |m| {
            m.item("magnifying-glass", "Search in this chat", |window, cx| window.dispatch_action(Box::new(SearchChat), cx)).keys(&keys::of::<SearchChat>(cx))
        })
        .when(also == Some(true), |m| m.item("video-camera", "Video call", call(true)).item("phone", "Voice call", call(false)))
        .line()
        .when(own, |m| {
            m.item("push-pin", "Keep in front", popout::toggle_on_top)
                .checked(on_top)
                .item("arrows-in-simple", "Back to the main window", popout::go_home)
                .line()
        })
        .item("info", if group { "Group info" } else { "Chat info" }, with(|j, w, cx| nav::info(Page::Chat(j), w, cx)))
        .keys(&keys::of::<ToggleInfo>(cx))
        .item("image", "Media and docs", with(|j, w, cx| nav::info(Page::Media(j), w, cx)))
        .item("star", "Starred messages", with(|j, w, cx| nav::info(Page::Starred(j), w, cx)))
        .when(!own, |m| m.item("arrow-square-out", "Open in its own window", with(popout::open)))
        .line()
        .when(muted, |m| m.item("bell", "Unmute", send(Command::Mute { chat: j.clone(), until: 0 })))
        .when(!muted, |m| m.item("bell-slash", "Mute", with(dialogs::mute)))
        .item(if chat.pinned > 0 { "push-pin-slash" } else { "push-pin" }, if chat.pinned > 0 { "Unpin chat" } else { "Pin chat" }, send(Command::PinChat { chat: j.clone(), on: chat.pinned == 0 }))
        .keys(&keys::of::<PinChat>(cx))
        .item("archive", if chat.archived { "Unarchive" } else { "Archive" }, send(Command::Archive { chat: j.clone(), on: !chat.archived }))
        .keys(&keys::of::<ArchiveChat>(cx))
        .line()
        .item("palette", "Look of this chat", with(extras::chat_look))
        .item("chart-bar", "Statistics", with(extras::stats))
        .item("export", "Export chat", with(extras::export))
        .line()
        // The questions are those of the list and the panel, word for word.
        .item("backspace", "Clear messages", with(ask_clear))
        .danger()
        .item(
            if leaves { "sign-out" } else { "trash" },
            if leaves { "Leave group" } else if group { "Delete group" } else { "Delete chat" },
            with(if leaves { ask_leave } else { ask_delete }),
        )
        .danger();
    nav::menu(menu, at, window, cx);
}

impl Render for Conversation {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let over_ = cx.hub().read(cx).chat_look(&self.jid);
        let look = cx.look().with_chat(&over_);
        let narrow = window.viewport_size().width < px(760.);
        if self.ctx.look.a != look.a || self.ctx.narrow != narrow {
            // Another shape, size or width changes every height.
            self.list.remeasure();
        }
        (self.ctx.look, self.ctx.narrow) = (look.clone(), narrow);
        // A confirmed deletion ends selecting from outside this view.
        if self.chosen.is_some() && !is_choosing(&self.jid, cx) {
            cx.defer_in(window, |this, window, cx| this.choose(None, window, cx));
        }
        self.ctx.marks = gpui_base::motion::Presence::new("marks", self.chosen.is_some()).transition(look.transition(180)).sample(window, cx).progress;
        // The one the keyboard is on has a line around it, but not when a click has put it there.
        let on = self.ctx.stops.borrow().iter().find(|(_, stop)| stop.is_focused(window)).map(|(key, _)| key.clone());
        (self.ctx.on, self.ctx.heard) = (on.filter(|_| window.last_input_was_keyboard()), window.is_a11y_active());
        // The box goes by the frame that is on screen, whose places are then forgotten for those of this one.
        self.follow_band(window, cx);
        self.ctx.drawn.take();
        // The field floats over the messages, which go on behind it. A strip does so only when it is of glass, and
        // so does the header.
        let glass = glass::is_on(&look);
        let on = if glass { look.on_glass() } else { look.clone() };
        let floats = match self.chosen {
            Some(_) => glass,
            None => (glass || look.a.composer != ComposerStyle::Flush) && !self.composer.read(cx).is_closed(cx),
        };
        let foot_height = if floats { self.foot.get() } else { 0. };
        let head_height = self.head_height();
        let t = look.t.clone();
        let away = (self.below || !self.at_end()) && !self.msgs.is_empty();
        // Nothing says that the pointer has left it when it goes from under the pointer.
        self.on_day &= away;
        let waiting = self.waiting;
        let day = self.day;
        let messages = if self.msgs.is_empty() {
            let name = private(&cx.hub().read(cx).name(&self.jid), cx);
            let (glyph, title, text) = match self.is_channel() {
                true => ("megaphone-fill", "No posts yet", format!("What {name} shares shows up here.")),
                false => ("hand-waving-fill", "No messages yet", format!("Write something to start talking with {name}.")),
            };
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(div().px(px(24.)).py(px(18.)).rounded(px(16.)).bg(over(t.other.opacity(0.92), t.chat)).child(empty(glyph, title, text, cx)))
                .into_any_element()
        } else {
            let top = self.top.take();
            self.top = top.and_then(|(row, frames)| Some((row, frames.checked_sub(1)?)));
            flow::flow(self.list.clone(), self.glide.clone(), &self.keys, &look, foot_height, cx.processor(|this, i, window, cx| this.row(i, window, cx)))
                .top(top.map(|(row, _)| row), head_height)
                .into_any_element()
        };
        let body = div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .child(wallpaper::paper(&look))
            .child(motion::enter(div().id("messages").role(Role::List).aria_label("Messages").size_full().child(messages), SharedString::from(format!("open-{}-{}", self.jid, self.opened)), look.a.motion.chat_open, 1., 200, &look))
            .when(!self.msgs.is_empty(), |el| el.child(self.sheet(&look, cx)))
            .when_some(day.filter(|_| away), |el, ts| {
                let chip = div()
                    .id("day-now")
                    .px(px(11.))
                    .py(px(3.))
                    .rounded(px(13.))
                    .map(|el| if glass { el.child(glass::sheet(Part::Field, 13., &look).inset(px(-1.))) } else { el.bg(over(t.other.opacity(0.95), t.chat)).shadow_md() })
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(on.t.text2)
                    .child(div().relative().child(fmt::day(ts, now())));
                let chip = self.day_chip(chip, ts, cx).block_mouse_except_scroll().on_hover(cx.listener(|this, on: &bool, _, cx| {
                    this.on_day = *on;
                    this.hide_day(cx)
                }));
                el.child(row().absolute().top(px(8. + head_height)).left_0().w_full().justify_center().child(motion::enter(chip, "day-chip", crate::theme::Effect::Fade, 0., 140, &look)))
            })
            .when(away, |el| {
                let button = div()
                    .relative()
                    .child(
                        div().relative().rounded_full().block_mouse_except_scroll().child(glass::sheet(Part::Field, 20., &look)).child(
                            icon_button("to-end", "caret-down", "Newest messages").round().size(40., 18.).color(on.t.text2).on_click(cx.listener(|this, _, _, cx| this.go_to_end(cx))),
                        ),
                    )
                    .when(waiting > 0, |el| el.child(count(waiting as u32, false, cx).absolute().top(px(-8.)).right(px(-2.))));
                el.child(div().absolute().bottom(px(12. + foot_height)).right(px(GUTTER)).child(motion::enter(button, "to-end-in", crate::theme::Effect::Fade, 0., 140, &look)))
            });
        // Something over one end of the messages, which have to begin or end beside it.
        let above = |known: &Rc<Cell<f32>>, what: AnyElement, cx: &Context<Self>| {
            let (known, weak) = (known.clone(), cx.weak_entity());
            let measure = move |b: Bounds<Pixels>, window: &mut Window, _: &mut App| {
                let height = f32::from(b.size.height);
                if (known.replace(height) - height).abs() > 0.5 {
                    window.on_next_frame(move |_, cx| {
                        weak.update(cx, |this, cx| {
                            // The first row reaches below the header.
                            let first = this.rows.len().min(1);
                            this.list.splice(0..first, first);
                            cx.notify()
                        })
                        .ok();
                    });
                }
            };
            div()
                .absolute()
                .left_0()
                .w_full()
                // The wheel still turns the conversation; nothing else reaches what is behind.
                .block_mouse_except_scroll()
                .child(glass::lying(what, glass))
                .child(canvas(measure, |_, _, _, _| {}).absolute().inset_0().size_full())
        };
        let foot = match self.chosen {
            Some(_) => self.selection_bar(&on, cx),
            None => self.composer.clone().into_any_element(),
        };
        let foot = if floats { above(&self.foot, foot, cx).bottom_0().into_any_element() } else { foot };
        // Below the header: first what tints the whole width, then strips on the lines of the grid.
        let washes: Vec<_> = self.call_strip(&on, cx).into_iter().chain(self.connection(&on, cx)).collect();
        let strips: Vec<_> = [self.search_bar(&on, cx), self.player(&on, cx), self.pinned(&on, cx)].into_iter().flatten().collect();
        let after = !washes.is_empty();
        let head = col().relative().flex_none().w_full().child(self.header(&on, narrow, popout::is_on_top(window, cx), cx)).children(washes).when(!strips.is_empty(), |el| {
            el.child(col().flex_none().w_full().gap(px(BEAT - STRIP)).when(after, |el| el.pt(px(BEAT - STRIP))).pb(px(8.)).when(!glass, |el| el.bg(t.panel)).children(strips))
        });
        // Of glass it is drawn after the messages, over their upper end.
        let (head, over_them) = if glass {
            let head = div().relative().w_full().child(glass::sheet(Part::Strip, 0., &look)).child(head).child(hairline(cx).absolute().bottom_0().left_0());
            (None, Some(above(&self.head, head.into_any_element(), cx).top_0()))
        } else {
            (Some(head), None)
        };
        // It has the keyboard itself while messages are being selected, and once the one that had it is out of sight.
        let called = format!("Conversation with {}", private(&cx.hub().read(cx).name(&self.jid), cx));
        col()
            .id("conversation")
            .role(Role::Group)
            .aria_label(called)
            .relative()
            .size_full()
            .min_w_0()
            .bg(t.chat)
            .track_focus(&self.focus)
            .capture_action(cx.listener(|this, _: &MovePageUp, _, cx| {
                cx.stop_propagation();
                this.page(false, cx)
            }))
            .capture_action(cx.listener(|this, _: &MovePageDown, _, cx| {
                cx.stop_propagation();
                this.page(true, cx)
            }))
            .capture_action(cx.listener(|this, _: &MoveToStart, window, cx| {
                if !this.is_writing(window, cx) {
                    cx.stop_propagation();
                    this.go_to_start(cx)
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveToEnd, window, cx| {
                if !this.is_writing(window, cx) {
                    cx.stop_propagation();
                    this.go_to_end(cx)
                }
            }))
            .on_key_down(cx.listener(Self::on_key))
            // A key can change what a box does while the pointer rests.
            .when(self.band.is_some(), |el| el.on_modifiers_changed(cx.listener(|_, _, _, cx| cx.notify())))
            .children(head)
            .child(
                col()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(body.when(!glass, |el| el.child(hairline(cx).absolute().top_0().left_0())))
                    .child(foot),
            )
            .children(over_them)
            .children(self.who_card(window, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(id: &str, who: &str, ts: i64, kind: Kind, text: &str) -> Arc<Message> {
        Arc::new(Message {
            id: id.into(),
            chat: "c".into(),
            sender: who.into(),
            sender_name: who.into(),
            from_me: who == "me",
            ts,
            kind,
            text: text.into(),
            status: Delivery::Read,
            starred: false,
            pinned: false,
            deleted: false,
            edited: false,
            detail: Detail::default(),
            reactions: vec![],
            votes: vec![],
            has_thumb: false,
        })
    }
    /// Noon, so that a few minutes never cross midnight whatever the time zone of the machine.
    fn noon() -> i64 {
        fmt::next_at(12, 0, 1_700_000_000)
    }

    #[test]
    fn runs_days_and_the_unread_line() {
        let t = noon();
        let list = [
            m("1", "a", t, Kind::Text, "x"),
            m("2", "a", t + 60, Kind::Text, "x"),
            m("3", "b", t + 70, Kind::Text, "x"),
            m("4", "b", t + 80, Kind::Text, "x"),
            m("5", "b", t + 90_000, Kind::Text, "x"),
        ];
        let rows = arrange(&list, Some(&("4".into(), 2)));
        let msg = |at, first, last| Row::Msg { at, count: 1, first, last };
        assert_eq!(
            rows,
            [
                Row::Top,
                Row::Day(t),
                msg(0, true, false),
                msg(1, false, true),
                msg(2, true, true),
                Row::Unread(2),
                msg(3, true, true),
                Row::Day(t + 90_000),
                msg(4, true, true),
            ]
        );
    }

    #[test]
    fn arrows_go_from_message_to_message() {
        let msg = |at| Row::Msg { at, count: 1, first: true, last: true };
        let rows = [Row::Top, Row::Day(1), msg(0), Row::Notice(1), Row::Notice(2), msg(3), Row::Day(9), Row::Unread(1), msg(4)];
        let next = |from, down| next_message(&rows, from, down);
        assert_eq!((next(Some(2), true), next(Some(5), true), next(Some(8), true)), (Some(5), Some(8), None));
        assert_eq!((next(Some(8), false), next(Some(5), false), next(Some(2), false)), (Some(5), Some(2), None));
        assert_eq!((next(None, true), next(None, false), next_message(&[Row::Top], None, true)), (Some(2), Some(8), None));
        // A day and the unread line come along, a notice can be further away.
        assert_eq!((with_heading(&rows, 2), with_heading(&rows, 8), with_heading(&rows, 5)), (0, 6, 5));
    }

    #[test]
    fn pictures_sent_together_are_one_album() {
        let t = noon();
        let pic = |id: &str, s: i64, text: &str| m(id, "a", t + s, Kind::Image, text);
        let rows = |l: &[Arc<Message>]| arrange(l, None).into_iter().filter_map(|r| if let Row::Msg { at, count, .. } = r { Some((at, count)) } else { None }).collect::<Vec<_>>();
        assert_eq!(rows(&[pic("1", 0, ""), pic("2", 5, "")]), [(0, 1), (1, 1)]);
        assert_eq!(rows(&[pic("1", 0, ""), pic("2", 5, ""), pic("3", 9, ""), pic("4", 10, "look")]), [(0, 3), (3, 1)]);
        assert_eq!(rows(&[pic("1", 0, ""), pic("2", 5, ""), pic("3", 400, "")]), [(0, 1), (1, 1), (2, 1)]);
    }

    #[test]
    fn the_clock_of_a_call_is_drawn_when_it_changes() {
        let at = |ms: i64| next_second(&CallPhase::Active { since: 1_000 }, 1_000 + ms);
        assert_eq!(at(133_400), Some(Duration::from_millis(600)));
        assert_eq!((at(0), at(-50)), (Some(Duration::from_millis(1000)), Some(Duration::from_millis(1000))));
        assert_eq!(next_second(&CallPhase::Connecting, 0), None);
    }

    #[test]
    fn words_of_mine_can_be_changed_for_a_while() {
        let mine = |kind, text: &str, ago: i64| m("1", "me", now() - ago, kind, text);
        assert!(can_edit(&mine(Kind::Text, "x", 60)) && can_edit(&mine(Kind::Image, "x", 60)));
        // There is nothing to change below a picture without words, and a file cannot be changed at all.
        assert!(!can_edit(&mine(Kind::Image, "", 60)) && !can_edit(&mine(Kind::Document, "x", 60)));
        assert!(!can_edit(&mine(Kind::Text, "x", EDIT_WINDOW + 5)));
        assert!(!can_edit(&m("1", "a", now(), Kind::Text, "x")));
    }

    #[test]
    fn a_post_can_be_passed_on_but_not_answered() {
        let theirs = m("1", "a", now(), Kind::Text, "x");
        assert_eq!(can(&theirs, true), Can { reply: true, reply_privately: true, edit: false, pin: true, keep: true, delete: true });
        assert!(!can(&theirs, false).reply_privately);
        assert!(can(&m("1", "me", now(), Kind::Text, "x"), false).edit);
        let nothing = Can { reply: false, reply_privately: false, edit: false, pin: false, keep: false, delete: false };
        for deleted in [false, true] {
            for who in ["a", "me"] {
                let post = Message { chat: "1@newsletter".into(), deleted, ..(*m("1", who, now(), Kind::Text, "x")).clone() };
                assert_eq!(can(&post, false), Can { keep: !deleted, ..nothing });
            }
        }
        // Of a deleted message there is still something to remove.
        let gone = Message { deleted: true, ..(*theirs).clone() };
        assert_eq!(can(&gone, true), Can { delete: true, ..nothing });
        // What can be opened once can be answered, but neither passed on nor starred.
        let once = m("1", "me", now(), Kind::ViewOnce, "");
        assert_eq!(can(&once, false), Can { reply: true, pin: true, delete: true, ..nothing });
    }

    #[test]
    fn differences_are_minimal() {
        let v = |s: &str| s.chars().map(String::from).collect::<Vec<_>>();
        assert_eq!(difference(&v("abc"), &v("abc")), None);
        assert_eq!(difference(&v("abc"), &v("abcd")), Some((3..3, 1)));
        assert_eq!(difference(&v("tabc"), &v("txyabc")), Some((1..1, 2)));
        assert_eq!(difference(&v("abc"), &v("axc")), Some((1..2, 1)));
        assert_eq!(difference(&v("aab"), &v("ab")), Some((1..2, 0)));
        assert_eq!(difference(&v(""), &v("a")), Some((0..0, 1)));
    }
}
