//! A photo before it is sent: cut, turned, straightened, drawn and written on, and parts of it hidden.
//!
//! What is done is kept as a list in the pixels of the photo (`editor/marks.rs`). The screen draws that list over
//! a small copy of the photo; the result is made from the same list once, at full size, when all is done. The file
//! the photo came from is never written to.
//!
//! Always dark, like the viewer: a picture is judged against what surrounds it.

mod bars;
mod jpeg;
mod letters;
mod marks;
mod photo;
mod place;
mod result;
mod stage;
mod typing;
mod veil;

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    Animation, AnimationExt, App, AppContext, Bounds, Context, CursorStyle, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, Global, ImageSource,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ObjectFit, ParentElement, Pixels, Render, RenderImage, Role, ScrollEvent, SharedString,
    StatefulInteractiveElement, Styled, StyledImage, Subscription, Task, Window, canvas, div, img, point, prelude::FluentBuilder, px,
};

use self::marks::{Edits, History, Mark, Pen, Ratio, Run};
use self::photo::{Photo, Sight};
use self::place::{Grip, Map, P, Sides};
use self::stage::Print;
use self::typing::Typing;
use self::veil::{Mask, Veil};
use crate::hub::ActiveHub;
use crate::theme::{ActiveLook, Appearance, Effect, Look, Mode, Tokens};
use crate::ui::chat::Conversation;
use crate::ui::kit::*;
use crate::ui::nav::{self, Place, Toast};
use crate::ui::{Close, popout, viewer};

/// How long the photo takes from where it was seen small to its place, as in the viewer.
const FLIGHT: u64 = 240;
/// How long the photo takes from one view of it to another.
const GLIDE: u64 = 200;
/// The room around the photo, which its handles need, and the room it has without them.
const MARGIN: f32 = 26.;
const EDGE: f32 = 12.;
/// A pixel of the photo is never drawn larger than this.
const LARGEST: f32 = 4.;
/// The least a frame may be wide and high, on the screen and in the photo.
const LEAST: (f32, f32) = (28., 8.);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tool {
    Crop,
    Pen,
    Marker,
    Arrow,
    Box,
    Text,
    Hide,
}

/// The colours to draw with. They are part of the picture and not of the look of the app.
const INKS: [(&str, u32); 8] = [
    ("Red", 0xff3b30), ("Orange", 0xff9500), ("Yellow", 0xffd60a), ("Green", 0x30c759), ("Blue", 0x0a84ff), ("Violet", 0xbf5af2),
    ("White", 0xffffff), ("Black", 0x000000),
];

impl Tool {
    const ALL: [Tool; 7] = [Tool::Crop, Tool::Pen, Tool::Marker, Tool::Arrow, Tool::Box, Tool::Text, Tool::Hide];

    /// Its icon, its name and its key.
    fn about(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Tool::Crop => ("crop", "Crop", "C"),
            Tool::Pen => ("pencil-simple", "Pen", "P"),
            Tool::Marker => ("highlighter", "Marker", "M"),
            Tool::Arrow => ("arrow-up-right", "Arrow", "A"),
            Tool::Box => ("rectangle", "Box", "B"),
            Tool::Text => ("text-t", "Text", "T"),
            Tool::Hide => ("checkerboard", "Hide", "H"),
        }
    }
    /// The three widths of a tool on the screen; for text the size of its letters.
    fn widths(self) -> [f32; 3] {
        match self {
            Tool::Crop => [0.; 3],
            Tool::Pen => [3., 6., 12.],
            Tool::Marker => [14., 24., 38.],
            Tool::Arrow | Tool::Box => [3., 5., 9.],
            Tool::Text => [22., 34., 56.],
            Tool::Hide => [22., 44., 80.],
        }
    }
}

/// What a tool draws with: places in [`INKS`] and in the widths.
#[derive(Clone, Copy)]
struct Choice {
    ink: usize,
    width: usize,
}

/// What the pointer is doing.
enum Drag {
    /// Drawing something, which joins the others when the button is let go. Where it began and where it is.
    Draw { from: P, last: P, mark: Mark },
    /// Pulling sides of the frame, or all of it with a grip of nothing. How far the pointer was beside it.
    Frame { grip: Grip, off: P },
    Move { at: usize, off: P },
    /// Pulling a text larger: its size when its corner was one pixel from its middle.
    Scale { at: usize, part: f32 },
    Angle,
    /// Moving the photo itself, once it is larger than the stage. Where the pointer was last.
    Pan { last: P },
}

/// How the photo lies on the screen: its scale, and where its middle is from the middle of the stage.
#[derive(Clone, Copy, Debug, PartialEq)]
struct View {
    scale: f32,
    middle: P,
}

