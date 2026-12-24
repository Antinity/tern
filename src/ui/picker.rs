//! Emoji, stickers and GIFs.

mod gifs;

use std::ops::Range;
use std::path::PathBuf;

use emojis::{Emoji, Group, SkinTone};
use gpui::{
    AnyElement, App, AppContext, Bounds, ClickEvent, Context, DismissEvent, Div, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement, IntoElement, ObjectFit, ParentElement, PathPromptOptions, Pixels, Render, Role, ScrollStrategy, Stateful,
    StatefulInteractiveElement, Styled, StyledImage, Subscription, UniformListScrollHandle, Window, div, img,
    prelude::FluentBuilder, px, uniform_list,
};
use gpui_component::input::{Enter, InputEvent, InputState, MoveDown, MoveLeft, MoveRight, MoveUp};

use self::gifs::Gifs;
pub use self::gifs::set_key;
use super::nav;
use crate::hub::ActiveHub;
use crate::settings::{ActiveSettings, change};
use crate::theme::ActiveLook;
use crate::ui::kit::*;

/// How high one is: less in a low window, so that it fits between the window buttons and the message field.
fn height(window: &Window) -> Pixels {
    (window.viewport_size().height - px(BAR + FOOT + 16.)).min(px(412.))
}

/// Opens one beside `at`. Standing above it, it still ends below the window buttons, which are above everything.
pub fn open(picker: Entity<Picker>, mut at: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
    if !nav::hangs(at, window) {
        at.origin.y = at.origin.y.max(px(BAR + 6.) + height(window));
    }
    nav::popover(picker, at, window, cx)
}

#[derive(Clone, Debug, PartialEq)]
pub enum Picked {
    Emoji(String),
    /// Path of a sticker on this computer.
    Sticker(String),
    /// A film that was fetched to be sent.
    Gif(PathBuf),
}

const COLUMNS: usize = 9;
const CELL: f32 = 36.;
/// How many recently used emoji are remembered: three full rows.
const RECENT: usize = 27;

// ---- emoji ------------------------------------------------------------------------------------

/// Puts an emoji at the front of the recently used ones.
pub fn remember(emoji: &str, cx: &mut App) {
    let emoji = emoji.to_owned();
    // The caller may be in the middle of an update; changing settings redraws every window.
    cx.defer(move |cx| {
        change(cx, |s| {
            s.recent_emoji.retain(|e| *e != emoji);
            s.recent_emoji.insert(0, emoji);
            s.recent_emoji.truncate(RECENT);
        })
    });
}

/// The emoji in the preferred skin tone, when it comes in tones.
pub fn toned(emoji: &'static Emoji, tone: u8) -> &'static str {
    let tone = match tone {
        1 => SkinTone::Light,
        2 => SkinTone::MediumLight,
        3 => SkinTone::Medium,
        4 => SkinTone::MediumDark,
        5 => SkinTone::Dark,
        _ => SkinTone::Default,
    };
    emoji.with_skin_tone(tone).unwrap_or(emoji).as_str()
}

/// Emoji whose name or shortcode matches, best matches first.
pub fn search(query: &str, limit: usize) -> Vec<&'static Emoji> {
    let query = query.trim().to_lowercase().replace(['_', '-'], " ");
    if query.is_empty() {
        return vec![];
    }
    let rank = |text: &str| -> Option<u8> {
        let text = text.to_lowercase().replace(['_', '-'], " ");
        match () {
            _ if text == query => Some(0),
            _ if text.starts_with(&query) => Some(1),
            _ if text.split(' ').any(|w| w.starts_with(&query)) => Some(2),
            _ if query.chars().count() > 2 && text.contains(&query) => Some(3),
            _ => None,
        }
    };
    let mut hits: Vec<_> = emojis::iter()
        .filter(|e| drawable(e))
        .filter_map(|e| e.shortcodes().chain([e.name()]).filter_map(rank).min().map(|r| (r, e)))
        .collect();
    hits.sort_by_key(|h| h.0);
    hits.truncate(limit);
    hits.into_iter().map(|h| h.1).collect()
}

