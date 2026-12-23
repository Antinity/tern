//! What people typed, drawn: WhatsApp markup, links, mentions, search matches.
//!
//! Parsing is separate from drawing so it can be tested without a window. All ranges are byte
//! offsets of the *shown* text, from which the markers are already gone.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, CursorStyle, DispatchPhase, Element, ElementId, FontStyle, FontWeight, GlobalElementId,
    HighlightStyle, Hitbox, HitboxBehavior, Hsla, InspectorElementId, IntoElement, LayoutId, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, SharedString, StrikethroughStyle, Styled, StyledText,
    Subscription, UnderlineStyle, Window, div, point, prelude::FluentBuilder, px, size,
};
use gpui_base::{TextSelection, TextSelectionHandle, TextSelectionRegistration, TextSelectionRun};

use crate::ui::kit::{col, find_all, row};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Marks {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Url(String),
    /// The user part of a JID.
    Person(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Span {
    pub range: Range<usize>,
    pub marks: Marks,
    pub link: Option<Target>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockKind {
    Text,
    Quote,
    Code,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub kind: BlockKind,
    pub text: String,
    pub spans: Vec<Span>,
}

/// Splits a message into runs of text, quotes and code blocks.
pub fn parse(text: &str, mentions: &[(String, String)]) -> Vec<Block> {
    let mut out = vec![];
    let mut rest = text;
    while let Some(open) = rest.find("```") {
        let after = &rest[open + 3..];
        let Some(close) = after.find("```").filter(|&c| !after[..c].trim().is_empty()) else { break };
        lines(rest[..open].trim_end_matches('\n'), mentions, &mut out);
        out.push(Block { kind: BlockKind::Code, text: after[..close].trim_matches('\n').to_owned(), spans: vec![] });
        rest = after[close + 3..].trim_start_matches('\n');
    }
    lines(rest, mentions, &mut out);
    out
}

/// Lines of one kind stay together in one block, so a selection runs through them.
fn lines(text: &str, mentions: &[(String, String)], out: &mut Vec<Block>) {
    if text.is_empty() {
        return;
    }
    let first = out.len();
    for line in text.split('\n') {
        let (kind, bullet, body) = if let Some(q) = line.strip_prefix("> ") {
            (BlockKind::Quote, "", q)
        } else if let Some(item) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")).filter(|i| !i.trim().is_empty()) {
            (BlockKind::Text, "•  ", item)
        } else {
            (BlockKind::Text, "", line)
        };
        let joins = out.len() > first && out.last().is_some_and(|b| b.kind == kind);
        if !joins {
            out.push(Block { kind, text: String::new(), spans: vec![] });
        }
        if let Some(block) = out.last_mut() {
            if joins {
                block.text.push('\n');
            }
            block.text.push_str(bullet);
            inline(body, Marks::default(), None, mentions, block);
        }
    }
}

fn push(text: &str, marks: Marks, link: Option<Target>, out: &mut Block) {
    if text.is_empty() {
        return;
    }
    let start = out.text.len();
    out.text.push_str(text);
    if marks != Marks::default() || link.is_some() {
        out.spans.push(Span { range: start..out.text.len(), marks, link });
    }
}

/// One line (or the inside of a marked part of it).
fn inline(s: &str, marks: Marks, before: Option<char>, mentions: &[(String, String)], out: &mut Block) {
    let mut prev = before;
    let mut plain = 0;
    let mut i = 0;
    // Once a marker has no partner it has none further on either; remembering it keeps this linear.
    let mut lonely = [false; 4];
    while let Some(c) = s[i..].chars().next() {
        let word_before = prev.is_some_and(char::is_alphanumeric);
        if !word_before {
            if let Some((len, url)) = link_at(&s[i..]) {
                push(&s[plain..i], marks, None, out);
                push(&s[i..i + len], marks, Some(Target::Url(url)), out);
                i += len;
                plain = i;
                prev = s[..i].chars().next_back();
                continue;
            }
            if c == '@'
                && let Some((user, name)) = mentions.iter().filter(|(u, _)| !u.is_empty() && s[i + 1..].starts_with(u.as_str())).max_by_key(|(u, _)| u.len())
            {
                push(&s[plain..i], marks, None, out);
                let shown = if name.is_empty() { user } else { name };
                push(&format!("@{shown}"), marks, Some(Target::Person(user.clone())), out);
                i += 1 + user.len();
                plain = i;
                prev = Some('a');
                continue;
            }
        }
        let slot = match c {
            '*' if !marks.bold => Some(0),
            '_' if !marks.italic => Some(1),
            '~' if !marks.strike => Some(2),
            '`' => Some(3),
            _ => None,
        };
        if let Some(slot) = slot
            && !word_before
            && !lonely[slot]
        {
            let inner = &s[i + 1..];
            if inner.chars().next().is_some_and(|n| n != c && !n.is_whitespace()) {
                match closing(inner, c) {
                    Some(end) => {
                        push(&s[plain..i], marks, None, out);
                        let mut m = marks;
                        match slot {
                            0 => m.bold = true,
                            1 => m.italic = true,
                            2 => m.strike = true,
                            _ => m.code = true,
                        }
                        if m.code { push(&inner[..end], m, None, out) } else { inline(&inner[..end], m, Some(c), mentions, out) }
                        i += end + 2;
                        plain = i;
                        prev = Some(c);
                        continue;
                    }
                    None => lonely[slot] = true,
                }
            }
        }
        prev = Some(c);
        i += c.len_utf8();
    }
    push(&s[plain..], marks, None, out);
}

/// Where the partner of an opening marker is: after something visible and at the end of a word.
fn closing(s: &str, mark: char) -> Option<usize> {
    let mut prev = ' ';
    let mut chars = s.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if c == mark && !prev.is_whitespace() && !chars.peek().is_some_and(|(_, n)| n.is_alphanumeric()) {
            return Some(i);
        }
        prev = c;
    }
    None
}

/// A link at the very start of `s`: its length and where it goes.
fn link_at(s: &str) -> Option<(usize, String)> {
    let starts = |p: &str| s.get(..p.len()).is_some_and(|h| h.eq_ignore_ascii_case(p));
    let web = starts("http://") || starts("https://");
    let www = starts("www.");
    let first = s.chars().next()?;
    if !web && !www && !first.is_ascii_alphanumeric() {
        return None;
    }
    // Nothing longer is an address, and looking further would make one huge word slow.
    let ends = |c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"');
    let mut end = s.char_indices().take(4096).find(|(_, c)| ends(*c)).map_or_else(|| s.char_indices().nth(4096).map_or(s.len(), |(i, _)| i), |(i, _)| i);
    // Punctuation after an address belongs to the sentence, a bracket only when it was opened before.
    while let Some(c) = s[..end].chars().next_back() {
        let extra = matches!(c, '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '*' | '_' | '~' | '…')
            || (c == ')' && s[..end].matches('(').count() < s[..end].matches(')').count());
        if !extra {
            break;
        }
        end -= c.len_utf8();
    }
    let word = &s[..end];
    if web {
        return word.split_once("://").filter(|(_, host)| !host.is_empty()).map(|_| (end, word.to_owned()));
    }
    if www {
        return (word.len() > 6 && word[4..].contains('.')).then(|| (end, format!("https://{word}")));
    }
    let (user, host) = word.split_once('@')?;
    let ok = |p: &str, more: &str| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || more.contains(c));
    let tld = host.rsplit_once('.')?;
    (ok(user, "._%+-") && ok(host, ".-") && !tld.0.is_empty() && tld.1.len() >= 2).then(|| (end, format!("mailto:{word}")))
}

/// Opens an address in the default browser or mail app, and nothing else: a message must not be
/// able to start programs through other schemes.
pub fn open_url(url: &str) {
    let ok = ["http://", "https://", "mailto:"].iter().any(|p| url.get(..p.len()).is_some_and(|h| h.eq_ignore_ascii_case(p)));
    if ok && let Err(error) = open::that_detached(url) {
        log::warn!("opening a link: {error}");
    }
}

/// How many emoji the text consists of, or `None` when there is anything else in it.
pub fn only_emoji(text: &str) -> Option<usize> {
    use unicode_segmentation::UnicodeSegmentation;
    let mut n = 0;
    for g in text.trim().graphemes(true).filter(|g| !g.trim().is_empty()) {
        if emojis::get(g).is_none() {
            return None;
        }
        n += 1;
    }
    (n > 0).then_some(n)
}

/// A cut near `max` bytes that never splits a character and prefers the end of a word.
pub fn shorten(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let cut = text[..end].rfind(char::is_whitespace).filter(|&c| c > end / 2).unwrap_or(end);
    text[..cut].trim_end()
}

// ---- drawing ----------------------------------------------------------------------------------

#[derive(Clone)]
pub struct Ink {
    pub text: Hsla,
    pub quiet: Hsla,
    pub link: Hsla,
    /// Behind code.
    pub code: Hsla,
    pub mark: Hsla,
    pub size: f32,
    /// In discreet mode the colour of the bars drawn instead of the words.
    pub veil: Option<Hsla>,
}

pub type Follow = Rc<dyn Fn(&Target, &mut Window, &mut App)>;

/// Whether the time stands in the last line of the text rather than in a line of its own: nothing can be
/// hung behind a code block, and behind right-to-left text the filler would come first.
pub fn hangs(blocks: &[Block]) -> bool {
    blocks.last().is_none_or(|b| b.kind != BlockKind::Code && !is_rtl(&b.text))
}

/// Draws a message. `reserve` keeps that many pixels free after the last word, where the time goes.
pub fn draw(id: &str, blocks: &[Block], query: &str, reserve: f32, ink: &Ink, follow: Option<Follow>) -> AnyElement {
    let last = blocks.len().saturating_sub(1);
    let own_line = reserve > 0. && !hangs(blocks);
    let parts = blocks.iter().enumerate().map(|(i, b)| {
        let room = if i == last && !own_line { reserve } else { 0. };
        let text = Rich::new(format!("{id}/{i}"), b, query, room, ink, follow.clone());
        match b.kind {
            BlockKind::Text => div().child(text).into_any_element(),
            BlockKind::Quote => row()
                .items_stretch()
                .gap(px(8.))
                .text_color(ink.quiet)
                .child(div().w(px(3.)).flex_none().rounded(px(2.)).bg(ink.quiet.opacity(0.5)))
                .child(div().min_w_0().child(text))
                .into_any_element(),
            BlockKind::Code => div()
                .px(px(10.))
                .py(px(8.))
                .my(px(2.))
                .rounded(px(8.))
                .bg(ink.code)
                .text_size(px(ink.size - 1.))
                .child(text)
                .into_any_element(),
        }
    });
    col()
        .gap(px(3.))
        .min_w_0()
        .text_size(px(ink.size))
        .line_height(px((ink.size * 1.42).round()))
        .text_color(ink.text)
        .children(parts)
        .when(own_line, |el| el.pb(px(16.)))
        .into_any_element()
}

/// Whether the text reads from right to left: decided, as in the Unicode rules, by its first letter.
fn is_rtl(text: &str) -> bool {
    text.chars()
        .find(|c| c.is_alphabetic())
        .is_some_and(|c| matches!(c as u32, 0x0590..=0x08ff | 0xfb1d..=0xfdff | 0xfe70..=0xfefc | 0x10800..=0x10fff | 0x1e800..=0x1efff))
}

fn highlights(b: &Block, query: &str, ink: &Ink) -> Vec<(Range<usize>, HighlightStyle)> {
    // Matches cut through styled spans, so split at every border and add up what covers each piece.
    let found = find_all(&b.text, query);
    let mut cuts: Vec<usize> = b.spans.iter().map(|s| &s.range).chain(&found).flat_map(|r| [r.start, r.end]).collect();
    cuts.sort_unstable();
    cuts.dedup();
    let mut out = vec![];
    for w in cuts.windows(2) {
        let (a, z) = (w[0], w[1]);
        let mut style = HighlightStyle::default();
        let mut any = false;
        for s in b.spans.iter().filter(|s| s.range.start <= a && z <= s.range.end) {
            any = true;
            if s.marks.bold {
                style.font_weight = Some(FontWeight::BOLD);
            }
            if s.marks.italic {
                style.font_style = Some(FontStyle::Italic);
            }
            if s.marks.strike {
                style.strikethrough = Some(StrikethroughStyle { thickness: px(1.), color: None });
            }
            if s.marks.code {
                style.background_color = Some(ink.code);
            }
            match s.link {
                Some(Target::Url(_)) => {
                    style.color = Some(ink.link);
                    style.underline = Some(UnderlineStyle { thickness: px(1.), color: Some(ink.link.opacity(0.45)), wavy: false });
                }
                Some(Target::Person(_)) => {
                    style.color = Some(ink.link);
                    style.font_weight = Some(FontWeight::SEMIBOLD);
                }
                None => {}
            }
        }
        if found.iter().any(|r| r.start <= a && z <= r.end) {
            any = true;
            style.background_color = Some(ink.mark);
        }
        if any {
            out.push((a..z, style));
        }
    }
    out
}

/// Text that can be selected across messages and still has links in it, which
/// `gpui_base::SelectableText` cannot do: it keeps its layout to itself.
struct Rich {
    id: ElementId,
    /// Without the invisible filler at the end, so that copying never includes it.
    text: SharedString,
    styled: StyledText,
    links: Vec<(Range<usize>, Target)>,
    follow: Option<Follow>,
    veil: Option<Hsla>,
}

struct Kept {
    handle: TextSelectionHandle,
    _refresh: Subscription,
    over: Rc<Cell<bool>>,
    pressed: Rc<Cell<Option<Point<Pixels>>>>,
}

struct Held {
    handle: TextSelectionHandle,
    over: Rc<Cell<bool>>,
    pressed: Rc<Cell<Option<Point<Pixels>>>>,
}

impl Rich {
    fn new(id: String, b: &Block, query: &str, reserve: f32, ink: &Ink, follow: Option<Follow>) -> Self {
        let mut shown = b.text.clone();
        let mut styles = highlights(b, query, ink);
        if reserve > 0. {
            // Invisible digits after a space wrap to the next line exactly when the time would not fit.
            let digits = (reserve / (ink.size * 0.6)).ceil() as usize;
            let from = shown.len();
            shown.push(' ');
            shown.extend(std::iter::repeat_n('0', digits));
            styles.push((from..shown.len(), HighlightStyle { fade_out: Some(1.), ..Default::default() }));
        }
        Self {
            id: SharedString::from(id).into(),
            text: b.text.clone().into(),
            styled: crate::ui::kit::styled(shown.into(), styles),
            links: b.spans.iter().filter_map(|s| Some((s.range.clone(), s.link.clone()?))).collect(),
            follow,
            veil: ink.veil,
        }
    }
}

impl Element for Rich {
    type RequestLayoutState = Held;
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(&mut self, id: Option<&GlobalElementId>, i: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, Held) {
        let text = self.text.clone();
        let mut make = |kept: Option<Kept>, window: &mut Window| {
            let kept = kept.unwrap_or_else(|| {
                let handle = TextSelectionHandle::new(text.clone(), cx);
                let refresh = handle.refresh_window_on_change(window, cx);
                Kept { handle, _refresh: refresh, over: Rc::default(), pressed: Rc::default() }
            });
            (Held { handle: kept.handle.clone(), over: kept.over.clone(), pressed: kept.pressed.clone() }, kept)
        };
        let held = match id {
            Some(id) => window.with_element_state(id, |kept, window| make(kept, window)),
            None => make(None, window).0,
        };
        (self.styled.request_layout(id, i, window, cx).0, held)
    }
    fn prepaint(&mut self, id: Option<&GlobalElementId>, i: Option<&InspectorElementId>, bounds: Bounds<Pixels>, _: &mut Held, window: &mut Window, cx: &mut App) -> Hitbox {
        self.styled.prepaint(id, i, bounds, &mut (), window, cx);
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }
    fn paint(&mut self, id: Option<&GlobalElementId>, i: Option<&InspectorElementId>, bounds: Bounds<Pixels>, held: &mut Held, hitbox: &mut Hitbox, window: &mut Window, cx: &mut App) {
        if let Some(bar) = self.veil {
            return veil(self.styled.layout(), &self.text, bar, window);
        }
        let handle = &held.handle;
        let registration = TextSelectionRegistration::new(hitbox.clone(), bounds)
            .with_text_bounds(vec![bounds])
            .with_rendered_element(handle, window, cx)
            .in_paint_order();
        handle.register(registration, window, cx);
        let layout = self.styled.layout().clone();
        let projection = handle.update_runs(&[TextSelectionRun::new(self.text.clone(), layout.clone(), bounds)], cx);
        let colour = gpui_base::Theme::global(cx).tokens.colors.selection;
        for range in projection.ranges().iter().flatten() {
            let end = range.end.min(self.text.len());
            if let (Some(a), Some(z)) = (layout.position_for_index(range.start), layout.position_for_index(end)) {
                for quad in selected(a, z, layout.bounds(), layout.line_height()) {
                    window.paint_quad(gpui::fill(quad, colour));
                }
            }
        }

        if !self.links.is_empty() && self.follow.is_some() {
            let find = {
                let (links, layout, hitbox) = (self.links.clone(), layout, hitbox.clone());
                move |at: Point<Pixels>, window: &Window| {
                    if !hitbox.is_hovered(window) {
                        return None;
                    }
                    let i = layout.index_for_position(at).ok()?;
                    links.iter().find(|(r, _)| r.contains(&i)).map(|(_, t)| t.clone())
                }
            };
            window.set_cursor_style(if held.over.get() { CursorStyle::PointingHand } else { CursorStyle::IBeam }, hitbox);
            let (over, look) = (held.over.clone(), find.clone());
            window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, _| {
                if phase == DispatchPhase::Bubble {
                    let now = look(e.position, window).is_some();
                    if over.replace(now) != now {
                        window.refresh();
                    }
                }
            });
            let pressed = held.pressed.clone();
            window.on_mouse_event(move |e: &MouseDownEvent, phase, _, _| {
                if phase == DispatchPhase::Capture && e.button == MouseButton::Left {
                    pressed.set(Some(e.position));
                }
            });
            let (pressed, follow) = (held.pressed.clone(), self.follow.clone());
            window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble || e.button != MouseButton::Left {
                    return;
                }
                // Letting go after dragging ends a selection; only a still click follows the link.
                let still = pressed.take().is_some_and(|p| (p - e.position).magnitude() < 4.);
                if still && let (Some(t), Some(f)) = (find(e.position, window), &follow) && !TextSelection::has_selection(window, cx) {
                    f(&t, window, cx);
                }
            });
        } else {
            window.set_cursor_style(CursorStyle::IBeam, hitbox);
        }
        self.styled.paint(id, i, bounds, &mut (), &mut (), window, cx);
    }
}

