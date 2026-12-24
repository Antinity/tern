//! Getting around: opening chats, and everything that floats above the window.
//!
//! Every function here can be called from anywhere, including from inside the view it affects:
//! the work is deferred to the end of the current update.

use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AnyElement, AnyView, App, AppContext, Bounds, ClipboardItem, Context, DismissEvent, Element, ElementId, Entity,
    FocusHandle, Focusable, FontWeight, Global, GlobalElementId, InspectorElementId, InteractiveElement, IntoElement, LayoutId,
    ManagedView, MouseButton, ParentElement, Pixels, Point, Render, Role, SharedString, StatefulInteractiveElement, Styled,
    Subscription, Task, WeakEntity, Window, anchored, deferred, div, point, prelude::FluentBuilder, px,
};
use gpui_base::{FocusTrapElement, motion::Presence};

use super::glass::{self, Part};
use super::kit::*;
use super::popout;
use super::shell::{self, Shell};
use crate::theme::{ActiveLook, Effect};

pub(super) struct ShellGlobal(pub WeakEntity<Shell>);
impl Global for ShellGlobal {}

/// Runs `f` on the shell once nothing is being updated any more. The shell is in the main window, also when it is
/// asked for in the window of one chat.
pub fn shell(window: &mut Window, cx: &mut App, f: impl FnOnce(&mut Shell, &mut Window, &mut Context<Shell>) + 'static) {
    to_shell(false, window, cx, f);
}
/// The same for what one wants to see: the main window comes to the front for it.
pub fn in_front(window: &mut Window, cx: &mut App, f: impl FnOnce(&mut Shell, &mut Window, &mut Context<Shell>) + 'static) {
    to_shell(true, window, cx, f);
}
fn to_shell(raise: bool, window: &mut Window, cx: &mut App, f: impl FnOnce(&mut Shell, &mut Window, &mut Context<Shell>) + 'static) {
    let weak = cx.global::<ShellGlobal>().0.clone();
    let Some(main) = popout::main_from(window, cx) else {
        return window.defer(cx, move |window, cx| _ = weak.update(cx, |s, cx| f(s, window, cx)));
    };
    // Not by way of this window, which may be closing.
    cx.defer(move |cx| {
        let asked = main.update(cx, |_, window, cx| {
            if raise && !super::call::off_screen() {
                shell::bring_back(window, cx);
            }
            weak.update(cx, |s, cx| f(s, window, cx)).ok();
        });
        if let Err(error) = asked {
            log::warn!("the main window: {error:#}");
        }
    });
}

/// Runs `f` on what floats above this window, whichever it is, once nothing is being updated any more.
pub fn layers(window: &mut Window, cx: &mut App, f: impl FnOnce(&mut Layers, &mut Window, &mut Context<Layers>) + 'static) {
    window.defer(cx, move |window, cx| {
        let main = || cx.global::<ShellGlobal>().0.upgrade().map(|s| s.read(cx).layers.clone());
        if let Some(layers) = popout::layers(window, cx).or_else(main) {
            layers.update(cx, |l, cx| f(l, window, cx));
        }
    });
}

pub fn open_chat(jid: impl Into<String>, window: &mut Window, cx: &mut App) {
    let jid = jid.into();
    in_front(window, cx, move |s, window, cx| s.open_chat(&jid, None, window, cx));
}
/// Opens a chat scrolled to one message, which lights up briefly.
pub fn open_message(chat: impl Into<String>, id: impl Into<String>, window: &mut Window, cx: &mut App) {
    let (chat, id) = (chat.into(), id.into());
    in_front(window, cx, move |s, window, cx| s.open_chat(&chat, Some(id), window, cx));
}
/// Opens a chat in the main window that is about to lose its own.
pub fn open_home(jid: String, window: &mut Window, cx: &mut App) {
    // After the other window has closed.
    in_front(window, cx, move |_, window, cx| open_chat(jid, window, cx));
}
/// Leaves the conversation on screen: the main window shows none, and one of its own closes.
pub fn leave_chat(window: &mut Window, cx: &mut App) {
    if popout::is_one(window, cx) {
        return window.defer(cx, popout::close);
    }
    shell(window, cx, |s, window, cx| s.close_chat(window, cx));
}
/// Puts words into the message field of a chat without sending them.
pub fn write(chat: impl Into<String>, text: impl Into<String>, window: &mut Window, cx: &mut App) {
    let (chat, text) = (chat.into(), text.into());
    shell(window, cx, move |s, window, cx| s.write(&chat, &text, window, cx));
}
/// Shows a panel at the right of the conversation, or closes it when it is already there.
pub fn info(page: super::info::Page, window: &mut Window, cx: &mut App) {
    if popout::is_one(window, cx) {
        return window.defer(cx, |window, cx| popout::info(page, window, cx));
    }
    shell(window, cx, move |s, window, cx| s.open_info(page, window, cx));
}
/// Shows a photo or video large, with its neighbours from the same chat. It flies there from where it
/// was seen small, when that is known.
pub fn viewer(chat: impl Into<String>, id: impl Into<String>, small: Option<Bounds<Pixels>>, window: &mut Window, cx: &mut App) {
    let (chat, id) = (chat.into(), id.into());
    layers(window, cx, move |l, window, cx| {
        let view = cx.new(|cx| super::viewer::Viewer::new(chat, id, small, window, cx));
        l.push(Place::Flight, view, window, cx);
    });
}

