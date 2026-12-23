//! One conversation: header, messages, composer.

pub mod composer;

mod bubble;
mod flow;
mod media;
mod outline;
mod text;
mod who;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, App, AppContext, Bounds, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, Hsla,
    InteractiveElement, IntoElement, ListAlignment, ListOffset, ListState, ObjectFit, ParentElement, Pixels, Render, Rgba, Role,
    SharedString, StatefulInteractiveElement, Styled, StyledImage, Subscription, Task, TransformationMatrix, Window,
    canvas, div, img, linear_color_stop, linear_gradient, point, prelude::FluentBuilder, px, size,
};
use gpui_component::input::{InputEvent, InputState};

use self::bubble::{Ctx, State};
use self::composer::{Composer, ComposerEvent};
use crate::hub::{ActiveHub, Hub, HubEvent};
use crate::model::*;
use crate::motion;
use crate::settings::ActiveSettings;
use crate::theme::{ActiveLook, Look, Wallpaper};
use crate::ui::info::Page;
use crate::ui::kit::*;
use crate::ui::nav::{Menu, MenuAt, Toast};
use crate::ui::picker::{Picked, Picker};
use crate::ui::shell::{chat_captions_width, lights_width};
use crate::ui::{dialogs, extras, fmt, nav};
use crate::wa::Command;

/// How much further out than its content a highlight reaches.
const REACH: f32 = 8.;
const PAGE: usize = 80;
/// Messages closer together than this look like one breath.
const RUN: i64 = 5 * 60;
const ALBUM: i64 = 2 * 60;
const EDIT_WINDOW: i64 = 15 * 60;
const REVOKE_WINDOW: i64 = 48 * 3600;

