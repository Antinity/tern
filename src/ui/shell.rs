//! The window: title bar, navigation, the list at the left, the conversation, and what floats above.

use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, AppContext, Bounds, Context, CursorStyle, DragMoveEvent, Entity, ExternalPaths, FocusHandle, Focusable, FontWeight,
    InteractiveElement, IntoElement, MouseButton, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Render, Role,
    StatefulInteractiveElement, Styled, Subscription, Task, Window, WindowBounds, WindowControlArea, deferred, div,
    prelude::FluentBuilder, px,
};

use gpui_base::motion::Presence;

use super::chat::Conversation;
use super::info::{Info, Page};
use super::kit::*;
use super::lists::{CallsPane, StarredPane, StatusPane};
use super::lock::Lock;
use super::nav::{self, Layers, Menu, ShellGlobal, Toast};
use super::onboarding::Onboarding;
use super::settings::{Section, SettingsPane};
use super::sidebar::Sidebar;
use super::*;
use crate::hub::{ActiveHub, Hub, HubEvent};
use crate::model::*;
use crate::settings::{ActiveSettings, change};
use crate::theme::{ActiveLook, Controls, Effect, NavStyle};
use crate::wa::Command;

pub use super::kit::BAR;
pub const RAIL: f32 = 72.;
pub const WIDE_RAIL: f32 = 196.;
/// Close, minimise and zoom of macOS, together.
const LIGHTS: f32 = 3. * 12. + 2. * 8.;
/// Width of the panel beside a conversation, and the least that is left for the conversation.
const PANEL: f32 = 340.;
const TALK: f32 = 360.;
/// One of the window buttons of Windows.
const CAPTION: f32 = 46.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pane {
    Chats,
    Status,
    Calls,
    Starred,
    Settings,
}

/// What is on screen, for whoever draws a part of it without being the shell.
#[derive(Clone, Copy, PartialEq)]
struct Here {
    pane: Pane,
    /// How much of its width the panel beside the conversation has.
    panel: f32,
    /// The list is all there is beside the navigation, in a narrow window.
    alone: bool,
    /// A conversation is on screen.
    talk: bool,
}
impl gpui::Global for Here {}

pub struct Shell {
    focus: FocusHandle,
    pane: Pane,
    pub sidebar: Entity<Sidebar>,
    status: Option<Entity<StatusPane>>,
    calls: Option<Entity<CallsPane>>,
    starred: Option<Entity<StarredPane>>,
    pub settings: Option<Entity<SettingsPane>>,
    pub chat: Option<Entity<Conversation>>,
    /// The chat whose place says that it has a window of its own, when there is no conversation here.
    away: Option<String>,
    /// Conversations that were left with files, a recording or a change waiting to be sent.
    aside: Vec<Entity<Conversation>>,
    info: Option<Entity<Info>>,
    /// The same, or the one that is on its way out.
    panel: Option<Entity<Info>>,
    /// The panel has the place of the conversation, because both do not fit.
    covered: bool,
    onboarding: Option<Entity<Onboarding>>,
    /// Whose messages are on the screen.
    account: String,
    lock: Option<Entity<Lock>>,
    /// The chat, and perhaps the message, that was asked for while the passcode was.
    after_unlock: Option<(String, Option<String>)>,
    pub layers: Entity<Layers>,
    sidebar_open: bool,
    /// Which of the two a narrow window shows: the list, or the chat that is open.
    list_in_front: bool,
    resizing: bool,
    /// Whether files are being dragged over the window.
    files: drops::Files,
    last_input: Instant,
    /// Saving the window's place while it is being dragged would write the file hundreds of times.
    settle: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

impl Focusable for Shell {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Shell {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let weak = cx.weak_entity();
        cx.set_global(ShellGlobal(weak));
        let hub = cx.hub();
        let layers = cx.new(Layers::new);
        let sidebar = cx.new(|cx| Sidebar::new(window, cx));
        let subs = vec![
            cx.subscribe_in(&hub, window, Self::on_hub),
            cx.observe_window_activation(window, |this, window, cx| {
                this.sync_open(window, cx);
                // Windows makes the button on the taskbar a moment after the window, and it starts without a count.
                if window.is_window_active() {
                    cx.spawn_in(window, async move |_, cx| {
                        cx.background_executor().timer(Duration::from_secs(1)).await;
                        cx.update(|window, cx| crate::platform::set_badge(window, cx.hub().read(cx).unread_total())).ok();
                    })
                    .detach();
                } else {
                    window.defer(cx, let_files_in);
                }
            }),
            cx.observe_window_appearance(window, |_, _, cx| cx.defer(apply_look)),
            // What had the keyboard is not on screen any more: without this, no shortcut would work. What is around it
            // goes on, as a conversation does when the message is scrolled away.
            cx.on_focus_lost(window, |this, window, cx| window.focus_lost_restore_target(cx).unwrap_or(this.focus.clone()).focus(window, cx)),
            cx.observe_window_bounds(window, |this, window, cx| {
                this.sync_open(window, cx);
                this.remember_place(window, cx)
            }),
        ];
        if window.gpu_specs().is_some_and(|gpu| gpu.is_software_emulated) {
            crate::theme::PLAIN.store(true, std::sync::atomic::Ordering::Relaxed);
            super::apply_look(cx);
        }
        update::follow(window, cx);
        let lock = cx.settings().lock_code.is_some().then(|| cx.new(|cx| Lock::new(window, cx)));
        hub.update(cx, |h, cx| h.set_locked_up(lock.is_some(), cx));
        // Locks after a while without input, checked often enough to feel exact.
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(15)).await;
                let alive = this.update_in(cx, |this, window, cx| {
                    let s = cx.settings();
                    let after = Duration::from_secs(s.lock_after as u64 * 60);
                    let last = this.touched();
                    if s.lock_code.is_some() && s.lock_after > 0 && last.elapsed() >= after {
                        this.lock_now(window, cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        let mut this = Self {
            focus: cx.focus_handle(),
            pane: Pane::Chats,
            sidebar,
            status: None,
            calls: None,
            starred: None,
            settings: None,
            chat: None,
            away: None,
            aside: vec![],
            info: None,
            panel: None,
            covered: false,
            onboarding: None,
            account: hub.read(cx).me.jid.clone(),
            lock,
            after_unlock: None,
            layers,
            sidebar_open: true,
            list_in_front: true,
            resizing: false,
            files: Default::default(),
            last_input: Instant::now(),
            settle: None,
            _subs: subs,
        };
        this.check_pairing(window, cx);
        this.focus.focus(window, cx);
        this
    }

    fn on_hub(&mut self, hub: &Entity<Hub>, event: &HubEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            HubEvent::Connection => self.check_pairing(window, cx),
            HubEvent::OpenChat(jid) => self.open_chat(jid, None, window, cx),
            // The window of a chat says it itself when it is the one in use.
            HubEvent::Notice(_) | HubEvent::Error(_) if popout::is_active(cx) => {}
            HubEvent::Held(token) if hub.read(cx).held.iter().any(|h| h.token == *token && popout::has(&h.written.chat, cx)) => {}
            HubEvent::Notice(text) => nav::toast(Toast::new(text.clone()).icon("info"), window, cx),
            HubEvent::Error(text) => nav::toast(Toast::error(text.clone()), window, cx),
            HubEvent::Held(token) => {
                let token = *token;
                let wait = Duration::from_secs(cx.settings().undo_send as u64);
                let undo = move |window: &mut Window, cx: &mut App| {
                    if let Some(written) = cx.hub().update(cx, |h, cx| h.take_back(token, cx)) {
                        nav::shell(window, cx, move |s, window, cx| {
                            s.open_chat(&written.chat, None, window, cx);
                            if let Some(c) = s.chat.clone() {
                                c.update(cx, |c, cx| c.restore(written, window, cx));
                            }
                        });
                    }
                };
                nav::toast(Toast::new("Sending").icon("paper-plane-right").lasts(wait).action("Undo", undo), window, cx);
            }
            _ => {}
        }
        let _ = hub;
        cx.notify();
    }

    fn check_pairing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hub = cx.hub();
        let now = hub.read(cx).me.jid.clone();
        if now != self.account && !std::mem::replace(&mut self.account, now).is_empty() {
            self.begin_anew(window, cx)
        }
        let h = hub.read(cx);
        let linked = !h.me.jid.is_empty();
        let wants = match &h.connection {
            Connection::Pairing { .. } | Connection::LoggedOut(_) => true,
            Connection::Online => false,
            _ => !linked,
        };
        if wants && self.onboarding.is_none() {
            self.onboarding = Some(cx.new(|cx| Onboarding::new(window, cx)));
        } else if !wants && self.onboarding.take().is_some() {
            self.focus.focus(window, cx);
        }
        cx.notify();
    }

    /// Somebody has logged out, and whoever links this computer next must not see any of it. The lists read again by
    /// themselves.
    fn begin_anew(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.layers.update(cx, |l, cx| l.close_all(window, cx));
        self.sidebar.update(cx, |s, cx| s.clear(window, cx));
        (self.chat, self.away, self.info, self.panel, self.after_unlock) = Default::default();
        self.aside.clear();
        self.show(Pane::Chats, window, cx);
    }

    /// The hub marks messages read only while this window is in front, unlocked, with the chat open.
    fn sync_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Which chat is seen is said by the window that is in front, and that may be the one of a chat.
        if !window.is_window_active() && popout::is_active(cx) {
            return;
        }
        let visible = window.is_window_active() && self.lock.is_none();
        let open = self.talk(window).filter(|_| visible).map(|c| c.read(cx).jid().to_owned());
        cx.hub().update(cx, |h, cx| h.set_open(open, cx));
        if let Some(settings) = self.settings.as_ref().filter(|_| self.pane != Pane::Settings || self.lock.is_some()) {
            settings.update(cx, |s, _| s.hush());
        }
    }

