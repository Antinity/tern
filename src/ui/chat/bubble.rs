//! One message as a row: its outline, who wrote it, what it answers, when, and what people thought of it.
//!
//! The appearance studio draws its preview with the same code, so nothing here may need a store
//! or a conversation when `Ctx::view` is `None`.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyElement, App, Background, Bounds, ClickEvent, Div, FocusHandle, FontWeight, Hsla, Image, ImageFormat, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, ObjectFit, ParentElement, Pixels, Role, SharedString, Stateful,
    StatefulInteractiveElement, Styled, StyledImage, WeakEntity, Window, canvas, div, img, prelude::FluentBuilder, px, relative,
};

use super::text::{self, Follow, Ink, Target};
use super::select::Drawn;
use super::{Conversation, media, outline};
use crate::hub::ActiveHub;
use crate::model::*;
use crate::settings::{ActiveSettings, DoubleClick};
use crate::theme::{AvatarIn, BubbleShape, Look, ReactionPlace, Side, Ticks, TimePlace, contrast, readable};
use crate::ui::info::Page;
use crate::ui::kit::*;
use crate::ui::{fmt, nav};
use crate::wa::Command;

/// Longer texts are cut until asked for: so many bytes, or so many lines.
const LONG: usize = 1200;
const LINES: usize = 24;

/// The quick actions beside a bubble: this high, this far from it, and with the time about this wide.
const TOOLS: f32 = 32.;
const BESIDE: f32 = 8.;
const ROOM: f32 = 100.;
/// The picture of who wrote it.
const FACE: f32 = 28.;
/// The marks at the left while messages are being selected, and the gap after them.
const MARK: f32 = 20.;
const MARKED: f32 = MARK + 12.;

type Shared<K, V> = Rc<RefCell<HashMap<K, V>>>;

/// What all rows of one conversation have in common.
#[derive(Clone)]
pub struct Ctx {
    pub look: Look,
    pub view: Option<WeakEntity<Conversation>>,
    pub group: bool,
    pub narrow: bool,
    /// Set while glass floats over the messages.
    pub below: Option<crate::ui::glass::Below>,
    /// What the search bar is looking for.
    pub query: String,
    pub thumbs: Shared<String, Option<Arc<Image>>>,
    /// The colours of a picture's upper and lower half, for glass it lies behind.
    tones: Shared<String, Option<(Hsla, Hsla)>>,
    pub faces: Shared<String, Option<String>>,
    /// Files already asked for, so a failing download is not repeated every frame.
    pub asked: Rc<RefCell<HashSet<String>>>,
    pub drawn: Rc<RefCell<Drawn>>,
    /// How far the marks for selecting have come in: 0 away, 1 in their place.
    pub marks: f32,
    /// The stops of the keyboard on messages, by their ids, and on the pictures in them.
    pub stops: Shared<String, FocusHandle>,
    /// The one of them that has the keyboard, when that is to be seen.
    pub on: Option<String>,
    /// A screen reader is there. Nobody else needs the names of messages, which have to be put together.
    pub heard: bool,
}

impl Ctx {
    pub fn new(look: Look, view: Option<WeakEntity<Conversation>>, group: bool) -> Self {
        Self {
            look,
            view,
            group,
            narrow: false,
            below: None,
            query: String::new(),
            thumbs: Rc::default(),
            tones: Rc::default(),
            faces: Rc::default(),
            asked: Rc::default(),
            drawn: Rc::default(),
            marks: 0.,
            stops: Rc::default(),
            on: None,
            heard: false,
        }
    }
    pub fn stop(&self, key: &str, cx: &App) -> FocusHandle {
        if let Some(known) = self.stops.borrow().get(key) {
            return known.clone();
        }
        let new = cx.focus_handle().tab_index(0).tab_stop(true);
        self.stops.borrow_mut().insert(key.to_owned(), new.clone());
        new
    }
    /// The accent as it can be seen on the paper.
    fn line(&self) -> Hsla {
        readable(self.look.t.accent, self.look.t.chat, 4.5)
    }
    /// Tells the glass above, if there is any, that a picture is here.
    pub fn shine(&self, m: &Message, radius: f32, cx: &App) -> Option<impl IntoElement + use<>> {
        let below = self.below.clone()?;
        let known = self.tones.borrow().get(&m.id).copied();
        let tone = known.unwrap_or_else(|| {
            let bytes = m.has_thumb.then(|| cx.hub().read(cx).store.thumb(&m.chat, &m.id).ok().flatten()).flatten();
            let tone = bytes.and_then(|b| crate::ui::glass::tone(&b));
            self.tones.borrow_mut().insert(m.id.clone(), tone);
            tone
        });
        let (top, bottom) = tone?;
        let tell = move |bounds, _: &mut Window, _: &mut App| below.borrow_mut().add(crate::ui::glass::Shape { bounds, radius, top, bottom });
        Some(canvas(tell, |_, _, _, _| {}).absolute().inset_0().size_full())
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
    /// What stands for text that must not be read.
    pub fn veil(&self, hide: bool) -> Option<Hsla> {
        hide.then(|| self.quiet.opacity(self.quiet.a * 0.32))
    }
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

/// Remembers where its parent is drawn, for the box that selects messages: as what stands for the message `id`,
/// as something that a press on it is meant for, or as both.
fn note(ctx: &Ctx, id: Option<&str>, solid: bool) -> impl IntoElement {
    let (drawn, id) = (ctx.drawn.clone(), id.map(str::to_owned));
    let put = move |b: Bounds<Pixels>, _: &mut Window, _: &mut App| {
        let mut drawn = drawn.borrow_mut();
        drawn.bubbles.extend(id.map(|id| (id, b)));
        drawn.solid.extend(solid.then_some(b));
    };
    canvas(put, |_, _, _, _| {}).absolute().inset_0().size_full()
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
        BubbleShape::Notch => [r, if first { r } else { tight }, if last { 0. } else { tight }, r],
        BubbleShape::Stack => [r, if first { r } else { tight }, if last { r } else { tight }, r],
        _ => [r, r, r, r],
    };
    if right { [inner_top, outer_top, outer_bottom, inner_bottom] } else { [outer_top, inner_top, inner_bottom, outer_bottom] }
}

// ---- time and status ---------------------------------------------------------------------------

/// "4 photos", "3 photos and videos".
pub fn in_album(album: &[Arc<Message>]) -> String {
    if album.iter().all(|m| m.kind == Kind::Image) { fmt::plural(album.len(), "photo") } else { format!("{} photos and videos", album.len()) }
}

/// How far a message of mine got, in a word.
fn progress(status: Delivery) -> &'static str {
    match status {
        Delivery::Failed => "Not sent",
        Delivery::Pending => "Sending",
        Delivery::Sent => "Sent",
        Delivery::Delivered => "Delivered",
        Delivery::Read | Delivery::Played => "Read",
    }
}