// ---- the grid ---------------------------------------------------------------------------------

/// Headings are as high as a row of emoji, so that the whole grid can be one uniform list.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Line {
    Heading(usize),
    Cells(Range<usize>),
}

/// Lays sections of these sizes out in rows; cells are numbered through all sections.
fn lines(sizes: &[usize], headings: bool) -> Vec<Line> {
    let mut out = vec![];
    let mut at = 0;
    for (section, &size) in sizes.iter().enumerate().filter(|(_, n)| **n > 0) {
        if headings {
            out.push(Line::Heading(section));
        }
        let end = at + size;
        while at < end {
            let to = (at + COLUMNS).min(end);
            out.push(Line::Cells(at..to));
            at = to;
        }
    }
    out
}

fn line_of(lines: &[Line], cell: usize) -> Option<usize> {
    lines.iter().position(|l| matches!(l, Line::Cells(r) if r.contains(&cell)))
}

/// The cell `by` rows further down (or up), in the same column where that row is long enough.
fn down(lines: &[Line], cell: usize, by: isize) -> usize {
    let Some(at) = line_of(lines, cell) else { return 0 };
    let Line::Cells(here) = &lines[at] else { return cell };
    let column = cell - here.start;
    let mut rows = lines.iter().filter_map(|l| if let Line::Cells(r) = l { Some(r) } else { None });
    let nth = lines[..at].iter().filter(|l| matches!(l, Line::Cells(_))).count();
    match nth.checked_add_signed(by).and_then(|n| rows.nth(n)) {
        Some(r) => (r.start + column).min(r.end - 1),
        None => cell,
    }
}

struct Section {
    name: &'static str,
    icon: &'static str,
}
const SECTIONS: [Section; 9] = [
    Section { name: "Recently used", icon: "clock" },
    Section { name: "Smileys and people", icon: "smiley" },
    Section { name: "Animals and nature", icon: "leaf" },
    Section { name: "Food and drink", icon: "coffee" },
    Section { name: "Activities", icon: "soccer-ball" },
    Section { name: "Travel and places", icon: "airplane-tilt" },
    Section { name: "Objects", icon: "lightbulb" },
    Section { name: "Symbols", icon: "hash" },
    Section { name: "Flags", icon: "flag" },
];

/// Whether the chosen set or the built-in one has it.
fn drawable(emoji: &Emoji) -> bool {
    crate::emoji::can_draw(emoji.as_str())
}

fn groups(section: usize) -> &'static [Group] {
    match section {
        1 => &[Group::SmileysAndEmotion, Group::PeopleAndBody],
        2 => &[Group::AnimalsAndNature],
        3 => &[Group::FoodAndDrink],
        4 => &[Group::Activities],
        5 => &[Group::TravelAndPlaces],
        6 => &[Group::Objects],
        7 => &[Group::Symbols],
        8 => &[Group::Flags],
        _ => &[],
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Emoji,
    Stickers,
    Gifs,
}
const TABS: [(Tab, &str); 3] = [(Tab::Emoji, "Emoji"), (Tab::Stickers, "Stickers"), (Tab::Gifs, "GIFs")];

pub struct Picker {
    search: Entity<InputState>,
    stickers: bool,
    tab: Tab,
    cells: Vec<&'static Emoji>,
    sizes: Vec<usize>,
    lines: Vec<Line>,
    /// The cell the keyboard is on, or the pointer was last over.
    at: Option<usize>,
    /// Whether left and right belong to the grid rather than to the search text.
    in_grid: bool,
    tones: bool,
    paths: Vec<String>,
    /// There once that tab has been looked at.
    gifs: Option<Entity<Gifs>>,
    scroll: UniformListScrollHandle,
    _sub: Subscription,
}
impl EventEmitter<DismissEvent> for Picker {}
impl EventEmitter<Picked> for Picker {}
impl Focusable for Picker {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.search.read(cx).focus_handle(cx)
    }
}

