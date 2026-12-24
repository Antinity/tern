//! What people see of a new version: a strip below the list, a button on the rail while there is no list, the question
//! whether Tern may close for it, and a group in Settings > About.

use std::path::Path;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, AppContext, AsyncWindowContext, Context, DismissEvent, Div, EventEmitter, FocusHandle, Focusable, FontWeight,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Render, Role, SharedString, Stateful, StatefulInteractiveElement, Styled,
    WeakEntity, Window, div, prelude::FluentBuilder, px,
};

use super::chat::text::open_url;
use super::fmt;
use super::kit::*;
use super::nav::{self, ShellGlobal, Toast};
use super::settings::steady;
use super::shell::Shell;
use crate::hub::ActiveHub;
use crate::install::VERSION;
use crate::model::now;
use crate::settings::{ActiveSettings, change};
use crate::theme::{ActiveLook, Tokens};
use crate::update::{ActiveUpdater, Looked, News, State, Told};

/// A column narrower than this has no room for the words on the button.
const NARROW: f32 = 300.;
/// The page with every version.
const RELEASES: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/releases");

fn megabytes(bytes: u64) -> u64 {
    (bytes + 500_000) / 1_000_000
}

/// The main thing to do about a new version, whatever that is at the moment.
fn go(window: &mut Window, cx: &mut App) {
    let updater = cx.updater();
    match updater.read(cx).state.clone() {
        State::Available(news) | State::Failed { news, here: false, .. } => match updater.read(cx).page(&news) {
            Some(page) => open_url(&page),
            None => updater.update(cx, |u, cx| u.fetch(cx)),
        },
        State::Ready(news) | State::Failed { news, here: true, .. } => ask(news, Ask::Install, window, cx),
        State::Newest | State::Fetching(..) | State::Installing(_) => {}
    }
}

/// What the main thing is called, and its sign.
fn verb(state: &State, cx: &App) -> Option<(&'static str, &'static str)> {
    Some(match state {
        State::Available(news) if cx.updater().read(cx).page(news).is_some() => ("Download", "arrow-square-out"),
        State::Available(_) => ("Download", "download-simple"),
        State::Ready(_) => ("Restart", "arrow-clockwise"),
        State::Failed { .. } => ("Try again", "arrow-clockwise"),
        State::Newest | State::Fetching(..) | State::Installing(_) => return None,
    })
}

// ---- the strip ----------------------------------------------------------------------------------

/// The strip at the bottom of a column that is `width` wide, or nothing when there is nothing new.
pub fn strip(width: f32, window: &mut Window, cx: &App) -> Option<AnyElement> {
    let updater = cx.updater();
    let updater = updater.read(cx);
    let body = content(&updater.state, width, cx)?;
    // It comes up from the edge once, wherever people are at that moment.
    let look = cx.look();
    let length = look.duration(240);
    let gone = updater.since.elapsed();
    if gone >= length {
        return Some(body.into_any_element());
    }
    window.request_animation_frame();
    let part = look.ease(gone.as_secs_f32() / length.as_secs_f32()).clamp(0., 1.);
    Some(div().flex_none().w_full().h(px(FOOT * part)).overflow_hidden().child(body).into_any_element())
}

