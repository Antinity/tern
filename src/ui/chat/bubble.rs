//! One message as a row: its outline, who wrote it, what it answers, when, and what people thought of it.
//!
//! The appearance studio draws its preview with the same code, so nothing here may need a store
//! or a conversation when `Ctx::view` is `None`.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyElement, App, Background, Bounds, ClickEvent, Div, FontWeight, Hsla, Image, ImageFormat, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, ObjectFit, ParentElement, PathBuilder, Pixels, Role, SharedString, Stateful,
    StatefulInteractiveElement, Styled, StyledImage, WeakEntity, Window, canvas, div, img, point, prelude::FluentBuilder, px, relative,
};

use super::text::{self, Follow, Ink, Target};
use super::{Conversation, media};
use crate::hub::ActiveHub;
use crate::model::*;
use crate::settings::{ActiveSettings, DoubleClick};
use crate::theme::{AvatarIn, BubbleShape, Look, ReactionPlace, Side, Ticks, TimePlace, contrast};
use crate::ui::info::Page;
use crate::ui::kit::*;
use crate::ui::{fmt, nav};
use crate::wa::Command;

/// Longer texts are cut until asked for.
const LONG: usize = 1200;

type Shared<K, V> = Rc<RefCell<HashMap<K, V>>>;

/// What all rows of one conversation have in common.
#[derive(Clone)]
pub struct Ctx {
    pub look: Look,
    pub view: Option<WeakEntity<Conversation>>,
    pub group: bool,
    pub narrow: bool,
    /// What the search bar is looking for.
    pub query: String,
    pub thumbs: Shared<String, Option<Arc<Image>>>,
    pub faces: Shared<String, Option<String>>,
    /// Files already asked for, so a failing download is not repeated every frame.
    pub asked: Rc<RefCell<HashSet<String>>>,
}

impl Ctx {
    pub fn new(look: Look, view: Option<WeakEntity<Conversation>>, group: bool) -> Self {
        Self {
            look,
            view,
            group,
            narrow: false,
            query: String::new(),
            thumbs: Rc::default(),
            faces: Rc::default(),
            asked: Rc::default(),
        }
    }
    pub fn thumb(&self, chat: &str, id: &str, has: bool, cx: &App) -> Option<Arc<Image>> {
        if !has || self.view.is_none() {
            return None;
        }
        self.thumbs
            .borrow_mut()
            .entry(id.to_owned())
            .or_insert_with(|| {
                let bytes = cx.hub().read(cx).store.thumb(chat, id).ok().flatten()?;
                let format = match bytes.get(..4)? {
                    [0x89, b'P', ..] => ImageFormat::Png,
                    [b'R', b'I', b'F', b'F'] => ImageFormat::Webp,
                    _ => ImageFormat::Jpeg,
                };
                Some(Arc::new(Image::from_bytes(format, bytes)))
            })
            .clone()
    }
    pub fn face(&self, jid: &str, cx: &App) -> Option<String> {
        self.view.as_ref()?;
        self.faces
            .borrow_mut()
            .entry(jid.to_owned())
            .or_insert_with(|| {
                let hub = cx.hub();
                let hub = hub.read(cx);
                let own = hub.store.contact(jid).ok().flatten().and_then(|c| c.avatar);
                own.or_else(|| hub.chat(jid).and_then(|c| c.avatar.clone()))
            })
            .clone()
    }
}

/// What is special about one row right now.
#[derive(Clone, Debug, Default)]
pub struct State {
    /// First and last of a run by one person.
    pub first: bool,
    pub last: bool,
    pub hover: bool,
    /// `Some` while messages are being selected.
    pub selected: Option<bool>,
    pub flash: bool,
    pub expanded: bool,
    /// The newest message I sent: carries the status when times are not shown on every message.
    pub newest_own: bool,
    /// Why its file could not be downloaded.
    pub error: Option<String>,
}

/// The colours inside one bubble.
#[derive(Clone)]
pub struct Colors {
    pub fill: Hsla,
    pub paint: Background,
    pub border: Option<Hsla>,
    pub text: Hsla,
    pub quiet: Hsla,
    pub link: Hsla,
    pub read: Hsla,
    pub accent: Hsla,
    pub on_accent: Hsla,
    pub danger: Hsla,
}

impl Colors {
    pub fn of(look: &Look, own: bool) -> Self {
        let t = &look.t;
        let plain = |fill: Hsla, border| Colors {
            fill,
            paint: fill.into(),
            border,
            text: t.text,
            quiet: t.text2,
            link: t.accent_ink,
            read: t.accent_ink,
            accent: t.accent,
            on_accent: t.accent_text,
            danger: t.danger,
        };
        match look.a.bubble {
            BubbleShape::Flat => plain(t.chat, None),
            BubbleShape::Outline => plain(t.chat, Some(if own { t.accent.opacity(0.55) } else { t.text.opacity(0.2) })),
            _ if own => {
                // On a strong fill the accent disappears; the text colour takes its place.
                let clear = contrast(t.accent, t.own) >= 2.2;
                Colors {
                    fill: t.own,
                    paint: look.own_fill(),
                    border: None,
                    text: t.own_text,
                    quiet: t.own_text2,
                    link: t.own_link,
                    read: t.read,
                    accent: if clear { t.accent } else { t.own_text },
                    on_accent: if clear { t.accent_text } else { t.own },
                    danger: if clear { t.danger } else { t.own_text },
                }
            }
            _ => Colors {
                fill: t.other,
                paint: t.other.into(),
                border: None,
                text: t.other_text,
                quiet: t.other_text2,
                link: t.link,
                read: t.link,
                accent: t.accent,
                on_accent: t.accent_text,
                danger: t.danger,
            },
        }
    }
}

