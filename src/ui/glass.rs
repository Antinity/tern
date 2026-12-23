//! Glass over the conversation, frosted or liquid.
//!
//! The toolkit cannot read back what it has drawn, so what lies behind the glass is drawn a second time: very
//! small, as plain shapes, then blurred and, for liquid glass, bent at the rim as a thick lens would. That
//! picture, tinted with the surface's own colour so that text on it stays readable, is then stretched to size.

use std::cell::RefCell;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    App, Bounds, BoxShadow, Corners, DevicePixels, Div, Hsla, ParentElement, Pixels, RenderImage, Rgba, Styled, SvgSize, Window, canvas, div,
    point, px, size,
};

use crate::theme::{Look, Material, Wallpaper};

type Colour = [f32; 3];

/// Something behind the glass: a bubble, with the colours of its top and its bottom.
#[derive(Clone, Copy, Debug)]
pub struct Shape {
    pub bounds: Bounds<Pixels>,
    pub radius: f32,
    pub top: Hsla,
    pub bottom: Hsla,
}

/// What was drawn below the glass in this frame, and the pictures made of it.
#[derive(Default)]
pub struct Behind {
    shapes: Vec<Shape>,
    panes: Vec<Pane>,
}
pub type Below = Rc<RefCell<Behind>>;

impl Behind {
    /// A new frame begins.
    pub fn clear(&mut self) {
        self.shapes.clear();
    }
    pub fn add(&mut self, shape: Shape) {
        self.shapes.push(shape);
    }
    /// Gives the pictures back.
    pub fn drain(&mut self) -> Vec<Arc<RenderImage>> {
        self.panes.drain(..).flat_map(|p| [p.back, p.rim]).flatten().map(|(_, image)| image).collect()
    }
}

/// The pictures of one piece of glass, each with what it was made for.
#[derive(Default)]
struct Pane {
    id: &'static str,
    back: Option<(u64, Arc<RenderImage>)>,
    rim: Option<(u64, Arc<RenderImage>)>,
}

/// The average colours of the upper and the lower half of a small JPEG or PNG.
pub fn tone(picture: &[u8]) -> Option<(Hsla, Hsla)> {
    let small = image::load_from_memory(picture).ok()?.thumbnail(16, 16).to_rgb8();
    let (rows, width) = (small.height(), small.width());
    let half = |from: u32, to: u32| {
        let mut sum = [0u32; 3];
        let to = to.max(from + 1).min(rows);
        for y in from..to {
            for x in 0..width {
                let p = small.get_pixel(x, y).0;
                (0..3).for_each(|k| sum[k] += p[k] as u32);
            }
        }
        let n = ((to - from) * width).max(1) as f32 * 255.;
        Hsla::from(Rgba { r: sum[0] as f32 / n, g: sum[1] as f32 / n, b: sum[2] as f32 / n, a: 1. })
    };
    Some((half(0, rows / 2), half(rows / 2, rows)))
}

/// How a kind of glass treats what is behind it.
struct Kind {
    /// One pixel of the small picture, in pixels of the interface.
    cell: f32,
    blur: f32,
    /// How wide the bent rim is.
    bend: f32,
    /// How much of the surface's own colour lies on it, on a light and on a dark ground.
    tint: (f32, f32),
    colour: f32,
}

fn kind(material: Material) -> Option<Kind> {
    match material {
        Material::Solid => None,
        Material::Frosted => Some(Kind { cell: 4., blur: 13., bend: 0., tint: (0.62, 0.6), colour: 1.5 }),
        Material::Liquid => Some(Kind { cell: 3., blur: 4., bend: 15., tint: (0.3, 0.34), colour: 1.35 }),
    }
}

