//! A conversation in a window of its own, to keep it in sight while the main window shows another one or is away
//! in the tray.
//!
//! It is the conversation of the main window with what one needs around it: the details of the chat, menus and
//! dialogs, the passcode. A chat is open in one place at a time, and the main window says where (`Shell::elsewhere`).
//! `nav` finds the window a menu or a dialog belongs to with [`layers`], and leads everything that is not about this
//! one chat to the main window.

use std::cell::Cell;
use std::time::{Duration, Instant};

use gpui::{
    Action, AnyWindowHandle, App, AppContext, Bounds, Context, DragMoveEvent, Entity, ExternalPaths, FocusHandle, Focusable, Global, InteractiveElement,
    IntoElement, ParentElement, Pixels, Render, Styled, Subscription, Task, TitlebarOptions, WeakEntity, Window, WindowBounds, WindowOptions,
    deferred, div, point, px, size,
};
use serde::{Deserialize, Serialize};

use super::call::off_screen;
use super::chat::Conversation;
use super::info::{Info, Page};
use super::lock::Lock;
use super::nav::{self, Layers, Toast};
use super::shell;
use super::*;
use crate::hub::{ActiveHub, Hub, HubEvent};
use crate::model::*;
use crate::platform;
use crate::settings::{SettingsGlobal, change};
use crate::wa::Command;

/// How large one is at first, and how small it can be made: no smaller than the main window, for which everything is
/// made that can be opened above it.
const SIZE: (f32, f32) = (480., 680.);
const LEAST: (f32, f32) = (480., 440.);
/// Between the main window and the first one, and between that and the next.
const APART: f32 = 12.;
const STEP: f32 = 36.;

struct Windows {
    main: AnyWindowHandle,
    all: Vec<One>,
}
impl Global for Windows {}

struct One {
    jid: String,
    /// `None` until the window is there.
    there: Option<(AnyWindowHandle, WeakEntity<Popout>)>,
}

/// What is remembered about the window of a chat.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Kept {
    /// Place and size in the pixels of the monitor at zoom 1.
    place: Option<[f32; 4]>,
    on_top: bool,
}

fn key(jid: &str) -> String {
    format!("window {jid}")
}

/// `window` is the main one.
pub fn install(window: &Window, cx: &mut App) {
    cx.set_global(Windows { main: window.window_handle(), all: vec![] });
}

// ---- which window ---------------------------------------------------------------------------------

/// Whether this chat has a window of its own.
pub fn has(jid: &str, cx: &App) -> bool {
    cx.try_global::<Windows>().is_some_and(|w| w.all.iter().any(|one| one.jid == jid))
}

fn of(window: &Window, cx: &App) -> Option<Entity<Popout>> {
    let here = window.window_handle();
    let mut all = cx.try_global::<Windows>()?.all.iter().filter_map(|one| one.there.as_ref());
    all.find(|(w, _)| *w == here).and_then(|(_, view)| view.upgrade())
}

/// Whether this is the window of one chat.
pub fn is_one(window: &Window, cx: &App) -> bool {
    of(window, cx).is_some()
}

/// The main window, seen from one of these.
pub fn main_from(window: &Window, cx: &App) -> Option<AnyWindowHandle> {
    of(window, cx).map(|_| cx.global::<Windows>().main)
}

/// What floats above this window, when it is one of these.
pub fn layers(window: &Window, cx: &App) -> Option<Entity<Layers>> {
    of(window, cx).map(|v| v.read(cx).layers.clone())
}

/// The conversation in this window, when it is one of these.
pub fn chat(window: &Window, cx: &App) -> Option<Entity<Conversation>> {
    of(window, cx).map(|v| v.read(cx).chat.clone())
}

/// Whether one of them has the keyboard.
pub fn is_active(cx: &App) -> bool {
    let Some(active) = cx.active_window() else { return false };
    cx.try_global::<Windows>().is_some_and(|w| w.all.iter().any(|one| one.there.as_ref().is_some_and(|(w, _)| *w == active)))
}

/// Whether one of them holds files, a recording or a change that would be lost with it.
pub fn has_unsent(cx: &App) -> bool {
    let all = cx.try_global::<Windows>().map(|w| w.all.iter()).into_iter().flatten();
    all.filter_map(|one| one.there.as_ref()?.1.upgrade()).any(|v| v.read(cx).chat.read(cx).is_busy(cx))
}