/// Paints a translucent colour onto an opaque one, for things that overlap others.
fn over(top: Hsla, below: Hsla) -> Hsla {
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

// ---- wallpaper --------------------------------------------------------------------------------

fn wallpaper(look: &Look) -> AnyElement {
    let (t, a) = (look.t.clone(), &look.a);
    let strength = a.wallpaper_strength.clamp(0., 1.);
    let base = div().absolute().inset_0().size_full().overflow_hidden().bg(t.chat);
    let dark = look.dark;
    match a.wallpaper {
        Wallpaper::Plain => base.into_any_element(),
        Wallpaper::Gradient => base.bg(linear_gradient(160., linear_color_stop(t.chat, 0.), linear_color_stop(t.chat_to, 1.))).into_any_element(),
        Wallpaper::Image => base
            .when_some(a.wallpaper_image.clone(), |el, p| {
                el.child(img(PathBuf::from(p)).absolute().inset_0().size_full().object_fit(ObjectFit::Cover).opacity(0.25 + 0.75 * strength))
            })
            .into_any_element(),
        kind => {
            let ink = t.doodle.opacity(strength * if kind == Wallpaper::Doodle { if dark { 0.085 } else { 0.1 } } else if dark { 0.16 } else { 0.18 });
            base.child(
                canvas(
                    |_, _, _| {},
                    move |b, _, window, cx| match kind {
                        Wallpaper::Doodle => doodle(b, ink, window, cx),
                        Wallpaper::Dots => {
                            each_cell(b, 22., |x, y, _| {
                                window.paint_quad(gpui::fill(Bounds::new(point(x, y), size(px(2.), px(2.))), ink).corner_radii(px(1.)))
                            });
                        }
                        _ => {
                            let mut x = b.left();
                            while x < b.right() {
                                window.paint_quad(gpui::fill(Bounds::new(point(x, b.top()), size(px(1.), b.size.height)), ink.opacity(0.4)));
                                x += px(28.);
                            }
                            let mut y = b.top();
                            while y < b.bottom() {
                                window.paint_quad(gpui::fill(Bounds::new(point(b.left(), y), size(b.size.width, px(1.))), ink.opacity(0.4)));
                                y += px(28.);
                            }
                        }
                    },
                )
                .size_full(),
            )
            .into_any_element()
        }
    }
}

fn each_cell(b: Bounds<Pixels>, step: f32, mut f: impl FnMut(Pixels, Pixels, u32)) {
    let (cols, rows) = ((f32::from(b.size.width) / step) as u32 + 1, (f32::from(b.size.height) / step) as u32 + 1);
    for r in 0..rows {
        for c in 0..cols {
            f(b.left() + px(c as f32 * step), b.top() + px(r as f32 * step), r.wrapping_mul(7919) ^ c.wrapping_mul(104_729));
        }
    }
}

/// Small line icons on a loose grid. The jitter comes from the position, so it never shimmers.
fn doodle(b: Bounds<Pixels>, ink: Hsla, window: &mut Window, cx: &mut App) {
    const ICONS: [&str; 14] = [
        "chat-circle", "heart", "music-note", "paper-plane-right-fill", "sun", "moon", "star", "camera", "smiley", "airplane-tilt", "headphones",
        "globe", "map-pin", "sparkle",
    ];
    let scale = window.scale_factor();
    each_cell(b, 58., |x, y, seed| {
        let h = seed.wrapping_mul(2_654_435_761).rotate_left(13);
        let name = ICONS[h as usize % ICONS.len()];
        let glyph = px(17. + (h >> 8 & 7) as f32);
        let at = point(x + px((h >> 12 & 23) as f32), y + px((h >> 18 & 23) as f32));
        let bounds = Bounds::new(at, size(glyph, glyph));
        let centre = bounds.center().scale(scale);
        let turn = gpui::radians(((h >> 24) as f32 / 255. - 0.5) * 0.9);
        let matrix = TransformationMatrix::unit().translate(centre).rotate(turn).translate(centre.map(|v| v * -1.));
        if let Err(error) = window.paint_svg(bounds, format!("icons/{name}.svg").into(), None, matrix, ink, cx) {
            log::debug!("wallpaper: {error}");
        }
    });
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
    div().relative().w_full().overflow_hidden().child(wallpaper(look)).child(col().relative().w_full().pt(px(6.)).pb(px(16.)).children(rows)).into_any_element()
}

// ---- calls from inside bubbles ------------------------------------------------------------------

/// While messages are being selected a click anywhere selects instead of opening things.
fn is_choosing(cx: &App) -> bool {
    cx.try_global::<Choosing>().is_some_and(|c| c.0)
}
/// Whether the open conversation is selecting messages; read by things inside bubbles.
struct Choosing(bool);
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
        surface(&look).track_focus(&self.focus).child(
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
                        .text_size(px(21.))
                        .line_height(px(28.))
                        .border_1()
                        .border_color(gpui::transparent_black())
                        .when(on, |el| el.bg(t.selected))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.hover))
                        .active(|s| s.bg(t.press))
                        .tab_index(0)
                        .focus_visible(|s| s.border_color(t.accent))
                        .role(Role::Button)
                        .aria_label(format!("React with {e}"))
                        .child(e)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            bubble::react(&this.message, &pick, cx);
                            cx.emit(DismissEvent);
                        }))
                }))
                .child(icon_button("more-emoji", "plus", "More emoji").round().size(36., 18.).on_click(cx.listener(|this, _, window, cx| {
                    let (m, at) = (this.message.clone(), this.at);
                    let picker = cx.new(|cx| Picker::new(false, window, cx));
                    cx.subscribe(&picker, move |_, _, picked: &Picked, cx| {
                        if let Picked::Emoji(e) = picked {
                            bubble::react(&m, e, cx)
                        }
                    })
                    .detach();
                    cx.emit(DismissEvent);
                    // The subscription lives in this view, so the picker keeps the view alive.
                    let this = cx.entity();
                    cx.observe_release(&picker, move |_, _, _| {
                        let _alive = &this;
                    })
                    .detach();
                    nav::popover(picker, at, window, cx);
                }))),
        )
    }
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
    unread: Option<(String, usize)>,
    past: Past,
    composer: Entity<Composer>,
    chosen: Option<HashSet<String>>,
    search: Option<Search>,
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
    waiting: usize,
    pin: usize,
    pins: Vec<Message>,
    opened: u64,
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
        let msgs: Vec<Arc<Message>> = msgs.into_iter().map(Arc::new).collect();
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
                let (weak, top) = (weak.clone(), e.visible_range.start);
                cx.defer(move |cx| {
                    weak.update(cx, |this, cx| this.scrolled(top, cx)).ok();
                });
            }
        });
        let composer = cx.new(|cx| Composer::new(jid.clone(), window, cx));
        let subs = vec![
            cx.subscribe_in(&hub, window, Self::heard),
            cx.subscribe_in(&composer, window, |this, _, event: &ComposerEvent, window, cx| match event {
                ComposerEvent::Sent => {
                    this.to_end(cx);
                }
                ComposerEvent::EditLast => {
                    let last = this.msgs.iter().rev().find(|m| can_edit(m)).cloned();
                    if let Some(m) = last {
                        this.composer.update(cx, |c, cx| c.edit((*m).clone(), window, cx));
                    }
                }
            }),
        ];
        let group = ChatKind::of(&jid) != ChatKind::Direct;
        if group {
            hub.read(cx).send(Command::Group(jid.clone()));
        }
        cx.set_global(Choosing(false));
        let past = if msgs.len() < PAGE { Past::Asked } else { Past::Here };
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
            unread: line,
            past,
            composer,
            chosen: None,
            search: None,
            flash: None,
            unflash: None,
            fresh: HashSet::new(),
            expanded: HashSet::new(),
            failed: HashMap::new(),
            hover: None,
            day: None,
            unday: None,
            waiting: 0,
            pin: 0,
            pins: vec![],
            opened: now() as u64,
            who: None,
            who_next: None,
            second: None,
            _subs: subs,
        };
        this.read_pins(cx);
        if let Some(id) = at {
            this.reveal(&id, window, cx);
        }
        this
    }
    pub fn jid(&self) -> &str {
        &self.jid
    }

    // ---- what happens -------------------------------------------------------------------------

    fn heard(&mut self, _: &Entity<Hub>, event: &HubEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            HubEvent::Messages(chat) if *chat == self.jid => self.refresh(cx),
            HubEvent::Older { chat, found } if *chat == self.jid => {
                if *found {
                    self.past = Past::Here;
                    self.older(cx);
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
        let from = self.msgs.first().map(|m| m.ts);
        let next = match from {
            Some(ts) => store.page_from(&self.jid, ts),
            None => store.page_before(&self.jid, None, PAGE),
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
        let newest = self.msgs.last().map_or(0, |m| m.ts);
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
        // My own message changes its id once the server has it; that must not look like a new one.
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
        self.replace(next);
        self.read_pins(cx);
        let mine = arrived.iter().any(|a| a.1);
        let others = arrived.iter().filter(|a| !a.1).count();
        if mine {
            self.to_end(cx);
        } else if was_end {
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
        (self.msgs, self.rows, self.keys) = (msgs, rows, keys);
    }

    fn older(&mut self, cx: &mut Context<Self>) {
        if self.past != Past::Here {
            return;
        }
        let hub = cx.hub();
        let store = hub.read(cx).store.clone();
        let before = self.msgs.first().map(|m| (m.ts, m.id.clone()));
        let page = store.page_before(&self.jid, before.as_ref().map(|(ts, id)| (*ts, id.as_str())), PAGE).unwrap_or_default();
        if page.len() < PAGE {
            self.past = Past::Asked;
            hub.read(cx).send(Command::Older(self.jid.clone()));
        }
        if !page.is_empty() {
            let all = page.into_iter().map(Arc::new).chain(self.msgs.iter().cloned()).collect();
            self.replace(all);
        }
        cx.notify();
    }

    fn scrolled(&mut self, top: usize, cx: &mut Context<Self>) {
        // What the card stood beside has moved away.
        (self.who, self.who_next) = (None, None);
        if top < 14 && self.past == Past::Here {
            self.older(cx);
        }
        if self.at_end() {
            self.waiting = 0;
        }
        let day = self.rows.iter().skip(top).find_map(|r| match r {
            Row::Day(ts) => Some(*ts),
            Row::Msg { at, .. } | Row::Notice(at) => self.msgs.get(*at).map(|m| m.ts),
            _ => None,
        });
        self.day = day;
        self.unday = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(1100)).await;
            this.update(cx, |this, cx| {
                this.day = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn to_end(&mut self, cx: &mut Context<Self>) {
        self.waiting = 0;
        self.list.scroll_to_end();
        cx.notify();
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

    /// Scrolls to a message, loading history around it when needed, and lights it up.
    pub fn reveal(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.row_of(id).is_none() {
            let store = cx.hub().read(cx).store.clone();
            let Some(m) = store.message(&self.jid, id).ok().flatten() else {
                nav::toast(Toast::new("That message is not on this computer").icon("info"), window, cx);
                return;
            };
            let mut all = store.page_before(&self.jid, Some((m.ts, id)), 40).unwrap_or_default();
            let from = all.last().map_or(m.ts, |x| x.ts).min(m.ts);
            all.retain(|x| x.ts < from);
            all.extend(store.page_from(&self.jid, from).unwrap_or_default());
            self.past = Past::Here;
            self.replace(all.into_iter().map(Arc::new).collect());
        }
        let Some(i) = self.row_of(id) else { return };
        self.list.scroll_to(ListOffset { item_ix: i.saturating_sub(4), offset_in_item: px(0.) });
        self.centre(id.to_owned(), 3, window, cx);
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
            let view = this.list.viewport_bounds();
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

    pub fn focus_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.update(cx, |c, cx| c.focus(window, cx));
    }

    /// Opens the search bar of this chat.
    pub fn search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search in this chat"));
            let typed = cx.subscribe_in(&input, window, |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    let query = input.read(cx).value().to_string();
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

    fn find(&mut self, query: String, window: &mut Window, cx: &mut Context<Self>) {
        let query = query.trim().to_owned();
        let filter = crate::store::SearchFilter { chat: Some(self.jid.clone()), ..Default::default() };
        let mut found = if query.is_empty() { vec![] } else { cx.hub().read(cx).store.search(&query, &filter, 500).unwrap_or_default() };
        found.sort_by_key(|m| std::cmp::Reverse(m.ts));
        let Some(s) = &mut self.search else { return };
        s.hits = found.into_iter().map(|m| m.id).collect();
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
        self.search = None;
        self.ctx.query.clear();
        self.focus_composer(window, cx);
        cx.notify();
    }

    /// Puts text into the composer at the cursor.
    pub fn insert(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.update(cx, |c, cx| c.insert(text, window, cx));
    }
    /// Offers files for sending, with a preview.
    pub fn attach(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.update(cx, |c, cx| c.attach(paths, window, cx));
    }
    /// Leaves the innermost mode (selection, search, reply, edit). False when there was none.
    pub fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.who.take().is_some() {
            cx.notify();
            return true;
        }
        if self.chosen.is_some() {
            self.choose(None, cx);
            return true;
        }
        if self.search.is_some() {
            self.end_search(window, cx);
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
    fn choose(&mut self, to: Option<HashSet<String>>, cx: &mut Context<Self>) {
        cx.set_global(Choosing(to.is_some()));
        self.chosen = to;
        cx.notify();
    }
    fn toggle(&mut self, id: &str, cx: &mut Context<Self>) {
        // An album is chosen as a whole.
        let ids: Vec<String> = match self.row_of(id).map(|i| &self.rows[i]) {
            Some(Row::Msg { at, count, .. }) => self.msgs[*at..at + count].iter().map(|m| m.id.clone()).collect(),
            _ => return,
        };
        if let Some(set) = &mut self.chosen {
            let on = ids.iter().all(|i| set.contains(i));
            for id in ids {
                if on { set.remove(&id) } else { set.insert(id) };
            }
        }
        cx.notify();
    }

    fn menu(&mut self, m: &Arc<Message>, at: MenuAt, window: &mut Window, cx: &mut Context<Self>) {
        let s = cx.settings();
        let quick: Vec<SharedString> = s.quick_reactions.iter().cloned().map(Into::into).collect();
        let mine = m.reactions.iter().find(|r| r.from_me).map(|r| SharedString::from(r.emoji.clone()));
        let live = !m.deleted;
        let (chat, id) = (m.chat.clone(), m.id.clone());
        let file = m.detail.media.as_ref().and_then(|x| x.path.clone());
        let send = |c: Command| move |_: &mut Window, cx: &mut App| cx.hub().read(cx).send(c.clone());
        let link = text::parse(&m.text, &[]).into_iter().flat_map(|b| b.spans).find_map(|s| match s.link {
            Some(text::Target::Url(u)) => Some(u),
            _ => None,
        });
        let words = name_text(m);
        let view = cx.entity().downgrade();
        let on_view = |f: fn(&mut Conversation, &Arc<Message>, &mut Window, &mut Context<Conversation>)| {
            let (view, m) = (view.clone(), m.clone());
            move |window: &mut Window, cx: &mut App| {
                view.update(cx, |v, cx| f(v, &m, window, cx)).ok();
            }
        };
        let (c1, i1, m1, m2) = (chat.clone(), id.clone(), m.clone(), m.clone());
        let private_ = self.ctx.group && !m.from_me && live;
        let author = m.sender.clone();
        let menu = Menu::new()
            .when(live, |menu| {
                let m = m.clone();
                menu.emoji(quick, mine, move |e, _, cx| {
                    let c = Command::React { chat: m.chat.clone(), id: m.id.clone(), emoji: e.to_string() };
                    cx.hub().read(cx).send(c)
                })
                .item("arrow-bend-up-left", "Reply", on_view(|v, m, window, cx| v.reply(m, window, cx)))
            })
            .when(private_, |menu| menu.item("chat-circle", "Message privately", move |window, cx| nav::open_chat(author.clone(), window, cx)))
            .when(!words.is_empty(), |menu| menu.item("copy", "Copy", move |window, cx| nav::copy(words.clone(), "Message", window, cx)))
            .when(link.is_some(), |menu| {
                let link = link.unwrap_or_default();
                menu.item("link", "Copy link", move |window, cx| nav::copy(link.clone(), "Link", window, cx))
            })
            .when(can_edit(m), |menu| {
                menu.item("pencil-simple", "Edit", on_view(|v, m, window, cx| {
                    let m = (**m).clone();
                    v.composer.update(cx, |c, cx| {
                        c.edit(m, window, cx);
                        c.focus(window, cx)
                    })
                }))
            })
            .when(live, |menu| {
                menu.item("share-fat", "Forward", {
                    let (c, i) = (chat.clone(), id.clone());
                    move |window, cx| dialogs::forward(c.clone(), vec![i.clone()], window, cx)
                })
                .item("star", if m.starred { "Remove star" } else { "Star" }, send(Command::Star { chat: chat.clone(), id: id.clone(), on: !m.starred }))
                .item("push-pin", if m.pinned { "Unpin" } else { "Pin" }, send(Command::PinMessage { chat: chat.clone(), id: id.clone(), on: !m.pinned }))
            })
            .item("check-square", "Select", on_view(|v, m, _, cx| v.choose(Some(HashSet::from([m.id.clone()])), cx)))
            .item("alarm", "Remind me", {
                let (c, i) = (chat.clone(), id.clone());
                move |window, cx| dialogs::remind(c.clone(), i.clone(), window, cx)
            })
            .item("info", "Info", move |window, cx| nav::info(Page::Message { chat: c1.clone(), id: i1.clone() }, window, cx))
            .when(file.is_some(), |menu| {
                let file = file.unwrap_or_default();
                menu.line()
                    .item("floppy-disk", "Save as", move |window, cx| media::save_as(&m1, window, cx))
                    .item("folder", "Show in folder", move |_, _| media::show_in_folder(&file))
            })
            .line()
            .item("trash", "Delete for me", move |window, cx| delete(vec![m2.clone()], false, window, cx))
            .danger()
            .when(can_revoke(m), |menu| {
                let m = m.clone();
                menu.item("trash", "Delete for everyone", move |window, cx| delete(vec![m.clone()], true, window, cx)).danger()
            });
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
        if let Some(g) = hub.groups.get(&self.jid) {
            let names: Vec<String> = g.members.iter().map(|m| if m.me { "You".to_owned() } else { private(m.name.split(' ').next().unwrap_or(&m.name), cx) }).collect();
            return (names.join(", "), false);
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
            _ => return (if hub.is_me(&self.jid) { "Message yourself".into() } else { phone_if_unnamed(&self.jid, chat, cx) }, false),
        };
        (what.into(), false)
    }

    fn header(&self, look: &Look, narrow: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &look.t;
        let chat = cx.hub().read(cx).chat(&self.jid);
        let name = cx.hub().read(cx).name(&self.jid);
        let (line, busy) = self.second_line(chat.as_deref(), cx);
        let muted = chat.as_ref().is_some_and(|c| c.is_muted(now()));
        let online = matches!(cx.hub().read(cx).presence.get(&self.jid), Some(Presence::Online));
        let (jid, jid2) = (self.jid.clone(), self.jid.clone());
        let hover = t.hover;
        let accent = t.accent;
        let calls = chat.as_ref().is_none_or(|c| matches!(c.kind, ChatKind::Direct | ChatKind::Group)) && !cx.hub().read(cx).is_me(&self.jid);
        let call = |video: bool| {
            let jid = self.jid.clone();
            move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| cx.hub().read(cx).send(Command::Call { chat: jid.clone(), video })
        };
        // The button around the name reaches 6 px out to both sides, so that the picture itself is on the gutter.
        bar()
            .pl(px(if narrow { EDGE } else { GUTTER - 7. }) + lights_width(false, cx) * if narrow { 1. } else { 0. })
            .pr(px(EDGE) + chat_captions_width(cx))
            .gap(px(4.))
            .bg(t.panel)
            .when(narrow, |el| {
                el.child(icon_button("back", "caret-left", "Back to chats").on_bar().on_click(|_, window, cx| nav::shell(window, cx, |s, w, cx| s.close_chat(w, cx))))
            })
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
                        .focus_visible(move |s| s.border_color(accent))
                        .role(Role::Button)
                        .aria_label(format!("{name}, chat info"))
                        .child(avatar(&self.jid, &name, chat.as_ref().and_then(|c| c.avatar.as_deref()), 38.).online(online, t.panel))
                        .child(
                            grow()
                                .child(
                                    row()
                                        .gap(px(5.))
                                        .child(div().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().text_size(px(15.)).line_height(px(20.)).font_weight(FontWeight::SEMIBOLD).text_color(t.text).child(shown(&name, cx)))
                                        .when(muted, |el| el.child(icon("bell-slash-fill", 13., t.text3))),
                                )
                                .when(!line.is_empty(), |el| {
                                    el.child(div().overflow_hidden().whitespace_nowrap().text_ellipsis().text_size(px(12.)).line_height(px(16.)).text_color(if busy { t.accent_ink } else { t.text2 }).child(line))
                                }),
                        )
                        .on_click(move |_, window, cx| nav::info(Page::Chat(jid.clone()), window, cx)),
                ),
            )
            .when(calls, |el| {
                el.child(icon_button("video-call", "video-camera", "Video call").on_bar().on_click(call(true)))
                    .child(icon_button("voice-call", "phone", "Voice call").on_bar().on_click(call(false)))
            })
            .child(icon_button("find", "magnifying-glass", "Search in this chat").keys("Ctrl+F").on_bar().active(self.search.is_some()).on_click(cx.listener(|this, _, window, cx| {
                if this.search.is_some() { this.end_search(window, cx) } else { this.search(window, cx) }
            })))
            .child(icon_button("chat-menu", "dots-three-vertical", "Chat menu").on_bar().on_open(move |at, window, cx| chat_menu(&jid2, at, window, cx)))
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
                .focus_visible(|s| s.border_color(t.accent))
                .role(Role::Button)
                .aria_label("Go to the pinned message")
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

    /// A call that is going on in this chat, for as long as it does.
    fn call_strip(&mut self, look: &Look, cx: &mut Context<Self>) -> Option<AnyElement> {
        let hub = cx.hub();
        let line = hub.read(cx).call.as_ref().filter(|c| c.chat == self.jid).and_then(|c| call_line(&c.phase, chrono::Utc::now().timestamp_millis()));
        let Some((line, wait)) = line else {
            self.second = None;
            return None;
        };
        if let Some(wait) = wait {
            self.second = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                this.update(cx, |_, cx| cx.notify()).ok();
            }));
        }
        let t = &look.t;
        Some(
            row()
                .id("in-call")
                .flex_none()
                .w_full()
                .h(px(STRIP))
                .px(px(GUTTER))
                .gap(px(6.))
                .justify_center()
                .bg(t.accent)
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.accent_text)
                .role(Role::Status)
                .child(icon("phone-fill", 14., t.accent_text))
                .child(line)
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
            (Connection::Offline(_), _) => ("You are offline. Messages are sent when the connection is back.".to_owned(), false, t.warning),
            _ => ("This computer is not linked to a phone".to_owned(), false, t.warning),
        };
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
                .child(div().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().child(text))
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
                        .child(name)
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
        let el = row()
            .flex_none()
            .h(px(STRIP))
            .pl(px(GUTTER))
            .pr(px(EDGE))
            .gap(px(4.))
            .child(grow().mr(px(4.)).child(field(&s.input, Some("magnifying-glass"), cx)))
            .child(div().flex_none().text_right().mr(px(4.)).text_size(px(12.)).text_color(t.text2).child(count))
            .child(icon_button("older-hit", "caret-up", "Older match").keys("Enter").disabled(none).on_click(cx.listener(|this, _, window, cx| this.step(1, window, cx))))
            .child(icon_button("newer-hit", "caret-down", "Newer match").keys("Shift+Enter").disabled(none).on_click(cx.listener(|this, _, window, cx| this.step(-1, window, cx))))
            .child(icon_button("end-search", "x", "Close search").keys("Esc").on_click(cx.listener(|this, _, window, cx| this.end_search(window, cx))));
        Some(motion::enter(el, "search-bar", crate::theme::Effect::Fade, 0., 140, look))
    }

    fn selection_bar(&self, set: &HashSet<String>, look: &Look, narrow: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = &look.t;
        let list: Vec<Arc<Message>> = self.msgs.iter().filter(|m| set.contains(&m.id)).cloned().collect();
        let none = list.is_empty();
        let all_starred = !none && list.iter().all(|m| m.starred);
        let (l1, l2, l3, l4) = (list.clone(), list.clone(), list.clone(), list.clone());
        let view = cx.entity().downgrade();
        let done = move |cx: &mut App| {
            view.update(cx, |v, cx| v.choose(None, cx)).ok();
        };
        let (d1, d2, d3) = (done.clone(), done.clone(), done);
        let jid = self.jid.clone();
        row()
            .flex_none()
            .w_full()
            .relative()
            .h(px(FOOT))
            .pl(px(EDGE))
            .pr(px(GUTTER))
            .gap(px(4.))
            .bg(t.panel)
            .child(hairline(cx).absolute().top_0().left_0())
            .child(icon_button("choose-end", "x", "Stop selecting").keys("Esc").on_click(cx.listener(|this, _, _, cx| this.choose(None, cx))))
            .child(grow().overflow_hidden().whitespace_nowrap().text_ellipsis().text_size(px(13.)).font_weight(FontWeight::MEDIUM).text_color(t.text).child(if narrow { set.len().to_string() } else { format!("{} selected", set.len()) }))
            .child(icon_button("choose-star", if all_starred { "star-fill" } else { "star" }, if all_starred { "Remove stars" } else { "Star" }).disabled(none).on_click(move |_, _, cx| {
                for m in &l1 {
                    cx.hub().read(cx).send(Command::Star { chat: m.chat.clone(), id: m.id.clone(), on: !all_starred });
                }
                d1(cx)
            }))
            .child(icon_button("choose-copy", "copy", "Copy").disabled(none).on_click(move |_, window, cx| {
                let many = l2.len() > 1;
                let h24 = cx.settings().clock_24h;
                let text = l2.iter().filter(|m| !name_text(m).is_empty()).map(|m| {
                    if many { format!("[{}] {}: {}", fmt::moment(m.ts, now(), h24), if m.from_me { "You" } else { &m.sender_name }, name_text(m)) } else { name_text(m) }
                });
                nav::copy(text.collect::<Vec<_>>().join("\n"), if many { "Messages" } else { "Message" }, window, cx);
                d2(cx)
            }))
            .child(icon_button("choose-delete", "trash", "Delete").disabled(none).on_click(move |_, window, cx| delete(l3.clone(), false, window, cx)))
            .child(button("choose-forward", "Forward").primary().icon("share-fat").disabled(none).on_click(move |_, window, cx| {
                dialogs::forward(jid.clone(), l4.iter().filter(|m| !m.deleted).map(|m| m.id.clone()).collect(), window, cx);
                d3(cx)
            }))
            .into_any_element()
    }

    fn row(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let look = self.ctx.look.clone();
        let t = &look.t;
        let Some(row_) = self.rows.get(i).cloned() else { return div().into_any_element() };
        let chip = |text: String| {
            div().px(px(12.)).py(px(4.)).rounded(px(13.)).bg(over(t.other.opacity(0.92), t.chat)).shadow_xs().text_size(px(12.)).line_height(px(18.)).font_weight(FontWeight::MEDIUM).text_color(t.text2).child(text)
        };
        let pad = if i + 1 == self.rows.len() { 14. } else { 0. };
        match row_ {
            Row::Top => {
                let el = row().w_full().h(px(48.)).justify_center();
                match self.past {
                    _ if self.msgs.is_empty() => el.h(px(1.)).into_any_element(),
                    Past::Here => el.into_any_element(),
                    Past::Asked => el.child(spinner(18., t.text3, cx)).into_any_element(),
                    Past::Beginning => el.text_size(px(12.)).text_color(t.text2).child("That is the beginning").into_any_element(),
                }
            }
            Row::Day(ts) => row().w_full().justify_center().pt(px(14.)).pb(px(4.)).child(chip(fmt::day(ts, now()))).into_any_element(),
            Row::Unread(n) => row()
                .w_full()
                .pt(px(14.))
                .pb(px(4.))
                .px(px(GUTTER))
                .gap(px(12.))
                .child(div().flex_1().h(px(1.)).bg(t.accent.opacity(0.35)))
                .child(div().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(crate::theme::readable(t.accent, t.chat, 4.5)).child(fmt::plural(n, "unread message")))
                .child(div().flex_1().h(px(1.)).bg(t.accent.opacity(0.35)))
                .into_any_element(),
            Row::Notice(at) => {
                let m = &self.msgs[at];
                row()
                    .w_full()
                    .justify_center()
                    .px(px(GUTTER))
                    .pt(px(8.))
                    .pb(px(pad))
                    .child(chip(private(&crate::store::name_mentions(&m.text, &m.detail.mentions), cx)).font_weight(FontWeight::NORMAL).text_center().max_w(px(460.)).min_w_0())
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

/// What the strip about a call says and how long that stays true. Nothing while somebody is still
/// calling, which the popup is for, or when it is over.
fn call_line(phase: &CallPhase, now: i64) -> Option<(String, Option<Duration>)> {
    Some(match phase {
        CallPhase::Ringing | CallPhase::Ended(_) => return None,
        CallPhase::Calling { rings: true } => ("Call, ringing".into(), None),
        CallPhase::Calling { .. } | CallPhase::Connecting => ("Call, connecting".into(), None),
        CallPhase::Reconnecting { .. } => ("Call, reconnecting".into(), None),
        CallPhase::Active { since } => {
            let ms = (now - since).max(0);
            (format!("Call, {}", clock((ms / 1000) as u32)), Some(Duration::from_millis((1000 - ms % 1000) as u64)))
        }
    })
}

fn phone_if_unnamed(jid: &str, chat: Option<&Chat>, _: &App) -> String {
    let phone = phone_label(jid);
    if chat.is_some_and(|c| c.name == phone) || jid.ends_with("@lid") { String::new() } else { phone }
}

fn can_edit(m: &Message) -> bool {
    m.from_me && m.kind == Kind::Text && !m.deleted && m.status >= Delivery::Sent && now() - m.ts < EDIT_WINDOW
}
fn can_revoke(m: &Message) -> bool {
    m.from_me && !m.deleted && m.status >= Delivery::Sent && !matches!(m.kind, Kind::Call | Kind::Notice) && now() - m.ts < REVOKE_WINDOW
}
/// The text to copy, with names where the wire has numbers.
fn name_text(m: &Message) -> String {
    crate::store::name_mentions(&m.text, &m.detail.mentions)
}

fn delete(list: Vec<Arc<Message>>, everyone: bool, window: &mut Window, cx: &mut App) {
    let n = list.len();
    let what = if n == 1 { "message".to_owned() } else { format!("{n} messages") };
    let (title, text) = if everyone {
        (format!("Delete {what} for everyone?"), "Everyone in this chat will see that a message was deleted.")
    } else {
        (format!("Delete {what} for you?"), "It disappears from your devices. Others keep their copy.")
    };
    nav::confirm(
        title,
        text,
        if everyone { "Delete for everyone" } else { "Delete for me" },
        move |_, cx| {
            for m in &list {
                let (chat, id) = (m.chat.clone(), m.id.clone());
                cx.hub().read(cx).send(if everyone { Command::Revoke { chat, id } } else { Command::DeleteForMe { chat, id } });
            }
            if is_choosing(cx) {
                cx.set_global(Choosing(false));
            }
        },
        window,
        cx,
    );
}

fn chat_menu(jid: &str, at: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
    let Some(chat) = cx.hub().read(cx).chat(jid) else { return };
    let j = jid.to_owned();
    let with = |f: fn(String, &mut Window, &mut App)| {
        let j = j.clone();
        move |window: &mut Window, cx: &mut App| f(j.clone(), window, cx)
    };
    let send = |c: Command| move |_: &mut Window, cx: &mut App| cx.hub().read(cx).send(c.clone());
    let muted = chat.is_muted(now());
    let group = chat.is_group();
    let name = chat.name.clone();
    let (j1, j2, n2) = (j.clone(), j.clone(), name.clone());
    let menu = Menu::new()
        .item("info", if group { "Group info" } else { "Chat info" }, with(|j, w, cx| nav::info(Page::Chat(j), w, cx)))
        .keys("Ctrl+Shift+I")
        .item("image", "Media, files and links", with(|j, w, cx| nav::info(Page::Media(j), w, cx)))
        .item("star", "Starred messages", with(|j, w, cx| nav::info(Page::Starred(j), w, cx)))
        .line()
        .when(muted, |m| m.item("bell", "Unmute", send(Command::Mute { chat: j.clone(), until: 0 })))
        .when(!muted, |m| m.item("bell-slash", "Mute", with(dialogs::mute)))
        .item(if chat.pinned > 0 { "push-pin-slash" } else { "push-pin" }, if chat.pinned > 0 { "Unpin chat" } else { "Pin chat" }, send(Command::PinChat { chat: j.clone(), on: chat.pinned == 0 }))
        .keys("Ctrl+Shift+P")
        .item("archive", if chat.archived { "Unarchive" } else { "Archive" }, send(Command::Archive { chat: j.clone(), on: !chat.archived }))
        .keys("Ctrl+E")
        .line()
        .item("palette", "Look of this chat", with(extras::chat_look))
        .item("chart-bar", "Statistics", with(extras::stats))
        .item("export", "Export chat", with(extras::export))
        .line()
        .item("circle-dashed", "Clear messages", move |window, cx| {
            let j = j1.clone();
            nav::confirm(
                "Clear all messages?",
                "They disappear from your devices. The chat stays in your list.",
                "Clear messages",
                move |_, cx| cx.hub().read(cx).send(Command::Clear { chat: j.clone() }),
                window,
                cx,
            )
        })
        .danger()
        .item(if group { "sign-out" } else { "trash" }, if group { "Leave group" } else { "Delete chat" }, move |window, cx| {
            let j = j2.clone();
            let (title, text, verb) = if group {
                (format!("Leave {n2}?"), "You will no longer receive messages from this group. The others see that you left.", "Leave group")
            } else {
                (format!("Delete the chat with {n2}?"), "The chat and its messages disappear from your devices.", "Delete chat")
            };
            nav::confirm(
                title,
                text,
                verb,
                move |window, cx| {
                    let c = if group { Command::LeaveGroup(j.clone()) } else { Command::DeleteChat { chat: j.clone() } };
                    cx.hub().read(cx).send(c);
                    if !group {
                        nav::shell(window, cx, |s, w, cx| s.close_chat(w, cx))
                    }
                },
                window,
                cx,
            )
        })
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
        if self.chosen.is_some() && !is_choosing(cx) {
            self.chosen = None;
        }
        let t = look.t.clone();
        let away = !self.at_end() && !self.msgs.is_empty();
        let waiting = self.waiting;
        let day = self.day;
        let messages = if self.msgs.is_empty() {
            let name = private(&cx.hub().read(cx).name(&self.jid), cx);
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(div().px(px(24.)).py(px(18.)).rounded(px(16.)).bg(over(t.other.opacity(0.92), t.chat)).child(empty("hand-waving-fill", "No messages yet", format!("Write something to start talking with {name}."), cx)))
                .into_any_element()
        } else {
            flow::flow(self.list.clone(), self.glide.clone(), &self.keys, &look, cx.processor(|this, i, window, cx| this.row(i, window, cx))).into_any_element()
        };
        let body = div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .child(wallpaper(&look))
            .child(motion::enter(div().size_full().child(messages), SharedString::from(format!("open-{}-{}", self.jid, self.opened)), look.a.motion.chat_open, 1., 200, &look))
            .when_some(day.filter(|_| away), |el, ts| {
                let chip = div().px(px(12.)).py(px(4.)).rounded(px(13.)).bg(over(t.other.opacity(0.95), t.chat)).shadow_md().text_size(px(12.)).line_height(px(18.)).font_weight(FontWeight::MEDIUM).text_color(t.text2).child(fmt::day(ts, now()));
                el.child(row().absolute().top(px(8.)).left_0().w_full().justify_center().child(motion::enter(chip, "day-chip", crate::theme::Effect::Fade, 0., 140, &look)))
            })
            .when(away, |el| {
                let button = div()
                    .relative()
                    .child(
                        div().rounded_full().shadow_md().child(
                            icon_button("to-end", "caret-down", "Newest messages").round().size(40., 18.).fill(t.popover).color(t.text2).on_click(cx.listener(|this, _, _, cx| this.to_end(cx))),
                        ),
                    )
                    .when(waiting > 0, |el| el.child(count(waiting as u32, false, cx).absolute().top(px(-8.)).right(px(-2.))));
                el.child(div().absolute().bottom(px(12.)).right(px(GUTTER)).child(motion::enter(button, "to-end-in", crate::theme::Effect::Fade, 0., 140, &look)))
            });
        let foot = match self.chosen.clone() {
            Some(set) => self.selection_bar(&set, &look, narrow, cx),
            None => self.composer.clone().into_any_element(),
        };
        // Below the header: first what tints the whole width, then strips on the lines of the grid.
        let washes: Vec<_> = self.call_strip(&look, cx).into_iter().chain(self.connection(&look, cx)).collect();
        let strips: Vec<_> = [self.search_bar(&look, cx), self.player(&look, cx), self.pinned(&look, cx)].into_iter().flatten().collect();
        let after = !washes.is_empty();
        col()
            .size_full()
            .min_w_0()
            .bg(t.chat)
            .child(self.header(&look, narrow, cx))
            .children(washes)
            .when(!strips.is_empty(), |el| {
                el.child(col().flex_none().w_full().gap(px(BEAT - STRIP)).when(after, |el| el.pt(px(BEAT - STRIP))).pb(px(8.)).bg(t.panel).children(strips))
            })
            .child(body.child(hairline(cx).absolute().top_0().left_0()))
            .child(foot)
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
    fn pictures_sent_together_are_one_album() {
        let t = noon();
        let pic = |id: &str, s: i64, text: &str| m(id, "a", t + s, Kind::Image, text);
        let rows = |l: &[Arc<Message>]| arrange(l, None).into_iter().filter_map(|r| if let Row::Msg { at, count, .. } = r { Some((at, count)) } else { None }).collect::<Vec<_>>();
        assert_eq!(rows(&[pic("1", 0, ""), pic("2", 5, "")]), [(0, 1), (1, 1)]);
        assert_eq!(rows(&[pic("1", 0, ""), pic("2", 5, ""), pic("3", 9, ""), pic("4", 10, "look")]), [(0, 3), (3, 1)]);
        assert_eq!(rows(&[pic("1", 0, ""), pic("2", 5, ""), pic("3", 400, "")]), [(0, 1), (1, 1), (2, 1)]);
    }

    #[test]
    fn the_strip_counts_whole_seconds() {
        let at = |ms: i64| call_line(&CallPhase::Active { since: 1_000 }, 1_000 + ms).unwrap();
        assert_eq!(at(133_400), ("Call, 2:13".into(), Some(Duration::from_millis(600))));
        assert_eq!(at(0).1, Some(Duration::from_millis(1000)));
        assert_eq!(at(-50).0, "Call, 0:00");
        assert!(call_line(&CallPhase::Ringing, 0).is_none());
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
