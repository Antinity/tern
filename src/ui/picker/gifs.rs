//! The GIFs of the picker: what is popular or was searched for, moving for as long as it is seen.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, AppContext, ClickEvent, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, InteractiveElement,
    IntoElement, ObjectFit, ParentElement, Render, Role, ScrollHandle, SharedString, StatefulInteractiveElement, Styled, StyledImage,
    Subscription, Task, Window, div, img, point, prelude::FluentBuilder, px,
};
use gpui_component::input::{Enter, InputEvent, InputState, MoveDown, MoveLeft, MoveRight, MoveUp};

use super::{CELL, COLUMNS, Picked};
use crate::gifs::{self, Found, Gif, Source, Trouble};
use crate::hub::ActiveHub;
use crate::settings::{ActiveSettings, change};
use crate::theme::ActiveLook;
use crate::ui::kit::*;
use crate::video::Reel;
use crate::wa::demo;

/// The grid is as wide as the one of the emoji.
const WIDTH: f32 = COLUMNS as f32 * CELL;
const GAP: f32 = 6.;
/// A pause in typing after which it is searched for.
const TYPED: Duration = Duration::from_millis(450);
const TICK: Duration = Duration::from_millis(33);
/// More are asked for when this much is left below what is seen.
const AHEAD: f32 = 240.;
/// How many films are fetched at a time.
const AT_ONCE: usize = 4;
/// Films this far out of sight are still there, so that a small scroll back does not have to wait for them.
const NEAR: f32 = 160.;

/// Where a GIF stands in the grid.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Place {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

/// Puts them in two columns, each in the one that is shorter so far. They keep their shape, unless that
/// would leave them too flat or too tall to be anything.
fn places(shapes: impl IntoIterator<Item = (u32, u32)>) -> Vec<Place> {
    let w = (WIDTH - GAP) / 2.;
    let mut ends = [0f32; 2];
    let place = |(width, height): (u32, u32)| {
        let h = (w * height as f32 / width.max(1) as f32).clamp(w * 0.5, w * 1.5).round();
        let column = usize::from(ends[1] < ends[0]);
        let place = Place { x: column as f32 * (w + GAP), y: ends[column], w, h };
        ends[column] += h + GAP;
        place
    };
    shapes.into_iter().map(place).collect()
}

fn height(places: &[Place]) -> f32 {
    places.iter().map(|p| p.y + p.h).fold(0., f32::max)
}

/// The ones between these two heights.
fn between(places: &[Place], top: f32, bottom: f32) -> Vec<usize> {
    (0..places.len()).filter(|&i| places[i].y < bottom && places[i].y + places[i].h > top).collect()
}

#[derive(Clone, Copy)]
enum Way {
    Up,
    Down,
    Aside,
}

/// The nearest one that way, or the same where there is none.
fn beside(places: &[Place], at: usize, way: Way) -> usize {
    let Some(here) = places.get(at) else { return 0 };
    let middle = |p: &Place| p.y + p.h / 2.;
    let mut there = (0..places.len()).filter(|&i| match way {
        Way::Up => places[i].x == here.x && places[i].y < here.y,
        Way::Down => places[i].x == here.x && places[i].y > here.y,
        Way::Aside => places[i].x != here.x,
    });
    match way {
        Way::Up => there.next_back(),
        Way::Down => there.next(),
        Way::Aside => there.min_by(|&a, &b| (middle(&places[a]) - middle(here)).abs().total_cmp(&(middle(&places[b]) - middle(here)).abs())),
    }
    .unwrap_or(at)
}

enum Clip {
    /// Being fetched or opened.
    Coming { _work: Task<()> },
    Moving { reel: Reel, since: Instant, shown: usize },
    /// Not to be shown here. It can still be sent.
    Dark,
}

/// Who answers for the GIFs, if anybody may be asked.
fn source(cx: &App) -> Option<Source> {
    let key = cx.settings().giphy_key.as_deref().and_then(gifs::key);
    if cx.hub().read(cx).demo {
        return (key.is_some() || !demo::is_keyless()).then_some(Source::Demo);
    }
    key.map(|key| Source::Giphy { key })
}

