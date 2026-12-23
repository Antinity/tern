//! The window of a call: a banner while somebody calls, then a small card, a pill, or a picture.

use std::time::{Duration, Instant};

use gpui::{
    AnimationExt, AnyElement, App, AppContext, Context, CursorStyle, Div, FocusHandle, FontWeight, Hsla, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, ParentElement, Pixels, Point, Render,
    Role, StatefulInteractiveElement, Styled, StyledImage, Task, Window, canvas, div, img, linear_color_stop,
    linear_gradient, prelude::FluentBuilder, px,
};

use super::desk::{self, Rect, Spot};
use super::menu::{self, Which};
use super::picture::Picture;
use crate::call::Devices;
use crate::hub::ActiveHub;
use crate::model::*;
use crate::platform;
use crate::settings::ActiveSettings;
use crate::theme::{ActiveLook, Look};
use crate::ui::kit::*;
use crate::ui::{glass, nav};
use crate::ui::sidebar::row::line;
use crate::wa::Command;

/// Room around the card for its shadow. The window ends this far outside the card.
const MARGIN: f32 = 16.;
/// The card keeps this distance from the edges of the screen until it is moved.
const AWAY: f32 = 16.;
const GAP: f32 = 8.;
/// Round buttons, as in the composer.
const KEY: f32 = 40.;
/// How long the controls stay over a picture after the pointer stopped.
const AWAKE: Duration = Duration::from_secs(3);
const CHANGE_MS: u64 = 260;
/// Green says "answer" and red says "end" on every phone there is, whatever the colours of the look: next
/// to each other, an accent of rose or the pale red of dark mode would not.
const ANSWER: u32 = 0x1da851;
const END: u32 = 0xe0352f;
const SPOT_KEY: &str = "call-window";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
    Banner { video: bool },
    Card,
    Pill,
    Video,
}

fn shape(call: &Call, small: bool) -> Shape {
    match () {
        _ if super::is_offer(call) => Shape::Banner { video: call.video },
        _ if small => Shape::Pill,
        _ if call.camera || call.peer_camera => Shape::Video,
        _ => Shape::Card,
    }
}

/// A picture of any shape gets about the same room, and is never a ribbon.
fn video_size(ratio: f32) -> (f32, f32) {
    let r = if ratio.is_finite() && ratio > 0. { ratio.clamp(0.6, 1.78) } else { 0.75 };
    let side = 415.7;
    ((side * r.sqrt()).round(), (side / r.sqrt()).round())
}

/// What the pointer is moving.
#[derive(Clone, Copy)]
enum Held {
    Card { from: (i32, i32), card: Rect, moved: bool },
    /// An edge or a corner: -1 is left or top, 1 is right or bottom.
    Edge { from: (i32, i32), card: Rect, x: i32, y: i32 },
    /// My own picture: where in it it was taken, and where its corner is now.
    Mine { grab: Point<Pixels>, at: Point<Pixels> },
}

pub struct CallView {
    call: Call,
    focus: FocusHandle,
    handle: Option<isize>,
    shape: Shape,
    /// Collapsed to a pill.
    small: bool,
    leaving: bool,
    /// Where the card stands: the banner in its corner, everything else where it was put.
    spot: Spot,
    /// The size of the window in interface units, margins included.
    outer: (f32, f32),
    settling: Option<Task<()>>,
    held: Option<Held>,
    menu: Option<Which>,
    pub(super) devices: Option<Devices>,

    /// The size a picture was given by hand.
    free: Option<(f32, f32)>,
    /// The picture fills the card, or is shown whole.
    fill: bool,
    theirs: Picture,
    mine: Picture,
    /// The corner my own picture is in: right, bottom.
    corner: (bool, bool),
    watching: bool,
    awake: bool,
    seen: Instant,
    rest: Option<Task<()>>,

    /// How loud I and they are, falling slower than sound does.
    loud: (f32, f32),
    clock: String,
    /// What the button under the pointer does, said in place of the state: tooltips would cover the other
    /// buttons, for the window is no larger than the card.
    hint: Option<&'static str>,
    ticker: Option<Task<()>>,
}

impl CallView {
    /// `main` is the main window, whose screen the call appears on.
    pub fn new(call: Call, main: Option<isize>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        cx.observe_window_bounds(window, |this, window, cx| {
            crate::ui::zoom::keep(window, cx);
            // On another screen, or at another zoom, the same card has another number of pixels.
            if this.held.is_none() {
                this.fit(window, cx)
            }
        })
        .detach();
        cx.observe_global_in::<crate::settings::SettingsGlobal>(window, |_, window, cx| crate::ui::zoom::keep(window, cx)).detach();
        let area = main.map_or_else(|| desk::area(0, 0), desk::area_of);
        let scale = platform::handle(window).map_or(1., platform::system_scale) * cx.settings().zoom;
        let shape = shape(&call, false);
        let mut this = Self {
            focus,
            handle: platform::handle(window),
            shape,
            small: false,
            leaving: false,
            spot: corner(area, scale, false),
            outer: (0., 0.),
            settling: None,
            held: None,
            menu: None,
            devices: None,
            free: None,
            fill: true,
            theirs: Picture::default(),
            mine: Picture::default(),
            corner: (true, false),
            watching: false,
            awake: true,
            seen: Instant::now(),
            rest: None,
            loud: (0., 0.),
            clock: super::state(&call, super::now_ms()),
            hint: None,
            ticker: None,
            call,
        };
        if !matches!(shape, Shape::Banner { .. }) {
            this.spot = this.kept(area, scale, cx);
        }
        this.outer = this.wanted();
        window.set_window_title(&this.title(cx));
        this.tick(cx);
        this
    }

