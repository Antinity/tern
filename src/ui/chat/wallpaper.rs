//! What is behind the messages: doodles, dots, lines, a gradient, a picture or nothing.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{
    AnyElement, App, Asset, Bounds, Corners, DevicePixels, Global, Hsla, IntoElement, ObjectFit, ParentElement, Pixels, RenderImage, Rgba,
    Styled, StyledImage, SvgSize, TransformationMatrix, Window, canvas, div, img, linear_color_stop, linear_gradient, point, px, size,
};

use crate::assets::Assets;
use crate::theme::{Look, Wallpaper};

/// A square drawing that repeats in both directions.
struct Tile {
    file: &'static str,
    /// How far apart the same thing comes again, and how many of these steps the drawing has.
    step: f32,
    steps: f32,
}

/// Drawn by scripts/doodles.py.
const DOODLES: Tile = Tile { file: "wallpaper/doodles.svg", step: 640., steps: 1. };
const DOTS: Tile = Tile { file: "wallpaper/dots.svg", step: 22., steps: 8. };
const GRID: Tile = Tile { file: "wallpaper/grid.svg", step: 28., steps: 8. };

impl Tile {
    /// The side in device pixels at `scale`. A step is always a whole number of them: the lines that
    /// leave one tile go on in the next, and every dot looks like its neighbour.
    fn side(&self, scale: f32) -> f32 {
        (self.step * scale).round().max(1.) * self.steps
    }
}

/// The background of a conversation. It fills its parent and stays where it is while messages move over it.
pub fn paper(look: &Look) -> AnyElement {
    let (t, a) = (&look.t, &look.a);
    let base = div().absolute().inset_0().size_full().overflow_hidden().bg(t.chat);
    let base = match (a.wallpaper, &a.wallpaper_image) {
        (Wallpaper::Gradient, _) => base.bg(linear_gradient(160., linear_color_stop(t.chat, 0.), linear_color_stop(t.chat_to, 1.))),
        (Wallpaper::Image, Some(path)) => {
            let strength = 0.25 + 0.75 * a.wallpaper_strength.clamp(0., 1.);
            base.child(img(PathBuf::from(path)).absolute().inset_0().size_full().object_fit(ObjectFit::Cover).opacity(strength))
        }
        _ => base,
    };
    base.children(pattern(look, 1.)).into_any_element()
}

/// Only the drawn part of the wallpaper, `zoom` times as large as in a conversation.
pub fn pattern(look: &Look, zoom: f32) -> Option<AnyElement> {
    // How much ink full strength is, on a light and on a dark ground.
    let (tile, light, dark) = match look.a.wallpaper {
        Wallpaper::Doodle | Wallpaper::Gradient => (&DOODLES, 0.24, 0.13),
        Wallpaper::Dots => (&DOTS, 0.32, 0.17),
        Wallpaper::Grid => (&GRID, 0.14, 0.075),
        Wallpaper::Plain | Wallpaper::Image => return None,
    };
    // Lines drawn smaller are thinner and need more ink to look the same.
    let ink = look.a.wallpaper_strength.clamp(0., 1.) * if look.dark { dark } else { light } / zoom;
    let colour = look.t.doodle;
    let drawing = canvas(|_, _, _| {}, move |b, _, window, cx| repeat(tile, b, zoom, colour, window, cx)).size_full();
    (ink > 0.).then(|| div().absolute().inset_0().size_full().opacity(ink.min(1.)).child(drawing).into_any_element())
}

/// Lays `tile` over `b`: a few sprites in every frame, however full the drawing is.
fn repeat(tile: &'static Tile, b: Bounds<Pixels>, zoom: f32, colour: Hsla, window: &mut Window, cx: &mut App) {
    let scale = window.scale_factor();
    let sheet = if std::ptr::eq(tile, &DOODLES) {
        let Some(sheet) = doodles(tile.side(scale) as i32, colour, window, cx) else { return };
        Some(sheet)
    } else {
        None
    };
    let side = tile.side(zoom * scale) / scale;
    let whole = |v: Pixels| (f32::from(v) * scale).floor() / scale;
    let (left, top) = (whole(b.left()), whole(b.top()));
    let count = |from: f32, to: Pixels| ((f32::from(to) - from) / side).ceil() as u32;
    for row in 0..count(top, b.bottom()) {
        for column in 0..count(left, b.right()) {
            let corner = point(px(left + column as f32 * side), px(top + row as f32 * side));
            let place = Bounds::new(corner, size(px(side), px(side)));
            let painted = match &sheet {
                Some(sheet) => window.paint_image(place, place, Corners::default(), sheet.clone(), 0, false),
                None => window.paint_svg(place, tile.file.into(), None, TransformationMatrix::unit(), colour, cx),
            };
            if let Err(error) = painted {
                log::debug!("wallpaper: {error:#}");
                return;
            }
        }
    }
}