impl Picker {
    /// `stickers` adds the tabs of stickers and GIFs; without them this only picks an emoji and closes.
    pub fn new(stickers: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search emoji"));
        let sub = cx.subscribe_in(&search, window, |this, _, e: &InputEvent, _, cx| {
            if matches!(e, InputEvent::Change) {
                this.fill(cx);
                this.scroll.scroll_to_item(0, ScrollStrategy::Top);
                cx.notify();
            }
        });
        let mut this = Self {
            search,
            stickers,
            tab: Tab::Emoji,
            cells: vec![],
            sizes: vec![],
            lines: vec![],
            at: None,
            in_grid: false,
            tones: false,
            paths: vec![],
            gifs: None,
            scroll: UniformListScrollHandle::new(),
            _sub: sub,
        };
        this.fill(cx);
        if stickers {
            this.load_stickers(cx);
        }
        this
    }

    fn turn_to(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        self.tab = tab;
        if let Some(gifs) = &self.gifs {
            gifs.update(cx, |g, cx| g.show(tab == Tab::Gifs, cx));
        }
        match tab {
            Tab::Emoji => self.search.read(cx).focus_handle(cx).focus(window, cx),
            Tab::Stickers => {}
            Tab::Gifs => {
                let gifs = self.gifs.get_or_insert_with(|| {
                    let gifs = cx.new(|cx| Gifs::new(window, cx));
                    cx.subscribe(&gifs, |_, _, picked: &Picked, cx| cx.emit(picked.clone())).detach();
                    cx.subscribe(&gifs, |_, _, _: &DismissEvent, cx| cx.emit(DismissEvent)).detach();
                    gifs
                });
                gifs.read(cx).focus_handle(cx).focus(window, cx);
            }
        }
        cx.notify();
    }

    fn load_stickers(&mut self, cx: &mut Context<Self>) {
        self.paths = cx.hub().read(cx).store.stickers().unwrap_or_default();
    }

    fn fill(&mut self, cx: &mut Context<Self>) {
        let query = self.search.read(cx).value();
        self.in_grid = false;
        if query.trim().is_empty() {
            let recent: Vec<_> = cx.settings().recent_emoji.iter().filter_map(|e| emojis::get(e)).collect();
            self.sizes = vec![recent.len()];
            self.cells = recent;
            for section in 1..SECTIONS.len() {
                let before = self.cells.len();
                self.cells.extend(groups(section).iter().flat_map(|g| g.emojis()).filter(|e| drawable(e)));
                self.sizes.push(self.cells.len() - before);
            }
            self.lines = lines(&self.sizes, true);
            self.at = None;
        } else {
            self.cells = search(&query, 20 * COLUMNS);
            self.sizes = vec![self.cells.len()];
            self.lines = lines(&self.sizes, false);
            self.at = (!self.cells.is_empty()).then_some(0);
        }
    }