/// Where rows of this look start: Flat and left-sided looks keep everything on one side.
pub fn on_right(look: &Look, own: bool) -> bool {
    own && look.a.own_side == Side::Right && look.a.bubble != BubbleShape::Flat
}

fn with_view(view: &Option<WeakEntity<Conversation>>, cx: &mut App, f: impl FnOnce(&mut Conversation, &mut gpui::Context<Conversation>)) {
    if let Some(v) = view {
        v.update(cx, f).ok();
    }
}

// ---- outline ----------------------------------------------------------------------------------

/// Corner radii: top left, top right, bottom right, bottom left.
pub fn corners(shape: BubbleShape, r: f32, right: bool, first: bool, last: bool) -> [f32; 4] {
    let tight = 4f32.min(r);
    // As if the bubble sat at the right; mirrored at the end. `inner` corners face the middle.
    let [inner_top, outer_top, outer_bottom, inner_bottom] = match shape {
        BubbleShape::TopTail if first => [r, 0., r, r],
        BubbleShape::Notch => [r, if first { r } else { tight }, if last { 2. } else { tight }, r],
        BubbleShape::Stack => [r, if first { r } else { tight }, if last { r } else { tight }, r],
        _ => [r, r, r, r],
    };
    if right { [inner_top, outer_top, outer_bottom, inner_bottom] } else { [outer_top, inner_top, inner_bottom, outer_bottom] }
}

/// The tail, overlapping the bubble by a pixel so no seam shows between the two.
fn tail(shape: BubbleShape, right: bool, look: &Look, c: &Colors, own: bool) -> Option<AnyElement> {
    let gradient_end = own && look.a.gradient;
    let (w, h, top) = match shape {
        BubbleShape::TopTail => (8., 13., true),
        BubbleShape::Curl => (7., 20., false),
        BubbleShape::Notch => (7., 14., false),
        _ => return None,
    };
    let fill = if gradient_end && !top { look.t.own_to } else { c.fill };
    let paint = canvas(
        |_, _, _| {},
        move |b: Bounds<Pixels>, _, window, _| {
            // Written for the right side, x growing outwards from the edge of the bubble.
            let edge = if right { b.left() } else { b.right() };
            let sign = if right { 1. } else { -1. };
            let at = |x: f32, y: f32| point(edge + px(x * sign), if top { b.top() + px(y) } else { b.bottom() - px(y) });
            let mut p = PathBuilder::fill();
            match shape {
                BubbleShape::TopTail => {
                    p.move_to(at(-2., 0.));
                    p.line_to(at(w - 2., 0.));
                    p.curve_to(at(w - 1., 2.4), at(w + 0.4, 0.4));
                    p.line_to(at(0., h - 2.));
                    p.line_to(at(-2., h - 2.));
                }
                BubbleShape::Curl => {
                    p.move_to(at(-1., h - 2.));
                    p.line_to(at(0., h - 2.));
                    p.curve_to(at(w - 0.5, 0.2), at(0.2, 4.));
                    p.curve_to(at(-9., 3.6), at(-2.5, -0.8));
                    p.line_to(at(-9., 8.));
                }
                _ => {
                    p.move_to(at(-2., h - 1.));
                    p.line_to(at(0., h - 1.));
                    p.curve_to(at(w - 1., 0.), at(0.8, 3.));
                    p.line_to(at(-6., 0.));
                }
            }
            p.close();
            if let Ok(path) = p.build() {
                window.paint_path(path, fill);
            }
        },
    );
    Some(
        paint
            .absolute()
            .w(px(w))
            .h(px(h))
            .map(|el| if top { el.top_0() } else { el.bottom_0() })
            .map(|el| if right { el.right(px(-w)) } else { el.left(px(-w)) })
            .into_any_element(),
    )
}

// ---- time and status ---------------------------------------------------------------------------

fn ticks(m: &Message, look: &Look, c: &Colors) -> Option<AnyElement> {
    if !m.from_me || matches!(m.kind, Kind::Call | Kind::Notice) {
        return None;
    }
    let read = m.status >= Delivery::Read;
    let ink = if read { c.read } else { c.quiet };
    let glyph = |name: &str, ink| icon(name, 14., ink).into_any_element();
    let word = match m.status {
        Delivery::Failed => "Not sent",
        Delivery::Pending => "Sending",
        Delivery::Sent => "Sent",
        Delivery::Delivered => "Delivered",
        _ => "Read",
    };
    // Trouble is always shown, whatever the style.
    if m.status == Delivery::Failed {
        return Some(glyph("warning-circle-fill", c.danger));
    }
    if m.status == Delivery::Pending && look.a.ticks != Ticks::Words {
        return Some(icon("clock", 12., c.quiet).into_any_element());
    }
    Some(match look.a.ticks {
        Ticks::Hidden => return None,
        Ticks::Words => div().text_color(ink).child(word).into_any_element(),
        Ticks::Checks => glyph(if m.status == Delivery::Sent { "check-bold" } else { "checks-bold" }, ink),
        Ticks::Circles => {
            let one = |filled: bool, shift: f32| {
                div()
                    .size(px(12.))
                    .flex_none()
                    .ml(px(shift))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .border_1()
                    .border_color(ink)
                    .bg(if filled { ink } else { gpui::transparent_black() })
                    .child(icon("check-bold", 7., if filled { c.fill } else { ink }))
            };
            row().child(one(read, 0.)).when(m.status >= Delivery::Delivered, |el| el.child(one(read, -4.))).into_any_element()
        }
    })
}