/// All of them, as Windows knows them.
pub fn handles(cx: &mut App) -> Vec<isize> {
    let all: Vec<_> = cx.try_global::<Windows>().map(|w| w.all.iter().filter_map(|one| one.there.as_ref().map(|t| t.0)).collect()).unwrap_or_default();
    all.into_iter().filter_map(|w| w.update(cx, |_, window, _| platform::handle(window)).ok().flatten()).collect()
}

thread_local! {
    /// When something was last done in one of them. Tern locks itself when nothing is done anywhere.
    static USED: Cell<Option<Instant>> = const { Cell::new(None) };
}
pub fn last_used() -> Option<Instant> {
    USED.get()
}

// ---- opening and closing --------------------------------------------------------------------------

/// Gives a chat a window of its own, or brings the one it has to the front.
pub fn open(jid: String, window: &mut Window, cx: &mut App) {
    nav::shell(window, cx, move |shell, window, cx| {
        if !raise(&jid, None, None, cx) && shell.lend(&jid, window, cx) {
            let main = platform::is_visible(window).then(|| window.bounds());
            cx.defer(move |cx| make(jid, main, cx));
        }
    });
}

/// Where a new one goes: beside the main window if there is room, and never out of reach.
fn beside(main: Bounds<Pixels>, screen: Bounds<Pixels>, others: usize) -> Bounds<Pixels> {
    let step = px(STEP * others as f32);
    let (w, h) = (px(SIZE.0).min(screen.size.width), px(SIZE.1).min(screen.size.height));
    let right = main.right() + px(APART);
    // Without room it lies over the right part of it, a little lower, so that both can be seen.
    let (x, y) = if right + w <= screen.right() { (right, main.top()) } else { (main.right() - w - px(STEP), main.top() + px(2. * STEP)) };
    let within = |at: Pixels, from: Pixels, to: Pixels| at.min(to).max(from);
    let x = within(x + step, screen.left(), screen.right() - w);
    let y = within(y + step, screen.top(), screen.bottom() - h);
    Bounds::new(point(x, y), size(w, h))
}

fn place(kept: Option<[f32; 4]>, main: Option<Bounds<Pixels>>, others: usize, cx: &App) -> Bounds<Pixels> {
    let screens: Vec<_> = cx.displays().iter().map(|d| d.bounds()).collect();
    // One on a monitor that is gone would open out of reach.
    let known = kept
        .map(|[x, y, w, h]| Bounds::new(point(px(x), px(y)), size(px(w.max(LEAST.0)), px(h.max(LEAST.1)))))
        .filter(|b| screens.iter().any(|s| s.contains(&(b.origin + point(px(60.), px(20.))))));
    known.unwrap_or_else(|| {
        let middle = Bounds::centered(None, size(px(SIZE.0), px(SIZE.1)), cx);
        let Some(main) = main else { return middle };
        screens.iter().find(|s| s.contains(&main.center())).map_or(middle, |screen| beside(main, *screen, others))
    })
}

fn make(jid: String, main: Option<Bounds<Pixels>>, cx: &mut App) {
    let kept: Kept = cx.hub().read(cx).store.get(&key(&jid)).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    let others = cx.global::<Windows>().all.len();
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(place(kept.place, main, others, cx))),
        titlebar: Some(TitlebarOptions { title: Some("Tern".into()), appears_transparent: true, traffic_light_position: None }),
        window_min_size: Some(size(px(LEAST.0), px(LEAST.1))),
        focus: !off_screen(),
        show: !off_screen(),
        app_id: Some(platform::APP_ID.clone()),
        ..Default::default()
    };
    cx.global_mut::<Windows>().all.push(One { jid: jid.clone(), there: None });
    let chat = jid.clone();
    let opened = cx.open_window(options, move |window, cx| {
        let view = cx.new(|cx| Popout::new(chat, kept.on_top, window, cx));
        cx.new(|cx| gpui_component::Root::new(view, window, cx))
    });
    cx.spawn(async move |cx| {
        let opened = opened.await;
        cx.update(|cx| match opened {
            Ok(window) => {
                window.update(cx, |_, window, cx| zoom::keep(window, cx)).ok();
                crate::icon::again(cx);
            }
            Err(error) => {
                log::error!("opening the window of a chat: {error:#}");
                gone(&jid, cx);
                cx.hub().update(cx, |_, cx| cx.emit(HubEvent::Error("The window could not be opened. The chat stays here.".into())));
            }
        });
    })
    .detach();
}

