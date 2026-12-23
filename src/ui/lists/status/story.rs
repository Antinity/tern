//! Status updates, one at a time over the whole window.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, AppContext, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, Hsla, Image,
    ImageFormat, ImageSource, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ObjectFit, ParentElement, Render, Role,
    SharedString, StatefulInteractiveElement, Styled, StyledImage, Task, Window, div, img, prelude::FluentBuilder, px, relative,
};
use gpui_component::input::{Escape, InputEvent, InputState};

use super::{Person, mark_seen};
use crate::audio;
use crate::hub::{ActiveHub, HubEvent};
use crate::model::*;
use crate::settings::ActiveSettings;
use crate::store::name_mentions;
use crate::theme::ActiveLook;
use crate::ui::fmt;
use crate::ui::kit::*;
use crate::ui::nav::{self, Toast};
use crate::ui::Close;
use crate::ui::sidebar::row::{first_name, line};
use crate::video::{self, Playback};
use crate::wa::Command;

/// How long an update stays before the next one comes.
const STAYS: Duration = Duration::from_secs(5);
const TICK: Duration = Duration::from_millis(33);
/// The same while a video plays, so that none of its pictures are left out.
const FRAME: Duration = Duration::from_millis(12);
/// A press shorter than this turns the page, a longer one only holds it.
const TAP: Duration = Duration::from_millis(260);

/// An update was looked at, so rings elsewhere are out of date.
pub struct Seen;

/// Somebody who looked at an update of mine.
struct Viewer {
    jid: String,
    name: String,
    avatar: Option<String>,
    ts: i64,
}

/// Who opened an update, the latest first and everybody once. Receipts come with the latest first.
fn viewers(receipts: Vec<(String, Delivery, i64)>) -> Vec<(String, i64)> {
    let mut out: Vec<(String, i64)> = vec![];
    for (who, _, ts) in receipts.into_iter().filter(|r| r.1 >= Delivery::Read) {
        // A video that was played has a second receipt; the first moment is when they saw it.
        match out.iter_mut().find(|v| v.0 == who) {
            Some(v) => v.1 = v.1.min(ts),
            None => out.push((who, ts)),
        }
    }
    out.sort_by_key(|v| std::cmp::Reverse(v.1));
    out
}

pub struct Story {
    people: Vec<Person>,
    who: usize,
    at: usize,
    /// How much of its time the current update has had.
    spent: Duration,
    paused: bool,
    held: Option<Instant>,
    /// The pointer is on the reply field, or something is being typed.
    busy: bool,
    failed: bool,
    preview: Option<Arc<Image>>,
    /// A video or a voice message plays by itself, and takes the time that it takes.
    video: Option<Box<Playback>>,
    voice: Option<(audio::Player, f32)>,
    opening: Option<Task<()>>,
    /// Who saw this one, when it is mine, and whether they are listed.
    viewers: Vec<Viewer>,
    listing: bool,
    reply: Entity<InputState>,
    focus: FocusHandle,
    _clock: Task<()>,
}

