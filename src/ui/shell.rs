//! The window: title bar, navigation, the list at the left, the conversation, and what floats above.

use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, AppContext, Bounds, Context, CursorStyle, Entity, ExternalPaths, FocusHandle, Focusable, FontWeight,
    InteractiveElement, IntoElement, MouseButton, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Render, Role,
    StatefulInteractiveElement, Styled, Subscription, Task, Window, WindowBounds, WindowControlArea, canvas, div,
    prelude::FluentBuilder, px,
};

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
use crate::theme::{ActiveLook, Controls, NavStyle};
use crate::wa::Command;

/// Height of the strip at the top of every column that also drags the window.
pub const BAR: f32 = 56.;
const RAIL: f32 = 72.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pane {
    Chats,
    Status,
    Calls,
    Starred,
    Settings,
}

pub struct Shell {
    focus: FocusHandle,
    pane: Pane,
    pub sidebar: Entity<Sidebar>,
    status: Option<Entity<StatusPane>>,
    calls: Option<Entity<CallsPane>>,
    starred: Option<Entity<StarredPane>>,
    settings: Option<Entity<SettingsPane>>,
    pub chat: Option<Entity<Conversation>>,
    info: Option<Entity<Info>>,
    onboarding: Option<Entity<Onboarding>>,
    lock: Option<Entity<Lock>>,
    pub layers: Entity<Layers>,
    sidebar_open: bool,
    resizing: bool,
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
            cx.observe_window_activation(window, |this, window, cx| this.sync_open(window, cx)),
            cx.observe_window_appearance(window, |_, _, cx| cx.defer(apply_look)),
            cx.observe_window_bounds(window, |this, window, cx| this.remember_place(window, cx)),
        ];
        let lock = cx.settings().lock_code.is_some().then(|| cx.new(|cx| Lock::new(window, cx)));
        // Locks after a while without input, checked often enough to feel exact.
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(15)).await;
                let alive = this.update_in(cx, |this, window, cx| {
                    let s = cx.settings();
                    let after = Duration::from_secs(s.lock_after as u64 * 60);
                    if s.lock_code.is_some() && s.lock_after > 0 && this.last_input.elapsed() >= after {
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
            info: None,
            onboarding: None,
            lock,
            layers,
            sidebar_open: true,
            resizing: false,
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
            HubEvent::Notice(text) => nav::toast(Toast::new(text.clone()).icon("info"), window, cx),
            HubEvent::Error(text) => nav::toast(Toast::error(text.clone()), window, cx),
            HubEvent::Held(token) => {
                let token = *token;
                let wait = Duration::from_secs(cx.settings().undo_send as u64);
                let undo = move |window: &mut Window, cx: &mut App| {
                    if let Some((chat, text)) = cx.hub().update(cx, |h, cx| h.take_back(token, cx)) {
                        nav::shell(window, cx, move |s, window, cx| {
                            s.open_chat(&chat, None, window, cx);
                            if let Some(c) = s.chat.clone() {
                                c.update(cx, |c, cx| c.insert(&text, window, cx));
                            }
                        });
                    }
                };
                nav::toast(Toast::new("Message sent").icon("paper-plane-right").lasts(wait).action("Undo", undo), window, cx);
            }
            _ => {}
        }
        let _ = hub;
        cx.notify();
    }

    fn check_pairing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hub = cx.hub();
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

    /// The hub marks messages read only while this window is in front, unlocked, with the chat open.
    fn sync_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let visible = window.is_window_active() && self.lock.is_none() && self.pane != Pane::Settings;
        let open = self.chat.as_ref().filter(|_| visible).map(|c| c.read(cx).jid().to_owned());
        cx.hub().update(cx, |h, cx| h.set_open(open, cx));
    }

    fn remember_place(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (place, maximized) = match window.window_bounds() {
            WindowBounds::Windowed(b) => (Some(b), false),
            WindowBounds::Maximized(b) => (Some(b), true),
            WindowBounds::Fullscreen(_) => (None, false),
        };
        self.settle = Some(cx.spawn(async move |_, cx| {
            cx.background_executor().timer(Duration::from_millis(700)).await;
            cx.update(|cx| {
                change(cx, |s| {
                    s.maximized = maximized;
                    if let Some(b) = place {
                        s.window = Some([b.origin.x.into(), b.origin.y.into(), b.size.width.into(), b.size.height.into()]);
                    }
                })
            });
        }));
    }

    // ---- moving around ------------------------------------------------------------------------

    pub fn open_chat(&mut self, jid: &str, at: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.layers.update(cx, |l, cx| l.close_all(window, cx));
        if self.pane == Pane::Settings {
            self.pane = Pane::Chats;
        }
        match self.chat.clone().filter(|c| c.read(cx).jid() == jid) {
            Some(chat) => {
                chat.update(cx, |c, cx| {
                    match at {
                        Some(id) => c.reveal(&id, window, cx),
                        None => c.focus_composer(window, cx),
                    };
                });
            }
            None => {
                self.info = None;
                let chat = cx.new(|cx| Conversation::new(jid.to_owned(), at, window, cx));
                chat.update(cx, |c, cx| c.focus_composer(window, cx));
                self.chat = Some(chat);
            }
        }
        self.sync_open(window, cx);
        cx.notify();
    }

    pub fn close_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.chat = None;
        self.info = None;
        self.focus.focus(window, cx);
        self.sync_open(window, cx);
        cx.notify();
    }

    pub fn open_info(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if self.info.as_ref().is_some_and(|i| *i.read(cx).page() == page) {
            self.info = None;
        } else {
            let info = cx.new(|cx| Info::new(page, window, cx));
            cx.subscribe_in(&info, window, |this, _, _: &gpui::DismissEvent, _, cx| {
                this.info = None;
                cx.notify()
            })
            .detach();
            self.info = Some(info);
        }
        cx.notify();
    }

    pub fn show(&mut self, pane: Pane, window: &mut Window, cx: &mut Context<Self>) {
        self.pane = pane;
        self.sidebar_open = true;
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
        self.sync_open(window, cx);
        cx.notify();
    }

    pub fn unlock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.lock = None;
        self.last_input = Instant::now();
        self.focus.focus(window, cx);
        self.sync_open(window, cx);
        cx.notify();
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
        let now = self.chat.as_ref().and_then(|c| list.iter().position(|j| j == c.read(cx).jid()));
        let next = now.map_or(0, |i| (i as isize + by).rem_euclid(list.len() as isize) as usize);
        let jid = list[next].clone();
        self.open_chat(&jid, None, window, cx);
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.lock.is_some() || self.layers.update(cx, |l, cx| l.close_top(window, cx)) {
            return;
        }
        if let Some(chat) = self.chat.clone()
            && chat.update(cx, |c, cx| c.escape(window, cx))
        {
            return;
        }
        if self.info.take().is_none() && self.pane != Pane::Chats {
            self.show(Pane::Chats, window, cx);
        }
        cx.notify();
    }

    fn with_chat(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&Chat) -> Command) {
        if let Some(c) = self.current(cx) {
            let command = f(&c);
            cx.hub().read(cx).send(command);
        }
    }

    // ---- drawing ------------------------------------------------------------------------------

    /// Close, minimise and zoom as macOS draws them. The glyphs appear when the group is hovered.
    fn lights(&self, cx: &mut Context<Self>) -> impl IntoElement {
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
                .child(
                    div()
                        .opacity(0.)
                        .group_hover("lights", |s| s.opacity(1.))
                        .child(icon(glyph, 8., gpui::black().opacity(0.62))),
                )
        };
        row()
            .group("lights")
            .gap(px(8.))
            .occlude()
            .child(dot("close", "Close", 0xff5f57, "x-bold").on_click(|_, window, cx| close_window(window, cx)))
            .child(dot("minimise", "Minimise", 0xfebc2e, "minus-bold").on_click(|_, window, _| window.minimize_window()))
            .child(dot("zoom", "Zoom", 0x28c840, "arrows-out-simple-bold").on_click(|_, window, _| window.zoom_window()))
    }

    /// Minimise, maximise and close as Windows has them. Windows itself acts on these areas, which is
    /// also what shows the snap layouts of Windows 11 over the middle one, so they need no handlers.
    fn captions(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.look().t.clone();
        let one = |id: &'static str, label: &'static str, glyph: &'static str, area: WindowControlArea| {
            let close = area == WindowControlArea::Close;
            div()
                .id(id)
                .group(id)
                .relative()
                .w(px(46.))
                .h(px(34.))
                .occlude()
                .window_control_area(area)
                .role(Role::Button)
                .aria_label(label)
                .hover(move |s| if close { s.bg(gpui::rgb(0xc42b1c)) } else { s.bg(t.press) })
                // A glyph cannot change its colour with the button, so close has a second, white one.
                .child(centred(icon(glyph, 12., t.text2)).when(close, |el| el.group_hover(id, |s| s.opacity(0.))))
                .when(close, |el| el.child(centred(icon(glyph, 12., gpui::white())).opacity(0.).group_hover(id, |s| s.opacity(1.))))
        };
        row()
            .child(one("minimise", "Minimise", "minus", WindowControlArea::Min))
            .child(one("maximise", "Maximise", if window.is_maximized() { "copy-simple" } else { "square" }, WindowControlArea::Max))
            .child(one("close", "Close", "x", WindowControlArea::Close))
    }

    fn nav_items(&self, cx: &App) -> Vec<(Pane, &'static str, &'static str, u32)> {
        let unread = cx.hub().read(cx).unread_total();
        vec![
            (Pane::Chats, "chat-circle-dots", "Chats", unread),
            (Pane::Status, "circle-dashed", "Status", 0),
            (Pane::Calls, "phone", "Calls", 0),
            (Pane::Starred, "star", "Starred", 0),
        ]
    }

    fn nav_button(&self, pane: Pane, glyph: &str, label: &'static str, badge: u32, wide: bool, on_rail: bool, cx: &mut Context<Self>) -> AnyElement {
        let mut t = cx.look().t.clone();
        if on_rail {
            for_rail(&mut t);
        }
        let on = self.pane == pane;
        let name = if on { format!("{glyph}-fill") } else { glyph.to_owned() };
        let number = Pane::ORDER.iter().position(|p| *p == pane).map(|i| format!("Ctrl+{}", i + 1));
        div()
            .id(label)
            .relative()
            .flex()
            .items_center()
            .h(px(40.))
            .rounded(px(10.))
            .border_1()
            .border_color(gpui::transparent_black())
            .map(|el| if wide { el.w_full().px(px(12.)).gap(px(12.)) } else { el.w(px(48.)).justify_center() })
            .when(on, |el| el.bg(t.selected))
            .when(!on, |el| el.hover(move |s| s.bg(t.hover)))
            .cursor_pointer()
            .occlude()
            .tab_index(0)
            .focus_visible(move |s| s.border_color(t.accent))
            .role(Role::Tab)
            .aria_label(label)
            .aria_selected(on)
            .child(icon(name, 22., if on { t.accent_ink } else { t.text2 }))
            .when(wide, |el| {
                el.child(grow().text_color(if on { t.text } else { t.text2 }).font_weight(if on { FontWeight::SEMIBOLD } else { FontWeight::NORMAL }).child(label))
            })
            .when(badge > 0, |el| {
                let c = count(badge, false, cx);
                el.child(if wide { c } else { c.absolute().top(px(-1.)).right(px(0.)).min_w(px(17.)).h(px(17.)).line_height(px(17.)).text_size(px(10.)) })
            })
            .when(!wide, |el| el.tooltip(tip(label, number.as_deref())))
            .on_click(cx.listener(move |this, _, window, cx| this.show(pane, window, cx)))
            .into_any_element()
    }

    fn rail(&self, wide: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.look().clone();
        let mut t = look.t.clone();
        for_rail(&mut t);
        let mac = look.a.controls == Controls::Mac;
        let me = cx.hub().read(cx).me.clone();
        let face = cx.hub().read(cx).store.contact(&me.jid).ok().flatten().and_then(|c| c.avatar);
        col()
            .flex_none()
            .h_full()
            .w(px(if wide { 196. } else { RAIL }))
            .bg(t.rail)
            .border_r_1()
            .border_color(t.line)
            .window_control_area(WindowControlArea::Drag)
            .child(
                row()
                    .h(px(if mac { BAR } else { 12. }))
                    .flex_none()
                    .map(|el| if wide { el.pl(px(16.)) } else { el.justify_center() })
                    .when(mac, |el| el.child(self.lights(cx))),
            )
            .child(
                col()
                    .id("nav")
                    .gap(px(4.))
                    .px(px(if wide { 10. } else { 11. }))
                    .role(Role::TabList)
                    .children(self.nav_items(cx).into_iter().map(|(p, g, l, n)| self.nav_button(p, g, l, n, wide, true, cx))),
            )
            .child(grow())
            .child(
                col()
                    .gap(px(8.))
                    .px(px(if wide { 10. } else { 11. }))
                    .pb(px(12.))
                    .when(!wide, |el| el.items_center())
                    .child(self.nav_button(Pane::Settings, "gear-six", "Settings", 0, wide, true, cx))
                    .child(
                        row()
                            .id("me")
                            .gap(px(10.))
                            .p(px(4.))
                            .rounded(px(10.))
                            .occlude()
                            .cursor_pointer()
                            .hover(move |s| s.bg(t.hover))
                            .role(Role::Button)
                            .aria_label("Your profile")
                            .when(!wide, |el| el.tooltip(tip("Your profile", None)))
                            .child(avatar(&me.jid, &me.name, face.as_deref(), 32.))
                            .when(wide, |el| el.child(grow().overflow_hidden().whitespace_nowrap().text_ellipsis().text_color(t.text).child(shown(&me.name, cx))))
                            .on_click(cx.listener(|this, _, window, cx| this.open_settings(Section::Account, window, cx))),
                    ),
            )
    }

    fn bottom_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.look().t.clone();
        let mut items = self.nav_items(cx);
        items.push((Pane::Settings, "gear-six", "Settings", 0));
        row()
            .id("nav")
            .flex_none()
            .justify_around()
            .h(px(54.))
            .px(px(6.))
            .border_t_1()
            .border_color(t.line)
            .role(Role::TabList)
            .children(items.into_iter().map(|(p, g, l, n)| self.nav_button(p, g, l, n, false, false, cx)))
    }

    fn list_column(&self, cx: &mut Context<Self>) -> AnyElement {
        match self.pane {
            Pane::Chats | Pane::Settings => self.sidebar.clone().into_any_element(),
            Pane::Status => self.status.clone().map_or_else(|| div().into_any_element(), |v| v.into_any_element()),
            Pane::Calls => self.calls.clone().map_or_else(|| div().into_any_element(), |v| v.into_any_element()),
            Pane::Starred => self.starred.clone().map_or_else(|| div().into_any_element(), |v| v.into_any_element()),
        }
        .into_any_element()
    }

    fn welcome(&self, cx: &App) -> impl IntoElement {
        let t = &cx.look().t;
        col().size_full().bg(t.chat).child(div().h(px(BAR)).w_full().window_control_area(WindowControlArea::Drag)).child(
            col()
                .flex_1()
                .items_center()
                .justify_center()
                .gap(px(14.))
                .pb(px(BAR))
                .child(icon("chats-circle", 44., t.text3))
                .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child("Pick a chat to start"))
                .child(
                    row()
                        .gap(px(8.))
                        .text_color(t.text2)
                        .child(keycap("Ctrl+K", cx))
                        .child("goes to any chat")
                        .child(div().w(px(8.)))
                        .child(keycap("Ctrl+N", cx))
                        .child("starts a new one"),
                ),
        )
    }

    /// A call that is ringing, wherever you are in the app.
    fn ringing(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let call = cx.hub().read(cx).ringing.clone()?;
        let look = cx.look().clone();
        let t = look.t.clone();
        let face = cx.hub().read(cx).store.contact(&call.from).ok().flatten().and_then(|c| c.avatar);
        let id = call.id.clone();
        Some(crate::motion::enter(
            row()
                .id("call")
                .occlude()
                .gap(px(12.))
                .w(px(360.))
                .p(px(12.))
                .rounded(px(14.))
                .bg(t.popover)
                .border_1()
                .border_color(t.line)
                .shadow_xl()
                .role(Role::Alert)
                .aria_label(format!("{} is calling", call.name))
                .child(avatar(&call.from, &call.name, face.as_deref(), 44.))
                .child(
                    grow()
                        .child(div().font_weight(FontWeight::SEMIBOLD).overflow_hidden().whitespace_nowrap().text_ellipsis().child(shown(&call.name, cx)))
                        .child(hint(if call.video { "Video call. Answer on your phone." } else { "Voice call. Answer on your phone." }, cx)),
                )
                .child(
                    icon_button("decline", "phone-disconnect-fill", "Decline")
                        .size(38., 19.)
                        .round()
                        .fill(t.danger)
                        .color(gpui::white())
                        .on_click(move |_, _, cx| {
                            let id = id.clone();
                            cx.hub().update(cx, |h, cx| {
                                h.send(Command::RejectCall(id));
                                h.ringing = None;
                                cx.notify()
                            })
                        }),
                )
                .child(icon_button("ignore", "x", "Ignore").on_click(|_, _, cx| {
                    cx.hub().update(cx, |h, cx| {
                        h.ringing = None;
                        cx.notify()
                    })
                })),
            "ringing",
            look.a.motion.popover,
            1.,
            220,
            &look,
        ))
    }

    /// The menu of the whole app, from the list's header.
    pub fn app_menu(at: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let discreet = cx.settings().discreet;
        let menu = Menu::new()
            .item("users-three", "New group", |w, cx| w.dispatch_action(Box::new(NewGroup), cx))
            .keys("Ctrl+Shift+N")
            .item("star", "Starred messages", |w, cx| w.dispatch_action(Box::new(ShowStarred), cx))
            .line()
            .item("eye-slash", "Discreet mode", |w, cx| w.dispatch_action(Box::new(ToggleDiscreet), cx))
            .checked(discreet)
            .item("lock-key", "Lock", |w, cx| w.dispatch_action(Box::new(LockNow), cx))
            .keys("Ctrl+Shift+L")
            .line()
            .item("palette", "Appearance", |w, cx| w.dispatch_action(Box::new(OpenStudio), cx))
            .item("keyboard", "Keyboard shortcuts", |w, cx| w.dispatch_action(Box::new(OpenShortcuts), cx))
            .item("gear-six", "Settings", |w, cx| w.dispatch_action(Box::new(OpenSettings), cx))
            .keys("Ctrl+,");
        nav::menu(menu, at, window, cx);
    }
}

