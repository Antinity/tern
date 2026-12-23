//! What people typed, drawn: WhatsApp markup, links, mentions, search matches.
//!
//! Parsing is separate from drawing so it can be tested without a window. All ranges are byte
//! offsets of the *shown* text, from which the markers are already gone.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, CursorStyle, DispatchPhase, Element, ElementId, FontStyle, FontWeight, GlobalElementId,
    HighlightStyle, Hitbox, HitboxBehavior, Hsla, InspectorElementId, IntoElement, LayoutId, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, SharedString, StrikethroughStyle, Style, Styled,
    Subscription, UnderlineStyle, Window, div, point, prelude::FluentBuilder, px, size,
};
use gpui_base::{TextSelection, TextSelectionHandle, TextSelectionRegistration, TextSelectionRun};

use crate::model::{EVERYONE, user_of};
use crate::ui::kit::{TURN, Words, col, find_all, is_rtl, row, runs, styled};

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

/// Whether a text begins with the user part of a mention. "@allan" is not "@all".
fn stands(text: &str, user: &str) -> bool {
    let after = text.strip_prefix(user).filter(|_| !user.is_empty());
    after.is_some_and(|after| user != user_of(EVERYONE) || !after.starts_with(char::is_alphanumeric))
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
                && let Some((user, name)) = mentions.iter().filter(|(u, _)| stands(&s[i + 1..], u)).max_by_key(|(u, _)| u.len())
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
        emojis::get(g)?;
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
    /// Behind what is selected.
    pub chosen: Hsla,
    pub size: f32,
    /// In discreet mode the colour of the bars drawn instead of the words.
    pub veil: Option<Hsla>,
}

pub type Follow = Rc<dyn Fn(&Target, &mut Window, &mut App)>;

/// Whether the time stands in the last line of the text rather than in a line of its own: nothing can be
/// hung behind a code block, and right-to-left text ends where the time would have to go.
pub fn hangs(blocks: &[Block]) -> bool {
    blocks.last().is_none_or(|b| b.kind != BlockKind::Code && !is_turned(&b.text))
}

/// Whether any line reads from right to left. Every line of a text has a direction of its own.
fn is_turned(text: &str) -> bool {
    !text.is_ascii() && text.split('\n').any(is_rtl)
}

