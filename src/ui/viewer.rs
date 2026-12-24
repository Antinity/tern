//! Photos and videos, large.
//!
//! Always dark, whatever the theme: a picture is judged against what surrounds it.

use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    Animation, AnimationExt, AnyElement, App, AppContext, Bounds, ClickEvent, ClipboardItem, Context, CursorStyle, DismissEvent, EventEmitter, FocusHandle,
    Focusable, FontWeight, Image, ImageFormat, InteractiveElement, IntoElement, MouseButton, MouseMoveEvent, ObjectFit, ParentElement,
    Pixels, Point, Render, RenderImage, Role, ScrollEvent, SharedString, Stateful, StatefulInteractiveElement, Styled, StyledImage,
    Subscription, Task, Window, WindowControlArea, canvas, div, img, linear_color_stop, linear_gradient, point, prelude::FluentBuilder, px,
};

use crate::hub::{ActiveHub, HubEvent};
use crate::model::*;
use crate::settings::ActiveSettings;
use crate::theme::{ActiveLook, Appearance, Effect, Look, Mode, Tokens};
use crate::ui::kit::*;
use crate::ui::nav::{self, Place, Toast};
use crate::ui::{dialogs, editor, fmt, glass, shell};
use crate::video::{self, Playback};
use crate::wa::Command;
use crate::{audio, platform};

const STRIP: f32 = 76.;
/// Pictures on each side of the current one in the strip.
const AROUND: usize = 14;
const LARGEST_ZOOM: f32 = 8.;
/// A narrower window has no room for the buttons that zoom. The wheel, the keys and a double click do the same.
const NARROW: f32 = 640.;
/// How long a picture takes from its small place to the large one.
const FLIGHT: u64 = 240;

enum Stage {
    Loading,
    /// Not on this computer yet.
    Away,
    Picture { image: Arc<RenderImage>, size: (f32, f32) },
    Video(Box<Playback>),
    Failed(SharedString),
}

pub struct Viewer {
    focus: FocusHandle,
    chat: String,
    /// Oldest first, the way they lie in the chat.
    items: Vec<Message>,
    at: usize,
    /// A picture that is not a message, like a profile photo, and its title.
    loose: Option<SharedString>,
    stage: Stage,
    /// Screen pixels per picture pixel; `None` fits the window.
    zoom: Option<f32>,
    shift: Point<f32>,
    turns: u8,
    drag: Option<(Point<Pixels>, Point<f32>)>,
    room: Rc<Cell<Bounds<Pixels>>>,
    /// Where the picture was seen small, and what it looked like there, until it has flown to its place.
    small: Option<(Bounds<Pixels>, gpui::ImageSource)>,
    /// The bars around the picture wait until it is there; the dark behind it comes with it.
    arrived: bool,
    since: Instant,
    reading: bool,
    thumbs: HashMap<String, Option<Arc<Image>>>,
    work: Option<Task<()>>,
    sound: Option<Task<()>>,
    _sub: Subscription,
}
impl EventEmitter<DismissEvent> for Viewer {}
impl Focusable for Viewer {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// Shows one picture that is not part of a chat, like a profile photo.
pub fn picture(path: PathBuf, title: String, window: &mut Window, cx: &mut App) {
    nav::layers(window, cx, move |l, window, cx| {
        let message = Message {
            id: String::new(),
            chat: String::new(),
            sender: String::new(),
            sender_name: String::new(),
            from_me: false,
            ts: 0,
            kind: Kind::Image,
            text: String::new(),
            status: Delivery::Sent,
            starred: false,
            pinned: false,
            deleted: false,
            edited: false,
            detail: Detail { media: Some(Media { path: Some(path.to_string_lossy().into_owned()), ..Default::default() }), ..Default::default() },
            reactions: vec![],
            votes: vec![],
            has_thumb: false,
        };
        let view = cx.new(|cx| Viewer::with(String::new(), vec![message], 0, Some(title.into()), window, cx));
        l.push(Place::Full, view, window, cx);
    });
}

/// The scale at which a picture just fits, never larger than it is.
fn fitting(size: (f32, f32), room: (f32, f32)) -> f32 {
    (room.0 / size.0.max(1.)).min(room.1 / size.1.max(1.)).min(1.)
}

/// Where the picture must move so that what is under `pointer` (from the middle) stays there.
pub(super) fn toward(pointer: Point<f32>, shift: Point<f32>, factor: f32) -> Point<f32> {
    point(pointer.x - (pointer.x - shift.x) * factor, pointer.y - (pointer.y - shift.y) * factor)
}

/// Keeps a picture from being dragged out of sight.
fn held(shift: Point<f32>, shown: (f32, f32), room: (f32, f32)) -> Point<f32> {
    let (x, y) = (((shown.0 - room.0) / 2.).max(0.), ((shown.1 - room.1) / 2.).max(0.));
    point(shift.x.clamp(-x, x), shift.y.clamp(-y, y))
}

fn decode(path: &Path, turns: u8) -> anyhow::Result<(Arc<RenderImage>, (f32, f32))> {
    use image::ImageDecoder;
    let mut decoder = image::ImageReader::open(path)?.with_guessed_format()?.into_decoder()?;
    let orientation = decoder.orientation()?;
    let mut picture = image::DynamicImage::from_decoder(decoder)?;
    picture.apply_orientation(orientation);
    // Graphics cards refuse textures much larger than this.
    if picture.width().max(picture.height()) > 8192 {
        picture = picture.resize(8192, 8192, image::imageops::FilterType::Triangle);
    }
    let mut rgba = match turns % 4 {
        1 => picture.rotate90(),
        2 => picture.rotate180(),
        3 => picture.rotate270(),
        _ => picture,
    }
    .into_rgba8();
    for p in rgba.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
    }
    let (w, h) = rgba.dimensions();
    let image = video::render_image(w, h, rgba.into_raw()).ok_or_else(|| anyhow::anyhow!("empty picture"))?;
    Ok((image, (w as f32, h as f32)))
}