/// A name, a title or a line of a card, taking exactly the same room whether it can be read or, with a
/// colour for the bars, only be seen to be there.
pub fn say(text: impl Into<SharedString>, veil: Option<Hsla>) -> AnyElement {
    let text = text.into();
    let styled = crate::ui::kit::words(text.clone());
    match veil {
        Some(bar) => Veiled { text, styled, bar }.into_any_element(),
        None => styled.into_any_element(),
    }
}

struct Veiled {
    text: SharedString,
    styled: StyledText,
    bar: Hsla,
}
impl Element for Veiled {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(&mut self, id: Option<&GlobalElementId>, i: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, ()) {
        (self.styled.request_layout(id, i, window, cx).0, ())
    }
    fn prepaint(&mut self, id: Option<&GlobalElementId>, i: Option<&InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), window: &mut Window, cx: &mut App) {
        self.styled.prepaint(id, i, bounds, &mut (), window, cx);
    }
    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, _: Bounds<Pixels>, _: &mut (), _: &mut (), window: &mut Window, _: &mut App) {
        veil(self.styled.layout(), &self.text, self.bar, window);
    }
}

/// Soft bars where the lines of `text` are.
fn veil(layout: &gpui::TextLayout, text: &str, bar: Hsla, window: &mut Window) {
    let (bounds, line) = (layout.bounds(), layout.line_height());
    let mut lines: Vec<(Pixels, Pixels, Pixels)> = vec![];
    for i in stops(text) {
        let Some(at) = layout.position_for_index(i) else { continue };
        match lines.iter_mut().find(|l| (l.0 - at.y).abs() < px(1.)) {
            Some(l) => (l.1, l.2) = (l.1.min(at.x), l.2.max(at.x)),
            None => lines.push((at.y, at.x, at.x)),
        }
    }
    let h = (line * 0.56).round();
    // Where a line is broken belongs to the end of the line before, so the next one starts at its edge.
    let broken = !is_rtl(text);
    for (n, (top, left, right)) in lines.into_iter().enumerate() {
        let left = if n > 0 && broken { bounds.left() } else { left };
        let right = right.min(bounds.right());
        if right > left {
            let quad = Bounds::new(point(left, top + (line - h) / 2.), size(right - left, h));
            window.paint_quad(gpui::fill(quad, bar).corner_radii((h / 2.).min(px(5.))));
        }
    }
}