/// Draws a message. `reserve` keeps that many pixels free after the last word, where the time goes.
pub fn draw(id: &str, blocks: &[Block], query: &str, reserve: f32, ink: &Ink, follow: Option<Follow>) -> AnyElement {
    let last = blocks.len().saturating_sub(1);
    let own_line = reserve > 0. && !hangs(blocks);
    let query = sought(&blocks.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(), query);
    let parts = blocks.iter().enumerate().map(|(i, b)| {
        let room = if i == last && !own_line { reserve } else { 0. };
        let id = format!("{id}/{i}");
        let text = if b.kind != BlockKind::Code && is_turned(&b.text) {
            Turned::new(id, b, &query, ink, follow.clone()).into_any_element()
        } else {
            Rich::new(id, b, &query, room, ink, follow.clone()).into_any_element()
        };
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

/// Where one word of a search is: at the beginning of any word, as the archive finds it. A single letter
/// stands for itself, not for every word that begins with it.
fn word_at(text: &str, word: &str) -> Vec<Range<usize>> {
    let starts = |r: &Range<usize>| !text[..r.start].ends_with(char::is_alphanumeric);
    let ends = |r: &Range<usize>| !text[r.end..].starts_with(char::is_alphanumeric);
    find_all(text, word).into_iter().filter(|r| starts(r) && (word.len() > 1 || ends(r))).collect()
}

/// What to mark in a message for a search: the words of `query` as they are when they stand together
/// somewhere, else each by itself, provided that all of them are there.
fn sought<'a>(texts: &[&str], query: &'a str) -> Vec<&'a str> {
    let whole = query.trim();
    let words: Vec<&str> = whole.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    if words.len() < 2 || texts.iter().any(|t| !find_all(t, whole).is_empty()) {
        return vec![whole];
    }
    let every = words.iter().all(|w| texts.iter().any(|t| !word_at(t, w).is_empty()));
    if every { words } else { vec![] }
}

/// Where in a text those are, in order and without overlaps.
fn matches(text: &str, sought: &[&str]) -> Vec<Range<usize>> {
    let mut out: Vec<_> = match sought {
        [whole] => find_all(text, whole),
        words => words.iter().flat_map(|w| word_at(text, w)).collect(),
    };
    out.sort_by_key(|r| r.start);
    out.dedup_by(|b, a| {
        let joined = b.start <= a.end;
        if joined {
            a.end = a.end.max(b.end);
        }
        joined
    });
    out
}

fn highlights(b: &Block, query: &[&str], ink: &Ink) -> Vec<(Range<usize>, HighlightStyle)> {
    // Matches cut through styled spans, so split at every border and add up what covers each piece.
    let found = matches(&b.text, query);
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
    /// With it: what is really laid out.
    full: SharedString,
    styled: Words,
    links: Vec<(Range<usize>, Target)>,
    follow: Option<Follow>,
    colour: Hsla,
    veil: Option<Hsla>,
}

/// What a piece of text remembers from one frame to the next.
#[derive(Clone)]
struct Held {
    handle: TextSelectionHandle,
    _refresh: Rc<Subscription>,
    /// The selected part of the message, for copying.
    chosen: Rc<RefCell<String>>,
    over: Rc<Cell<bool>>,
    pressed: Rc<Cell<Option<Point<Pixels>>>>,
}

impl Held {
    fn of(id: Option<&GlobalElementId>, text: &SharedString, window: &mut Window, cx: &mut App) -> Self {
        let mut make = |kept: Option<Held>, window: &mut Window| {
            let held = kept.unwrap_or_else(|| {
                let handle = TextSelectionHandle::new(text.clone(), cx);
                let refresh = Rc::new(handle.refresh_window_on_change(window, cx));
                let chosen = Rc::<RefCell<String>>::default();
                let copy = chosen.clone();
                handle.copy_with(move |_| copy.borrow().clone(), cx);
                Held { handle, _refresh: refresh, chosen, over: Rc::default(), pressed: Rc::default() }
            });
            (held.clone(), held)
        };
        match id {
            Some(id) => window.with_element_state(id, make),
            None => make(None, window).0,
        }
    }

    fn register(&self, hitbox: &Hitbox, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let registration = TextSelectionRegistration::new(hitbox.clone(), bounds)
            .with_text_bounds(vec![bounds])
            .with_rendered_element(&self.handle, window, cx)
            .in_paint_order();
        self.handle.register(registration, window, cx);
    }

    /// Shows a hand over what `find` says is a link, and follows it when it is clicked.
    fn follow(&self, hitbox: &Hitbox, follow: Follow, find: impl Fn(Point<Pixels>) -> Option<Target> + Clone + 'static, window: &mut Window) {
        window.set_cursor_style(if self.over.get() { CursorStyle::PointingHand } else { CursorStyle::IBeam }, hitbox);
        let find = {
            let hitbox = hitbox.clone();
            move |at: Point<Pixels>, window: &Window| if hitbox.is_hovered(window) { find(at) } else { None }
        };
        let (over, look) = (self.over.clone(), find.clone());
        window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, _| {
            if phase == DispatchPhase::Bubble {
                let now = look(e.position, window).is_some();
                if over.replace(now) != now {
                    window.refresh();
                }
            }
        });
        let pressed = self.pressed.clone();
        window.on_mouse_event(move |e: &MouseDownEvent, phase, _, _| {
            if phase == DispatchPhase::Capture && e.button == MouseButton::Left {
                pressed.set(Some(e.position));
            }
        });
        let pressed = self.pressed.clone();
        window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || e.button != MouseButton::Left {
                return;
            }
            // Letting go after dragging ends a selection; only a still click follows the link.
            let still = pressed.take().is_some_and(|p| (p - e.position).magnitude() < 4.);
            if still && let Some(t) = find(e.position, window) && !TextSelection::has_selection(window, cx) {
                follow(&t, window, cx);
            }
        });
    }
}