/// A dialog in the middle of the window. It closes when it emits `DismissEvent`, on Escape, or on a
/// click beside it.
pub fn dialog<V: ManagedView>(view: Entity<V>, window: &mut Window, cx: &mut App) {
    layers(window, cx, move |l, window, cx| l.push(Place::Centre, view, window, cx));
}
/// A popover beside `at`, usually the bounds a button's `on_open` gave.
pub fn popover<V: ManagedView>(view: Entity<V>, at: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
    layers(window, cx, move |l, window, cx| l.push(Place::Beside(at), view, window, cx));
}
/// Whether what opens beside `at` hangs below it. In the lower part of the window it stands above.
pub fn hangs(at: Bounds<Pixels>, window: &Window) -> bool {
    at.bottom() < window.viewport_size().height * 0.6
}
/// A menu at a point (a right click) or below a button's bounds.
pub fn menu(menu: Menu, at: impl Into<MenuAt>, window: &mut Window, cx: &mut App) {
    let place = match at.into() {
        MenuAt::Point(p) => Place::At(p),
        MenuAt::Below(b) => Place::Beside(b),
    };
    let view = cx.new(|cx| MenuView::new(menu, cx));
    layers(window, cx, move |l, window, cx| l.push(place, view, window, cx));
}
#[derive(Clone, Copy)]
pub enum MenuAt {
    Point(Point<Pixels>),
    Below(Bounds<Pixels>),
}
impl MenuAt {
    /// For something that is opened in its place.
    pub fn bounds(self) -> Bounds<Pixels> {
        match self {
            MenuAt::Point(p) => Bounds::new(p, gpui::size(px(0.), px(0.))),
            MenuAt::Below(b) => b,
        }
    }
}
impl From<Point<Pixels>> for MenuAt {
    fn from(p: Point<Pixels>) -> Self {
        Self::Point(p)
    }
}
impl From<Bounds<Pixels>> for MenuAt {
    fn from(b: Bounds<Pixels>) -> Self {
        Self::Below(b)
    }
}

/// Asks before something that cannot be undone. `verb` names the button: "Delete chat".
pub fn confirm(
    title: impl Into<SharedString>,
    text: impl Into<SharedString>,
    verb: impl Into<SharedString>,
    then: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let (title, text, verb) = (title.into(), text.into(), verb.into());
    let view = cx.new(|cx| Confirm { title, text, verb, bad: true, then: Rc::new(then), focus: cx.focus_handle() });
    dialog(view, window, cx);
}

/// Asks before something other people notice but nobody loses anything by.
pub fn propose(
    title: impl Into<SharedString>,
    text: impl Into<SharedString>,
    verb: impl Into<SharedString>,
    then: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let (title, text, verb) = (title.into(), text.into(), verb.into());
    let view = cx.new(|cx| Confirm { title, text, verb, bad: false, then: Rc::new(then), focus: cx.focus_handle() });
    dialog(view, window, cx);
}
struct Confirm {
    title: SharedString,
    text: SharedString,
    verb: SharedString,
    bad: bool,
    then: Rc<dyn Fn(&mut Window, &mut App)>,
    focus: FocusHandle,
}
impl gpui::EventEmitter<DismissEvent> for Confirm {}
impl Focusable for Confirm {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl Confirm {
    fn go(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        (self.then.clone())(window, cx);
        cx.emit(DismissEvent);
    }
}
impl Render for Confirm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .on_key_down(cx.listener(|this, e: &gpui::KeyDownEvent, window, cx| {
                // On a button, Enter belongs to that button: on Cancel it cancels.
                if e.keystroke.key == "enter" && this.focus.is_focused(window) {
                    this.go(window, cx)
                }
            }))
            .child(
                super::kit::dialog(self.title.clone(), 380., cx)
                    .focus(&self.focus)
                    .asks()
                    // Enter works before any button has the keyboard, and nobody may find that out by trying.
                    .about(format!("{} Enter: {}. Escape: Cancel.", self.text, self.verb))
                    .child(div().text_color(cx.look().t.text2).line_height(px(19.)).child(words(self.text.clone())))
                    .action(button("cancel", "Cancel").on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))))
                    .action(
                        if self.bad { button("confirm", self.verb.clone()).danger() } else { button("confirm", self.verb.clone()).primary() }
                            .on_click(cx.listener(|this, _, window, cx| this.go(window, cx))),
                    ),
            )
    }
}

