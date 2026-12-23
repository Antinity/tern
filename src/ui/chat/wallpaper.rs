//! What is behind the messages: doodles, dots, lines, a gradient, a picture or nothing.

use std::path::PathBuf;

use gpui::{
    AnyElement, App, Bounds, Hsla, IntoElement, ObjectFit, ParentElement, Pixels, Styled, StyledImage, TransformationMatrix, Window, canvas,
    div, img, linear_color_stop, linear_gradient, point, px, size,
};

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
const DOTS: Tile = Tile { file: "wallpaper/dots.svg", step: 22., steps: 4. };
const GRID: Tile = Tile { file: "wallpaper/grid.svg", step: 28., steps: 4. };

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
        Wallpaper::Dots => (&DOTS, 0.36, 0.2),
        Wallpaper::Grid => (&GRID, 0.16, 0.09),
        Wallpaper::Plain | Wallpaper::Image => return None,
    };
    // Smaller lines are thinner and need more ink to look the same.
    let ink = look.t.doodle.opacity((look.a.wallpaper_strength.clamp(0., 1.) * if look.dark { dark } else { light } / zoom).min(1.));
    (ink.a > 0.).then(|| canvas(|_, _, _| {}, move |b, _, window, cx| repeat(tile, b, zoom, ink, window, cx)).absolute().inset_0().size_full().into_any_element())
}

/// Lays `tile` over `b`. The renderer turns the file into a mask once for every size and keeps it, so
/// a frame costs a few sprites however full the drawing is.
fn repeat(tile: &Tile, b: Bounds<Pixels>, zoom: f32, ink: Hsla, window: &mut Window, cx: &mut App) {
    let scale = window.scale_factor();
    let side = tile.side(zoom * scale) / scale;
    let whole = |v: Pixels| (f32::from(v) * scale).floor() / scale;
    let (left, top) = (whole(b.left()), whole(b.top()));
    let count = |from: f32, to: Pixels| ((f32::from(to) - from) / side).ceil() as u32;
    for row in 0..count(top, b.bottom()) {
        for column in 0..count(left, b.right()) {
            let corner = point(px(left + column as f32 * side), px(top + row as f32 * side));
            let place = Bounds::new(corner, size(px(side), px(side)));
            if let Err(error) = window.paint_svg(place, tile.file.into(), None, TransformationMatrix::unit(), ink, cx) {
                log::debug!("wallpaper: {error:#}");
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::Assets;

    #[test]
    fn steps_are_whole_pixels_at_every_size() {
        for tile in [&DOODLES, &DOTS, &GRID] {
            for display in [1., 1.25, 1.5, 1.75, 2.] {
                for zoom in [0.7, 0.8, 0.9, 1., 1.1, 1.2, 1.3, 1.45, 1.6, 1.8, 2.] {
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
}