/// The photo as it was last drawn for the screen, with what is hidden in it, and what had been done by then.
struct Base {
    sight: Sight,
    mask: Mask,
    image: Arc<RenderImage>,
    edits: Edits,
}

type Then = Rc<dyn Fn(Option<PathBuf>, &mut Window, &mut App)>;

/// What was done to a photo when the editor was closed from outside, for instance because the app was locked. It
/// is there again when the same photo is opened the next time.
#[derive(Default)]
struct Left(Option<(PathBuf, Edits)>);
impl Global for Left {}

pub struct Editor {
    focus: FocusHandle,
    then: Then,
    photo: Option<(Arc<Photo>, Arc<Veil>)>,
    /// How large the photo is, which is known before it has been read.
    shape: Option<P>,
    failed: Option<SharedString>,
    history: History,
    tool: Tool,
    choices: [Choice; 7],
    drag: Option<Drag>,
    /// The text that has a frame around it.
    chosen: Option<usize>,
    typing: Option<Typing>,
    /// The emoji popover that is open, if any.
    picking: Option<Subscription>,
    /// Where the pointer is, while it is over the photo.
    pointer: Option<P>,
    stage: Rc<Cell<Bounds<Pixels>>>,
    ruler: Rc<Cell<Bounds<Pixels>>>,
    base: Option<Base>,
    making: Option<Task<()>>,
    /// Marks as they were last drawn, so that not every frame bends every line again.
    paths: Vec<(Arc<Mark>, Map, gpui::Path)>,
    prints: Vec<Print>,
    /// The view the photo is on its way from.
    glide: Option<(View, Instant)>,
    /// How many times larger than it fits the photo is shown, and how far it was moved aside for that. On a long
    /// screenshot nothing could be aimed at otherwise.
    near: f32,
    shift: P,
    /// Where the photo was seen small, until it has flown to its place.
    small: Option<(Bounds<Pixels>, ImageSource)>,
    arrived: bool,
    since: Option<Instant>,
    saving: bool,
    /// It was left on purpose, with or without a result.
    over: bool,
    _reading: Task<()>,
}
impl EventEmitter<DismissEvent> for Editor {}
impl Focusable for Editor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// Whether a file is a photo that can be edited. A moving picture would stand still afterwards.
pub fn can_edit(path: &std::path::Path) -> bool {
    path.extension().is_some_and(|e| ["jpg", "jpeg", "png", "webp"].iter().any(|k| e.eq_ignore_ascii_case(k)))
}

/// Opens a photo over the whole window, growing out of where it was seen small. When it is done `then` gets the
/// new file, which belongs to whoever takes it, or nothing when the photo was left as it is.
pub fn open(path: PathBuf, small: Option<Bounds<Pixels>>, then: impl Fn(Option<PathBuf>, &mut Window, &mut App) + 'static, window: &mut Window, cx: &mut App) {
    // In the window where it was asked for, which may be that of a single chat.
    nav::layers(window, cx, move |l, window, cx| {
        let view = cx.new(|cx| Editor::new(path, small, Rc::new(then), cx));
        l.push(Place::Flight, view, window, cx);
    });
}

/// Puts a finished picture, or the photo itself, into the message field of the open chat and shows that.
pub fn attach(new: Option<PathBuf>, photo: PathBuf, window: &mut Window, cx: &mut App) {
    let put = move |chat: Entity<Conversation>, window: &mut Window, cx: &mut App| {
        chat.update(cx, |c, cx| {
            match new {
                Some(new) => c.attach_own(new, window, cx),
                None => c.attach(vec![photo], window, cx),
            }
            c.focus_composer(window, cx)
        });
    };
    // In the window of one chat that is the open one.
    if let Some((chat, layers)) = popout::chat(window, cx).zip(popout::layers(window, cx)) {
        return window.defer(cx, move |window, cx| {
            layers.update(cx, |l, cx| l.close_all(window, cx));
            popout::uncover(window, cx);
            put(chat, window, cx)
        });
    }
    nav::shell(window, cx, move |s, window, cx| {
        s.layers.update(cx, |l, cx| l.close_all(window, cx));
        if let Some(chat) = s.chat.clone() {
            s.uncover(cx);
            put(chat, window, cx)
        }
    });
}
/// Whether there is an open chat to put a picture into.
pub fn can_attach(window: &Window, cx: &App) -> bool {
    let shell = || cx.global::<nav::ShellGlobal>().0.upgrade()?.read(cx).chat.clone();
    popout::chat(window, cx).or_else(shell).is_some_and(|c| c.read(cx).no_files(cx).is_none())
}