    /// What a cell shows. Recently used ones keep the tone they were used in.
    fn glyph(&self, cell: usize, tone: u8) -> Option<&'static str> {
        let emoji = *self.cells.get(cell)?;
        Some(if emoji.skin_tone().is_some_and(|t| t != SkinTone::Default) { emoji.as_str() } else { toned(emoji, tone) })
    }

    fn pick(&mut self, cell: usize, cx: &mut Context<Self>) {
        let Some(glyph) = self.glyph(cell, cx.settings().skin_tone) else { return };
        remember(glyph, cx);
        cx.emit(Picked::Emoji(glyph.to_owned()));
        if !self.stickers {
            cx.emit(DismissEvent);
        }
    }

    fn step(&mut self, to: impl FnOnce(&Self, usize) -> usize, cx: &mut Context<Self>) {
        if self.tab != Tab::Emoji || self.cells.is_empty() {
            return;
        }
        let next = match self.at.filter(|_| self.in_grid || self.sizes.len() == 1) {
            Some(at) => to(self, at),
            None => 0,
        };
        self.in_grid = true;
        self.at = Some(next.min(self.cells.len() - 1));
        if let Some(line) = self.at.and_then(|at| line_of(&self.lines, at)) {
            self.scroll.scroll_to_item(line, ScrollStrategy::Center);
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// The section at the top of the view, for the tab that lights up.
    fn section_in_view(&self) -> usize {
        let y = -f32::from(self.scroll.0.borrow().base_handle.offset().y);
        let top = ((y + CELL / 2.) / CELL).max(0.) as usize;
        self.lines
            .iter()
            .take(top + 1)
            .rev()
            .find_map(|l| if let Line::Heading(s) = l { Some(*s) } else { None })
            .unwrap_or(0)
    }

    fn add_sticker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: true, prompt: None });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else { return };
            this.update_in(cx, |this, window, cx| {
                let (good, bad): (Vec<_>, Vec<_>) = paths.into_iter().partition(|p| is_sticker(p));
                let store = cx.hub().read(cx).store.clone();
                for path in &good {
                    if let Err(error) = store.use_sticker(&path.to_string_lossy()) {
                        nav::toast(nav::Toast::error(format!("The sticker could not be saved: {error}")), window, cx);
                    }
                }
                if !bad.is_empty() {
                    nav::toast(nav::Toast::error("Stickers are WebP, PNG, JPEG or GIF pictures"), window, cx);
                }
                this.load_stickers(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn cell(&self, cell: usize, tone: u8, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = &cx.look().t;
        let (hover, ring) = (t.hover, t.accent);
        let name = self.cells.get(cell).map_or("", |e| e.name());
        div()
            .id(("emoji", cell))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(CELL))
            .rounded(px(8.))
            .cursor_pointer()
            .role(Role::Button)
            .aria_label(name)
            .when(self.at == Some(cell), |el| el.bg(t.selected))
            .when(self.at == Some(cell) && self.in_grid, |el| el.border_1().border_color(ring))
            .hover(move |s| s.bg(hover))
            .active(|s| s.opacity(0.6))
            .children(self.glyph(cell, tone).map(|g| emoji(g, 26.)))
            .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                if *over && this.at != Some(cell) {
                    this.at = Some(cell);
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.pick(cell, cx)))
    }

    fn emoji_grid(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.cells.is_empty() {
            return empty("smiley", "No emoji found", "Try a simpler word, like \"happy\" or \"cat\".", cx).into_any_element();
        }
        uniform_list(
            "emoji-grid",
            self.lines.len(),
            cx.processor(|this, range: Range<usize>, _, cx| {
                let tone = cx.settings().skin_tone;
                range
                    .map(|i| match this.lines.get(i).cloned() {
                        Some(Line::Heading(s)) => {
                            row().h(px(CELL)).px(px(8.)).pt(px(8.)).child(heading(SECTIONS[s].name, cx)).into_any_element()
                        }
                        Some(Line::Cells(cells)) => {
                            row().h(px(CELL)).children(cells.map(|c| this.cell(c, tone, cx))).into_any_element()
                        }
                        None => div().h(px(CELL)).into_any_element(),
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full()
        .into_any_element()
    }

    fn categories(&self, cx: &mut Context<Self>) -> Div {
        let now = self.section_in_view();
        row().justify_between().children(SECTIONS.iter().enumerate().filter(|(i, _)| self.sizes.get(*i).is_some_and(|n| *n > 0)).map(
            |(i, s)| {
                icon_button(("category", i), s.icon, s.name).size(30., 18.).active(i == now).on_click(cx.listener(
                    move |this, _, _, cx| {
                        if let Some(line) = this.lines.iter().position(|l| *l == Line::Heading(i)) {
                            this.scroll.scroll_to_item_strict(line, ScrollStrategy::Top);
                            cx.notify();
                        }
                    },
                ))
            },
        ))
    }

    fn footer(&self, cx: &mut Context<Self>) -> Div {
        let t = cx.look().t.clone();
        let tone = cx.settings().skin_tone;
        let hand = emojis::get("✋");
        let bar = row().flex_none().h(px(44.)).px(px(12.)).gap(px(8.)).border_t_1().border_color(t.line);
        if self.tones {
            const TONES: [&str; 6] = ["Default", "Light", "Medium light", "Medium", "Medium dark", "Dark"];
            return bar.child(grow().child(hint("Skin tone", cx))).children(TONES.iter().enumerate().map(|(i, name)| {
                let (hover, ring) = (t.hover, t.accent);
                div()
                    .id(("tone", i))
                    .size(px(32.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .cursor_pointer()
                    .tab_index(0)
                    .role(Role::RadioButton)
                    .aria_label(*name)
                    .aria_selected(i as u8 == tone)
                    .when(i as u8 == tone, |el| el.bg(t.selected))
                    .hover(move |s| s.bg(hover))
                    .focus_visible(move |s| s.border_color(ring))
                    .children(hand.map(|h| emoji(toned(h, i as u8), 22.)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.tones = false;
                        cx.defer(move |cx| change(cx, |s| s.skin_tone = i as u8));
                        cx.notify();
                    }))
            }));
        }
        let shown = self.at.and_then(|at| Some((self.glyph(at, tone)?, self.cells.get(at)?.name())));
        bar.child(match shown {
            Some((glyph, name)) => grow().flex().items_center().gap(px(8.)).child(emoji(glyph, 22.)).child(
                grow().overflow_hidden().whitespace_nowrap().text_ellipsis().text_size(px(12.)).text_color(t.text2).child(sentence(name)),
            ),
            None => grow().child(hint("Pick an emoji", cx)),
        })
        .child(
            div()
                .id("tones")
                .size(px(32.))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .rounded(px(8.))
                .border_1()
                .border_color(gpui::transparent_black())
                .cursor_pointer()
                .tab_index(0)
                .role(Role::Button)
                .aria_label("Skin tone")
                .hover({
                    let hover = t.hover;
                    move |s| s.bg(hover)
                })
                .focus_visible(move |s| s.border_color(t.accent))
                .tooltip(tip("Skin tone", None))
                .children(hand.map(|h| emoji(toned(h, tone), 22.)))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.tones = true;
                    cx.notify();
                })),
        )
    }

    fn sticker_grid(&self, cx: &mut Context<Self>) -> Div {
        let t = cx.look().t.clone();
        let add = button("add-sticker", "Add from file").icon("plus").small().on_click(cx.listener(|this, _, window, cx| this.add_sticker(window, cx)));
        let body = if self.paths.is_empty() {
            empty("sticker", "No stickers yet", "Stickers you send or receive appear here. You can also add a picture.", cx).into_any_element()
        } else {
            div()
                .id("stickers")
                .size_full()
                .overflow_y_scroll()
                .child(div().flex().flex_wrap().gap(px(4.)).p(px(12.)).children(self.paths.iter().enumerate().map(|(i, path)| {
                    let (hover, ring, chosen) = (t.hover, t.accent, path.clone());
                    div()
                        .id(("sticker", i))
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(80.))
                        .rounded(px(10.))
                        .border_1()
                        .border_color(gpui::transparent_black())
                        .cursor_pointer()
                        .tab_index(0)
                        .role(Role::Button)
                        .aria_label(format!("Sticker {}", i + 1))
                        .hover(move |s| s.bg(hover))
                        .focus_visible(move |s| s.border_color(ring))
                        .child(img(PathBuf::from(path)).size(px(68.)).object_fit(ObjectFit::Contain))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(Picked::Sticker(chosen.clone()));
                            cx.emit(DismissEvent);
                        }))
                })))
                .into_any_element()
        };
        col()
            .flex_1()
            .min_h_0()
            .child(div().flex_1().min_h_0().child(body))
            .child(row().flex_none().h(px(44.)).px(px(12.)).border_t_1().border_color(t.line).justify_end().child(add))
    }
}