fn ticks(m: &Message, look: &Look, c: &Colors) -> Option<AnyElement> {
    if !m.from_me || matches!(m.kind, Kind::Call | Kind::Notice) {
        return None;
    }
    let read = m.status >= Delivery::Read;
    let ink = if read { c.read } else { c.quiet };
    let glyph = |name: &str, ink| icon(name, 14., ink).into_any_element();
    // Trouble is always shown, whatever the style.
    if m.status == Delivery::Failed {
        return Some(glyph("warning-circle-fill", c.danger));
    }
    if m.status == Delivery::Pending && look.a.ticks != Ticks::Words {
        return Some(icon("clock", 12., c.quiet).into_any_element());
    }
    Some(match look.a.ticks {
        Ticks::Hidden => return None,
        Ticks::Words => div().text_color(ink).child(progress(m.status)).into_any_element(),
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

/// How wide a time is in the small print. Figures are not equally wide in Inter.
fn time_width(time: &str) -> f32 {
    const FIGURES: [f32; 10] = [0.631, 0.407, 0.61, 0.618, 0.646, 0.594, 0.62, 0.566, 0.619, 0.62];
    let em = |c: char| match c.to_digit(10) {
        Some(d) => FIGURES[d as usize],
        None if matches!(c, ':' | ' ' | '.') => 0.288,
        // A or P, and M, or the sign of a large number.
        None => 0.79,
    };
    11. * time.chars().map(em).sum::<f32>()
}

/// Star, pin, timer, "Edited", time and status, and how wide that is.
fn meta(ctx: &Ctx, m: &Arc<Message>, c: &Colors, with_ticks: bool, cx: &App) -> (Div, f32) {
    let time = fmt::time(m.ts, cx.settings().clock_24h);
    let mut width = time_width(&time);
    let mut out = row().flex_none().gap(px(3.)).h(px(15.)).text_size(px(11.)).line_height(px(15.)).text_color(c.quiet).whitespace_nowrap();
    if let Some(views) = m.detail.post.as_ref().and_then(|p| p.views).filter(|_| !m.deleted) {
        let views = fmt::short(views);
        width += 21. + time_width(&views);
        // The eye takes no part in the line, or a name beside all this would stand on it and not on the words.
        out = out.child(div().relative().pl(px(14.)).mr(px(4.)).child(icon("eye", 11., c.quiet).absolute().left_0().top(px(2.))).child(views));
    }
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
    let flat = flat(text);
    if flat.is_empty() { kind.label().to_owned() } else { text::shorten(&flat, 240).to_owned() }
}
/// The words of a message without their formatting, in one line.
fn flat(text: &str) -> String {
    let flat = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ");
    text::parse(&flat, &[]).into_iter().map(|b| b.text).collect::<Vec<_>>().join(" ")
}

/// A message as it is said: from whom, the whole of it, when, and how far one of mine got. `album` are the
/// pictures it stands for.
pub fn spoken(m: &Message, album: &[Arc<Message>], now: i64, h24: bool) -> String {
    let who = if m.from_me { "You" } else { &m.sender_name };
    let text = flat(&crate::store::name_mentions(&m.text, &m.detail.mentions));
    let media = m.detail.media.as_ref();
    let about = match (m.kind, media) {
        (Kind::Voice | Kind::Audio | Kind::Video, Some(x)) if x.seconds > 0 => clock(x.seconds),
        (Kind::Document, Some(x)) => x.file_name.clone(),
        _ => String::new(),
    };
    let what = match (m.deleted, m.kind) {
        (true, _) => ["deleted message", text.as_str()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", "),
        _ if !album.is_empty() => in_album(album),
        // What stands for a call or for what cannot be read is a sentence already.
        (_, Kind::Text | Kind::Call | Kind::Unsupported | Kind::Notice) if !text.is_empty() => text,
        (_, kind) => [kind.label(), about.as_str(), text.as_str()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", "),
    };
    let when = if super::same_day(m.ts, now) { fmt::time(m.ts, h24) } else { fmt::moment(m.ts, now, h24) };
    let far = if m.from_me && !m.is_post() && m.kind != Kind::Call { format!(", {}", progress(m.status)) } else { String::new() };
    format!("{who}: {what}, {when}{far}")
}

fn quote(ctx: &Ctx, m: &Arc<Message>, q: &Quote, c: &Colors, hide: bool, cx: &App) -> AnyElement {
    let own = q.from_me;
    let who = if own { "You".to_owned() } else if q.sender_name.is_empty() { "Unknown".into() } else { q.sender_name.clone() };
    let person = ctx.look.person(&q.sender, c.fill);
    // No darker shade of a hue can be read on a strong fill.
    let strong = contrast(c.text, c.fill) < 6.;
    let tint = if own { c.link } else if strong { c.text } else { person };
    let line = summary(q.kind, &q.text);
    let (view, id) = (ctx.view.clone(), q.id.clone());
    let thumb = if q.kind.is_visual() { ctx.thumb(&m.chat, &q.id, true, cx) } else { None };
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
                        .child(text::say(who, c.veil(hide))),
                )
                .child(
                    row()
                        .gap(px(4.))
                        .text_color(c.quiet)
                        .children(q.kind.icon().map(|g| icon(g, 13., c.quiet)))
                        // Two lines of right-to-left text would stand in the wrong order.
                        .child(div().min_w_0().map(|el| if is_rtl(&line) { el.overflow_hidden().whitespace_nowrap().text_ellipsis() } else { el.line_clamp(2) }).child(text::say(line, c.veil(hide)))),
                ),
        )
        .children(thumb.map(|i| {
            let place = div().w(px(46.)).min_h(px(46.)).flex_none();
            if hide { place.bg(c.quiet.opacity(0.2)) } else { place.relative().child(img(i).absolute().inset_0().size_full().object_fit(ObjectFit::Cover)) }
        }))
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            let id = id.clone();
            with_view(&view, cx, |v, cx| v.reveal(&id, window, cx))
        })
        .into_any_element()
}

