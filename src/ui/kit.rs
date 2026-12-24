//! The widgets every screen is built from, so that a button is the same button everywhere.
//!
//! Sizes come from docs/DESIGN.md: 13 px interface text, 11 px metadata, controls with an 8 px
//! radius, rows 10, cards 12, dialogs 16. Every interactive widget has hover, press, keyboard focus
//! and disabled states and says what it is to a screen reader.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AnyElement, AnyView, AnyWindowHandle, App, AppContext, Bounds, BoxShadow, ClickEvent, Context, Div, ElementId, Entity, FocusHandle, FontWeight,
    Hsla, InteractiveElement, IntoElement, MouseButton, MouseMoveEvent, MouseUpEvent, ObjectFit, ParentElement, Pixels, Render,
    RenderOnce, Role, SharedString, Stateful, StatefulInteractiveElement, StyleRefinement, Styled, StyledImage, Svg, Window, accesskit,
    canvas, div, img, prelude::FluentBuilder, px, svg,
};
use gpui_component::input::{Input, InputState};

use crate::hub::ActiveHub;
use crate::settings::ActiveSettings;
use crate::theme::{ActiveLook, Look};
use crate::ui::glass::{self, Card, Part};

pub type Click = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
pub type OpenAt = Rc<dyn Fn(Bounds<Pixels>, &mut Window, &mut App)>;

// ---- the grid ---------------------------------------------------------------------------------
//
// Columns share their horizontal lines, so that what sits side by side lines up: the centres of the
// rail's icons, a header's controls and the window buttons are at 28; the second rail icon, search
// fields and bars under a header at 72; the third icon and filter chips at 116; and so on every BEAT.
// From the bottom, the composer, the profile picture and the bottom bar are centred on FOOT / 2.

/// Content keeps this distance from the edges of its column.
pub const GUTTER: f32 = 16.;
/// Height of the strip at the top of every column, which also drags the window.
pub const BAR: f32 = 56.;
/// Height of a second strip directly below: a search field, the pinned message.
pub const STRIP: f32 = 32.;
/// From one line of the grid to the next.
pub const BEAT: f32 = 44.;
/// Height of the strip at the bottom of a column: the composer, the bottom bar.
pub const FOOT: f32 = 64.;
/// Between a STRIP and what follows, whose first line is then the next one of the grid.
pub const GAP: f32 = BEAT - (STRIP + BEAT) / 2.;
/// Round capitals of a pane's title start this far inside their box; the box stands out by as much.
pub const BEARING: f32 = 1.;
/// An icon button this far from an edge has its glyph on the gutter.
pub const EDGE: f32 = GUTTER - (32. - 19.) / 2.;

/// The strip at the top of a column. Buttons on it use `on_bar`, because the strip drags the window.
pub fn bar() -> Div {
    row().flex_none().w_full().h(px(BAR)).px(px(GUTTER)).gap(px(8.)).window_control_area(gpui::WindowControlArea::Drag)
}

// ---- layout -----------------------------------------------------------------------------------

pub fn row() -> Div {
    div().flex().flex_row().items_center()
}
pub fn col() -> Div {
    div().flex().flex_col()
}
/// Fills what is left of a row and lets text inside be cut short.
pub fn grow() -> Div {
    div().flex_1().min_w_0()
}
pub fn hairline(cx: &App) -> Div {
    div().h(px(1.)).w_full().flex_none().bg(cx.look().t.line)
}

/// A column that scrolls far enough to show the [`in_sight`] around whatever Tab or an arrow key leads to.
pub fn follows<E: InteractiveElement>(column: E, scroll: &gpui::ScrollHandle) -> E {
    gpui_base::Scrollbar::bind_scroll_parent(column, Rc::new(scroll.clone()), gpui_base::ScrollbarAxis::Vertical)
}
/// What has to be seen as a whole when the keyboard is somewhere in it. The innermost one counts.
pub fn in_sight<E: gpui::Element + InteractiveElement>(el: E) -> impl IntoElement {
    // This is how gpui-base marks the outermost element of a control, which is what it asks for its place.
    gpui_base::A11yDisabledExt::a11y_disabled(el, false)
}

/// A Phosphor icon by name; `-fill` and `-bold` variants exist for most.
pub fn icon(name: impl AsRef<str>, size: f32, color: Hsla) -> Svg {
    svg().path(format!("icons/{}.svg", name.as_ref())).size(px(size)).flex_none().text_color(color)
}

// ---- text -------------------------------------------------------------------------------------

/// The title of a pane.
pub fn title(text: impl Into<SharedString>, cx: &App) -> Div {
    div().text_size(px(20.)).line_height(px(26.)).font_weight(FontWeight::BOLD).text_color(cx.look().t.text).child(words(text))
}
/// A line of quiet, explanatory text.
pub fn hint(text: impl Into<SharedString>, cx: &App) -> Div {
    div().text_size(px(12.)).line_height(px(17.)).text_color(cx.look().t.text2).child(words(text))
}
/// The small heading over a group of rows.
pub fn heading(text: impl Into<SharedString>, cx: &App) -> Div {
    div().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(cx.look().t.text2).child(text.into())
}

/// Where the emoji of `text` are, one range for every emoji.
pub fn each_emoji(text: &str) -> Vec<Range<usize>> {
    use unicode_segmentation::UnicodeSegmentation;
    if text.is_ascii() {
        return vec![];
    }
    // Text that was cut short may end in the joiner of a sequence. The signs of law are letters
    // unless they ask for colour.
    text.grapheme_indices(true)
        .filter(|(_, g)| !matches!(*g, "©" | "®" | "™") && !g.is_ascii() && emojis::get(g.trim_end_matches('\u{200d}')).is_some())
        .map(|(at, g)| at..at + g.len())
        .collect()
}

/// One emoji, `side` high and wide, with its artwork exactly in the middle.
pub fn emoji(text: impl Into<SharedString>, side: f32) -> AnyElement {
    let text = text.into();
    canvas(|_, _, _| {}, move |place, _, window, cx| crate::emoji::paint(&text, px(side), place.center(), window, cx))
        .size(px(side))
        .flex_none()
        .into_any_element()
}

/// Text that may contain emoji: names, previews, anything people wrote.
pub fn words(text: impl Into<SharedString>) -> Words {
    styled(text.into(), vec![])
}

/// Text with styled ranges and its emoji drawn. Ranges are in order and do not overlap.
pub fn styled(text: SharedString, styles: Vec<(Range<usize>, gpui::HighlightStyle)>) -> Words {
    let (emoji, rtl) = (each_emoji(&text), is_rtl(&text));
    Words { inner: gpui::StyledText::new(""), text, styles, emoji, rtl }
}

/// Whether text reads from right to left: decided, as in the Unicode rules, by its first letter.
pub fn is_rtl(text: &str) -> bool {
    let first = if text.is_ascii() { None } else { text.chars().find(|c| c.is_alphabetic()) };
    first.is_some_and(|c| matches!(c as u32, 0x0590..=0x08ff | 0xfb1d..=0xfdff | 0xfe70..=0xfefc | 0x10800..=0x10fff | 0x1e800..=0x1efff))
}