/// The doodles as a picture in one colour. Turning hundreds of strokes into pixels takes longer than a frame,
/// so it is done once, away from the interface: a conversation opens at once and its paper follows.
enum Sheet {}

/// The side in device pixels, and the colour as 0xrrggbb.
type SheetKey = (i32, u32);

impl Asset for Sheet {
    type Source = SheetKey;
    type Output = Option<Arc<RenderImage>>;

    fn load((side, colour): SheetKey, cx: &mut App) -> impl Future<Output = Self::Output> + Send + 'static {
        let renderer = cx.svg_renderer();
        async move {
            let drawing = String::from_utf8_lossy(&Assets::get(DOODLES.file)?.data).replacen("#000", &format!("#{colour:06x}"), 1);
            let side = DevicePixels(side);
            let made = renderer.parse_svg(drawing.as_bytes()).and_then(|svg| renderer.render_parsed(&svg, SvgSize::ExactSize(size(side, side))));
            made.inspect_err(|error| log::warn!("wallpaper: {error}")).ok()
        }
    }
}

/// The sheets made last, the newest at the end. Others are given back: trying out sizes and palettes
/// should not fill the memory.
#[derive(Default)]
struct Kept(Vec<(SheetKey, Arc<RenderImage>)>);
impl Global for Kept {}
const KEEP: usize = 4;

/// The doodles for a tile of `side` device pixels. Until they are made the newest others stand in, so that
/// the paper does not blink when the zoom or the palette changes. The very first time there are none.
fn doodles(side: i32, colour: Hsla, window: &mut Window, cx: &mut App) -> Option<Arc<RenderImage>> {
    let key = (side, u32::from(Rgba::from(colour)) >> 8);
    let made = window.use_asset::<Sheet>(&key, cx).flatten();
    let kept = cx.try_global::<Kept>().map_or(&[][..], |k| &k.0);
    let Some(sheet) = made else { return kept.last().map(|(_, sheet)| sheet.clone()) };
    if !kept.iter().any(|(k, _)| *k == key) {
        let kept = &mut cx.default_global::<Kept>().0;
        kept.push((key, sheet.clone()));
        if kept.len() > KEEP {
            let (oldest, _) = kept.remove(0);
            cx.remove_asset::<Sheet>(&oldest);
        }
    }
    Some(sheet)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::SvgRenderer;

    #[test]
    fn steps_are_whole_pixels_at_every_size() {
        for tile in [&DOODLES, &DOTS, &GRID] {
            for display in [1., 1.25, 1.5, 1.75, 2.] {
                for zoom in [0.5, 0.7, 0.8, 0.9, 1., 1.1, 1.2, 1.3, 1.45, 1.6, 1.8, 2.] {
                    let step = tile.side(display * zoom) / tile.steps;
                    assert_eq!(step.fract(), 0.);
                    assert!((step - tile.step * display * zoom).abs() <= 0.5);
                }
            }
        }
    }

    /// The renderer only sees the file, so what this module believes about it has to be true.
    #[test]
    fn files_are_as_large_as_their_tiles() {
        for tile in [&DOODLES, &DOTS, &GRID] {
            let file = Assets::get(tile.file).expect(tile.file);
            let text = std::str::from_utf8(&file.data).unwrap();
            let side = tile.step * tile.steps;
            assert!(text.contains(&format!("viewBox=\"0 0 {side} {side}\"")), "{}", tile.file);
            assert!(text.contains("fill=\"none\" stroke=\"#000\""), "{} has to be made of strokes", tile.file);
        }
    }

    /// Going over the edge into the next tile changes the picture no more than going one pixel on inside it.
    #[test]
    fn doodles_go_on_across_the_edge() {
        let renderer = SvgRenderer::new(Arc::new(Assets));
        let drawing = renderer.parse_svg(&Assets::get(DOODLES.file).unwrap().data).unwrap();
        let side = DevicePixels(DOODLES.step as i32);
        let picture = renderer.render_parsed(&drawing, SvgSize::ExactSize(size(side, side))).unwrap();
        let (n, bytes) = (DOODLES.step as usize, picture.as_bytes(0).unwrap());
        let ink = |x: usize, y: usize| f32::from(bytes[(y % n * n + x % n) * 4 + 3]);
        let across = |x: usize| (0..n).map(|y| (ink(x, y) - ink(x + 1, y)).abs()).sum::<f32>();
        let down = |y: usize| (0..n).map(|x| (ink(x, y) - ink(x, y + 1)).abs()).sum::<f32>();
        let usual = (0..n - 1).map(|i| across(i) + down(i)).sum::<f32>() / (n - 1) as f32;
        assert!(usual > 0., "the drawing is empty");
        let edge = across(n - 1) + down(n - 1);
        assert!(edge < usual * 1.5, "{edge} at the edge, {usual} inside");
    }
}