fn link_card(ctx: &Ctx, m: &Arc<Message>, l: &Link, c: &Colors, hide: bool, cx: &App) -> AnyElement {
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
        .children(thumb.map(|i| {
            let place = div().w_full().h(px(150.)).flex_none();
            if hide {
                place.flex().items_center().justify_center().child(icon("eye-slash", 24., c.quiet))
            } else {
                // Not in the line of things, where its own shape would win over the height.
                place.relative().child(img(i).absolute().inset_0().size_full().object_fit(ObjectFit::Cover))
            }
        }))
        .child(
            col()
                .px(px(10.))
                .py(px(8.))
                .gap(px(2.))
                .when(!l.title.is_empty(), |el| {
                    el.child(div().text_size(px(13.)).line_height(px(18.)).font_weight(FontWeight::SEMIBOLD).line_clamp(2).child(text::say(l.title.clone(), c.veil(hide))))
                })
                .when(!l.description.is_empty(), |el| {
                    el.child(div().text_size(px(12.)).line_height(px(16.)).line_clamp(2).text_color(c.quiet).child(text::say(l.description.clone(), c.veil(hide))))
                })
                .child(row().gap(px(4.)).text_size(px(11.)).text_color(c.quiet).child(icon("link", 12., c.quiet)).child(text::say(host, c.veil(hide)))),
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

/// One emoji below a message.
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub emoji: String,
    pub count: u64,
    pub mine: bool,
    /// Who chose it, or how many where only that is known.
    said: String,
}

/// The emoji on a message, most used first. On a post they are counted by its channel, which knows of mine only
/// a moment after I do.
pub fn marks(m: &Message) -> Vec<Mark> {
    let named = tally(&m.reactions);
    let Some(post) = &m.detail.post else {
        return named.into_iter().map(|(emoji, who, mine)| Mark { emoji, count: who.len() as u64, mine, said: who.join(", ") }).collect();
    };
    let mine = |emoji: &str| named.iter().any(|n| n.0 == emoji);
    let missing = named.iter().filter(|n| !post.reactions.iter().any(|r| r.0 == n.0)).map(|n| (n.0.clone(), 1));
    let mut all: Vec<(String, u64)> = post.reactions.iter().cloned().chain(missing).collect();
    all.sort_by_key(|r| std::cmp::Reverse(r.1));
    let mark = |(emoji, count): (String, u64)| Mark { mine: mine(&emoji), said: fmt::plural(count as usize, "follower"), emoji, count };
    all.into_iter().map(mark).collect()
}

pub fn react(m: &Message, emoji: &str, cx: &mut App) {
    let mine = m.reactions.iter().any(|r| r.from_me && r.emoji == emoji);
    let emoji = if mine { String::new() } else { emoji.to_owned() };
    cx.hub().read(cx).send(Command::React { chat: m.chat.clone(), id: m.id.clone(), emoji });
}

/// The reactions on a message. Resting on them, or pressing the number, shows who they are from.
fn reactions(ctx: &Ctx, m: &Arc<Message>) -> Option<Stateful<Div>> {
    let list = marks(m);
    if list.is_empty() {
        return None;
    }
    let look = &ctx.look;
    let t = &look.t;
    let bg = if look.dark { t.popover } else { t.other };
    let more = list.len().saturating_sub(6);
    let place = Rc::new(Cell::new(Bounds::<Pixels>::default()));
    // Opens the card with the names; `at_once` when it was asked for rather than rested on.
    let show = {
        let (view, id, place) = (ctx.view.clone(), m.id.clone(), place.clone());
        move |at_once: bool, cx: &mut App| with_view(&view, cx, |v, cx| v.who(&id, place.get(), at_once, cx))
    };
    let show = Rc::new(show);
    let (set, rest, leave) = (place.clone(), show.clone(), ctx.view.clone());
    let pills = list.into_iter().take(6).map(|Mark { emoji, count, mine, said }| {
        let (msg, live, pick) = (m.clone(), ctx.view.is_some(), emoji.clone());
        let (names, keys) = (show.clone(), show.clone());
        let el = row()
            .id(SharedString::from(format!("re-{}-{emoji}", m.id)))
            .h(px(24.))
            .px(px(6.))
            .gap(px(4.))
            .rounded(px(12.))
            .bg(if mine { crate::ui::chat::over(t.accent.opacity(0.22), bg) } else { bg })
            .border_1()
            .border_color(if mine { t.accent.opacity(0.6) } else { t.line })
            .text_size(px(12.))
            .line_height(px(16.))
            .text_color(t.text2)
            .cursor_pointer()
            .hover(|s| s.border_color(t.text3))
            .tab_index(0)
            .focus_visible(ring(t.accent_ink))
            .role(Role::Button)
            .aria_label(format!("{emoji} from {said}"))
            .aria_toggled(mine.into())
            .child(crate::ui::kit::emoji(emoji.clone(), 15.))
            .when(count > 1, |el| {
                el.child(div().id("count").child(fmt::short(count)).on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    names(true, cx)
                }))
            })
            .on_key_down(move |e: &KeyDownEvent, _, cx| {
                if asks_for_menu(e) {
                    cx.stop_propagation();
                    keys(true, cx)
                } else if e.keystroke.key == "enter" {
                    // The row would open the menu of the message.
                    cx.stop_propagation()
                }
            })
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                if live {
                    react(&msg, &pick, cx)
                }
            });
        crate::motion::enter(el, SharedString::from(format!("re-in-{}-{emoji}", m.id)), look.a.motion.reaction, 0., 200, look)
    });
    Some(
        row()
            .id(SharedString::from(format!("res-{}", m.id)))
            .flex_wrap()
            .gap(px(4.))
            .child(canvas(move |b, _, _| set.set(b), |_, _, _, _| {}).absolute().inset_0().size_full())
            .child(note(ctx, None, true))
            .on_hover(move |on, _, cx| if *on { rest(false, cx) } else { with_view(&leave, cx, |v, cx| v.unwho(cx)) })
            .children(pills)
            .when(more > 0, |el| el.child(div().text_size(px(11.)).text_color(t.text2).child(format!("+{more}")))),
    )
}