    /// The conversation on screen. The settings, and in a narrow window the list, may be in front of the one that is open.
    fn talk(&self, window: &Window) -> Option<&Entity<Conversation>> {
        let behind = is_narrow(window) && self.list_in_front;
        self.chat.as_ref().filter(|_| self.pane != Pane::Settings && !behind)
    }

    /// Why files that are dropped on the window land nowhere, if they do.
    fn no_files(&self, window: &Window, cx: &App) -> Option<String> {
        match self.talk(window) {
            Some(chat) => chat.read(cx).no_files(cx),
            None if self.chat.is_none() && self.away.is_some() => Some("This chat is in its own window. Drop the files there".into()),
            None => Some("Open a chat first, then drop the files on it".into()),
        }
    }

    fn take_files(&mut self, files: &ExternalPaths, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(why) = self.no_files(window, cx) {
            return drops::refuse(why, window, cx);
        }
        self.layers.update(cx, |l, cx| l.close_all(window, cx));
        self.uncover(cx);
        if let Some(chat) = self.chat.clone() {
            chat.update(cx, |c, cx| c.attach(files.paths().to_vec(), window, cx))
        }
    }

    fn remember_place(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (place, maximized) = match window.window_bounds() {
            WindowBounds::Windowed(b) => (Some(b), false),
            WindowBounds::Maximized(b) => (Some(b), true),
            WindowBounds::Fullscreen(_) => (None, false),
        };
        zoom::keep(window, cx);
        let scale = cx.settings().zoom;
        self.settle = Some(cx.spawn(async move |_, cx| {
            cx.background_executor().timer(Duration::from_millis(700)).await;
            cx.update(|cx| {
                change(cx, |s| {
                    s.maximized = maximized;
                    if let Some(b) = place {
                        s.window = Some([b.origin.x, b.origin.y, b.size.width, b.size.height].map(|v| f32::from(v) * scale));
                    }
                })
            });
        }));
    }

    // ---- moving around ------------------------------------------------------------------------

    pub fn open_chat(&mut self, jid: &str, at: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.lock.is_some() {
            self.after_unlock = Some((jid.to_owned(), at));
            return;
        }
        self.layers.update(cx, |l, cx| l.close_all(window, cx));
        // A notification, a search or a dialog may lead to a chat that is behind the passcode.
        let on_screen = self.chat.as_ref().is_some_and(|c| c.read(cx).jid() == jid);
        if !on_screen && self.sidebar.update(cx, |s, cx| s.guards(jid, window, cx)) {
            return self.show(Pane::Chats, window, cx);
        }
        if self.pane == Pane::Settings {
            self.pane = Pane::Chats;
        }
        self.list_in_front = false;
        if popout::has(jid, cx) {
            if at.is_some() {
                popout::raise(jid, at, None, cx);
            }
            return self.say_where(jid, window, cx);
        }
        self.away = None;
        match self.chat.clone().filter(|c| c.read(cx).jid() == jid) {
            Some(chat) => {
                self.uncover(cx);
                chat.update(cx, |c, cx| {
                    match at {
                        Some(id) => c.reveal(&id, window, cx),
                        None => c.focus_composer(window, cx),
                    };
                });
            }
            None => {
                self.info = None;
                self.set_aside(cx);
                let waiting = self.aside.iter().position(|c| c.read(cx).jid() == jid).map(|i| self.aside.remove(i));
                let chat = match waiting {
                    Some(chat) => {
                        if let Some(id) = at {
                            chat.update(cx, |c, cx| c.reveal(&id, window, cx));
                        }
                        chat
                    }
                    None => cx.new(|cx| Conversation::new(jid.to_owned(), at, window, cx)),
                };
                chat.update(cx, |c, cx| c.focus_composer(window, cx));
                self.chat = Some(chat);
            }
        }
        self.sync_open(window, cx);
        cx.notify();
    }