/// Begins every text that reads from right to left. Windows takes a line to read from the left unless it is
/// told, and then puts the closing mark, or the dots of a text that was cut, on the wrong side.
pub const TURN: char = '\u{202b}';

/// How to shape a line of text with these styles and the emoji in it.
pub fn runs(text: &str, styles: &[(Range<usize>, gpui::HighlightStyle)], base: &gpui::TextStyle) -> Vec<gpui::TextRun> {
    let emoji = each_emoji(text);
    let mut cuts: Vec<usize> = styles.iter().map(|(r, _)| r).chain(&emoji).flat_map(|r| [r.start, r.end]).chain([0, text.len()]).collect();
    cuts.sort_unstable();
    cuts.dedup();
    let inside = |o: &Range<usize>, r: &Range<usize>| o.start <= r.start && r.end <= o.end;
    cuts.windows(2)
        .map(|w| {
            let r = w[0]..w[1];
            let style = styles.iter().find(|(s, _)| inside(s, &r)).map_or_else(|| base.clone(), |(_, s)| base.clone().highlight(*s));
            let mut run = style.to_run(r.len());
            if let Some(e) = emoji.iter().find(|e| inside(e, &r)) {
                run.font.family = SharedString::new_static(crate::emoji::family(&text[e.clone()]));
            }
            run
        })
        .collect()
}

/// Text whose emoji come from the chosen set. The text itself only keeps their places free.
pub struct Words {
    text: SharedString,
    styles: Vec<(Range<usize>, gpui::HighlightStyle)>,
    emoji: Vec<Range<usize>>,
    /// Laid out behind a [`TURN`], which places in the layout count along.
    rtl: bool,
    inner: gpui::StyledText,
}

impl Words {
    /// Where everything is, once the text has been laid out.
    pub fn layout(&self) -> &gpui::TextLayout {
        self.inner.layout()
    }

    /// Says which way it reads, for a piece of a text that does not begin with a letter of its own.
    pub fn rtl(mut self, on: bool) -> Self {
        self.rtl = on;
        self
    }

    fn build(&mut self) -> gpui::StyledText {
        let (mut text, mut styles) = (self.text.clone(), std::mem::take(&mut self.styles));
        let mut shift = 0;
        if self.rtl {
            shift = TURN.len_utf8();
            text = format!("{TURN}{text}").into();
            styles.iter_mut().for_each(|(r, _)| *r = r.start + shift..r.end + shift);
        }
        let mut fonts: Vec<(Range<usize>, &'static str)> = vec![];
        for r in self.emoji.iter().map(|r| r.start + shift..r.end + shift) {
            let family = crate::emoji::family(&text[r.clone()]);
            match fonts.last_mut() {
                Some((last, f)) if last.end == r.start && *f == family => last.end = r.end,
                _ => fonts.push((r, family)),
            }
        }
        if fonts.is_empty() {
            return gpui::StyledText::new(text).with_highlights(styles);
        }
        // A font override only takes effect on whole runs, so the styles are cut where emoji begin and end.
        let mut cuts: Vec<usize> = styles.iter().map(|(r, _)| r).chain(fonts.iter().map(|(r, _)| r)).flat_map(|r| [r.start, r.end]).collect();
        cuts.sort_unstable();
        cuts.dedup();
        let pieces: Vec<_> = cuts
            .windows(2)
            .filter_map(|w| {
                let r = w[0]..w[1];
                let inside = |o: &Range<usize>| o.start <= r.start && r.end <= o.end;
                let style = styles.iter().find(|(s, _)| inside(s)).map(|(_, st)| *st);
                (style.is_some() || fonts.iter().any(|(f, _)| inside(f))).then(|| (r, style.unwrap_or_default()))
            })
            .collect();
        gpui::StyledText::new(text)
            .with_highlights(pieces)
            .with_font_family_overrides(fonts.into_iter().map(|(r, f)| (r, SharedString::new_static(f))))
    }
}

impl gpui::Element for Words {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(&mut self, id: Option<&gpui::GlobalElementId>, i: Option<&gpui::InspectorElementId>, window: &mut Window, cx: &mut App) -> (gpui::LayoutId, ()) {
        self.inner = self.build();
        self.inner.request_layout(id, i, window, cx)
    }
    fn prepaint(&mut self, id: Option<&gpui::GlobalElementId>, i: Option<&gpui::InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), window: &mut Window, cx: &mut App) {
        self.inner.prepaint(id, i, bounds, &mut (), window, cx)
    }
    fn paint(&mut self, id: Option<&gpui::GlobalElementId>, i: Option<&gpui::InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), _: &mut (), window: &mut Window, cx: &mut App) {
        self.inner.paint(id, i, bounds, &mut (), &mut (), window, cx);
        if !self.emoji.is_empty() {
            crate::emoji::paint_places(self.inner.layout(), window, cx)
        }
    }
}

/// In discreet mode private text is replaced by dots of about the same length.
pub fn private(text: &str, cx: &App) -> String {
    if cx.settings().discreet { mask(text) } else { text.to_owned() }
}
/// Private text as it is drawn: masked when that is wanted, with its emoji drawn.
pub fn shown(text: &str, cx: &App) -> Words {
    words(private(text, cx))
}
fn mask(text: &str) -> String {
    text.chars().take(24).map(|c| if c.is_whitespace() { ' ' } else { '•' }).collect()
}

/// `text` with every occurrence of `query` marked in the accent colour.
pub fn marked(text: &str, query: &str, cx: &App) -> Words {
    let look = cx.look();
    let style = gpui::HighlightStyle {
        color: Some(look.t.accent_ink),
        font_weight: Some(FontWeight::SEMIBOLD),
        ..Default::default()
    };
    let ranges: Vec<_> = find_all(text, query).into_iter().map(|r| (r, style)).collect();
    styled(text.to_owned().into(), ranges)
}

/// A letter the way it is compared: small and without its accent, because accents rarely get typed.
/// "zielinski" finds "Zieliński".
pub fn fold(c: char) -> char {
    let c = c.to_lowercase().next().unwrap_or(c);
    match c {
        '\0'..='\x7f' => c,
        'à'..='å' | 'ā' | 'ă' | 'ą' | 'ǎ' | 'ạ'..='ặ' => 'a',
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => 'c',
        'ď' | 'đ' => 'd',
        'è'..='ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' | 'ẹ'..='ệ' => 'e',
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => 'g',
        'ĥ' | 'ħ' => 'h',
        'ì'..='ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' | 'ỉ'..='ị' => 'i',
        'ĵ' => 'j',
        'ķ' => 'k',
        'ĺ' | 'ļ' | 'ľ' | 'ł' => 'l',
        'ñ' | 'ń' | 'ņ' | 'ň' => 'n',
        'ò'..='ö' | 'ø' | 'ō' | 'ŏ' | 'ő' | 'ơ' | 'ọ'..='ợ' => 'o',
        'ŕ' | 'ŗ' | 'ř' => 'r',
        'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => 's',
        'ţ' | 'ť' | 'ŧ' | 'ț' => 't',
        'ù'..='ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' | 'ư' | 'ụ'..='ự' => 'u',
        'ŵ' => 'w',
        'ý' | 'ÿ' | 'ŷ' | 'ỳ'..='ỹ' => 'y',
        'ź' | 'ż' | 'ž' => 'z',
        c => c,
    }
}
/// A name or a query as it is compared.
pub fn folded(text: &str) -> String {
    text.trim().chars().map(fold).collect()
}

