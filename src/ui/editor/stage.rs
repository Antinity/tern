//! The stage: the photo with everything on it, and what the pointer does there.

use std::sync::Arc;

use gpui::{
    App, Bounds, ContentMask, Context, Corners, CursorStyle, DevicePixels, Hsla, LineCap, LineJoin, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    PathBuilder, PathStyle, Pixels, RenderImage, StrokeOptions, SvgSize, Window, fill, outline, point, px, size,
};

use super::marks::{Mark, Run, SOFT, Step, Text, square, straight};
use super::photo::channels;
use super::place::{Grip, Map, P, Pose, far};
use super::{Drag, Editor, Tool, least, letters, result};
use crate::theme::ActiveLook;

/// How near the pointer has to be to a corner and to a side of the frame.
const CORNER: f32 = 20.;
const SIDE: f32 = 11.;
/// Between the letters of a text and the line around them.
const AROUND: f32 = 7.;
/// An arrow or a box shorter than this was a click.
const CLICK: f32 = 5.;

fn spot(p: P) -> gpui::Point<Pixels> {
    point(px(p.0), px(p.1))
}
fn colour(ink: u32) -> Hsla {
    gpui::rgb(ink).into()
}

/// A text as it was last drawn: what it says, how it stands and how large that is on the screen.
pub(super) struct Print {
    words: String,
    ink: u32,
    turn: [f32; 4],
    size: gpui::Size<Pixels>,
    pub image: Arc<RenderImage>,
    used: bool,
}

/// The way of a pen on the screen.
pub(super) fn path(mark: &Mark, map: &Map) -> Option<gpui::Path> {
    let pen = mark.pen()?;
    let options = StrokeOptions { line_width: pen.width * map.scale(), line_cap: LineCap::Round, line_join: LineJoin::Round, ..Default::default() };
    let mut path = PathBuilder::default().with_style(PathStyle::Stroke(options));
    let (steps, closed) = mark.steps();
    let at = |p: P| spot(map.to(p));
    for step in steps {
        match step {
            Step::Move(p) => path.move_to(at(p)),
            Step::Line(p) => path.line_to(at(p)),
            Step::Curve(by, p) => path.curve_to(at(p), at(by)),
        }
    }
    if closed {
        path.close();
    }
    path.build().inspect_err(|error| log::debug!("a mark: {error}")).ok()
}

impl Editor {
    // ---- drawing -----------------------------------------------------------------------------------