// ---- toasts -----------------------------------------------------------------------------------

/// A short message in the top right corner of the window.
#[derive(Clone)]
pub struct Toast {
    pub text: SharedString,
    pub icon: SharedString,
    pub bad: bool,
    pub action: Option<(SharedString, Rc<dyn Fn(&mut Window, &mut App)>)>,
    pub lasts: Duration,
    /// An indicator with a name replaces the one it follows instead of stacking up below it.
    pub slot: Option<&'static str>,
}
impl Toast {
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self { text: text.into(), icon: "check-circle".into(), bad: false, action: None, lasts: Duration::from_millis(3200), slot: None }
    }
    pub fn error(text: impl Into<SharedString>) -> Self {
        Self { icon: "warning-circle".into(), bad: true, lasts: Duration::from_secs(6), ..Self::new(text) }
    }
    pub fn icon(mut self, icon: &str) -> Self {
        self.icon = icon.to_owned().into();
        self
    }
    pub fn lasts(mut self, d: Duration) -> Self {
        self.lasts = d;
        self
    }
    pub fn slot(mut self, name: &'static str) -> Self {
        self.slot = Some(name);
        self
    }
    pub fn action(mut self, label: impl Into<SharedString>, f: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.action = Some((label.into(), Rc::new(f)));
        self
    }
}
pub fn toast(toast: Toast, window: &mut Window, cx: &mut App) {
    layers(window, cx, move |l, window, cx| l.toast(toast, window, cx));
}
/// Copies text and says so.
pub fn copy(text: impl Into<String>, what: &str, window: &mut Window, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(text.into()));
    toast(Toast::new(format!("{what} copied")).icon("copy"), window, cx);
}

// ---- layers -----------------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub enum Place {
    Centre,
    /// Covers the window.
    Full,
    /// The same, for something that brings its own way of arriving with [`Effect::Grow`].
    Flight,
    At(Point<Pixels>),
    Beside(Bounds<Pixels>),
}

struct Layer {
    id: u64,
    place: Place,
    /// Where it was asked for, which is where it comes from.
    from: Option<Bounds<Pixels>>,
    view: AnyView,
    open: bool,
    /// Where the keyboard goes back to.
    before: Option<FocusHandle>,
    /// Around all of it, so that Tab stays inside.
    trap: FocusHandle,
    _sub: Subscription,
}

struct Shown {
    id: u64,
    toast: Toast,
    open: bool,
    _timer: Task<()>,
}

/// Everything that floats: menus, popovers, dialogs and toasts, drawn above the whole window.
pub struct Layers {
    items: Vec<Layer>,
    toasts: Vec<Shown>,
    next: u64,
}

impl Layers {
    pub fn new(_: &mut Context<Self>) -> Self {
        Self { items: vec![], toasts: vec![], next: 0 }
    }

    pub fn push<V: ManagedView>(&mut self, place: Place, view: Entity<V>, window: &mut Window, cx: &mut Context<Self>) {
        self.next += 1;
        let id = self.next;
        let mut before = window.focused(cx);
        // A new menu or popover replaces the one that was open, and gives the keyboard back in its place.
        if matches!(place, Place::At(_) | Place::Beside(_)) {
            for l in self.items.iter_mut().filter(|l| l.open && matches!(l.place, Place::At(_) | Place::Beside(_))) {
                l.open = false;
                before = l.before.take().or(before);
            }
        }
        let from = match place {
            Place::At(p) => Some(Bounds::new(p, gpui::size(px(0.), px(0.)))),
            Place::Beside(b) => Some(b),
            // What the pointer was on. The keyboard has no place, and then it comes out of its own middle.
            _ => (!window.last_input_was_keyboard()).then(|| Bounds::new(window.mouse_position(), gpui::size(px(0.), px(0.)))),
        };
        let sub = cx.subscribe_in(&view, window, move |this, _, _: &DismissEvent, window, cx| this.close(id, window, cx));
        view.focus_handle(cx).focus(window, cx);
        self.items.push(Layer { id, place, from, view: view.into(), open: true, before, trap: cx.focus_handle(), _sub: sub });
        cx.notify();
    }