/// Matches as byte ranges of `text`, whatever the case and the accents.
pub fn find_all(text: &str, query: &str) -> Vec<Range<usize>> {
    let query: Vec<char> = query.trim().chars().map(fold).collect();
    if query.is_empty() {
        return vec![];
    }
    // Lowercasing can change lengths, so match over characters and keep byte positions.
    let chars: Vec<(usize, char)> = text.char_indices().map(|(i, c)| (i, fold(c))).collect();
    let mut out = vec![];
    let mut i = 0;
    while i + query.len() <= chars.len() {
        if chars[i..i + query.len()].iter().map(|c| c.1).eq(query.iter().copied()) {
            let end = chars.get(i + query.len()).map_or(text.len(), |c| c.0);
            out.push(chars[i].0..end);
            i += query.len();
        } else {
            i += 1;
        }
    }
    out
}

// ---- tooltips ---------------------------------------------------------------------------------

thread_local! {
    /// The windows above which a menu, dialog or picker is open.
    static COVERED: RefCell<Vec<AnyWindowHandle>> = const { RefCell::new(vec![]) };
    /// What is being laid out belongs to such a layer.
    pub static ABOVE: Cell<bool> = const { Cell::new(false) };
}

/// Says whether something is open above this window.
pub fn cover(window: &Window, on: bool) {
    let here = window.window_handle();
    COVERED.with_borrow_mut(|all| {
        all.retain(|w| *w != here);
        if on {
            all.push(here)
        }
    });
}

pub fn is_covered(window: &Window) -> bool {
    COVERED.with_borrow(|all| all.contains(&window.window_handle()))
}

struct Tip {
    text: Rc<dyn Fn(&App) -> SharedString>,
    keys: Option<SharedString>,
    above: bool,
}
impl Render for Tip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.above && is_covered(window) {
            return div().into_any_element();
        }
        let look = cx.look().on_glass();
        let t = &look.t;
        glass::card(row(), Part::Menu, 7., &look)
            .gap(px(8.))
            .mt(px(6.))
            .max_w(px(280.))
            .px(px(8.))
            .py(px(4.))
            // Tooltips are drawn outside of the window's root, and do not inherit from it.
            .font(crate::ui::font())
            .text_size(px(12.))
            .text_color(t.text)
            // Without this a long one would run out of the card instead of going on below.
            .child(div().min_w_0().child(words((self.text)(cx))))
            .when_some(self.keys.clone(), |el, k| el.child(div().flex_none().text_color(t.text3).child(k)))
            .into_any_element()
    }
}
/// For `.tooltip(tip("Search", Some("Ctrl+F")))`.
///
/// GPUI goes on showing the tooltip of a button that something has just been opened over, so a tooltip
/// draws nothing while its button is covered.
pub fn tip(text: impl Into<SharedString>, keys: Option<&str>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text = text.into();
    tip_of(move |_| text.clone(), keys)
}
/// [`tip`] for words that can change while they are being read, such as who has voted.
pub fn tip_of(text: impl Fn(&App) -> SharedString + 'static, keys: Option<&str>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let keys = keys.filter(|k| !k.is_empty()).map(|k| SharedString::from(k.to_owned()));
    let (text, above): (Rc<dyn Fn(&App) -> SharedString>, _) = (Rc::new(text), ABOVE.get());
    move |_, cx| cx.new(|_| Tip { text: text.clone(), keys: keys.clone(), above }).into()
}

// ---- where the keyboard is --------------------------------------------------------------------
//
// A line of two pixels in the accent as it can be read. Nothing is drawn below what has the keyboard to show
// that: most of it lets its ground through and would take on the colour.

/// Along the edge and inside of it, for what has neighbours: rows, chips, cards. For
/// `.focus_visible(ring(t.accent_ink))`.
pub fn ring(color: Hsla) -> impl FnOnce(StyleRefinement) -> StyleRefinement {
    let line = BoxShadow { color, offset: Default::default(), blur_radius: px(0.), spread_radius: px(2.), inset: true };
    move |s| s.border_color(color).shadow(vec![line])
}
/// The same on something that stands for what has the keyboard, like the row of a list that has it itself.
pub fn ringed(mut el: Div, color: Hsla) -> Div {
    let style = std::mem::take(el.style());
    *el.style() = ring(color)(style);
    el
}
/// Around its parent, whose corners are `radius` round, with a gap between: for what stands alone, is filled
/// with the accent or is a picture.
pub fn around(radius: f32, gap: f32, color: Hsla) -> Div {
    let out = gap + 2.;
    div().absolute().inset(px(-out)).rounded(px(radius + out)).border_2().border_color(color)
}
/// A stop for the keyboard on something with a line [`around`] it, and whether that has to be there now.
pub fn stop(id: &ElementId, window: &mut Window, cx: &mut App) -> (FocusHandle, bool) {
    let key = ElementId::NamedChild(std::sync::Arc::new(id.clone()), "stop".into());
    let handle = window.use_keyed_state(key, cx, |_, cx| cx.focus_handle().tab_index(0).tab_stop(true)).read(cx).clone();
    let seen = handle.is_focused(window) && window.last_input_was_keyboard();
    (handle, seen)
}

// ---- for those who listen ---------------------------------------------------------------------

/// Text that a screen reader finds. Plain strings are only drawn; and what a label says is its value, not its
/// name.
pub fn read(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
    div().id(id).role(Role::Label).aria_value(text)
}
/// Has the name of an element read out when it appears and when it changes, without giving it the keyboard.
/// Something that went wrong does not wait for the end of a sentence.
pub fn aloud<E: StatefulInteractiveElement>(el: E, bad: bool) -> E {
    let live = if bad { accesskit::Live::Assertive } else { accesskit::Live::Polite };
    el.a11y_synthetic_children(move |b| b.parent_node().set_live(live))
}
/// Says something that is otherwise only seen, such as the row the arrow keys are on while a field keeps the
/// keyboard.
pub fn say(id: impl Into<ElementId>, text: impl Into<SharedString>) -> impl IntoElement {
    aloud(div().id(id).absolute().size_0().role(Role::Status).aria_label(text), false)
}
/// Says that something is there but cannot be used now.
pub fn unusable<E: StatefulInteractiveElement>(el: E) -> E {
    el.a11y_synthetic_children(|b| b.parent_node().set_disabled())
}

// ---- buttons ----------------------------------------------------------------------------------

/// Remembers where the element was painted, so a popover can open beside it.
pub fn anchor() -> (Rc<Cell<Bounds<Pixels>>>, impl IntoElement) {
    let at = Rc::new(Cell::new(Bounds::default()));
    let set = at.clone();
    (at, canvas(move |b, _, _| set.set(b), |_, _, _, _| {}).absolute().top_0().left_0().size_full())
}