/// Keeps a key, or forgets the one there was.
pub fn set_key(key: Option<String>, cx: &mut App) {
    change(cx, |s| s.giphy_key = key);
}

pub struct Gifs {
    source: Option<Source>,
    search: Entity<InputState>,
    key: Entity<InputState>,
    found: Vec<Gif>,
    places: Vec<Place>,
    /// Where to go on, if there is more.
    next: Option<usize>,
    /// From where on is asked just now.
    asking: Option<(usize, Task<()>)>,
    trouble: Option<Trouble>,
    /// The one the keyboard is on, or the pointer was last over.
    at: Option<usize>,
    /// Whether the arrows belong to the grid rather than to the search text.
    in_grid: bool,
    clips: HashMap<String, Clip>,
    /// Holds the films in the grid for as long as this is open.
    dir: PathBuf,
    /// The one that is being fetched to be sent.
    sending: Option<(usize, Task<()>)>,
    /// Why the last one could not be sent.
    unsent: Option<SharedString>,
    /// This tab is the one in front.
    front: bool,
    scroll: ScrollHandle,
    _subs: Vec<Subscription>,
    _clock: Task<()>,
}
impl EventEmitter<Picked> for Gifs {}
impl EventEmitter<DismissEvent> for Gifs {}
impl Focusable for Gifs {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        if self.needs_key() { self.key.read(cx).focus_handle(cx) } else { self.search.read(cx).focus_handle(cx) }
    }
}