impl Pane {
    const ORDER: [Pane; 4] = [Pane::Chats, Pane::Status, Pane::Calls, Pane::Starred];
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
                .key_context("Tern")
                .on_action(cx.listener(|_, _: &Quit, _, cx| cx.quit()))
                .child(first.clone())
                .child(self.layers.clone())
                .into_any_element();
        }

        let nav = look.a.nav;
        let settings = self.pane == Pane::Settings;
        let width = cx.settings().sidebar_width.clamp(260., 460.);
        // A narrow window shows either the list or the chat.
        let narrow = window.viewport_size().width < px(760.);
        let show_list = self.sidebar_open && !settings && !(narrow && self.chat.is_some());
        let show_main = !(narrow && self.chat.is_none()) || settings;

        let main = if settings {
            self.settings.clone().map_or_else(|| div().into_any_element(), |s| s.into_any_element())
        } else if let Some(chat) = &self.chat {
            chat.clone().into_any_element()
        } else {
            self.welcome(cx).into_any_element()
        };
        let mac_in_list = nav == NavStyle::Bottom && look.a.controls == Controls::Mac;
        let resizing = self.resizing;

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
                Some(c) => c.update(cx, |c, cx| c.search(window, cx)),
                None => this.sidebar.update(cx, |s, cx| s.focus_search(window, cx)),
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
                this.with_chat(cx, |c| Command::MarkUnread(c.jid.clone()));
                this.close_chat(window, cx)
            }))
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| this.show(Pane::Settings, window, cx)))
            .on_action(cx.listener(|this, _: &OpenStudio, window, cx| this.open_settings(Section::Appearance, window, cx)))
            .on_action(cx.listener(|this, _: &OpenShortcuts, window, cx| this.open_settings(Section::Shortcuts, window, cx)))
            .on_action(cx.listener(|this, _: &LockNow, window, cx| this.lock_now(window, cx)))
            .on_action(cx.listener(|_, _: &ToggleDiscreet, _, cx| cx.defer(|cx| change(cx, |s| s.discreet = !s.discreet))))
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| {
                this.sidebar_open = !this.sidebar_open;
                cx.notify()
            }))
            .on_action(cx.listener(|_, _: &TextLarger, _, cx| {
                cx.defer(|cx| change(cx, |s| s.appearance.text_size = (s.appearance.text_size + 1.).min(22.)))
            }))
            .on_action(cx.listener(|_, _: &TextSmaller, _, cx| {
                cx.defer(|cx| change(cx, |s| s.appearance.text_size = (s.appearance.text_size - 1.).max(11.)))
            }))
            .on_action(cx.listener(|_, _: &TextNormal, _, cx| cx.defer(|cx| change(cx, |s| s.appearance.text_size = 14.))))
            .on_action(cx.listener(|this, _: &ShowChats, window, cx| this.show(Pane::Chats, window, cx)))
            .on_action(cx.listener(|this, _: &ShowStatus, window, cx| this.show(Pane::Status, window, cx)))
            .on_action(cx.listener(|this, _: &ShowCalls, window, cx| this.show(Pane::Calls, window, cx)))
            .on_action(cx.listener(|this, _: &ShowStarred, window, cx| this.show(Pane::Starred, window, cx)))
            .on_action(cx.listener(|this, _: &Close, window, cx| this.close(window, cx)))
            .on_action(cx.listener(|_, _: &Quit, _, cx| cx.quit()))
            .capture_any_mouse_down(cx.listener(|this, _, _, _| this.last_input = Instant::now()))
            .capture_key_down(cx.listener(|this, _, _, _| this.last_input = Instant::now()))
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                this.last_input = Instant::now();
                if this.resizing {
                    let rail = match cx.look().a.nav {
                        NavStyle::Rail => RAIL,
                        NavStyle::Labels => 196.,
                        NavStyle::Bottom => 0.,
                    };
                    let w = (f32::from(e.position.x) - rail).clamp(260., 460.).round();
                    cx.defer(move |cx| change(cx, move |s| s.sidebar_width = w));
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, cx| {
                if std::mem::take(&mut this.resizing) {
                    cx.notify()
                }
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                if let Some(c) = this.chat.clone() {
                    let paths = paths.paths().to_vec();
                    c.update(cx, |c, cx| c.attach(paths, window, cx))
                }
            }))
            .child(
                div()
                    .size_full()
                    .flex()
                    .when(nav != NavStyle::Bottom, |el| el.child(self.rail(nav == NavStyle::Labels, cx)))
                    .when(show_list, |el| {
                        el.child(
                            col()
                                .flex_none()
                                .h_full()
                                .map(|el| if narrow { el.flex_1() } else { el.w(px(width)) })
                                .bg(t.sidebar)
                                .when(mac_in_list, |el| {
                                    el.child(row().h(px(30.)).pl(px(16.)).pt(px(8.)).flex_none().window_control_area(WindowControlArea::Drag).child(self.lights(cx)))
                                })
                                .child(div().flex_1().min_h_0().child(self.list_column(cx)))
                                .when(nav == NavStyle::Bottom, |el| el.child(self.bottom_bar(cx))),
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
                        el.child(div().flex_1().min_w_0().h_full().child(main)).when_some(self.info.clone().filter(|_| !settings), |el, info| {
                            el.child(div().flex_none().w(px(1.)).h_full().bg(t.line)).child(
                                crate::motion::enter(div().flex_none().w(px(340.)).h_full().bg(t.panel).child(info.clone()), ("info", info.entity_id()), look.a.motion.panel, 1., 200, &look),
                            )
                        })
                    }),
            )
            .when(look.a.controls == Controls::Windows, |el| el.child(div().absolute().top_0().right_0().child(self.captions(window, cx))))
            .child(self.layers.clone())
            .when_some(self.ringing(cx), |el, call| el.child(div().absolute().top(px(if look.a.controls == Controls::Windows { 46. } else { 14. })).right(px(14.)).child(call)))
            .child(canvas(|_, _, _| {}, |_, _, _, _| {}).absolute())
            .into_any_element()
    }
}

/// Closing hides to the tray when that is wanted, so messages keep arriving. Every way of closing the
/// window comes here: its buttons, Alt+F4 and the taskbar.
pub fn close_window(window: &mut Window, cx: &mut App) {
    if cx.settings().close_to_tray && crate::platform::hide_window(window) {
        return;
    }
    cx.quit();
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

fn centred(child: impl IntoElement) -> gpui::Div {
    div().absolute().top_0().left_0().size_full().flex().items_center().justify_center().child(child)
}

/// [`captions_width`] for the conversation, which is not the rightmost column while a panel is open.
pub fn chat_captions_width(cx: &App) -> Pixels {
    let panel = cx.global::<ShellGlobal>().0.upgrade().is_some_and(|s| s.read(cx).info.is_some());
    if panel { px(0.) } else { captions_width(cx) }
}

/// Space the header of the rightmost column leaves for the window buttons.
pub fn captions_width(cx: &App) -> Pixels {
    px(if cx.look().a.controls == Controls::Windows { 138. } else { 0. })
}