/// A square button with only an icon. The label is its tooltip and its accessible name.
#[derive(IntoElement)]
pub struct IconButton {
    id: ElementId,
    icon: SharedString,
    label: SharedString,
    keys: Option<SharedString>,
    size: f32,
    glyph: f32,
    active: bool,
    disabled: bool,
    round: bool,
    on_bar: bool,
    silent: bool,
    color: Option<Hsla>,
    fill: Option<Hsla>,
    ring: Option<Hsla>,
    click: Option<Click>,
    open: Option<OpenAt>,
}

pub fn icon_button(id: impl Into<ElementId>, icon: impl Into<SharedString>, label: impl Into<SharedString>) -> IconButton {
    IconButton {
        id: id.into(),
        icon: icon.into(),
        label: label.into(),
        keys: None,
        size: 32.,
        glyph: 19.,
        active: false,
        disabled: false,
        round: false,
        on_bar: false,
        silent: false,
        color: None,
        fill: None,
        ring: None,
        click: None,
        open: None,
    }
}

impl IconButton {
    /// Its shortcut, for the tooltip. Nothing stands for none.
    pub fn keys(mut self, keys: &str) -> Self {
        self.keys = Some(keys.to_owned().into());
        self
    }
    /// Button and icon size in pixels.
    pub fn size(mut self, button: f32, glyph: f32) -> Self {
        (self.size, self.glyph) = (button, glyph);
        self
    }
    /// Shown pressed: a panel it opens is open, a mode it sets is on.
    pub fn active(mut self, on: bool) -> Self {
        self.active = on;
        self
    }
    pub fn disabled(mut self, on: bool) -> Self {
        self.disabled = on;
        self
    }
    pub fn round(mut self) -> Self {
        self.round = true;
        self
    }
    /// Sits on a part of the window that drags it.
    pub fn on_bar(mut self) -> Self {
        self.on_bar = true;
        self
    }
    /// Without a tooltip, where its name is shown in another way.
    pub fn silent(mut self) -> Self {
        self.silent = true;
        self
    }
    pub fn color(mut self, color: Hsla) -> Self {
        self.color = Some(color);
        self
    }
    pub fn fill(mut self, color: Hsla) -> Self {
        self.fill = Some(color);
        self
    }
    /// The line that shows the keyboard, where the accent would be lost on the ground.
    pub fn ring(mut self, color: Hsla) -> Self {
        self.ring = Some(color);
        self
    }
    pub fn on_click(mut self, f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.click = Some(Rc::new(f));
        self
    }
    /// Like `on_click`, but told where the button is, to open something beside it.
    pub fn on_open(mut self, f: impl Fn(Bounds<Pixels>, &mut Window, &mut App) + 'static) -> Self {
        self.open = Some(Rc::new(f));
        self
    }
}

impl RenderOnce for IconButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let live = !self.disabled;
        let own = self.fill.filter(|_| live).map(|_| stop(&self.id, window, cx));
        let t = &cx.look().t;
        let color = self.color.unwrap_or(if self.active { t.accent_ink } else { t.text2 });
        let (hover, press) = (t.hover, t.press);
        let fill = self.fill;
        // A disc that can be seen through stands on something else than the ground of the app, which only its
        // own ink is made for.
        let line = self.ring.unwrap_or(if fill.is_some_and(|f| f.a < 1.) { color } else { t.accent_ink });
        let radius = if self.round { self.size / 2. } else { 8. };
        let (at, track) = anchor();
        let (click, open) = (self.click, self.open);
        div()
            .id(self.id)
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(self.size))
            .rounded(px(radius))
            .border_1()
            .border_color(gpui::transparent_black())
            .when_some(fill, |el, f| el.bg(f))
            .when(self.active && fill.is_none(), |el| el.bg(t.selected))
            .role(Role::Button)
            .aria_label(self.label.clone())
            .when(self.on_bar, |el| el.occlude())
            .child(track)
            .child(icon(&self.icon, self.glyph, color))
            .when(!live, |el| unusable(el).opacity(0.4))
            .when(live, |el| {
                let el = match own {
                    Some((handle, seen)) => el.track_focus(&handle).when(seen, |el| el.child(around(radius - 1., 3., line))),
                    None => el.tab_index(0).focus_visible(ring(line)),
                };
                el.cursor_pointer()
                    .hover(move |s| if let Some(f) = fill { s.bg(f.opacity(0.88)) } else { s.bg(hover) })
                    .active(move |s| if let Some(f) = fill { s.bg(f.opacity(0.75)) } else { s.bg(press) })
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .on_click(move |e, window, cx| {
                        cx.stop_propagation();
                        if let Some(f) = &click {
                            f(e, window, cx)
                        }
                        if let Some(f) = &open {
                            f(at.get(), window, cx)
                        }
                    })
            })
            .when(!self.silent, |el| el.tooltip(tip(self.label, self.keys.as_deref())))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Tone {
    /// The one main action of a surface.
    Primary,
    #[default]
    Plain,
    /// No background until hovered.
    Quiet,
    /// Destroys something.
    Danger,
}

#[derive(IntoElement)]
pub struct Button {
    id: ElementId,
    label: SharedString,
    icon: Option<SharedString>,
    tone: Tone,
    disabled: bool,
    busy: bool,
    small: bool,
    click: Option<Click>,
    open: Option<OpenAt>,
}

pub fn button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    Button {
        id: id.into(),
        label: label.into(),
        icon: None,
        tone: Tone::Plain,
        disabled: false,
        busy: false,
        small: false,
        click: None,
        open: None,
    }
}

impl Button {
    pub fn tone(mut self, tone: Tone) -> Self {
        self.tone = tone;
        self
    }
    pub fn primary(self) -> Self {
        self.tone(Tone::Primary)
    }
    pub fn danger(self) -> Self {
        self.tone(Tone::Danger)
    }
    pub fn quiet(self) -> Self {
        self.tone(Tone::Quiet)
    }
    pub fn icon(mut self, icon: impl Into<SharedString>) -> Self {
        self.icon = Some(icon.into());
        self
    }
    pub fn disabled(mut self, on: bool) -> Self {
        self.disabled = on;
        self
    }
    /// Shows a spinner and ignores clicks.
    pub fn busy(mut self, on: bool) -> Self {
        self.busy = on;
        self
    }
    pub fn small(mut self) -> Self {
        self.small = true;
        self
    }
    pub fn on_click(mut self, f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.click = Some(Rc::new(f));
        self
    }
    pub fn on_open(mut self, f: impl Fn(Bounds<Pixels>, &mut Window, &mut App) + 'static) -> Self {
        self.open = Some(Rc::new(f));
        self
    }
}