impl Gifs {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search GIPHY"));
        let known = cx.settings().giphy_key.clone().unwrap_or_default();
        let key = cx.new(|cx| InputState::new(window, cx).placeholder("Paste your key").default_value(known));
        let subs = vec![
            cx.subscribe_in(&search, window, |this, _, e: &InputEvent, _, cx| {
                if matches!(e, InputEvent::Change) {
                    this.in_grid = false;
                    this.ask(0, TYPED, cx);
                }
            }),
            cx.subscribe_in(&key, window, |this, _, e: &InputEvent, window, cx| match e {
                InputEvent::PressEnter { .. } => this.save_key(window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            }),
        ];
        let clock = cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                if this.update_in(cx, |this, window, cx| this.tick(window, cx)).is_err() {
                    break;
                }
            }
        });
        cx.on_release(|this, cx| this.leave(cx)).detach();
        let all = cx.hub().read(cx).root.join("gifs");
        let own = format!("{:08x}", rand::random::<u32>());
        let dir = all.join(&own);
        // What an earlier one could not delete, or left when the computer went off.
        cx.background_spawn(async move {
            for old in std::fs::read_dir(all).into_iter().flatten().flatten().filter(|d| d.file_name() != own.as_str()) {
                let _ = std::fs::remove_dir_all(old.path());
            }
        })
        .detach();
        let mut this = Self {
            source: source(cx),
            search,
            key,
            found: vec![],
            places: vec![],
            next: None,
            asking: None,
            trouble: None,
            at: None,
            in_grid: false,
            clips: HashMap::new(),
            dir,
            sending: None,
            unsent: None,
            front: true,
            scroll: ScrollHandle::new(),
            _subs: subs,
            _clock: clock,
        };
        this.ask(0, Duration::ZERO, cx);
        this
    }

    /// Nothing moves while another tab is in front.
    pub fn show(&mut self, on: bool, cx: &mut Context<Self>) {
        self.front = on;
        cx.notify();
    }

    /// Lets go of the films. One may just be read, and can only be deleted a moment later.
    fn leave(&mut self, cx: &mut App) {
        let clips = std::mem::take(&mut self.clips);
        clips.into_values().for_each(|clip| drop_clip(clip, cx));
        let (dir, clock) = (std::mem::take(&mut self.dir), cx.background_executor().clone());
        cx.background_spawn(async move {
            for _ in 0..20 {
                if !dir.exists() || std::fs::remove_dir_all(&dir).is_ok() {
                    break;
                }
                clock.timer(Duration::from_millis(250)).await;
            }
            // Only goes when it is empty.
            let _ = dir.parent().map(std::fs::remove_dir);
        })
        .detach();
    }

    fn needs_key(&self) -> bool {
        self.source.is_none() || self.trouble == Some(Trouble::Key)
    }

    fn save_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = gifs::key(&self.key.read(cx).value()) else { return };
        set_key(Some(key), cx);
        self.source = source(cx);
        self.trouble = None;
        self.ask(0, Duration::ZERO, cx);
        self.search.read(cx).focus_handle(cx).focus(window, cx);
    }

    // ---- finding ------------------------------------------------------------------------------

    /// Asks for what the search field says after a pause, from the beginning or for more of the same.
    fn ask(&mut self, from: usize, pause: Duration, cx: &mut Context<Self>) {
        let Some(source) = self.source.clone() else { return };
        let words = self.search.read(cx).value().to_string();
        self.trouble = None;
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(pause).await;
            let found = cx.background_spawn(async move { source.find(&words, from) }).await;
            this.update(cx, |this, cx| {
                this.asking = None;
                if from == 0 {
                    // What was found for other words goes, also when nothing takes its place.
                    this.found.clear();
                    (this.at, this.in_grid) = (None, false);
                    this.scroll.set_offset(point(px(0.), px(0.)));
                }
                match found {
                    Ok(found) => this.take(found),
                    Err(trouble) => this.trouble = Some(trouble),
                }
                this.places = places(this.found.iter().map(|g| (g.width, g.height)));
                cx.notify()
            })
            .ok();
        });
        self.asking = Some((from, task));
        cx.notify();
    }

    fn take(&mut self, found: Found) {
        for gif in found.gifs {
            // What is popular moves on between two pages, and the same one may then be on both.
            if !self.found.iter().any(|g| g.id == gif.id) {
                self.found.push(gif);
            }
        }
        self.next = found.next;
    }

    /// The part of the grid that is seen, from its top to its bottom.
    fn view(&self) -> (f32, f32) {
        let top = -f32::from(self.scroll.offset().y);
        (top, top + f32::from(self.scroll.bounds().size.height))
    }

    // ---- playing ------------------------------------------------------------------------------

    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (top, bottom) = self.view();
        let near = if self.front { between(&self.places, top - NEAR, bottom + NEAR) } else { vec![] };
        let gone: Vec<String> = self.clips.keys().filter(|id| !near.iter().any(|&i| self.found[i].id == **id)).cloned().collect();
        for clip in gone.iter().filter_map(|id| self.clips.remove(id)) {
            drop_clip(clip, cx);
        }
        let seen = if self.front { between(&self.places, top, bottom) } else { vec![] };
        let hold = cx.look().still || !awake(window);
        let mut changed = false;
        for &i in &seen {
            let coming = self.clips.values().filter(|c| matches!(c, Clip::Coming { .. })).count();
            match self.clips.get_mut(&self.found[i].id) {
                Some(Clip::Moving { reel, since, shown }) if !hold => {
                    let due = reel.due(since.elapsed().as_secs_f64());
                    changed |= std::mem::replace(shown, due) != due;
                }
                None if coming < AT_ONCE => {
                    // As many pixels as it has on the screen.
                    let wide = (self.places[i].w * window.scale_factor()).ceil() as u32;
                    self.open(i, wide, cx)
                }
                _ => {}
            }
        }
        let far = height(&self.places) - bottom;
        if let Some(next) = self.next.filter(|_| self.front && bottom > top && far < AHEAD && self.asking.is_none() && self.trouble.is_none()) {
            self.ask(next, Duration::ZERO, cx);
        }
        if changed {
            cx.notify();
        }
    }

    fn open(&mut self, i: usize, wide: u32, cx: &mut Context<Self>) {
        let (Some(source), gif, dir) = (self.source.clone(), self.found[i].clone(), self.dir.clone()) else { return };
        let id = gif.id.clone();
        let opened = cx.background_spawn(async move {
            let path = dir.join(format!("{}.mp4", gif.id));
            if !path.exists() {
                let film = source.fetch(&gif.small).map_err(|why| anyhow::anyhow!("{why}"))?;
                std::fs::create_dir_all(&dir)?;
                // It may have been scrolled away and back meanwhile, and nobody must open half a film.
                let part = dir.join(format!("{}-{:x}", gif.id, rand::random::<u32>()));
                std::fs::write(&part, film)?;
                std::fs::rename(part, &path)?;
            }
            Reel::read(&path, wide)
        });
        let task = cx.spawn(async move |this, cx| {
            let opened = opened.await;
            this.update(cx, |this, cx| {
                let clip = opened.map_or(Clip::Dark, |reel| Clip::Moving { reel, since: Instant::now(), shown: 0 });
                this.clips.insert(id, clip);
                cx.notify()
            })
            .ok();
        });
        self.clips.insert(self.found[i].id.clone(), Clip::Coming { _work: task });
    }

    // ---- choosing -----------------------------------------------------------------------------

    fn send(&mut self, i: usize, cx: &mut Context<Self>) {
        let (Some(source), Some(gif), None) = (self.source.clone(), self.found.get(i).cloned(), &self.sending) else { return };
        // Where files are that are about to be sent; there it is deleted once a message has its own.
        let to = cx.hub().read(cx).media_dir().join(format!("gif-{}-{:x}.mp4", gif.id, rand::random::<u32>()));
        let fetched = cx.background_spawn(async move {
            let film = source.fetch(&gif.large).map_err(|why| why.to_string())?;
            std::fs::write(&to, film).map_err(|error| format!("The GIF could not be saved: {error}."))?;
            Ok::<_, String>(to)
        });
        (self.at, self.unsent) = (Some(i), None);
        let task = cx.spawn(async move |this, cx| {
            let fetched = fetched.await;
            let file = fetched.as_ref().ok().cloned();
            let told = this.update(cx, |this, cx| {
                this.sending = None;
                match fetched {
                    Ok(path) => {
                        cx.emit(Picked::Gif(path));
                        cx.emit(DismissEvent)
                    }
                    Err(why) => this.unsent = Some(why.into()),
                }
                cx.notify()
            });
            if let (Err(_), Some(file)) = (told, file) {
                let _ = std::fs::remove_file(file);
            }
        });
        self.sending = Some((i, task));
        cx.notify();
    }

    fn step(&mut self, way: Way, cx: &mut Context<Self>) {
        if self.places.is_empty() {
            return;
        }
        let next = match self.at.filter(|_| self.in_grid) {
            // Above the first one is the search field.
            Some(at) if matches!(way, Way::Up) && beside(&self.places, at, way) == at => {
                (self.at, self.in_grid) = (None, false);
                cx.stop_propagation();
                return cx.notify();
            }
            Some(at) => beside(&self.places, at, way),
            None if matches!(way, Way::Down) => 0,
            None => return,
        };
        (self.at, self.in_grid) = (Some(next), true);
        let (Place { y, h, .. }, (top, bottom)) = (self.places[next], self.view());
        if y < top || y + h > bottom {
            let to = if y < top { y } else { (y + h - (bottom - top)).min(y) };
            self.scroll.set_offset(point(px(0.), px(-to)));
        }
        cx.stop_propagation();
        cx.notify();
    }

    // ---- drawing ------------------------------------------------------------------------------

    fn cell(&self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.look().t.clone();
        let (gif, Place { x, y, w, h }) = (&self.found[i], self.places[i]);
        let image = match self.clips.get(&gif.id) {
            Some(Clip::Moving { reel, shown, .. }) => reel.picture(*shown),
            _ => None,
        };
        let dark = matches!(self.clips.get(&gif.id), Some(Clip::Dark));
        let on = self.at == Some(i);
        let coming = self.sending.as_ref().is_some_and(|(at, _)| *at == i);
        div()
            .id(("gif", i))
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(w))
            .h(px(h))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .bg(t.text.opacity(0.08))
            .cursor_pointer()
            .role(Role::Button)
            .aria_label(gif.title.clone())
            .aria_selected(on)
            .when_some(image, |el, image| el.child(img(image).absolute().inset_0().size_full().rounded(px(8.)).object_fit(ObjectFit::Cover)))
            .when(dark, |el| el.child(icon("gif", 24., t.text3)))
            .when(on, |el| el.child(div().absolute().inset_0().rounded(px(8.)).border_2().border_color(t.accent)))
            .when(coming, |el| {
                let white = gpui::white();
                el.child(div().relative().size(px(40.)).flex().items_center().justify_center().rounded(px(20.)).bg(gpui::black().opacity(0.55)).child(spinner(20., white, cx)))
            })
            .active(|s| s.opacity(0.7))
            .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                let at = if *over { Some(i) } else { this.at.filter(|at| *at != i || this.in_grid) };
                if this.at != at {
                    this.at = at;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.send(i, cx)))
            .into_any_element()
    }

    fn grid(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(trouble) = self.trouble.filter(|_| self.found.is_empty()) {
            return empty("warning-circle", "No GIFs this time", trouble.to_string(), cx)
                .child(div().mt(px(8.)).child(button("again", "Try again").small().on_click(cx.listener(|this, _, _, cx| this.ask(0, Duration::ZERO, cx)))))
                .into_any_element();
        }
        if self.found.is_empty() {
            return match &self.asking {
                Some(_) => row().size_full().justify_center().child(spinner(24., cx.look().t.text3, cx)).into_any_element(),
                None => empty("gif", "No GIFs found", "Try a simpler word, or one in English.", cx).into_any_element(),
            };
        }
        let (top, bottom) = self.view();
        // A little more than is seen, so that nothing is missing at the edges while it scrolls.
        let near = between(&self.places, top - NEAR, bottom.max(top + 400.) + NEAR);
        let cells: Vec<_> = near.into_iter().map(|i| self.cell(i, cx)).collect();
        div()
            .id("gif-grid")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .child(div().relative().flex_none().w(px(WIDTH)).h(px(height(&self.places))).children(cells))
            .into_any_element()
    }

    /// Before there is a key, or when GIPHY does not accept the one there is.
    fn ask_for_key(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.look().t.clone();
        let refused = self.trouble.map(|trouble| trouble.to_string());
        let bad = refused.is_some();
        let text = refused.unwrap_or_else(|| {
            "GIFs come from GIPHY, which wants a key that everybody gets for free. Until yours is here, Tern sends nothing there.".into()
        });
        let ready = gifs::key(&self.key.read(cx).value()).is_some();
        col()
            .flex_1()
            .justify_center()
            .items_center()
            .gap(px(12.))
            .px(px(24.))
            .child(icon("gif", 34., t.text3))
            .child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).child("GIFs need a key"))
            .child(hint(text, cx).max_w(px(270.)).text_center().when(bad, |el| el.text_color(t.danger)))
            .child(button("get-key", "Get a key").icon("arrow-square-out").on_click(|_, _, cx| cx.open_url(gifs::KEYS)))
            .child(
                row()
                    .w_full()
                    .mt(px(4.))
                    .gap(px(8.))
                    .child(grow().child(field(&self.key, Some("key"), cx)))
                    .child(button("save-key", "Save").primary().disabled(!ready).on_click(cx.listener(|this, _, window, cx| this.save_key(window, cx)))),
            )
            .into_any_element()
    }

    fn footer(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.look().t.clone();
        // What is there stays where only more of it could not be had.
        let short = self.trouble.filter(|_| !self.found.is_empty());
        let (text, ink) = match (&self.unsent, short, self.at.and_then(|at| self.found.get(at))) {
            (Some(why), ..) => (why.clone(), t.danger),
            (_, Some(trouble), _) => (trouble.brief().into(), t.danger),
            (.., Some(gif)) => (gif.title.clone().into(), t.text2),
            _ => (SharedString::default(), t.text2),
        };
        row()
            .flex_none()
            .h(px(44.))
            .px(px(12.))
            .gap(px(12.))
            .border_t_1()
            .border_color(t.line)
            .text_size(px(12.))
            .child(grow().line_height(px(16.)).line_clamp(2).text_color(ink).child(words(text)))
            .when(short.is_some(), |el| {
                el.child(button("more", "Try again").quiet().small().on_click(cx.listener(|this, _, _, cx| this.ask(this.next.unwrap_or(0), Duration::ZERO, cx))))
            })
            .child(div().flex_none().font_weight(FontWeight::MEDIUM).text_color(t.text2).child("Powered by GIPHY"))
            .into_any_element()
    }
}

