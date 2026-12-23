//! The outline of a bubble with a tail, as one path: body, corners and tail are filled in one go, so
//! there is no seam between them and a gradient runs through all of it.

use gpui::{Background, Bounds, PathBuilder, Pixels, Window, point, px};

use crate::theme::BubbleShape;

/// How far the tail of iOS reaches out of the body.
const REACH: f32 = 4.;
/// A narrower body than this has no room for the tail of iOS beside a round corner.
pub const NARROWEST: f32 = 40.;

type P = (f32, f32);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    Line(P),
    /// Two control points, then where it ends.
    Curve(P, P, P),
}
use Step::{Curve, Line};

impl Step {
    fn map(self, f: impl Fn(P) -> P) -> Self {
        match self {
            Line(p) => Line(f(p)),
            Curve(a, b, p) => Curve(f(a), f(b), f(p)),
        }
    }
}

/// Whether this bubble is drawn with [`paint`]. The other shapes are plain rounded rectangles.
pub fn is_drawn(shape: BubbleShape, first: bool, last: bool) -> bool {
    match shape {
        // Also without its tail, because the corners are not circular.
        BubbleShape::Curl => true,
        BubbleShape::TopTail => first,
        BubbleShape::Notch => last,
        _ => false,
    }
}

/// Rounds the corner at `v` between the directions `from` and `to`. `reach` is how far from the corner
/// the curve begins. With a reach of `r` it is a circle; with more it passes the same middle but bends
/// gradually, as the corners of iOS do.
fn corner(v: P, from: P, to: P, r: f32, reach: f32, out: &mut Vec<Step>) {
    let reach = reach.max(r);
    if r <= 0. {
        return out.push(Line(v));
    }
    // Chosen so that the middle of the curve is where the middle of the circle would be.
    let pull = (4. - 2.3431 * r / reach) / 3.;
    let on = |d: P, by: f32| (v.0 + d.0 * by, v.1 + d.1 * by);
    out.push(Line(on(from, reach)));
    out.push(Curve(on(from, reach * (1. - pull)), on(to, reach * (1. - pull)), on(to, reach)));
}

/// The outline of a body of `w` by `h`, from the lower right clockwise. Written for a bubble on the
/// right, whose tail is at the right, outside of `w`; mirrored for the other side.
pub fn outline(shape: BubbleShape, w: f32, h: f32, [tl, tr, br, bl]: [f32; 4], tail: bool, right: bool) -> (P, Vec<Step>) {
    const LEFT: P = (-1., 0.);
    const RIGHT: P = (1., 0.);
    const UP: P = (0., -1.);
    const DOWN: P = (0., 1.);
    let smooth = shape == BubbleShape::Curl;
    let most = (h / 2.).min(w / 2.);
    let fit = |r: f32| r.min(most);
    let reach = |r: f32| if smooth { (r * 1.28).min(most) } else { r };
    // The corners come as they are seen; the outline is written for the right side.
    let [tl, tr, br, bl] = if right { [tl, tr, br, bl] } else { [tr, tl, bl, br] }.map(fit);
    let mut out = vec![];
    let curl = smooth && tail;
    let edge = w + REACH;
    let start = if curl { (edge - 22., h) } else { (w - reach(br).max(br), h) };
    corner((0., h), RIGHT, UP, bl, reach(bl), &mut out);
    corner((0., 0.), DOWN, RIGHT, tl, reach(tl), &mut out);
    match shape {
        BubbleShape::TopTail if tail => {
            out.push(Line((w + 5.19, 0.)));
            out.push(Curve((w + 6.96, 0.), (w + 7.53, 1.16), (w + 6.47, 2.57)));
            out.push(Line((w, 11.2)));
        }
        _ => corner((w, 0.), LEFT, DOWN, tr, if curl { reach(tr).min(h - 11.) } else { reach(tr) }, &mut out),
    }
    match shape {
        BubbleShape::Curl if tail => {
            out.push(Line((w, h - 11.)));
            out.push(Curve((w, h - 1.), (edge, h), (edge, h)));
            out.push(Line((edge + 0.05, h - 0.01)));
            out.push(Curve((edge - 4.07, h + 0.43), (edge - 8.16, h - 1.06), (edge - 11.04, h - 4.04)));
            out.push(Curve((edge - 16., h), (edge - 19., h), start));
        }
        BubbleShape::Notch if tail => {
            out.push(Line((w, h - 13f32.min(most))));
            out.push(Curve((w, h - 7.), (w + 2.2, h - 3.), (w + 6.2, h - 1.1)));
            out.push(Curve((w + 6.9, h - 0.7), (w + 6.7, h), (w + 5.9, h)));
        }
        _ => corner((w, h), UP, LEFT, br, reach(br), &mut out),
    }
    if right {
        return (start, out);
    }
    let flip = |(x, y): P| (w - x, y);
    (flip(start), out.into_iter().map(|s| s.map(flip)).collect())
}