    // ---- chats with a window of their own -------------------------------------------------------

    /// The chat that has the place of the conversation, be it here or in a window of its own.
    pub fn here(&self, cx: &App) -> Option<String> {
        self.chat.as_ref().map(|c| c.read(cx).jid().to_owned()).or_else(|| self.away.clone())
    }

    fn say_where(&mut self, jid: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.set_aside(cx);
        self.info = None;
        self.away = Some(jid.to_owned());
        self.focus.focus(window, cx);
        self.sync_open(window, cx);
        cx.notify();
    }

    /// Gives a chat to a window of its own. False when something waits in it that cannot come along.
    pub fn lend(&mut self, jid: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let is = |c: &&Entity<Conversation>| c.read(cx).jid() == jid;
        let shown = self.chat.as_ref().filter(is).cloned();
        let known = shown.clone().or_else(|| self.aside.iter().find(is).cloned());
        if let Some(chat) = known {
            if chat.read(cx).is_busy(cx) {
                nav::toast(Toast::new("Send or remove what is waiting in this chat first").icon("info").slot("window"), window, cx);
                return false;
            }
            chat.update(cx, |c, cx| c.hand_over(cx));
        }
        if shown.is_some() {
            self.chat = None;
            self.say_where(jid, window, cx);
        }
        true
    }

    /// The window of a chat has closed. Where this one said so, there is the conversation again.
    pub fn returned(&mut self, jid: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.away.as_deref() == Some(jid) {
            self.away = None;
            match self.lock.is_some() || self.pane == Pane::Settings {
                // Not now, and not over something else either.
                true => cx.notify(),
                false => {
                    let behind = self.list_in_front;
                    self.open_chat(jid, None, window, cx);
                    self.list_in_front = behind;
                }
            }
        }
    }

    /// What stands in the place of a conversation that is in another window.
    fn elsewhere(&self, jid: &str, narrow: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = &cx.look().t;
        let name = private(&cx.hub().read(cx).name(jid), cx);
        let (go, fetch) = (jid.to_owned(), jid.to_owned());
        let back = icon_button("back", "caret-left", "Back to chats").on_bar().on_click(|_, window, cx| nav::leave_chat(window, cx));
        col()
            .size_full()
            .bg(t.chat)
            .child(bar().pl(px(EDGE) + lights_width(false, cx)).when(narrow, |el| el.child(back)))
            .child(
                col()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap(px(14.))
                    .px(px(GUTTER))
                    .pb(px(BAR))
                    .child(icon("arrow-square-out", 44., t.text3))
                    .child(div().text_center().text_size(px(16.)).line_height(px(22.)).font_weight(FontWeight::SEMIBOLD).child(words(format!("{name} is in its own window"))))
                    .child(
                        row()
                            .gap(px(8.))
                            .child(button("fetch", "Bring it back").on_click(move |_, _, cx| popout::fetch(&fetch, cx)))
                            .child(button("go", "Show the window").primary().on_click(move |_, _, cx| _ = popout::raise(&go, None, None, cx))),
                    ),
            )
            .into_any_element()
    }

    /// Closes a panel that is in the way of the conversation, before something is shown there.
    pub fn uncover(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.covered) {
            self.info = None;
            cx.notify()
        }
    }

    /// Leaves the conversation without losing what is being prepared in it.
    fn set_aside(&mut self, cx: &App) {
        if let Some(chat) = self.chat.take().filter(|c| c.read(cx).is_busy(cx)) {
            self.aside.push(chat);
        }
    }