    fn title(&self, cx: &App) -> String {
        if super::is_offer(&self.call) { "Incoming call".into() } else { format!("Call with {}", super::name(&self.call, cx)) }
    }

    /// Where the card was put the last time; below the header of a maximised window when it never was, so
    /// that it covers neither the window's buttons nor the call buttons.
    fn kept(&self, area: Rect, scale: f32, cx: &App) -> Spot {
        let saved = cx.hub().read(cx).store.get(SPOT_KEY);
        saved.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_else(|| corner(area, scale, true))
    }

    /// Whether there is, or will be, something to see.
    pub(super) fn sees(&self) -> bool {
        self.call.camera || self.call.peer_camera
    }

    fn over(&self) -> bool {
        matches!(self.call.phase, CallPhase::Ended(_))
    }

    // ---- what happens -------------------------------------------------------------------------

    /// The hub has news about the call.
    pub fn follow(&mut self, call: Call, window: &mut Window, cx: &mut Context<Self>) {
        self.leaving = false;
        if call.id != self.call.id {
            (self.small, self.free, self.menu) = (false, None, None);
        }
        // A banner that was not answered says why it goes, and does not turn into a card for that.
        let missed = matches!(self.shape, Shape::Banner { .. }) && matches!(call.phase, CallPhase::Ended(_));
        let next = if missed { self.shape } else { shape(&call, self.small) };
        let was = std::mem::replace(&mut self.shape, next);
        if was != next {
            self.hint = None;
        }
        self.call = call;
        if self.over() {
            self.menu = None;
        }
        let banner = |s: Shape| matches!(s, Shape::Banner { .. });
        if banner(was) && !banner(next) {
            self.menu = None;
            let area = desk::area(self.spot.x, self.spot.y);
            self.spot = self.kept(area, window.scale_factor(), cx);
        }
        self.clock = super::state(&self.call, super::now_ms());
        self.wake(cx);
        self.tick(cx);
        window.set_window_title(&self.title(cx));
        self.fit(window, cx);
        cx.notify();
    }

    /// Starts to go away; the answer is how long that takes.
    pub fn leave(&mut self, cx: &mut Context<Self>) -> Duration {
        self.leaving = true;
        self.menu = None;
        cx.notify();
        cx.look().duration(CHANGE_MS)
    }

    pub fn raise(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.small {
            self.fold(false, window, cx);
        }
        self.wake(cx);
        if !super::off_screen() {
            window.activate_window();
        }
        self.focus.focus(window, cx);
    }

    fn send(&self, command: Command, cx: &App) {
        cx.hub().read(cx).send(command);
    }
    fn answer(&mut self, video: bool, cx: &mut Context<Self>) {
        self.send(Command::AnswerCall { id: self.call.id.clone(), video }, cx);
    }
    fn decline(&mut self, cx: &mut Context<Self>) {
        self.send(Command::RejectCall(self.call.id.clone()), cx);
    }
    /// Declines and says something instead, or opens the chat to write it.
    pub(super) fn answer_with(&mut self, text: Option<&'static str>, _: &mut Window, cx: &mut Context<Self>) {
        self.decline(cx);
        match text {
            Some(text) => {
                let chat = self.call.chat.clone();
                cx.hub().update(cx, |h, cx| h.send_text(&chat, text.to_owned(), None, vec![], cx));
            }
            None => self.open_chat(cx),
        }
    }
    fn open_chat(&self, cx: &mut Context<Self>) {
        let chat = self.call.chat.clone();
        super::in_main(cx, move |window, cx| nav::open_chat(chat, window, cx));
    }

    fn toggle_menu(&mut self, which: Which, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = if self.menu == Some(which) { None } else { Some(which) };
        if self.menu == Some(Which::Devices) {
            let list = cx.background_spawn(async { crate::call::devices() });
            cx.spawn_in(window, async move |this, cx| {
                let list = list.await;
                this.update_in(cx, |this, window, cx| {
                    this.devices = Some(list);
                    this.fit(window, cx);
                    cx.notify()
                })
                .ok();
            })
            .detach();
        }
        self.fit(window, cx);
        cx.notify();
    }

    fn fold(&mut self, small: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.small = small;
        (self.menu, self.hint) = (None, None);
        self.shape = shape(&self.call, small);
        self.fit(window, cx);
        cx.notify();
    }