    fn close(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(l) = self.items.iter_mut().find(|l| l.id == id && l.open) {
            l.open = false;
            if let Some(before) = l.before.take() {
                before.focus(window, cx);
            }
            cx.notify();
        }
    }

    /// Closes the topmost layer; false when there was none.
    pub fn close_top(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(id) = self.items.iter().rev().find(|l| l.open).map(|l| l.id) else { return false };
        self.close(id, window, cx);
        true
    }

    pub fn is_open(&self) -> bool {
        self.items.iter().any(|l| l.open)
    }

    /// Whether something covers the whole window, such as a picture shown large.
    pub fn is_full(&self) -> bool {
        self.items.iter().any(|l| l.open && matches!(l.place, Place::Full | Place::Flight))
    }

    /// Whether what is in front takes files itself, instead of the conversation behind it.
    pub fn takes_files(&self) -> bool {
        self.items.iter().rev().find(|l| l.open).is_some_and(|l| super::dialogs::takes_files(&l.view))
    }

    pub fn close_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        while self.close_top(window, cx) {}
    }

    pub fn toast(&mut self, toast: Toast, window: &mut Window, cx: &mut Context<Self>) {
        self.next += 1;
        let id = self.next;
        let lasts = toast.lasts;
        let timer = cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(lasts).await;
            this.update(cx, |this, cx| this.drop_toast(id, cx)).ok();
        });
        // The same indicator stays where it is and only says something new.
        if let Some(shown) = self.toasts.iter_mut().find(|t| t.open && toast.slot.is_some() && t.toast.slot == toast.slot) {
            let id = shown.id;
            shown.toast = toast;
            shown._timer = cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(lasts).await;
                this.update(cx, |this, cx| this.drop_toast(id, cx)).ok();
            });
            cx.notify();
            return;
        }
        // Three at once is the most anyone reads.
        let open = self.toasts.iter().filter(|t| t.open).count();
        if open >= 3
            && let Some(t) = self.toasts.iter_mut().find(|t| t.open)
        {
            t.open = false;
        }
        self.toasts.push(Shown { id, toast, open: true, _timer: timer });
        cx.notify();
    }

    fn drop_toast(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(t) = self.toasts.iter_mut().find(|t| t.id == id) {
            t.open = false;
            cx.notify();
        }
    }
}