impl EventEmitter<DismissEvent> for Story {}
impl EventEmitter<Seen> for Story {}
impl Focusable for Story {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// The update `by` steps away, across people; `None` past either end.
fn turn(sizes: &[usize], who: usize, at: usize, by: isize) -> Option<(usize, usize)> {
    if by > 0 {
        return if at + 1 < *sizes.get(who)? { Some((who, at + 1)) } else { (who + 1 < sizes.len()).then_some((who + 1, 0)) };
    }
    match (who, at) {
        (_, at) if at > 0 => Some((who, at - 1)),
        (0, _) => None,
        _ => Some((who - 1, sizes.get(who - 1)?.saturating_sub(1))),
    }
}

impl Story {
    pub fn new(people: Vec<Person>, who: usize, at: usize, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let reply = cx.new(|cx| InputState::new(window, cx).placeholder("Reply"));
        cx.subscribe_in(&reply, window, |this, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.send(window, cx)
            }
        })
        .detach();
        let hub = cx.hub();
        cx.subscribe_in(&hub, window, |this, _, event: &HubEvent, _, cx| match event {
            HubEvent::Messages(chat) if chat == STATUS_CHAT => this.reread(cx),
            HubEvent::DownloadFailed { chat, id, .. } if chat == STATUS_CHAT => {
                if this.update().is_some_and(|m| m.id == *id) {
                    this.failed = true;
                    cx.notify()
                }
            }
            _ => {}
        })
        .detach();
        let clock = cx.spawn_in(window, async move |this, cx| {
            let mut last = Instant::now();
            let mut pause = TICK;
            loop {
                cx.background_executor().timer(pause).await;
                let passed = last.elapsed();
                last = Instant::now();
                let going = this.update_in(cx, |this, window, cx| {
                    this.tick(passed, window, cx);
                    this.video.is_some()
                });
                match going {
                    Ok(video) => pause = if video { FRAME } else { TICK },
                    Err(_) => break,
                }
            }
        });
        let mut this = Self {
            people,
            who,
            at,
            spent: Duration::ZERO,
            paused: false,
            held: None,
            busy: false,
            failed: false,
            preview: None,
            video: None,
            voice: None,
            opening: None,
            viewers: vec![],
            listing: false,
            reply,
            focus: cx.focus_handle(),
            _clock: clock,
        };
        cx.on_release(|this, cx| this.quiet(cx)).detach();
        this.arrive(cx);
        this
    }

    /// Lets go of what was playing.
    fn quiet(&mut self, cx: &mut App) {
        (self.voice, self.opening) = (None, None);
        if let Some(image) = self.video.take().and_then(|v| v.shown.clone()) {
            // It may still be on screen until the next frame.
            cx.defer(move |cx| cx.drop_image(image, None));
        }
    }

    fn person(&self) -> Option<&Person> {
        self.people.get(self.who)
    }
    fn update(&self) -> Option<&Message> {
        self.person()?.updates.get(self.at)
    }
    fn file(&self) -> Option<&str> {
        self.update()?.detail.media.as_ref()?.path.as_deref()
    }

    /// Remembers that this update was seen and fetches what it needs.
    fn arrive(&mut self, cx: &mut Context<Self>) {
        self.quiet(cx);
        self.spent = Duration::ZERO;
        self.failed = false;
        self.preview = None;
        self.listing = false;
        self.read_viewers(cx);
        let Some(m) = self.update().cloned() else { return };
        let away = |m: &Message| m.kind.has_media() && m.detail.media.as_ref().is_none_or(|f| f.path.is_none());
        let missing = away(&m);
        // The next one is fetched while this one is looked at, so that there is nothing to wait for.
        let sizes: Vec<usize> = self.people.iter().map(|p| p.updates.len()).collect();
        let next = turn(&sizes, self.who, self.at, 1).and_then(|(who, at)| self.people[who].updates.get(at)).filter(|m| away(m)).map(|m| m.id.clone());
        let hub = cx.hub();
        hub.update(cx, |h, cx| {
            if !m.from_me {
                mark_seen(h, &m.id);
            }
            if missing {
                h.download(STATUS_CHAT, &m.id, cx);
            }
            if let Some(id) = next {
                h.download(STATUS_CHAT, &id, cx);
            }
        });
        self.play(cx);
        if m.has_thumb && (missing || m.kind != Kind::Image) {
            let thumb = hub.read(cx).store.thumb(STATUS_CHAT, &m.id).ok().flatten();
            self.preview = thumb.map(|b| Arc::new(Image::from_bytes(ImageFormat::Jpeg, b)));
        }
        cx.emit(Seen);
        cx.notify();
    }

    /// Starts a video or a voice message once its file is here.
    fn play(&mut self, cx: &mut Context<Self>) {
        let Some((kind, path)) = self.update().map(|m| m.kind).zip(self.file().map(PathBuf::from)) else { return };
        let (seen, heard) = (matches!(kind, Kind::Video | Kind::Gif), matches!(kind, Kind::Voice | Kind::Audio));
        if !(seen || heard) || self.opening.is_some() || cx.settings().discreet {
            return;
        }
        // Two sounds at once help nobody.
        if cx.hub().read(cx).is_voice_playing() {
            cx.hub().update(cx, |h, cx| h.pause_voice(cx));
        }
        let (looping, source) = (kind == Kind::Gif, path.clone());
        let opened = cx.background_spawn(async move { seen.then(|| video::open(source)) });
        // A video without sound fails here, and is simply silent.
        let samples = cx.background_spawn(async move { if looping { vec![] } else { audio::decode(&path).unwrap_or_default() } });
        self.opening = Some(cx.spawn(async move |this, cx| {
            match opened.await {
                Some(Ok(source)) => {
                    this.update(cx, |this, _| this.video = Some(Box::new(Playback::new(source, looping)))).ok();
                }
                Some(Err(error)) => {
                    log::warn!("opening a video: {error:#}");
                    this.update(cx, |this, cx| {
                        this.failed = true;
                        cx.notify()
                    })
                    .ok();
                    return;
                }
                None => {}
            }
            let samples = samples.await;
            this.update(cx, |this, cx| {
                if let Some(video) = &mut this.video {
                    return video.add_sound(samples);
                }
                let (mut player, seconds) = (audio::Player::default(), samples.len() as f32 / audio::RATE as f32);
                match player.play("status".into(), Arc::new(samples), 1.) {
                    Ok(()) if seconds > 0. => this.voice = Some((player, seconds)),
                    _ => this.failed = true,
                }
                cx.notify()
            })
            .ok();
        }));
    }

    /// How long this update is shown.
    fn length(&self) -> Duration {
        let own = match (&self.video, &self.voice) {
            (Some(v), _) if self.update().is_some_and(|m| m.kind != Kind::Gif) => v.seconds() as f32,
            (_, Some((_, seconds))) => *seconds,
            _ => 0.,
        };
        if own > 0. { Duration::from_secs_f32(own) } else { STAYS }
    }

    fn read_viewers(&mut self, cx: &mut Context<Self>) {
        let hub = cx.hub();
        let store = &hub.read(cx).store;
        let Some(m) = self.update().filter(|m| m.from_me) else { return self.viewers.clear() };
        let seen = viewers(store.receipts(STATUS_CHAT, &m.id).unwrap_or_default());
        // Receipts carry names; the picture is with the contact of that name.
        let people = if seen.is_empty() { vec![] } else { store.contacts().unwrap_or_default() };
        let person = |(name, ts): (String, i64)| {
            let known = people.iter().find(|p| p.name == name);
            Viewer { jid: known.map_or_else(|| name.clone(), |p| p.jid.clone()), avatar: known.and_then(|p| p.avatar.clone()), name, ts }
        };
        self.viewers = seen.into_iter().map(person).collect();
    }

    fn reread(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.update().map(|m| m.id.clone()) else { return };
        if let Ok(Some(new)) = cx.hub().read(cx).store.message(STATUS_CHAT, &id)
            && let Some(old) = self.people.get_mut(self.who).and_then(|p| p.updates.get_mut(self.at))
        {
            *old = new;
            self.read_viewers(cx);
            self.play(cx);
            cx.notify();
        }
    }

    fn step(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let sizes: Vec<usize> = self.people.iter().map(|p| p.updates.len()).collect();
        match turn(&sizes, self.who, self.at, by) {
            Some((who, at)) => {
                if who != self.who {
                    self.reply.update(cx, |s, cx| s.set_value("", window, cx));
                }
                (self.who, self.at) = (who, at);
                self.arrive(cx)
            }
            None if by > 0 => cx.emit(DismissEvent),
            None => {
                self.spent = Duration::ZERO;
                cx.notify()
            }
        }
    }

    fn tick(&mut self, passed: Duration, window: &mut Window, cx: &mut Context<Self>) {
        let writing = self.reply.read(cx).focus_handle(cx).is_focused(window) || !self.reply.read(cx).value().is_empty();
        let hold = self.paused || self.listing || self.held.is_some() || self.busy || writing || !window.is_window_active();
        if let Some(video) = &mut self.video {
            let done = video.seconds() > 0. && video.position() >= video.seconds() - 0.03;
            if video.is_playing() == hold && !(done && !hold) {
                video.toggle();
            }
            let (changed, old) = video.tick();
            let at = video.position();
            old.into_iter().for_each(|image| cx.drop_image(image, Some(window)));
            if changed {
                cx.notify();
            }
            if self.update().is_some_and(|m| m.kind != Kind::Gif) {
                self.spent = Duration::from_secs_f64(at.max(0.));
                if done && !hold {
                    self.step(1, window, cx);
                }
                return;
            }
        }
        if let Some((player, seconds)) = &mut self.voice {
            self.spent = Duration::from_secs_f32(player.progress() * *seconds);
            if player.finished() && !hold {
                return self.step(1, window, cx);
            }
            if player.is_playing() == hold {
                let _ = player.toggle();
            }
            return cx.notify();
        }
        // The time only runs once there is something to look at.
        let moving = self.update().is_some_and(|m| m.kind.has_media() && m.kind != Kind::Image && m.kind != Kind::Gif) && !cx.settings().discreet;
        let waiting = self.update().is_some_and(|m| m.kind.has_media()) && (self.file().is_none() || moving) && !self.failed;
        if hold || waiting {
            return;
        }
        // A laptop waking up must not skip everything at once.
        self.spent += passed.min(TICK * 3);
        if self.spent >= STAYS {
            self.step(1, window, cx);
        } else {
            cx.notify();
        }
    }

    fn press(&mut self, cx: &mut Context<Self>) {
        self.held = Some(Instant::now());
        cx.notify();
    }
    fn release(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        // Only a press that began here counts; one on the field above belongs to the field.
        let Some(pressed) = self.held.take() else { return };
        self.focus.focus(window, cx);
        if std::mem::take(&mut self.listing) {
            // The first tap beside the list only closes it.
        } else if pressed.elapsed() < TAP {
            self.step(by, window, cx);
        }
        cx.notify();
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.reply.read(cx).value().trim().to_owned();
        let Some((m, who)) = self.update().cloned().zip(self.person().cloned()).filter(|(m, _)| !text.is_empty() && !m.from_me) else {
            return;
        };
        let undoable = cx.settings().undo_send > 0;
        cx.hub().update(cx, |h, cx| h.send_text(&who.jid, text, Some(m.id), vec![], cx));
        self.reply.update(cx, |s, cx| s.set_value("", window, cx));
        self.focus.focus(window, cx);
        // With an undo window the shell already says so, with a way back.
        if !undoable {
            nav::toast(Toast::new(format!("Reply sent to {}", private(first_name(&who.name), cx))).icon("paper-plane-right-fill"), window, cx);
        }
        cx.notify();
    }

    fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.update().map(|m| m.id.clone()) else { return };
        self.paused = true;
        let story = cx.weak_entity();
        nav::confirm(
            "Delete this status?",
            "It disappears for everyone who could see it.",
            "Delete status",
            move |_, cx| {
                cx.hub().read(cx).send(Command::Revoke { chat: STATUS_CHAT.into(), id: id.clone() });
                story.update(cx, |_, cx| cx.emit(DismissEvent)).ok();
            },
            window,
            cx,
        );
        cx.notify();
    }

    // ---- drawing --------------------------------------------------------------------------------

    fn segments(&self, still: bool) -> impl IntoElement + use<> {
        let total = self.person().map_or(0, |p| p.updates.len());
        let share = if still { 1. } else { (self.spent.as_secs_f32() / self.length().as_secs_f32()).clamp(0., 1.) };
        let at = self.at;
        row().w_full().gap(px(4.)).children((0..total).map(move |i| {
            let filled = match i.cmp(&at) {
                std::cmp::Ordering::Less => 1.,
                std::cmp::Ordering::Equal => share,
                std::cmp::Ordering::Greater => 0.,
            };
            div()
                .flex_1()
                .h(px(3.))
                .rounded(px(1.5))
                .overflow_hidden()
                .bg(gpui::white().opacity(0.32))
                .child(div().h_full().rounded(px(1.5)).bg(gpui::white()).w(relative(filled)))
        }))
    }

    fn top(&self, person: &Person, m: &Message, still: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let white = gpui::white();
        let name = if person.mine { person.name.clone() } else { private(&person.name, cx) };
        let when = fmt::moment(m.ts, now(), cx.settings().clock_24h);
        let light = |b: IconButton| b.color(white).on_bar();
        col()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .p(px(14.))
            .gap(px(12.))
            .bg(gpui::linear_gradient(
                180.,
                gpui::linear_color_stop(gpui::black().opacity(0.5), 0.),
                gpui::linear_color_stop(gpui::black().opacity(0.), 1.),
            ))
            .child(self.segments(still))
            .child(
                row()
                    .gap(px(10.))
                    .child(avatar(&person.jid, &person.name, person.avatar.as_deref(), 36.))
                    .child(
                        grow()
                            .child(line(words(name)).text_size(px(14.)).font_weight(FontWeight::SEMIBOLD))
                            .child(line(when).text_size(px(12.)).text_color(white.opacity(0.8))),
                    )
                    .child(light(if self.paused {
                        icon_button("pause", "play-fill", "Continue")
                    } else {
                        icon_button("pause", "pause-fill", "Pause")
                    })
                    .keys("Space")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.paused = !this.paused;
                        cx.notify()
                    })))
                    .when(person.mine, |el| {
                        el.child(light(icon_button("delete", "trash", "Delete status")).on_click(cx.listener(|this, _, w, cx| this.delete(w, cx))))
                    })
                    .child(light(icon_button("close", "x", "Close")).keys("Esc").on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)))),
            )
    }

    fn words(&self, m: &Message, bottom: f32, cx: &App) -> AnyElement {
        let text = private(&name_mentions(&m.text, &m.detail.mentions), cx);
        let size = match text.chars().count() {
            0..=60 => 30.,
            61..=180 => 23.,
            _ => 17.,
        };
        div()
            .id("words")
            .size_full()
            .pt(px(86.))
            .pb(px(bottom))
            .px(px(30.))
            .flex()
            .flex_col()
            .justify_center()
            .child(
                div()
                    .id("words-inner")
                    .max_h_full()
                    .overflow_y_scroll()
                    .text_center()
                    .text_size(px(size))
                    .line_height(px(size * 1.35))
                    .font_weight(FontWeight::MEDIUM)
                    .child(words(text)),
            )
            .into_any_element()
    }

    fn picture(&self, m: &Message, cx: &mut Context<Self>) -> AnyElement {
        let white = gpui::white();
        let frame = self.video.as_ref().and_then(|v| v.shown.clone());
        let source: Option<ImageSource> = match self.file().filter(|_| m.kind == Kind::Image) {
            Some(path) => Some(PathBuf::from(path).into()),
            None => frame.clone().map(ImageSource::Render).or_else(|| self.preview.clone().map(ImageSource::Image)),
        };
        let discreet = cx.settings().discreet;
        let heard = matches!(m.kind, Kind::Voice | Kind::Audio);
        let waiting = !discreet && if m.kind == Kind::Image { self.file().is_none() } else { frame.is_none() && self.voice.is_none() };
        div()
            .relative()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .when_some(source.filter(|_| !discreet), |el, source| el.child(img(source).size_full().object_fit(ObjectFit::Contain)))
            .when(discreet, |el| el.child(icon("eye-slash", 40., white.opacity(0.6))))
            .when(waiting && !self.failed, |el| el.child(div().absolute().child(spinner(28., white, cx))))
            .when(heard && !discreet && !waiting, |el| el.child(icon("microphone-fill", 72., white.opacity(0.9))))
            .when(self.failed, |el| {
                el.child(
                    col()
                        .absolute()
                        .items_center()
                        .gap(px(10.))
                        .p(px(18.))
                        .rounded(px(12.))
                        .bg(gpui::black().opacity(0.6))
                        .child(if m.kind == Kind::Image { "This picture could not be loaded." } else { "This could not be played." })
                        .child(button("again", "Try again").primary().small().on_click(cx.listener(|this, _, _, cx| this.arrive(cx)))),
                )
            })
            .into_any_element()
    }

    /// Under an update of mine: how many saw it, and who and when after a click.
    fn seen_by(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let white = gpui::white();
        let (now, h24) = (now(), cx.settings().clock_24h);
        let n = self.viewers.len();
        let list = (self.listing && n > 0).then(|| {
            col().id("viewers").occlude().w_full().max_h(px(236.)).overflow_y_scroll().p(px(8.)).rounded(px(12.)).bg(gpui::black().opacity(0.72)).children(
                self.viewers.iter().map(|v| {
                    row()
                        .flex_none()
                        .h(px(44.))
                        .px(px(8.))
                        .gap(px(12.))
                        .child(avatar(&v.jid, &v.name, v.avatar.as_deref(), 32.))
                        .child(line(shown(&v.name, cx)).flex_1().text_size(px(13.5)).font_weight(FontWeight::MEDIUM))
                        .child(div().relative().top(drop(13.5, 12.)).flex_none().text_size(px(12.)).text_color(white.opacity(0.75)).child(fmt::moment(v.ts, now, h24)))
                }),
            )
        });
        let text = if n == 0 { "Nobody has seen this yet".to_owned() } else { format!("Seen by {}", fmt::thousands(n)) };
        let label = row().gap(px(7.)).h(px(32.)).px(px(13.)).rounded(px(16.)).child(icon("eye", 17., white)).child(text.clone());
        col().items_center().gap(px(10.)).children(list).child(if n == 0 {
            label.text_color(white.opacity(0.85)).into_any_element()
        } else {
            label
                .id("seen-by")
                .occlude()
                .bg(white.opacity(0.18))
                .border_1()
                .border_color(gpui::transparent_black())
                .cursor_pointer()
                .tab_index(0)
                .focus_visible(move |s| s.border_color(white))
                .hover(move |s| s.bg(white.opacity(0.26)))
                .role(Role::Button)
                .aria_label(text)
                .child(icon(if self.listing { "caret-down" } else { "caret-up" }, 13., white))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.listing = !this.listing;
                    cx.notify()
                }))
                .into_any_element()
        })
    }

    fn bottom(&self, person: &Person, m: &Message, cx: &mut Context<Self>) -> impl IntoElement {
        let white = gpui::white();
        let caption = (m.kind != Kind::Text && !m.text.trim().is_empty())
            .then(|| private(&name_mentions(&m.text, &m.detail.mentions), cx));
        let typed = !self.reply.read(cx).value().trim().is_empty();
        let shade = if m.kind == Kind::Text { 0. } else { 0.6 };
        let t = cx.look().t.clone();
        col()
            .id("bottom")
            .absolute()
            .bottom_0()
            .left_0()
            .right_0()
            .p(px(14.))
            .pt(px(34.))
            .gap(px(12.))
            .bg(gpui::linear_gradient(
                0.,
                gpui::linear_color_stop(gpui::black().opacity(shade), 0.),
                gpui::linear_color_stop(gpui::black().opacity(0.), 1.),
            ))
            .when_some(caption, |el, text| {
                el.child(div().w_full().text_center().text_size(px(14.)).line_height(px(20.)).line_clamp(5).child(words(text)))
            })
            .when(person.mine, |el| el.child(self.seen_by(cx)))
            .when(!person.mine, |el| {
                el.child(
                    row()
                        .id("reply")
                        // The halves that turn the page lie below.
                        .occlude()
                        .gap(px(8.))
                        .on_hover(cx.listener(|this, on: &bool, _, cx| {
                            this.busy = *on;
                            cx.notify()
                        }))
                        .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                            cx.stop_propagation();
                            this.reply.update(cx, |s, cx| s.set_value("", window, cx));
                            this.focus.focus(window, cx);
                        }))
                        // The field keeps the app's own colours, which its text is drawn in.
                        .child(field(&self.reply, None, cx).h(px(40.)).px(px(14.)).rounded(px(20.)).bg(t.popover).text_color(t.text))
                        .child(
                            icon_button("send", "paper-plane-right-fill", "Send reply")
                                .size(40., 18.)
                                .round()
                                .fill(if typed { t.accent } else { white.opacity(0.18) })
                                .color(if typed { t.accent_text } else { white })
                                .disabled(!typed)
                                .on_click(cx.listener(|this, _, window, cx| this.send(window, cx))),
                        ),
                )
            })
    }
}