/// The surface of something that floats over the conversation. It fills its parent, which is positioned and
/// has no ground of its own. `id` tells the pieces of glass on one screen apart.
pub fn surface(id: &'static str, radius: f32, look: &Look, below: &Below) -> Div {
    let base = div().absolute().inset_0();
    let (t, material) = (&look.t, look.a.material);
    let Some(kind) = kind(material) else {
        return base.rounded(px(radius)).bg(t.popover).border_1().border_color(t.line).shadow_sm();
    };
    let (below, ground, dark) = (below.clone(), Ground::of(look), look.dark);
    let coat = Coat { colour: rgb(t.popover), share: if dark { kind.tint.1 } else { kind.tint.0 }, dark };
    base.child(
        canvas(
            |_, _, _| {},
            move |b, _, window, cx| {
                let round = px(radius).min(b.size.height / 2.);
                let shadow = |drop: f32, blur: f32, ink: f32| BoxShadow {
                    color: gpui::black().opacity(ink),
                    offset: point(px(0.), px(drop)),
                    blur_radius: px(blur),
                    spread_radius: px(0.),
                    inset: false,
                };
                window.paint_drop_shadows(b, Corners::all(round), &[shadow(3., 14., if dark { 0.3 } else { 0.1 }), shadow(1., 2., 0.08)]);
                let mut below = below.borrow_mut();
                let Behind { shapes, panes } = &mut *below;
                let at = panes.iter().position(|p| p.id == id).unwrap_or_else(|| {
                    panes.push(Pane { id, ..Default::default() });
                    panes.len() - 1
                });
                let pane = &mut panes[at];
                back(pane, b, f32::from(round), &kind, &coat, shapes, &ground, window, cx);
                if material == Material::Liquid {
                    rim(pane, b, f32::from(round), dark, window, cx);
                } else {
                    let line = gpui::white().opacity(if dark { 0.13 } else { 0.6 });
                    window.paint_quad(gpui::fill(b, gpui::transparent_black()).corner_radii(round).border_widths(px(1.)).border_color(line));
                }
            },
        )
        .size_full(),
    )
}

/// The colours of the wallpaper from its top to its bottom. Its drawing is too fine to survive the blur.
struct Ground(Colour, Colour);

impl Ground {
    fn of(look: &Look) -> Self {
        let to = if look.a.wallpaper == Wallpaper::Gradient { look.t.chat_to } else { look.t.chat };
        Self(rgb(look.t.chat), rgb(to))
    }
    fn at(&self, share: f32) -> Colour {
        mix(self.0, self.1, share.clamp(0., 1.))
    }
}

/// The colour of the surface, as it lies on the glass.
struct Coat {
    colour: Colour,
    share: f32,
    dark: bool,
}

impl Coat {
    /// Text stands on the glass, so what is behind it may not come close to the colour of text.
    fn over(&self, behind: Colour) -> Colour {
        let c = mix(behind, self.colour, self.share);
        let (is, own) = (grey(c), grey(self.colour));
        let (over, room) = if self.dark { (is - 0.36, is - own) } else { (0.72 - is, own - is) };
        if over <= 0. || room <= 0. { c } else { mix(c, self.colour, (over / room).min(1.)) }
    }
}

/// How light a colour looks.
fn grey(c: Colour) -> f32 {
    0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2]
}

fn rgb(c: Hsla) -> Colour {
    let c = Rgba::from(c);
    [c.r, c.g, c.b]
}
fn mix(a: Colour, b: Colour, p: f32) -> Colour {
    [a[0] + (b[0] - a[0]) * p, a[1] + (b[1] - a[1]) * p, a[2] + (b[2] - a[2]) * p]
}

/// How far a point is outside a rounded rectangle around the origin, negative inside, and which way out is.
fn outside(x: f32, y: f32, w: f32, h: f32, r: f32) -> (f32, f32, f32) {
    let (qx, qy) = (x.abs() - (w / 2. - r), y.abs() - (h / 2. - r));
    let (ox, oy) = (qx.max(0.), qy.max(0.));
    let far = (ox * ox + oy * oy).sqrt();
    let d = far + qx.max(qy).min(0.) - r;
    let (nx, ny) = if far > 0. {
        (ox / far, oy / far)
    } else if qx > qy {
        (1., 0.)
    } else {
        (0., 1.)
    };
    (d, nx * x.signum(), ny * y.signum())
}

/// A shape in the picture's own measure: its middle, size and corner, and its two colours.
struct Spot {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    top: Colour,
    bottom: Colour,
}