impl RenderOnce for Button {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let own = (!self.disabled && !self.busy).then(|| stop(&self.id, window, cx));
        let look = cx.look();
        let t = &look.t;
        let (bg, hover, press, ink) = match self.tone {
            Tone::Primary => (t.fill, t.fill.opacity(0.9), t.fill.opacity(0.78), t.accent_text),
            Tone::Plain => (t.field, t.press, t.selected, t.text),
            Tone::Quiet => (gpui::transparent_black(), t.hover, t.press, t.accent_ink),
            Tone::Danger => (t.danger.opacity(0.14), t.danger.opacity(0.22), t.danger.opacity(0.3), t.danger),
        };
        let line = t.accent_ink;
        let (at, track) = anchor();
        let (click, open) = (self.click, self.open);
        div()
            .id(self.id)
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .h(px(if self.small { 26. } else { 32. }))
            .px(px(if self.small { 10. } else { 14. }))
            .rounded(px(8.))
            .border_1()
            .border_color(gpui::transparent_black())
            .bg(bg)
            .text_size(px(if self.small { 12. } else { 13. }))
            .font_weight(FontWeight::MEDIUM)
            .text_color(ink)
            .whitespace_nowrap()
            .role(Role::Button)
            .aria_label(self.label.clone())
            .child(track)
            .when(self.busy, |el| el.child(spinner(14., ink, cx)))
            .when_some(self.icon.filter(|_| !self.busy), |el, name| el.child(icon(&name, 16., ink)))
            .child(self.label)
            .when(self.disabled, |el| unusable(el).opacity(0.45))
            .when_some(own, |el, (handle, seen)| {
                el.track_focus(&handle)
                    .when(seen, |el| el.child(around(7., 3., line)))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .active(move |s| s.bg(press))
                    .on_click(move |e, window, cx| {
                        cx.stop_propagation();
                        if let Some(f) = &click {
                            f(e, window, cx)
                        }
                        if let Some(f) = &open {
                            f(at.get(), window, cx)
                        }
                    })
            })
    }
}

/// A turning arc; it stands still when motion is reduced.
pub fn spinner(size: f32, color: Hsla, cx: &App) -> AnyElement {
    use gpui::{Animation, AnimationExt, Transformation, percentage};
    let glyph = icon("circle-notch", size, color);
    if cx.look().still {
        return glyph.into_any_element();
    }
    glyph
        .with_animation("spin", Animation::new(Duration::from_millis(900)).repeat(), |el, t| {
            el.with_transformation(Transformation::rotate(percentage(t)))
        })
        .into_any_element()
}

// ---- choices ----------------------------------------------------------------------------------

/// A switch. The caller owns the value and is told what it should become.
#[derive(IntoElement)]
pub struct Switch {
    id: ElementId,
    label: SharedString,
    on: bool,
    change: Rc<dyn Fn(bool, &mut Window, &mut App)>,
}
pub fn switch(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    on: bool,
    change: impl Fn(bool, &mut Window, &mut App) + 'static,
) -> Switch {
    Switch { id: id.into(), label: label.into(), on, change: Rc::new(change) }
}
impl RenderOnce for Switch {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let look = cx.look().clone();
        let shift = gpui_base::spring(
            ElementId::NamedChild(std::sync::Arc::new(self.id.clone()), "knob".into()),
            if self.on { 1. } else { 0. },
            look.spring(220),
            window,
            cx,
        );
        let (handle, seen) = stop(&self.id, window, cx);
        let t = look.t;
        let (on, change) = (self.on, self.change);
        div()
            .id(self.id)
            .flex_none()
            .w(px(38.))
            .h(px(22.))
            .p(px(2.))
            .rounded(px(11.))
            .border_1()
            .border_color(gpui::transparent_black())
            .bg(if on { t.accent } else { t.text.opacity(0.2) })
            .cursor_pointer()
            .track_focus(&handle)
            .role(Role::Switch)
            .aria_label(self.label)
            .aria_toggled(on.into())
            .child(div().size(px(16.)).rounded(px(8.)).bg(gpui::white()).shadow_sm().ml(px(16. * shift)))
            .when(seen, |el| el.child(around(10., 3., t.accent_ink)))
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                change(!on, window, cx)
            })
    }
}

/// A row of mutually exclusive choices with a sliding thumb.
#[derive(IntoElement)]
pub struct Segmented {
    id: ElementId,
    label: Option<SharedString>,
    items: Vec<SharedString>,
    selected: usize,
    change: Rc<dyn Fn(usize, &mut Window, &mut App)>,
}
pub fn segmented(
    id: impl Into<ElementId>,
    items: impl IntoIterator<Item = impl Into<SharedString>>,
    selected: usize,
    change: impl Fn(usize, &mut Window, &mut App) + 'static,
) -> Segmented {
    Segmented { id: id.into(), label: None, items: items.into_iter().map(Into::into).collect(), selected, change: Rc::new(change) }
}
impl Segmented {
    /// What is being chosen, for a screen reader.
    pub fn label(mut self, text: impl Into<SharedString>) -> Self {
        self.label = Some(text.into());
        self
    }
}
impl RenderOnce for Segmented {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let look = cx.look().clone();
        let n = self.items.len().max(1);
        let at = gpui_base::spring(
            ElementId::NamedChild(std::sync::Arc::new(self.id.clone()), "thumb".into()),
            self.selected as f32,
            look.spring(260),
            window,
            cx,
        );
        let t = look.t;
        let share = 1. / n as f32;
        div()
            .id(self.id.clone())
            .relative()
            // Columns, because equal shares of the sum of all labels would be too narrow for the longest.
            .grid()
            .grid_cols(n as u16)
            .flex_none()
            .h(px(STRIP))
            .p(px(2.))
            .rounded(px(8.))
            .bg(t.field)
            .role(Role::RadioGroup)
            .aria_size_of_set(n)
            .when_some(self.label, |el, label| el.aria_label(label))
            .child(
                div().absolute().top(px(2.)).bottom(px(2.)).left(px(2.)).right(px(2.)).child(
                    div()
                        .absolute()
                        .top_0()
                        .h_full()
                        .w(gpui::relative(share))
                        .left(gpui::relative(share * at))
                        .rounded(px(6.))
                        .bg(if look.dark { t.text.opacity(0.18) } else { gpui::white() })
                        .shadow_sm(),
                ),
            )
            .children(self.items.into_iter().enumerate().map(|(i, label)| {
                let change = self.change.clone();
                let on = i == self.selected;
                div()
                    .id(("segment", i))
                    .relative()
                    .min_w(px(56.))
                    .h_full()
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .text_size(px(13.))
                    .font_weight(if on { FontWeight::MEDIUM } else { FontWeight::NORMAL })
                    .text_color(if on { t.text } else { t.text2 })
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .tab_index(0)
                    .focus_visible(ring(t.accent_ink))
                    .role(Role::RadioButton)
                    .aria_toggled(on.into())
                    .aria_position_in_set(i)
                    .aria_label(label.clone())
                    .child(label)
                    .on_click(move |_, window, cx| change(i, window, cx))
            }))
    }
}