/// A steady background per person that white text can be read on.
fn backdrop(look: &crate::theme::Look, id: &str) -> Hsla {
    look.person(id, gpui::white())
}

impl Render for Story {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.look().clone();
        let white = gpui::white();
        let view = window.viewport_size();
        let (vw, vh) = (f32::from(view.width), f32::from(view.height));
        let h = (vh - 48.).max(320.);
        let w = (h * 0.62).clamp(340., 560.).min(vw - 32.);
        let arrows = vw > w + 160.;
        let root = div()
            .size_full()
            .track_focus(&self.focus)
            .key_context("Story")
            .on_action(cx.listener(|this, _: &Close, _, cx| {
                if std::mem::take(&mut this.listing) { cx.notify() } else { cx.propagate() }
            }))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                if !this.focus.is_focused(window) {
                    return;
                }
                match e.keystroke.key.as_str() {
                    "right" | "down" | "enter" => this.step(1, window, cx),
                    "left" | "up" => this.step(-1, window, cx),
                    "space" => {
                        this.paused = !this.paused;
                        cx.notify()
                    }
                    _ => return,
                }
                cx.stop_propagation()
            }))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(20.))
            .bg(gpui::black().opacity(0.9))
            .text_color(white);
        let Some((person, m)) = self.person().cloned().zip(self.update().cloned()) else {
            return root.child(button("close", "Close").on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))));
        };
        let text = m.kind == Kind::Text;
        let body = if text { self.words(&m, 82., cx) } else { self.picture(&m, cx) };
        let half = |id: &'static str, label: &'static str, by: isize, cx: &mut Context<Self>| {
            div()
                .id(id)
                .h_full()
                .flex_1()
                .cursor_pointer()
                .role(Role::Button)
                .aria_label(label)
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.press(cx)))
                .on_mouse_up(MouseButton::Left, cx.listener(move |this, _, window, cx| this.release(by, window, cx)))
                .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, _| this.held = None))
        };
        // Text that scrolls and the play button need the pointer themselves, so they lie above.
        let turns = row().absolute().top_0().left_0().size_full().child(half("before", "Previous", -1, cx)).child(half("after", "Next", 1, cx));
        let arrow = |id: &'static str, glyph: &'static str, label: &'static str, by: isize, cx: &mut Context<Self>| {
            icon_button(id, glyph, label)
                .size(42., 20.)
                .round()
                .fill(white.opacity(0.14))
                .color(white)
                .on_click(cx.listener(move |this, _, window, cx| this.step(by, window, cx)))
        };
        root.when(arrows, |el| el.child(arrow("previous", "caret-left", "Previous", -1, cx)))
            .child(
                div()
                    .id(SharedString::from(format!("story-{}", person.jid)))
                    .relative()
                    .flex_none()
                    .w(px(w))
                    .h(px(h))
                    .rounded(px(16.))
                    .overflow_hidden()
                    .bg(if text { backdrop(&look, &person.jid) } else { gpui::black() })
                    .child(turns)
                    .child(body)
                    .child(self.top(&person, &m, look.still, cx))
                    .child(self.bottom(&person, &m, cx)),
            )
            .when(arrows, |el| el.child(arrow("next", "caret-right", "Next", 1, cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everybody_who_looked_is_listed_once_with_the_first_moment() {
        let r = |who: &str, d, ts| (who.to_owned(), d, ts);
        let got = viewers(vec![r("Ada", Delivery::Played, 40), r("Bo", Delivery::Read, 30), r("Ada", Delivery::Read, 20), r("Cy", Delivery::Delivered, 10)]);
        assert_eq!(got, [("Bo".to_owned(), 30), ("Ada".to_owned(), 20)]);
    }

    #[test]
    fn pages_turn_across_people_and_stop_at_the_ends() {
        let sizes = [2, 1, 3];
        assert_eq!(turn(&sizes, 0, 0, 1), Some((0, 1)));
        assert_eq!(turn(&sizes, 0, 1, 1), Some((1, 0)));
        assert_eq!(turn(&sizes, 2, 2, 1), None);
        assert_eq!(turn(&sizes, 2, 0, -1), Some((1, 0)));
        assert_eq!(turn(&sizes, 1, 0, -1), Some((0, 1)));
        assert_eq!(turn(&sizes, 0, 0, -1), None);
        assert_eq!(turn(&[], 0, 0, 1), None);
    }
}