/// Draws the small picture: `w` by `h` of the interface with `pad` around it, in cells of `kind.cell`.
/// Four bytes for each cell: blue, green, red, opaque. It is made anew for every frame of scrolling, so what is
/// the same for a whole row is worked out once.
#[allow(clippy::too_many_arguments)]
fn compose(w: f32, h: f32, r: f32, pad: f32, kind: &Kind, coat: &Coat, spots: &[Spot], ground: impl Fn(f32) -> Colour) -> (u32, u32, Vec<u8>) {
    let (columns, rows) = (((w + 2. * pad) / kind.cell).ceil() as usize, ((h + 2. * pad) / kind.cell).ceil() as usize);
    let place = |i: usize| (i as f32 + 0.5) * kind.cell - pad;
    let mut cells: Vec<Colour> = Vec::with_capacity(columns * rows);
    for j in 0..rows {
        cells.resize(cells.len() + columns, ground(place(j)));
    }
    for s in spots {
        // Only where the shape is, with a cell around it for its soft edge.
        let range = |middle: f32, size: f32, count: usize| {
            let at = |v: f32| ((v + pad) / kind.cell).clamp(0., count as f32) as usize;
            at(middle - size / 2. - kind.cell)..(at(middle + size / 2. + kind.cell) + 1).min(count)
        };
        let across = range(s.x, s.w, columns);
        for j in range(s.y, s.h, rows) {
            let y = place(j) - s.y;
            let colour = mix(s.top, s.bottom, (y / s.h + 0.5).clamp(0., 1.));
            // Between its corners only the height counts.
            let straight = (0.5 - (y.abs() - s.h / 2.) / kind.cell).clamp(0., 1.);
            for (i, cell) in across.clone().zip(&mut cells[j * columns..][across.clone()]) {
                let x = place(i) - s.x;
                let cover = if x.abs() < s.w / 2. - s.r - kind.cell { straight } else { (0.5 - outside(x, y, s.w, s.h, s.r).0 / kind.cell).clamp(0., 1.) };
                *cell = if cover < 1. { mix(*cell, colour, cover) } else { colour };
            }
        }
    }
    // Three plain averages in a row come close to a true Gaussian blur.
    let reach = ((kind.blur / kind.cell) * 0.95).round().max(1.) as usize;
    let mut other = cells.clone();
    for _ in 0..3 {
        average_along(&cells, &mut other, columns, reach);
        average_down(&other, &mut cells, columns, reach);
    }
    // Between two cells above each other, and beside each other as well.
    let step = |v: f32, count: usize| {
        let v = ((v + pad) / kind.cell - 0.5).clamp(0., count as f32 - 1.);
        (v as usize, (v as usize + 1).min(count - 1), v.fract())
    };
    // Towards its rim a thick piece of glass shows more and more of what is beside it.
    let pull = |d: f32| {
        let near = (1. + d / kind.bend).clamp(0., 1.);
        near * near * kind.bend * 1.1
    };
    let mut out = Vec::with_capacity(columns * rows * 4);
    for j in 0..rows {
        let y = place(j);
        let from_middle = y - h / 2.;
        // Between the corners the rim is above and below, and every cell of a row is moved alike.
        let moved = if kind.bend > 0. { y + pull(from_middle.abs() - h / 2.) * from_middle.signum() } else { y };
        let (j0, j1, q) = step(moved, rows);
        let (above, below) = (&cells[j0 * columns..][..columns], &cells[j1 * columns..][..columns]);
        for i in 0..columns {
            let x = place(i) - w / 2.;
            let c = if kind.bend <= 0. || x.abs() < w / 2. - r.max(kind.bend) {
                mix(above[i], below[i], q)
            } else {
                let (d, nx, ny) = outside(x, from_middle, w, h, r);
                let far = pull(d);
                let ((i0, i1, p), (j0, j1, q)) = (step(x + w / 2. + nx * far, columns), step(y + ny * far, rows));
                mix(mix(cells[j0 * columns + i0], cells[j0 * columns + i1], p), mix(cells[j1 * columns + i0], cells[j1 * columns + i1], p), q)
            };
            let plain = grey(c);
            let [r, g, b] = coat.over(c.map(|v| (plain + (v - plain) * kind.colour).clamp(0., 1.))).map(|v| (v * 255. + 0.5) as u8);
            out.extend_from_slice(&[b, g, r, 255]);
        }
    }
    (columns as u32, rows as u32, out)
}