fn content(state: &State, width: f32, cx: &App) -> Option<Stateful<Div>> {
    let t = cx.look().t.clone();
    let narrow = width < NARROW;
    let small = || div().text_size(px(12.)).line_height(px(17.)).text_color(t.sun_text2);
    let line = |el: Div| el.overflow_hidden().whitespace_nowrap().text_ellipsis();
    let (first, second) = match state {
        State::Newest => return None,
        State::Available(news) => {
            let size = small().flex_none().child(format!("{} MB", megabytes(news.size)));
            let more = (!news.notes.is_empty()).then(|| whats_new(news.clone(), &t));
            (format!("Tern {} is available", news.version), row().gap(px(8.)).child(size).children(more))
        }
        State::Fetching(news, here) => {
            let share = *here as f32 / news.size as f32;
            let bar = div()
                .id("update-bar")
                .flex_1()
                .h(px(4.))
                .rounded(px(2.))
                .bg(t.sun_text.opacity(0.2))
                .role(Role::ProgressIndicator)
                .aria_label("Download")
                .aria_numeric_value((share * 100.).round() as f64)
                .aria_min_numeric_value(0.)
                .aria_max_numeric_value(100.)
                .child(div().h_full().rounded(px(2.)).bg(t.sun_text).w(gpui::relative(share.clamp(0., 1.))));
            let said = small().flex_none().font_features(steady()).child(format!("{} of {} MB", megabytes(*here), megabytes(news.size)));
            (format!("Downloading Tern {}", news.version), row().h(px(17.)).gap(px(8.)).child(bar).child(said))
        }
        State::Ready(news) => ("Restart to update".to_owned(), line(small()).child(format!("Tern {} is downloaded", news.version))),
        State::Installing(news) => (format!("Installing Tern {}", news.version), line(small()).child("Tern closes in a moment")),
        // A reason takes as many lines as it needs.
        State::Failed { why, .. } => ("The update did not work".to_owned(), small().child(why.clone())),
    };
    let end = match state {
        State::Fetching(..) => act("update-stop", "Cancel", "Cancel the download", "x", true, &t).on_click(|_, _, cx| cx.updater().update(cx, |u, cx| u.stop(cx))).into_any_element(),
        State::Installing(_) => div().flex_none().size(px(32.)).flex().items_center().justify_center().child(spinner(18., t.sun_text, cx)).into_any_element(),
        state => {
            let (label, glyph) = verb(state, cx)?;
            act("update-go", label, format!("{label}: {first}"), glyph, narrow, &t).on_click(|_, window, cx| go(window, cx)).into_any_element()
        }
    };
    Some(
        aloud(row().id("update").role(Role::Status).aria_label(first.clone()), false)
            .flex_none()
            .w_full()
            .min_h(px(FOOT))
            .py(px(10.))
            .px(px(GUTTER))
            .gap(px(12.))
            .bg(t.sun)
            .occlude()
            .child(grow().child(line(div()).text_size(px(13.)).line_height(px(18.)).font_weight(FontWeight::SEMIBOLD).text_color(t.sun_text).child(first)).child(second))
            .child(end),
    )
}

/// A ring for something that lets nothing through, with the ground it stands on between the two.
fn standing_off(ring: gpui::Hsla, ground: gpui::Hsla) -> Vec<gpui::BoxShadow> {
    let one = |color, spread| gpui::BoxShadow { color, offset: Default::default(), blur_radius: px(0.), spread_radius: px(spread), inset: false };
    vec![one(ring, 3.5), one(ground, 1.5)]
}

/// The button at the end of the strip, in the colours of the strip the other way round. A `narrow` one is only its sign.
fn act(id: &'static str, label: &'static str, name: impl Into<SharedString>, glyph: &str, narrow: bool, t: &Tokens) -> Stateful<Div> {
    let (ground, ink) = (t.sun_text, t.sun);
    let around = standing_off(ground, t.sun);
    row()
        .id(id)
        .flex_none()
        .justify_center()
        .h(px(32.))
        .gap(px(6.))
        .map(|el| if narrow { el.w(px(32.)) } else { el.px(px(12.)) })
        .rounded(px(8.))
        .bg(ground)
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(ink)
        .whitespace_nowrap()
        .cursor_pointer()
        .tab_index(0)
        .focus_visible(move |s| s.shadow(around))
        .hover(move |s| s.bg(ground.opacity(0.86)))
        .active(move |s| s.bg(ground.opacity(0.74)))
        .role(Role::Button)
        .aria_label(name)
        .child(icon(glyph, 16., ink))
        .map(|el| if narrow { el.tooltip(tip(label, None)) } else { el.child(label) })
}