    pub(super) fn paint(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.listen(window, cx);
        // The photo is still on its way here.
        if self.small.is_some() {
            return;
        }
        let look = cx.look().clone();
        let (stage, (view, come)) = (self.stage.get(), self.now(&look));
        let Some(base) = &self.base else { return };
        let (map, pose) = (self.map(view), base.edits.pose);
        let crop = self.tool == Tool::Crop;
        let frame = self.on_screen(self.frame(self.seen()), view);

        let mut place = self.on_screen(base.sight.area, view);
        let scale = window.scale_factor();
        if come == 1. && self.sight(scale) == base.sight {
            // On whole pixels of the screen, for which it was made.
            place = Bounds::new(window.pixel_snap_point(place.origin), size(px(base.sight.size.0 as f32 / scale), px(base.sight.size.1 as f32 / scale)));
        }
        let (image, fresh) = (base.image.clone(), self.mask());
        let fresh: Vec<_> = fresh.beyond(&base.mask).collect();
        // On its way from one view to another the photo is not cut off yet, but fades out beside the frame.
        let clip = if crop || come < 1. { stage } else { frame.intersect(&stage) };
        window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
            if let Err(error) = window.paint_image(place, place, Corners::default(), image, 0, false) {
                log::debug!("the photo: {error:#}");
            }
            if let Some((_, veil)) = &self.photo {
                for (cell, ink) in fresh {
                    let mut path = PathBuilder::fill();
                    path.add_polygon(&veil.corners(cell).map(|p| spot(map.to(p))), true);
                    let [r, g, b] = channels(ink).map(u32::from);
                    if let Ok(path) = path.build() {
                        window.paint_path(path, colour(r << 16 | g << 8 | b));
                    }
                }
            }
            let marks = self.history.now.marks.clone();
            let writing = self.typing.as_ref().and_then(|t| t.at);
            for (_, mark) in marks.iter().enumerate().filter(|(i, _)| Some(*i) != writing) {
                match &**mark {
                    Mark::Text(text) => self.paint_text(text, &map, pose, window, cx),
                    _ => self.paint_mark(mark, &map, window),
                }
            }
            if let Some(Drag::Draw { mark, .. }) = &self.drag
                && let Some((path, pen)) = path(mark, &map).zip(mark.pen())
            {
                window.paint_path(path, colour(pen.ink).opacity(if pen.soft { SOFT } else { 1. }));
            }
            self.paths.retain(|(mark, at, _)| *at == map && marks.iter().any(|m| Arc::ptr_eq(m, mark)));
            if crop || come < 1. {
                self.paint_beside(stage, &map, window);
            }
        });
        for old in self.prints.extract_if(.., |p| !std::mem::take(&mut p.used)) {
            cx.defer(move |cx| cx.drop_image(old.image, None));
        }

        if crop || come < 1. {
            let share = if crop { come } else { 1. - come };
            window.with_content_mask(Some(ContentMask { bounds: stage }), |window| self.paint_frame(frame, place, share, window));
        }
        if let Some(text) = self.chosen.and_then(|at| self.history.now.text(at)) {
            self.paint_choice(text, &map, pose, look.t.accent, window, cx);
        }
        self.paint_brush(window);
    }

    fn paint_mark(&mut self, mark: &Arc<Mark>, map: &Map, window: &mut Window) {
        let known = self.paths.iter().find(|(m, at, _)| Arc::ptr_eq(m, mark) && at == map).map(|(.., path)| path.clone());
        let Some((path, pen)) = known.or_else(|| {
            let path = path(mark, map)?;
            self.paths.push((mark.clone(), *map, path.clone()));
            Some(path)
        }).zip(mark.pen()) else { return };
        window.paint_path(path, colour(pen.ink).opacity(if pen.soft { SOFT } else { 1. }));
    }

    /// Text is turned into a picture of the size it has on the screen, which only takes long enough to notice when
    /// it needs a font of Windows for the first time (see [`super::typing`]).
    fn paint_text(&mut self, text: &Text, map: &Map, pose: Pose, window: &mut Window, cx: &mut Context<Self>) {
        let scale = window.scale_factor();
        let (along, down) = text.axes(pose);
        let part = text.size * scale / letters::SIZE;
        let (along, down) = (map.way(along), map.way(down));
        let turn = [along.0 * part, along.1 * part, down.0 * part, down.1 * part];
        let known = self.prints.iter().position(|p| p.turn == turn && p.ink == text.ink && p.words == text.words);
        let known = known.or_else(|| {
            let renderer = cx.svg_renderer();
            let block = letters::lay_out(&text.words, text.ink, &renderer);
            let (_, reach) = result::lay(&block, (turn[0], turn[1]), (turn[2], turn[3]), (0., 0.));
            let (w, h) = ((reach.0 * 2.).ceil().max(1.), (reach.1 * 2.).ceil().max(1.));
            let (drawing, _) = result::lay(&block, (turn[0], turn[1]), (turn[2], turn[3]), (w / 2., h / 2.));
            let svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}">{drawing}</svg>"#);
            let pixels = size(DevicePixels(w as i32), DevicePixels(h as i32));
            let image = renderer.parse_svg(svg.as_bytes()).and_then(|svg| renderer.render_parsed(&svg, SvgSize::ExactSize(pixels)));
            let image = image.inspect_err(|error| log::warn!("text on a photo: {error}")).ok()?;
            self.prints.push(Print { words: text.words.clone(), ink: text.ink, turn, size: size(px(w / scale), px(h / scale)), image, used: true });
            Some(self.prints.len() - 1)
        });
        let Some(print) = known.map(|i| &mut self.prints[i]) else { return };
        print.used = true;
        let corner = spot(map.to(text.middle)) - point(print.size.width / 2., print.size.height / 2.);
        let place = Bounds::new(window.pixel_snap_point(corner), print.size);
        if let Err(error) = window.paint_image(place, place, Corners::default(), print.image.clone(), 0, false) {
            log::debug!("text on a photo: {error:#}");
        }
    }

    /// The ground around the photo, over what was drawn beyond its edge. It leans with the photo, which nothing that
    /// only cuts off upright could do.
    fn paint_beside(&self, stage: Bounds<Pixels>, map: &Map, window: &mut Window) {
        let (w, h) = self.whole();
        let mut path = PathBuilder::fill();
        path.add_polygon(&[stage.origin, stage.top_right(), stage.bottom_right(), stage.bottom_left()], true);
        path.add_polygon(&[(0., 0.), (w, 0.), (w, h), (0., h)].map(|p| spot(map.to(p))), true);
        if let Ok(path) = path.build() {
            window.paint_path(path, gpui::black());
        }
    }

    /// The frame with its handles, a grid of thirds in it, and a shade over what will be cut off.
    fn paint_frame(&self, frame: Bounds<Pixels>, photo: Bounds<Pixels>, share: f32, window: &mut Window) {
        let shade = gpui::black().opacity(1. - 0.42 * share);
        let photo = photo.dilate(px(1.));
        for part in [
            Bounds::from_corners(photo.origin, point(photo.right(), frame.top())),
            Bounds::from_corners(point(photo.left(), frame.bottom()), photo.bottom_right()),
            Bounds::from_corners(point(photo.left(), frame.top()), frame.bottom_left()),
            Bounds::from_corners(frame.top_right(), point(photo.right(), frame.bottom())),
        ] {
            if part.size.width > px(0.) && part.size.height > px(0.) {
                window.paint_quad(fill(part, shade));
            }
        }
        let white = |opacity: f32| gpui::white().opacity(opacity * share);
        // On white paper a white line is only seen beside a dark one.
        let dark = gpui::black().opacity(0.22 * share);
        let pulling = matches!(self.drag, Some(Drag::Frame { .. } | Drag::Angle));
        let (w, h) = (frame.size.width, frame.size.height);
        for third in [1. / 3., 2. / 3.] {
            let line = white(if pulling { 0.7 } else { 0.36 });
            let (x, y) = (frame.left() + w * third, frame.top() + h * third);
            for (aside, ink) in [(px(1.), dark), (px(0.), line)] {
                window.paint_quad(fill(Bounds::new(point(x + aside, frame.top()), size(px(1.), h)), ink));
                window.paint_quad(fill(Bounds::new(point(frame.left(), y + aside), size(w, px(1.))), ink));
            }
        }
        window.paint_quad(outline(frame.dilate(px(2.)), dark, gpui::BorderStyle::Solid));
        window.paint_quad(outline(frame.dilate(px(1.)), white(0.9), gpui::BorderStyle::Solid));
        // Corners around the frame, and a bar in the middle of each side that is long enough for it.
        let (thick, long) = (px(4.), px(20.).min(w / 3.).min(h / 3.));
        let out = frame.dilate(thick);
        for (x, y) in [(0., 0.), (1., 0.), (0., 1.), (1., 1.)] {
            let at = |long: gpui::Size<Pixels>| Bounds::new(point(out.left() + (out.size.width - long.width) * x, out.top() + (out.size.height - long.height) * y), long);
            window.paint_quad(fill(at(size(long, thick)), white(1.)).corner_radii(px(1.)));
            window.paint_quad(fill(at(size(thick, long)), white(1.)).corner_radii(px(1.)));
        }
        for x in [out.left(), out.right() - thick].into_iter().filter(|_| h > px(110.)) {
            window.paint_quad(fill(Bounds::new(point(x, frame.center().y - long / 2.), size(thick, long)), white(1.)).corner_radii(px(1.)));
        }
        for y in [out.top(), out.bottom() - thick].into_iter().filter(|_| w > px(110.)) {
            window.paint_quad(fill(Bounds::new(point(frame.center().x - long / 2., y), size(long, thick)), white(1.)).corner_radii(px(1.)));
        }
    }

    /// The corners of the box around a text on the screen, from the upper left one on.
    fn around(&self, text: &Text, map: &Map, pose: Pose, cx: &App) -> [P; 4] {
        let (w, h) = letters::measure(&text.words, &cx.svg_renderer());
        let (along, down) = text.axes(pose);
        let (along, down) = (map.way(along), map.way(down));
        let scale = map.scale();
        // The directions are as long as a pixel of the photo is on the screen.
        let (x, y) = (w * text.size / 2. + AROUND / scale, h * text.size / 2. + AROUND / scale);
        let c = map.to(text.middle);
        [(-x, -y), (x, -y), (x, y), (-x, y)].map(|(x, y)| (c.0 + along.0 * x + down.0 * y, c.1 + along.1 * x + down.1 * y))
    }

    fn paint_choice(&self, text: &Text, map: &Map, pose: Pose, accent: Hsla, window: &mut Window, cx: &mut Context<Self>) {
        let corners = self.around(text, map, pose, cx);
        for (width, ink) in [(3., gpui::black().opacity(0.35)), (1.5, gpui::white())] {
            let mut path = PathBuilder::stroke(px(width));
            path.add_polygon(&corners.map(spot), true);
            if let Ok(path) = path.build() {
                window.paint_path(path, ink);
            }
        }
        let handle = Bounds::centered_at(spot(corners[2]), size(px(14.), px(14.)));
        window.paint_quad(fill(handle, gpui::white()).corner_radii(px(7.)).border_widths(px(3.)).border_color(accent));
    }

    /// How wide the pen is, around the pointer.
    fn paint_brush(&self, window: &mut Window) {
        let Some(at) = self.pointer.filter(|_| matches!(self.tool, Tool::Pen | Tool::Marker | Tool::Hide) && self.arrived && !self.saving) else { return };
        let wide = px(self.tool.widths()[self.choice().width].max(5.));
        for (wide, ink) in [(wide + px(2.), gpui::black().opacity(0.45)), (wide, gpui::white().opacity(0.9))] {
            let ring = Bounds::centered_at(spot(at), size(wide, wide));
            window.paint_quad(outline(ring, ink, gpui::BorderStyle::Solid).corner_radii(wide / 2.));
        }
    }

    // ---- the pointer -------------------------------------------------------------------------------

    /// Once something is being drawn or pulled, the pointer may leave the stage without letting go of it.
    fn listen(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.drag.is_none() {
            return;
        }
        let (moved, released) = (cx.entity(), cx.entity());
        window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
            if phase.bubble() {
                moved.update(cx, |this, cx| if e.pressed_button.is_some() { this.moved(e, cx) } else { this.release(cx) })
            }
        });
        window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
            if phase.bubble() {
                released.update(cx, |this, cx| this.release(cx))
            }
        });
    }

    /// Which part of the frame is at a spot of the window, if any.
    pub(super) fn grip(&self, at: P, cx: &App) -> Option<Grip> {
        let frame = self.on_screen(self.frame(self.seen()), self.now(cx.look()).0);
        let (l, t, r, b) = (f32::from(frame.left()), f32::from(frame.top()), f32::from(frame.right()), f32::from(frame.bottom()));
        // A small frame keeps a middle to move it by.
        let near = |a: f32, b: f32, reach: f32, long: f32| (a - b).abs() <= reach.min(if a > b { long / 3. } else { reach });
        let side = |at: f32, low: f32, high: f32, reach: f32| match () {
            _ if near(at, low, reach, high - low) => -1,
            _ if near(-at, -high, reach, high - low) => 1,
            _ => 0,
        };
        let (x, y) = (side(at.0, l, r, CORNER), side(at.1, t, b, CORNER));
        if x != 0 && y != 0 {
            return Some((x, y));
        }
        let (x, y) = (side(at.0, l, r, SIDE), side(at.1, t, b, SIDE));
        let inside = (l - SIDE..=r + SIDE).contains(&at.0) && (t - SIDE..=b + SIDE).contains(&at.1);
        inside.then_some((x, y))
    }

    /// The text at a spot of the window, the uppermost first.
    fn text_at(&self, at: P, cx: &App) -> Option<usize> {
        let map = self.here(cx)?;
        let pose = self.seen().pose;
        let hit = |text: &Text| {
            let (w, h) = letters::measure(&text.words, &cx.svg_renderer());
            let (x, y) = text.inside(map.from(at), pose);
            let edge = AROUND / map.scale();
            x.abs() <= w * text.size / 2. + edge && y.abs() <= h * text.size / 2. + edge
        };
        (0..self.history.now.marks.len()).rev().find(|i| self.history.now.text(*i).is_some_and(hit))
    }
    fn is_on_handle(&self, at: P, cx: &App) -> bool {
        let Some((text, map)) = self.chosen.and_then(|i| self.history.now.text(i)).zip(self.here(cx)) else { return false };
        far(self.around(text, &map, self.seen().pose, cx)[2], at) <= 13.
    }
    pub(super) fn text_cursor(&self, at: P, cx: &App) -> CursorStyle {
        match self.drag {
            Some(Drag::Move { .. }) => CursorStyle::ClosedHand,
            Some(Drag::Scale { .. }) => CursorStyle::ResizeUpLeftDownRight,
            _ if self.is_on_handle(at, cx) => CursorStyle::ResizeUpLeftDownRight,
            _ if self.text_at(at, cx).is_some() => CursorStyle::OpenHand,
            _ => CursorStyle::IBeam,
        }
    }

    pub(super) fn press(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let at = (e.position.x.into(), e.position.y.into());
        // Where the keyboard goes is decided here: a click may begin a text.
        window.prevent_default();
        let Some(map) = self.here(cx) else { return };
        if self.typing.is_none() {
            self.focus.focus(window, cx);
        }
        let p = map.from(at);
        let pen = self.pen(map.scale());
        let draw = |mark| Some(Drag::Draw { from: at, last: at, mark });
        self.history.settle();
        self.drag = match self.tool {
            Tool::Crop => self.grip(at, cx).map(|grip| {
                let frame = self.on_screen(self.frame(self.seen()), self.now(cx.look()).0);
                let held = |grip: i8, low: Pixels, high: Pixels| f32::from(if grip == 1 { high } else { low });
                Drag::Frame { grip, off: (at.0 - held(grip.0, frame.left(), frame.right()), at.1 - held(grip.1, frame.top(), frame.bottom())) }
            }),
            Tool::Pen | Tool::Marker => draw(Mark::Line { points: vec![p], pen }),
            Tool::Arrow => draw(Mark::Arrow { from: p, to: p, pen }),
            Tool::Box => draw(Mark::Box { corners: [p; 4], pen }),
            Tool::Hide => self.photo.as_ref().and_then(|(_, veil)| draw(Mark::Hidden(veil.touched(p, p, pen.width / 2.)))),
            Tool::Text => self.press_text(at, p, e.click_count, window, cx),
        };
        cx.notify();
    }

    /// Another button than the left one takes hold of the photo itself, when there is more of it than can be seen.
    pub(super) fn hold(&mut self, e: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.near > 1. && self.drag.is_none() && self.here(cx).is_some() {
            self.drag = Some(Drag::Pan { last: (e.position.x.into(), e.position.y.into()) });
            cx.notify();
        }
    }

    fn press_text(&mut self, at: P, p: P, clicks: usize, window: &mut Window, cx: &mut Context<Self>) -> Option<Drag> {
        // A click beside a text that is being written only ends that.
        if self.finish_typing(window, cx) {
            self.chosen = self.text_at(at, cx);
            return None;
        }
        if let Some(i) = self.chosen.filter(|_| self.is_on_handle(at, cx)) {
            let (text, map) = self.history.now.text(i).zip(self.here(cx))?;
            return Some(Drag::Scale { at: i, part: text.size / far(map.to(text.middle), at).max(1.) });
        }
        let Some(i) = self.text_at(at, cx) else {
            if self.chosen.take().is_none() {
                self.write(None, at, window, cx);
            }
            return None;
        };
        if clicks > 1 {
            self.write(Some(i), at, window, cx);
            return None;
        }
        self.chosen = Some(i);
        let middle = self.history.now.text(i)?.middle;
        Some(Drag::Move { at: i, off: (middle.0 - p.0, middle.1 - p.1) })
    }

    fn moved(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        let at = (e.position.x.into(), e.position.y.into());
        let Some(map) = self.here(cx) else { return };
        let (p, shift, scale) = (map.from(at), e.modifiers.shift, map.scale());
        match &mut self.drag {
            None => return,
            Some(Drag::Draw { from, last, mark }) => {
                match mark {
                    Mark::Line { points, .. } if shift => {
                        points.truncate(1);
                        points.push(map.from(straight(*from, at)));
                    }
                    // Closer together the points only tremble.
                    Mark::Line { .. } if far(*last, at) < 2. => return,
                    Mark::Line { points, .. } => points.push(p),
                    Mark::Arrow { to, .. } => *to = if shift { map.from(straight(*from, at)) } else { p },
                    Mark::Box { corners, .. } => {
                        let (a, b) = (*from, if shift { square(*from, at) } else { at });
                        *corners = [a, (b.0, a.1), b, (a.0, b.1)].map(|q| map.from(q));
                    }
                    Mark::Hidden(cells) => {
                        if let Some((_, veil)) = &self.photo {
                            let wide = self.tool.widths()[self.choices[self.tool as usize].width] / scale;
                            cells.extend(veil.touched(map.from(*last), p, wide / 2.));
                            cells.sort_unstable();
                            cells.dedup();
                        }
                    }
                    Mark::Text(_) => {}
                }
                *last = at;
            }
            Some(Drag::Frame { grip, off }) => {
                let (grip, off) = (*grip, *off);
                // As seen, from the middle of the photo.
                let (view, c) = (self.now(cx.look()).0, self.stage.get().center());
                let to = ((at.0 - off.0 - f32::from(c.x) - view.middle.0) / scale, (at.1 - off.1 - f32::from(c.y) - view.middle.1) / scale);
                let (whole, pose, ratio) = (self.whole(), self.history.now.pose, self.history.now.proportion(self.whole()));
                self.history.change(Some(Run::Drag), |e| {
                    let frame = e.frame_in(whole, pose);
                    let sides = frame.sides(whole, pose);
                    e.frame = Some(match grip {
                        (0, 0) => frame.moved((to.0 - sides[0], to.1 - sides[1]), whole, pose),
                        _ => frame.pulled(grip, to, ratio, least(scale), whole, pose),
                    });
                });
            }
            Some(Drag::Move { at: i, off }) => {
                let (i, to) = (*i, (p.0 + off.0, p.1 + off.1));
                self.history.change(Some(Run::Drag), |e| e.retouch(i, |t| t.middle = to));
            }
            Some(Drag::Scale { at: i, part }) => {
                let (i, part) = (*i, *part);
                let middle = self.history.now.text(i).map(|t| map.to(t.middle));
                if let Some(middle) = middle {
                    self.scale_text(i, |_| part * far(middle, at), Run::Drag, cx);
                }
            }
            Some(Drag::Angle) => self.lean_to(at.0, cx),
            Some(Drag::Pan { last }) => {
                let by = (at.0 - last.0, at.1 - last.1);
                *last = at;
                let middle = self.view(self.seen()).middle;
                self.put((middle.0 + by.0, middle.1 + by.1), cx);
            }
        }
        cx.notify();
    }

    fn release(&mut self, cx: &mut Context<Self>) {
        self.history.settle();
        if let Some(Drag::Draw { from, last, mark }) = self.drag.take() {
            let is_something = match &mark {
                Mark::Arrow { .. } | Mark::Box { .. } => far(from, last) > CLICK,
                Mark::Hidden(cells) => !cells.is_empty(),
                _ => true,
            };
            if is_something {
                self.history.change(None, |e| e.marks.push(Arc::new(mark)));
            }
        }
        cx.notify();
    }
}