/// A horizontal slider over `range`. Dragging calls back continuously.
#[derive(IntoElement)]
pub struct Slider {
    id: ElementId,
    label: SharedString,
    said: Option<SharedString>,
    value: f32,
    range: Range<f32>,
    step: f32,
    change: Rc<dyn Fn(f32, &mut Window, &mut App)>,
}
pub fn slider(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    value: f32,
    range: Range<f32>,
    step: f32,
    change: impl Fn(f32, &mut Window, &mut App) + 'static,
) -> Slider {
    Slider { id: id.into(), label: label.into(), said: None, value, range, step, change: Rc::new(change) }
}
impl Slider {
    /// The value in words, for a screen reader.
    pub fn said(mut self, value: impl Into<SharedString>) -> Self {
        self.said = Some(value.into());
        self
    }
}
impl RenderOnce for Slider {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = cx.look().t.clone();
        let part = |name: &'static str| ElementId::NamedChild(std::sync::Arc::new(self.id.clone()), name.into());
        let held = window.use_keyed_state(part("held"), cx, |_, _| false);
        let focus = window.use_keyed_state(part("focus"), cx, |_, cx| cx.focus_handle().tab_index(0).tab_stop(true)).read(cx).clone();
        let seen = focus.is_focused(window) && window.last_input_was_keyboard();
        let Range { start, end } = self.range.clone();
        let (value, step, change) = (self.value, self.step, self.change);
        let share = ((value - start) / (end - start)).clamp(0., 1.);
        let at = Rc::new(Cell::new(Bounds::<Pixels>::default()));
        let set = Rc::new(move |to: f32, window: &mut Window, cx: &mut App| change(((to / step).round() * step).clamp(start, end), window, cx));
        let pick = {
            let (at, set) = (at.clone(), set.clone());
            move |x: Pixels, window: &mut Window, cx: &mut App| set(start + (x - at.get().left()) / at.get().size.width * (end - start), window, cx)
        };
        let (press, drag, grip) = (pick.clone(), held.clone(), focus.clone());
        div()
            .id(self.id)
            .relative()
            .w_full()
            .min_w(px(120.))
            .h(px(22.))
            .flex()
            .items_center()
            .cursor_pointer()
            .track_focus(&focus)
            .border_1()
            .border_color(gpui::transparent_black())
            .role(Role::Slider)
            .aria_label(self.label)
            .aria_numeric_value(value as f64)
            .aria_min_numeric_value(start as f64)
            .aria_max_numeric_value(end as f64)
            .aria_numeric_value_step(step as f64)
            .when_some(self.said, |el, said| el.aria_value(said))
            .child(
                canvas(
                    move |b, _, _| at.set(b),
                    move |_, _, window, cx| {
                        if !*drag.read(cx) {
                            return;
                        }
                        let (moved, up) = (drag.clone(), drag.clone());
                        window.on_mouse_event(move |e: &MouseMoveEvent, _, window, cx| {
                            if *moved.read(cx) {
                                pick(e.position.x, window, cx)
                            }
                        });
                        window.on_mouse_event(move |_: &MouseUpEvent, _, _, cx| {
                            up.update(cx, |h, cx| {
                                *h = false;
                                cx.notify()
                            })
                        });
                    },
                )
                .absolute()
                .left(px(8.))
                .right(px(8.))
                .h_full(),
            )
            .child(
                div().mx(px(8.)).relative().flex_1().h(px(4.)).rounded(px(2.)).bg(t.text.opacity(0.14)).child(
                    div().absolute().left_0().top_0().h_full().rounded(px(2.)).bg(t.accent).w(gpui::relative(share)),
                ).child(
                    div()
                        .absolute()
                        .top(px(-6.))
                        .left(gpui::relative(share))
                        .ml(px(-8.))
                        .size(px(16.))
                        .rounded(px(8.))
                        .bg(gpui::white())
                        .border_1()
                        .border_color(gpui::black().opacity(0.12))
                        .shadow_sm()
                        .when(seen, |el| el.child(around(7., 3., t.accent_ink))),
                ),
            )
            .on_mouse_down(MouseButton::Left, move |e, window, cx| {
                cx.stop_propagation();
                // The press goes no further, so what it does elsewhere has to happen here: the arrow keys
                // go on from where the pointer left off.
                grip.focus(window, cx);
                held.update(cx, |h, cx| {
                    *h = true;
                    cx.notify()
                });
                press(e.position.x, window, cx)
            })
            .on_key_down(move |e, window, cx| {
                let to = match e.keystroke.key.as_str() {
                    "left" | "down" => value - step,
                    "right" | "up" => value + step,
                    "home" => start,
                    "end" => end,
                    _ => return,
                };
                cx.stop_propagation();
                set(to, window, cx)
            })
    }
}

/// A small rounded filter, on or off.
pub fn chip(id: impl Into<ElementId>, label: impl Into<SharedString>, on: bool, cx: &App) -> Stateful<Div> {
    pill(id, label, on, cx).aria_toggled(on.into())
}
/// Looks the same but does something, and is neither on nor off. One that is `lit` is in the accent.
pub fn pill(id: impl Into<ElementId>, label: impl Into<SharedString>, lit: bool, cx: &App) -> Stateful<Div> {
    let t = &cx.look().t;
    let hover = t.press;
    let label = label.into();
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(5.))
        .h(px(28.))
        .px(px(12.))
        .rounded(px(14.))
        .border_1()
        .border_color(gpui::transparent_black())
        .bg(if lit { t.accent.opacity(0.16) } else { t.field })
        .text_size(px(13.))
        .font_weight(if lit { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
        .text_color(if lit { t.accent_ink } else { t.text2 })
        .whitespace_nowrap()
        .cursor_pointer()
        .tab_index(0)
        .focus_visible(ring(t.accent_ink))
        .role(Role::Button)
        .aria_label(label.clone())
        .when(!lit, |el| el.hover(move |s| s.bg(hover)))
        // Even an empty text would push what a caller puts in its place by the gap.
        .when(!label.is_empty(), |el| el.child(words(label)))
}

// ---- people -----------------------------------------------------------------------------------

/// A face, or initials on a steady colour when there is no picture.
#[derive(IntoElement)]
pub struct Avatar {
    id: SharedString,
    name: SharedString,
    path: Option<PathBuf>,
    size: f32,
    group: bool,
    online: bool,
    on: Option<Hsla>,
    ring: Option<(usize, usize)>,
}
pub fn avatar(id: &str, name: &str, path: Option<&str>, size: f32) -> Avatar {
    Avatar {
        id: id.to_owned().into(),
        name: name.to_owned().into(),
        path: path.map(PathBuf::from),
        size,
        group: id.ends_with("@g.us"),
        online: false,
        on: None,
        ring: None,
    }
}
impl Avatar {
    /// A green dot. `on` is the colour behind the avatar, for the gap around the dot.
    pub fn online(mut self, online: bool, on: Hsla) -> Self {
        (self.online, self.on) = (online, Some(on));
        self
    }
    /// A ring of status updates: how many there are and how many were seen.
    pub fn ring(mut self, total: usize, seen: usize) -> Self {
        self.ring = (total > 0).then_some((total, seen));
        self
    }
}

pub fn initials(name: &str) -> String {
    let mut words = name.split_whitespace().filter_map(|w| w.chars().find(|c| c.is_alphanumeric()));
    let first = words.next();
    let last = words.next_back();
    if first.is_none_or(|c| c.is_ascii_digit()) {
        return String::new();
    }
    first.into_iter().chain(last.filter(|c| c.is_alphabetic())).flat_map(char::to_uppercase).collect()
}

/// Whether a picture can be shown, as far as that is known by now. One that cannot is as good as none: GPUI does
/// not try it a second time.
fn loads(path: &std::path::Path, window: &mut Window, cx: &mut App) -> bool {
    !matches!(window.use_asset::<gpui::ImgResourceLoader>(&path.to_owned().into(), cx), Some(Err(_)))
}

impl RenderOnce for Avatar {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let discreet = cx.settings().discreet;
        let mut path = self.path.clone().filter(|p| !discreet && loads(p, window, cx));
        if path.is_none() && !discreet {
            path = cx.hub().read(cx).face_of(&self.id).map(PathBuf::from).filter(|p| loads(p, window, cx));
            if path.is_none() {
                cx.hub().read(cx).miss_face(&self.id);
            }
        }
        let look = cx.look();
        let (size, inner) = if self.ring.is_some() { (self.size, self.size - 7.) } else { (self.size, self.size) };
        let radius = look.avatar_radius(px(inner));
        let ink = look.person(&self.id, look.t.sidebar);
        let letters = if discreet { String::new() } else { initials(&self.name) };
        let fallback = || {
            div()
                .size(px(inner))
                .flex()
                .items_center()
                .justify_center()
                .rounded(radius)
                .bg(ink.opacity(if look.dark { 0.26 } else { 0.18 }))
                .text_color(ink)
                .text_size(px(inner * 0.38))
                .line_height(px(inner * 0.5))
                .font_weight(FontWeight::SEMIBOLD)
                .map(|el| match () {
                    _ if self.group => el.child(icon("users-three-fill", inner * 0.52, ink)),
                    _ if letters.is_empty() => el.child(icon("user-fill", inner * 0.5, ink)),
                    _ => el.child(letters.clone()),
                })
        };
        let face = match path {
            Some(path) => {
                let blank = fallback().into_any_element();
                let blank = Cell::new(Some(blank));
                img(path)
                    .size(px(inner))
                    .rounded(radius)
                    .object_fit(ObjectFit::Cover)
                    .with_fallback(move || blank.take().unwrap_or_else(|| div().into_any_element()))
                    .into_any_element()
            }
            None => fallback().into_any_element(),
        };
        div()
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(size))
            .when_some(self.ring, |el, (total, seen)| {
                let (fresh, old) = (look.t.accent, look.t.text.opacity(0.22));
                el.child(
                    canvas(|_, _, _| {}, move |b, _, window, _| paint_ring(b, total, seen, fresh, old, window))
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                )
            })
            .child(face)
            .when(self.online, |el| {
                let dot = (self.size * 0.26).clamp(8., 13.);
                el.child(
                    div()
                        .absolute()
                        .right(px(0.))
                        .bottom(px(0.))
                        .size(px(dot))
                        .rounded(px(dot / 2.))
                        .bg(gpui::rgb(0x25c365))
                        .border_2()
                        .border_color(self.on.unwrap_or(look.t.sidebar)),
                )
            })
    }
}