/// Leads to what is new, before anything is downloaded.
fn whats_new(news: News, t: &Tokens) -> impl IntoElement + use<> {
    let ink = t.sun_text;
    div()
        .id("update-news")
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .text_size(px(12.))
        .line_height(px(17.))
        .text_color(t.sun_text2)
        .underline()
        .rounded(px(4.))
        .cursor_pointer()
        .tab_index(0)
        .focus_visible(ring(ink))
        .hover(move |s| s.text_color(ink))
        .role(Role::Button)
        .aria_label(format!("What is new in Tern {}", news.version))
        .child("What is new")
        .on_click(move |_, window, cx| ask(news.clone(), Ask::Fetch, window, cx))
}

// ---- on the rail --------------------------------------------------------------------------------

/// How far a download is, for where there is no room for a bar.
fn percent(news: &News, here: u64) -> String {
    format!("{}%", here * 100 / news.size.max(1))
}

/// What the button on the rail stands for.
fn in_words(cx: &App) -> SharedString {
    match &cx.updater().read(cx).state {
        State::Newest => SharedString::default(),
        State::Available(news) => format!("Download Tern {}, {} MB", news.version, megabytes(news.size)).into(),
        State::Fetching(news, here) => format!("Downloading Tern {}, {}", news.version, percent(news, *here)).into(),
        State::Ready(news) => format!("Restart to update to Tern {}", news.version).into(),
        State::Installing(news) => format!("Installing Tern {}", news.version).into(),
        State::Failed { .. } => "The update did not work".into(),
    }
}

/// Stands for the strip while there is no list that it could be below.
pub fn on_rail(wide: bool, cx: &App) -> Option<AnyElement> {
    let t = cx.look().t.clone();
    let state = cx.updater().read(cx).state.clone();
    let (ground, ink) = (t.sun, t.sun_text);
    let sign = match &state {
        State::Newest => return None,
        State::Fetching(news, here) => {
            let small = div().text_size(px(11.)).line_height(px(14.)).font_weight(FontWeight::SEMIBOLD).font_features(steady());
            small.child(percent(news, *here)).into_any_element()
        }
        State::Installing(_) => spinner(18., ink, cx),
        State::Failed { .. } => icon("warning-circle", 20., ink).into_any_element(),
        State::Available(_) | State::Ready(_) => icon(verb(&state, cx)?.1, 20., ink).into_any_element(),
    };
    let label = verb(&state, cx).map_or("Updating", |(label, _)| label);
    let (at, track) = anchor();
    // Not in the accent, which may be yellow too.
    let around = standing_off(t.text, t.rail);
    let button = div()
        .id("update-rail")
        .relative()
        .flex()
        .items_center()
        .h(px(40.))
        .rounded(px(20.))
        .bg(ground)
        .text_color(ink)
        .map(|el| if wide { el.w_full().px(px(9.)).gap(px(9.)) } else { el.w(px(40.)).mx(px(4.)).justify_center() })
        .occlude()
        .cursor_pointer()
        .tab_index(0)
        .focus_visible(move |s| s.shadow(around))
        .hover(move |s| s.bg(ground.opacity(0.88)))
        .active(move |s| s.bg(ground.opacity(0.76)))
        .role(Role::Button)
        .aria_label(in_words(cx))
        .child(track)
        .child(div().w(px(28.)).flex().flex_none().justify_center().child(sign))
        .map(|el| if wide { el.child(grow().font_weight(FontWeight::SEMIBOLD).child(label)) } else { el.tooltip(tip_of(in_words, None)) })
        .on_click(move |_, window, cx| match cx.updater().read(cx).state {
            State::Available(_) | State::Ready(_) => go(window, cx),
            // There is more to this than has room here.
            _ => {
                let view = cx.new(Card::new);
                nav::popover(view, at.get(), window, cx)
            }
        });
    Some(button.into_any_element())
}

