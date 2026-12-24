//! The list of chats, its filters and the search across everything.

pub mod row;
mod search;

pub use search::excerpt;

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, AppContext, AsyncApp, Bounds, Context, Entity, FocusHandle, Focusable, FontWeight, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, Pixels, Render, Role, ScrollHandle, ScrollStrategy, SharedString,
    StatefulInteractiveElement, Styled, Task, UniformListScrollHandle, WeakEntity, Window, div, point, prelude::FluentBuilder, px,
    size, uniform_list,
};
use gpui_component::input::{Enter, Escape, InputEvent, InputState, MoveDown, MoveUp};

use self::row::{Dragged, chat_menu};
use self::search::Search;
use crate::hub::{ActiveHub, Hub, HubEvent};
use crate::model::*;
use crate::settings::{ActiveSettings, check_code};
use crate::theme::{ActiveLook, Effect};
use crate::ui::kit::*;
use crate::ui::nav::{self, ShellGlobal, Toast};
use crate::ui::shell::{Shell, has_talk, lights_width, list_captions_width};
use crate::ui::{Close, NewChat, NewGroup, dialogs, fmt, keys, lock, offline};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Filter {
    All,
    Unread,
    /// Read, and the last word is not mine.
    Waiting,
    Favourites,
    Groups,
    Folder(i64),
}

/// Which part of the chats is listed. The archive and the locked chats are places of their own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Main,
    Archived,
    Locked,
}

/// Whether a chat is listed. `kept` is the chat being read: it stays under "Unread" until it is left,
/// so the list does not jump at the moment it is opened. `waiting` are the chats where somebody waits for me.
fn listed(c: &Chat, place: Place, filter: Filter, kept: Option<&str>, waiting: &HashSet<String>) -> bool {
    match place {
        Place::Locked => return c.locked,
        Place::Archived => return c.archived && !c.locked,
        Place::Main if c.locked => return false,
        Place::Main => {}
    }
    match filter {
        // A folder is a deliberate choice, so it also shows what was archived.
        Filter::Folder(id) => c.folders.contains(&id),
        _ if c.archived => false,
        Filter::All => true,
        Filter::Unread => c.unread > 0 || c.marked_unread || kept == Some(c.jid.as_str()),
        // This one goes with the answer, which is what the list is for.
        Filter::Waiting => waiting.contains(&c.jid),
        Filter::Favourites => c.favorite,
        Filter::Groups => c.is_group(),
    }
}

/// The passcode question in front of the locked chats.
struct Gate {
    input: Entity<InputState>,
    checking: bool,
    wrong: bool,
    /// When the next code may be tried, after too many wrong ones here or on the lock screen.
    until: i64,
    /// The chat that was asked for.
    then: Option<String>,
    task: Option<Task<()>>,
}

pub struct Sidebar {
    input: Entity<InputState>,
    focus: FocusHandle,
    filter: Filter,
    place: Place,
    gate: Option<Gate>,
    rows: Vec<Arc<Chat>>,
    /// The chat on screen, as the shell had it when this was last drawn.
    current: Option<String>,
    /// The row the keyboard is on.
    at: Option<usize>,
    /// The list itself has the keyboard, so its first row says so while none is chosen.
    ready: bool,
    search: Search,
    scroll: UniformListScrollHandle,
    chips: ScrollHandle,
    scopes: ScrollHandle,
    /// The keyboard's stops on the chips above the list, and the one that was last brought into sight.
    stops: Vec<FocusHandle>,
    in_sight: Option<usize>,
    known: HashSet<String>,
    fresh: Vec<(String, Instant)>,
}

/// How long a chat counts as having just appeared.
const FRESH: Duration = Duration::from_millis(900);

impl Focusable for Sidebar {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.read(cx).focus_handle(cx)
    }
}