/// Every cell becomes the average of itself and `reach` neighbours on both sides. The edge goes on outside.
fn average_along(from: &[Colour], to: &mut [Colour], columns: usize, reach: usize) {
    let share = 1. / (2 * reach + 1) as f32;
    for (from, to) in from.chunks_exact(columns).zip(to.chunks_exact_mut(columns)) {
        let last = columns - 1;
        let mut sum = from[0].map(|v| v * reach as f32);
        (0..=reach).for_each(|i| add(&mut sum, &from[i.min(last)], 1.));
        for i in 0..columns {
            to[i] = [sum[0] * share, sum[1] * share, sum[2] * share];
            add(&mut sum, &from[(i + reach + 1).min(last)], 1.);
            add(&mut sum, &from[i.saturating_sub(reach)], -1.);
        }
    }
}
/// The same from row to row, all columns at once, which goes through the memory in its own order.
fn average_down(from: &[Colour], to: &mut [Colour], columns: usize, reach: usize) {
    let share = 1. / (2 * reach + 1) as f32;
    let last = from.len() / columns - 1;
    let row = |j: usize| &from[j.min(last) * columns..][..columns];
    let mut sums: Vec<Colour> = row(0).iter().map(|c| c.map(|v| v * reach as f32)).collect();
    (0..=reach).for_each(|j| sums.iter_mut().zip(row(j)).for_each(|(s, c)| add(s, c, 1.)));
    for (j, to) in to.chunks_exact_mut(columns).enumerate() {
        let (new, gone) = (row(j + reach + 1), row(j.saturating_sub(reach)));
        for (((to, sum), new), gone) in to.iter_mut().zip(&mut sums).zip(new).zip(gone) {
            *to = [sum[0] * share, sum[1] * share, sum[2] * share];
            *sum = [sum[0] + new[0] - gone[0], sum[1] + new[1] - gone[1], sum[2] + new[2] - gone[2]];
        }
    }
}
fn add(sum: &mut Colour, c: &Colour, times: f32) {
    *sum = [sum[0] + c[0] * times, sum[1] + c[1] * times, sum[2] + c[2] * times];
}

/// Paints what is behind the glass, made anew only when it has changed.
#[allow(clippy::too_many_arguments)]
fn back(pane: &mut Pane, b: Bounds<Pixels>, r: f32, kind: &Kind, coat: &Coat, shapes: &[Shape], ground: &Ground, window: &mut Window, cx: &mut App) {
    let pad = (kind.blur * 2.4 + kind.bend).max(kind.cell);
    let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
    let view = f32::from(window.viewport_size().height).max(1.);
    let area = b.dilate(px(pad));
    let spots: Vec<Spot> = shapes
        .iter()
        .filter(|s| !s.bounds.is_empty() && s.bounds.intersects(&area))
        .map(|s| {
            let (middle, size) = (s.bounds.center() - b.origin, s.bounds.size);
            let (w, h) = (f32::from(size.width), f32::from(size.height));
            Spot { x: middle.x.into(), y: middle.y.into(), w, h, r: s.radius.min(w / 2.).min(h / 2.), top: rgb(s.top), bottom: rgb(s.bottom) }
        })
        .collect();
    let mut hash = DefaultHasher::new();
    let mut note = |v: f32| ((v * 4.).round() as i32).hash(&mut hash);
    [w, h, r, f32::from(b.top()), view, kind.cell, coat.share * 100.].into_iter().for_each(&mut note);
    let colours = [ground.0, ground.1, coat.colour];
    colours.iter().flatten().for_each(|v| note(v * 255.));
    for s in &spots {
        [s.x, s.y, s.w, s.h, s.r].into_iter().for_each(&mut note);
        s.top.iter().chain(&s.bottom).for_each(|v| note(v * 255.));
    }
    let key = hash.finish();
    if pane.back.as_ref().is_none_or(|(k, _)| *k != key) {
        let top = f32::from(b.top());
        let (columns, rows, bytes) = compose(w, h, r, pad, kind, coat, &spots, |y| ground.at((top + y) / view));
        let Some(image) = crate::video::render_image(columns, rows, bytes) else { return };
        if let Some((_, old)) = pane.back.replace((key, image)) {
            cx.defer(move |cx| cx.drop_image(old, None));
        }
    }
    let Some((_, image)) = &pane.back else { return };
    let cells = image.size(0);
    let whole = size(px(cells.width.0 as f32 * kind.cell), px(cells.height.0 as f32 * kind.cell));
    let place = Bounds::new(b.origin - point(px(pad), px(pad)), whole);
    if let Err(error) = window.paint_image(b, place, Corners::all(px(r)), image.clone(), 0, false) {
        log::debug!("glass: {error:#}");
    }
}