fn format_of(path: &Path) -> ImageFormat {
    match path.extension().and_then(|e| e.to_str()).map(str::to_lowercase).as_deref() {
        Some("png") => ImageFormat::Png,
        Some("webp") => ImageFormat::Webp,
        Some("gif") => ImageFormat::Gif,
        _ => ImageFormat::Jpeg,
    }
}

impl Viewer {
    pub fn new(chat: String, id: String, small: Option<Bounds<Pixels>>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let store = cx.hub().read(cx).store.clone();
        let mut items = store.gallery(&chat, &[Kind::Image, Kind::Video, Kind::Gif], 5000).unwrap_or_default();
        items.reverse();
        // A sticker, or something older than the gallery reaches, is shown on its own.
        if !items.iter().any(|m| m.id == id) {
            items = store.message(&chat, &id).ok().flatten().into_iter().collect();
        }
        let at = items.iter().position(|m| m.id == id).unwrap_or(0);
        let mut this = Self::with(chat, items, at, None, window, cx);
        this.fly(small, cx);
        this
    }

    /// Lets the picture come from where it was seen small.
    fn fly(&mut self, small: Option<Bounds<Pixels>>, cx: &mut Context<Self>) {
        let look = cx.look().clone();
        if look.a.motion.viewer != Effect::Grow || look.still || cx.settings().discreet {
            return;
        }
        let Some(small) = small.filter(|b| b.size.width > px(1.)) else { return };
        let picture = self.now().filter(|m| m.kind == Kind::Image).and(self.path()).filter(|p| p.exists()).map(gpui::ImageSource::from);
        let Some(picture) = picture.or_else(|| self.thumb(self.at, cx).map(gpui::ImageSource::Image)) else { return };
        (self.small, self.arrived) = (Some((small, picture)), false);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(look.duration(FLIGHT)).await;
            this.update(cx, |this, cx| {
                this.arrived = true;
                cx.notify()
            })
            .ok();
            // The large picture may still be on its way from the disk; until then the small one stands in.
            for _ in 0..120 {
                let ready = this.update(cx, |this, _| !matches!(this.stage, Stage::Loading) && !matches!(&this.stage, Stage::Video(p) if p.shown.is_none()));
                if !matches!(ready, Ok(false)) {
                    break;
                }
                cx.background_executor().timer(Duration::from_millis(16)).await;
            }
            this.update(cx, |this, cx| {
                this.small = None;
                cx.notify()
            })
            .ok();
        })
        .detach();
    }

    fn with(chat: String, items: Vec<Message>, at: usize, loose: Option<SharedString>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hub = cx.hub();
        let sub = cx.subscribe_in(&hub, window, |this, _, e: &HubEvent, window, cx| match e {
            HubEvent::Messages(chat) if *chat == this.chat => this.refresh(window, cx),
            HubEvent::DownloadFailed { chat, id, error } if *chat == this.chat && this.now().is_some_and(|m| m.id == *id) => {
                this.set(Stage::Failed(format!("This could not be downloaded. {error}").into()), cx)
            }
            _ => {}
        });
        cx.on_release(|this, cx| {
            for image in std::mem::replace(&mut this.stage, Stage::Loading).images() {
                cx.drop_image(image, None);
            }
        })
        .detach();
        let mut this = Self {
            focus: cx.focus_handle(),
            chat,
            items,
            at,
            loose,
            stage: Stage::Loading,
            zoom: None,
            shift: point(0., 0.),
            turns: 0,
            drag: None,
            room: Rc::default(),
            small: None,
            arrived: true,
            since: Instant::now(),
            reading: false,
            thumbs: HashMap::new(),
            work: None,
            sound: None,
            _sub: sub,
        };
        this.show(window, cx);
        this
    }

    fn now(&self) -> Option<&Message> {
        self.items.get(self.at)
    }
    fn path(&self) -> Option<PathBuf> {
        self.now()?.detail.media.as_ref()?.path.as_ref().map(PathBuf::from)
    }

    fn set(&mut self, stage: Stage, cx: &mut Context<Self>) {
        let old = std::mem::replace(&mut self.stage, stage).images();
        if !old.is_empty() {
            cx.defer(move |cx| old.into_iter().for_each(|i| cx.drop_image(i, None)));
        }
        cx.notify();
    }

    /// Starts showing the current item from the beginning.
    fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        (self.zoom, self.shift, self.drag, self.work, self.sound) = (None, point(0., 0.), None, None, None);
        let Some(m) = self.now().cloned() else { return self.set(Stage::Failed("This is no longer here.".into()), cx) };
        let Some(path) = self.path() else {
            if self.stage.is_video_or_picture() || matches!(self.stage, Stage::Loading | Stage::Failed(_)) {
                self.set(Stage::Away, cx);
            }
            return cx.hub().update(cx, |h, cx| h.download(&m.chat, &m.id, cx));
        };
        if !path.exists() {
            return self.set(Stage::Failed("The file was moved or deleted.".into()), cx);
        }
        self.set(Stage::Loading, cx);
        if matches!(m.kind, Kind::Video | Kind::Gif) {
            // Two sounds at once help nobody.
            if cx.hub().read(cx).is_voice_playing() {
                cx.hub().update(cx, |h, cx| h.pause_voice(cx));
            }
            return self.play(path, m.kind == Kind::Gif, window, cx);
        }
        let turns = self.turns;
        let decoded = cx.background_spawn(async move { decode(&path, turns) });
        self.work = Some(cx.spawn(async move |this, cx| {
            let done = decoded.await;
            this.update(cx, |this, cx| match done {
                Ok((image, size)) => this.set(Stage::Picture { image, size }, cx),
                Err(error) => {
                    log::warn!("showing a picture: {error:#}");
                    this.set(Stage::Failed("This picture cannot be shown here.".into()), cx)
                }
            })
            .ok();
        }));
    }

    fn play(&mut self, path: PathBuf, looping: bool, window: &mut Window, cx: &mut Context<Self>) {
        let source = path.clone();
        let opened = cx.background_spawn(async move { video::open(source) });
        self.work = Some(cx.spawn_in(window, async move |this, cx| {
            let playback = match opened.await {
                Ok(source) => Playback::new(source, looping),
                Err(error) => {
                    log::warn!("opening a video: {error:#}");
                    this.update(cx, |this, cx| this.set(Stage::Failed("Windows cannot play this video here.".into()), cx)).ok();
                    return;
                }
            };
            this.update(cx, |this, cx| this.set(Stage::Video(Box::new(playback)), cx)).ok();
            loop {
                cx.background_executor().timer(Duration::from_millis(10)).await;
                let alive = this.update_in(cx, |this, window, cx| {
                    let Stage::Video(p) = &mut this.stage else { return false };
                    let (changed, old) = p.tick();
                    for image in old {
                        cx.drop_image(image, Some(window));
                    }
                    if changed {
                        cx.notify();
                    }
                    true
                });
                if !matches!(alive, Ok(true)) {
                    break;
                }
            }
        }));
        if looping {
            return;
        }
        let samples = cx.background_spawn(async move { audio::decode(&path) });
        self.sound = Some(cx.spawn(async move |this, cx| {
            // A video without sound fails here, and is simply silent.
            let Ok(samples) = samples.await else { return };
            let mut samples = Some(samples);
            for _ in 0..200 {
                let done = this.update(cx, |this, _| match &mut this.stage {
                    Stage::Video(p) => {
                        p.add_sound(samples.take().unwrap_or_default());
                        true
                    }
                    Stage::Loading => false,
                    _ => true,
                });
                if !matches!(done, Ok(false)) {
                    break;
                }
                cx.background_executor().timer(Duration::from_millis(50)).await;
            }
        }));
    }

    /// Messages changed: a download may have arrived, a star may have been set.
    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(m) = self.now() else { return };
        let fresh = cx.hub().read(cx).store.message(&m.chat, &m.id).ok().flatten();
        let Some(fresh) = fresh else { return };
        let had = self.path().is_some();
        self.items[self.at] = fresh;
        if !had && self.path().is_some() {
            self.show(window, cx)
        }
        cx.notify();
    }

    fn step(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let to = self.at as isize + by;
        if to >= 0 && (to as usize) < self.items.len() {
            self.jump(to as usize, window, cx)
        }
    }
    fn jump(&mut self, to: usize, window: &mut Window, cx: &mut Context<Self>) {
        if to == self.at {
            return;
        }
        (self.at, self.turns) = (to, 0);
        self.show(window, cx);
    }

    // ---- size and place ------------------------------------------------------------------------

    fn room_size(&self) -> (f32, f32) {
        let b = self.room.get();
        (f32::from(b.size.width) - 24., f32::from(b.size.height) - 16.)
    }
    fn size(&self) -> Option<(f32, f32)> {
        match &self.stage {
            Stage::Picture { size, .. } => Some(*size),
            Stage::Video(p) => Some(p.size()),
            _ => None,
        }
    }
    fn scale(&self) -> f32 {
        self.zoom.unwrap_or_else(|| fitting(self.size().unwrap_or((1., 1.)), self.room_size()))
    }

    fn zoom_to(&mut self, scale: f32, pointer: Point<f32>, cx: &mut Context<Self>) {
        let (Some(size), Stage::Picture { .. }) = (self.size(), &self.stage) else { return };
        let (old, fit) = (self.scale(), fitting(size, self.room_size()));
        let scale = scale.clamp(fit, LARGEST_ZOOM);
        self.shift = held(toward(pointer, self.shift, scale / old), (size.0 * scale, size.1 * scale), self.room_size());
        self.zoom = (scale > fit).then_some(scale);
        cx.notify();
    }
    fn off_middle(&self, p: Point<Pixels>) -> Point<f32> {
        let c = self.room.get().center();
        point((p.x - c.x).into(), (p.y - c.y).into())
    }

    fn rotate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.stage, Stage::Picture { .. }) {
            self.turns = (self.turns + 1) % 4;
            self.show(window, cx);
        }
    }

    // ---- actions -------------------------------------------------------------------------------

    fn toggle_star(&mut self, cx: &mut Context<Self>) {
        if self.loose.is_some() {
            return;
        }
        if let Some(m) = self.items.get_mut(self.at) {
            m.starred = !m.starred;
            let command = Command::Star { chat: m.chat.clone(), id: m.id.clone(), on: m.starred };
            cx.hub().read(cx).send(command);
            cx.notify();
        }
    }

    fn copy_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(path), Stage::Picture { .. }) = (self.path(), &self.stage) else { return };
        let format = format_of(&path);
        let bytes = cx.background_spawn(async move { std::fs::read(path) });
        cx.spawn_in(window, async move |_, cx| {
            let bytes = bytes.await;
            cx.update(|window, cx| match bytes {
                Ok(bytes) => {
                    cx.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(format, bytes)));
                    nav::toast(Toast::new("Picture copied").icon("copy"), window, cx)
                }
                Err(error) => nav::toast(Toast::error(format!("The picture could not be read: {error}")), window, cx),
            })
            .ok();
        })
        .detach();
    }

    fn copy_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(path), false) = (self.path(), self.reading) else { return };
        self.reading = true;
        cx.notify();
        let read = cx.background_spawn(async move { platform::read_text(&std::fs::read(path)?) });
        cx.spawn_in(window, async move |this, cx| {
            let text = read.await;
            this.update_in(cx, |this, window, cx| {
                this.reading = false;
                cx.notify();
                match text {
                    Ok(t) if t.trim().is_empty() => nav::toast(Toast::new("No text found in this picture").icon("text-aa"), window, cx),
                    Ok(t) => nav::copy(t, "Text from the picture", window, cx),
                    Err(error) => nav::toast(Toast::error(format!("The text could not be read: {error}")), window, cx),
                }
            })
            .ok();
        })
        .detach();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.path() else { return };
        let dirs = directories::UserDirs::new();
        let folder = dirs.as_ref().and_then(|d| d.download_dir()).map(Path::to_owned).unwrap_or_default();
        let name = self
            .now()
            .and_then(|m| m.detail.media.as_ref())
            .map(|m| m.file_name.clone())
            .filter(|n| !n.is_empty())
            .or_else(|| path.file_name().map(|n| n.to_string_lossy().into_owned()));
        let asked = cx.prompt_for_new_path(&folder, name.as_deref());
        cx.spawn_in(window, async move |_, cx| {
            let Ok(Ok(Some(to))) = asked.await else { return };
            let target = to.clone();
            let done = cx.background_spawn(async move { std::fs::copy(path, target) }).await;
            cx.update(|window, cx| match done {
                Ok(_) => nav::toast(Toast::new("Saved").icon("download-simple").action("Show", move |_, cx| cx.reveal_path(&to)), window, cx),
                Err(error) => nav::toast(Toast::error(format!("The file could not be saved: {error}")), window, cx),
            })
            .ok();
        })
        .detach();
    }

    /// Opens the photo in the editor. What comes out of it goes into the message field of the open chat.
    fn edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(path), Stage::Picture { size, .. }) = (self.path(), &self.stage) else { return };
        if !editor::can_edit(&path) || !editor::can_attach(window, cx) {
            return;
        }
        let scale = self.scale();
        let size = gpui::size(px(size.0 * scale), px(size.1 * scale));
        let middle = self.room.get().center() + point(px(self.shift.x), px(self.shift.y));
        let place = Bounds::new(middle - point(size.width / 2., size.height / 2.), size);
        let photo = path.clone();
        editor::open(path, (self.turns == 0).then_some(place), move |new, window, cx| editor::attach(new, photo.clone(), window, cx), window, cx);
    }

    fn toggle_play(&mut self, cx: &mut Context<Self>) {
        if let Stage::Video(p) = &mut self.stage {
            p.toggle();
            cx.notify();
        }
    }
    fn seek_by(&mut self, by: f64, cx: &mut Context<Self>) {
        if let Stage::Video(p) = &mut self.stage {
            p.seek(p.position() + by);
            cx.notify();
        }
    }

    fn key(&mut self, e: &gpui::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &e.keystroke;
        let (ctrl, middle, s) = (k.modifiers.control, point(0., 0.), self.scale());
        match k.key.as_str() {
            "left" if k.modifiers.shift => self.seek_by(-5., cx),
            "right" if k.modifiers.shift => self.seek_by(5., cx),
            "left" => self.step(-1, window, cx),
            "right" => self.step(1, window, cx),
            "home" => self.jump(0, window, cx),
            "end" => self.jump(self.items.len().saturating_sub(1), window, cx),
            "+" | "=" if !ctrl => self.zoom_to(s * 1.25, middle, cx),
            "-" if !ctrl => self.zoom_to(s / 1.25, middle, cx),
            "0" if !ctrl => self.zoom_to(0., middle, cx),
            "1" if !ctrl => self.zoom_to(1., middle, cx),
            "r" if !ctrl => self.rotate(window, cx),
            "e" if !ctrl => self.edit(window, cx),
            "c" if ctrl => self.copy_image(window, cx),
            "s" if ctrl => self.save(window, cx),
            "s" => self.toggle_star(cx),
            // A focused button keeps its own space bar.
            "space" if self.focus.is_focused(window) => self.toggle_play(cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn thumb(&mut self, i: usize, cx: &mut Context<Self>) -> Option<Arc<Image>> {
        let m = self.items.get(i)?;
        if let Some(known) = self.thumbs.get(&m.id) {
            return known.clone();
        }
        let id = m.id.clone();
        let bytes = m.has_thumb.then(|| cx.hub().read(cx).store.thumb(&m.chat, &m.id).ok().flatten()).flatten();
        let found = bytes.map(|b| Arc::new(Image::from_bytes(ImageFormat::Jpeg, b)));
        // A video that came without a picture gets one from its first frame.
        let file = m.detail.media.as_ref().and_then(|x| x.path.clone()).filter(|_| found.is_none() && matches!(m.kind, Kind::Video | Kind::Gif));
        self.thumbs.insert(id.clone(), found.clone());
        if let Some(file) = file {
            let made = cx.background_spawn(async move { video::poster(Path::new(&file)) });
            cx.spawn(async move |this, cx| {
                let Some((jpeg, ..)) = made.await else { return };
                this.update(cx, |this, cx| {
                    this.thumbs.insert(id, Some(Arc::new(Image::from_bytes(ImageFormat::Jpeg, jpeg))));
                    cx.notify()
                })
                .ok();
            })
            .detach();
        }
        found
    }
}

impl Stage {
    fn images(self) -> Vec<Arc<RenderImage>> {
        match self {
            Stage::Picture { image, .. } => vec![image],
            Stage::Video(p) => p.shown.clone().into_iter().collect(),
            _ => vec![],
        }
    }
    fn is_video_or_picture(&self) -> bool {
        matches!(self, Stage::Picture { .. } | Stage::Video(_))
    }
}

/// An icon button that is always drawn for a dark background, whatever the theme.
fn tool(id: &'static str, glyph: &'static str, label: &'static str, keys: Option<&str>, size: f32, t: &Tokens) -> Stateful<gpui::Div> {
    let (hover, press) = (t.hover, t.press);
    div()
        .id(id)
        .size(px(size))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(if size > 36. { size / 2. } else { 8. }))
        .border_1()
        .border_color(gpui::transparent_black())
        .occlude()
        .cursor_pointer()
        .tab_index(0)
        .focus_visible(ring(t.accent_ink))
        .hover(move |s| s.bg(hover))
        .active(move |s| s.bg(press))
        .role(Role::Button)
        .aria_label(label)
        .tooltip(tip(label, keys))
        .child(icon(glyph, if size > 36. { 22. } else { 19. }, t.text))
}

impl Viewer {
    fn bar(&self, t: &Tokens, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let m = self.now();
        let loose = self.loose.is_some();
        let hub = cx.hub();
        let (title, about) = match (&self.loose, m) {
            (Some(title), _) => (private(title, cx), String::new()),
            (None, Some(m)) => {
                let who = if m.from_me { "You".to_owned() } else { private(&m.sender_name, cx) };
                let when = fmt::moment(m.ts, now(), cx.settings().clock_24h);
                let chat = private(&hub.read(cx).name(&m.chat), cx);
                (who.clone(), if chat == who { when } else { format!("{chat}, {when}") })
            }
            _ => Default::default(),
        };
        let picture = matches!(self.stage, Stage::Picture { .. });
        let here = self.path().is_some_and(|p| p.exists());
        let starred = m.is_some_and(|m| m.starred);
        let (chat, id) = m.map(|m| (m.chat.clone(), m.id.clone())).unwrap_or_default();
        let scale = (self.scale() * 100.).round();
        row()
            .flex_none()
            .h(px(shell::BAR))
            .pl(px(GUTTER) + shell::lights_width(true, cx))
            .pr(shell::captions_width(cx) + px(EDGE))
            .gap(px(2.))
            .window_control_area(WindowControlArea::Drag)
            .child(
                grow()
                    .pr(px(12.))
                    .child(div().text_size(px(14.)).line_height(px(18.)).font_weight(FontWeight::SEMIBOLD).overflow_hidden().whitespace_nowrap().text_ellipsis().child(words(title)))
                    .when(!about.is_empty(), |el| {
                        el.child(div().text_size(px(12.)).line_height(px(16.)).text_color(t.text2).overflow_hidden().whitespace_nowrap().text_ellipsis().child(words(about)))
                    }),
            )
            .when(picture && window.viewport_size().width >= px(NARROW), |el| {
                el.child(tool("out", "minus", "Zoom out", Some("-"), 32., t).on_click(cx.listener(|this, _, _, cx| this.zoom_to(this.scale() / 1.25, point(0., 0.), cx))))
                    .child(div().w(px(42.)).flex_none().text_center().text_size(px(12.)).text_color(t.text2).child(format!("{scale}%")))
                    .child(tool("in", "plus", "Zoom in", Some("+"), 32., t).on_click(cx.listener(|this, _, _, cx| this.zoom_to(this.scale() * 1.25, point(0., 0.), cx))))
            })
            .when(picture, |el| el.child(tool("turn", "arrow-clockwise", "Rotate", Some("R"), 32., t).on_click(cx.listener(|this, _, window, cx| this.rotate(window, cx)))))
            .when(!loose && m.is_some(), |el| {
                el.child(
                    tool("star", if starred { "star-fill" } else { "star" }, if starred { "Remove star" } else { "Star" }, Some("S"), 32., t)
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_star(cx))),
                )
                .child(tool("forward", "share-fat", "Forward", None, 32., t).on_click(move |_, window, cx| dialogs::forward(chat.clone(), vec![id.clone()], window, cx)))
            })
            .when(picture && self.path().is_some_and(|p| editor::can_edit(&p)) && editor::can_attach(window, cx), |el| {
                el.child(tool("edit", "pencil-simple", "Edit and send", Some("E"), 32., t).on_click(cx.listener(|this, _, window, cx| this.edit(window, cx))))
            })
            .when(picture, |el| {
                el.child(tool("copy", "copy", "Copy picture", Some("Ctrl+C"), 32., t).on_click(cx.listener(|this, _, window, cx| this.copy_image(window, cx)))).child(if self.reading {
                    div().size(px(32.)).flex().items_center().justify_center().child(spinner(16., t.text2, cx)).into_any_element()
                } else {
                    tool("ocr", "text-aa", "Copy text from the picture", None, 32., t).on_click(cx.listener(|this, _, window, cx| this.copy_text(window, cx))).into_any_element()
                })
            })
            .when(here, |el| {
                el.child(tool("save", "download-simple", "Save as", Some("Ctrl+S"), 32., t).on_click(cx.listener(|this, _, window, cx| this.save(window, cx))))
                    .child(tool("folder", "folder", "Show in folder", None, 32., t).on_click(cx.listener(|this, _, _, cx| {
                        if let Some(p) = this.path() {
                            cx.reveal_path(&p)
                        }
                    })))
            })
            .child(tool("close", "x", "Close", Some("Esc"), 32., t).on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))))
            .into_any_element()
    }

    fn middle(&mut self, t: &Tokens, cx: &mut Context<Self>) -> AnyElement {
        let scale = self.scale();
        let place = |image: Arc<RenderImage>, size: (f32, f32), shift: Point<f32>| {
            let (w, h) = (size.0 * scale, size.1 * scale);
            div()
                .absolute()
                .left(gpui::relative(0.5))
                .top(gpui::relative(0.5))
                .ml(px(shift.x - w / 2.))
                .mt(px(shift.y - h / 2.))
                .w(px(w))
                .h(px(h))
                .child(img(image).w(px(w)).h(px(h)).object_fit(ObjectFit::Fill))
                .into_any_element()
        };
        let centre = || col().size_full().items_center().justify_center().gap(px(12.));
        let behind = self.thumb(self.at, cx);
        let dim = behind.map(|image| {
            let media = self.now().and_then(|m| m.detail.media.clone()).unwrap_or_default();
            let size = if media.width > 0 { (media.width as f32, media.height as f32) } else { (640., 480.) };
            let s = fitting(size, self.room_size());
            div().absolute().top_0().left_0().size_full().flex().items_center().justify_center().child(
                img(image).w(px(size.0 * s)).h(px(size.1 * s)).object_fit(ObjectFit::Contain).opacity(0.45),
            )
        });
        match &self.stage {
            Stage::Picture { image, size } => place(image.clone(), *size, self.shift),
            Stage::Video(p) => match &p.shown {
                Some(image) => place(image.clone(), p.size(), point(0., 0.)),
                None => div().size_full().children(dim).into_any_element(),
            },
            Stage::Loading => div().size_full().children(dim).into_any_element(),
            Stage::Away => div()
                .size_full()
                .children(dim)
                .child(centre().relative().child(spinner(34., t.text, cx)).child(div().text_size(px(13.)).text_color(t.text).child(
                    self.now().and_then(|m| m.detail.media.as_ref()).filter(|m| m.size > 0).map_or("Downloading".to_owned(), |m| format!("Downloading {}", human_size(m.size))),
                )))
                .into_any_element(),
            Stage::Failed(why) => {
                let path = self.path().filter(|p| p.exists());
                let away = self.path().is_none();
                div()
                    .size_full()
                    .children(dim)
                    .child(
                        centre()
                            .relative()
                            .child(icon("warning-circle", 34., t.text2))
                            .child(div().max_w(px(380.)).text_center().text_size(px(13.)).line_height(px(20.)).text_color(t.text).child(why.clone()))
                            .when(away && self.now().is_some(), |el| {
                                el.child(button("retry", "Try again").primary().icon("arrow-clockwise").on_click(cx.listener(|this, _, window, cx| this.show(window, cx))))
                            })
                            .when_some(path, |el, p| {
                                let label = if self.now().is_some_and(|m| m.kind == Kind::Image) { "Open in your photo app" } else { "Open in your video player" };
                                let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                                let open = move |_: &ClickEvent, window: &mut Window, cx: &mut App| super::chat::media::open_file(&p.to_string_lossy(), &name, window, cx);
                                el.child(button("outside", label).primary().icon("arrow-square-out").on_click(open))
                            }),
                    )
                    .into_any_element()
            }
        }
    }

    fn controls(&self, t: &Tokens, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Stage::Video(p) = &self.stage else { return None };
        let (at, all) = (p.position(), p.seconds().max(0.01));
        let entity = cx.entity();
        let time = |s: f64| div().w(px(40.)).flex_none().text_center().text_size(px(12.)).text_color(t.text).child(clock(s as u32));
        Some(
            glass::over(row(), 12., t.popover.opacity(0.92), cx.look())
                .occlude()
                .w_full()
                .max_w(px(620.))
                .h(px(44.))
                .px(px(8.))
                .gap(px(6.))
                .child(
                    tool("play", if p.is_playing() { "pause-fill" } else { "play-fill" }, if p.is_playing() { "Pause" } else { "Play" }, Some("Space"), 32., t)
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_play(cx))),
                )
                .child(time(at))
                .child(grow().child(slider("seek", "Position", at as f32, 0. ..all as f32, 0.05, move |v, _, cx| {
                    entity.update(cx, |this, cx| {
                        if let Stage::Video(p) = &mut this.stage {
                            p.seek(v as f64);
                            cx.notify()
                        }
                    })
                }).said(format!("{} of {}", clock(at as u32), clock(all as u32)))))
                .child(time(all))
                .into_any_element(),
        )
    }

    fn strip(&mut self, t: &Tokens, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.items.len() < 2 {
            return None;
        }
        let from = self.at.saturating_sub(AROUND);
        let to = (self.at + AROUND + 1).min(self.items.len());
        let cells: Vec<_> = (from..to)
            .map(|i| {
                let on = i == self.at;
                let picture = self.thumb(i, cx).filter(|_| !cx.settings().discreet);
                let m = &self.items[i];
                let (accent, line) = (t.accent, t.text3);
                div()
                    .id(("film", i))
                    .flex_none()
                    .size(px(48.))
                    .overflow_hidden()
                    .p(px(2.))
                    .rounded(px(9.))
                    .border_2()
                    .border_color(if on { accent } else { gpui::transparent_black() })
                    .cursor_pointer()
                    .when(!on, |el| el.opacity(0.62).hover(|s| s.opacity(1.)))
                    .role(Role::Button)
                    .aria_label(format!("{} {} of {}", m.kind.label(), i + 1, self.items.len()))
                    .aria_toggled(on.into())
                    .child(match picture {
                        // Out of the flow, because a tall picture would otherwise stretch its frame.
                        Some(p) => div()
                            .relative()
                            .size_full()
                            .child(img(p).absolute().top_0().left_0().size_full().rounded(px(5.)).object_fit(ObjectFit::Cover))
                            .into_any_element(),
                        None => div()
                            .size_full()
                            .rounded(px(5.))
                            .bg(t.field)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(m.kind.icon().unwrap_or("image"), 17., line))
                            .into_any_element(),
                    })
                    .on_click(cx.listener(move |this, _, window, cx| this.jump(i, window, cx)))
            })
            .collect();
        // The current one stays in the middle, so the strip never has to be scrolled.
        let shift = ((to - 1 - self.at) as f32 - (self.at - from) as f32) * 26.;
        Some(
            div()
                .flex_none()
                .h(px(STRIP))
                .w_full()
                .overflow_hidden()
                .flex()
                .items_center()
                .justify_center()
                .child(row().flex_none().gap(px(4.)).relative().left(px(shift)).children(cells))
                .into_any_element(),
        )
    }
}