    pub fn close_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_aside(cx);
        self.away = None;
        self.info = None;
        self.focus.focus(window, cx);
        self.sync_open(window, cx);
        cx.notify();
    }

    /// Closes the panel. The keyboard goes back to the message field beside it.
    fn close_info(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.info = None;
        if let Some(chat) = self.chat.clone() {
            chat.update(cx, |c, cx| c.focus_composer(window, cx));
        }
        cx.notify();
    }

    pub fn open_info(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if self.info.as_ref().is_some_and(|i| *i.read(cx).page() == page) {
            self.close_info(window, cx);
        } else {
            let info = cx.new(|cx| Info::new(page, window, cx));
            cx.subscribe_in(&info, window, |this, _, _: &gpui::DismissEvent, window, cx| this.close_info(window, cx)).detach();
            self.info = Some(info);
        }
        cx.notify();
    }

    pub fn show(&mut self, pane: Pane, window: &mut Window, cx: &mut Context<Self>) {
        self.pane = pane;
        self.sidebar_open = true;
        self.list_in_front |= pane != Pane::Settings;
        match pane {
            Pane::Status if self.status.is_none() => self.status = Some(cx.new(|cx| StatusPane::new(window, cx))),
            Pane::Calls if self.calls.is_none() => self.calls = Some(cx.new(|cx| CallsPane::new(window, cx))),
            Pane::Starred => self.starred = Some(cx.new(|cx| StarredPane::new(window, cx))),
            Pane::Settings if self.settings.is_none() => {
                self.settings = Some(cx.new(|cx| SettingsPane::new(Section::Account, window, cx)))
            }
            _ => {}
        }
        self.sync_open(window, cx);
        cx.notify();
    }

    pub fn open_settings(&mut self, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        self.show(Pane::Settings, window, cx);
        if let Some(s) = &self.settings {
            s.update(cx, |s, cx| s.show(section, window, cx));
        }
    }

    pub fn lock_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.lock.is_some() {
            return;
        }
        if cx.settings().lock_code.is_none() {
            nav::toast(Toast::new("Set a passcode in Settings, Privacy first").icon("lock-key"), window, cx);
            return;
        }
        self.layers.update(cx, |l, cx| l.close_all(window, cx));
        self.lock = Some(cx.new(|cx| Lock::new(window, cx)));
        cx.hub().update(cx, |h, cx| h.set_locked_up(true, cx));
        self.sync_open(window, cx);
        cx.notify();
    }

    pub fn unlock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.lock = None;
        cx.hub().update(cx, |h, cx| h.set_locked_up(false, cx));
        self.last_input = Instant::now();
        match self.chat.clone().filter(|_| self.pane != Pane::Settings) {
            Some(chat) => chat.update(cx, |c, cx| c.focus_composer(window, cx)),
            None => self.focus.focus(window, cx),
        }
        self.sync_open(window, cx);
        if let Some((jid, at)) = self.after_unlock.take() {
            self.open_chat(&jid, at, window, cx);
        }
        cx.notify();
    }

    /// Puts words into the message field of a chat, or where that finds them once the chat is shown.
    pub fn write(&mut self, jid: &str, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(chat) = self.chat.clone().filter(|c| c.read(cx).jid() == jid) {
            return chat.update(cx, |c, cx| c.insert(text, window, cx));
        }
        cx.hub().update(cx, |h, cx| {
            let Some(chat) = h.chat(jid) else { return };
            let all = if chat.draft.trim().is_empty() { text.to_owned() } else { format!("{}\n{text}", chat.draft) };
            h.set_draft(jid, &all, chat.draft_quote.as_deref(), cx)
        });
    }

    /// When something was last done, here or in the window of a chat.
    fn touched(&self) -> Instant {
        popout::last_used().map_or(self.last_input, |used| used.max(self.last_input))
    }

    /// Files, a recording or a change to a message, which would be lost if Tern closed now.
    pub fn has_unsent(&self, cx: &App) -> bool {
        self.chat.iter().chain(&self.aside).any(|c| c.read(cx).is_busy(cx)) || popout::has_unsent(cx)
    }

    /// Whether somebody is in the middle of a message, whose next key would be lost to anything that opens now.
    pub fn is_writing(&self, window: &Window, cx: &App) -> bool {
        self.chat.as_ref().is_some_and(|c| c.read(cx).is_writing(window, cx))
    }

    /// For how long nobody has touched anything, if something may open by itself at all: not during a call, over
    /// unfinished work, the lock or another layer, and not where nobody sees it.
    pub fn idle(&self, window: &Window, cx: &App) -> Option<Duration> {
        let free = self.lock.is_none() && self.onboarding.is_none() && !is_covered(window);
        let calm = !self.has_unsent(cx) && cx.hub().read(cx).call.is_none();
        (free && calm && crate::platform::is_visible(window)).then(|| self.touched().elapsed())
    }

    fn current(&self, cx: &App) -> Option<std::sync::Arc<Chat>> {
        let jid = self.chat.as_ref()?.read(cx).jid().to_owned();
        cx.hub().read(cx).chat(&jid)
    }

    fn step(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let list = self.sidebar.read(cx).visible(cx);
        if list.is_empty() {
            return;
        }
        let now = self.here(cx).and_then(|here| list.iter().position(|j| *j == here));
        let next = now.map_or(0, |i| (i as isize + by).rem_euclid(list.len() as isize) as usize);
        let jid = list[next].clone();
        self.open_chat(&jid, None, window, cx);
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.lock.is_some() || self.layers.update(cx, |l, cx| l.close_top(window, cx)) {
            return;
        }
        // The chat and its panel are not on screen behind the settings, so Escape is not about them.
        if self.pane != Pane::Settings {
            if let Some(chat) = self.chat.clone()
                && chat.update(cx, |c, cx| c.escape(window, cx))
            {
                return;
            }
            // A page inside the panel, or an edit in it, comes before the panel itself.
            if let Some(info) = self.info.clone() {
                if !info.update(cx, |i, cx| i.escape(window, cx)) {
                    self.close_info(window, cx);
                }
                return cx.notify();
            }
        }
        if self.pane != Pane::Chats {
            self.show(Pane::Chats, window, cx);
        }
        cx.notify();
    }

    fn with_chat(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&Chat) -> Command) {
        if let Some(c) = self.current(cx) {
            let command = f(&c);
            // A channel can be muted. It is in no list that it could be pinned in or put away from.
            if !c.is_channel() || matches!(command, Command::Mute { .. }) {
                cx.hub().read(cx).send(command);
            }
        }
    }

    // ---- drawing ------------------------------------------------------------------------------

    fn list_column(&self) -> AnyElement {
        match self.pane {
            Pane::Chats | Pane::Settings => self.sidebar.clone().into_any_element(),
            Pane::Status => self.status.clone().map_or_else(|| div().into_any_element(), |v| v.into_any_element()),
            Pane::Calls => self.calls.clone().map_or_else(|| div().into_any_element(), |v| v.into_any_element()),
            Pane::Starred => self.starred.clone().map_or_else(|| div().into_any_element(), |v| v.into_any_element()),
        }
    }

    fn welcome(&self, cx: &App) -> impl IntoElement {
        let t = &cx.look().t;
        col().size_full().bg(t.chat).child(bar()).child(
            col()
                .flex_1()
                .items_center()
                .justify_center()
                .gap(px(14.))
                .pb(px(BAR))
                .child(icon("chats-circle", 44., t.text3))
                .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child("Pick a chat to start"))
                .child(
                    row().gap(px(24.)).text_color(t.text2).children(
                        [(keys::of::<OpenPalette>(cx), "goes to any chat"), (keys::of::<NewChat>(cx), "starts a new one")]
                            .into_iter()
                            .filter(|(keys, _)| !keys.is_empty())
                            .map(|(keys, what)| row().gap(px(8.)).child(keycap(keys, cx)).child(what)),
                    ),
                ),
        )
    }

    /// The menu of the whole app, from the list's header.
    pub fn app_menu(at: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let discreet = cx.settings().discreet;
        let menu = Menu::new()
            .item("users-three", "New group", |w, cx| w.dispatch_action(Box::new(NewGroup), cx))
            .keys(&keys::of::<NewGroup>(cx))
            .item("star", "Starred messages", |w, cx| w.dispatch_action(Box::new(ShowStarred), cx))
            .line()
            .item("eye-slash", "Discreet mode", |w, cx| w.dispatch_action(Box::new(ToggleDiscreet), cx))
            .checked(discreet)
            .item("lock-key", "Lock", |w, cx| w.dispatch_action(Box::new(LockNow), cx))
            .keys(&keys::of::<LockNow>(cx))
            .line()
            .item("palette", "Appearance", |w, cx| w.dispatch_action(Box::new(OpenStudio), cx))
            .item("keyboard", "Keyboard shortcuts", |w, cx| w.dispatch_action(Box::new(OpenShortcuts), cx))
            .item("gear-six", "Settings", |w, cx| w.dispatch_action(Box::new(OpenSettings), cx))
            .keys(&keys::of::<OpenSettings>(cx));
        nav::menu(menu, at, window, cx);
    }
}