    fn key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.wake(cx);
        let own = self.focus.is_focused(window);
        match (e.keystroke.key.as_str(), super::is_offer(&self.call)) {
            ("escape", _) if self.menu.is_some() => {
                self.menu = None;
                self.focus.focus(window, cx);
                self.fit(window, cx);
                cx.notify()
            }
            // A button that has the keyboard is pressed by Enter itself.
            ("enter", true) if own => self.answer(self.call.video, cx),
            ("escape", true) if own => self.decline(cx),
            ("tab", _) if e.keystroke.modifiers.shift => window.focus_prev(cx),
            ("tab", _) => window.focus_next(cx),
            _ => return,
        }
        cx.stop_propagation()
    }

    // ---- size and place -------------------------------------------------------------------------

    fn card(&self) -> (f32, f32) {
        match self.shape {
            Shape::Banner { video } => (if video { 448. } else { 392. }, 92.),
            Shape::Card => (320., 132.),
            Shape::Pill => (204., 48.),
            Shape::Video => self.free.unwrap_or_else(|| video_size(self.theirs.shape)),
        }
    }

    /// The menu beside the card; over a picture it is inside.
    fn beside(&self) -> f32 {
        match self.menu {
            Some(which) if self.shape != Shape::Video => menu::height(which, self.devices.as_ref(), self.sees()) + GAP,
            _ => 0.,
        }
    }

    fn wanted(&self) -> (f32, f32) {
        let (w, h) = self.card();
        (w + 2. * MARGIN, h + self.beside() + 2. * MARGIN)
    }

    /// Where the window goes, in the pixels of the desktop.
    pub fn place(&self, window: &Window) -> Rect {
        let s = window.scale_factor();
        let real = |v: f32| (v * s).round() as i32;
        let (w, h) = self.card();
        let card = self.spot.card((real(w), real(h)), desk::area(self.spot.x, self.spot.y));
        let (ow, oh) = (real(self.outer.0), real(self.outer.1));
        let m = real(MARGIN);
        Rect {
            x: if self.spot.right { card.x + card.w + m - ow } else { card.x - m },
            y: if self.spot.bottom { card.y + card.h + m - oh } else { card.y - m },
            w: ow,
            h: oh,
        }
    }

    /// Makes the window as large as what it shows. While the card changes its size the window has room for
    /// both the old and the new one.
    fn fit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (want, now) = (self.wanted(), self.outer);
        self.outer = (want.0.max(now.0), want.1.max(now.1));
        self.put(window, cx);
        self.settling = None;
        if self.outer != want {
            let wait = cx.look().duration(CHANGE_MS) + Duration::from_millis(60);
            self.settling = Some(cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(wait).await;
                this.update_in(cx, |this, window, cx| {
                    this.outer = this.wanted();
                    this.put(window, cx);
                    cx.notify()
                })
                .ok();
            }));
        }
    }

    /// After this update: Windows answers by calling back into the app.
    fn put(&self, window: &Window, cx: &App) {
        if let Some(handle) = self.handle {
            let place = self.place(window);
            cx.spawn(async move |_| desk::put(handle, place)).detach();
        }
    }

    fn grab(&mut self, e: &MouseDownEvent, edge: Option<(i32, i32)>, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            self.fit(window, cx);
            cx.notify();
        }
        if matches!(self.shape, Shape::Banner { .. }) {
            return;
        }
        if e.click_count == 2 && edge.is_none() {
            match self.shape {
                Shape::Video => self.fill = !self.fill,
                _ => return self.fold(!self.small, window, cx),
            }
            return cx.notify();
        }
        let s = window.scale_factor();
        let (w, h) = self.card();
        let card = self.spot.card(((w * s).round() as i32, (h * s).round() as i32), desk::area(self.spot.x, self.spot.y));
        let from = desk::pointer();
        self.held = Some(match edge {
            Some((x, y)) => Held::Edge { from, card, x, y },
            None => Held::Card { from, card, moved: false },
        });
        cx.notify()
    }

    fn drag(&mut self, e: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.wake(cx);
        // The button was released where nobody could say so, over a menu of Windows for one.
        if self.held.is_some() && e.pressed_button.is_none() {
            return self.let_go(window, cx);
        }
        let now = desk::pointer();
        match &mut self.held {
            None => return,
            Some(Held::Card { from, card, moved }) => {
                let by = (now.0 - from.0, now.1 - from.1);
                // A click with an unsteady hand is not a move.
                if !*moved && by.0.abs().max(by.1.abs()) < 4 {
                    return;
                }
                *moved = true;
                let area = desk::area(now.0, now.1);
                let to = Rect { x: card.x + by.0, y: card.y + by.1, ..*card };
                let inside = Spot { x: to.x, y: to.y, right: false, bottom: false }.card((to.w, to.h), area);
                self.spot = Spot::of(inside, area);
            }
            Some(Held::Edge { from, card, x, y }) => {
                let s = window.scale_factor();
                let area = desk::area(card.x + card.w / 2, card.y + card.h / 2);
                let least = (LEAST * s) as i32;
                let along = |by: i32, side: i32, len: i32, most: i32| (len + by * side).clamp(least.min(most), most);
                let w = along(now.0 - from.0, *x, card.w, area.w * 3 / 4);
                let h = along(now.1 - from.1, *y, card.h, area.h * 3 / 4);
                // The opposite edge stays.
                let to = Rect { x: card.x + if *x < 0 { card.w - w } else { 0 }, y: card.y + if *y < 0 { card.h - h } else { 0 }, w, h };
                self.free = Some((w as f32 / s, h as f32 / s));
                self.spot = Spot::of(to, area);
                self.outer = self.wanted();
            }
            Some(Held::Mine { grab, at }) => {
                *at = e.position - *grab;
                return cx.notify();
            }
        }
        self.put(window, cx);
        cx.notify()
    }

    fn let_go(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.held.take() {
            Some(Held::Card { moved: true, .. } | Held::Edge { .. }) => {
                if let Ok(json) = serde_json::to_string(&self.spot)
                    && let Err(error) = cx.hub().read(cx).store.set(SPOT_KEY, &json)
                {
                    log::warn!("remembering the place of the call window: {error:#}");
                }
                self.fit(window, cx)
            }
            Some(Held::Mine { at, .. }) => {
                let (w, h) = self.card();
                let (mw, mh) = self.mine_size();
                let middle = (f32::from(at.x) - MARGIN + mw / 2., f32::from(at.y) - MARGIN + mh / 2.);
                self.corner = (middle.0 > w / 2., middle.1 > h / 2.);
            }
            _ => {}
        }
        cx.notify()
    }

    // ---- what moves ------------------------------------------------------------------------------

    /// Shows the controls over a picture, and hides them when nothing happens for a while.
    fn wake(&mut self, cx: &mut Context<Self>) {
        self.seen = Instant::now();
        if !std::mem::replace(&mut self.awake, true) {
            cx.notify();
        }
        if self.rest.is_some() || self.shape != Shape::Video {
            return;
        }
        self.rest = Some(cx.spawn(async move |this, cx| {
            loop {
                let Ok(left) = this.update(cx, |this, _| AWAKE.saturating_sub(this.seen.elapsed())) else { return };
                if left.is_zero() {
                    break;
                }
                cx.background_executor().timer(left).await;
            }
            this.update(cx, |this, cx| {
                this.rest = None;
                this.awake = false;
                cx.notify()
            })
            .ok();
        }));
    }

    /// Follows the clock and how loud it is, for as long as there is something to follow.
    fn tick(&mut self, cx: &mut Context<Self>) {
        let live = matches!(self.call.phase, CallPhase::Active { .. });
        if !live {
            self.ticker = None;
            self.loud = (0., 0.);
        } else if self.ticker.is_none() {
            self.ticker = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_millis(50)).await;
                    let going = this.update(cx, |this, cx| {
                        let (me, them) = crate::call::levels();
                        let fall = |was: f32, is: f32| if is > was { is.min(1.) } else { (was * 0.82).max(is) };
                        let loud = (fall(this.loud.0, me), fall(this.loud.1, them));
                        let clock = super::state(&this.call, super::now_ms());
                        let moved = (loud.0 - this.loud.0).abs().max((loud.1 - this.loud.1).abs()) > 0.01;
                        if moved || clock != this.clock {
                            (this.loud, this.clock) = (loud, clock);
                            cx.notify()
                        }
                    });
                    if going.is_err() {
                        break;
                    }
                }
            }));
        }
    }

    /// Takes the newest pictures. True when there was a new one.
    fn look(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let live = !self.over();
        let theirs = if live && self.call.peer_camera { crate::call::theirs() } else { None };
        let mine = if live && self.call.camera { crate::call::mine() } else { None };
        let wide = self.theirs.shape;
        let mut new = self.theirs.take(theirs, window, cx);
        new |= self.mine.take(mine, window, cx);
        if self.theirs.shape != wide {
            // Turned from upright to lying down: a size chosen by hand turns with it.
            if (self.theirs.shape > 1.) != (wide > 1.) {
                self.free = self.free.map(|(w, h)| (h, w));
            }
            cx.defer_in(window, |this, window, cx| this.fit(window, cx));
        }
        new
    }

    /// Looks for a new picture with every frame of the screen, and paints only when there is one.
    fn watch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.watching || !self.sees() || self.over() {
            return;
        }
        self.watching = true;
        let this = cx.weak_entity();
        window.on_next_frame(move |window, cx| {
            this.update(cx, |this, cx| {
                this.watching = false;
                if this.look(window, cx) {
                    cx.notify()
                }
                this.watch(window, cx)
            })
            .ok();
        });
    }

    // ---- drawing ------------------------------------------------------------------------------------

    /// One of the round buttons.
    fn button(&self, id: &'static str, glyph: &'static str, label: &'static str, fill: Hsla, ink: Hsla) -> IconButton {
        icon_button(id, glyph, label).size(KEY, 20.).round().fill(fill).color(ink)
    }

    /// Says what a button does while the pointer is on it. There is room for tooltips over a picture.
    fn told(&self, label: &'static str, button: IconButton, cx: &mut Context<Self>) -> AnyElement {
        if self.shape == Shape::Video {
            return button.on_bar().into_any_element();
        }
        div()
            .id(label)
            .flex_none()
            .occlude()
            .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                if *over {
                    this.hint = Some(label)
                } else if this.hint == Some(label) {
                    this.hint = None
                }
                cx.notify()
            }))
            .child(button.silent())
            .into_any_element()
    }

    /// The picture of the person, with a ring that beats while it rings and follows their voice later.
    fn person(&self, size: f32, cx: &App) -> AnyElement {
        let look = cx.look();
        let waits = matches!(self.call.phase, CallPhase::Ringing | CallPhase::Calling { rings: true });
        let accent = look.t.accent;
        let round = |grow: f32, strength: f32| {
            let radius = look.avatar_radius(px(size)) + px(grow);
            div().absolute().top(px(-grow)).left(px(-grow)).size(px(size + 2. * grow)).rounded(radius).border_2().border_color(accent.opacity(strength))
        };
        let ring = match (waits, crate::motion::beat(1700, look)) {
            (true, Some(beat)) => round(2., 0.7)
                .with_animation("beat", beat, move |el, t| {
                    let grow = 2. + 8. * (1. - (1. - t) * (1. - t));
                    el.top(px(-grow)).left(px(-grow)).size(px(size + 2. * grow)).rounded(px(size / 2. + grow)).border_color(accent.opacity(0.75 * (1. - t)))
                })
                .into_any_element(),
            (true, None) => round(4., 0.6).into_any_element(),
            _ if self.loud.1 > 0.02 => round(3. + 3. * self.loud.1, 0.35 + 0.65 * self.loud.1).into_any_element(),
            _ => div().into_any_element(),
        };
        let name = super::name(&self.call, cx);
        let face = super::face(&self.call, cx);
        div().relative().flex_none().size(px(size)).child(ring).child(avatar(&self.call.chat, &name, face.as_deref(), size)).into_any_element()
    }

    /// Name over a quieter line, both cut short.
    fn words(&self, ink: Hsla, quiet: Hsla, second: impl IntoElement, cx: &App) -> Div {
        grow()
            .child(
                line(words(super::name(&self.call, cx)))
                    .text_size(px(14.))
                    .line_height(px(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ink),
            )
            .child(row().h(px(18.)).gap(px(5.)).text_size(px(12.)).line_height(px(18.)).text_color(quiet).child(second))
    }

    /// 02:13, Calling, or why it is over; and that nobody can hear them.
    fn progress(&self, quiet: Hsla) -> Div {
        let row = row().min_w_0().gap(px(5.));
        if let Some(hint) = self.hint {
            return row.child(line(hint));
        }
        row.child(line(self.clock.clone()).font_features(digits()))
            .when(self.call.peer_muted && !self.over(), |el| {
                el.child(icon("microphone-slash-fill", 13., quiet)).child(div().flex_none().child("Muted"))
            })
    }

    fn banner(&self, video: bool, cx: &mut Context<Self>) -> Div {
        let t = cx.look().t.clone();
        let group = self.call.chat.ends_with("@g.us");
        let what = match (group, video) {
            (false, false) => "Voice call",
            (false, true) => "Video call",
            (true, false) => "Group voice call",
            (true, true) => "Group video call",
        };
        let what = match self.hint {
            _ if self.over() => self.clock.clone(),
            Some(hint) => hint.to_owned(),
            None => what.to_owned(),
        };
        let white = gpui::white();
        let off = self.over();
        let (green, red) = (gpui::rgb(ANSWER).into(), gpui::rgb(END).into());
        let answer = if video { "Answer without video" } else { "Answer" };
        row()
            .size_full()
            .px(px(GUTTER))
            .gap(px(14.))
            .child(self.person(52., cx))
            .child(self.words(t.text, t.text2, line(what), cx))
            .child(
                row()
                    .flex_none()
                    .gap(px(8.))
                    .child({
                        let button = self
                            .button("say", "chat-circle-dots-fill", "Answer with a message", t.field, t.text2)
                            .disabled(off)
                            .on_click(cx.listener(|this, _, window, cx| this.toggle_menu(Which::Answers, window, cx)));
                        self.told("Answer with a message", button, cx)
                    })
                    .child({
                        let button = self
                            .button("decline", "phone-disconnect-fill", "Decline", red, white)
                            .disabled(off)
                            .on_click(cx.listener(|this, _, _, cx| this.decline(cx)));
                        self.told("Decline", button, cx)
                    })
                    .child({
                        let button = self
                            .button("answer", "phone-fill", answer, green, white)
                            .disabled(off)
                            .on_click(cx.listener(|this, _, _, cx| this.answer(false, cx)));
                        self.told(answer, button, cx)
                    })
                    .when(video, |el| {
                        let button = self
                            .button("answer-video", "video-camera-fill", "Answer with video", green, white)
                            .disabled(off)
                            .on_click(cx.listener(|this, _, _, cx| this.answer(true, cx)));
                        el.child(self.told("Answer with video", button, cx))
                    }),
            )
    }

    fn mute(&self, size: f32, fill: Hsla, ink: Hsla, cx: &mut Context<Self>) -> AnyElement {
        let on = !self.call.muted;
        let (glyph, label) = if on { ("microphone-fill", "Mute") } else { ("microphone-slash-fill", "Unmute") };
        let button = self
            .button("mute", glyph, label, fill, ink)
            .size(size, if size < KEY { 17. } else { 20. })
            .disabled(self.over())
            .on_click(cx.listener(move |this, _, _, cx| {
                this.hint = None;
                this.send(Command::MuteCall { id: this.call.id.clone(), on }, cx)
            }));
        self.told(label, button, cx)
    }

    fn end(&self, size: f32, cx: &mut Context<Self>) -> AnyElement {
        let button = self
            .button("end", "phone-disconnect-fill", "End call", gpui::rgb(END).into(), gpui::white())
            .size(size, if size < KEY { 17. } else { 20. })
            .disabled(self.over())
            .on_click(cx.listener(|this, _, _, cx| this.send(Command::HangUp(this.call.id.clone()), cx)));
        self.told("End call", button, cx)
    }

    /// The row of buttons of a call. `plain` and `ink` are the colours of one that is off.
    fn keys(&self, plain: Hsla, ink: Hsla, on: Hsla, on_ink: Hsla, cx: &mut Context<Self>) -> Div {
        let off = self.over();
        let pick = |active: bool| if active { (on, on_ink) } else { (plain, ink) };
        let camera = self.call.camera;
        let (m, c, d) = (pick(self.call.muted), pick(camera), pick(self.menu == Some(Which::Devices)));
        let (glyph, label) =
            if camera { ("video-camera-fill", "Turn camera off") } else { ("video-camera-slash-fill", "Turn camera on") };
        let film = self.button("camera", glyph, label, c.0, c.1).disabled(off).on_click(cx.listener(move |this, _, _, cx| {
            this.hint = None;
            this.send(Command::CameraCall { id: this.call.id.clone(), on: !camera }, cx)
        }));
        let devices = self
            .button("devices", "speaker-high-fill", "Sound devices", d.0, d.1)
            .disabled(off)
            .on_click(cx.listener(|this, _, window, cx| this.toggle_menu(Which::Devices, window, cx)));
        let chat = self.button("chat", "chat-circle-fill", "Open chat", plain, ink).on_click(cx.listener(|this, _, _, cx| this.open_chat(cx)));
        row()
            .w_full()
            .flex_none()
            .justify_between()
            .child(self.mute(KEY, m.0, m.1, cx))
            .child(self.told(label, film, cx))
            .child(self.told("Sound devices", devices, cx))
            .child(self.told("Open chat", chat, cx))
            .child(self.end(KEY, cx))
    }

    /// Five bars that show my microphone hears me.
    fn meter(&self, color: Hsla, cx: &App) -> Div {
        let loud = if self.call.muted { 0. } else { self.loud.0 };
        let faint = cx.look().t.text.opacity(0.18);
        row().flex_none().h(px(16.)).gap(px(2.)).children((0..5).map(move |i| {
            let height = [7., 11., 15., 11., 7.][i];
            let share = (loud * 1.6).min(1.);
            let lit = share > 0.06;
            div().w(px(3.)).h(px(3. + (height - 3.) * share)).rounded(px(1.5)).bg(if lit { color } else { faint })
        }))
    }

    fn voice(&self, cx: &mut Context<Self>) -> Div {
        let t = cx.look().t.clone();
        // The glyph, not the button around it, ends on the gutter.
        let out = (28. - 16.) / 2.;
        col()
            .size_full()
            .p(px(GUTTER))
            .justify_between()
            .child(
                row()
                    .h(px(44.))
                    .gap(px(12.))
                    .child(self.person(44., cx))
                    .child(self.words(t.text, t.text2, self.progress(t.text2), cx))
                    .when(matches!(self.call.phase, CallPhase::Active { .. }), |el| el.child(self.meter(t.accent, cx)))
                    .child({
                        let fold = icon_button("fold", "arrows-in-simple", "Make smaller")
                            .size(28., 16.)
                            .on_click(cx.listener(|this, _, window, cx| this.fold(true, window, cx)));
                        self.told("Make smaller", fold, cx)
                    })
                    .pr(px(0.))
                    .mr(px(-out)),
            )
            .child(self.keys(t.field, t.text, t.text, t.popover, cx))
    }

    fn pill(&self, cx: &mut Context<Self>) -> Div {
        let t = cx.look().t.clone();
        let (fill, ink) = if self.call.muted { (t.text, t.popover) } else { (t.field, t.text) };
        let ring = t.accent;
        row()
            .size_full()
            .px(px(8.))
            .gap(px(8.))
            .child(
                div()
                    .id("unfold")
                    .occlude()
                    .rounded(cx.look().avatar_radius(px(32.)) + px(2.))
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .m(px(-1.))
                    .cursor_pointer()
                    .tab_index(0)
                    .focus_visible(move |s| s.border_color(ring))
                    .role(Role::Button)
                    .aria_label("Make larger")
                    .on_hover(cx.listener(|this, over: &bool, _, cx| {
                        this.hint = over.then_some("Expand");
                        cx.notify()
                    }))
                    .on_click(cx.listener(|this, _, window, cx| this.fold(false, window, cx)))
                    .child(self.person(32., cx)),
            )
            .child(
                grow()
                    .child(self.hint.map_or_else(|| line(self.clock.clone()).font_features(digits()), line))
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .font_weight(FontWeight::MEDIUM),
            )
            .child(self.mute(32., fill, ink, cx))
            .child(self.end(32., cx))
    }

    fn mine_size(&self) -> (f32, f32) {
        let r = if self.mine.shape > 0. { self.mine.shape.clamp(0.5, 2.) } else { 0.75 };
        let side = 98.;
        ((side * r.sqrt()).round(), (side / r.sqrt()).round())
    }

    fn video(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        self.look(window, cx);
        self.watch(window, cx);
        let look = cx.look().clone();
        let white = gpui::white();
        let (w, h) = self.card();
        let awake = self.awake || self.menu.is_some() || !matches!(self.call.phase, CallPhase::Active { .. });
        let shown = gpui_base::transition("controls", if awake { 1.0f32 } else { 0. }, look.transition(200), window, cx).clamp(0., 1.);

        // My own picture goes to its corner, and stands above the controls when they are there.
        let (mw, mh) = self.mine_size();
        let below = GUTTER + (KEY + 12.) * shown;
        let above = GUTTER + 48. * shown;
        let home = (if self.corner.0 { w - mw - GUTTER } else { GUTTER }, if self.corner.1 { h - mh - below } else { above });
        let (to, pace) = match self.held {
            Some(Held::Mine { at, .. }) => ((f32::from(at.x) - MARGIN, f32::from(at.y) - MARGIN), 1),
            _ => (home, 260),
        };
        let x = gpui_base::spring("mine-x", to.0, look.spring(pace), window, cx);
        let y = gpui_base::spring("mine-y", to.1, look.spring(pace), window, cx);

        let shade = |down: f32| {
            linear_gradient(down, linear_color_stop(gpui::black().opacity(0.6), 0.), linear_color_stop(gpui::black().opacity(0.), 1.))
        };
        let fit = if self.fill { ObjectFit::Cover } else { ObjectFit::Contain };
        let glass = gpui::black().opacity(0.42);
        div()
            .size_full()
            .relative()
            .child(match &self.theirs.image {
                Some(image) => img(image.clone()).size_full().rounded(px(CORNER - 1.)).object_fit(fit).into_any_element(),
                None => col().size_full().items_center().justify_center().child(self.person(96., cx)).into_any_element(),
            })
            .when_some(self.mine.image.clone().filter(|_| self.call.camera), |el, image| {
                el.child(
                    div()
                        .id("mine")
                        .absolute()
                        .left(px(x))
                        .top(px(y))
                        .w(px(mw))
                        .h(px(mh))
                        .rounded(px(10.))
                        .border_1()
                        .border_color(white.opacity(0.25))
                        .shadow_md()
                        .occlude()
                        .cursor(CursorStyle::OpenHand)
                        .role(Role::Image)
                        .aria_label("My camera")
                        .child(img(image).size_full().rounded(px(9.)).object_fit(ObjectFit::Cover))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                let at = gpui::point(px(x + MARGIN), px(y + MARGIN));
                                this.held = Some(Held::Mine { grab: e.position - at, at });
                                cx.notify()
                            }),
                        ),
                )
            })
            .when(shown > 0., |el| {
                el.child(
                    div().absolute().top_0().left_0().w_full().h(px(76.)).rounded_t(px(CORNER - 1.)).bg(shade(180.)).opacity(shown).child(
                        // As far from the edge above as from the side.
                        row()
                        .h(px(38.))
                        .mt(px(13.))
                        .px(px(GUTTER))
                        .gap(px(8.))
                        .child(self.words(white, white.opacity(0.85), self.progress(white.opacity(0.85)), cx))
                        .child(
                            icon_button("fold", "arrows-in-simple", "Make smaller")
                                .size(32., 17.)
                                .round()
                                .fill(glass)
                                .color(white)
                                .on_bar()
                                .on_click(cx.listener(|this, _, window, cx| this.fold(true, window, cx))),
                        ),
                    ),
                )
                .child(
                    col()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .w_full()
                        .px(px(GUTTER))
                        .pb(px(GUTTER))
                        .pt(px(28.))
                        .items_center()
                        .gap(px(GAP))
                        .rounded_b(px(CORNER - 1.))
                        .bg(shade(0.))
                        .opacity(shown)
                        .when_some(self.menu, |el, which| el.child(self.menu(which, (w - 2. * GUTTER).min(300.), cx)))
                        .map(|el| {
                            if !glass::is_on(&look) {
                                return el.child(self.keys(glass, white, white, gpui::black(), cx).max_w(px(328.)));
                            }
                            // One piece of glass for all of them, as they belong together.
                            let keys = self.keys(gpui::transparent_black(), white, white, gpui::black(), cx);
                            el.child(glass::over(div(), KEY / 2. + 6., glass, &look).w_full().max_w(px(340.)).p(px(6.)).child(keys.relative()))
                        }),
                )
            })
    }

    /// The edges and corners that change the size of a picture.
    fn edges(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let sides = [(-1, 0), (1, 0), (0, -1), (0, 1), (-1, -1), (1, -1), (-1, 1), (1, 1)];
        sides
            .into_iter()
            .map(|(x, y)| {
                let cursor = match (x, y) {
                    (_, 0) => CursorStyle::ResizeLeftRight,
                    (0, _) => CursorStyle::ResizeUpDown,
                    _ if x == y => CursorStyle::ResizeUpLeftDownRight,
                    _ => CursorStyle::ResizeUpRightDownLeft,
                };
                // Half of the handle is outside the card, so that it is easy to hit.
                let thick = if x != 0 && y != 0 { 14. } else { 9. };
                let edge = |el: Div| match (x, y) {
                    (0, -1) => el.left_0().right_0().top(px(-4.)).h(px(thick)),
                    (0, _) => el.left_0().right_0().bottom(px(-4.)).h(px(thick)),
                    (-1, 0) => el.top_0().bottom_0().left(px(-4.)).w(px(thick)),
                    (_, 0) => el.top_0().bottom_0().right(px(-4.)).w(px(thick)),
                    _ => el
                        .size(px(thick))
                        .map(|el| if x < 0 { el.left(px(-4.)) } else { el.right(px(-4.)) })
                        .map(|el| if y < 0 { el.top(px(-4.)) } else { el.bottom(px(-4.)) }),
                };
                edge(div().absolute())
                    .occlude()
                    .cursor(cursor)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, e, window, cx| {
                            cx.stop_propagation();
                            this.grab(e, Some((x, y)), window, cx)
                        }),
                    )
                    .into_any_element()
            })
            .collect()
    }
}