impl Render for Layers {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.look().clone();
        let t = look.t.clone();
        cover(window, self.is_open());
        let mut gone = vec![];
        let mut layers = vec![];
        for l in &self.items {
            // Leaving is quicker than arriving: the eye has already moved on.
            let ms = if l.open { 180 } else { 110 };
            let sample = Presence::new(("layer", SharedString::from(l.id.to_string())), l.open).transition(look.transition(ms)).sample(window, cx);
            if !sample.should_render() {
                gone.push(l.id);
                continue;
            }
            let p = sample.progress;
            let effect = match l.place {
                Place::Full | Place::Flight => look.a.motion.viewer,
                Place::Centre => look.a.motion.dialog,
                _ => look.a.motion.popover,
            };
            let from = l.from;
            let arrive = |content: gpui::AnyElement, radius: f32| {
                let content = div().child(content);
                if effect != Effect::Grow || p == 1. {
                    return look.place(content, effect, p, 1.);
                }
                let part = if matches!(l.place, Place::Centre) { Part::Dialog } else { Part::Menu };
                let frame = crate::motion::Frame { radius, ground: t.popover, line: t.line, pane: glass::pane(part, radius, &look) };
                crate::motion::grow(content.opacity(((p - 0.12) / 0.5).clamp(0., 1.)), from, p, frame).into_any_element()
            };
            let id = l.id;
            let close = cx.listener(move |this, _: &gpui::MouseDownEvent, window, cx| this.close(id, window, cx));
            // One that is on its way out no longer keeps the pointer from what is below it.
            let open = l.open;
            let content = div().when(open, |el| el.occlude()).child(Within(glass::lying(l.view.clone(), !matches!(l.place, Place::Full | Place::Flight)).into_any_element())).focus_trap(("trap", l.id), &l.trap);
            let el = match l.place {
                Place::Flight if open && effect == Effect::Grow => div().size_full().occlude().child(content.size_full()).into_any_element(),
                Place::Full | Place::Flight => div().size_full().when(open, |el| el.occlude()).child(look.place(content.size_full(), effect, p, 1.)).into_any_element(),
                Place::Centre => div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(t.shade.opacity(t.shade.a * p))
                    .when(open, |el| el.occlude().on_mouse_down(MouseButton::Left, close))
                    .child(arrive(content.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()).into_any_element(), 16.))
                    .into_any_element(),
                Place::At(at) => div()
                    .size_full()
                    .when(open, |el| el.occlude().on_any_mouse_down(close))
                    .child(anchored().position(at).snap_to_window_with_margin(px(8.)).child(arrive(content.into_any_element(), 12.)))
                    .into_any_element(),
                Place::Beside(b) => {
                    let below = hangs(b, window);
                    let left = b.left() < window.viewport_size().width * 0.6;
                    let (corner, x, y) = match (below, left) {
                        (true, true) => (gpui::Anchor::TopLeft, b.left(), b.bottom() + px(6.)),
                        (true, false) => (gpui::Anchor::TopRight, b.right(), b.bottom() + px(6.)),
                        (false, true) => (gpui::Anchor::BottomLeft, b.left(), b.top() - px(6.)),
                        (false, false) => (gpui::Anchor::BottomRight, b.right(), b.top() - px(6.)),
                    };
                    div()
                        .size_full()
                        .when(open, |el| el.occlude().on_any_mouse_down(close))
                        .child(
                            anchored()
                                .anchor(corner)
                                .position(point(x, y))
                                .snap_to_window_with_margin(px(8.))
                                .child(arrive(content.into_any_element(), 12.)),
                        )
                        .into_any_element()
                }
            };
            layers.push(div().absolute().top_0().left_0().size_full().child(el));
        }
        if !gone.is_empty() {
            let weak = cx.weak_entity();
            cx.defer(move |cx| {
                weak.update(cx, |this, _| this.items.retain(|l| !gone.contains(&l.id))).ok();
            });
        }

        let mut over = vec![];
        let look = look.on_glass();
        let t = look.t.clone();
        let widest = (f32::from(window.viewport_size().width) - 2. * GUTTER).min(460.);
        let toasts: Vec<_> = self
            .toasts
            .iter()
            .filter_map(|s| {
                let ms = if s.open { 220 } else { 130 };
                let sample = Presence::new(("toast", SharedString::from(s.id.to_string())), s.open).transition(look.transition(ms)).sample(window, cx);
                if !sample.should_render() {
                    over.push(s.id);
                    return None;
                }
                let id = s.id;
                let ink = if s.toast.bad { t.danger } else { t.accent_ink };
                let body = glass::card(row(), Part::Menu, 12., &look)
                    .id(("toast", id))
                    .occlude()
                    .gap(px(9.))
                    .min_h(px(40.))
                    .max_w(px(widest))
                    .pl(px(13.))
                    .pr(px(if s.toast.action.is_some() { 6. } else { 15. }))
                    .py(px(5.))
                    .role(Role::Status)
                    .aria_label(s.toast.text.clone())
                    .map(|el| aloud(el, s.toast.bad))
                    .child(icon(&s.toast.icon, 17., ink))
                    .child(div().min_w_0().line_height(px(18.)).child(words(s.toast.text.clone())))
                    .when_some(s.toast.action.clone(), |el, (label, f)| {
                        el.child(button("toast-action", label).quiet().small().on_click(cx.listener(move |this, _, window, cx| {
                            f(window, cx);
                            this.drop_toast(id, cx)
                        })))
                    });
                Some(look.place(body, look.a.motion.toast, sample.progress, 1.))
            })
            .collect();
        if !over.is_empty() {
            let weak = cx.weak_entity();
            cx.defer(move |cx| {
                weak.update(cx, |this, _| this.toasts.retain(|s| !over.contains(&s.id))).ok();
            });
        }

        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .children(layers.into_iter().enumerate().map(|(i, l)| deferred(l).with_priority(10 + i)))
            .when(!toasts.is_empty(), |el| {
                el.child(
                    deferred(
                        col()
                            .absolute()
                            .top(px(BAR + 12.))
                            .right(px(GUTTER))
                            .items_end()
                            .gap(px(8.))
                            .children(toasts),
                    )
                    .with_priority(100),
                )
            })
    }
}