/// One arc per status update, like the ring around a story.
fn paint_ring(b: Bounds<Pixels>, total: usize, seen: usize, fresh: Hsla, old: Hsla, window: &mut Window) {
    use std::f32::consts::TAU;
    let total = total.min(24);
    // The outer edge of the stroke is the edge of the picture's box, which is what stands on the gutter.
    let r = f32::from(b.size.width) / 2. - 1.;
    let c = b.center();
    let gap = if total > 1 { 0.16 } else { 0. };
    for i in 0..total {
        let from = TAU * i as f32 / total as f32 - TAU / 4. + gap / 2.;
        let to = TAU * (i + 1) as f32 / total as f32 - TAU / 4. - gap / 2.;
        let mut path = gpui::PathBuilder::stroke(px(2.));
        let steps = (((to - from) * r / 3.) as usize).max(3);
        for s in 0..=steps {
            let a = from + (to - from) * s as f32 / steps as f32;
            let p = gpui::point(c.x + px(r * a.cos()), c.y + px(r * a.sin()));
            if s == 0 { path.move_to(p) } else { path.line_to(p) }
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, if i < seen { old } else { fresh });
        }
    }
}

// ---- small signs ------------------------------------------------------------------------------

/// How far text of size `small` moves down to stand on the baseline of `big` text beside it, when both
/// are centred on one line. Centring puts the middle of Inter's capitals on the line, and those are
/// 0.727 of the size high.
pub fn drop(big: f32, small: f32) -> Pixels {
    px((big - small) * 0.727 / 2.)
}