/// The part of the way between two views, by how large they show the photo.
fn between(a: View, b: View, share: f32) -> View {
    let mix = |a: f32, b: f32| a + (b - a) * share;
    View { scale: mix(a.scale, b.scale), middle: (mix(a.middle.0, b.middle.0), mix(a.middle.1, b.middle.1)) }
}

impl Editor {
    fn new(path: PathBuf, small: Option<Bounds<Pixels>>, then: Then, cx: &mut Context<Self>) -> Self {
        let look = cx.look().clone();
        let small = small.filter(|b| b.size.width > px(1.) && look.a.motion.viewer == Effect::Grow && !look.still).map(|b| (b, ImageSource::from(path.clone())));
        let (flies, source) = (small.is_some(), path.clone());
        let mut history = History::default();
        if let Some((_, edits)) = cx.default_global::<Left>().0.take_if(|(of, _)| *of == path) {
            history.change(None, |e| *e = edits);
        }
        let reading = cx.spawn(async move |this, cx| {
            if flies {
                let file = path.clone();
                let shape = cx.background_spawn(async move { Photo::shape(&file) }).await;
                let begin = |this: &mut Self, cx: &mut Context<Self>| {
                    (this.shape, this.since) = (shape, Some(Instant::now()));
                    cx.notify();
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(look.duration(FLIGHT)).await;
                        this.update(cx, |this, cx| {
                            this.arrived = true;
                            cx.notify()
                        })
                        .ok();
                    })
                    .detach();
                };
                if this.update(cx, begin).is_err() {
                    return;
                }
            }
            let read = cx.background_spawn(async move {
                Photo::read(&path).map(|photo| {
                    let veil = Veil::new(&photo);
                    (Arc::new(photo), Arc::new(veil))
                })
            });
            let read = read.await;
            this.update(cx, |this, cx| {
                match read {
                    Ok(photo) => this.photo = Some(photo),
                    Err(why) => (this.failed, this.small, this.arrived) = (Some(why.into()), None, true),
                }
                cx.notify()
            })
            .ok();
        });
        cx.on_release(move |this, cx| {
            if !this.over && this.history.is_changed() {
                cx.default_global::<Left>().0 = Some((source.clone(), this.history.now.clone()));
            }
            let prints = this.prints.drain(..).map(|p| p.image);
            this.base.take().map(|b| b.image).into_iter().chain(prints).for_each(|image| cx.drop_image(image, None));
        })
        .detach();
        let choice = |ink, width| Choice { ink, width };
        Self {
            focus: cx.focus_handle(),
            then,
            photo: None,
            shape: None,
            failed: None,
            history,
            tool: Tool::Crop,
            choices: [choice(0, 0), choice(0, 1), choice(2, 1), choice(0, 1), choice(0, 1), choice(6, 1), choice(0, 1)],
            drag: None,
            chosen: None,
            typing: None,
            picking: None,
            pointer: None,
            stage: Rc::default(),
            ruler: Rc::default(),
            base: None,
            making: None,
            paths: vec![],
            prints: vec![],
            glide: None,
            near: 1.,
            shift: (0., 0.),
            arrived: small.is_none(),
            since: small.is_none().then(Instant::now),
            small,
            saving: false,
            over: false,
            _reading: reading,
        }
    }

    // ---- where things are ------------------------------------------------------------------------

    fn whole(&self) -> P {
        self.photo.as_ref().map(|(photo, _)| photo.size()).or(self.shape).unwrap_or((1., 1.))
    }
    /// What is on the screen. A new pose is seen as soon as the photo was drawn in it, with all that goes with it.
    fn seen(&self) -> &Edits {
        self.base.as_ref().map(|b| &b.edits).filter(|e| e.pose != self.history.now.pose).unwrap_or(&self.history.now)
    }
    /// The sides of the frame, as seen.
    fn frame(&self, edits: &Edits) -> Sides {
        edits.frame_in(self.whole(), edits.pose).sides(self.whole(), edits.pose)
    }

    /// The part of the photo that belongs on the stage: all of it while it is being cut, and otherwise only what is
    /// left of it. Its size and its middle as seen, and the room around it.
    fn part(&self, edits: &Edits) -> (P, P, f32) {
        if self.tool == Tool::Crop {
            return (edits.pose.turned(self.whole()), (0., 0.), MARGIN);
        }
        let [l, t, r, b] = self.frame(edits);
        ((r - l, b - t), ((l + r) / 2., (t + b) / 2.), EDGE)
    }
    /// How far the photo may be moved out of the middle: only as far as there is more of it to see.
    fn aside(&self, shift: P, (w, h): P, edge: f32, scale: f32) -> P {
        let room = self.stage.get().size;
        let most = |long: f32, room: Pixels| ((long * scale - f32::from(room)) / 2. + edge).max(0.);
        let (x, y) = (most(w, room.width), most(h, room.height));
        (shift.0.clamp(-x, x), shift.1.clamp(-y, y))
    }
    fn view(&self, edits: &Edits) -> View {
        let (size, c, edge) = self.part(edits);
        let room = self.stage.get().size;
        let fit = |long: f32, room: Pixels| (f32::from(room) - 2. * edge).max(40.) / long;
        let scale = fit(size.0, room.width).min(fit(size.1, room.height)).min(LARGEST) * self.near;
        let aside = self.aside(self.shift, size, edge, scale);
        View { scale, middle: (aside.0 - c.0 * scale, aside.1 - c.1 * scale) }
    }

    /// Shows the photo larger or smaller. What is under the pointer stays there.
    fn zoom(&mut self, by: f32, at: P, cx: &mut Context<Self>) {
        let (view, stage) = (self.view(self.seen()), self.stage.get().center());
        let near = (self.near * by).clamp(1., (LARGEST * self.near / view.scale).max(1.));
        let at = point(at.0 - f32::from(stage.x), at.1 - f32::from(stage.y));
        let middle = viewer::toward(at, point(view.middle.0, view.middle.1), near / self.near);
        self.near = near;
        self.put((middle.x, middle.y), cx);
    }
    /// Moves the middle of the photo to a spot, measured from the middle of the stage, as far as that goes.
    fn put(&mut self, middle: P, cx: &mut Context<Self>) {
        let (size, c, edge) = self.part(self.seen());
        let scale = self.view(self.seen()).scale;
        self.shift = self.aside((middle.0 + c.0 * scale, middle.1 + c.1 * scale), size, edge, scale);
        cx.notify();
    }
    fn wheel(&mut self, e: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.drag.is_some() || self.here(cx).is_none() {
            return;
        }
        let turned = e.delta.pixel_delta(px(40.));
        let (x, y) = (f32::from(turned.x), f32::from(turned.y));
        let middle = self.view(self.seen()).middle;
        if e.modifiers.shift {
            // Along a photo that is longer than the stage, whichever way that is.
            let ((_, h), .., edge) = self.part(self.seen());
            let is_tall = h * self.scale() + 2. * edge > f32::from(self.stage.get().size.height) + 1.;
            self.put(if is_tall { (middle.0, middle.1 + x + y) } else { (middle.0 + x + y, middle.1) }, cx)
        } else if x.abs() > y.abs() {
            self.put((middle.0 + x, middle.1), cx)
        } else {
            self.zoom((y * 0.0035).exp(), (e.position.x.into(), e.position.y.into()), cx)
        }
    }
    /// All of it again.
    fn fit(&mut self, cx: &mut Context<Self>) {
        if self.near > 1. {
            self.glide(cx);
            (self.near, self.shift) = (1., (0., 0.));
            cx.notify();
        }
    }
    fn scale(&self) -> f32 {
        self.view(self.seen()).scale
    }
    /// Where it is at this moment, and how far it has come.
    fn now(&self, look: &Look) -> (View, f32) {
        let to = self.view(self.seen());
        let Some((from, since)) = self.glide else { return (to, 1.) };
        let share = (since.elapsed().as_secs_f32() / look.duration(GLIDE).as_secs_f32().max(0.001)).min(1.);
        let eased = look.ease(share);
        (between(from, to, eased), if share < 1. { eased.clamp(0., 0.999) } else { 1. })
    }
    /// Lets the photo go to its next view from where it is.
    fn glide(&mut self, cx: &App) {
        if self.photo.is_some() && !cx.look().still {
            self.glide = Some((self.now(cx.look()).0, Instant::now()));
        }
    }

    /// From the photo to the window.
    fn map(&self, view: View) -> Map {
        let c = self.stage.get().center();
        Map::new(self.seen().pose, self.whole(), view.scale, (f32::from(c.x) + view.middle.0, f32::from(c.y) + view.middle.1))
    }
    /// The same for the pointer, once there is something to point at.
    fn here(&self, cx: &App) -> Option<Map> {
        (self.base.is_some() && self.arrived && !self.saving).then(|| self.map(self.now(cx.look()).0))
    }
    /// From the photo as seen to the window.
    fn on_screen(&self, [l, t, r, b]: Sides, view: View) -> Bounds<Pixels> {
        let c = self.stage.get().center() + point(px(view.middle.0), px(view.middle.1));
        let at = |x: f32, y: f32| point(c.x + px(x * view.scale), c.y + px(y * view.scale));
        Bounds::from_corners(at(l, t), at(r, b))
    }

    /// What has to be drawn of the photo for the view it belongs to.
    fn sight(&self, scale: f32) -> Sight {
        let edits = &self.history.now;
        let (pose, view, room) = (edits.pose, self.view(edits), self.stage.get().size);
        let [l, t, r, b] = if self.tool == Tool::Crop {
            // All of a photo that leans, with its corners.
            let (w, h) = self.whole();
            let (a, b) = (pose.out((w / 2., h / 2.)), pose.out((w / 2., -h / 2.)));
            let (x, y) = (a.0.abs().max(b.0.abs()), a.1.abs().max(b.1.abs()));
            [-x, -y, x, y]
        } else {
            self.frame(edits)
        };
        // As much of it as is on the stage.
        let (x, y) = (f32::from(room.width) / 2., f32::from(room.height) / 2.);
        let area = [
            l.max((-x - view.middle.0) / view.scale),
            t.max((-y - view.middle.1) / view.scale),
            r.min((x - view.middle.0) / view.scale),
            b.min((y - view.middle.1) / view.scale),
        ];
        let count = |from: f32, to: f32| ((to - from) * view.scale * scale).round().clamp(1., 8192.) as u32;
        Sight { pose, area, size: (count(area[0], area[2]), count(area[1], area[3])) }
    }

    /// What is hidden, together with what the brush is hiding right now.
    fn mask(&self) -> Mask {
        let Some((_, veil)) = &self.photo else { return Mask::default() };
        let live = if let Some(Drag::Draw { mark: Mark::Hidden(cells), .. }) = &self.drag { cells.as_slice() } else { &[] };
        veil.mask(self.history.now.hidden().chain(live))
    }

    /// Has the photo drawn anew when it is seen in another way than it was. One at a time: what is wanted while a
    /// slider moves is overtaken by what is wanted when the last one is ready.
    fn follow(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some((photo, _)) = self.photo.clone().filter(|_| self.making.is_none() && self.stage.get().size.width > px(0.)) else { return };
        let (sight, mask) = (self.sight(window.scale_factor()), self.mask());
        if self.base.as_ref().is_some_and(|b| b.sight == sight && b.mask == mask) {
            return;
        }
        let edits = self.history.now.clone();
        let drawn = cx.background_spawn({
            let mask = mask.clone();
            async move { crate::video::render_image(sight.size.0, sight.size.1, photo.show(&sight, &mask)) }
        });
        self.making = Some(cx.spawn(async move |this, cx| {
            let image = drawn.await;
            this.update(cx, |this, cx| {
                this.making = None;
                if let Some(old) = image.and_then(|image| this.base.replace(Base { sight, mask, image, edits })) {
                    cx.defer(move |cx| cx.drop_image(old.image, None));
                }
                cx.notify()
            })
            .ok();
        }));
    }

    // ---- what can be done --------------------------------------------------------------------------

    fn choice(&self) -> Choice {
        self.choices[self.tool as usize]
    }
    /// The pen of the tool, as wide in the photo as it is meant to be on the screen.
    fn pen(&self, scale: f32) -> Pen {
        let choice = self.choice();
        Pen { width: self.tool.widths()[choice.width] / scale, ink: INKS[choice.ink].1, soft: self.tool == Tool::Marker }
    }

    fn take(&mut self, tool: Tool, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_typing(window, cx);
        if self.tool == tool {
            return;
        }
        if (self.tool == Tool::Crop) != (tool == Tool::Crop) {
            self.glide(cx);
            (self.near, self.shift) = (1., (0., 0.));
        }
        (self.tool, self.drag, self.chosen) = (tool, None, None);
        cx.notify();
    }

    fn undo(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_typing(window, cx);
        self.glide(cx);
        (self.drag, self.chosen) = (None, None);
        if back { self.history.undo() } else { self.history.redo() };
        cx.notify();
    }
    fn start_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_typing(window, cx);
        self.glide(cx);
        (self.drag, self.chosen) = (None, None);
        self.history.change(None, |e| *e = Edits::default());
        cx.notify();
    }
    fn rotate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_typing(window, cx);
        (self.near, self.shift) = (1., (0., 0.));
        self.history.change(None, Edits::rotate);
        cx.notify();
    }
    fn flip(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_typing(window, cx);
        self.shift.0 = -self.shift.0;
        self.history.change(None, Edits::flip);
        cx.notify();
    }
    fn shape(&mut self, ratio: Ratio, cx: &mut Context<Self>) {
        let whole = self.whole();
        self.history.change(None, |e| e.choose(ratio, whole));
        cx.notify();
    }
    fn lean(&mut self, angle: f32, cx: &mut Context<Self>) {
        let angle = (angle * 2.).round() / 2.;
        self.history.change(Some(Run::Angle), |e| e.pose.angle = angle.clamp(-45., 45.));
        cx.notify();
    }

    fn colour(&mut self, ink: usize, cx: &mut Context<Self>) {
        self.choices[self.tool as usize].ink = ink;
        if let Some(typing) = &mut self.typing {
            typing.ink = INKS[ink].1;
        } else if let Some(at) = self.chosen {
            self.history.change(None, |e| e.retouch(at, |t| t.ink = INKS[ink].1));
        }
        cx.notify();
    }
    fn width(&mut self, width: usize, cx: &mut Context<Self>) {
        self.choices[self.tool as usize].width = width;
        let size = self.tool.widths()[width] / self.scale();
        if let Some(typing) = &mut self.typing {
            typing.size = size;
        } else if let Some(at) = self.chosen {
            self.history.change(None, |e| e.retouch(at, |t| t.size = size));
        }
        cx.notify();
    }
    /// One step wider or narrower. A text grows and shrinks by a tenth.
    fn thicken(&mut self, up: bool, cx: &mut Context<Self>) {
        if let Some(at) = self.chosen {
            self.scale_text(at, |size| if up { size * 1.1 } else { size / 1.1 }, Run::Nudge, cx);
        } else {
            let now = self.choice().width;
            self.width(if up { (now + 1).min(2) } else { now.saturating_sub(1) }, cx);
        }
    }
    fn scale_text(&mut self, at: usize, size: impl Fn(f32) -> f32, run: Run, cx: &mut Context<Self>) {
        let scale = self.scale();
        self.history.change(Some(run), |e| e.retouch(at, |t| t.size = size(t.size).clamp(8. / scale, 600. / scale)));
        cx.notify();
    }
    fn delete_text(&mut self, cx: &mut Context<Self>) {
        if let Some(at) = self.chosen.take() {
            self.history.change(None, |e| {
                e.marks.remove(at);
            });
            cx.notify();
        }
    }

    /// The arrow keys: they move a text or the frame, and with Shift they make the frame larger or smaller.
    fn nudge(&mut self, by: P, wide: bool, cx: &mut Context<Self>) {
        let (pose, whole, scale) = (self.history.now.pose, self.whole(), self.scale());
        if let Some(at) = self.chosen {
            let step = if wide { 10. } else { 1. } / scale;
            let by = pose.back((by.0 * step, by.1 * step));
            self.history.change(Some(Run::Nudge), |e| e.retouch(at, |t| t.middle = (t.middle.0 + by.0, t.middle.1 + by.1)));
        } else if self.tool == Tool::Crop {
            let step = 8. / scale;
            let by = (by.0 * step, by.1 * step);
            let ratio = self.history.now.proportion(whole);
            self.history.change(Some(Run::Nudge), |e| {
                let frame = e.frame_in(whole, pose);
                let sides = frame.sides(whole, pose);
                let grip = if by.0 != 0. { (1, 0) } else { (0, 1) };
                e.frame = Some(if wide { frame.pulled(grip, (sides[2] + by.0, sides[3] + by.1), ratio, least(scale), whole, pose) } else { frame.moved(by, whole, pose) });
            });
        }
        cx.notify();
    }

    fn leave(&mut self, cx: &mut Context<Self>) {
        self.over = true;
        cx.emit(DismissEvent)
    }

    /// Leaves without a result. Asks first when something would be lost.
    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let writing = self.typing.as_ref().is_some_and(|t| !t.input.read(cx).value().trim().is_empty());
        if !self.history.is_changed() && !writing {
            return self.leave(cx);
        }
        let this = cx.weak_entity();
        let leave = move |window: &mut Window, cx: &mut App| {
            // The question goes first, or it would take the keyboard back to an editor that is gone.
            let this = this.clone();
            window.defer(cx, move |_, cx| {
                this.update(cx, |this, cx| this.leave(cx)).ok();
            });
        };
        nav::confirm("Discard your changes?", "The photo stays as it was before.", "Discard", leave, window, cx);
    }

    /// Escape leaves the innermost thing.
    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        if self.finish_typing(window, cx) {
            return;
        }
        if self.drag.take().is_some() || self.chosen.take().is_some() {
            self.history.settle();
            cx.notify()
        } else {
            self.cancel(window, cx)
        }
    }

    fn done(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_typing(window, cx);
        let Some((photo, veil)) = self.photo.clone().filter(|_| !self.saving) else { return };
        if !self.history.is_changed() {
            self.leave(cx);
            return (self.then.clone())(None, window, cx);
        }
        (self.saving, self.chosen, self.drag) = (true, None, None);
        cx.notify();
        let (edits, renderer, folder) = (self.history.now.clone(), cx.svg_renderer(), cx.hub().read(cx).media_dir());
        let made = cx.background_spawn(async move { result::finish(&photo, &edits, &veil, &renderer, &folder) });
        cx.spawn_in(window, async move |this, cx| {
            let made = made.await;
            this.update_in(cx, |this, window, cx| {
                this.saving = false;
                cx.notify();
                match made {
                    Ok(path) => {
                        this.leave(cx);
                        (this.then.clone())(Some(path), window, cx)
                    }
                    Err(why) => nav::toast(Toast::error(why), window, cx),
                }
            })
            .ok();
        })
        .detach();
    }

    fn key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // While something is written, every key belongs to the text.
        if self.typing.is_some() || self.saving || self.photo.is_none() {
            return;
        }
        let (k, m) = (e.keystroke.key.as_str(), e.keystroke.modifiers);
        match (k, m.control, m.shift) {
            ("z", true, false) => self.undo(true, window, cx),
            ("y", true, false) | ("z", true, true) => self.undo(false, window, cx),
            ("backspace", true, _) => self.start_again(window, cx),
            _ if m.control || m.alt || m.platform => return,
            ("r", ..) => self.rotate(window, cx),
            ("f", ..) => self.flip(window, cx),
            ("+" | "=", ..) => self.thicken(true, cx),
            ("-", ..) => self.thicken(false, cx),
            ("0", ..) => self.fit(cx),
            ("delete" | "backspace", ..) => self.delete_text(cx),
            ("left", _, wide) => self.nudge((-1., 0.), wide, cx),
            ("right", _, wide) => self.nudge((1., 0.), wide, cx),
            ("up", _, wide) => self.nudge((0., -1.), wide, cx),
            ("down", _, wide) => self.nudge((0., 1.), wide, cx),
            // On a button Enter belongs to that button.
            ("enter", ..) if self.focus.is_focused(window) => self.done(window, cx),
            ("t", ..) if self.tool == Tool::Text => self.write_here(window, cx),
            _ => match (k.parse::<usize>(), Tool::ALL.into_iter().find(|t| t.about().2.eq_ignore_ascii_case(k))) {
                (_, Some(tool)) => self.take(tool, window, cx),
                (Ok(n), _) if self.tool == Tool::Crop && (1..=Ratio::ALL.len()).contains(&n) => self.shape(Ratio::ALL[n - 1], cx),
                (Ok(n), _) if !matches!(self.tool, Tool::Crop | Tool::Hide) && (1..=INKS.len()).contains(&n) => self.colour(n - 1, cx),
                _ => return,
            },
        }
        cx.stop_propagation();
    }
}