impl Pane {
    /// The shortcut that leads there.
    fn keys(self, cx: &App) -> gpui::SharedString {
        match self {
            Pane::Chats => keys::of::<ShowChats>(cx),
            Pane::Status => keys::of::<ShowStatus>(cx),
            Pane::Calls => keys::of::<ShowCalls>(cx),
            Pane::Starred => keys::of::<ShowStarred>(cx),
            Pane::Settings => keys::of::<OpenSettings>(cx),
        }
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = self.pane == Pane::Settings;
        let narrow = is_narrow(window);
        let list_in_front = self.list_in_front || (self.chat.is_none() && self.away.is_none());
        let motion = cx.look().a.motion.panel;
        let info = self.info.clone().filter(|_| !settings);
        if info.is_some() {
            self.panel = info.clone();
        }
        // The panel takes its room little by little, and the conversation gives it little by little.
        let glide = cx.look().transition(if motion == Effect::None { 0 } else { 210 });
        let sample = Presence::new("info-panel", info.is_some()).transition(glide).sample(window, cx);
        if !sample.should_render() {
            self.panel = None;
        }
        let panel_width = if settings || narrow || self.panel.is_none() { 0. } else { (PANEL + 1.) * sample.progress.max(0.) };
        let here = Here { pane: self.pane, panel: panel_width, alone: narrow && list_in_front, talk: self.talk(window).is_some() };
        if cx.try_global::<Here>() != Some(&here) {
            cx.set_global(here);
        }
        let look = cx.look().clone();
        let t = look.t.clone();
        let base = div()
            .size_full()
            .relative()
            .bg(t.window)
            .text_color(t.text)
            .font(super::font())
            .text_size(px(13.))
            .line_height(px(18.));

        // Nothing of the app is even drawn while it is locked.
        if let Some(lock) = &self.lock {
            return base.child(lock.clone()).into_any_element();
        }
        if let Some(first) = &self.onboarding {
            return base
                .id("pairing")
                .role(Role::Group)
                .aria_label("Link your phone")
                // Without this Tab would lead nowhere.
                .track_focus(&self.focus)
                .key_context("Tern")
                .on_action(cx.listener(|_, _: &Quit, _, cx| cx.quit()))
                .child(first.clone())
                .child(self.layers.clone())
                .into_any_element();
        }

        let nav = nav_style(window, cx);
        let width = cx.settings().sidebar_width.clamp(260., 460.);
        let show_list = !settings && if narrow { list_in_front } else { self.sidebar_open };
        let show_main = settings || !narrow || !list_in_front;
        let rail_width = match nav {
            NavStyle::Rail => RAIL,
            NavStyle::Labels => WIDE_RAIL,
            NavStyle::Bottom => 0.,
        };
        let view = f32::from(window.viewport_size().width);
        let room = view - rail_width - if show_list { width + 1. } else { 0. };
        // A new version is offered below the list, or on the rail while there is none.
        let strip = if show_list { update::strip(if narrow { view - rail_width } else { width }, window, cx) } else { None };
        let on_rail = if settings { super::settings::icons_only(window, cx) } else { !show_list };
        // Where both do not fit, the panel takes the place of the conversation until it is closed.
        let instead = info.is_some() && room < TALK + PANEL;
        self.covered = instead;

        let main = if settings {
            self.settings.clone().map_or_else(|| div().into_any_element(), |s| s.into_any_element())
        } else if let Some(chat) = &self.chat {
            chat.clone().into_any_element()
        } else if let Some(jid) = self.away.clone() {
            self.elsewhere(&jid, narrow, cx)
        } else {
            self.welcome(cx).into_any_element()
        };
        let resizing = self.resizing;
        let target = (self.files.are_here(cx) && !self.layers.read(cx).takes_files()).then(|| {
            // Beside the list and the panel, or over the list where that is all there is.
            let from = rail_width + if show_list && show_main { width + 1. } else { 0. };
            let to = if instead { 0. } else { panel_width };
            drops::target((from, to), self.no_files(window, cx), cx.listener(Self::take_files), &look, cx)
        });

        base.track_focus(&self.focus)
            .key_context("Tern")
            .on_action(cx.listener(|_, _: &OpenPalette, window, cx| {
                let view = cx.new(|cx| palette::Palette::new(window, cx));
                nav::dialog(view, window, cx)
            }))
            .on_action(cx.listener(|this, _: &SearchAll, window, cx| {
                this.show(Pane::Chats, window, cx);
                this.sidebar.update(cx, |s, cx| s.focus_search(window, cx))
            }))
            .on_action(cx.listener(|this, _: &SearchChat, window, cx| match this.chat.clone() {
                Some(c) => {
                    this.uncover(cx);
                    c.update(cx, |c, cx| c.search(window, cx))
                }
                None => this.sidebar.update(cx, |s, cx| s.focus_search(window, cx)),
            }))
            .on_action(cx.listener(|this, _: &GoToDay, window, cx| {
                if let Some(c) = this.chat.clone() {
                    this.uncover(cx);
                    c.update(cx, |c, cx| c.dates(None, None, window, cx))
                }
            }))
            .on_action(cx.listener(|_, _: &NewChat, window, cx| dialogs::new_chat(window, cx)))
            .on_action(cx.listener(|_, _: &NewGroup, window, cx| dialogs::new_group(window, cx)))
            .on_action(cx.listener(|this, _: &NextChat, window, cx| this.step(1, window, cx)))
            .on_action(cx.listener(|this, _: &PreviousChat, window, cx| this.step(-1, window, cx)))
            .on_action(cx.listener(|this, _: &NextUnread, window, cx| {
                let next = cx.hub().read(cx).chats.iter().find(|c| !c.archived && !c.locked && (c.unread > 0 || c.marked_unread)).map(|c| c.jid.clone());
                match next {
                    Some(jid) => this.open_chat(&jid, None, window, cx),
                    None => nav::toast(Toast::new("You are all caught up"), window, cx),
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleInfo, window, cx| {
                if let Some(c) = this.current(cx) {
                    this.open_info(Page::Chat(c.jid.clone()), window, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &ArchiveChat, _, cx| {
                this.with_chat(cx, |c| Command::Archive { chat: c.jid.clone(), on: !c.archived })
            }))
            .on_action(cx.listener(|this, _: &PinChat, _, cx| {
                this.with_chat(cx, |c| Command::PinChat { chat: c.jid.clone(), on: c.pinned == 0 })
            }))
            .on_action(cx.listener(|this, _: &MuteChat, _, cx| {
                this.with_chat(cx, |c| Command::Mute { chat: c.jid.clone(), until: if c.is_muted(now()) { 0 } else { i64::MAX } })
            }))
            .on_action(cx.listener(|this, _: &MarkUnread, window, cx| {
                if this.current(cx).is_some_and(|c| !c.is_channel()) {
                    this.with_chat(cx, |c| Command::MarkUnread(c.jid.clone()));
                    this.close_chat(window, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| this.show(Pane::Settings, window, cx)))
            .on_action(cx.listener(|this, _: &OpenStudio, window, cx| this.open_settings(Section::Appearance, window, cx)))
            .on_action(cx.listener(|this, _: &OpenShortcuts, window, cx| this.open_settings(Section::Shortcuts, window, cx)))
            .on_action(cx.listener(|this, _: &LockNow, window, cx| this.lock_now(window, cx)))
            .on_action(cx.listener(|_, _: &ToggleDiscreet, _, cx| cx.defer(|cx| change(cx, |s| s.discreet = !s.discreet))))
            .on_action(cx.listener(|this, _: &ToggleSidebar, window, cx| {
                if is_narrow(window) {
                    this.list_in_front = !this.list_in_front;
                    this.sync_open(window, cx);
                } else {
                    this.sidebar_open = !this.sidebar_open;
                }
                cx.notify()
            }))
            .on_action(cx.listener(|_, _: &ZoomIn, window, cx| zoom::by(1, window, cx)))
            .on_action(cx.listener(|_, _: &ZoomOut, window, cx| zoom::by(-1, window, cx)))
            .on_action(cx.listener(|_, _: &ZoomReset, window, cx| zoom::by(0, window, cx)))
            .on_action(cx.listener(|this, _: &ShowChats, window, cx| this.show(Pane::Chats, window, cx)))
            .on_action(cx.listener(|this, _: &ShowStatus, window, cx| this.show(Pane::Status, window, cx)))
            .on_action(cx.listener(|this, _: &ShowCalls, window, cx| this.show(Pane::Calls, window, cx)))
            .on_action(cx.listener(|this, _: &ShowStarred, window, cx| this.show(Pane::Starred, window, cx)))
            .on_action(cx.listener(|this, _: &Close, window, cx| this.close(window, cx)))
            .on_action(cx.listener(|_, _: &Quit, _, cx| cx.quit()))
            .capture_any_mouse_down(cx.listener(|this, _, _, _| this.last_input = Instant::now()))
            .capture_key_down(cx.listener(|this, _, _, _| this.last_input = Instant::now()))
            .on_mouse_move(cx.listener(move |this, e: &MouseMoveEvent, _, cx| {
                this.last_input = Instant::now();
                // The button may have been let go over something that kept it to itself.
                if this.resizing && e.pressed_button != Some(MouseButton::Left) {
                    this.resizing = false;
                    return cx.notify();
                }
                if this.resizing {
                    let w = (f32::from(e.position.x) - rail_width).clamp(260., 460.).round();
                    cx.defer(move |cx| change(cx, move |s| s.sidebar_width = w));
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, cx| {
                if std::mem::take(&mut this.resizing) {
                    cx.notify()
                }
            }))
            .on_drag_move(cx.listener(|this, _: &DragMoveEvent<ExternalPaths>, _, cx| {
                this.files.moved();
                cx.notify()
            }))
            // The target takes them once it is there, also when something else is open above the conversation.
            .on_drop(cx.listener(Self::take_files))
            .child(
                div()
                    .size_full()
                    .flex()
                    .when(nav != NavStyle::Bottom, |el| el.child(rail(nav == NavStyle::Labels, on_rail, cx)))
                    .when(show_list, |el| {
                        el.child(
                            col()
                                .flex_none()
                                .h_full()
                                .map(|el| if narrow { el.flex_1().min_w_0() } else { el.w(px(width)) })
                                .bg(t.sidebar)
                                .child(div().flex_1().min_h_0().child(self.list_column()))
                                .children(strip)
                                .children(bottom_bar(cx)),
                        )
                        .when(!narrow, |el| {
                            el.child(
                                div()
                                    .id("resize")
                                    .relative()
                                    .flex_none()
                                    .w(px(1.))
                                    .h_full()
                                    .bg(if resizing { t.accent } else { t.line })
                                    .child(
                                        div()
                                            .id("resize-grip")
                                            .absolute()
                                            .left(px(-3.))
                                            .w(px(7.))
                                            .h_full()
                                            .occlude()
                                            .cursor(CursorStyle::ResizeColumn)
                                            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                                                this.resizing = true;
                                                cx.notify()
                                            })),
                                    ),
                            )
                        })
                    })
                    .when(show_main, |el| {
                        if let Some(info) = info.filter(|_| instead) {
                            let panel = div().flex_1().min_w_0().h_full().bg(t.panel).child(info.clone());
                            return el.child(crate::motion::enter(panel, ("info", info.entity_id()), motion, 1., 200, &look));
                        }
                        let beside = self.panel.clone().filter(|_| panel_width > 0.).map(|panel| {
                            // Always laid out at its full width, and uncovered from the side.
                            let whole = div().absolute().top_0().left_0().h_full().w(px(PANEL + 1.)).border_l_1().border_color(t.line).bg(t.panel).child(panel);
                            div().relative().flex_none().h_full().w(px(panel_width)).overflow_hidden().child(whole)
                        });
                        el.child(div().flex_1().min_w_0().h_full().child(main)).children(beside)
                    }),
            )
            .child(self.layers.clone())
            .children(target)
            // Above everything that floats: the window can always be moved out of the way or closed.
            .child(deferred(window_buttons(self.layers.read(cx).is_full(), window, cx)).with_priority(60))
            .into_any_element()
    }
}

/// Called when somebody goes to another window, perhaps to fetch a file. After a key was pressed the pointer is over
/// nothing for GPUI until it moves here, and files that are dragged along do not count as that: they would fall
/// through everything they are dropped on.
pub fn let_files_in(window: &mut Window, cx: &mut App) {
    let moved = MouseMoveEvent { position: window.mouse_position(), pressed_button: None, modifiers: Default::default() };
    window.dispatch_event(gpui::PlatformInput::MouseMove(moved), cx);
}

/// A window too narrow for the list and the conversation side by side.
pub fn is_narrow(window: &Window) -> bool {
    window.viewport_size().width < px(760.)
}

/// The navigation as it is in this window: beside its words there would be too little room for anything else in a
/// narrow one, which has the icons alone.
pub fn nav_style(window: &Window, cx: &App) -> NavStyle {
    match cx.look().a.nav {
        NavStyle::Labels if is_narrow(window) => NavStyle::Rail,
        style => style,
    }
}

/// Closing hides to the tray when that is wanted, so messages keep arriving. Every way of closing the
/// window comes here: its buttons, Alt+F4 and the taskbar.
pub fn close_window(window: &mut Window, cx: &mut App) {
    if popout::is_one(window, cx) {
        return window.defer(cx, popout::close);
    }
    match crate::platform::handle(window).filter(|_| cx.settings().close_to_tray) {
        Some(handle) => cx.spawn(async move |_| crate::platform::hide(handle)).detach(),
        None => cx.quit(),
    }
}

/// Brings the window to the front from wherever it is: behind others, minimised or in the tray.
pub fn bring_back(window: &mut Window, cx: &mut App) {
    if let Some(handle) = crate::platform::handle(window) {
        cx.spawn(async move |_| crate::platform::show(handle)).detach();
    }
    window.activate_window();
}

/// [`bring_back`], or away into the tray when it is in front already.
pub fn show_or_hide(window: &mut Window, cx: &mut App) {
    match crate::platform::handle(window).filter(|_| crate::platform::is_in_front(window)) {
        Some(handle) => cx.spawn(async move |_| crate::platform::hide(handle)).detach(),
        None => bring_back(window, cx),
    }
}

/// Slack's rail is dark in a light theme. What stands on such a rail is drawn in white.
fn for_rail(t: &mut crate::theme::Tokens) {
    if crate::theme::contrast(t.rail, t.text) < 4.5 {
        let white = gpui::white();
        t.text = white;
        t.text2 = white.opacity(0.78);
        t.accent_ink = white;
        t.accent = white;
        t.hover = white.opacity(0.1);
        t.selected = white.opacity(0.2);
        t.line = white.opacity(0.12);
    }
}

// ---- window buttons -------------------------------------------------------------------------------

/// The buttons of the window in the chosen style, in their corner. `dark` when what is behind them is
/// dark whatever the look is, such as a picture shown large.
pub fn window_buttons(dark: bool, window: &Window, cx: &App) -> gpui::Div {
    let look = cx.look();
    match look.a.controls {
        Controls::Windows => {
            let mut t = look.t.clone();
            if dark {
                (t.text2, t.press) = (gpui::white().opacity(0.85), gpui::white().opacity(0.16));
            }
            div().absolute().top_0().right_0().child(captions(&t, window))
        }
        Controls::Mac => {
            // Centred over an icon rail; otherwise on the gutter, as in every Mac app.
            let left = if nav_style(window, cx) == NavStyle::Rail { (RAIL - LIGHTS) / 2. } else { GUTTER };
            div().absolute().top(px((BAR - 12.) / 2.)).left(px(left)).child(lights())
        }
    }
}

/// Close, minimise and zoom as macOS draws them. The glyphs appear when the group is hovered.
pub fn lights() -> gpui::Div {
    let dot = |id: &'static str, label: &'static str, color: u32, glyph: &'static str| {
        div()
            .id(id)
            .size(px(12.))
            .rounded(px(6.))
            .bg(gpui::rgb(color))
            .border_1()
            .border_color(gpui::black().opacity(0.14))
            .flex()
            .items_center()
            .justify_center()
            .role(Role::Button)
            .aria_label(label)
            .child(div().opacity(0.).group_hover("lights", |s| s.opacity(1.)).child(icon(glyph, 8., gpui::black().opacity(0.62))))
    };
    row()
        .group("lights")
        .gap(px(8.))
        .occlude()
        .child(dot("close", "Close", 0xff5f57, "x-bold").on_click(|_, window, cx| close_window(window, cx)))
        .child(dot("minimise", "Minimise", 0xfebc2e, "minus-bold").on_click(|_, window, _| window.minimize_window()))
        .child(dot("zoom", "Zoom", 0x28c840, "arrows-out-simple-bold").on_click(|_, window, _| window.zoom_window()))
}

/// Minimise, maximise and close as Windows has them, as high as the headers they stand beside, so that
/// their glyphs are on one line with the other controls and the corner of a maximised window is close.
///
/// Windows itself acts on these areas, which is also what shows the snap layouts of Windows 11 over the
/// middle one, so they need no handlers.
fn captions(t: &crate::theme::Tokens, window: &Window) -> gpui::Div {
    let (ink, press) = (t.text2, t.press);
    let one = |id: &'static str, label: &'static str, glyph: &'static str, area: WindowControlArea| {
        let close = area == WindowControlArea::Close;
        div()
            .id(id)
            .group(id)
            .relative()
            .w(px(CAPTION))
            .h(px(BAR))
            .occlude()
            .window_control_area(area)
            .role(Role::Button)
            .aria_label(label)
            .hover(move |s| if close { s.bg(gpui::rgb(0xc42b1c)) } else { s.bg(press) })
            // A glyph cannot change its colour with the button, so close has a second, white one.
            .child(centred(icon(glyph, 15., ink)).when(close, |el| el.group_hover(id, |s| s.opacity(0.))))
            .when(close, |el| el.child(centred(icon(glyph, 15., gpui::white())).opacity(0.).group_hover(id, |s| s.opacity(1.))))
    };
    row()
        .child(one("minimise", "Minimise", "minus", WindowControlArea::Min))
        // The installer has only one size.
        .when(window.is_resizable(), |el| {
            el.child(one("maximise", "Maximise", if window.is_maximized() { "copy-simple" } else { "square" }, WindowControlArea::Max))
        })
        .child(one("close", "Close", "x", WindowControlArea::Close))
}

// ---- navigation -----------------------------------------------------------------------------------

fn nav_items(cx: &App) -> [(Pane, &'static str, &'static str, u32); 4] {
    [
        (Pane::Chats, "chat-circle-dots", "Chats", cx.hub().read(cx).unread_total()),
        (Pane::Status, "circle-dashed", "Updates", 0),
        (Pane::Calls, "phone", "Calls", 0),
        (Pane::Starred, "star", "Starred", 0),
    ]
}

fn nav_button((to, glyph, label, badge): (Pane, &str, &'static str, u32), wide: bool, on_rail: bool, cx: &App) -> AnyElement {
    let mut t = cx.look().t.clone();
    if on_rail {
        for_rail(&mut t);
    }
    let on = cx.try_global::<Here>().is_some_and(|h| h.pane == to);
    let name = if on { format!("{glyph}-fill") } else { glyph.to_owned() };
    div()
        .id(label)
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .h(px(40.))
        .rounded(px(10.))
        .border_1()
        .border_color(gpui::transparent_black())
        .map(|el| if wide { el.w_full().px(px(11.)).gap(px(12.)) } else { el.w(px(48.)).justify_center() })
        .when(on, |el| el.bg(t.selected))
        .when(!on, |el| el.hover(move |s| s.bg(t.hover)))
        .cursor_pointer()
        .occlude()
        .tab_index(0)
        .focus_visible(ring(t.accent_ink))
        .role(Role::Tab)
        .aria_label(if badge > 0 { format!("{label}, {} unread", fmt::badge(badge)) } else { label.to_owned() })
        .aria_selected(on)
        .child(icon(name, 22., if on { t.accent_ink } else { t.text2 }))
        .when(wide, |el| {
            el.child(grow().text_color(if on { t.text } else { t.text2 }).font_weight(if on { FontWeight::SEMIBOLD } else { FontWeight::NORMAL }).child(label))
        })
        .when(badge > 0, |el| {
            let c = count(badge, false, cx);
            el.child(if wide { c } else { c.absolute().top(px(-1.)).right(px(0.)).min_w(px(17.)).h(px(17.)).line_height(px(17.)).text_size(px(10.)) })
        })
        .when(!wide, |el| el.tooltip(tip(label, Some(&to.keys(cx)))))
        .on_click(move |_, window, cx| nav::shell(window, cx, move |s, window, cx| s.show(to, window, cx)))
        .into_any_element()
}

/// `news` is whether a new version is offered here.
fn rail(wide: bool, news: bool, cx: &App) -> impl IntoElement {
    let look = cx.look();
    let mut t = look.t.clone();
    for_rail(&mut t);
    let hub = cx.hub();
    let (me, face) = (&hub.read(cx).me, &hub.read(cx).face);
    // The first icon is on the line of the headers. With the lights of macOS above it, one line lower.
    let top = (BAR - 40.) / 2. + if look.a.controls == Controls::Mac { BEAT } else { 0. };
    let side = px(if wide { 12. } else { (RAIL - 1. - 48.) / 2. });
    col()
        .flex_none()
        .h_full()
        .w(px(if wide { WIDE_RAIL } else { RAIL }))
        .bg(t.rail)
        .border_r_1()
        .border_color(t.line)
        .window_control_area(WindowControlArea::Drag)
        .child(
            col()
                .id("nav")
                .pt(px(top))
                .px(side)
                .gap(px(BEAT - 40.))
                .role(Role::TabList)
                .children(nav_items(cx).into_iter().map(|item| nav_button(item, wide, true, cx))),
        )
        .child(grow())
        .child(
            col()
                .px(side)
                .pb(px((FOOT - 40.) / 2.))
                .gap(px(BEAT - 40.))
                .children(update::on_rail(wide, cx).filter(|_| news))
                .child(nav_button((Pane::Settings, "gear-six", "Settings", 0), wide, true, cx))
                .child(me_button(&me.jid, &me.name, face.as_deref(), wide, &t, cx)),
        )
}

/// My picture, which opens a card about me and this account.
fn me_button(jid: &str, name: &str, face: Option<&str>, wide: bool, t: &crate::theme::Tokens, cx: &App) -> impl IntoElement {
    let hover = t.hover;
    let at = std::rc::Rc::new(std::cell::Cell::new(Bounds::default()));
    let spot = at.clone();
    row()
        .id("me")
        .relative()
        .h(px(40.))
        .rounded(px(10.))
        .border_1()
        .border_color(gpui::transparent_black())
        .map(|el| if wide { el.w_full().px(px(5.)).gap(px(10.)) } else { el.w(px(48.)).justify_center() })
        .occlude()
        .cursor_pointer()
        .tab_index(0)
        .focus_visible(ring(t.accent_ink))
        .hover(move |s| s.bg(hover))
        .role(Role::Button)
        .aria_label("Your profile")
        .when(!wide, |el| el.tooltip(tip("Your profile", None)))
        .child(gpui::canvas(move |b, _, _| spot.set(b), |_, _, _, _| {}).absolute().top_0().left_0().size_full())
        .child(avatar(jid, name, face, 32.))
        .when(wide, |el| el.child(grow().overflow_hidden().whitespace_nowrap().text_ellipsis().text_color(t.text).child(shown(name, cx))))
        .on_click(move |_, window, cx| profile::open(at.get(), window, cx))
}

/// The navigation at the bottom of the leftmost column; nothing in the other styles. Whoever draws
/// that column ends it with this, so the way to the rest of the app is on every page.
pub fn bottom_bar(cx: &App) -> Option<AnyElement> {
    let look = cx.look();
    if look.a.nav != NavStyle::Bottom {
        return None;
    }
    let bar = row()
        .id("nav")
        .flex_none()
        .w_full()
        .justify_around()
        .h(px(FOOT))
        .px(px(8.))
        .border_t_1()
        .border_color(look.t.line)
        .role(Role::TabList)
        .children(nav_items(cx).into_iter().chain([(Pane::Settings, "gear-six", "Settings", 0)]).map(|item| nav_button(item, false, false, cx)));
    Some(bar.into_any_element())
}

fn centred(child: impl IntoElement) -> gpui::Div {
    div().absolute().top_0().left_0().size_full().flex().items_center().justify_center().child(child)
}

/// Space the header of the rightmost column leaves for the window buttons.
pub fn captions_width(cx: &App) -> Pixels {
    px(if cx.look().a.controls == Controls::Windows { 3. * CAPTION } else { 0. })
}

/// [`captions_width`] for the conversation, which is not the rightmost column while a panel is open.
pub fn chat_captions_width(cx: &App) -> Pixels {
    let panel = cx.try_global::<Here>().map_or(0., |h| h.panel);
    (captions_width(cx) - px(panel)).max(px(0.))
}

/// Space the header of the list leaves for the window buttons, when it is the only column.
pub fn list_captions_width(cx: &App) -> Pixels {
    if cx.try_global::<Here>().is_some_and(|h| h.alone) { captions_width(cx) } else { px(0.) }
}

/// Whether the main window shows a conversation. Only for use while drawing.
pub fn has_talk(cx: &App) -> bool {
    cx.try_global::<Here>().is_some_and(|h| h.talk)
}

/// Space the header of the leftmost column leaves for the lights of macOS. With a rail they are on the
/// rail, except above something that covers the whole window (`over_all`).
pub fn lights_width(over_all: bool, cx: &App) -> Pixels {
    let look = cx.look();
    let here = look.a.controls == Controls::Mac && (over_all || look.a.nav == NavStyle::Bottom);
    px(if here { LIGHTS + GUTTER } else { 0. })
}