/// Brings the window of a chat to the front, with one message in sight or with words in its message field. False when
/// it has none.
pub fn raise(jid: &str, at: Option<String>, written: Option<String>, cx: &mut App) -> bool {
    let Some(one) = cx.try_global::<Windows>().and_then(|w| w.all.iter().find(|one| one.jid == jid)) else { return false };
    // One that is still opening comes to the front by itself.
    let Some((window, view)) = one.there.clone() else { return true };
    cx.defer(move |cx| {
        let shown = window.update(cx, |_, window, cx| {
            if !off_screen() {
                shell::bring_back(window, cx)
            }
            view.update(cx, |v, cx| v.turn_to(at, written, window, cx)).ok();
        });
        if let Err(error) = shown {
            log::warn!("the window of a chat: {error:#}");
        }
    });
    true
}

/// Closes this window. What it cannot keep is asked about first.
pub fn close(window: &mut Window, cx: &mut App) {
    let Some(chat) = chat(window, cx) else { return };
    if !chat.read(cx).is_busy(cx) {
        return shut(window, cx);
    }
    // Behind the passcode nobody can be asked.
    if cx.hub().read(cx).locked {
        return window.minimize_window();
    }
    nav::confirm(
        "Close this window?",
        "Something in it has not been sent: files, a recording or a change to a message. It would be lost.",
        "Close window",
        |window, cx| window.defer(cx, shut),
        window,
        cx,
    )
}

/// What is written in the message field stays there, wherever the chat is opened next.
fn shut(window: &mut Window, cx: &mut App) {
    let Some(view) = of(window, cx) else { return };
    let jid = view.update(cx, |v, cx| {
        v.chat.update(cx, |c, cx| c.hand_over(cx));
        v.keep(window, cx);
        v.jid.clone()
    });
    let hub = cx.hub();
    if hub.read(cx).open_chat() == Some(&jid) {
        hub.update(cx, |h, cx| h.set_open(None, cx));
    }
    // A window that is gone does not say any more that nobody is at it, and whoever seems to be here gets no
    // notifications on the phone.
    if window.is_window_active() {
        hub.read(cx).send(Command::Front(false));
    }
    window.remove_window();
    gone(&jid, cx);
}

/// The main window shows the chat itself again, where it said that it is elsewhere.
fn gone(jid: &str, cx: &mut App) {
    let windows = cx.global_mut::<Windows>();
    windows.all.retain(|one| one.jid != jid);
    let (main, jid) = (windows.main, jid.to_owned());
    cx.defer(move |cx| {
        main.update(cx, |_, window, cx| nav::shell(window, cx, move |s, window, cx| s.returned(&jid, window, cx))).ok();
    });
}

/// Shows the conversation again where the panel has its place.
pub fn uncover(window: &Window, cx: &mut App) {
    if let Some(view) = of(window, cx) {
        view.update(cx, |v, cx| {
            v.info = None;
            cx.notify()
        })
    }
}

/// Closes the window of a chat that must not be on screen any more.
pub fn shut_chat(jid: &str, cx: &mut App) {
    let there = cx.try_global::<Windows>().and_then(|w| w.all.iter().find(|one| one.jid == jid)?.there.as_ref().map(|t| t.0));
    if let Some(window) = there {
        cx.defer(move |cx| _ = window.update(cx, |_, window, cx| shut(window, cx)));
    }
}

/// Shows the chat of this window in the main one again.
pub fn go_home(window: &mut Window, cx: &mut App) {
    window.defer(cx, |window, cx| {
        let Some(chat) = chat(window, cx) else { return };
        if chat.read(cx).is_busy(cx) {
            return nav::toast(Toast::new("Send or remove what is waiting here first").icon("info").slot("window"), window, cx);
        }
        nav::open_home(chat.read(cx).jid().to_owned(), window, cx);
        shut(window, cx);
    });
}