fn follow(ctx: &Ctx) -> Option<Follow> {
    ctx.view.as_ref()?;
    Some(Rc::new(|target: &Target, window: &mut Window, cx: &mut App| match target {
        Target::Url(url) => text::open_url(url),
        Target::Person(user) if user == user_of(EVERYONE) => window.dispatch_action(Box::new(crate::ui::ToggleInfo), cx),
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

fn failure(ctx: &Ctx, m: &Arc<Message>, right: bool) -> AnyElement {
    let t = &ctx.look.t;
    let why = m.detail.error.clone().filter(|e| !e.is_empty()).unwrap_or_else(|| "This message was not sent.".into());
    let msg = m.clone();
    row()
        .relative()
        .mt(px(3.))
        .gap(px(6.))
        .when(right, |el| el.justify_end())
        .text_size(px(12.))
        .line_height(px(16.))
        .text_color(t.danger)
        .child(note(ctx, None, true))
        .child(icon("warning-circle-fill", 14., t.danger))
        .child(div().min_w_0().child(why))
        .child(
            div()
                .id(SharedString::from(format!("retry-{}", m.id)))
                .flex_none()
                // Room for the line around it, which nothing makes way for.
                .px(px(5.))
                .py(px(2.))
                .mx(px(-5.))
                .my(px(-2.))
                .rounded(px(6.))
                .font_weight(FontWeight::SEMIBOLD)
                .cursor_pointer()
                .hover(|s| s.underline())
                .tab_index(0)
                .focus_visible(ring(t.danger))
                .role(Role::Button)
                .aria_label("Try sending again")
                .child("Retry")
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    cx.hub().read(cx).send(Command::Retry { chat: msg.chat.clone(), id: msg.id.clone() })
                }),
        )
        .into_any_element()
}

// ---- the whole row ----------------------------------------------------------------------------

/// The beginning of a long message. Cutting off only a little would not be worth the click.
fn beginning(text: &str) -> Option<&str> {
    if text.len() > LONG {
        // Even that may be hundreds of lines.
        let cut = text::shorten(text, LONG - 200);
        return Some(beginning(cut).unwrap_or(cut));
    }
    text.match_indices('\n').nth(LINES)?;
    text.match_indices('\n').nth(LINES - 5).map(|(end, _)| text[..end].trim_end())
}

/// Text of a message, cut when it is very long, and whether the time can stand in its last line.
fn body(ctx: &Ctx, m: &Arc<Message>, s: &State, c: &Colors, hide: bool, reserve: f32) -> (Vec<AnyElement>, bool) {
    let look = &ctx.look;
    let start = if s.expanded || !ctx.query.is_empty() { None } else { beginning(&m.text) };
    let (long, shown) = (start.is_some(), start.unwrap_or(&m.text));
    let ink = Ink {
        text: c.text,
        quiet: c.quiet,
        link: c.link,
        code: c.quiet.opacity(0.14),
        mark: look.t.warning.opacity(0.42),
        chosen: c.accent.opacity(if look.dark { 0.42 } else { 0.28 }),
        size: look.a.text_size,
        veil: c.veil(hide),
    };
    let blocks = text::parse(shown, &m.detail.mentions);
    let hangs = !long && text::hangs(&blocks);
    let mut out = vec![text::draw(&m.id, &blocks, &ctx.query, if long { 0. } else { reserve }, &ink, follow(ctx))];
    if long {
        let (view, id) = (ctx.view.clone(), m.id.clone());
        let more = div()
            .id(SharedString::from(format!("more-{}", m.id)))
            .px(px(5.))
            .mx(px(-5.))
            .rounded(px(6.))
            .text_size(px(look.a.text_size - 0.5))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(c.link)
            .cursor_pointer()
            .tab_index(0)
            .focus_visible(ring(c.link))
            .role(Role::Button)
            .aria_label("Read more")
            .child("Read more")
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                let id = id.clone();
                with_view(&view, cx, |v, cx| v.expand(id, cx))
            });
        out.push(row().pt(px(2.)).pb(px(if reserve > 0. { 12. } else { 0. })).child(more).into_any_element());
    }
    (out, hangs)
}