/// The light in the rim of liquid glass: bright where it falls in and where it leaves, and a soft glow inside.
fn light(w: f32, h: f32, r: f32, dark: bool) -> String {
    let (edge, glow, shade) = if dark { (0.55, 0.16, 0.25) } else { (1., 0.75, 0.10) };
    let (iw, ih, ir) = (w - 1.1, h - 1.1, (r - 0.55).max(0.));
    // The light comes from the upper left, whatever the shape of the glass.
    let (x2, y2) = (w.min(h * 6.), h);
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}"><defs>
<linearGradient id="e" gradientUnits="userSpaceOnUse" x1="0" y1="0" x2="{x2}" y2="{y2}" spreadMethod="reflect"><stop offset="0" stop-color="#fff" stop-opacity="{edge}"/><stop offset=".38" stop-color="#fff" stop-opacity="{e1}"/><stop offset=".62" stop-color="#fff" stop-opacity="{e1}"/><stop offset="1" stop-color="#fff" stop-opacity="{e2}"/></linearGradient>
<linearGradient id="s" x1="0" y1="0" x2="0" y2="1"><stop offset=".55" stop-color="#000" stop-opacity="0"/><stop offset="1" stop-color="#000" stop-opacity="{shade}"/></linearGradient>
<filter id="b" x="-10%" y="-50%" width="120%" height="200%"><feGaussianBlur stdDeviation="2.4"/></filter>
<clipPath id="c"><rect width="{w}" height="{h}" rx="{r}"/></clipPath></defs>
<g clip-path="url(#c)"><rect width="{w}" height="{h}" fill="url(#s)"/><rect x="1" y="1" width="{gw}" height="{gh}" rx="{r}" fill="none" stroke="#fff" stroke-opacity="{glow}" stroke-width="4" filter="url(#b)"/></g>
<rect x=".55" y=".55" width="{iw}" height="{ih}" rx="{ir}" fill="none" stroke="url(#e)" stroke-width="1.1"/></svg>"##,
        e1 = edge * 0.28,
        e2 = edge * 0.8,
        gw = w - 2.,
        gh = h - 2.,
    )
}