/// Star, pin, timer, "Edited", time and status, and about how wide that is.
fn meta(ctx: &Ctx, m: &Arc<Message>, c: &Colors, with_ticks: bool, cx: &App) -> (Div, f32) {
    let time = fmt::time(m.ts, cx.settings().clock_24h);
    let mut width = time.chars().map(|ch| if ch == ':' || ch == ' ' { 3.2 } else { 6.9 }).sum::<f32>() + 6.;
    let mut out = row().flex_none().gap(px(3.)).h(px(15.)).text_size(px(11.)).line_height(px(15.)).text_color(c.quiet).whitespace_nowrap();
    for (on, glyph) in [(m.pinned, "push-pin-fill"), (m.starred, "star-fill"), (m.detail.ephemeral > 0, "timer")] {
        if on {
            width += 14.;
            out = out.child(icon(glyph, 11., c.quiet));
        }
    }
    if m.edited && !m.deleted {
        width += 38.;
        let msg = m.clone();
        let live = ctx.view.is_some();
        out = out.child(
            div()
                .id(SharedString::from(format!("edited-{}", m.id)))
                .cursor_pointer()
                .hover(|s| s.underline())
                .role(Role::Button)
                .aria_label("Show earlier versions")
                .child("Edited")
                .on_click(move |_, window, cx| {
                    if live {
                        nav::info(Page::Message { chat: msg.chat.clone(), id: msg.id.clone() }, window, cx)
                    }
                }),
        );
    }
    out = out.child(time);
    if with_ticks && let Some(t) = ticks(m, &ctx.look, c) {
        width += match (ctx.look.a.ticks, m.status) {
            (Ticks::Words, Delivery::Delivered | Delivery::Pending) => 54.,
            (Ticks::Words, _) => 30.,
            (Ticks::Circles, _) => 24.,
            _ => 17.,
        };
        out = out.child(t);
    }
    (out, width)
}

// ---- parts ------------------------------------------------------------------------------------

/// What a message says in one line, for quotes and the pinned bar.
pub fn summary(kind: Kind, text: &str) -> String {
    let flat = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ");
    let flat = text::parse(&flat, &[]).into_iter().map(|b| b.text).collect::<Vec<_>>().join(" ");
    if flat.is_empty() { kind.label().to_owned() } else { text::shorten(&flat, 240).to_owned() }
}

fn quote(ctx: &Ctx, m: &Arc<Message>, q: &Quote, c: &Colors, hide: bool, cx: &App) -> AnyElement {
    let own = q.from_me;
    let who = if own { "You".to_owned() } else if q.sender_name.is_empty() { "Unknown".into() } else { q.sender_name.clone() };
    let tint = if own { c.link } else { ctx.look.person(&q.sender, c.fill) };
    let line = summary(q.kind, &q.text);
    let (view, id) = (ctx.view.clone(), q.id.clone());
    let thumb = if q.kind.is_visual() && !hide { ctx.thumb(&m.chat, &q.id, true, cx) } else { None };
    let wash = c.quiet.opacity(0.13);
    row()
        .id(SharedString::from(format!("quote-{}", m.id)))
        .min_w(px(120.))
        .items_stretch()
        .rounded(px((ctx.look.a.radius - 4.).clamp(3., 10.)))
        .overflow_hidden()
        .bg(wash)
        .hover(|s| s.bg(c.quiet.opacity(0.2)))
        .cursor_pointer()
        .role(Role::Button)
        .aria_label(format!("Go to the message from {who}"))
        .child(div().w(px(3.)).flex_none().bg(tint))
        .child(
            grow()
                .px(px(8.))
                .py(px(5.))
                .text_size(px((ctx.look.a.text_size - 1.5).max(11.)))
                .line_height(px((ctx.look.a.text_size * 1.3).round()))
                .child(
                    div()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tint)
                        .child(crate::ui::kit::words(if hide { private(&who, cx) } else { who })),
                )
                .child(
                    row()
                        .gap(px(4.))
                        .text_color(c.quiet)
                        .children(q.kind.icon().map(|g| icon(g, 13., c.quiet)))
                        .child(div().min_w_0().line_clamp(2).child(crate::ui::kit::words(if hide { private(&line, cx) } else { line }))),
                ),
        )
        .children(thumb.map(|i| img(i).w(px(46.)).min_h(px(46.)).flex_none().object_fit(ObjectFit::Cover)))
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            let id = id.clone();
            with_view(&view, cx, |v, cx| v.reveal(&id, window, cx))
        })
        .into_any_element()
}

fn link_card(ctx: &Ctx, m: &Arc<Message>, l: &Link, c: &Colors, cx: &App) -> AnyElement {
    let host = l.url.split("://").nth(1).unwrap_or(&l.url).split('/').next().unwrap_or_default().trim_start_matches("www.").to_owned();
    let url = l.url.clone();
    let thumb = ctx.thumb(&m.chat, &m.id, m.has_thumb, cx);
    col()
        .id(SharedString::from(format!("link-{}", m.id)))
        .max_w(px(330.))
        .rounded(px((ctx.look.a.radius - 4.).clamp(3., 10.)))
        .overflow_hidden()
        .bg(c.quiet.opacity(0.11))
        .hover(|s| s.bg(c.quiet.opacity(0.18)))
        .cursor_pointer()
        .role(Role::Link)
        .aria_label(format!("Open {host}"))
        .children(thumb.map(|i| img(i).w_full().h(px(150.)).object_fit(ObjectFit::Cover)))
        .child(
            col()
                .px(px(10.))
                .py(px(8.))
                .gap(px(2.))
                .when(!l.title.is_empty(), |el| {
                    el.child(div().text_size(px(13.)).line_height(px(18.)).font_weight(FontWeight::SEMIBOLD).line_clamp(2).child(l.title.clone()))
                })
                .when(!l.description.is_empty(), |el| {
                    el.child(div().text_size(px(12.)).line_height(px(16.)).line_clamp(2).text_color(c.quiet).child(l.description.clone()))
                })
                .child(row().gap(px(4.)).text_size(px(11.)).text_color(c.quiet).child(icon("link", 12., c.quiet)).child(host)),
        )
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            text::open_url(&url)
        })
        .into_any_element()
}