fn is_sticker(path: &std::path::Path) -> bool {
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    ["webp", "png", "jpg", "jpeg", "gif"].contains(&ext.as_str())
}

/// Emoji names are lowercase in the Unicode tables.
fn sentence(name: &str) -> String {
    let mut chars = name.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

impl Render for Picker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.look().clone();
        let searching = !self.search.read(cx).value().trim().is_empty();
        let emoji = self.tab == Tab::Emoji;
        let this = cx.weak_entity();
        surface(&look)
            .w(px(COLUMNS as f32 * CELL + 22.))
            .h(height(window))
            .overflow_hidden()
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.step(|p, at| down(&p.lines, at, 1), cx)))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.step(|p, at| down(&p.lines, at, -1), cx)))
            .capture_action(cx.listener(|this, _: &MoveRight, _, cx| {
                if this.in_grid {
                    this.step(|_, at| at + 1, cx)
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveLeft, _, cx| {
                if this.in_grid {
                    this.step(|_, at| at.saturating_sub(1), cx)
                }
            }))
            .capture_action(cx.listener(|this, _: &Enter, window, cx| {
                // Enter on a button of the picker belongs to that button.
                if this.tab == Tab::Emoji && this.search.read(cx).focus_handle(cx).is_focused(window) {
                    cx.stop_propagation();
                    if let Some(at) = this.at {
                        this.pick(at, cx)
                    }
                }
            }))
            .when(self.stickers, |el| {
                el.child(div().flex_none().px(px(10.)).pt(px(10.)).child(segmented(
                    "picker-tab",
                    TABS.map(|(_, name)| name),
                    TABS.iter().position(|(tab, _)| *tab == self.tab).unwrap_or(0),
                    move |i, window, cx| {
                        this.update(cx, |this, cx| this.turn_to(TABS[i].0, window, cx)).ok();
                    },
                )))
            })
            .map(|el| {
                if let Some(gifs) = self.gifs.clone().filter(|_| self.tab == Tab::Gifs) {
                    return el.child(gifs);
                }
                if !emoji {
                    return el.child(self.sticker_grid(cx));
                }
                el.child(div().flex_none().px(px(10.)).pt(px(10.)).pb(px(6.)).child(field(&self.search, Some("magnifying-glass"), cx)))
                    .when(!searching, |el| el.child(div().flex_none().px(px(10.)).pb(px(4.)).child(self.categories(cx))))
                    .child(div().flex_1().min_h_0().px(px(10.)).child(self.emoji_grid(cx)))
                    .child(self.footer(cx))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_start_on_a_new_row() {
        let l = lines(&[2, 0, 10], true);
        assert_eq!(l, vec![Line::Heading(0), Line::Cells(0..2), Line::Heading(2), Line::Cells(2..11), Line::Cells(11..12)]);
        assert_eq!(lines(&[10], false), vec![Line::Cells(0..9), Line::Cells(9..10)]);
        assert_eq!((line_of(&l, 1), line_of(&l, 11), line_of(&l, 12)), (Some(1), Some(4), None));
    }

    #[test]
    fn arrows_keep_their_column_where_they_can() {
        let l = lines(&[2, 0, 10], true);
        assert_eq!(down(&l, 1, 1), 3);
        assert_eq!(down(&l, 8, -1), 1);
        assert_eq!(down(&l, 8, 1), 11);
        // Nothing further down or up: stay.
        assert_eq!(down(&l, 11, 1), 11);
        assert_eq!(down(&l, 0, -1), 0);
        assert_eq!(down(&[], 5, 1), 0);
    }

    #[test]
    fn the_best_match_comes_first() {
        assert_eq!(search("thumbs up", 5).first().map(|e| e.as_str()), Some("👍"));
        assert_eq!(search("heart", 200).iter().filter(|e| e.as_str() == "❤️").count(), 1);
        assert!(search("  ", 5).is_empty() && search("qqqqq", 5).is_empty());
        assert_eq!(search("cat", 3).len(), 3);
    }

    #[test]
    fn tones_apply_only_where_they_exist() {
        let hand = emojis::get("👋").unwrap();
        assert_eq!(toned(hand, 0), "👋");
        assert_eq!(toned(hand, 5), "👋🏿");
        assert_eq!(toned(emojis::get("🚀").unwrap(), 5), "🚀");
    }
}