impl Sidebar {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hub = cx.hub();
        cx.subscribe_in(&hub, window, Self::on_hub).detach();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::Change) {
                this.on_query(window, cx)
            }
        })
        .detach();
        let mut this = Self {
            input,
            focus: cx.focus_handle().tab_stop(true).tab_index(0),
            filter: Filter::All,
            place: Place::Main,
            gate: None,
            rows: vec![],
            current: None,
            at: None,
            ready: false,
            search: Search::default(),
            scroll: UniformListScrollHandle::new(),
            chips: ScrollHandle::new(),
            scopes: ScrollHandle::new(),
            stops: vec![],
            in_sight: None,
            known: HashSet::new(),
            fresh: vec![],
        };
        this.refresh(cx);
        this
    }

    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.gate = None;
        let handle = self.input.read(cx).focus_handle(cx);
        handle.focus(window, cx);
        cx.notify();
    }

    /// The chats listed now, top to bottom, for moving with the keyboard.
    pub fn visible(&self, _: &App) -> Vec<String> {
        if self.search.is_on() {
            return self.search.chats.iter().map(|c| c.jid.clone()).collect();
        }
        self.rows.iter().map(|c| c.jid.clone()).collect()
    }

    fn on_hub(&mut self, _: &Entity<Hub>, event: &HubEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            HubEvent::Chats => {
                self.refresh(cx);
                if self.search.is_on() {
                    self.find_chats(cx);
                }
            }
            HubEvent::Number { query, jid } => self.on_number(query, jid.as_deref(), window, cx),
            HubEvent::Activity(_) | HubEvent::Presence(_) | HubEvent::Connection => {}
            _ => return,
        }
        cx.notify();
    }

    /// Lists the chats again after they, or what is asked for, changed.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let hub = cx.hub();
        let hub = hub.read(cx);
        if let Filter::Folder(id) = self.filter
            && !hub.folders.iter().any(|f| f.id == id)
        {
            self.filter = Filter::All;
        }
        if self.place == Place::Locked && !hub.chats.iter().any(|c| c.locked) {
            self.place = Place::Main;
        }
        let kept = self.current.as_deref();
        self.rows = hub.chats.iter().filter(|c| listed(c, self.place, self.filter, kept, &hub.waiting)).cloned().collect();
        self.at = self.at.filter(|i| *i < self.rows.len());

        let new: Vec<String> = hub.chats.iter().filter(|c| !self.known.contains(&c.jid)).map(|c| c.jid.clone()).collect();
        // The first list, and a sync that brings dozens at once, simply appear.
        if !self.known.is_empty() && new.len() <= 3 && cx.look().a.motion.chat_list != Effect::None {
            self.fresh.extend(new.iter().map(|j| (j.clone(), Instant::now())));
        }
        self.fresh.retain(|(_, at)| at.elapsed() < FRESH);
        self.known.extend(new);
    }

    fn is_fresh(&self, jid: &str) -> bool {
        self.fresh.iter().any(|(j, at)| j == jid && at.elapsed() < FRESH)
    }

    fn choose(&mut self, filter: Filter, cx: &mut Context<Self>) {
        self.filter = filter;
        self.at = None;
        self.refresh(cx);
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    fn go(&mut self, place: Place, window: &mut Window, cx: &mut Context<Self>) {
        self.gate = None;
        self.at = None;
        if place == Place::Locked && cx.settings().lock_code.is_some() {
            self.ask_code(None, window, cx);
            return;
        }
        self.place = place;
        self.filter = Filter::All;
        self.refresh(cx);
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        // What was clicked to get here is gone, and shortcuts need something that has the keyboard.
        self.focus.focus(window, cx);
        cx.notify();
    }

    // ---- the passcode -------------------------------------------------------------------------

    /// Asks for the passcode when `chat` is a locked one and the locked chats are not open, and opens it
    /// after the right answer. `false` when nothing is in the way.
    pub fn guards(&mut self, chat: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let hidden = self.place != Place::Locked && cx.hub().read(cx).chat(chat).is_some_and(|c| c.locked);
        let guarded = hidden && cx.settings().lock_code.is_some();
        if guarded {
            self.ask_code(Some(chat.to_owned()), window, cx);
        }
        guarded
    }

    fn ask_code(&mut self, then: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Passcode").masked(true));
        cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { .. } => this.try_code(window, cx),
            InputEvent::Change => {
                if let Some(g) = &mut this.gate {
                    g.wrong = false;
                }
                cx.notify()
            }
            _ => {}
        })
        .detach();
        input.read(cx).focus_handle(cx).focus(window, cx);
        let until = lock::tries(cx).1;
        let task = (until > now()).then(|| cx.spawn(async move |this, cx| Self::count_down(&this, cx).await));
        self.gate = Some(Gate { input, checking: false, wrong: false, until, then, task });
        cx.notify();
    }

    /// Draws again until the next code may be tried.
    async fn count_down(this: &WeakEntity<Self>, cx: &mut AsyncApp) {
        loop {
            cx.background_executor().timer(Duration::from_millis(500)).await;
            let more = this.update(cx, |this, cx| {
                cx.notify();
                this.gate.as_ref().is_some_and(|g| g.until > now())
            });
            if !more.unwrap_or(false) {
                break;
            }
        }
    }

    /// Checking takes long enough on purpose that it would be felt on the interface thread.
    fn try_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let stored = cx.settings().lock_code.clone();
        let Some(gate) = &mut self.gate else { return };
        let code = gate.input.read(cx).value().to_string();
        let Some(stored) = stored.filter(|_| !gate.checking && !code.is_empty() && gate.until <= now()) else { return };
        gate.checking = true;
        let check = cx.background_spawn(async move { check_code(&code, &stored) });
        gate.task = Some(cx.spawn_in(window, async move |this, cx| {
            let right = check.await;
            this.update_in(cx, |this, window, cx| {
                let (_, until) = lock::tried(right, cx);
                if right {
                    let then = this.gate.take().and_then(|g| g.then);
                    this.place = Place::Locked;
                    this.filter = Filter::All;
                    this.refresh(cx);
                    this.focus.focus(window, cx);
                    if let Some(chat) = then {
                        nav::open_chat(chat, window, cx);
                    }
                } else if let Some(g) = &mut this.gate {
                    (g.checking, g.wrong, g.until) = (false, true, until);
                    g.input.update(cx, |s, cx| s.set_value("", window, cx));
                }
                cx.notify();
            })
            .ok();
            Self::count_down(&this, cx).await;
        }));
        cx.notify();
    }

    fn gate(&self, gate: &Gate, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.look().t.clone();
        let wait = gate.until - now();
        col()
            .size_full()
            .items_center()
            .gap(px(10.))
            .px(px(28.))
            .pt(px(56.))
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                cx.stop_propagation();
                this.go(Place::Main, window, cx)
            }))
            .child(icon("lock-key", 34., t.text3))
            .child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).child("Locked chats"))
            .child(hint("Enter your passcode to see them.", cx).text_center())
            .child(field(&gate.input, Some("lock"), cx).max_w(px(240.)).mt(px(6.)))
            .child(
                div()
                    .min_h(px(18.))
                    .text_center()
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .text_color(t.danger)
                    .map(|el| lock::refusal(el, wait, gate.wrong)),
            )
            .child(
                row()
                    .gap(px(8.))
                    .child(button("gate-back", "Back").on_click(cx.listener(|this, _, window, cx| this.go(Place::Main, window, cx))))
                    .child(
                        button("gate-open", "Open")
                            .primary()
                            .busy(gate.checking)
                            .disabled(wait > 0)
                            .on_click(cx.listener(|this, _, window, cx| this.try_code(window, cx))),
                    ),
            )
            .into_any_element()
    }

    // ---- the keyboard ---------------------------------------------------------------------------

    /// The row the keyboard acts on. The list shows the first one as such while nothing is chosen yet.
    fn marked(&self) -> Option<usize> {
        self.at.or(self.ready.then_some(0))
    }

    fn place_of(&self, row: usize, cx: &App) -> Option<Bounds<Pixels>> {
        if self.search.is_on() {
            return self.search.place_of(row);
        }
        let list = self.scroll.0.borrow().base_handle.clone();
        let (all, high) = (list.bounds(), cx.look().row_height());
        Some(Bounds::new(point(all.left(), all.top() + list.offset().y + high * row as f32), size(all.size.width, high)))
    }

    fn open_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(i) = self.marked() else { return };
        let chat = if self.search.is_on() { self.search.chat_at(i) } else { self.rows.get(i) };
        if let Some((chat, place)) = chat.cloned().zip(self.place_of(i, cx)) {
            self.at = Some(i);
            nav::menu(chat_menu(&chat, cx), row::beside(place, cx.look()), window, cx)
        }
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let n = if self.search.is_on() { self.search.hits.len() } else { self.rows.len() };
        if n == 0 {
            return;
        }
        let at = match self.marked() {
            None if by > 0 => 0,
            None => n - 1,
            Some(i) => (i as isize + by).clamp(0, n as isize - 1) as usize,
        };
        self.at = Some(at);
        if self.search.is_on() {
            self.search.show(at);
        } else {
            self.scroll.scroll_to_item(at, ScrollStrategy::Center);
        }
        cx.notify();
    }

    fn enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search.is_on() {
            self.open_hit(self.at.unwrap_or(0), window, cx);
        } else if let Some(chat) = self.marked().and_then(|i| self.rows.get(i)) {
            nav::open_chat(chat.jid.clone(), window, cx);
        }
    }

    /// Escape undoes one thing at a time: the search, then the archive, then lets go of the field.
    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.search.is_on() || !self.input.read(cx).value().is_empty() {
            self.clear(window, cx);
        } else if self.place != Place::Main || self.gate.is_some() {
            self.go(Place::Main, window, cx);
        } else if self.at.take().is_none() {
            return false;
        }
        cx.notify();
        true
    }

    fn on_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if e.keystroke.modifiers.modified() && e.keystroke.key != "f10" {
            return;
        }
        match e.keystroke.key.as_str() {
            "down" => self.step(1, cx),
            "up" => self.step(-1, cx),
            // A focused button in here answers Enter itself.
            "enter" if self.focus.is_focused(window) => self.enter(window, cx),
            "menu" => self.open_menu(window, cx),
            "f10" if e.keystroke.modifiers.shift => self.open_menu(window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    // ---- drawing --------------------------------------------------------------------------------

    fn state(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = cx.look().t.clone();
        let hub = cx.hub();
        let hub = hub.read(cx);
        // A conversation says it itself, with more words.
        let speaks = !has_talk(cx);
        // How far it has come would be read out every time it changes.
        let busy = |text: String, said: &'static str| {
            row()
                .min_w_0()
                .gap(px(5.))
                .text_size(px(12.))
                .text_color(t.text2)
                .id("state")
                .role(Role::Status)
                .aria_label(said)
                .when(speaks, |el| aloud(el, false))
                .child(spinner(13., t.text2, cx))
                .child(row::line(text))
                .into_any_element()
        };
        match &hub.connection {
            Connection::Starting | Connection::Connecting => Some(busy("Connecting…".into(), "Connecting")),
            Connection::Offline(why) => {
                let (verb, help) = offline::cure(why);
                let why = if why.is_empty() { "WhatsApp cannot be reached. Tern keeps trying." } else { why };
                Some(
                    row()
                        .id("offline")
                        .occlude()
                        .gap(px(5.))
                        .h(px(24.))
                        .px(px(8.))
                        .rounded(px(12.))
                        .bg(t.warning.opacity(0.16))
                        .text_size(px(12.))
                        .text_color(t.warning)
                        .cursor_pointer()
                        .tab_index(0)
                        .border_1()
                        .border_color(gpui::transparent_black())
                        .focus_visible(ring(t.accent_ink))
                        .hover(move |s| s.bg(t.warning.opacity(0.24)))
                        .role(Role::Button)
                        .aria_label(format!("Offline. {why} {verb}"))
                        .when(speaks, |el| aloud(el, false))
                        .tooltip(tip(format!("{why} Click to {}.", verb.to_lowercase()), None))
                        .child(icon("cloud-slash", 14., t.warning))
                        .child("Offline")
                        .on_click(move |_, window, cx| help(window, cx))
                        .into_any_element(),
                )
            }
            _ => hub.syncing.map(|p| busy(format!("Syncing {p}%"), "Syncing")),
        }
    }

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let hub = cx.hub();
        let name = match (self.place, self.filter) {
            (Place::Archived, _) => "Archived".to_owned(),
            (Place::Locked, _) => "Locked chats".to_owned(),
            (_, Filter::Folder(id)) => {
                hub.read(cx).folders.iter().find(|f| f.id == id).map_or_else(|| "Chats".into(), |f| f.name.clone())
            }
            _ => "Chats".to_owned(),
        };
        let away = self.place != Place::Main;
        let state = self.state(cx);
        bar()
            .pl(px(if away { EDGE } else { GUTTER - BEARING }) + lights_width(false, cx))
            .pr(px(EDGE) + list_captions_width(cx))
            .when(away, |el| {
                el.child(
                    icon_button("back", "caret-left", "Back to chats")
                        .on_bar()
                        .on_click(cx.listener(|this, _, window, cx| this.go(Place::Main, window, cx))),
                )
            })
            .child(row::line(title(name, cx)).flex_shrink(1.))
            // As wide as its words, and beside a long title it is the title that gives way.
            .child(row().flex_1().children(state))
            .child(
                row()
                    .flex_none()
                    .gap(px(2.))
                    .child(
                        icon_button("new-chat", "note-pencil", "New chat")
                            .keys(&keys::of::<NewChat>(cx))
                            .on_bar()
                            .on_click(|_, window, cx| dialogs::new_chat(window, cx)),
                    )
                    .child(icon_button("app-menu", "dots-three-vertical", "Menu").on_bar().on_open(Shell::app_menu)),
            )
    }

    /// Gives each of `n` chips a stop for the keyboard, and scrolls to the one it is on: often there are more
    /// than fit.
    fn follow(&mut self, n: usize, chips: &ScrollHandle, window: &Window, cx: &mut Context<Self>) {
        while self.stops.len() < n {
            self.stops.push(cx.focus_handle().tab_stop(true).tab_index(0));
        }
        let on = self.stops.iter().position(|s| s.is_focused(window));
        if on != self.in_sight {
            self.in_sight = on;
            if let Some(i) = on {
                chips.scroll_to_item(i);
            }
        }
    }

    fn chips(&mut self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let hub = cx.hub();
        let (folders, unread, waiting) = {
            let h = hub.read(cx);
            let n = h.chats.iter().filter(|c| !c.archived && !c.locked && (c.unread > 0 || c.marked_unread)).count();
            (h.folders.clone(), n, h.waiting.len())
        };
        self.follow(5 + folders.len(), &self.chips.clone(), window, cx);
        let t = cx.look().t.clone();
        let over = t.accent;
        let mut chips: Vec<AnyElement> = vec![];
        for (label, filter, n) in [
            ("All", Filter::All, 0),
            ("Unread", Filter::Unread, unread),
            ("To answer", Filter::Waiting, waiting),
            ("Favourites", Filter::Favourites, 0),
            ("Groups", Filter::Groups, 0),
        ] {
            let on = self.filter == filter;
            let el = chip(label, label, on, cx)
                .track_focus(&self.stops[chips.len()])
                .when(n > 0, |el| {
                    el.aria_label(format!("{label}, {n}")).child(
                        div().relative().top(drop(12.5, 11.)).text_size(px(11.)).text_color(if on { t.accent_ink } else { t.text3 }).child(n.to_string()),
                    )
                })
                .when(filter == Filter::Waiting, |el| el.tooltip(tip("Read, but not answered yet", None)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    // A second click on the chosen filter goes back to everything.
                    let to = if this.filter == filter { Filter::All } else { filter };
                    this.choose(to, cx)
                }));
            chips.push(if filter == Filter::Favourites {
                el.drag_over::<Dragged>(move |s, _, _, _| s.border_color(over))
                    .on_drop(|chat: &Dragged, window, cx| {
                        cx.hub().update(cx, |h, cx| h.set_favorite(&chat.jid, true, cx));
                        nav::toast(Toast::new("Added to favourites").icon("heart"), window, cx)
                    })
                    .into_any_element()
            } else {
                el.into_any_element()
            });
        }
        for f in folders {
            let filter = Filter::Folder(f.id);
            let name = f.name.clone();
            chips.push(
                chip(SharedString::from(format!("folder-{}", f.id)), f.name.clone(), self.filter == filter, cx)
                    .track_focus(&self.stops[chips.len()])
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let to = if this.filter == filter { Filter::All } else { filter };
                        this.choose(to, cx)
                    }))
                    .drag_over::<Dragged>(move |s, _, _, _| s.border_color(over))
                    .on_drop(move |chat: &Dragged, window, cx| {
                        cx.hub().update(cx, |h, cx| h.set_in_folder(f.id, &chat.jid, true, cx));
                        nav::toast(Toast::new(format!("Added to {name}")).icon("folder"), window, cx)
                    })
                    .into_any_element(),
            );
        }
        // The plus stands behind the last chip, and stays in sight when there are more than fit.
        row()
            .flex_none()
            .w_full()
            .h(px(BEAT))
            .px(px(GUTTER))
            .child(
                div()
                    .relative()
                    .min_w_0()
                    .h_full()
                    .child(row().id("chips").h_full().gap(px(6.)).overflow_x_scroll().track_scroll(&self.chips).children(chips))
                    .children(fades(&self.chips, t.sidebar)),
            )
            .child(
                div().flex_none().ml(px(2.)).mr(px((15. - 28.) / 2.)).child(
                    icon_button("folders", "plus", "Folders")
                        .size(28., 15.)
                        .round()
                        .on_click(|_, window, cx| dialogs::folders(None, window, cx)),
                ),
            )
    }

    /// The doors to the archive and the locked chats, above the list.
    fn doors(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if self.place != Place::Main || self.filter != Filter::All {
            return vec![];
        }
        let hub = cx.hub();
        let hub = hub.read(cx);
        let count_of = |f: &dyn Fn(&Chat) -> bool| {
            let mut n = (0usize, 0u32);
            for c in hub.chats.iter().filter(|c| f(c)) {
                n.0 += 1;
                n.1 += c.unread.max(c.marked_unread as u32);
            }
            n
        };
        let archived = count_of(&|c| c.archived && !c.locked);
        let locked = count_of(&|c| c.locked);
        let mut out = vec![];
        for (place, glyph, label, (n, unread)) in
            [(Place::Archived, "archive", "Archived", archived), (Place::Locked, "lock", "Locked chats", locked)]
        {
            if n == 0 {
                continue;
            }
            let look = cx.look().clone();
            let t = look.t.clone();
            let face = f32::from(look.row_avatar());
            out.push(
                div()
                    .flex_none()
                    .px(px(8.))
                    .py(px((BEAT - 40.) / 2.))
                    .child(
                        row()
                            .id(label)
                            .h(px(40.))
                            .px(px(7.))
                            .gap(px(12.))
                            .rounded(px(10.))
                            .border_1()
                            .border_color(gpui::transparent_black())
                            .cursor_pointer()
                            .tab_index(0)
                            .focus_visible(ring(t.accent_ink))
                            .hover(move |s| s.bg(t.hover))
                            .active(move |s| s.bg(t.press))
                            .role(Role::Button)
                            .aria_label(format!("{label}, {}{}", fmt::plural(n, "chat"), if unread > 0 { format!(", {} unread", fmt::badge(unread)) } else { String::new() }))
                            .child(div().w(px(face)).flex().flex_none().justify_center().child(icon(glyph, 18., t.text2)))
                            .child(grow().font_weight(FontWeight::MEDIUM).text_color(t.text2).child(label))
                            .child(
                                div()
                                    .relative()
                                    .top(drop(13., 12.))
                                    .text_size(px(12.))
                                    .text_color(if unread > 0 { t.accent_ink } else { t.text3 })
                                    .child(if unread > 0 { fmt::badge(unread) } else { n.to_string() }),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| this.go(place, window, cx))),
                    )
                    .into_any_element(),
            );
        }
        out
    }

    fn nothing(&self, cx: &App) -> impl IntoElement + use<> {
        let syncing = cx.hub().read(cx).syncing.is_some();
        let (group, chat) = (keys::of::<NewGroup>(cx), keys::of::<NewChat>(cx));
        let (glyph, title, text) = match (self.place, self.filter) {
            (Place::Archived, _) => ("archive", "Nothing archived", "Archive a chat from its menu to keep it out of the way."),
            (Place::Locked, _) => ("lock", "No locked chats", "Lock a chat from its menu to hide it here."),
            (_, Filter::Unread) => ("check-circle", "All caught up", "Chats with new messages show up here."),
            (_, Filter::Waiting) => ("check-circle", "Nobody is waiting for you", "Chats you have read but not answered show up here for two weeks."),
            (_, Filter::Favourites) => ("heart", "No favourites yet", "Add a chat from its menu, or drag it onto Favourites."),
            (_, Filter::Groups) if group.is_empty() => ("users-three", "No groups yet", "Start one from the menu above."),
            (_, Filter::Groups) => return empty("users-three", "No groups yet", format!("Start one with {group}."), cx),
            (_, Filter::Folder(_)) => ("folder", "This folder is empty", "Drag a chat onto the folder, or use Add to folder in its menu."),
            _ if syncing => ("arrow-clockwise", "Getting your chats", "Your phone is sending them. This can take a few minutes."),
            _ if chat.is_empty() => ("chat-circle", "No chats yet", "Start one with the button above."),
            _ => return empty("chat-circle", "No chats yet", format!("Press {chat} to start one."), cx),
        };
        empty(glyph, title, text, cx)
    }

    fn list(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.rows.is_empty() {
            return div().size_full().child(self.nothing(cx)).into_any_element();
        }
        // The keyboard is on the list, and the row it has been moved to stands in for it.
        div()
            .id("chat-list")
            .size_full()
            .track_focus(&self.focus)
            .role(Role::List)
            .aria_label("Chats")
            .aria_size_of_set(self.rows.len())
            .child(
                uniform_list(
                    "rows",
                    self.rows.len(),
                    cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                        range.filter_map(|i| this.rows.get(i).cloned().map(|c| this.chat_row(i, &c, cx))).collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.scroll)
                .size_full(),
            )
            .into_any_element()
    }
}