/// How small a frame may be, in the photo.
fn least(scale: f32) -> f32 {
    (LEAST.0 / scale).max(LEAST.1)
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.look().clone();
        self.follow(window, cx);
        // The photo stands still once it has arrived and there is a copy of it in the size of the screen.
        if self.arrived && self.base.is_some() {
            self.small = None;
        }
        if self.now(&look).1 < 1. { window.request_animation_frame() } else { self.glide = None }
        let whole = look.duration(FLIGHT).as_secs_f32();
        let come = match self.since {
            None => 0.,
            Some(since) if look.a.motion.viewer == Effect::Grow && whole > 0. => (since.elapsed().as_secs_f32() / whole).min(1.),
            Some(_) => 1.,
        };
        // A photo that takes long gets a sign that it is on its way, but not one that is there in a moment.
        let slow = self.photo.is_none() && self.failed.is_none() && self.small.is_none();
        if come < 1. || slow {
            window.request_animation_frame();
        }
        let slow = slow && self.since.is_some_and(|s| s.elapsed() > Duration::from_millis(400));
        let dark = look.ease(come).clamp(0., 1.);
        let around = gpui_base::transition("around", if self.arrived { 1f32 } else { 0. }, look.transition(140), window, cx).min(dark);
        let t = Look::resolve(&Appearance { mode: Mode::Dark, ..look.a.clone() }, true, look.still).t;

        let flying = self.small.clone().filter(|_| self.since.is_some()).map(|(from, source)| {
            let (stage, look, size) = (self.stage.clone(), look.clone(), self.shape.unwrap_or((from.size.width.into(), from.size.height.into())));
            let scale = self.scale();
            img(source).absolute().object_fit(ObjectFit::Cover).with_animation("fly", Animation::new(look.duration(FLIGHT)), move |el, share| {
                let (room, share) = (stage.get(), look.ease(share));
                let size = gpui::size(px(size.0 * scale), px(size.1 * scale));
                let place = Bounds::new(room.center() - point(size.width / 2., size.height / 2.), size);
                // The stage is known from the second frame on; the first is at the beginning anyway.
                let now = if room.size.width > px(0.) { crate::motion::between(from, place, share) } else { from };
                el.left(now.left()).top(now.top()).w(now.size.width).h(now.size.height).rounded(px((8. * (1. - share)).max(0.)))
            })
        });

        let (stage, weak) = (self.stage.clone(), cx.weak_entity());
        let measure = canvas(
            move |b, window, _| {
                // The photo is laid out from this size, so a new one needs another frame.
                if stage.replace(b) != b {
                    window.on_next_frame(move |_, cx| {
                        weak.update(cx, |_, cx| cx.notify()).ok();
                    });
                }
            },
            {
                let this = cx.entity();
                move |_, _, window, cx| this.update(cx, |this, cx| this.paint(window, cx))
            },
        );
        col()
            .id("editor")
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .bg(gpui::black().opacity(dark))
            .text_color(t.text)
            .role(Role::Dialog)
            .aria_label("Edit photo")
            .on_action(cx.listener(|this, _: &Close, window, cx| this.escape(window, cx)))
            .on_key_down(cx.listener(Self::key))
            .child(div().w_full().flex_none().opacity(around).child(self.top(&t, cx)))
            .child(
                div()
                    .id("stage")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .cursor(self.cursor(cx))
                    .role(Role::Image)
                    .aria_label("Photo")
                    .child(div().absolute().inset_0().opacity(dark).child(measure.size_full()))
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::press))
                    .on_mouse_down(MouseButton::Middle, cx.listener(Self::hold))
                    .on_mouse_down(MouseButton::Right, cx.listener(Self::hold))
                    .on_scroll(cx.listener(Self::wheel))
                    .on_mouse_move(cx.listener(|this, e: &gpui::MouseMoveEvent, _, cx| {
                        this.pointer = Some((e.position.x.into(), e.position.y.into()));
                        cx.notify()
                    }))
                    .on_hover(cx.listener(|this, over: &bool, _, cx| {
                        if !over && this.pointer.take().is_some() {
                            cx.notify()
                        }
                    }))
                    .children(self.field(cx))
                    .children(self.closer(&t, cx))
                    .when(self.failed.is_some() || slow, |el| el.child(self.waiting(&t, cx))),
            )
            .child(div().w_full().flex_none().opacity(around).child(self.bottom(&t, window, cx)))
            .children(flying)
    }
}