/// Marks what is laid out in it as part of a layer (see [`tip`]).
struct Within(AnyElement);

impl Element for Within {
    type RequestLayoutState = ();
    type PrepaintState = ();
    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let before = ABOVE.replace(true);
        let id = self.0.request_layout(window, cx);
        ABOVE.set(before);
        (id, ())
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        // Lists make their rows only now.
        let before = ABOVE.replace(true);
        self.0.prepaint(window, cx);
        ABOVE.set(before);
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.0.paint(window, cx);
    }
}

// ---- menus ------------------------------------------------------------------------------------

type Run = Rc<dyn Fn(&mut Window, &mut App)>;

#[derive(Clone)]
enum Entry {
    /// `checked` is there for what can be on or off.
    Item { icon: SharedString, label: SharedString, keys: Option<SharedString>, danger: bool, checked: Option<bool>, off: bool, run: Run },
    Sub { icon: SharedString, label: SharedString, menu: Rc<Menu> },
    Line,
    Label(SharedString),
    Emoji { list: Vec<SharedString>, current: Option<SharedString>, pick: Rc<dyn Fn(SharedString, &mut Window, &mut App)>, more: Run },
}
impl Entry {
    fn usable(&self) -> bool {
        matches!(self, Entry::Item { off: false, .. } | Entry::Sub { .. } | Entry::Emoji { .. })
    }
}

/// A menu being built. Actions take effect after the menu has closed.
#[derive(Clone, Default)]
pub struct Menu {
    entries: Vec<Entry>,
}

impl Menu {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn item(mut self, icon: &str, label: impl Into<SharedString>, run: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.entries.push(Entry::Item {
            icon: icon.to_owned().into(),
            label: label.into(),
            keys: None,
            danger: false,
            checked: None,
            off: false,
            run: Rc::new(run),
        });
        self
    }
    fn last(mut self, f: impl FnOnce(&mut Entry)) -> Self {
        if let Some(e) = self.entries.last_mut() {
            f(e)
        }
        self
    }
    /// The shortcut of the item just added. Nothing stands for none.
    pub fn keys(self, k: &str) -> Self {
        let k = (!k.is_empty()).then(|| SharedString::from(k.to_owned()));
        self.last(|e| {
            if let Entry::Item { keys, .. } = e {
                *keys = k
            }
        })
    }
    pub fn danger(self) -> Self {
        self.last(|e| {
            if let Entry::Item { danger, .. } = e {
                *danger = true
            }
        })
    }
    pub fn checked(self, on: bool) -> Self {
        self.last(|e| {
            if let Entry::Item { checked, .. } = e {
                *checked = Some(on)
            }
        })
    }
    pub fn disabled(self, on: bool) -> Self {
        self.last(|e| {
            if let Entry::Item { off, .. } = e {
                *off = on
            }
        })
    }
    pub fn line(mut self) -> Self {
        if !matches!(self.entries.last(), None | Some(Entry::Line)) {
            self.entries.push(Entry::Line);
        }
        self
    }
    pub fn label(mut self, text: impl Into<SharedString>) -> Self {
        self.entries.push(Entry::Label(text.into()));
        self
    }
    pub fn sub(mut self, icon: &str, label: impl Into<SharedString>, menu: Menu) -> Self {
        self.entries.push(Entry::Sub { icon: icon.to_owned().into(), label: label.into(), menu: Rc::new(menu) });
        self
    }
    /// A row of emoji to react with. Picking the current one again removes it (an empty string); behind the last
    /// one is a way to all the others.
    pub fn emoji(
        mut self,
        list: Vec<SharedString>,
        current: Option<SharedString>,
        pick: impl Fn(SharedString, &mut Window, &mut App) + 'static,
        more: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.entries.push(Entry::Emoji { list, current, pick: Rc::new(pick), more: Rc::new(more) });
        self
    }
    pub fn when(self, on: bool, f: impl FnOnce(Self) -> Self) -> Self {
        if on { f(self) } else { self }
    }
}