const CORNER: f32 = 16.;
const LEAST: f32 = 280.;

/// The top right of a screen; `low` is below the header of a maximised window.
fn corner(area: Rect, scale: f32, low: bool) -> Spot {
    let real = |v: f32| (v * scale).round() as i32;
    let down = if low { BAR + AWAY } else { AWAY };
    Spot { x: area.x + area.w - real(AWAY), y: area.y + real(down), right: true, bottom: false }
}

/// Digits of one width: a clock must not shake.
fn digits() -> gpui::FontFeatures {
    gpui::FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)]))
}

/// The card comes in and goes out; a banner from beyond the edge of the screen, the rest from nearby.
fn arrive(el: Div, banner: bool, leaving: bool, look: &Look) -> AnyElement {
    if look.still {
        return el.when(leaving, |el| el.opacity(0.)).into_any_element();
    }
    let ease = look.clone();
    let away = if banner { 484. } else { 24. };
    let id = match (banner, leaving) {
        (true, false) => "banner-in",
        (true, true) => "banner-out",
        (false, false) => "card-in",
        (false, true) => "card-out",
    };
    let length = look.duration(if leaving { CHANGE_MS } else { 340 });
    el.with_animation(id, gpui::Animation::new(length), move |el, t| {
        let p = if leaving { 1. - ease.ease(t) } else { ease.ease(t) };
        el.relative().left(px(away * (1. - p))).opacity(if banner { 1. } else { p.clamp(0., 1.) })
    })
    .into_any_element()
}