impl Editor {
    /// What there is instead of a photo: a sign that it is on its way, or why there is none.
    fn waiting(&self, t: &Tokens, cx: &mut Context<Self>) -> impl IntoElement {
        let middle = col().absolute().inset_0().size_full().items_center().justify_center().gap(px(12.));
        match &self.failed {
            None => middle.child(spinner(34., t.text, cx)),
            Some(why) => middle
                .child(icon("warning-circle", 34., t.text2))
                .child(div().max_w(px(380.)).px(px(GUTTER)).text_center().text_size(px(13.)).line_height(px(20.)).child(why.clone()))
                .child(bars::action("leave", "Close", false, false, t, cx).on_click(cx.listener(|this, _, _, cx| this.leave(cx)))),
        }
    }

    fn cursor(&self, cx: &App) -> CursorStyle {
        let Some((at, _)) = self.pointer.zip(self.here(cx)) else { return CursorStyle::Arrow };
        if matches!(self.drag, Some(Drag::Pan { .. })) {
            return CursorStyle::ClosedHand;
        }
        let grip = match (&self.drag, self.tool) {
            (Some(Drag::Frame { grip, .. }), _) => Some(*grip),
            (None, Tool::Crop) => self.grip(at, cx),
            _ => None,
        };
        match (grip, self.tool) {
            (Some((0, 0)), _) => if self.drag.is_some() { CursorStyle::ClosedHand } else { CursorStyle::OpenHand },
            (Some((0, _)), _) => CursorStyle::ResizeUpDown,
            (Some((_, 0)), _) => CursorStyle::ResizeLeftRight,
            (Some((x, y)), _) => if x == y { CursorStyle::ResizeUpLeftDownRight } else { CursorStyle::ResizeUpRightDownLeft },
            (None, Tool::Crop) => CursorStyle::Arrow,
            (None, Tool::Text) => self.text_cursor(at, cx),
            _ => CursorStyle::Crosshair,
        }
    }
}