impl Rich {
    fn new(id: String, b: &Block, query: &[&str], reserve: f32, ink: &Ink, follow: Option<Follow>) -> Self {
        let mut shown = b.text.clone();
        let mut styles = highlights(b, query, ink);
        if reserve > 0. {
            // An invisible word goes to the next line exactly when the time would not fit. It is made of
            // the narrowest letter, so that it is hardly wider than it has to be.
            const SPACE: f32 = 0.281;
            const LETTER: f32 = 0.242;
            let letters = ((reserve / ink.size - SPACE) / LETTER).ceil().max(1.) as usize;
            let from = shown.len();
            shown.push(' ');
            shown.extend(std::iter::repeat_n('i', letters));
            styles.push((from..shown.len(), HighlightStyle { fade_out: Some(1.), ..Default::default() }));
        }
        let full = SharedString::from(shown);
        Self {
            id: SharedString::from(id).into(),
            text: b.text.clone().into(),
            full: full.clone(),
            styled: styled(full, styles).rtl(false),
            links: b.spans.iter().filter_map(|s| Some((s.range.clone(), s.link.clone()?))).collect(),
            follow,
            colour: ink.chosen,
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
        let held = Held::of(id, &self.text, window, cx);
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
        held.register(hitbox, bounds, window, cx);
        let layout = self.styled.layout().clone();
        // The toolkit only selects in exactly the text that was laid out, so it is told of the filler too.
        let projection = held.handle.update_runs(&[TextSelectionRun::new(self.full.clone(), layout.clone(), bounds)], cx);
        held.chosen.borrow_mut().clear();
        for range in projection.ranges().iter().flatten() {
            let range = range.start.min(self.text.len())..range.end.min(self.text.len());
            if range.is_empty() {
                continue;
            }
            held.chosen.borrow_mut().push_str(&self.text[range.clone()]);
            if let (Some(a), Some(z)) = (layout.position_for_index(range.start), layout.position_for_index(range.end)) {
                for quad in selected(a, z, layout.bounds(), layout.line_height()) {
                    window.paint_quad(gpui::fill(quad, self.colour));
                }
            }
        }

        match self.follow.clone().filter(|_| !self.links.is_empty()) {
            Some(follow) => {
                let links = self.links.clone();
                let find = move |at: Point<Pixels>| {
                    let i = layout.index_for_position(at).ok()?;
                    links.iter().find(|(r, _)| r.contains(&i)).map(|(_, t)| t.clone())
                };
                held.follow(hitbox, follow, find, window)
            }
            None => window.set_cursor_style(CursorStyle::IBeam, hitbox),
        }
        self.styled.paint(id, i, bounds, &mut (), &mut (), window, cx);
    }
}

// ---- right to left ------------------------------------------------------------------------------

/// Text with lines that read from right to left. The toolkit lays a paragraph out as one long line and cuts
/// that into rows from the left, which is the end of such a text. So the rows are made here, word by word in
/// the order of reading, and each is drawn by itself, at the right.
struct Turned {
    id: ElementId,
    text: SharedString,
    styles: Vec<(Range<usize>, HighlightStyle)>,
    links: Vec<(Range<usize>, Target)>,
    follow: Option<Follow>,
    colour: Hsla,
    veil: Option<Hsla>,
    /// How wide each character is, by the byte it begins at.
    widths: Rc<Vec<(usize, f32)>>,
    rows: Vec<Row>,
}

struct Row {
    range: Range<usize>,
    rtl: bool,
    words: Words,
    bounds: Bounds<Pixels>,
    /// Every character from left to right: where it begins in the text, and its two sides.
    cells: Vec<(usize, Pixels, Pixels)>,
}

impl Turned {
    fn new(id: String, b: &Block, query: &[&str], ink: &Ink, follow: Option<Follow>) -> Self {
        Self {
            id: SharedString::from(id).into(),
            text: b.text.clone().into(),
            styles: highlights(b, query, ink),
            links: b.spans.iter().filter_map(|s| Some((s.range.clone(), s.link.clone()?))).collect(),
            follow,
            colour: ink.chosen,
            veil: ink.veil,
            widths: Rc::default(),
            rows: vec![],
        }
    }

    fn measure(&self, size: Pixels, window: &Window) -> Vec<(usize, f32)> {
        let (style, mut out, mut from) = (window.text_style(), vec![], 0);
        for line in self.text.split('\n') {
            let runs = runs(line, &within(&self.styles, &(from..from + line.len())), &style);
            let layout = window.text_system().layout_line(line, size, &runs, None);
            let glyphs: Vec<_> = layout.runs.iter().flat_map(|r| r.glyphs.iter()).collect();
            out.extend(glyphs.iter().enumerate().map(|(i, g)| {
                let next = glyphs.get(i + 1).map_or(layout.width, |n| n.position.x);
                (from + g.index, f32::from(next - g.position.x))
            }));
            from += line.len() + 1;
        }
        // Some characters are drawn with several glyphs.
        out.sort_by_key(|w| w.0);
        out.dedup_by(|b, a| {
            let same = a.0 == b.0;
            if same {
                a.1 += b.1;
            }
            same
        });
        out
    }