/// The same emoji together, most used first: (emoji, who, mine).
pub fn tally(list: &[Reaction]) -> Vec<(String, Vec<String>, bool)> {
    let mut out: Vec<(String, Vec<String>, bool)> = vec![];
    for r in list.iter().filter(|r| !r.emoji.is_empty()) {
        let who = if r.from_me { "You".to_owned() } else { r.sender_name.clone() };
        match out.iter_mut().find(|o| o.0 == r.emoji) {
            Some(o) => {
                o.1.push(who);
                o.2 |= r.from_me;
            }
            None => out.push((r.emoji.clone(), vec![who], r.from_me)),
        }
    }
    out.sort_by_key(|o| std::cmp::Reverse(o.1.len()));
    out
}

pub fn react(m: &Message, emoji: &str, cx: &mut App) {
    let mine = m.reactions.iter().any(|r| r.from_me && r.emoji == emoji);
    let emoji = if mine { String::new() } else { emoji.to_owned() };
    cx.hub().read(cx).send(Command::React { chat: m.chat.clone(), id: m.id.clone(), emoji });
}

fn reactions(ctx: &Ctx, m: &Arc<Message>) -> Option<Div> {
    let list = tally(&m.reactions);
    if list.is_empty() {
        return None;
    }
    let look = &ctx.look;
    let t = &look.t;
    let bg = if look.dark { t.popover } else { t.other };
    let more = list.len().saturating_sub(6);
    Some(
        row()
            .flex_wrap()
            .gap(px(3.))
            .children(list.into_iter().take(6).map(|(emoji, who, mine)| {
                let n = who.len();
                let (msg, live, pick) = (m.clone(), ctx.view.is_some(), emoji.clone());
                let el = row()
                    .id(SharedString::from(format!("re-{}-{emoji}", m.id)))
                    .h(px(23.))
                    .px(px(6.))
                    .gap(px(3.))
                    .rounded(px(12.))
                    .bg(if mine { crate::ui::chat::over(t.accent.opacity(0.22), bg) } else { bg })
                    .border_1()
                    .border_color(if mine { t.accent.opacity(0.6) } else { t.line })
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(t.text2)
                    .cursor_pointer()
                    .hover(|s| s.border_color(t.text3))
                    .tab_index(0)
                    .role(Role::Button)
                    .aria_label(format!("{emoji} from {}", who.join(", ")))
                    .tooltip(tip(who.join(", "), None))
                    .child(div().font_family(EMOJI).child(emoji.clone()))
                    .when(n > 1, |el| el.child(n.to_string()))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        if live {
                            react(&msg, &pick, cx)
                        }
                    });
                crate::motion::enter(el, SharedString::from(format!("re-in-{}-{emoji}", m.id)), look.a.motion.reaction, 0., 200, look)
            }))
            .when(more > 0, |el| el.child(div().text_size(px(11.)).text_color(t.text2).child(format!("+{more}")))),
    )
}

fn follow(ctx: &Ctx) -> Option<Follow> {
    ctx.view.as_ref()?;
    Some(Rc::new(|target: &Target, window: &mut Window, cx: &mut App| match target {
        Target::Url(url) => text::open_url(url),
        Target::Person(user) => {
            let hub = cx.hub();
            let hub = hub.read(cx);
            let phone = format!("{user}@s.whatsapp.net");
            let known = hub.chat(&phone).is_some() || hub.store.contact(&phone).ok().flatten().is_some();
            let jid = if known { phone } else { hub.store.canonical(&format!("{user}@lid")) };
            nav::open_chat(jid, window, cx)
        }
    }))
}

fn failure(m: &Arc<Message>, look: &Look, right: bool) -> AnyElement {
    let t = &look.t;
    let why = m.detail.error.clone().filter(|e| !e.is_empty()).unwrap_or_else(|| "This message was not sent.".into());
    let msg = m.clone();
    row()
        .mt(px(3.))
        .gap(px(6.))
        .when(right, |el| el.justify_end())
        .text_size(px(12.))
        .line_height(px(16.))
        .text_color(t.danger)
        .child(icon("warning-circle-fill", 14., t.danger))
        .child(div().min_w_0().child(why))
        .child(
            div()
                .id(SharedString::from(format!("retry-{}", m.id)))
                .flex_none()
                .font_weight(FontWeight::SEMIBOLD)
                .cursor_pointer()
                .hover(|s| s.underline())
                .tab_index(0)
                .role(Role::Button)
                .child("Retry")
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    cx.hub().read(cx).send(Command::Retry { chat: msg.chat.clone(), id: msg.id.clone() })
                }),
        )
        .into_any_element()
}

// ---- the whole row ----------------------------------------------------------------------------