/// The same, asked for in the main window.
pub fn fetch(jid: &str, cx: &mut App) {
    let there = cx.try_global::<Windows>().and_then(|w| w.all.iter().find(|one| one.jid == jid)?.there.clone());
    let Some((window, view)) = there else { return };
    cx.defer(move |cx| {
        let busy = view.upgrade().is_some_and(|v| v.read(cx).chat.read(cx).is_busy(cx));
        window
            .update(cx, |_, window, cx| {
                if busy && !off_screen() {
                    shell::bring_back(window, cx)
                }
                go_home(window, cx)
            })
            .ok();
    });
}

/// Whether this window stays in front of all others.
pub fn is_on_top(window: &Window, cx: &App) -> bool {
    of(window, cx).is_some_and(|v| v.read(cx).on_top)
}

pub fn toggle_on_top(window: &mut Window, cx: &mut App) {
    window.defer(cx, |window, cx| {
        let Some(view) = of(window, cx) else { return };
        view.update(cx, |v, cx| {
            v.on_top = !v.on_top;
            platform::keep_on_top(window, v.on_top);
            v.keep(window, cx);
            v.chat.update(cx, |_, cx| cx.notify());
            cx.notify()
        });
    });
}

/// Shows a panel in this window, in place of the conversation.
pub fn info(page: Page, window: &mut Window, cx: &mut App) {
    if let Some(view) = of(window, cx) {
        view.update(cx, |v, cx| v.open_info(page, window, cx))
    }
}

// ---- the window -----------------------------------------------------------------------------------

pub struct Popout {
    jid: String,
    focus: FocusHandle,
    chat: Entity<Conversation>,
    /// Has the place of the conversation while it is open.
    info: Option<Entity<Info>>,
    layers: Entity<Layers>,
    lock: Option<Entity<Lock>>,
    on_top: bool,
    /// Whether files are being dragged over the window.
    files: drops::Files,
    /// What the window is called on the taskbar.
    title: String,
    settle: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

impl Focusable for Popout {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Popout {
    fn new(jid: String, on_top: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let there = (window.window_handle(), cx.weak_entity());
        if let Some(one) = cx.global_mut::<Windows>().all.iter_mut().find(|one| one.jid == jid) {
            one.there = Some(there);
        }
        let hub = cx.hub();
        let chat = cx.new(|cx| {
            let mut chat = Conversation::new(jid.clone(), None, window, cx);
            chat.stand_alone();
            chat
        });
        let subs = vec![
            cx.subscribe_in(&hub, window, Self::on_hub),
            cx.observe_in(&hub, window, |this, _, window, cx| this.follow(window, cx)),
            cx.observe_window_activation(window, |this, window, cx| {
                cx.hub().read(cx).send(Command::Front(window.is_window_active()));
                this.sync_open(window, cx);
                if !window.is_window_active() {
                    window.defer(cx, super::shell::let_files_in);
                }
            }),
            cx.on_focus_lost(window, Self::regain),
            cx.observe_window_bounds(window, |this, window, cx| {
                zoom::keep(window, cx);
                this.settle = Some(cx.spawn_in(window, async move |this, cx| {
                    cx.background_executor().timer(Duration::from_millis(700)).await;
                    this.update_in(cx, |this, window, cx| this.keep(window, cx)).ok();
                }));
            }),
            cx.observe_global_in::<SettingsGlobal>(window, |this, window, cx| {
                zoom::keep(window, cx);
                platform::block_capture(window, cx.settings().block_capture);
                this.follow(window, cx)
            }),
        ];
        window.on_window_should_close(cx, |window, cx| {
            close(window, cx);
            false
        });
        platform::block_capture(window, cx.settings().block_capture);
        platform::keep_on_top(window, on_top);
        let mut this = Self {
            jid,
            focus: cx.focus_handle(),
            chat,
            info: None,
            layers: cx.new(Layers::new),
            lock: None,
            on_top,
            files: Default::default(),
            title: String::new(),
            settle: None,
            _subs: subs,
        };
        this.follow(window, cx);
        this.turn_to(None, None, window, cx);
        this
    }