struct MenuView {
    /// The menu shown now, below the ones it was opened from.
    stack: Vec<(SharedString, Rc<Menu>)>,
    at: Option<usize>,
    /// Where in a row of emoji the keyboard is.
    nth: usize,
    focus: FocusHandle,
}
impl gpui::EventEmitter<DismissEvent> for MenuView {}
impl Focusable for MenuView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl MenuView {
    fn new(menu: Menu, cx: &mut Context<Self>) -> Self {
        Self { stack: vec![(SharedString::default(), Rc::new(menu))], at: None, nth: 0, focus: cx.focus_handle() }
    }
    fn top(&self) -> Rc<Menu> {
        self.stack.last().map(|(_, m)| m.clone()).unwrap_or_default()
    }
    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let menu = self.top();
        let usable: Vec<usize> = menu.entries.iter().enumerate().filter(|(_, e)| e.usable()).map(|(i, _)| i).collect();
        if usable.is_empty() {
            return;
        }
        let now = self.at.and_then(|a| usable.iter().position(|&u| u == a));
        let next = match (now, by > 0) {
            (None, true) => 0,
            (None, false) => usable.len() - 1,
            (Some(i), _) => (i as isize + by).rem_euclid(usable.len() as isize) as usize,
        };
        self.at = Some(usable[next]);
        // Into a row of emoji at the one that is there already.
        if let Entry::Emoji { list, current, .. } = &menu.entries[usable[next]] {
            self.nth = list.iter().position(|e| current.as_ref() == Some(e)).unwrap_or(0);
        }
        cx.notify();
    }
    /// Goes along a row of emoji. False when the keyboard is on something else.
    fn along(&mut self, by: isize, cx: &mut Context<Self>) -> bool {
        let menu = self.top();
        let Some(Entry::Emoji { list, .. }) = self.at.and_then(|i| menu.entries.get(i)) else { return false };
        self.nth = (self.nth as isize + by).clamp(0, list.len() as isize) as usize;
        cx.notify();
        true
    }
    fn back(&mut self, cx: &mut Context<Self>) {
        if self.stack.len() > 1 {
            self.stack.pop();
            self.at = None;
            cx.notify();
        }
    }
    fn pick(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        match self.top().entries.get(i) {
            Some(Entry::Item { off: false, run, .. }) => {
                let run = run.clone();
                cx.emit(DismissEvent);
                window.defer(cx, move |window, cx| run(window, cx));
            }
            Some(Entry::Sub { label, menu, .. }) => {
                self.stack.push((label.clone(), menu.clone()));
                self.at = None;
                cx.notify();
            }
            Some(Entry::Emoji { list, current, pick, more }) => {
                let (pick, more) = (pick.clone(), more.clone());
                let chosen = list.get(self.nth).map(|e| if current.as_ref() == Some(e) { SharedString::default() } else { e.clone() });
                cx.emit(DismissEvent);
                window.defer(cx, move |window, cx| match chosen {
                    Some(emoji) => pick(emoji, window, cx),
                    None => more(window, cx),
                });
            }
            _ => {}
        }
    }
}