/// The strip on a card of its own, opened from the rail.
struct Card {
    focus: FocusHandle,
}
impl EventEmitter<DismissEvent> for Card {}
impl Focusable for Card {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl Card {
    fn new(cx: &mut Context<Self>) -> Self {
        // It is about a download or what became of it, and has nothing to say after that.
        let updater = cx.updater();
        cx.observe(&updater, |_, updater, cx| {
            if matches!(updater.read(cx).state, State::Newest | State::Available(_) | State::Ready(_)) {
                cx.emit(DismissEvent)
            }
            cx.notify()
        })
        .detach();
        Self { focus: cx.focus_handle() }
    }
}
impl Render for Card {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = cx.updater().read(cx).state.clone();
        // As round as the card inside its border, which cuts nothing off at the corners.
        surface(cx.look()).track_focus(&self.focus).w(px(320.)).children(content(&state, 318., cx).map(|el| el.rounded(px(11.))))
    }
}

// ---- the question -------------------------------------------------------------------------------

/// What the dialog about a version is for.
#[derive(Clone, Copy, PartialEq)]
enum Ask {
    Fetch,
    Install,
    /// It is installed, and people want to know what they have got.
    Nothing,
}

fn ask(news: News, what: Ask, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| Question::new(news, what, None, cx));
    nav::dialog(view, window, cx);
}

/// How long a question that opens by itself takes no Enter: that one was meant for something else.
const DEAF: Duration = Duration::from_millis(900);

struct Question {
    news: News,
    what: Ask,
    /// Tern is open for another account as well, and that one closes too.
    others: bool,
    /// Since when it has been open, if nobody asked for it.
    unasked: Option<Instant>,
    focus: FocusHandle,
}
impl EventEmitter<DismissEvent> for Question {}
impl Focusable for Question {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// Whether some Tern runs for another profile beside this one.
fn others_run(root: &Path) -> bool {
    let all = root.parent().and_then(|all| std::fs::read_dir(all).ok()).into_iter().flatten().flatten();
    all.map(|p| p.file_name()).filter(|p| Some(p.as_os_str()) != root.file_name()).any(|p| p.to_str().is_some_and(crate::platform::is_running))
}

impl Question {
    fn new(news: News, what: Ask, unasked: Option<Instant>, cx: &mut Context<Self>) -> Self {
        let hub = cx.hub();
        let hub = hub.read(cx);
        let others = what == Ask::Install && !hub.demo && others_run(&hub.root);
        // While it is open, a look may find a version that is newer still, or that this one was taken back.
        let updater = cx.updater();
        cx.observe(&updater, move |_, updater, cx| {
            let holds = match updater.read(cx).state {
                State::Available(_) | State::Failed { here: false, .. } => what == Ask::Fetch,
                State::Ready(_) | State::Failed { here: true, .. } => what == Ask::Install,
                _ => false,
            };
            if !holds && what != Ask::Nothing {
                cx.emit(DismissEvent)
            }
        })
        .detach();
        Self { news, what, others, unasked, focus: cx.focus_handle() }
    }

    fn in_call(&self, cx: &App) -> bool {
        self.what == Ask::Install && cx.hub().read(cx).call.is_some()
    }