/// Films move only in the window one is working in. The driver that takes pictures has none of those.
fn awake(window: &Window) -> bool {
    #[cfg(feature = "shots")]
    if crate::shots::playing() {
        return true;
    }
    window.is_window_active()
}

fn drop_clip(clip: Clip, cx: &mut App) {
    if let Clip::Moving { reel, .. } = clip {
        // One of them may still be on screen until the next frame.
        cx.defer(move |cx| reel.into_pictures().for_each(|image| cx.drop_image(image, None)));
    }
}

impl Render for Gifs {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = col().flex_1().min_h_0();
        if self.needs_key() {
            return root.child(self.ask_for_key(cx)).into_any_element();
        }
        let stale = matches!(self.asking, Some((0, _)));
        root.capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.step(Way::Down, cx)))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.step(Way::Up, cx)))
            .capture_action(cx.listener(|this, _: &MoveRight, _, cx| {
                if this.in_grid {
                    this.step(Way::Aside, cx)
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveLeft, _, cx| {
                if this.in_grid {
                    this.step(Way::Aside, cx)
                }
            }))
            .capture_action(cx.listener(|this, _: &Enter, window, cx| {
                // Enter on a button belongs to that button; without one chosen it searches at once.
                if this.search.read(cx).focus_handle(cx).is_focused(window) {
                    cx.stop_propagation();
                    match this.at.filter(|_| this.in_grid) {
                        Some(at) => this.send(at, cx),
                        None => this.ask(0, Duration::ZERO, cx),
                    }
                }
            }))
            .child(div().flex_none().px(px(10.)).pt(px(10.)).pb(px(8.)).child(field(&self.search, Some("magnifying-glass"), cx)))
            .child(div().flex_1().min_h_0().mx(px(10.)).when(stale, |el| el.opacity(0.5)).child(self.grid(cx)))
            .child(self.footer(cx))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gifs_fill_the_shorter_column_and_keep_their_shape() {
        let all = places([(200, 200), (200, 100), (200, 100), (100, 900), (900, 100)]);
        let w = (WIDTH - GAP) / 2.;
        let columns: Vec<usize> = all.iter().map(|p| usize::from(p.x > 0.)).collect();
        assert_eq!(columns, [0, 1, 1, 0, 1]);
        assert_eq!((all[0].h, all[1].h), (w, (w / 2.).round()));
        assert_eq!((all[3].h, all[4].h), ((w * 1.5).round(), (w * 0.5).round()), "neither a thread nor a tower");
        for (i, a) in all.iter().enumerate() {
            assert!(a.x + a.w <= WIDTH);
            for b in &all[..i] {
                assert!(a.x != b.x || a.y >= b.y + b.h + GAP, "{a:?} on {b:?}");
            }
        }
        assert_eq!(height(&all), all.iter().map(|p| p.y + p.h).fold(0., f32::max));
        assert!(places([(0, 0)])[0].h > 0. && height(&[]) == 0.);
    }

    #[test]
    fn only_what_is_in_sight_counts_as_seen() {
        let all = places([(200, 200); 8]);
        let step = all[2].y;
        assert_eq!(between(&all, 0., step), [0, 1]);
        assert_eq!(between(&all, step - GAP + 1., step + 1.), [2, 3]);
        assert_eq!(between(&all, step + 1., step * 2. + 1.), [2, 3, 4, 5]);
        assert!(between(&all, 1e6, 2e6).is_empty());
    }

    #[test]
    fn arrows_go_to_the_nearest_one() {
        // Left column: 0, 3. Right column: 1, 2, 4.
        let all = places([(200, 200), (200, 100), (200, 100), (200, 200), (200, 100)]);
        assert_eq!((beside(&all, 0, Way::Down), beside(&all, 3, Way::Up)), (3, 0));
        assert_eq!((beside(&all, 1, Way::Down), beside(&all, 2, Way::Down)), (2, 4));
        assert_eq!((beside(&all, 1, Way::Aside), beside(&all, 4, Way::Aside)), (0, 3));
        assert_eq!((beside(&all, 0, Way::Up), beside(&all, 3, Way::Down), beside(&all, 4, Way::Down)), (0, 3, 4), "nothing there: stay");
        assert_eq!((beside(&[], 3, Way::Down), beside(&places([(1, 1)]), 0, Way::Aside)), (0, 0));
    }
}