/// Text of a message, cut when it is very long.
fn body(ctx: &Ctx, m: &Arc<Message>, s: &State, c: &Colors, hide: bool, reserve: f32, cx: &App) -> Vec<AnyElement> {
    let look = &ctx.look;
    let long = m.text.len() > LONG && !s.expanded && ctx.query.is_empty();
    let shown = if long { text::shorten(&m.text, LONG - 200) } else { &m.text };
    let ink = Ink {
        text: c.text,
        quiet: c.quiet,
        link: c.link,
        code: c.quiet.opacity(0.14),
        mark: look.t.warning.opacity(0.42),
        size: look.a.text_size,
    };
    let blocks = if hide {
        vec![text::Block { kind: text::BlockKind::Text, text: private(shown, cx), spans: vec![] }]
    } else {
        text::parse(shown, &m.detail.mentions)
    };
    let mut out = vec![text::draw(&m.id, &blocks, &ctx.query, if long { 0. } else { reserve }, &ink, follow(ctx))];
    if long {
        let (view, id) = (ctx.view.clone(), m.id.clone());
        out.push(
            div()
                .id(SharedString::from(format!("more-{}", m.id)))
                .pt(px(2.))
                .pb(px(if reserve > 0. { 12. } else { 0. }))
                .text_size(px(look.a.text_size - 0.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c.link)
                .cursor_pointer()
                .tab_index(0)
                .role(Role::Button)
                .child("Read more")
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    let id = id.clone();
                    with_view(&view, cx, |v, cx| v.expand(id, cx))
                })
                .into_any_element(),
        );
    }
    out
}