    fn go(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.in_call(cx) {
            return;
        }
        cx.emit(DismissEvent);
        let what = self.what;
        window.defer(cx, move |window, cx| match what {
            Ask::Fetch => go(window, cx),
            Ask::Install => cx.updater().update(cx, |u, cx| u.install(cx)),
            Ask::Nothing => {}
        });
    }
}

impl Render for Question {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.look().t.clone();
        let version = &self.news.version;
        let title = match self.what {
            Ask::Fetch => format!("Tern {version} is available"),
            Ask::Install => format!("Tern {version} is ready"),
            Ask::Nothing => format!("What is new in Tern {version}"),
        };
        let notes = self.news.notes.iter().map(|note| {
            let dot = div().flex_none().mt(px(8.)).size(px(4.)).rounded(px(2.)).bg(t.text3);
            row().items_start().gap(px(10.)).child(dot).child(grow().line_height(px(20.)).child(words(note.clone())))
        });
        let notes = (!self.news.notes.is_empty()).then(|| {
            let above = (self.what != Ask::Nothing).then(|| heading("What is new", cx).line_height(px(16.)));
            col().gap(px(6.)).children(above).children(notes)
        });
        let quiet = |text: &str| div().line_height(px(19.)).text_color(t.text2).child(text.to_owned());
        let loud = |text: &str| quiet(text).text_color(t.warning);
        let in_call = self.in_call(cx);
        let unsent = self.what == Ask::Install && cx.global::<ShellGlobal>().0.upgrade().is_some_and(|s| s.read(cx).has_unsent(cx));
        let body = kit_dialog(title, &self.focus, cx)
            .children(notes)
            .children(match self.what {
                Ask::Fetch => Some(quiet(&format!("The download has {} MB. You can go on using Tern meanwhile.", megabytes(self.news.size)))),
                Ask::Install => Some(quiet("Tern closes, installs it and opens again. This takes a few seconds.")),
                Ask::Nothing => None,
            })
            .children(self.others.then(|| quiet("Your other accounts close and open again too.")))
            .children(unsent.then(|| loud("Files, a recording or a change you have not sent will be lost.")))
            .children(in_call.then(|| loud("You are in a call. Tern can restart when it is over.")));
        let later = |label| button("later", label).on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)));
        let main = |label, glyph| button("main", label).primary().icon(glyph).disabled(in_call).on_click(cx.listener(|this, _, window, cx| this.go(window, cx)));
        let body = match self.what {
            Ask::Fetch => {
                let (label, glyph) = verb(&cx.updater().read(cx).state, cx).unwrap_or(("Download", "download-simple"));
                body.action(later("Later")).action(main(label, glyph))
            }
            Ask::Install => body.action(later("Later")).action(main("Restart and install", "arrow-clockwise")),
            Ask::Nothing => {
                let all = button("all", "Every version").icon("arrow-square-out").on_click(|_, _, _| open_url(RELEASES));
                body.action(all).action(later("Close"))
            }
        };
        div()
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                // On a button, Enter belongs to that button.
                let deaf = this.unasked.is_some_and(|since| since.elapsed() < DEAF);
                if e.keystroke.key == "enter" && this.focus.is_focused(window) && !deaf {
                    this.go(window, cx)
                }
            }))
            .child(body)
    }
}

/// The frame of the question, whose parts are not always there.
fn kit_dialog(title: String, focus: &FocusHandle, cx: &App) -> DialogOf {
    DialogOf(dialog(title, 460., cx).focus(focus))
}
struct DialogOf(Dialog);
impl DialogOf {
    fn children(self, some: impl IntoIterator<Item = Div>) -> Self {
        Self(some.into_iter().fold(self.0, Dialog::child))
    }
    fn action(self, el: Button) -> Dialog {
        self.0.action(el)
    }
}

// ---- what happens by itself ---------------------------------------------------------------------

/// Draws the shell again when something about a new version changes, and speaks up when it is time to.
pub fn follow(window: &mut Window, cx: &mut Context<Shell>) {
    let updater = cx.updater();
    cx.observe(&updater, |_, _, cx| cx.notify()).detach();
    cx.subscribe_in(&updater, window, |_, updater, told: &Told, window, cx| match told {
        Told::Fetched => {
            let State::Ready(news) = updater.read(cx).state.clone() else { return };
            cx.spawn_in(window, async move |shell, cx| offer(shell, news, cx).await).detach()
        }
        Told::Installed(news) => {
            let news = news.clone();
            cx.spawn_in(window, async move |shell, cx| welcome(shell, news, cx).await).detach()
        }
        Told::Pretended => {
            let said = Toast::new("Here Tern would close and open again. The demo account installs nothing.");
            nav::toast(said.icon("info").lasts(Duration::from_secs(6)), window, cx)
        }
    })
    .detach();
    updater.update(cx, |u, cx| u.begin(cx));
}