    /// The place between two characters that is nearest to a point.
    fn index_at(&self, at: Point<Pixels>) -> usize {
        match self.rows.iter().find(|r| at.y < r.bounds.bottom()) {
            Some(row) if at.y >= row.bounds.top() => row.index_at(at.x, &self.text),
            // Above the first or between two rows, which leaves nothing out; or below the last.
            Some(row) => row.range.start,
            None => self.text.len(),
        }
    }
}

/// The part of `styles` that lies in `range`, counted from its start.
fn within(styles: &[(Range<usize>, HighlightStyle)], range: &Range<usize>) -> Vec<(Range<usize>, HighlightStyle)> {
    styles
        .iter()
        .map(|(r, s)| (r.start.max(range.start)..r.end.min(range.end), *s))
        .filter(|(r, _)| r.start < r.end)
        .map(|(r, s)| (r.start - range.start..r.end - range.start, s))
        .collect()
}

impl Row {
    fn index_at(&self, x: Pixels, text: &str) -> usize {
        let Some(&(at, left, right)) = self.cells.iter().find(|c| x < c.2).or(self.cells.last()) else { return self.range.start };
        // Numbers and foreign words inside a right-to-left line still read from left to right.
        let rtl = match text[at..].chars().next() {
            Some(c) if c.is_ascii_digit() => false,
            Some(c) if c.is_alphabetic() => is_rtl(c.encode_utf8(&mut [0; 4])),
            _ => self.rtl,
        };
        if (x < (left + right) / 2.) != rtl {
            return at;
        }
        self.cells.iter().map(|c| c.0).filter(|i| *i > at).min().unwrap_or(self.range.end)
    }