impl Render for Viewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.look().clone();
        // How far it has come, when it comes by itself rather than with an effect of its layer.
        let whole = look.duration(FLIGHT).as_secs_f32();
        let come = if look.a.motion.viewer == Effect::Grow && whole > 0. { (self.since.elapsed().as_secs_f32() / whole).min(1.) } else { 1. };
        if come < 1. {
            window.request_animation_frame();
        }
        let dark = look.ease(come).clamp(0., 1.);
        let around = gpui_base::transition("around", if self.arrived { 1f32 } else { 0. }, look.transition(140), window, cx).min(dark);
        let flying = self.small.clone().map(|(from, source)| {
            let (room, look) = (self.room.clone(), look.clone());
            let media = self.now().and_then(|m| m.detail.media.clone()).unwrap_or_default();
            let size = if media.width > 0 { (media.width as f32, media.height as f32) } else { (f32::from(from.size.width), f32::from(from.size.height)) };
            img(source).absolute().object_fit(ObjectFit::Cover).with_animation("fly", Animation::new(look.duration(FLIGHT)), move |el, t| {
                let room = room.get();
                // The room is known from the second frame on; the first is at the beginning anyway.
                let to = if room.size.width > px(0.) {
                    let scale = fitting(size, (f32::from(room.size.width), f32::from(room.size.height)));
                    let size = gpui::size(px(size.0 * scale), px(size.1 * scale));
                    Bounds::new(point(room.center().x - size.width / 2., room.center().y - size.height / 2.), size)
                } else {
                    from
                };
                let p = look.ease(t);
                let now = crate::motion::between(from, to, p);
                el.left(now.left()).top(now.top()).w(now.size.width).h(now.size.height).rounded(px((8. * (1. - p)).max(0.)))
            })
        });
        let t = Look::resolve(&Appearance { mode: Mode::Dark, ..look.a.clone() }, true, look.still).t;
        let caption = self.now().filter(|_| self.loose.is_none()).map(|m| m.text.clone()).filter(|c| !c.trim().is_empty());
        let room = self.room.clone();
        let zoomed = self.zoom.is_some();
        let (first, last) = (self.at == 0, self.at + 1 >= self.items.len());
        let bar = self.bar(&t, window, cx);
        let middle = self.middle(&t, cx);
        let controls = self.controls(&t, cx);
        let strip = self.strip(&t, cx);
        let bottom = (caption.is_some() || controls.is_some()).then(|| {
            col()
                .absolute()
                .bottom_0()
                .left_0()
                .w_full()
                .items_center()
                .gap(px(10.))
                .px(px(70.))
                .pt(px(36.))
                .pb(px(12.))
                .when(caption.is_some(), |el| {
                    el.bg(linear_gradient(0., linear_color_stop(gpui::black().opacity(0.72), 0.), linear_color_stop(gpui::black().opacity(0.), 1.)))
                })
                .when_some(caption, |el, c| {
                    el.child(
                        div()
                            .id("caption")
                            .occlude()
                            .max_w(px(680.))
                            .max_h(px(110.))
                            .overflow_y_scroll()
                            .text_center()
                            .text_size(px(14.))
                            .line_height(px(21.))
                            .child(shown(&c, cx)),
                    )
                })
                .children(controls)
        });
        let look = cx.look().clone();
        let side = |el: Stateful<gpui::Div>| glass::over(div(), 22., t.popover.opacity(0.7), &look).absolute().top(gpui::relative(0.5)).mt(px(-22.)).child(el);
        col()
            .id("viewer")
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .bg(gpui::black().opacity(0.95 * dark))
            .text_color(t.text)
            .role(Role::Dialog)
            .aria_label("Picture")
            .on_key_down(cx.listener(Self::key))
            .child(div().w_full().flex_none().opacity(around).child(bar))
            .child(
                div()
                    .id("stage")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .cursor(if zoomed { CursorStyle::OpenHand } else { CursorStyle::Arrow })
                    .child(
                        canvas(
                            {
                                let weak = cx.weak_entity();
                                move |b, window, _| {
                                    // The picture is laid out from this size, so a new one needs another frame.
                                    if room.replace(b) != b {
                                        window.on_next_frame(move |_, cx| {
                                            weak.update(cx, |_, cx| cx.notify()).ok();
                                        });
                                    }
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                    )
                    .child(div().absolute().inset_0().opacity(if flying.is_some() { 0. } else { dark }).child(middle))
                    .children(bottom.map(|b| b.opacity(around)))
                    .on_scroll(cx.listener(|this, e: &ScrollEvent, _, cx| {
                        let by = f32::from(e.delta.pixel_delta(px(40.)).y);
                        this.zoom_to(this.scale() * (by * 0.0035).exp(), this.off_middle(e.position), cx)
                    }))
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, e: &gpui::MouseDownEvent, _, _| {
                        if this.zoom.is_some() {
                            this.drag = Some((e.position, this.shift));
                        }
                    }))
                    .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                        let Some((from, shift)) = this.drag else { return };
                        if e.pressed_button != Some(MouseButton::Left) {
                            this.drag = None;
                            return;
                        }
                        let (Some(size), scale) = (this.size(), this.scale()) else { return };
                        let moved = point(shift.x + f32::from(e.position.x - from.x), shift.y + f32::from(e.position.y - from.y));
                        this.shift = held(moved, (size.0 * scale, size.1 * scale), this.room_size());
                        cx.notify()
                    }))
                    .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.drag = None))
                    .on_click(cx.listener(|this, e: &ClickEvent, _, cx| match &this.stage {
                        Stage::Picture { .. } if e.click_count() == 2 => {
                            let to = if this.zoom.is_some() { 0. } else { 1. };
                            this.zoom_to(to, this.off_middle(e.position()), cx)
                        }
                        Stage::Video(_) if e.click_count() == 1 => this.toggle_play(cx),
                        _ => {}
                    }))
                    .when(!first, |el| {
                        let previous = tool("previous", "caret-left", "Previous", Some("Left"), 44., &t).on_click(cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.step(-1, window, cx)
                        }));
                        el.child(side(previous).left(px(14.)))
                    })
                    .when(!last, |el| {
                        let next = tool("next", "caret-right", "Next", Some("Right"), 44., &t).on_click(cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.step(1, window, cx)
                        }));
                        el.child(side(next).right(px(14.)))
                    }),
            )
            .children(strip.map(|s| div().w_full().flex_none().opacity(around).child(s)))
            .children(flying)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_fit_but_never_grow() {
        assert_eq!(fitting((2000., 1000.), (1000., 1000.)), 0.5);
        assert_eq!(fitting((200., 100.), (1000., 1000.)), 1.);
    }

    #[test]
    fn zooming_keeps_what_is_under_the_pointer() {
        let (pointer, shift) = (point(100., -40.), point(20., 10.));
        let after = toward(pointer, shift, 2.);
        // The same spot of the picture, measured from its own middle, is twice as far out.
        assert_eq!((pointer.x - after.x, pointer.y - after.y), ((pointer.x - shift.x) * 2., (pointer.y - shift.y) * 2.));
    }

    #[test]
    fn a_picture_stays_in_reach() {
        assert_eq!(held(point(900., -900.), (1400., 700.), (1000., 800.)), point(200., 0.));
    }
}