/// Asks once by itself whether Tern may restart, in a pause of a moment, so that it does not come between somebody
/// and what they are typing. While there is something in the way only the strip waits.
async fn offer(shell: WeakEntity<Shell>, news: News, cx: &mut AsyncWindowContext) {
    for _ in 0..300 {
        let news = news.clone();
        let still = shell.update_in(cx, |shell, window, cx| {
            let pause = shell.idle(window, cx).filter(|_| cx.updater().read(cx).state == State::Ready(news.clone()));
            if pause.is_some_and(|p| p >= Duration::from_millis(1200)) {
                let view = cx.new(|cx| Question::new(news, Ask::Install, Some(Instant::now()), cx));
                nav::dialog(view, window, cx);
                return false;
            }
            pause.is_some()
        });
        if !still.unwrap_or(false) {
            return;
        }
        cx.background_executor().timer(Duration::from_millis(200)).await;
    }
}

/// Says that this is a new version, as soon as somebody is there to read it.
async fn welcome(shell: WeakEntity<Shell>, news: News, cx: &mut AsyncWindowContext) {
    loop {
        let there = shell.update_in(cx, |shell, window, cx| window.is_window_active() && shell.idle(window, cx).is_some());
        match there {
            Ok(false) => cx.background_executor().timer(Duration::from_millis(500)).await,
            Ok(true) => break,
            Err(_) => return,
        }
    }
    let said = Toast::new(format!("Tern is now {}", news.version)).icon("sparkle").lasts(Duration::from_secs(15));
    let said = said.action("What is new", move |window, cx| ask(news.clone(), Ask::Nothing, window, cx));
    let _ = cx.update(|window, cx| nav::toast(said, window, cx));
}

// ---- in the settings ----------------------------------------------------------------------------

/// The group in Settings > About: whether Tern looks for new versions, and what came of it.
pub fn about(cx: &App) -> impl IntoElement + use<> {
    let on = cx.settings().look_for_updates;
    let updater = cx.updater();
    let u = updater.read(cx);
    let when = |ts: i64| {
        let when = fmt::moment(ts, now(), cx.settings().clock_24h);
        format!("Checked {}", when.replacen("Today", "today", 1).replacen("Yesterday", "yesterday", 1))
    };
    let (what, more) = match (&u.state, &u.looked) {
        (State::Available(news), Looked::At(ts, None)) => (format!("Tern {} is available", news.version), format!("{} MB. {}", megabytes(news.size), when(*ts))),
        (State::Available(news), _) => (format!("Tern {} is available", news.version), format!("{} MB", megabytes(news.size))),
        (State::Fetching(news, here), _) => (format!("Downloading Tern {}", news.version), format!("{} of {} MB", megabytes(*here), megabytes(news.size))),
        (State::Ready(news), _) => (format!("Tern {} is downloaded", news.version), "Restart Tern to install it".into()),
        (State::Installing(news), _) => (format!("Installing Tern {}", news.version), "Tern closes and opens again".into()),
        (State::Failed { why, .. }, _) => ("The update did not work".into(), why.clone()),
        (State::Newest, Looked::Now) => ("Looking for a new version".into(), String::new()),
        (State::Newest, Looked::At(ts, None)) => (format!("Tern {VERSION} is the newest version"), when(*ts)),
        (State::Newest, Looked::At(_, Some(why))) => ("The check did not work".into(), why.clone()),
        (State::Newest, Looked::Never) if !u.can_look() => (format!("Tern {VERSION}"), "This one was built for development and is not updated".into()),
        (State::Newest, Looked::Never) => (format!("Tern {VERSION}"), "Not checked since it was started".into()),
    };
    section("Updates", cx)
        .row(setting(
            "Look for updates",
            "Asks GitHub after the start and every six hours. Nothing about you is sent along.",
            switch("look-for-updates", "Look for updates", on, |on, _, cx| {
                change(cx, |s| s.look_for_updates = on);
                cx.updater().update(cx, |u, cx| u.wanted(on, cx))
            }),
            cx,
        ))
        .row(setting(
            what,
            more,
            button("check-now", "Check now")
                .busy(u.looked == Looked::Now)
                .disabled(!u.can_look() && u.looked != Looked::Now)
                .on_click(|_, _, cx| cx.updater().update(cx, |u, cx| u.look(cx).detach())),
            cx,
        ))
}