/// How far the baseline of a line of Inter is above its lower edge.
fn baseline(size: f32, line: f32) -> f32 {
    (line - 1.21 * size) / 2. + 0.241 * size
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
    let card = m.detail.card.as_ref().filter(|_| !gone);
    let only_picture = visual && card.is_none() && m.text.is_empty() && m.detail.quote.is_none() && !m.detail.forwarded && !gone && s.error.is_none();
    let named = s.first && !own && ctx.group && !flat && !bare;
    let pad = if flat || bare { 0. } else { 4. };
    // Two lines run down a bubble: boxes stand on the first, words on the second. Round corners need
    // the words further in.
    let words = if flat || bare { 0. } else if a.radius >= 16. { 8. } else { 6. };
    let above = if a.bubble == BubbleShape::Curl { 7. } else { 6. };
    let line_height = (a.text_size * 1.42).round();
    let inside = a.time == TimePlace::Inside && !flat;

    let (when_, width) = meta(ctx, m, &c, true, cx);
    // Something below the text takes the time with it.
    let ends = card.is_none_or(|c| c.footer.is_empty() && c.buttons.is_empty());
    let reserve = if inside && s.error.is_none() && ends { width + 10. } else { 0. };

    // ---- what is in it
    let mut parts: Vec<AnyElement> = vec![];
    let line = |el: Div| el.px(px(words));
    if named {
        let ink = if a.coloured_names { look.person(&m.sender, c.fill) } else { c.quiet };
        let (jid, live) = (m.sender.clone(), ctx.view.is_some());
        parts.push(
            line(div())
                .id(SharedString::from(format!("who-{}", m.id)))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(13.))
                .line_height(px(18.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(ink)
                .cursor_pointer()
                .hover(|s| s.underline())
                .child(text::say(m.sender_name.clone(), c.veil(hide)))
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
                .line_height(px(line_height))
                .text_color(c.quiet)
                .italic()
                .child(icon("prohibit", 14., c.quiet))
                .child(if kept { "Deleted" } else if own { "You deleted this message" } else { "This message was deleted" })
                .when(!kept && inside, |el| el.child(div().w(px(width + 5.)).flex_none()))
                .into_any_element(),
        );
    }
    let mut text_last = gone && !kept;
    let mut hangs = true;
    if !gone || kept {
        if let Some(q) = &m.detail.quote {
            parts.push(quote(ctx, m, q, &c, hide, cx));
        }
        let inner = (a.radius - pad).max(3.);
        let special = match m.kind {
            _ if !album.is_empty() => Some(media::album(ctx, album, &c, inner, hide, cx)),
            Kind::Image | Kind::Video | Kind::Gif => Some(media::visual(ctx, m, &c, inner, hide, cx)),
            Kind::Sticker => Some(media::sticker(ctx, m, hide, cx)),
            Kind::Voice => Some(media::voice(ctx, m, &c, cx)),
            Kind::Audio => Some(media::audio(ctx, m, &c, hide, cx)),
            Kind::Document => Some(media::document(ctx, m, &c, hide, cx)),
            Kind::Location => Some(media::location(m, &c, hide)),
            Kind::Contact => Some(media::contacts(m, &c, hide)),
            Kind::Poll => Some(media::poll(ctx, m, &c, hide, window, cx)),
            Kind::Event => Some(media::event(m, &c, hide, cx)),
            Kind::Invite => Some(media::invite(m, &c, hide)),
            Kind::Call => Some(media::call(m, &c)),
            Kind::ViewOnce | Kind::Unsupported => Some(media::explained(m, &c)),
            Kind::Text | Kind::Notice => None,
        };
        if let Some(el) = special {
            let edge = m.kind.is_visual() || matches!(m.kind, Kind::Document | Kind::Sticker);
            parts.push(if edge { el } else { line(div()).py(px(3.)).child(el).into_any_element() });
        }
        if let Some(l) = m.detail.link.as_ref().filter(|l| m.kind == Kind::Text && !(l.title.is_empty() && l.description.is_empty())) {
            parts.push(link_card(ctx, m, l, &c, hide, cx));
        }
        if let Some(title) = card.map(|c| &c.title).filter(|t| !t.is_empty()) {
            let title = line(div()).pt(px(2.)).font_weight(FontWeight::SEMIBOLD).line_height(px(line_height)).child(text::say(title.clone(), c.veil(hide)));
            parts.push(title.into_any_element());
        }
        let speaks = matches!(m.kind, Kind::Text | Kind::Image | Kind::Video | Kind::Gif | Kind::Document | Kind::Audio | Kind::Voice);
        if let Some(n) = huge {
            let size = huge_size(n);
            parts.push(div().text_size(px(size / crate::emoji::SIDE)).line_height(px((size * 1.2).round())).child(text::say(m.text.trim().to_owned(), Colors { quiet: t.text2, ..c.clone() }.veil(hide))).into_any_element());
        } else if speaks && !m.text.is_empty() {
            let (w, _) = m.detail.media.as_ref().map_or((0., 0.), |x| media::fit(x.width, x.height));
            let (lines, one_line) = body(ctx, m, s, &c, hide, reserve);
            hangs = one_line;
            // A letter or two are narrower than the narrowest bubble and stand in its middle.
            let tiny = !inside && parts.is_empty() && m.text.chars().nth(3).is_none();
            parts.push(
                line(div())
                    .when(tiny, |el| el.flex().justify_center())
                    .when(m.kind.is_visual(), |el| el.max_w(px(w.max(220.))).pt(px(2.)))
                    // Below a picture the padding is that of the picture's frame.
                    .when(visual && !flat, |el| el.pb(px(above - pad)))
                    .children(lines)
                    .into_any_element(),
            );
            text_last = ends;
        }
    }
    if let Some(error) = &s.error {
        let wide = m.detail.media.as_ref().filter(|_| m.kind.is_visual()).map(|x| media::fit(x.width, x.height).0.max(220.));
        parts.push(
            line(row())
                .when_some(wide, |el, w| el.max_w(px(w)))
                .items_start()
                .gap(px(5.))
                .py(px(3.))
                .text_size(px(12.))
                .line_height(px(16.))
                .text_color(c.danger)
                .child(div().h(px(16.)).flex().items_center().child(icon("warning-circle", 14., c.danger)))
                .child(div().min_w_0().child(format!("Not downloaded: {error}")))
                .into_any_element(),
        );
        text_last = false;
    }

    // ---- the time
    let on_picture = inside && only_picture;
    let in_flow = inside && !text_last && !on_picture;
    let print = card.map(|c| &c.footer).filter(|f| !f.is_empty()).map(|f| div().text_size(px(12.)).line_height(px(17.)).text_color(c.quiet).child(text::say(f.clone(), c.veil(hide))));
    if let Some(print) = print {
        parts.push(line(row()).items_end().gap(px(10.)).child(div().flex_1().min_w_0().child(print)).when(in_flow, |el| el.child(when_)).into_any_element());
    } else if in_flow {
        parts.push(line(row()).justify_end().mt(px(-2.)).child(if bare { pill(ctx, m, cx) } else { when_ } ).into_any_element());
    } else if inside && !on_picture {
        // On the baseline of the last line of text, or in a line of its own.
        let bottom = if hangs { above + baseline(a.text_size, line_height) - baseline(11., 15.) } else { above };
        parts.push(when_.absolute().right(px(pad + words)).bottom(px(bottom)).into_any_element());
    } else if on_picture {
        let white = Colors { text: gpui::white(), quiet: gpui::white().opacity(0.92), read: gpui::hsla(0.55, 0.9, 0.75, 1.), danger: gpui::white(), fill: gpui::black(), ..c.clone() };
        parts.push(
            meta(ctx, m, &white, true, cx).0.absolute().right(px(9.)).bottom(px(9.)).h(px(20.)).px(px(7.)).rounded(px(10.)).bg(gpui::black().opacity(0.45)).into_any_element(),
        );
    }

    if let Some(card) = card.filter(|c| !c.buttons.is_empty()) {
        parts.push(super::card::buttons(m, card, &c, words, flat, ctx.view.is_some(), hide));
    }

    // ---- the outline
    let round = corners(a.bubble, a.radius, right, s.first, s.last);
    let [tl, tr, br, bl] = round;
    let drawn = !flat && !bare && outline::is_drawn(a.bubble, s.first, s.last);
    let bubble = col()
        .relative()
        .min_w_0()
        .gap(px(3.))
        .when(!flat && !bare, |el| el.p(px(pad)).when(!only_picture && !visual, |el| el.py(px(above))))
        .when(!flat && !bare && !drawn, |el| {
            el.bg(c.paint).rounded_tl(px(tl)).rounded_tr(px(tr)).rounded_br(px(br)).rounded_bl(px(bl)).when_some(c.border, |el, b| el.border_1().border_color(b))
        })
        .when(drawn, |el| {
            let (shape, paint, tail) = (a.bubble, c.paint, if a.bubble == BubbleShape::TopTail { s.first } else { s.last });
            el.min_w(px(outline::NARROWEST)).child(
                canvas(|_, _, _| {}, move |b, _, window, _| outline::paint(shape, b, round, tail, right, paint, window)).absolute().inset_0().size_full(),
            )
        })
        // Glass that floats over the messages has to know what is behind it.
        .when_some(ctx.below.clone().filter(|_| !flat && !bare), |el, below| {
            let (fill, radius) = (c.fill, a.radius);
            let tell = move |bounds, _: &mut Window, _: &mut App| below.borrow_mut().add(crate::ui::glass::Shape { bounds, radius, top: fill, bottom: fill });
            el.child(canvas(tell, |_, _, _, _| {}).absolute().inset_0().size_full())
        })
        .when(gone && kept, |el| el.opacity(0.75))
        .child(note(ctx, (!flat).then_some(m.id.as_str()), true))
        .text_size(px(a.text_size.min(15.)))
        .text_color(c.text)
        .children(parts);

    // ---- around the bubble
    let marks = reactions(ctx, m);
    let place = if flat { ReactionPlace::Row } else { a.reactions };
    let below = match a.time {
        TimePlace::Below if !flat && s.last => Some(meta(ctx, m, &Colors { quiet: t.text3, read: t.accent_ink, fill: t.chat, danger: t.danger, ..c.clone() }, true, cx).0),
        TimePlace::Hover if !flat && own && (s.newest_own || m.status <= Delivery::Pending) => {
            let outside = Colors { quiet: t.text3, read: t.accent_ink, fill: t.chat, danger: t.danger, ..c.clone() };
            ticks(m, look, &outside).map(|k| row().h(px(15.)).text_size(px(11.)).line_height(px(15.)).child(k))
        }
        _ => None,
    };
    let faces = match a.avatars {
        AvatarIn::Never => false,
        AvatarIn::Groups => ctx.group || flat,
        AvatarIn::Always => true,
    };
    // Things beside the bubble hang on the bubble itself, not on the lines and reactions below it.
    let tools = if flat { None } else {
        // Centred on the last line of text, which for one line is the middle of the bubble.
        let last = match huge {
            _ if text_last => line_height + 2. * above,
            Some(n) if !inside => huge_size(n) * 1.2,
            _ => TOOLS,
        };
        beside(ctx, m, s, (last - TOOLS) / 2. + if c.border.is_some() && !bare { 1. } else { 0. }, cx)
    };
    let face = (faces && !flat && !right).then(|| face(ctx, m, s, cx));
    let indent = if face.is_some() { FACE + face_gap(a.bubble) } else { 0. };
    let (over, under) = if place == ReactionPlace::Corner { (marks, None) } else { (None, marks) };
    let line = (!flat && ctx.on.as_ref() == Some(&m.id)).then(|| cased(if bare { 10. } else { a.radius }, ctx.line(), t.chat));
    let framed = div()
        .min_w_0()
        .when(over.is_some(), |el| el.mt(px(14.)))
        .child(
            div()
                .relative()
                .min_w_0()
                .child(bubble)
                .children(line)
                .children(over.map(|r| r.absolute().top(px(-15.)).flex_nowrap().map(|r| if right { r.left(px(-10.)) } else { r.right(px(-10.)) })))
                .children(face.flatten())
                .children(tools),
        )
        .children(under.map(|r| {
            let r = r.when(right, |r| r.justify_end());
            if place == ReactionPlace::Edge { r.mt(px(-7.)).mb(px(2.)).mx(px(8.)) } else { r.mt(px(4.)) }
        }));
    let share = if flat { 1. } else if ctx.narrow { a.width.max(0.8) } else { a.width };
    let column = col()
        .min_w_0()
        .max_w(px(if flat { 900. } else { 640. }))
        .map(|el| if right { el.items_end() } else { el.items_start() })
        .child(framed)
        .children(below.map(|b| b.mt(px(3.)).px(px(4.))))
        .when(m.status == Delivery::Failed && own, |el| el.child(failure(ctx, m, right)));
    if flat {
        let line_ = flat_row(ctx, m, s, faces, hide, column, cx);
        return outer(ctx, m, album, s, line_, cx);
    }
    // The other side of the row always has room for the actions, however narrow the window is.
    let room = || div().flex_none().w(px(if a.time == TimePlace::Hover { ROOM + 40. } else { ROOM }));
    let held = div().min_w_0().max_w(relative(share)).ml(px(indent)).child(column);
    let line_ = row().w_full().min_w_0();
    let line_ = if right { line_.justify_end().child(room()).child(held) } else { line_.child(held).child(room()) };
    outer(ctx, m, album, s, line_, cx)
}

/// A line around the message that has the keyboard, between two in the colour of the paper: nobody knows what the
/// wallpaper behind it is like.
fn cased(radius: f32, line: Hsla, paper: Hsla) -> Div {
    let ring = |out: f32| div().size_full().rounded(px(radius + out));
    let inside = ring(3.).border_2().border_color(line).child(ring(1.).border_1().border_color(paper));
    div().absolute().inset(px(-4.)).rounded(px(radius + 4.)).border_1().border_color(paper).child(inside)
}

fn huge_size(emoji: usize) -> f32 {
    match emoji {
        1 => 52.,
        2 => 44.,
        _ => 38.,
    }
}

/// The time under a sticker or large emoji, on a chip because the wallpaper is behind it.
fn pill(ctx: &Ctx, m: &Arc<Message>, cx: &App) -> Div {
    let t = &ctx.look.t;
    let c = Colors { quiet: t.other_text2, read: t.link, fill: t.other, danger: t.danger, ..Colors::of(&ctx.look, false) };
    meta(ctx, m, &c, true, cx).0.h(px(20.)).px(px(7.)).rounded(px(10.)).bg(t.other)
}

/// Between a picture and the bubble it belongs to; a tail beside the picture takes part of it.
fn face_gap(shape: BubbleShape) -> f32 {
    if shape == BubbleShape::TopTail { 12. } else { 8. }
}

/// Who wrote it, once for every run: where the tail points, else beside the last bubble.
fn face(ctx: &Ctx, m: &Arc<Message>, s: &State, cx: &App) -> Option<AnyElement> {
    let top = ctx.look.a.bubble == BubbleShape::TopTail;
    if !(if top { s.first } else { s.last }) {
        return None;
    }
    let (jid, live) = (m.sender.clone(), ctx.view.is_some());
    Some(
        div()
            .id(SharedString::from(format!("face-{}", m.id)))
            .absolute()
            .left(px(-(FACE + face_gap(ctx.look.a.bubble))))
            .map(|el| if top { el.top_0() } else { el.bottom_0() })
            .child(note(ctx, None, true))
            .cursor_pointer()
            .child(avatar(&m.sender, &m.sender_name, ctx.face(&m.sender, cx).as_deref(), FACE))
            .on_click(move |_, window, cx| {
                if live {
                    nav::info(Page::Chat(jid.clone()), window, cx)
                }
            })
            .into_any_element(),
    )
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
                            .child(div().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().text_size(px(look.a.text_size)).font_weight(FontWeight::SEMIBOLD).text_color(ink).child(text::say(name, c.veil(hide))))
                            .child(meta(ctx, m, &Colors { quiet: t.text3, ..c.clone() }, true, cx).0),
                    )
                })
                .child(column),
        )
        .children(beside(ctx, m, s, 0., cx))
}