/// Lets a row that can be scrolled sideways run out softly where there is more of it.
fn fades(scroll: &gpui::ScrollHandle, ground: gpui::Hsla) -> Vec<gpui::Div> {
    let gone = -scroll.offset().x;
    let left = scroll.max_offset().x - gone;
    let fade = |angle: f32| {
        let (clear, full) = (gpui::linear_color_stop(ground.opacity(0.), 0.), gpui::linear_color_stop(ground, 1.));
        div().absolute().top_0().h_full().w(px(22.)).bg(gpui::linear_gradient(angle, clear, full))
    };
    let mut out = vec![];
    if left > px(1.) {
        out.push(fade(90.).right_0());
    }
    if gone > px(1.) {
        out.push(fade(270.).left_0());
    }
    out
}

/// The chat on screen. Only for use while drawing: the shell must not be in the middle of an update.
pub fn open_now(cx: &App) -> Option<String> {
    cx.try_global::<ShellGlobal>()?.0.upgrade()?.read(cx).here(cx)
}

impl Render for Sidebar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = open_now(cx);
        if now != self.current {
            self.current = now;
            if self.filter == Filter::Unread {
                self.refresh(cx);
            }
        }
        let searching = self.search.is_on();
        // Reached with Tab, the list shows where the arrows will start.
        self.ready = self.focus.is_focused(window) && window.last_input_was_keyboard();
        let body = match &self.gate {
            Some(gate) => self.gate(gate, cx),
            None if searching => self.results(window, cx),
            None => self.list(cx),
        };
        let gated = self.gate.is_some();
        let doors = if gated || searching { vec![] } else { self.doors(cx) };
        // While it is typed the field keeps the keyboard, and the arrows only show where they are.
        let said = (searching && !self.focus.is_focused(window)).then(|| say("found", self.found_in_words(cx)));
        col()
            .id("sidebar")
            .on_key_down(cx.listener(Self::on_key))
            .on_action(cx.listener(|this, _: &Close, window, cx| {
                if !this.escape(window, cx) {
                    cx.propagate()
                }
            }))
            .size_full()
            .min_h_0()
            .child(self.header(cx))
            .children(offline::above_list(cx))
            .when(!gated, |el| {
                el.child(
                    div()
                        .flex_none()
                        .px(px(GUTTER))
                        .pb(px(GAP))
                        .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                            cx.stop_propagation();
                            this.step(1, cx)
                        }))
                        .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                            cx.stop_propagation();
                            this.step(-1, cx)
                        }))
                        .capture_action(cx.listener(|this, _: &Enter, window, cx| {
                            cx.stop_propagation();
                            this.enter(window, cx)
                        }))
                        .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                            cx.stop_propagation();
                            if !this.escape(window, cx) {
                                nav::shell(window, cx, |s, window, cx| s.focus_handle(cx).focus(window, cx));
                            }
                        }))
                        .child(self.search_field(cx)),
                )
                .child(if searching { self.scopes(window, cx).into_any_element() } else if self.place == Place::Main { self.chips(window, cx).into_any_element() } else { div().into_any_element() })
            })
            .children(doors)
            .child(div().flex_1().min_h_0().child(body))
            .children(said)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat(jid: &str) -> Chat {
        Chat {
            jid: jid.into(),
            name: jid.into(),
            kind: ChatKind::of(jid),
            last_ts: 0,
            preview: None,
            unread: 0,
            marked_unread: false,
            mentions: 0,
            pinned: 0,
            archived: false,
            muted_until: 0,
            locked: false,
            favorite: false,
            avatar: None,
            draft: String::new(),
            draft_quote: None,
            note: String::new(),
            folders: vec![],
            ephemeral: 0,
            appearance: None,
            alert: AlertRule::Default,
        }
    }

    #[test]
    fn a_locked_chat_shows_nowhere_else() {
        let c = Chat { locked: true, archived: true, favorite: true, unread: 3, folders: vec![1], ..chat("a@s.whatsapp.net") };
        let waiting = HashSet::from([c.jid.clone()]);
        for f in [Filter::All, Filter::Unread, Filter::Waiting, Filter::Favourites, Filter::Folder(1)] {
            assert!(!listed(&c, Place::Main, f, Some("a@s.whatsapp.net"), &waiting));
        }
        assert!(!listed(&c, Place::Archived, Filter::All, None, &waiting));
        assert!(listed(&c, Place::Locked, Filter::All, None, &waiting));
    }

    #[test]
    fn filters() {
        let g = chat("1@g.us");
        let listed = |c: &Chat, place, filter, kept| super::listed(c, place, filter, kept, &HashSet::from(["1@g.us".to_owned()]));
        assert!(listed(&g, Place::Main, Filter::Groups, None));
        assert!(!listed(&g, Place::Main, Filter::Unread, None));
        assert!(listed(&g, Place::Main, Filter::Unread, Some("1@g.us")));
        assert!(listed(&g, Place::Main, Filter::Waiting, None) && !listed(&chat("2@g.us"), Place::Main, Filter::Waiting, Some("2@g.us")));
        let archived = Chat { archived: true, folders: vec![4], ..chat("b@s.whatsapp.net") };
        assert!(!listed(&archived, Place::Main, Filter::All, None));
        assert!(listed(&archived, Place::Main, Filter::Folder(4), None));
        assert!(listed(&archived, Place::Archived, Filter::All, None));
    }
}