pub fn message(ctx: &Ctx, m: &Arc<Message>, album: &[Arc<Message>], s: &State, window: Option<&mut Window>, cx: &mut App) -> AnyElement {
    let look = &ctx.look;
    let a = &look.a;
    let t = &look.t;
    let own = m.from_me;
    let flat = a.bubble == BubbleShape::Flat;
    let right = on_right(look, own);
    let c = Colors::of(look, own);
    let hide = ctx.view.is_some() && cx.settings().discreet && !s.hover;
    let gone = m.deleted;
    // With "keep deleted" on, the content survives and is shown with a mark.
    let kept = gone && (!m.text.is_empty() || m.detail.media.is_some());
    let huge = a.big_emoji && m.kind == Kind::Text && !gone && m.detail.quote.is_none() && m.detail.link.is_none();
    let huge = huge.then(|| text::only_emoji(&m.text)).flatten().filter(|n| *n <= 3);
    let sticker = m.kind == Kind::Sticker && (!gone || kept);
    let bare = huge.is_some() || sticker;
    let visual = m.kind.is_visual() && (!gone || kept);
    let only_picture = visual && m.text.is_empty() && m.detail.quote.is_none() && !m.detail.forwarded && !gone;
    let named = s.first && !own && ctx.group && !flat && !bare;
    let pad = if flat || bare { 0. } else { 4. };
    let inside = a.time == TimePlace::Inside && !flat;

    let (when_, width) = meta(ctx, m, &c, true, cx);
    let reserve = if inside { width + 4. } else { 0. };

    // ---- what is in it
    let mut parts: Vec<AnyElement> = vec![];
    let line = |el: Div| el.px(px(if flat || bare { 0. } else { 6. }));
    if named {
        let ink = if a.coloured_names { look.person(&m.sender, c.fill) } else { c.quiet };
        let name = if hide { private(&m.sender_name, cx) } else { m.sender_name.clone() };
        let (jid, live) = (m.sender.clone(), ctx.view.is_some());
        parts.push(
            line(div())
                .id(SharedString::from(format!("who-{}", m.id)))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(12.5))
                .line_height(px(18.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(ink)
                .cursor_pointer()
                .hover(|s| s.underline())
                .child(name)
                .on_click(move |_, window, cx| {
                    if live {
                        nav::info(Page::Chat(jid.clone()), window, cx)
                    }
                })
                .into_any_element(),
        );
    }
    if m.detail.forwarded && !gone {
        parts.push(
            line(row()).gap(px(4.)).text_size(px(12.)).line_height(px(17.)).text_color(c.quiet).italic().child(icon("share-fat", 13., c.quiet)).child("Forwarded").into_any_element(),
        );
    }
    if gone {
        parts.push(
            line(row())
                .gap(px(5.))
                .text_size(px(if kept { 12. } else { a.text_size }))
                .line_height(px((a.text_size * 1.42).round()))
                .text_color(c.quiet)
                .italic()
                .child(icon("prohibit", 14., c.quiet))
                .child(if kept { "Deleted" } else if own { "You deleted this message" } else { "This message was deleted" })
                .when(!kept && inside, |el| el.child(div().w(px(width)).flex_none()))
                .into_any_element(),
        );
    }
    let mut text_last = gone && !kept;
    if !gone || kept {
        if let Some(q) = &m.detail.quote {
            parts.push(quote(ctx, m, q, &c, hide, cx));
        }
        let inner = (a.radius - pad).max(3.);
        let special = match m.kind {
            _ if !album.is_empty() => Some(media::album(ctx, album, inner, hide, cx)),
            Kind::Image | Kind::Video | Kind::Gif => Some(media::visual(ctx, m, inner, hide, cx)),
            Kind::Sticker => Some(media::sticker(ctx, m, hide, cx)),
            Kind::Voice => Some(media::voice(ctx, m, &c, cx)),
            Kind::Audio => Some(media::audio(ctx, m, &c, hide, cx)),
            Kind::Document => Some(media::document(ctx, m, &c, hide, cx)),
            Kind::Location => Some(media::location(m, &c, hide)),
            Kind::Contact => Some(media::contacts(m, &c, hide, cx)),
            Kind::Poll => Some(media::poll(ctx, m, &c, hide, window, cx)),
            Kind::Event => Some(media::event(m, &c, hide, cx)),
            Kind::Invite => Some(media::invite(m, &c, hide, cx)),
            Kind::Call => Some(media::call(m, &c)),
            Kind::ViewOnce | Kind::Unsupported => Some(media::explained(m, &c)),
            Kind::Text | Kind::Notice => None,
        };
        if let Some(el) = special {
            let edge = m.kind.is_visual() || matches!(m.kind, Kind::Document | Kind::Sticker);
            parts.push(if edge { el } else { line(div()).py(px(3.)).child(el).into_any_element() });
        }
        if let Some(l) = m.detail.link.as_ref().filter(|l| m.kind == Kind::Text && !hide && !(l.title.is_empty() && l.description.is_empty())) {
            parts.push(link_card(ctx, m, l, &c, cx));
        }
        let speaks = matches!(m.kind, Kind::Text | Kind::Image | Kind::Video | Kind::Gif | Kind::Document | Kind::Audio | Kind::Voice);
        if let Some(n) = huge {
            let size = match n {
                1 => 52.,
                2 => 44.,
                _ => 38.,
            };
            parts.push(div().text_size(px(size)).line_height(px(size * 1.2)).font_family(EMOJI).child(if hide { private(&m.text, cx) } else { m.text.trim().to_owned() }).into_any_element());
        } else if speaks && !m.text.is_empty() {
            let (w, _) = m.detail.media.as_ref().map_or((0., 0.), |x| media::fit(x.width, x.height));
            parts.push(
                line(div())
                    .when(m.kind.is_visual(), |el| el.max_w(px(w.max(220.))).pt(px(2.)))
                    .pb(px(if flat { 0. } else { 1. }))
                    .children(body(ctx, m, s, &c, hide, reserve, cx))
                    .into_any_element(),
            );
            text_last = true;
        }
    }
    if let Some(error) = &s.error {
        parts.push(line(row()).gap(px(5.)).text_size(px(12.)).text_color(c.danger).child(icon("warning-circle", 14., c.danger)).child(div().min_w_0().child(format!("Not downloaded: {error}"))).into_any_element());
    }

    // ---- the time
    let on_picture = inside && only_picture;
    let in_flow = inside && !text_last && !on_picture;
    if in_flow {
        parts.push(line(row()).justify_end().mt(px(-2.)).child(if bare { pill(ctx, m, cx) } else { when_ } ).into_any_element());
    } else if inside && !on_picture {
        parts.push(when_.absolute().right(px(9.)).bottom(px(5.)).into_any_element());
    } else if on_picture {
        let white = Colors { text: gpui::white(), quiet: gpui::white().opacity(0.92), read: gpui::hsla(0.55, 0.9, 0.75, 1.), danger: gpui::white(), fill: gpui::black(), ..c.clone() };
        parts.push(
            meta(ctx, m, &white, true, cx).0.absolute().right(px(9.)).bottom(px(9.)).h(px(20.)).px(px(7.)).rounded(px(10.)).bg(gpui::black().opacity(0.45)).into_any_element(),
        );
    }

    // ---- the outline
    let [tl, tr, br, bl] = corners(a.bubble, a.radius, right, s.first, s.last);
    let pointed = if a.bubble == BubbleShape::TopTail { s.first } else { s.last };
    let bubble = col()
        .relative()
        .min_w_0()
        .gap(px(3.))
        .when(!flat && !bare, |el| {
            el.p(px(pad))
                .when(!only_picture && !visual, |el| el.py(px(6.)))
                .bg(c.paint)
                .rounded_tl(px(tl))
                .rounded_tr(px(tr))
                .rounded_br(px(br))
                .rounded_bl(px(bl))
                .when_some(c.border, |el, b| el.border_1().border_color(b))
                .when(pointed, |el| el.children(tail(a.bubble, right, look, &c, own)))
        })
        .when(gone && kept, |el| el.opacity(0.75))
        .text_size(px(a.text_size.min(15.)))
        .text_color(c.text)
        .children(parts);

    // ---- around the bubble
    let marks = reactions(ctx, m);
    let place = if flat { ReactionPlace::Row } else { a.reactions };
    let corner = place == ReactionPlace::Corner && marks.is_some();
    let below = match a.time {
        TimePlace::Below if !flat && s.last => Some(meta(ctx, m, &Colors { quiet: t.text3, read: t.accent_ink, fill: t.chat, danger: t.danger, ..c.clone() }, true, cx).0),
        TimePlace::Hover if !flat && own && (s.newest_own || m.status <= Delivery::Pending) => {
            let outside = Colors { quiet: t.text3, read: t.accent_ink, fill: t.chat, danger: t.danger, ..c.clone() };
            ticks(m, look, &outside).map(|k| row().text_size(px(11.)).line_height(px(15.)).child(k))
        }
        _ => None,
    };
    let framed = div()
        .relative()
        .min_w_0()
        .child(bubble)
        .when(corner, |el| el.mt(px(14.)))
        .when_some(marks, |el, r| match place {
            ReactionPlace::Corner => el.child(r.absolute().top(px(-15.)).flex_nowrap().map(|r| if right { r.left(px(-10.)) } else { r.right(px(-10.)) })),
            ReactionPlace::Edge => el.child(r.mt(px(-7.)).mb(px(2.)).px(px(8.)).when(right, |r| r.justify_end())),
            ReactionPlace::Row => el.child(r.mt(px(4.)).when(right, |r| r.justify_end())),
        });
    let share = if flat { 1. } else if ctx.narrow { a.width.max(0.8) } else { a.width };
    let column = col()
        .min_w_0()
        .max_w(px(if flat { 900. } else { 640. }))
        .map(|el| if right { el.items_end() } else { el.items_start() })
        .child(framed)
        .children(below.map(|b| b.mt(px(3.)).px(px(4.))))
        .when(m.status == Delivery::Failed && own, |el| el.child(failure(m, look, right)));

    let line_ = row()
        .w_full()
        .min_w_0()
        .items_end()
        .gap(px(8.))
        .when(right, |el| el.justify_end())
        .map(|el| {
            let faces = match a.avatars {
                AvatarIn::Never => false,
                AvatarIn::Groups => ctx.group || flat,
                AvatarIn::Always => true,
            };
            if flat { flat_row(ctx, m, s, faces, hide, column, cx) } else { faced(el, ctx, m, s, faces && !right, share, column, cx) }
        });

    outer(ctx, m, s, line_, cx)
}

/// The time under a sticker or large emoji, on a chip because the wallpaper is behind it.
fn pill(ctx: &Ctx, m: &Arc<Message>, cx: &App) -> Div {
    let t = &ctx.look.t;
    let c = Colors { quiet: t.other_text2, read: t.link, fill: t.other, danger: t.danger, ..Colors::of(&ctx.look, false) };
    meta(ctx, m, &c, true, cx).0.h(px(20.)).px(px(7.)).rounded(px(10.)).bg(t.other)
}

#[allow(clippy::too_many_arguments)]
fn faced(el: Div, ctx: &Ctx, m: &Arc<Message>, s: &State, face: bool, share: f32, column: Div, cx: &App) -> Div {
    let held = div().min_w_0().max_w(relative(share)).child(column);
    let tools = beside(ctx, m, s, cx);
    if on_right(&ctx.look, m.from_me) {
        return el.children(tools).child(held);
    }
    if !face {
        return el.child(held).children(tools);
    }
    let (jid, live) = (m.sender.clone(), ctx.view.is_some());
    let picture = s.last.then(|| {
        div()
            .id(SharedString::from(format!("face-{}", m.id)))
            .cursor_pointer()
            .child(avatar(&m.sender, &m.sender_name, ctx.face(&m.sender, cx).as_deref(), 28.))
            .on_click(move |_, window, cx| {
                if live {
                    nav::info(Page::Chat(jid.clone()), window, cx)
                }
            })
    });
    el.child(div().w(px(28.)).flex_none().children(picture)).child(held).children(tools)
}

/// Discord and Slack: a face and a header for the first of a run, only text for the rest.
fn flat_row(ctx: &Ctx, m: &Arc<Message>, s: &State, faces: bool, hide: bool, column: Div, cx: &App) -> Div {
    let look = &ctx.look;
    let t = &look.t;
    let time = fmt::time(m.ts, cx.settings().clock_24h);
    let name = if m.from_me { "You".to_owned() } else { m.sender_name.clone() };
    let ink = if look.a.coloured_names { look.person(&m.sender, t.chat) } else { t.text };
    let c = Colors::of(look, m.from_me);
    let gutter = 38.;
    row()
        .w_full()
        .items_start()
        .gap(px(12.))
        .child(
            div()
                .w(px(gutter))
                .flex_none()
                .text_size(px(10.))
                .line_height(px(21.))
                .text_color(t.text3)
                .text_right()
                .when(s.first && faces, |el| el.pt(px(2.)).child(avatar(&m.sender, &name, ctx.face(&m.sender, cx).as_deref(), gutter)))
                .when(!s.first && s.hover, |el| el.child(time.clone())),
        )
        .child(
            grow()
                .when(s.first, |el| {
                    el.child(
                        row()
                            .gap(px(8.))
                            .items_baseline()
                            .line_height(px(20.))
                            .child(div().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().text_size(px(look.a.text_size)).font_weight(FontWeight::SEMIBOLD).text_color(ink).child(crate::ui::kit::words(if hide { private(&name, cx) } else { name })))
                            .child(meta(ctx, m, &Colors { quiet: t.text3, ..c.clone() }, true, cx).0),
                    )
                })
                .child(column),
        )
        .children(beside(ctx, m, s, cx))
}

/// What appears next to a message under the pointer: its time when that is hidden, and quick actions.
fn beside(ctx: &Ctx, m: &Arc<Message>, s: &State, cx: &App) -> Option<AnyElement> {
    let look = &ctx.look;
    let t = &look.t;
    if !s.hover || s.selected.is_some() || ctx.view.is_none() {
        return None;
    }
    let flat = look.a.bubble == BubbleShape::Flat;
    let right = on_right(look, m.from_me);
    let time = (look.a.time == TimePlace::Hover && !flat).then(|| {
        div().flex_none().px(px(4.)).text_size(px(11.)).text_color(t.text3).whitespace_nowrap().child(fmt::time(m.ts, cx.settings().clock_24h))
    });
    let (view, id) = (ctx.view.clone(), m.id.clone());
    let button = |key: &str, glyph: &'static str, label: &'static str| icon_button(SharedString::from(format!("{key}-{id}")), glyph, label).size(28., 16.);
    let (v1, m1, v2, m2, v3, m3) = (view.clone(), m.clone(), view.clone(), m.clone(), view, m.clone());
    let buttons = row()
        .flex_none()
        .gap(px(1.))
        .p(px(1.))
        .rounded(px(10.))
        .when(flat, |el| el.absolute().top(px(-14.)).right(px(8.)))
        .bg(t.popover)
        .border_1()
        .border_color(t.line)
        .when(!m.deleted, |el| {
            el.child(button("react", "smiley", "React").on_open(move |at, window, cx| with_view(&v1, cx, |v, cx| v.quick_reactions(&m1, at, window, cx))))
                .child(button("reply", "arrow-bend-up-left", "Reply").on_click(move |_, window, cx| with_view(&v2, cx, |v, cx| v.reply(&m2, window, cx))))
        })
        .child(button("more", "dots-three", "More").on_open(move |at, window, cx| with_view(&v3, cx, |v, cx| v.menu(&m3, at.into(), window, cx))));
    // Beside the bubble without taking part in the layout, so nothing moves when it appears.
    if flat {
        return Some(buttons.into_any_element());
    }
    let tools = row().absolute().top_0().h(px(32.)).gap(px(2.));
    let tools = if right { tools.right_0().children(time).child(buttons) } else { tools.left_0().child(buttons).children(time) };
    Some(div().relative().w_0().h(px(32.)).flex_none().child(tools).into_any_element())
}

/// Space around the row, and everything that works on the whole of it.
fn outer(ctx: &Ctx, m: &Arc<Message>, s: &State, inner: Div, cx: &mut App) -> AnyElement {
    let look = &ctx.look;
    let t = &look.t;
    let (near, far) = look.gaps();
    let flat = look.a.bubble == BubbleShape::Flat;
    let flash = s.flash;
    let base: Stateful<Div> = row()
        .id(SharedString::from(format!("row-{}", m.id)))
        .relative()
        .w_full()
        .pt(if s.first { far } else { near })
        .px(px(if ctx.narrow { 14. } else { 24. }))
        .when(flat, |el| el.pb(near));
    let Some(view) = ctx.view.clone() else { return base.child(inner).into_any_element() };
    let place = Rc::new(Cell::new(Bounds::<Pixels>::default()));
    let put = place.clone();
    let (v1, id1) = (view.clone(), m.id.clone());
    let (v2, m2) = (view.clone(), m.clone());
    let (v3, m3) = (view.clone(), m.clone());
    let (v4, m4) = (view.clone(), m.clone());
    let (v5, id5) = (view, m.id.clone());
    let choosing = s.selected.is_some();
    let double = cx.settings().double_click;
    let ring = t.accent;
    let inner = match s.selected {
        Some(on) => row().w_full().gap(px(12.)).child(icon(if on { "check-circle-fill" } else { "circle-dashed" }, 20., if on { t.accent } else { t.text3 })).child(grow().child(inner)),
        None => inner,
    };
    base.role(Role::ListItem)
        .aria_label(format!("{}: {}", if m.from_me { "You" } else { &m.sender_name }, summary(m.kind, &m.text)))
        .border_1()
        .border_color(gpui::transparent_black())
        .tab_index(0)
        .focus_visible(move |s| s.border_color(ring))
        .when(flat && s.hover, |el| el.bg(t.hover))
        .when(s.selected == Some(true), |el| el.bg(t.accent.opacity(0.14)))
        .when(flash, |el| el.bg(t.accent.opacity(0.2)))
        .child(canvas(move |b, _, _| put.set(b), |_, _, _, _| {}).absolute().inset_0().size_full())
        .child(inner)
        .on_hover(move |on, _, cx| {
            let id = id1.clone();
            v1.update(cx, |v, cx| v.hovered(id, *on, cx)).ok();
        })
        .on_mouse_down(MouseButton::Right, move |e: &MouseDownEvent, window, cx| {
            cx.stop_propagation();
            v2.update(cx, |v, cx| v.menu(&m2, e.position.into(), window, cx)).ok();
        })
        .on_mouse_down(MouseButton::Left, move |e: &MouseDownEvent, window, cx| {
            if e.click_count == 2 && !choosing && !m3.deleted {
                match double {
                    DoubleClick::React => {
                        if let Some(first) = cx.settings().quick_reactions.first().cloned() {
                            react(&m3, &first, cx)
                        }
                    }
                    DoubleClick::Reply => {
                        v3.update(cx, |v, cx| v.reply(&m3, window, cx)).ok();
                    }
                    DoubleClick::Nothing => {}
                }
            }
        })
        .on_key_down(move |e: &KeyDownEvent, window, cx| {
            if e.keystroke.key == "enter" && !choosing {
                cx.stop_propagation();
                v4.update(cx, |v, cx| v.menu(&m4, place.get().into(), window, cx)).ok();
            }
        })
        .when(choosing, |el| {
            el.cursor_pointer().on_click(move |_: &ClickEvent, _, cx| {
                v5.update(cx, |v, cx| v.toggle(&id5, cx)).ok();
            })
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outlines_are_mirrored() {
        for &shape in BubbleShape::ALL {
            for (first, last) in [(true, true), (true, false), (false, true), (false, false)] {
                let [tl, tr, br, bl] = corners(shape, 18., true, first, last);
                assert_eq!(corners(shape, 18., false, first, last), [tr, tl, bl, br]);
            }
        }
        assert_eq!(corners(BubbleShape::TopTail, 10., true, true, false), [10., 0., 10., 10.]);
        assert_eq!(corners(BubbleShape::Stack, 18., true, false, false), [18., 4., 4., 18.]);
    }

    #[test]
    fn reactions_are_counted_together() {
        let r = |who: &str, emoji: &str, me| Reaction { sender: who.into(), sender_name: who.into(), emoji: emoji.into(), from_me: me };
        let t = tally(&[r("a", "👍", false), r("b", "😂", false), r("me", "😂", true), r("c", "", false)]);
        assert_eq!(t, [("😂".to_owned(), vec!["b".to_owned(), "You".to_owned()], true), ("👍".to_owned(), vec!["a".to_owned()], false)]);
    }

    #[test]
    fn summaries_are_one_plain_line() {
        assert_eq!(summary(Kind::Text, "*House*\n- a\n\nb"), "House •  a b".replace("•  a", "- a"));
        assert_eq!(summary(Kind::Image, ""), "Photo");
    }
}