/// What appears next to a message under the pointer: its time when that is hidden, and quick actions,
/// `bottom` above the lower edge of the bubble.
fn beside(ctx: &Ctx, m: &Arc<Message>, s: &State, bottom: f32, cx: &App) -> Option<AnyElement> {
    let look = &ctx.look;
    let t = &look.t;
    if !s.hover || s.selected.is_some() || ctx.view.is_none() {
        return None;
    }
    let flat = look.a.bubble == BubbleShape::Flat;
    let right = on_right(look, m.from_me);
    let sent = !super::is_held(m);
    let time = (look.a.time == TimePlace::Hover && !flat).then(|| {
        div().flex_none().text_size(px(11.)).line_height(px(15.)).text_color(t.text3).whitespace_nowrap().child(fmt::time(m.ts, cx.settings().clock_24h))
    });
    let (view, id) = (ctx.view.clone(), m.id.clone());
    let button = |key: &str, glyph: &'static str, label: &'static str| icon_button(SharedString::from(format!("{key}-{id}")), glyph, label).size(28., 16.);
    let (v1, m1, v2, m2, v3, m3) = (view.clone(), m.clone(), view.clone(), m.clone(), view, m.clone());
    let buttons = row()
        .flex_none()
        .gap(px(1.))
        .p(px(1.))
        .rounded(px(10.))
        .when(flat, |el| el.absolute().top(px(-TOOLS / 2.)).right_0())
        .child(note(ctx, None, true))
        .bg(t.popover)
        .border_1()
        .border_color(t.line)
        .when(!m.deleted && sent, |el| {
            el.child(button("react", "smiley", "React").on_open(move |at, window, cx| with_view(&v1, cx, |v, cx| v.quick_reactions(&m1, at, window, cx))))
        })
        .when(super::can(m, ctx.group).reply && sent, |el| {
            el.child(button("reply", "arrow-bend-up-left", "Reply").on_click(move |_, window, cx| with_view(&v2, cx, |v, cx| v.reply(&m2, window, cx))))
        })
        .child(button("more", "dots-three", "More").on_open(move |at, window, cx| with_view(&v3, cx, |v, cx| v.menu(&m3, at.into(), window, cx))));
    // Beside the bubble without taking part in the layout, so nothing moves when it appears.
    if flat {
        return Some(buttons.into_any_element());
    }
    let tools = row().absolute().bottom(px(bottom)).h(px(TOOLS)).gap(px(BESIDE));
    Some(if right {
        tools.right(relative(1.)).mr(px(BESIDE)).children(time).child(buttons).into_any_element()
    } else {
        tools.left(relative(1.)).ml(px(BESIDE)).child(buttons).children(time).into_any_element()
    })
}