/// Fills the outline around `body`, on whole device pixels like every other box.
pub fn paint(shape: BubbleShape, body: Bounds<Pixels>, corners: [f32; 4], tail: bool, right: bool, fill: Background, window: &mut Window) {
    let b = window.pixel_snap_bounds(body);
    let (from, steps) = outline(shape, b.size.width.into(), b.size.height.into(), corners, tail, right);
    let at = |(x, y): P| point(b.left() + px(x), b.top() + px(y));
    let mut path = PathBuilder::fill();
    path.move_to(at(from));
    for step in steps {
        match step {
            Line(p) => path.line_to(at(p)),
            Curve(a, b, p) => path.cubic_bezier_to(at(p), at(a), at(b)),
        }
    }
    path.close();
    match path.build() {
        Ok(path) => window.paint_path(path, fill),
        Err(error) => log::debug!("bubble: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ends(steps: &[Step]) -> Vec<P> {
        steps.iter().map(|s| match *s { Line(p) | Curve(_, _, p) => p }).collect()
    }

    #[test]
    fn the_ios_tail_is_where_apple_draws_it() {
        let (start, steps) = outline(BubbleShape::Curl, 100., 60., [17.; 4], true, true);
        assert_eq!(start, (82., 60.));
        let ends = ends(&steps);
        assert_eq!(ends.last(), Some(&start));
        assert!(ends.contains(&(100., 49.)) && ends.contains(&(104., 60.)));
        // Without the tail nothing leaves the body.
        let (_, steps) = outline(BubbleShape::Curl, 100., 60., [17.; 4], false, true);
        assert!(steps.iter().all(|s| match *s { Line(p) | Curve(_, _, p) => (0. ..=100.).contains(&p.0) && (0. ..=60.).contains(&p.1) }));
    }

    #[test]
    fn sides_are_mirrored() {
        for shape in [BubbleShape::Curl, BubbleShape::TopTail, BubbleShape::Notch] {
            let (a, right) = outline(shape, 80., 34., [17., 4., 2., 17.], true, true);
            let (b, left) = outline(shape, 80., 34., [4., 17., 17., 2.], true, false);
            assert!((a.0 - (80. - b.0)).abs() < 1e-3);
            for (r, l) in ends(&right).into_iter().zip(ends(&left)) {
                assert!((r.0 - (80. - l.0)).abs() < 1e-3 && r.1 == l.1);
            }
        }
    }

    #[test]
    fn smooth_corners_pass_the_middle_of_the_circle() {
        for reach in [17., 20., 22.] {
            let mut out = vec![];
            corner((0., 0.), (0., 1.), (1., 0.), 17., reach, &mut out);
            let (Line(s), Curve(a, b, e)) = (out[0], out[1]) else { panic!("{out:?}") };
            let middle = (s.0 + 3. * a.0 + 3. * b.0 + e.0) / 8.;
            assert!((middle - 17. * (1. - 0.5f32.sqrt())).abs() < 0.01, "{reach}: {middle}");
        }
    }
}