    /// What lies in `range`, as boxes: one, or several where directions mix.
    fn boxes(&self, range: &Range<usize>) -> Vec<Bounds<Pixels>> {
        let mut out: Vec<(Pixels, Pixels)> = vec![];
        for &(_, left, right) in self.cells.iter().filter(|c| range.contains(&c.0)) {
            match out.last_mut() {
                Some(last) if left - last.1 < px(0.5) => last.1 = last.1.max(right),
                _ => out.push((left, right)),
            }
        }
        out.into_iter().map(|(l, r)| Bounds::from_corners(point(l, self.bounds.top()), point(r, self.bounds.bottom()))).collect()
    }
}

/// Breaks text into rows no wider than `limit`: at spaces, and inside a word that is too long for a row of
/// its own. Returns where each row is in the text and how wide it is without the spaces at its end.
fn wrap(text: &str, widths: &[(usize, f32)], limit: f32) -> Vec<(Range<usize>, f32)> {
    let (mut out, mut from, mut widths) = (vec![], 0, widths.iter().peekable());
    for line in text.split('\n') {
        let end = from + line.len();
        // Of the row: its start, its width with and without the spaces at its end. Of its last word: its
        // start and width, and how wide the row is before it.
        let (mut start, mut wide, mut ink) = (from, 0f32, 0f32);
        let (mut word, mut long, mut before) = (from, 0f32, 0f32);
        let mut spaced = false;
        while let Some(&(at, w)) = widths.next_if(|w| w.0 < end) {
            let space = text[at..].starts_with(char::is_whitespace);
            if !space {
                if spaced {
                    (word, long, before) = (at, 0., ink);
                }
                while wide + w > limit && at > start {
                    if word > start {
                        out.push((start..word, before));
                        (start, wide, ink) = (word, long, long);
                    } else {
                        out.push((start..at, ink));
                        (start, word, wide, long, ink) = (at, at, 0., 0., 0.);
                    }
                }
            }
            wide += w;
            long += w;
            if !space {
                ink = wide;
            }
            spaced = space;
        }
        out.push((start..end, ink));
        // The line break itself, should it have a width.
        while widths.next_if(|w| w.0 == end).is_some() {}
        from = end + 1;
    }
    out
}

impl Element for Turned {
    type RequestLayoutState = Held;
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(&mut self, id: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, Held) {
        let held = Held::of(id, &self.text, window, cx);
        let style = window.text_style();
        let letters = style.font_size.to_pixels(window.rem_size());
        let high = window.pixel_snap(style.line_height.to_pixels(letters.into(), window.rem_size()));
        self.widths = Rc::new(self.measure(letters, window));
        let (text, widths) = (self.text.clone(), self.widths.clone());
        let layout = window.request_measured_layout(Style::default(), move |known, space, _, _| {
            let limit = known.width.or(if let AvailableSpace::Definite(w) = space.width { Some(w) } else { None });
            let rows = wrap(&text, &widths, limit.map_or(f32::INFINITY, f32::from));
            size(px(rows.iter().map(|r| r.1).fold(0., f32::max).ceil()), high * rows.len() as f32)
        });
        (layout, held)
    }
    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>, _: &mut Held, window: &mut Window, cx: &mut App) -> Hitbox {
        let rows = wrap(&self.text, &self.widths, f32::from(bounds.size.width) + 0.5);
        let high = bounds.size.height / rows.len().max(1) as f32;
        self.rows = rows
            .into_iter()
            .enumerate()
            .map(|(i, (range, _))| {
                let (from, to) = (self.text[..range.start].rfind('\n').map_or(0, |n| n + 1), self.text[range.start..].find('\n').map_or(self.text.len(), |n| range.start + n));
                let rtl = is_rtl(&self.text[from..to]);
                let text = self.text[range.clone()].trim_end().to_owned();
                let styles = within(&self.styles, &(range.start..range.start + text.len()));
                let mut words = styled(text.into(), styles).rtl(rtl);
                let (id, ()) = words.request_layout(None, None, window, cx);
                window.compute_layout(id, size(AvailableSpace::MaxContent, AvailableSpace::MaxContent), cx);
                let wide = window.layout_bounds(id).size.width;
                let left = if rtl { bounds.right() - wide } else { bounds.left() };
                let place = Bounds::new(point(left, bounds.top() + high * i as f32), size(wide, high));
                words.prepaint(None, None, place, &mut (), window, cx);
                let shift = if rtl { TURN.len_utf8() } else { 0 };
                let mut cells = vec![];
                for line in words.layout().line_layouts() {
                    let glyphs: Vec<_> = line.runs().iter().flat_map(|r| r.glyphs.iter()).collect();
                    for (n, g) in glyphs.iter().enumerate().filter(|(_, g)| g.index >= shift) {
                        let next = glyphs.get(n + 1).map_or(line.unwrapped_layout.width, |g| g.position.x);
                        cells.push((range.start + g.index - shift, left + g.position.x, left + next));
                    }
                }
                Row { range, rtl, words, bounds: place, cells }
            })
            .collect();
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }
    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>, held: &mut Held, hitbox: &mut Hitbox, window: &mut Window, cx: &mut App) {
        if let Some(bar) = self.veil {
            for row in &self.rows {
                let high = (row.bounds.size.height * 0.56).round();
                let place = Bounds::new(point(row.bounds.left(), row.bounds.top() + (row.bounds.size.height - high) / 2.), size(row.bounds.size.width, high));
                window.paint_quad(gpui::fill(place, bar).corner_radii((high / 2.).min(px(5.))));
            }
            return;
        }
        held.register(hitbox, bounds, window, cx);
        // The toolkit has to know the rows to tell a selection from a click. What is selected in them is
        // worked out here, because it reads every row from the left.
        let runs: Vec<_> = self.rows.iter().map(|r| TextSelectionRun::new(r.words.layout().text(), r.words.layout().clone(), r.bounds)).collect();
        held.handle.update_runs(&runs, cx);
        held.chosen.borrow_mut().clear();
        if let Some(points) = held.handle.snapshot(cx).and_then(|s| s.window_points()) {
            let (a, b) = (self.index_at(points.anchor()), self.index_at(points.cursor()));
            let range = a.min(b)..a.max(b);
            held.chosen.borrow_mut().push_str(&self.text[range.clone()]);
            for place in self.rows.iter().flat_map(|r| r.boxes(&range)) {
                window.paint_quad(gpui::fill(place, self.colour));
            }
        }
        match self.follow.clone().filter(|_| !self.links.is_empty()) {
            Some(follow) => {
                let places: Vec<_> = self.links.iter().flat_map(|(r, t)| self.rows.iter().flat_map(|row| row.boxes(r)).map(|b| (b, t.clone()))).collect();
                held.follow(hitbox, follow, move |at| places.iter().find(|(b, _)| b.contains(&at)).map(|(_, t)| t.clone()), window)
            }
            None => window.set_cursor_style(CursorStyle::IBeam, hitbox),
        }
        for row in &mut self.rows {
            row.words.paint(None, None, row.bounds, &mut (), &mut (), window, cx);
        }
    }
}