/// The keys that open the menu of what has the keyboard, anywhere in Windows.
pub fn asks_for_menu(e: &KeyDownEvent) -> bool {
    e.keystroke.key == "menu" || (e.keystroke.key == "f10" && e.keystroke.modifiers.shift)
}

/// Space around the row, and everything that works on the whole of it.
fn outer(ctx: &Ctx, m: &Arc<Message>, album: &[Arc<Message>], s: &State, inner: Div, cx: &mut App) -> AnyElement {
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
        .px(px(if ctx.view.is_some() { GUTTER - 1. } else { GUTTER }))
        .when(flat, |el| el.pb(near));
    let Some(view) = ctx.view.clone() else { return base.child(inner).into_any_element() };
    let drawn = ctx.drawn.clone();
    let (v1, id1) = (view.clone(), m.id.clone());
    let (v2, m2) = (view.clone(), m.clone());
    let (v3, m3) = (view.clone(), m.clone());
    let (v4, m4) = (view.clone(), m.clone());
    let (v5, id5) = (view, m.id.clone());
    let choosing = s.selected.is_some();
    let (double, h24, discreet) = (cx.settings().double_click, cx.settings().clock_24h, cx.settings().discreet);
    // Bubbles make room for the marks without being laid out again, so that nothing changes its height: one at the
    // left moves into the space that is kept free at its right, and beside one at the right there is some already.
    let inner = match MARKED * ctx.marks {
        0. => inner,
        room if flat => inner.pl(px(room)),
        room if !on_right(look, m.from_me) => inner.relative().left(px(room)),
        _ => inner,
    };
    let inner = match s.selected {
        Some(on) => {
            let mark = icon(if on { "check-circle-fill" } else { "circle" }, MARK, if on { t.accent } else { t.text3 });
            div().relative().w_full().child(inner).child(row().absolute().left_0().top_0().h_full().opacity(ctx.marks.clamp(0., 1.)).child(mark))
        }
        None => inner,
    };
    base.role(Role::ListItem)
        .when(ctx.heard, |el| el.aria_label(if discreet { "Hidden in discreet mode".into() } else { spoken(m, album, now(), h24) }))
        .when_some(s.selected, |el, on| el.aria_selected(on))
        .border_1()
        .border_color(gpui::transparent_black())
        .track_focus(&ctx.stop(&m.id, cx))
        // Without a bubble the row is all there is to draw a line around.
        .when(flat, |el| el.focus_visible(ring(ctx.line())))
        .when(flat && s.hover, |el| el.bg(t.hover))
        .when(s.selected == Some(true), |el| el.bg(t.accent.opacity(0.14)))
        .when(flash, |el| el.bg(t.accent.opacity(0.2)))
        .when(flat, |el| el.child(note(ctx, Some(&m.id), false)))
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
            if e.click_count == 2 && !choosing && !m3.deleted && !super::is_held(&m3) {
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
            if (e.keystroke.key == "enter" || asks_for_menu(e)) && !choosing {
                cx.stop_propagation();
                let place = drawn.borrow().bubbles.get(&m4.id).copied().unwrap_or_default();
                v4.update(cx, |v, cx| v.menu(&m4, place.into(), window, cx)).ok();
            }
        })
        // By key: the sheet above the rows takes the clicks.
        .when(choosing, |el| {
            el.on_click(move |_: &ClickEvent, _, cx| {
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
    fn a_channel_counts_its_reactions_by_itself() {
        let mine = |emoji: &str| Reaction { sender: "me".into(), sender_name: "You".into(), emoji: emoji.into(), from_me: true };
        let mut m = Message {
            id: "1".into(),
            chat: "1@newsletter".into(),
            sender: "1@newsletter".into(),
            sender_name: "Museum".into(),
            from_me: false,
            ts: 0,
            kind: Kind::Text,
            text: String::new(),
            status: Delivery::Delivered,
            starred: false,
            pinned: false,
            deleted: false,
            edited: false,
            detail: Detail { post: Some(Post { reactions: vec![("👏".into(), 40), ("😍".into(), 1204)], ..Default::default() }), ..Default::default() },
            reactions: vec![mine("👏")],
            votes: vec![],
            has_thumb: false,
        };
        let short = |m: &Message| marks(m).into_iter().map(|k| (k.emoji, k.count, k.mine)).collect::<Vec<_>>();
        assert_eq!(short(&m), [("😍".to_owned(), 1204, false), ("👏".to_owned(), 40, true)]);
        assert_eq!(marks(&m)[0].said, "1,204 followers");
        // Mine is there before the channel has heard of it.
        m.reactions = vec![mine("🎉")];
        assert_eq!(short(&m)[2], ("🎉".to_owned(), 1, true));
        // In a chat people are counted.
        (m.detail.post, m.reactions) = (None, vec![mine("🎉"), Reaction { sender_name: "Lena".into(), from_me: false, ..mine("🎉") }]);
        assert_eq!((short(&m), marks(&m)[0].said.as_str()), (vec![("🎉".to_owned(), 2, true)], "You, Lena"));
    }

    #[test]
    fn a_message_is_said_with_its_time_and_how_far_it_got() {
        let noon = fmt::next_at(12, 0, 1_700_000_000);
        let m = |me: bool, kind, text: &str| Message {
            id: "1".into(),
            chat: "2@s.whatsapp.net".into(),
            sender: "2@s.whatsapp.net".into(),
            sender_name: if me { "You".into() } else { "Lena".into() },
            from_me: me,
            ts: noon,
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
        };
        let said = |m: &Message| spoken(m, &[], noon + 60, true);
        assert_eq!(said(&m(false, Kind::Text, "*See* you\nthere")), "Lena: See you there, 12:00");
        assert_eq!(said(&m(true, Kind::Text, "On my way")), "You: On my way, 12:00, Read");
        assert_eq!(said(&Message { status: Delivery::Failed, ..m(true, Kind::Text, "Hi") }), "You: Hi, 12:00, Not sent");
        assert_eq!(said(&m(false, Kind::Image, "Sunset")), "Lena: Photo, Sunset, 12:00");
        let voice = Detail { media: Some(Media { seconds: 65, ..Default::default() }), ..Default::default() };
        assert_eq!(said(&Message { detail: voice, ..m(false, Kind::Voice, "") }), "Lena: Voice message, 1:05, 12:00");
        let file = Detail { media: Some(Media { file_name: "plan.pdf".into(), ..Default::default() }), ..Default::default() };
        assert_eq!(said(&Message { detail: file, ..m(true, Kind::Document, "") }), "You: Document, plan.pdf, 12:00, Read");
        assert_eq!(said(&m(false, Kind::Call, "Missed voice call")), "Lena: Missed voice call, 12:00");
        assert_eq!(said(&Message { deleted: true, ..m(false, Kind::Text, "") }), "Lena: deleted message, 12:00");
        // On another day that is said as well, and the whole of a long message is.
        assert_eq!(spoken(&m(false, Kind::Text, "x"), &[], noon + 86_400, true), "Lena: x, Yesterday at 12:00");
        let album = |last| [Kind::Image, Kind::Image, last].map(|kind| Arc::new(m(true, kind, "")));
        assert_eq!(spoken(&m(true, Kind::Image, ""), &album(Kind::Image), noon, true), "You: 3 photos, 12:00, Read");
        assert_eq!(in_album(&album(Kind::Video)), "3 photos and videos");
        assert!(said(&m(false, Kind::Text, &"word ".repeat(900))).len() > 4400);
        // A channel does not say who has read what.
        assert_eq!(said(&Message { chat: "1@newsletter".into(), ..m(true, Kind::Text, "x") }), "You: x, 12:00");
    }

    #[test]
    fn long_messages_begin_folded() {
        assert_eq!(beginning("short"), None);
        assert_eq!(beginning(&"line\n".repeat(LINES)), None);
        let list = (1..=120).map(|n| n.to_string()).collect::<Vec<_>>().join("\n");
        assert_eq!(beginning(&list).map(|t| t.lines().count()), Some(LINES - 4));
        assert!(beginning(&"word ".repeat(1000)).is_some_and(|t| t.len() <= LONG));
        assert_eq!(beginning(&"\n".repeat(5000)).map(str::len), Some(0));
    }

    #[test]
    fn times_are_as_wide_as_their_figures() {
        assert!((time_width("14:32") - 28.3).abs() < 0.2, "{}", time_width("14:32"));
        assert!(time_width("10:00 PM") > time_width("10:00") + 17.);
    }

    #[test]
    fn summaries_are_one_plain_line() {
        assert_eq!(summary(Kind::Text, "*House*\n- a\n\nb"), "House •  a b".replace("•  a", "- a"));
        assert_eq!(summary(Kind::Image, ""), "Photo");
    }
}