/// The number of unread messages.
pub fn count(n: u32, quiet: bool, cx: &App) -> Div {
    let t = &cx.look().t;
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .min_w(px(19.))
        .h(px(19.))
        .px(px(5.))
        .rounded(px(9.5))
        .bg(if quiet { t.text3 } else { t.fill })
        .text_color(if quiet { t.sidebar } else { t.accent_text })
        .text_size(px(11.))
        .line_height(px(19.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(super::fmt::badge(n))
}

/// A key or combination, drawn as a cap.
pub fn keycap(text: impl Into<SharedString>, cx: &App) -> Div {
    let t = &cx.look().t;
    div()
        .flex_none()
        .px(px(6.))
        .h(px(20.))
        .line_height(px(18.))
        .rounded(px(5.))
        .border_1()
        .border_color(t.line)
        .bg(t.field)
        .text_size(px(11.))
        .text_color(t.text2)
        .child(text.into())
}

/// What an empty list says, and how to fill it.
pub fn empty(glyph: &str, title: impl Into<SharedString>, text: impl Into<SharedString>, cx: &App) -> Stateful<Div> {
    let t = &cx.look().t;
    let (title, text) = (title.into(), text.into());
    read("empty", format!("{title}. {text}"))
        .flex()
        .flex_col()
        .size_full()
        .items_center()
        .justify_center()
        .gap(px(4.))
        .p(px(24.))
        .text_center()
        .child(div().mb(px(8.)).child(icon(glyph, 34., t.text3)))
        .child(div().font_weight(FontWeight::SEMIBOLD).text_size(px(14.)).child(words(title)))
        .child(hint(text, cx).max_w(px(260.)))
}

// ---- fields, sections, dialogs ----------------------------------------------------------------

/// A single-line text field in Tern's own frame. A screen reader calls it by its placeholder.
pub fn field(input: &Entity<InputState>, glyph: Option<&str>, cx: &App) -> Div {
    framed(Input::new(input), glyph, cx)
}
/// The same where the placeholder is an example, which does not say what belongs here.
pub fn named_field(input: &Entity<InputState>, name: impl Into<SharedString>, glyph: Option<&str>, cx: &App) -> Div {
    framed(Input::new(input).aria_label(name), glyph, cx)
}
fn framed(input: Input, glyph: Option<&str>, cx: &App) -> Div {
    let t = &cx.look().t;
    row()
        .h(px(STRIP))
        .w_full()
        .px(px(10.))
        .gap(px(10.))
        .rounded(px(8.))
        .bg(t.field)
        .text_size(px(13.))
        .when_some(glyph, |el, g| el.child(icon(g, 16., t.text3)))
        // The input brings a frame's padding even without a frame, and a smaller text of its own.
        .child(grow().child(input.appearance(false).bordered(false).px_0().text_size(px(13.)).line_height(px(18.))))
}

/// A group of settings rows on one card.
pub fn section(heading_text: impl Into<SharedString>, cx: &App) -> Section {
    let _ = cx;
    Section { heading: heading_text.into(), note: None, rows: vec![] }
}
#[derive(IntoElement)]
pub struct Section {
    heading: SharedString,
    note: Option<SharedString>,
    rows: Vec<AnyElement>,
}
impl Section {
    pub fn note(mut self, text: impl Into<SharedString>) -> Self {
        self.note = Some(text.into());
        self
    }
    pub fn row(mut self, row: impl IntoElement) -> Self {
        self.rows.push(row.into_any_element());
        self
    }
    pub fn rows(mut self, rows: impl IntoIterator<Item = AnyElement>) -> Self {
        self.rows.extend(rows);
        self
    }
}
impl RenderOnce for Section {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let look = cx.look();
        let (line, card) = (look.t.line, if look.dark { look.t.text.opacity(0.04) } else { look.t.text.opacity(0.025) });
        col()
            .w_full()
            // The heading is on one line of the grid and the first row on the next.
            .gap(px(12.))
            .when(!self.heading.is_empty(), |el| el.child(heading(self.heading, cx).line_height(px(16.))))
            .child(col().rounded(px(12.)).border_1().border_color(line).bg(card).children(
                self.rows.into_iter().enumerate().map(|(i, r)| in_sight(div().when(i > 0, |el| el.border_t_1().border_color(line)).child(r))),
            ))
            .when_some(self.note, |el, n| el.child(hint(n, cx).mt(px(-4.))))
    }
}

/// The least that what a setting is called and means needs beside its control.
pub const LABEL: f32 = 120.;

/// One setting: what it is, what it means, and its control.
pub fn setting(label: impl Into<SharedString>, about: impl Into<SharedString>, control: impl IntoElement, cx: &App) -> Div {
    let about: SharedString = about.into();
    row()
        // Where both do not fit beside each other, the control goes below.
        .flex_wrap()
        .min_h(px(48.))
        .px(px(14.))
        .py(px(8.))
        .gap_x(px(16.))
        .gap_y(px(8.))
        .child(
            div()
                .flex_1()
                .min_w(px(LABEL))
                .child(div().text_size(px(13.)).line_height(px(18.)).child(label.into()))
                .when(!about.is_empty(), |el| el.child(hint(about, cx))),
        )
        .child(control)
}

/// Below the body of a dialog. A long list takes it back with a margin, so that its rows are cut off by the
/// end of the dialog and not by nothing.
pub const BODY_END: f32 = 16.;

/// The frame of a dialog: title, scrolling body, actions at the end.
pub fn dialog(title_text: impl Into<SharedString>, width: f32, cx: &App) -> Dialog {
    let _ = cx;
    Dialog { title: title_text.into(), width, body: vec![], actions: vec![], focus: None, about: None, asks: false }
}
#[derive(IntoElement)]
pub struct Dialog {
    title: SharedString,
    width: f32,
    body: Vec<AnyElement>,
    actions: Vec<AnyElement>,
    focus: Option<FocusHandle>,
    about: Option<SharedString>,
    asks: bool,
}
impl Dialog {
    /// Has the keyboard itself while nothing in it does. Something around it without a name must not, or a
    /// screen reader would name the whole window instead.
    pub fn focus(mut self, handle: &FocusHandle) -> Self {
        self.focus = Some(handle.clone());
        self
    }
    /// What a screen reader says after the title, where the body only shows it.
    pub fn about(mut self, text: impl Into<SharedString>) -> Self {
        self.about = Some(text.into());
        self
    }
    /// It asks before something happens.
    pub fn asks(mut self) -> Self {
        self.asks = true;
        self
    }
    pub fn child(mut self, el: impl IntoElement) -> Self {
        self.body.push(el.into_any_element());
        self
    }
    pub fn action(mut self, el: impl IntoElement) -> Self {
        self.actions.push(el.into_any_element());
        self
    }
}
impl RenderOnce for Dialog {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let look = cx.look();
        let t = &look.t;
        let view = window.viewport_size();
        let limit = view.height - px(80.);
        glass::card(col(), Part::Dialog, 16., look)
            .id("dialog")
            // The smallest window is narrower than most dialogs; they keep the gutter at both sides.
            .w(px(self.width).min(view.width - px(2. * GUTTER)))
            .max_h(limit)
            .overflow_hidden()
            .when_some(self.focus, |el, handle| el.track_focus(&handle))
            .role(if self.asks { Role::AlertDialog } else { Role::Dialog })
            .aria_label(self.title.clone())
            .when_some(self.about, |el, about| el.aria_description(about))
            // What is behind it cannot be reached.
            .a11y_synthetic_children(|b| b.parent_node().set_modal())
            .child(
                div()
                    .flex_none()
                    .px(px(20.))
                    .pt(px(18.))
                    .pb(px(10.))
                    .text_size(px(16.))
                    .line_height(px(22.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(words(self.title)),
            )
            .child(
                col()
                    .id("dialog-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(20.))
                    .pb(px(BODY_END))
                    .gap(px(12.))
                    .children(self.body),
            )
            .when(!self.actions.is_empty(), |el| {
                el.child(
                    row()
                        .flex_none()
                        .justify_end()
                        .gap(px(8.))
                        .px(px(20.))
                        .py(px(14.))
                        .border_t_1()
                        .border_color(t.line)
                        .children(self.actions),
                )
            })
    }
}

/// The surface of a menu or popover.
pub fn surface(look: &Look) -> Card {
    glass::card(col(), Part::Menu, 12., look).text_color(look.t.text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_across_case_and_multibyte_text() {
        assert_eq!(find_all("Ägypten ägypten", "äg"), vec![0..3, 9..12]);
        assert_eq!(find_all("aaa", "aa"), vec![0..2]);
        assert!(find_all("abc", "  ").is_empty());
        assert!(find_all("ab", "abc").is_empty());
    }

    #[test]
    fn the_first_letter_decides_the_direction() {
        for text in ["مرحبا", "21:30 مرحبا", "🌙 שלום!", "(ab" ] {
            assert_eq!(is_rtl(text), !text.contains("ab"), "{text}");
        }
        assert!(!is_rtl("ok مرحبا") && !is_rtl("🌙 12") && !is_rtl(""));
    }

    #[test]
    fn accents_do_not_matter_and_positions_stay_right() {
        let name = "Tomasz Zieliński";
        assert_eq!(&name[find_all(name, "zielinski")[0].clone()], "Zieliński");
        assert_eq!(folded(" Nguyễn Văn Đức "), "nguyen van duc");
        assert_eq!(folded("ØÅŁß 👍 Привет"), "oalß 👍 привет");
    }

    #[test]
    fn emoji_are_found_whole() {
        assert_eq!(each_emoji("hi 👋🏽 there ❤️❤️"), vec![3..11, 18..24, 24..30]);
        assert!(each_emoji("1 # © plain ünï").is_empty());
        assert_eq!(each_emoji("👨‍👩‍👧").len(), 1);
    }

    #[test]
    fn initials_come_from_first_and_last_name() {
        assert_eq!(initials("Maya de Vries"), "MV");
        assert_eq!(initials("Tom"), "T");
        assert_eq!(initials("+31 6 1234"), "");
        assert_eq!(initials("🏔 Climbing club"), "CC");
    }

    #[test]
    fn masked_text_keeps_its_shape_not_its_content() {
        assert_eq!(mask("see you"), "••• •••");
        assert_eq!(mask(&"x".repeat(50)).chars().count(), 24);
    }
}