impl Render for MenuView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.look().clone();
        let t = look.t.clone();
        let menu = self.top();
        let nested = (self.stack.len() > 1).then(|| self.stack.last().map(|s| s.0.clone())).flatten();
        let usable = menu.entries.iter().filter(|e| e.usable()).count();
        let limit = window.viewport_size().height - px(16.);
        surface(&look)
            .id("menu")
            .track_focus(&self.focus)
            .role(Role::Menu)
            .aria_size_of_set(usable)
            .when_some(nested.clone(), |el, label| el.aria_label(label))
            .min_w(px(210.))
            .max_w(px(340.))
            .max_h(limit)
            .overflow_y_scroll()
            .p(px(5.))
            .text_size(px(13.))
            .on_key_down(cx.listener(|this, e: &gpui::KeyDownEvent, window, cx| {
                match e.keystroke.key.as_str() {
                    "tab" if e.keystroke.modifiers.shift => this.step(-1, cx),
                    "down" | "tab" => this.step(1, cx),
                    "up" => this.step(-1, cx),
                    "right" if this.along(1, cx) => {}
                    "left" if this.along(-1, cx) => {}
                    key @ ("enter" | "space" | "right") => {
                        // Right only goes further in, as Left only goes back.
                        let further = this.at.is_some_and(|i| matches!(this.top().entries.get(i), Some(Entry::Sub { .. })));
                        if let Some(i) = this.at.filter(|_| key != "right" || further) {
                            this.pick(i, window, cx)
                        }
                    }
                    "left" | "backspace" => this.back(cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .when_some(nested, |el, label| {
                el.child(
                    row()
                        .id("back")
                        .h(px(30.))
                        .px(px(8.))
                        .gap(px(8.))
                        .rounded(px(7.))
                        .cursor_pointer()
                        .hover(move |s| s.bg(t.hover))
                        .font_weight(FontWeight::SEMIBOLD)
                        .role(Role::Button)
                        .aria_label("Back")
                        .child(icon("caret-left", 15., t.text2))
                        .child(words(label))
                        .on_click(cx.listener(|this, _, _, cx| this.back(cx))),
                )
                .child(div().h(px(1.)).mx(px(8.)).my(px(4.)).bg(t.line))
            })
            .children(menu.entries.iter().enumerate().map(|(i, e)| match e {
                Entry::Line => div().h(px(1.)).mx(px(8.)).my(px(4.)).bg(t.line).into_any_element(),
                Entry::Label(text) => {
                    read(("label", i), text.clone()).px(px(8.)).pt(px(6.)).pb(px(3.)).child(heading(text.clone(), cx)).into_any_element()
                }
                Entry::Emoji { list, current, .. } => row()
                    .px(px(2.))
                    .pb(px(4.))
                    .gap(px(1.))
                    .children((0..=list.len()).map(|n| {
                        let emoji = list.get(n);
                        let (on, here) = (emoji.is_some() && current.as_ref() == emoji, self.at == Some(i) && self.nth == n);
                        let said = match emoji {
                            Some(e) if on => format!("Take back {e}"),
                            Some(e) => format!("React with {e}"),
                            None => "More emoji".to_owned(),
                        };
                        div()
                            .id(("quick", n))
                            .size(px(36.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(18.))
                            .cursor_pointer()
                            .when(on, |el| el.bg(t.accent.opacity(0.22)))
                            .when(here, |el| el.bg(if on { t.accent.opacity(0.4) } else { t.press }).aria_active_descendant())
                            .hover(move |s| s.bg(t.press))
                            .role(Role::MenuItem)
                            .aria_label(said)
                            .child(match emoji {
                                Some(e) => crate::ui::kit::emoji(e.clone(), 24.),
                                None => icon("plus", 18., t.text2).into_any_element(),
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.nth = n;
                                this.pick(i, window, cx)
                            }))
                    }))
                    .into_any_element(),
                Entry::Item { .. } | Entry::Sub { .. } => {
                    let (glyph, label, keys, danger, checked, off, more) = match e {
                        Entry::Item { icon, label, keys, danger, checked, off, .. } => {
                            (icon.clone(), label.clone(), keys.clone(), *danger, *checked, *off, false)
                        }
                        Entry::Sub { icon, label, .. } => (icon.clone(), label.clone(), None, false, None, false, true),
                        _ => unreachable!("other entries are handled above"),
                    };
                    let ink = if danger { t.danger } else { t.text };
                    row()
                        .id(("item", i))
                        .h(px(30.))
                        .px(px(8.))
                        .gap(px(10.))
                        .rounded(px(7.))
                        .text_color(ink)
                        .role(if checked.is_some() { Role::MenuItemCheckBox } else { Role::MenuItem })
                        .when_some(checked, |el, on| el.aria_toggled(on.into()))
                        .aria_label(if more { format!("{label}, more choices").into() } else { label.clone() })
                        .aria_position_in_set(menu.entries[..i].iter().filter(|e| e.usable()).count())
                        .when(self.at == Some(i), |el| el.bg(t.press).aria_active_descendant())
                        .when(off, |el| unusable(el).opacity(0.4))
                        .when(!off, |el| {
                            el.cursor_pointer()
                                .hover(move |s| s.bg(if danger { t.danger.opacity(0.14) } else { t.press }))
                                // Where there is little room a menu covers what opened it. The second click of a double
                                // one was meant for that, and must not start whatever has come below the pointer.
                                .on_click(cx.listener(move |this, e: &gpui::ClickEvent, window, cx| {
                                    if e.click_count() < 2 {
                                        this.pick(i, window, cx)
                                    }
                                }))
                        })
                        .child(if glyph.is_empty() {
                            div().w(px(16.)).into_any_element()
                        } else {
                            icon(&glyph, 16., if danger { t.danger } else { t.text2 }).into_any_element()
                        })
                        .child(grow().whitespace_nowrap().overflow_hidden().text_ellipsis().child(words(label)))
                        .when_some(keys, |el, k| el.child(div().text_size(px(12.)).text_color(t.text3).child(k)))
                        .when(checked == Some(true), |el| el.child(icon("check-bold", 13., t.accent_ink)))
                        .when(more, |el| el.child(icon("caret-right", 13., t.text3)))
                        .into_any_element()
                }
            }))
    }
}