/// A name, a title or a line of a card, taking exactly the same room whether it can be read or, with a
/// colour for the bars, only be seen to be there.
pub fn say(text: impl Into<SharedString>, veil: Option<Hsla>) -> AnyElement {
    let styled = crate::ui::kit::words(text);
    match veil {
        Some(bar) => Veiled { styled, bar }.into_any_element(),
        None => styled.into_any_element(),
    }
}

struct Veiled {
    styled: Words,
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
        let layout = self.styled.layout();
        veil(layout, &layout.text(), self.bar, window);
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
    for (n, (top, left, right)) in lines.into_iter().enumerate() {
        let left = if n > 0 { bounds.left() } else { left };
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
    fn everybody_is_not_allan() {
        assert!(stands("all, look", "all") && stands("all", "all") && !stands("allan", "all") && !stands("anything", ""));
        // Digits may go on: people write "@31612345678's".
        assert!(stands("316123abc", "316123"));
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
    fn found_words_are_marked_in_any_order() {
        let at = |text: &str, query: &str| matches(text, &sought(&[text], query)).into_iter().map(|r| text[r].to_owned()).collect::<Vec<_>>();
        assert_eq!(at("the rice cooker", "rice cooker"), ["rice cooker"]);
        assert_eq!(at("the rice cooker", "Cooker rice"), ["rice", "cooker"]);
        // Only where a word begins, as in the archive, and a letter only as a word of its own.
        assert_eq!(at("a price, a cooker and rice", "cook ric a"), ["a", "a", "cook", "ric"]);
        assert_eq!(at("prices", "ice"), ["ice"]);
        // A message with only some of the words was not found, and shows none.
        assert!(at("the price", "the rice").is_empty() && at("hello", " ").is_empty());
        // The words of one message may be apart, in a quote and below it.
        assert_eq!(sought(&["rice", "cooker"], "cooker rice"), ["cooker", "rice"]);
    }

    #[test]
    fn turned_text_breaks_in_the_order_of_reading() {
        let rows = |text: &str, limit: f32| {
            let widths: Vec<_> = text.char_indices().filter(|(_, c)| *c != '\n').map(|(i, _)| (i, 1.)).collect();
            wrap(text, &widths, limit).into_iter().map(|(r, w)| (text[r].to_owned(), w)).collect::<Vec<_>>()
        };
        let is = |list: &[(&str, f32)]| list.iter().map(|(t, w)| ((*t).to_owned(), *w)).collect::<Vec<_>>();
        assert_eq!(rows("ab cd ef", 5.), is(&[("ab cd ", 5.), ("ef", 2.)]));
        assert_eq!(rows("ab cd ef", 100.), is(&[("ab cd ef", 8.)]));
        // A word too long for any row is cut, and one that only does not fit any more goes on.
        assert_eq!(rows("a bcdefgh i", 4.), is(&[("a ", 1.), ("bcde", 4.), ("fgh ", 3.), ("i", 1.)]));
        assert_eq!(rows("مرحبا كيف\n\nab", 6.), is(&[("مرحبا ", 5.), ("كيف", 3.), ("", 0.), ("ab", 2.)]));
        // Narrowing to the widest row changes nothing, or text would be laid out differently than measured.
        assert_eq!(rows("ab cd ef gh", 7.), rows("ab cd ef gh", 5.));
    }

    #[test]
    fn overlapping_marks_and_matches_never_overlap() {
        let ink = Ink { text: gpui::black(), quiet: gpui::black(), link: gpui::black(), code: gpui::black(), mark: gpui::black(), chosen: gpui::black(), size: 14., veil: None };
        let b = &parse("*hello* world", &[])[0];
        let h = highlights(b, &["lo wo"], &ink);
        assert!(h.windows(2).all(|w| w[0].0.end <= w[1].0.start));
        assert_eq!(h.len(), 3);
    }
}