fn rim(pane: &mut Pane, b: Bounds<Pixels>, r: f32, dark: bool, window: &mut Window, cx: &mut App) {
    let scale = window.scale_factor();
    let (w, h) = ((f32::from(b.size.width) * scale).round(), (f32::from(b.size.height) * scale).round());
    let mut hash = DefaultHasher::new();
    (w as i32, h as i32, (r * scale) as i32, dark).hash(&mut hash);
    let key = hash.finish();
    if pane.rim.as_ref().is_none_or(|(k, _)| *k != key) {
        let renderer = cx.svg_renderer();
        let drawing = light(w / scale, h / scale, r, dark);
        let whole = size(DevicePixels(w as i32), DevicePixels(h as i32));
        let made = renderer.parse_svg(drawing.as_bytes()).and_then(|svg| renderer.render_parsed(&svg, SvgSize::ExactSize(whole)));
        match made {
            Ok(image) => {
                if let Some((_, old)) = pane.rim.replace((key, image)) {
                    cx.defer(move |cx| cx.drop_image(old, None));
                }
            }
            Err(error) => return log::debug!("the light in the glass: {error}"),
        }
    }
    if let Some((_, image)) = &pane.rim
        && let Err(error) = window.paint_image(b, b, Corners::default(), image.clone(), 0, false)
    {
        log::debug!("glass: {error:#}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHITE: Colour = [1.; 3];
    const BLUE: Colour = [0., 0.4, 1.];
    const CLEAR: Coat = Coat { colour: WHITE, share: 0., dark: false };

    fn pixel(image: &(u32, u32, Vec<u8>), i: usize, j: usize) -> [u8; 3] {
        let at = (j * image.0 as usize + i) * 4;
        [image.2[at + 2], image.2[at + 1], image.2[at]]
    }

    #[test]
    fn distance_and_direction_of_a_rounded_rectangle() {
        assert_eq!(outside(0., 0., 100., 40., 20.).0, -20.);
        assert_eq!(outside(60., 0., 100., 40., 20.), (10., 1., 0.));
        assert_eq!(outside(0., -25., 100., 40., 20.), (5., 0., -1.));
        // The corner itself is cut off by the rounding.
        assert!(outside(50., 20., 100., 40., 20.).0 > 8.);
    }

    #[test]
    fn nothing_behind_leaves_the_ground_as_it_is() {
        for material in [Material::Frosted, Material::Liquid] {
            let kind = kind(material).unwrap();
            let image = compose(300., 40., 20., 40., &kind, &CLEAR, &[], |_| WHITE);
            assert_eq!(image.2.len(), (image.0 * image.1 * 4) as usize);
            assert!(image.2.iter().all(|&v| v == 255));
        }
    }

    #[test]
    fn a_bubble_shines_through_softly() {
        let spot = Spot { x: 80., y: 0., w: 120., h: 60., r: 12., top: BLUE, bottom: BLUE };
        let kind = kind(Material::Frosted).unwrap();
        let image = compose(400., 40., 20., 32., &kind, &CLEAR, &[spot], |_| WHITE);
        let row = (32. / kind.cell) as usize + 1;
        let at = |x: f32| pixel(&image, ((x + 32.) / kind.cell) as usize, row);
        assert!(at(80.)[0] < 170 && at(80.)[2] == 255, "in the middle it is blue: {:?}", at(80.));
        assert_eq!(at(350.), [255; 3], "far away there is nothing of it");
        // No edge: red falls step by step.
        let reds: Vec<i32> = (0..14).map(|i| at(140. + i as f32 * 4.)[0] as i32).collect();
        assert!(reds.windows(2).all(|w| w[1] >= w[0] && w[1] - w[0] < 60), "{reds:?}");
    }

    #[test]
    fn the_rim_of_liquid_glass_shows_what_is_beside_it() {
        // A blue field that ends exactly where the glass begins.
        let spot = Spot { x: 200., y: -30., w: 400., h: 60., r: 0., top: BLUE, bottom: BLUE };
        let mut kind = kind(Material::Liquid).unwrap();
        kind.blur = 0.1;
        let row = (40. / kind.cell) as usize + 1;
        let middle = |k: &Kind| pixel(&compose(400., 40., 4., 40., k, &CLEAR, &[Spot { ..spot_like(&spot) }], |_| WHITE), 120, row);
        let bent = middle(&kind);
        kind.bend = 0.;
        let straight = middle(&kind);
        assert!(bent[0] < straight[0], "{bent:?} {straight:?}");
    }

    fn spot_like(s: &Spot) -> Spot {
        Spot { top: s.top, bottom: s.bottom, ..*s }
    }

    #[test]
    fn text_on_the_glass_stays_readable_whatever_is_behind() {
        for share in [0., 0.3, 0.6] {
            let light = Coat { colour: WHITE, share, dark: false };
            let dark = Coat { colour: [0.12, 0.13, 0.14], share, dark: true };
            for behind in [[0.; 3], [0.1, 0.05, 0.], BLUE, [1., 0.9, 0.2], WHITE] {
                assert!(grey(light.over(behind)) > 0.71, "{behind:?} under {share} of white");
                assert!(grey(dark.over(behind)) < 0.37, "{behind:?} under {share} of black");
            }
        }
        // What does no harm is left alone.
        assert_eq!(CLEAR.over([0.9, 0.95, 0.9]), [0.9, 0.95, 0.9]);
    }

    #[test]
    fn a_picture_has_the_colours_of_its_halves() {
        let picture = image::RgbImage::from_fn(40, 40, |_, y| image::Rgb(if y < 20 { [255, 0, 0] } else { [0, 0, 255] }));
        let mut bytes = std::io::Cursor::new(vec![]);
        picture.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        let (top, bottom) = tone(bytes.get_ref()).unwrap();
        assert!(rgb(top)[0] > 0.9 && rgb(top)[2] < 0.1 && rgb(bottom)[2] > 0.9 && rgb(bottom)[0] < 0.1);
        assert!(tone(b"no picture").is_none());
    }

    #[test]
    fn the_light_is_a_drawing_that_can_be_read() {
        for dark in [false, true] {
            let drawing = light(320., 40., 20., dark);
            assert!(drawing.starts_with("<svg") && drawing.ends_with("</svg>") && !drawing.contains("NaN"));
            assert_eq!(drawing.matches("<linearGradient").count(), 2);
        }
    }
}