impl Render for CallView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.look().clone();
        let t = look.t.clone();
        let (w, h) = self.card();
        let banner = matches!(self.shape, Shape::Banner { .. });
        // The hand is faster than any easing: a size being dragged is followed at once.
        let pace = if matches!(self.held, Some(Held::Edge { .. })) { 1 } else { CHANGE_MS };
        let wide = gpui_base::transition("wide", w, look.transition(pace), window, cx);
        let high = gpui_base::transition("high", h, look.transition(pace), window, cx);
        let radius = if self.shape == Shape::Pill { px(24.) } else { px(CORNER) };
        let sees = self.shape == Shape::Video;
        let inside = match self.shape {
            Shape::Banner { video } => self.banner(video, cx),
            Shape::Card => self.voice(cx),
            Shape::Pill => self.pill(cx),
            Shape::Video => self.video(window, cx),
        };
        let what = if banner { "Incoming call" } else { "Call" };
        let spoken = format!("{what}, {}, {}", super::name(&self.call, cx), self.clock);
        let (moves, ends) = (cx.entity(), cx.entity());
        let holding = self.held.is_some();
        let card = div()
            .id("card")
            .relative()
            .flex_none()
            .w(px(wide))
            .h(px(high))
            .rounded(radius)
            .border_1()
            .border_color(t.line)
            .bg(if sees { gpui::rgb(0x15171a).into() } else { t.popover })
            .shadow_lg()
            .occlude()
            .role(Role::Dialog)
            .aria_label(spoken)
            .on_mouse_down(MouseButton::Left, cx.listener(|this, e, window, cx| this.grab(e, None, window, cx)))
            .child(div().size_full().rounded(radius).overflow_hidden().child(inside))
            .when(sees, |el| el.children(self.edges(cx)));
        let menu = self.menu.filter(|_| !sees).map(|which| {
            let el = div().flex_none().child(self.menu(which, if banner { 260. } else { w }, cx));
            crate::motion::enter(el, "menu-in", look.a.motion.popover, 0., 160, &look)
        });
        let stack = col()
            .gap(px(GAP))
            .when(self.spot.right, |el| el.items_end())
            .map(|el| if self.spot.bottom { el.children(menu).child(card) } else { el.child(card).children(menu) });
        div()
            .size_full()
            .p(px(MARGIN))
            .flex()
            .when(self.spot.right, |el| el.justify_end())
            .map(|el| if self.spot.bottom { el.items_end() } else { el.items_start() })
            .overflow_hidden()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .text_color(t.text)
            .font(crate::ui::font())
            .text_size(px(13.))
            .line_height(px(18.))
            .child(
                canvas(
                    |_, _, _| {},
                    move |_, _, window, _| {
                        window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                            if phase.bubble() {
                                moves.update(cx, |this, cx| this.drag(e, window, cx))
                            }
                        });
                        if holding {
                            window.on_mouse_event(move |_: &MouseUpEvent, phase, window, cx| {
                                if phase.bubble() {
                                    ends.update(cx, |this, cx| this.let_go(window, cx))
                                }
                            });
                        }
                    },
                )
                .absolute()
                .size_0(),
            )
            .child(arrive(stack, banner, self.leaving, &look))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shape_follows_the_call() {
        let mut call = Call::incoming("1".into(), "a".into(), "Noor".into(), true);
        assert_eq!(shape(&call, false), Shape::Banner { video: true });
        call.phase = CallPhase::Connecting;
        assert_eq!(shape(&call, false), Shape::Card, "nobody has a camera on yet");
        call.peer_camera = true;
        assert_eq!(shape(&call, false), Shape::Video);
        assert_eq!(shape(&call, true), Shape::Pill);
    }

    #[test]
    fn a_picture_gets_the_same_room_whatever_its_shape() {
        assert_eq!(video_size(0.75), (360., 480.));
        assert_eq!(video_size(0.), (360., 480.), "not known yet");
        for r in [0.3, 0.6, 1., 1.78, 5.] {
            let (w, h) = video_size(r);
            assert!((w * h / 172_800. - 1.).abs() < 0.01 && w >= LEAST && h >= LEAST, "{r}: {w} x {h}");
        }
    }
}