    fn on_hub(&mut self, hub: &Entity<Hub>, event: &HubEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            // Without an account there are no chats.
            HubEvent::Connection if matches!(hub.read(cx).connection, Connection::Pairing { .. } | Connection::LoggedOut(_)) => window.defer(cx, shut),
            HubEvent::Held(token) => {
                let token = *token;
                if !hub.read(cx).held.iter().any(|h| h.token == token && h.written.chat == self.jid) {
                    return;
                }
                let wait = Duration::from_secs(cx.settings().undo_send as u64);
                let chat = self.chat.downgrade();
                let undo = move |window: &mut Window, cx: &mut App| {
                    if let Some(written) = cx.hub().update(cx, |h, cx| h.take_back(token, cx)) {
                        chat.update(cx, |c, cx| c.restore(written, window, cx)).ok();
                    }
                };
                nav::toast(Toast::new("Sending").icon("paper-plane-right").lasts(wait).action("Undo", undo), window, cx);
            }
            // Said where it was caused.
            HubEvent::Notice(text) if window.is_window_active() => nav::toast(Toast::new(text.clone()).icon("info"), window, cx),
            HubEvent::Error(text) if window.is_window_active() => nav::toast(Toast::error(text.clone()), window, cx),
            _ => {}
        }
    }

    /// Locks and unlocks with the main window, and is called what may be read on the taskbar.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hub = cx.hub();
        let locked = hub.read(cx).locked;
        if locked != self.lock.is_some() {
            if locked {
                self.layers.update(cx, |l, cx| l.close_all(window, cx));
                self.lock = Some(cx.new(|cx| Lock::new(window, cx)));
            } else {
                self.lock = None;
                self.turn_to(None, None, window, cx);
            }
            self.sync_open(window, cx);
            cx.notify();
        }
        let secret = locked || cx.settings().discreet || hub.read(cx).chat(&self.jid).is_some_and(|c| c.locked);
        let title = if secret { "Tern".to_owned() } else { hub.read(cx).name(&self.jid) };
        if title != self.title {
            window.set_window_title(&title);
            self.title = title;
        }
    }

    /// The chat counts as seen while this window is in front.
    fn sync_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hub = cx.hub();
        if window.is_window_active() && self.lock.is_none() {
            let jid = self.jid.clone();
            hub.update(cx, |h, cx| h.set_open(Some(jid), cx));
        } else if hub.read(cx).open_chat() == Some(&self.jid) {
            hub.update(cx, |h, cx| h.set_open(None, cx));
        }
    }

    fn keep(&mut self, window: &Window, cx: &App) {
        let (WindowBounds::Windowed(b) | WindowBounds::Maximized(b)) = window.window_bounds() else { return };
        let scale = cx.settings().zoom;
        let place = [b.origin.x, b.origin.y, b.size.width, b.size.height].map(|v| f32::from(v) * scale);
        let kept = Kept { place: Some(place), on_top: self.on_top };
        let json = serde_json::to_string(&kept).unwrap_or_default();
        if let Err(error) = cx.hub().read(cx).store.set(&key(&self.jid), &json) {
            log::warn!("remembering the place of a window: {error:#}");
        }
    }

    fn turn_to(&mut self, at: Option<String>, written: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if at.is_some() || written.is_some() {
            self.info = None;
            self.layers.update(cx, |l, cx| l.close_all(window, cx));
        }
        // Behind the passcode the keyboard stays with that.
        let locked = self.lock.is_some();
        self.chat.update(cx, |c, cx| {
            if let Some(text) = written {
                c.insert(&text, window, cx);
            }
            if let Some(id) = at {
                c.reveal(&id, window, cx);
            }
            if !locked {
                c.focus_composer(window, cx);
            }
        });
        cx.notify();
    }

    /// What had the keyboard is not on screen any more. Without this no key would do anything.
    fn regain(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A message that is scrolled away leaves the keyboard to the conversation, where the arrows go on.
        if let Some(around) = window.focus_lost_restore_target(cx).filter(|around| self.chat.read(cx).is_around(around)) {
            return around.focus(window, cx);
        }
        if self.lock.is_some() || self.info.is_some() || self.layers.read(cx).is_open() {
            self.focus.focus(window, cx)
        } else {
            self.turn_to(None, None, window, cx)
        }
    }

    fn close_info(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.info = None;
        self.turn_to(None, None, window, cx);
    }

    fn open_info(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if self.info.as_ref().is_some_and(|i| *i.read(cx).page() == page) {
            return self.close_info(window, cx);
        }
        let info = cx.new(|cx| Info::new(page, window, cx));
        cx.subscribe_in(&info, window, |this, _, _: &gpui::DismissEvent, window, cx| this.close_info(window, cx)).detach();
        self.focus.focus(window, cx);
        self.info = Some(info);
        cx.notify();
    }

    /// Leaves the innermost thing that is open. The window itself is not one of them.
    fn leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.lock.is_some() || self.layers.update(cx, |l, cx| l.close_top(window, cx)) {
            return;
        }
        match self.info.clone() {
            Some(info) => {
                if !info.update(cx, |i, cx| i.escape(window, cx)) {
                    self.close_info(window, cx);
                }
            }
            None => _ = self.chat.update(cx, |c, cx| c.escape(window, cx)),
        }
        cx.notify();
    }

    fn take_files(&mut self, files: &ExternalPaths, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(why) = self.chat.read(cx).no_files(cx) {
            return drops::refuse(why, window, cx);
        }
        self.layers.update(cx, |l, cx| l.close_all(window, cx));
        self.info = None;
        self.chat.update(cx, |c, cx| c.attach(files.paths().to_vec(), window, cx));
        cx.notify()
    }

    fn with_chat(&self, cx: &App, f: impl FnOnce(&Chat) -> Command) {
        let hub = cx.hub();
        let hub = hub.read(cx);
        if let Some(chat) = hub.chat(&self.jid) {
            hub.send(f(&chat));
        }
    }
}