/// Places in a text that are enough to find both ends of every line: around spaces, where lines break,
/// and now and then between, for scripts that break anywhere.
fn stops(text: &str) -> Vec<usize> {
    let mut out = vec![];
    let mut space = true;
    for (n, (i, c)) in text.char_indices().enumerate() {
        if space || c.is_whitespace() || n % 6 == 0 {
            out.push(i);
        }
        space = c.is_whitespace();
    }
    out.push(text.len());
    out
}

fn selected(a: Point<Pixels>, z: Point<Pixels>, b: Bounds<Pixels>, line: Pixels) -> Vec<Bounds<Pixels>> {
    if a.y == z.y {
        return vec![Bounds::new(a, size(z.x - a.x, line))];
    }
    let mut out = vec![Bounds::from_corners(a, point(b.right(), a.y + line))];
    if z.y > a.y + line {
        out.push(Bounds::from_corners(point(b.left(), a.y + line), point(b.right(), z.y)));
    }
    out.push(Bounds::from_corners(point(b.left(), z.y), point(z.x, z.y + line)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(text: &str) -> (String, Vec<(String, String)>) {
        let b = parse(text, &[]);
        assert!(b.len() <= 1, "{b:?}");
        let Some(b) = b.into_iter().next() else { return Default::default() };
        let spans = b
            .spans
            .iter()
            .map(|s| {
                let m = s.marks;
                let mut tag = String::new();
                for (on, c) in [(m.bold, 'b'), (m.italic, 'i'), (m.strike, 's'), (m.code, 'c'), (s.link.is_some(), 'l')] {
                    if on {
                        tag.push(c);
                    }
                }
                (tag, b.text[s.range.clone()].to_owned())
            })
            .collect();
        (b.text, spans)
    }
    fn spans(text: &str) -> Vec<(String, String)> {
        flat(text).1
    }
    fn s(tag: &str, text: &str) -> (String, String) {
        (tag.into(), text.into())
    }

    #[test]
    fn the_ends_of_lines_are_among_the_stops() {
        assert_eq!(stops("ab cd\ne"), [0, 2, 3, 5, 6, 7]);
        assert_eq!(stops(""), [0]);
        assert!(stops("京都京都京都京都").iter().all(|i| i % 3 == 0));
    }

    #[test]
    fn plain_and_empty() {
        assert!(parse("", &[]).is_empty());
        assert_eq!(flat("hello"), ("hello".into(), vec![]));
        assert_eq!(flat("a\n\nb").0, "a\n\nb");
    }

    #[test]
    fn styles() {
        assert_eq!(flat("a *b* c"), ("a b c".into(), vec![s("b", "b")]));
        assert_eq!(flat("_i_ ~s~ `c`"), ("i s c".into(), vec![s("i", "i"), s("s", "s"), s("c", "c")]));
        assert_eq!(flat("*b _bi_ b*"), ("b bi b".into(), vec![s("b", "b "), s("bi", "bi"), s("b", " b")]));
        assert_eq!(flat("`*raw*`"), ("*raw*".into(), vec![s("c", "*raw*")]));
    }

    #[test]
    fn unbalanced_markers_stay() {
        for text in ["*a", "a*", "*a *", "2*3*4", "snake_case_name", "**", "***", "_", "~~~~", "a * b * c", "`", "``"] {
            assert_eq!(flat(text), (text.into(), vec![]), "{text}");
        }
        assert_eq!(flat("*a _b*"), ("a _b".into(), vec![s("b", "a _b")]));
    }

    #[test]
    fn markers_do_not_cross_lines() {
        assert_eq!(flat("*a\nb*").0, "*a\nb*");
    }

    #[test]
    fn multibyte_and_right_to_left() {
        assert_eq!(flat("é*ü* *京都*!"), ("é*ü* 京都!".into(), vec![s("b", "京都")]));
        assert_eq!(flat("قال *مرحبا* لك"), ("قال مرحبا لك".into(), vec![s("b", "مرحبا")]));
        assert_eq!(flat("*🎉*"), ("🎉".into(), vec![s("b", "🎉")]));
    }

    #[test]
    fn links() {
        assert_eq!(spans("see https://a.nl/x_y_z."), vec![s("l", "https://a.nl/x_y_z")]);
        assert_eq!(spans("(https://a.nl/b_(c))"), vec![s("l", "https://a.nl/b_(c)")]);
        assert_eq!(spans("*https://a.nl*"), vec![s("bl", "https://a.nl")]);
        assert_eq!(spans("www.a.nl, me@b.co!"), vec![s("l", "www.a.nl"), s("l", "me@b.co")]);
        for text in ["https://", "www.", "a@b", "@a.nl", "file:///c:/x", "javascript:alert(1)", "xhttp://a"] {
            assert_eq!(spans(text), vec![], "{text}");
        }
        let b = parse("www.a.nl", &[]);
        assert_eq!(b[0].spans[0].link, Some(Target::Url("https://www.a.nl".into())));
    }

    #[test]
    fn mentions_show_names() {
        let who = [("123".to_owned(), "Lena".to_owned()), ("1234".to_owned(), "Noor".to_owned()), ("9".to_owned(), String::new())];
        let b = parse("hi @1234, @123 and @9 @5", &who);
        assert_eq!(b[0].text, "hi @Noor, @Lena and @9 @5");
        let to: Vec<_> = b[0].spans.iter().filter_map(|s| s.link.clone()).collect();
        assert_eq!(to, ["1234", "123", "9"].map(|u| Target::Person(u.into())));
    }

    #[test]
    fn blocks() {
        let b = parse("intro\n> one\n> two\n- a\n* b\n1. c\n```let x = *1*;\n```\nend", &[]);
        let got: Vec<_> = b.iter().map(|b| (b.kind, b.text.as_str())).collect();
        assert_eq!(
            got,
            [
                (BlockKind::Text, "intro"),
                (BlockKind::Quote, "one\ntwo"),
                (BlockKind::Text, "•  a\n•  b\n1. c"),
                (BlockKind::Code, "let x = *1*;"),
                (BlockKind::Text, "end"),
            ]
        );
        assert_eq!(parse("``````", &[]).len(), 1);
        assert_eq!(parse("```open", &[])[0].text, "```open");
    }

    #[test]
    fn many_markers_are_quick() {
        let text = "*a _b ~c `d ".repeat(20_000);
        let start = std::time::Instant::now();
        parse(&text, &[]);
        assert!(start.elapsed().as_secs() < 2);
    }

    #[test]
    fn counting_emoji() {
        assert_eq!(only_emoji("👍🏽 ❤️"), Some(2));
        assert_eq!(only_emoji("👨‍👩‍👧"), Some(1));
        assert_eq!(only_emoji("ok 👍"), None);
        assert_eq!(only_emoji("12"), None);
        assert_eq!(only_emoji("  "), None);
    }

    #[test]
    fn shortening_keeps_characters_whole() {
        assert_eq!(shorten("short", 10), "short");
        assert_eq!(shorten("京都京都", 7), "京都");
        assert_eq!(shorten("one two three", 10), "one two");
    }

    #[test]
    fn overlapping_marks_and_matches_never_overlap() {
        let ink = Ink { text: gpui::black(), quiet: gpui::black(), link: gpui::black(), code: gpui::black(), mark: gpui::black(), size: 14., veil: None };
        let b = &parse("*hello* world", &[])[0];
        let h = highlights(b, "lo wo", &ink);
        assert!(h.windows(2).all(|w| w[0].0.end <= w[1].0.start));
        assert_eq!(h.len(), 3);
    }
}