/// The size is that of the whole interface. The other windows of chats see it in the settings.
fn zoom_all(by: i32, window: &mut Window, cx: &mut App) {
    zoom::by(by, window, cx);
    nav::shell(window, cx, |_, window, cx| zoom::keep(window, cx));
}

/// What is not about this chat happens in the main window, which comes to the front for it.
fn passed_on<A: Action + Default>(el: gpui::Div) -> gpui::Div {
    el.on_action(|_: &A, window, cx| nav::in_front(window, cx, |_, window, cx| window.dispatch_action(Box::new(A::default()), cx)))
}

impl Render for Popout {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.look().clone();
        let t = &look.t;
        let base = div()
            .size_full()
            .relative()
            .bg(t.window)
            .text_color(t.text)
            .font(super::font())
            .text_size(px(13.))
            .line_height(px(18.));
        if let Some(lock) = &self.lock {
            return base.child(lock.clone()).into_any_element();
        }
        let inside = match &self.info {
            Some(info) => {
                let panel = div().size_full().bg(t.panel).child(info.clone());
                crate::motion::enter(panel, ("info", info.entity_id()), look.a.motion.panel, 1., 200, &look)
            }
            None => self.chat.clone().into_any_element(),
        };
        let target = (self.files.are_here(cx) && !self.layers.read(cx).takes_files())
            .then(|| drops::target((0., 0.), self.chat.read(cx).no_files(cx), cx.listener(Self::take_files), &look, cx));
        let used = || USED.set(Some(Instant::now()));
        let base = base
            .track_focus(&self.focus)
            .key_context("Tern")
            .on_action(cx.listener(|this, _: &SearchChat, window, cx| {
                this.info = None;
                this.chat.update(cx, |c, cx| c.search(window, cx));
                cx.notify()
            }))
            .on_action(cx.listener(|this, _: &GoToDay, window, cx| {
                this.info = None;
                this.chat.update(cx, |c, cx| c.dates(None, None, window, cx));
                cx.notify()
            }))
            .on_action(cx.listener(|this, _: &ToggleInfo, window, cx| this.open_info(Page::Chat(this.jid.clone()), window, cx)))
            .on_action(cx.listener(|this, _: &ArchiveChat, _, cx| this.with_chat(cx, |c| Command::Archive { chat: c.jid.clone(), on: !c.archived })))
            .on_action(cx.listener(|this, _: &PinChat, _, cx| this.with_chat(cx, |c| Command::PinChat { chat: c.jid.clone(), on: c.pinned == 0 })))
            .on_action(cx.listener(|this, _: &MuteChat, _, cx| {
                this.with_chat(cx, |c| Command::Mute { chat: c.jid.clone(), until: if c.is_muted(now()) { 0 } else { i64::MAX } })
            }))
            .on_action(cx.listener(|this, _: &MarkUnread, _, cx| this.with_chat(cx, |c| Command::MarkUnread(c.jid.clone()))))
            .on_action(cx.listener(|_, _: &LockNow, window, cx| match cx.settings().lock_code {
                Some(_) => nav::shell(window, cx, |s, window, cx| s.lock_now(window, cx)),
                // Without a passcode the main window says where to set one.
                None => nav::in_front(window, cx, |s, window, cx| s.lock_now(window, cx)),
            }))
            .on_action(cx.listener(|_, _: &ToggleDiscreet, _, cx| cx.defer(|cx| change(cx, |s| s.discreet = !s.discreet))))
            .on_action(cx.listener(|_, _: &ZoomIn, window, cx| zoom_all(1, window, cx)))
            .on_action(cx.listener(|_, _: &ZoomOut, window, cx| zoom_all(-1, window, cx)))
            .on_action(cx.listener(|_, _: &ZoomReset, window, cx| zoom_all(0, window, cx)))
            .on_action(cx.listener(|this, _: &Close, window, cx| this.leave(window, cx)))
            .on_action(cx.listener(|_, _: &Quit, _, cx| cx.quit()));
        let base = [
            passed_on::<OpenPalette>, passed_on::<SearchAll>, passed_on::<NewChat>, passed_on::<NewGroup>, passed_on::<NextChat>,
            passed_on::<PreviousChat>, passed_on::<NextUnread>, passed_on::<ToggleSidebar>, passed_on::<ShowChats>, passed_on::<ShowStatus>,
            passed_on::<ShowCalls>, passed_on::<ShowStarred>, passed_on::<OpenSettings>, passed_on::<OpenStudio>, passed_on::<OpenShortcuts>,
        ]
        .into_iter()
        .fold(base, |el, pass| pass(el));
        base.capture_any_mouse_down(move |_, _, _| used())
            .capture_key_down(move |_, _, _| used())
            .on_mouse_move(move |_, _, _| used())
            .on_drag_move(cx.listener(|this, _: &DragMoveEvent<ExternalPaths>, _, cx| {
                this.files.moved();
                cx.notify()
            }))
            .on_drop(cx.listener(Self::take_files))
            .child(inside)
            .child(self.layers.clone())
            .children(target)
            // Above everything that floats, as in the main window.
            .child(deferred(shell::window_buttons(self.layers.read(cx).is_full(), window, cx)).with_priority(60))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    #[test]
    fn a_new_window_stands_beside_the_main_one_and_never_out_of_reach() {
        let screen = b(0., 0., 1920., 1040.);
        assert_eq!(beside(b(100., 80., 1180., 780.), screen, 0), b(1292., 80., 480., 680.));
        // No room at the right: over it, but not on its edge.
        assert_eq!(beside(b(700., 80., 1180., 780.), screen, 0), b(1364., 152., 480., 680.));
        let mut seen = vec![];
        for others in 0..60 {
            let one = beside(b(700., 80., 1180., 780.), screen, others);
            assert!(one.left() >= screen.left() && one.right() <= screen.right() && one.top() >= screen.top() && one.bottom() <= screen.bottom(), "{others}");
            seen.push(one.origin);
        }
        assert!(seen[0] != seen[1] && seen[1] != seen[2]);
        // A monitor to the left of the first one, and one that is smaller than the window.
        assert_eq!(beside(b(-1900., 20., 1000., 700.), b(-1920., 0., 1920., 1080.), 0).left(), px(-888.));
        assert_eq!(beside(b(0., 0., 400., 400.), b(0., 0., 400., 500.), 3), b(0., 0., 400., 500.));
    }

    #[test]
    fn what_is_remembered_can_be_read_by_older_and_newer_versions() {
        let kept = Kept { place: Some([10., 20., 480., 640.]), on_top: true };
        assert_eq!(serde_json::from_str::<Kept>(&serde_json::to_string(&kept).unwrap()).unwrap(), kept);
        assert_eq!(serde_json::from_str::<Kept>(r#"{"on_top":true,"later":1}"#).unwrap(), Kept { place: None, on_top: true });
    }
}
