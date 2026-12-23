//! Where things are: how the photo lies, what is cut out of it, and the way from the photo to the screen.
//!
//! Everything is kept in the pixels of the photo as it came. "As seen" means after mirroring, turning and
//! straightening it around its middle, still in its own pixels, with the middle at 0. All turns are clockwise.

pub type P = (f32, f32);

pub fn far(a: P, b: P) -> f32 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

/// How the photo lies: mirrored first, then turned by quarters, then straightened by some degrees.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pose {
    pub mirrored: bool,
    pub quarters: u8,
    pub angle: f32,
}

impl Pose {
    /// Where the photo's own right and down point to.
    fn axes(self) -> (P, P) {
        let (right, down) = match self.quarters % 4 {
            0 => ((1., 0.), (0., 1.)),
            1 => ((0., 1.), (-1., 0.)),
            2 => ((-1., 0.), (0., -1.)),
            _ => ((0., -1.), (1., 0.)),
        };
        let (sin, cos) = self.angle.to_radians().sin_cos();
        let lean = |v: P| (v.0 * cos - v.1 * sin, v.0 * sin + v.1 * cos);
        let (right, side) = (lean(right), if self.mirrored { -1. } else { 1. });
        ((right.0 * side, right.1 * side), lean(down))
    }
    /// A direction of the photo as it is seen.
    pub fn out(self, v: P) -> P {
        let (r, d) = self.axes();
        (r.0 * v.0 + d.0 * v.1, r.1 * v.0 + d.1 * v.1)
    }
    /// A direction that is seen, in the photo.
    pub fn back(self, v: P) -> P {
        let (r, d) = self.axes();
        (r.0 * v.0 + r.1 * v.1, d.0 * v.0 + d.1 * v.1)
    }
    /// A size of the photo after the quarter turns.
    pub fn turned(self, (w, h): P) -> P {
        if self.quarters % 2 == 1 { (h, w) } else { (w, h) }
    }
    pub fn is_level(self) -> bool {
        self.angle == 0.
    }

    /// As if what is seen now were turned by a quarter.
    pub fn rotated(self) -> Self {
        Self { quarters: (self.quarters + 1) % 4, ..self }
    }
    /// As if what is seen now were held before a mirror. That turns every turn around.
    pub fn flipped(self) -> Self {
        Self { mirrored: !self.mirrored, quarters: (4 - self.quarters) % 4, angle: 0. - self.angle }
    }
}

/// A rectangle as seen: left, top, right, bottom.
pub type Sides = [f32; 4];

fn between(a: Sides, b: Sides, share: f32) -> Sides {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * share)
}

/// How much of the way from one rectangle to another there is before a corner leaves the photo.
fn free(from: Sides, to: Sides, photo: P, pose: Pose) -> f32 {
    // Rounding may put a frame that fills the photo a hair outside.
    let half = (photo.0 / 2. + 0.05, photo.1 / 2. + 0.05);
    let corners = |s: Sides| [(s[0], s[1]), (s[2], s[1]), (s[2], s[3]), (s[0], s[3])].map(|q| pose.back(q));
    let share = |a: f32, b: f32, half: f32| {
        let way = b - a;
        if b.abs() <= half || way.abs() < 1e-4 { 1. } else { ((half * way.signum() - a) / way).clamp(0., 1.) }
    };
    corners(from).into_iter().zip(corners(to)).fold(1f32, |most, (a, b)| most.min(share(a.0, b.0, half.0)).min(share(a.1, b.1, half.1)))
}

/// Which sides of a frame are taken along: -1 is the left or the top one, 1 the right or the bottom one.
pub type Grip = (i8, i8);

/// What is cut out: a rectangle that stands upright as seen. Its middle is a spot of the photo, so what is in
/// the frame stays there while the photo is turned.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub middle: P,
    pub size: P,
}

impl Frame {
    pub fn whole(photo: P, pose: Pose) -> Self {
        Self { middle: (photo.0 / 2., photo.1 / 2.), size: pose.turned(photo) }
    }
    /// The largest one whose width is `ratio` times its height, around a spot if there is room.
    pub fn largest(ratio: f32, around: P, photo: P, pose: Pose) -> Self {
        let all = pose.turned(photo);
        let w = all.0.min(all.1 * ratio);
        Self { middle: around, size: (w, w / ratio) }.within(photo, pose)
    }

    /// How far it reaches from its middle along the sides of the photo.
    fn reach(self, pose: Pose) -> P {
        let (r, d) = pose.axes();
        let (w, h) = (self.size.0 / 2., self.size.1 / 2.);
        (r.0.abs() * w + r.1.abs() * h, d.0.abs() * w + d.1.abs() * h)
    }

    /// The same frame, smaller and moved as little as it takes for the photo to fill it.
    pub fn within(self, photo: P, pose: Pose) -> Self {
        let reach = self.reach(pose);
        let share = (photo.0 / (2. * reach.0)).min(photo.1 / (2. * reach.1)).min(1.);
        let keep = |at: f32, reach: f32, all: f32| if 2. * reach >= all { all / 2. } else { at.clamp(reach, all - reach) };
        Self {
            middle: (keep(self.middle.0, reach.0 * share, photo.0), keep(self.middle.1, reach.1 * share, photo.1)),
            size: (self.size.0 * share, self.size.1 * share),
        }
    }

    pub fn sides(self, photo: P, pose: Pose) -> Sides {
        let c = pose.out((self.middle.0 - photo.0 / 2., self.middle.1 - photo.1 / 2.));
        let (w, h) = (self.size.0 / 2., self.size.1 / 2.);
        [c.0 - w, c.1 - h, c.0 + w, c.1 + h]
    }
    fn of([l, t, r, b]: Sides, photo: P, pose: Pose) -> Self {
        let m = pose.back(((l + r) / 2., (t + b) / 2.));
        Self { middle: (m.0 + photo.0 / 2., m.1 + photo.1 / 2.), size: (r - l, b - t) }
    }

    /// Moved as far towards `by` as the photo reaches, along its edge if it has to be.
    pub fn moved(self, by: P, photo: P, pose: Pose) -> Self {
        let mut now = self.sides(photo, pose);
        for by in [(by.0, 0.), (0., by.1)] {
            let to = [now[0] + by.0, now[1] + by.1, now[2] + by.0, now[3] + by.1];
            now = between(now, to, free(now, to, photo, pose));
        }
        Self::of(now, photo, pose)
    }

    /// The frame after the sides of `grip` were pulled to a spot as seen. It never gets smaller than `least`,
    /// never larger than the photo, and with a `ratio` it keeps that.
    pub fn pulled(self, grip: Grip, to: P, ratio: Option<f32>, least: f32, photo: P, pose: Pose) -> Self {
        let now = self.sides(photo, pose);
        let Some(ratio) = ratio else {
            // One direction after the other: a frame that meets the edge of the photo glides along it.
            let mut new = now;
            for (low, grip, to) in [(0, grip.0, to.0), (1, grip.1, to.1)] {
                let mut wanted = new;
                match grip {
                    -1 => wanted[low] = to.min(now[low + 2] - least),
                    1 => wanted[low + 2] = to.max(now[low] + least),
                    _ => continue,
                }
                new = between(new, wanted, free(new, wanted, photo, pose));
            }
            return Self::of(new, photo, pose);
        };
        // The corner or the side across from it stays, and the frame grows from there.
        let stays = |grip: i8, low: f32, high: f32| match grip {
            -1 => high,
            1 => low,
            _ => (low + high) / 2.,
        };
        let (x, y) = (stays(grip.0, now[0], now[2]), stays(grip.1, now[1], now[3]));
        let (across, down) = ((to.0 - x) * grip.0 as f32, (to.1 - y) * grip.1 as f32 * ratio);
        let w = match grip {
            (_, 0) => across,
            (0, _) => down,
            _ => across.max(down),
        };
        let w = w.max(least).max(least * ratio);
        let span = |grip: i8, at: f32, long: f32| match grip {
            -1 => (at - long, at),
            1 => (at, at + long),
            _ => (at - long / 2., at + long / 2.),
        };
        let ((l, r), (t, b)) = (span(grip.0, x, w), span(grip.1, y, w / ratio));
        let (spot, whole) = ([x, y, x, y], [l, t, r, b]);
        let share = free(spot, whole, photo, pose);
        if share * w.min(w / ratio) < least * 0.99 { self } else { Self::of(between(spot, whole, share), photo, pose) }
    }

    /// The frame on whole pixels of the result, and how many those are. As long as the photo is level the result
    /// is made of pixels of the photo as they are.
    pub fn snapped(self, photo: P, pose: Pose) -> (Self, (u32, u32)) {
        let frame = self.within(photo, pose);
        if !pose.is_level() {
            // A little of the photo is given up rather than something beside it taken in.
            let size = (frame.size.0.floor().max(1.), frame.size.1.floor().max(1.));
            return (Self { size, ..frame }, (size.0 as u32, size.1 as u32));
        }
        let reach = frame.reach(pose);
        let along = |at: f32, reach: f32, all: f32| {
            let from = (at - reach).round().clamp(0., all - 1.);
            (from, (at + reach).round().clamp(from + 1., all))
        };
        let (x, y) = (along(frame.middle.0, reach.0, photo.0), along(frame.middle.1, reach.1, photo.1));
        let size = pose.turned((x.1 - x.0, y.1 - y.0));
        (Self { middle: ((x.0 + x.1) / 2., (y.0 + y.1) / 2.), size }, (size.0 as u32, size.1 as u32))
    }
}

/// The way from the photo to somewhere else: the screen, or the result.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Map {
    pub right: P,
    pub down: P,
    pub at: P,
}

impl Map {
    /// Draws the photo `scale` times as large, with its middle at `middle`.
    pub fn new(pose: Pose, photo: P, scale: f32, middle: P) -> Self {
        let (r, d) = pose.axes();
        let c = pose.out((photo.0 / 2., photo.1 / 2.));
        Self { right: (r.0 * scale, r.1 * scale), down: (d.0 * scale, d.1 * scale), at: (middle.0 - c.0 * scale, middle.1 - c.1 * scale) }
    }
    pub fn to(&self, p: P) -> P {
        let v = self.way(p);
        (v.0 + self.at.0, v.1 + self.at.1)
    }
    /// The same for a direction, which does not depend on where it begins.
    pub fn way(&self, v: P) -> P {
        (self.right.0 * v.0 + self.down.0 * v.1, self.right.1 * v.0 + self.down.1 * v.1)
    }
    pub fn from(&self, q: P) -> P {
        self.way_back((q.0 - self.at.0, q.1 - self.at.1))
    }
    pub fn way_back(&self, v: P) -> P {
        let square = self.right.0 * self.right.0 + self.right.1 * self.right.1;
        ((self.right.0 * v.0 + self.right.1 * v.1) / square, (self.down.0 * v.0 + self.down.1 * v.1) / square)
    }
    pub fn scale(&self) -> f32 {
        self.right.0.hypot(self.right.1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PHOTO: P = (600., 400.);
    const LEVEL: Pose = Pose { mirrored: false, quarters: 0, angle: 0. };

    fn poses() -> impl Iterator<Item = Pose> {
        let angles = [0., 7.5, -7.5, 45., -45.];
        (0..4).flat_map(move |quarters| angles.into_iter().flat_map(move |angle| [false, true].map(|mirrored| Pose { mirrored, quarters, angle })))
    }
    fn near(a: P, b: P) -> bool {
        far(a, b) < 0.01
    }
    /// Whether the photo fills the frame.
    fn is_filled(frame: Frame, pose: Pose) -> bool {
        let [l, t, r, b] = frame.sides(PHOTO, pose);
        [(l, t), (r, t), (r, b), (l, b)].into_iter().all(|q| {
            let p = pose.back(q);
            p.0.abs() <= PHOTO.0 / 2. + 0.11 && p.1.abs() <= PHOTO.1 / 2. + 0.11
        })
    }

    #[test]
    fn a_turn_to_the_right_brings_the_top_left_corner_to_the_top_right() {
        let turned = LEVEL.rotated();
        assert_eq!(turned.out((-300., -200.)), (200., -300.));
        assert_eq!(turned.turned(PHOTO), (400., 600.));
        // Straightened to the right, what was on the right goes down.
        let leaning = Pose { angle: 10., ..LEVEL }.out((100., 0.));
        assert!(leaning.1 > 17. && leaning.0 < 99.);
    }

    #[test]
    fn turns_and_mirrors_undo_themselves() {
        for pose in poses() {
            let around = pose.rotated().rotated().rotated().rotated();
            assert_eq!(around, pose);
            assert_eq!(pose.flipped().flipped(), pose);
            for p in [(10., 20.), (-300., 200.)] {
                assert!(near(pose.back(pose.out(p)), p), "{pose:?}");
                // What is seen is what was seen, held before a mirror or turned.
                let seen = pose.out(p);
                assert!(near(pose.flipped().out(p), (-seen.0, seen.1)), "{pose:?}");
                assert!(near(pose.rotated().out(p), (-seen.1, seen.0)), "{pose:?}");
            }
        }
    }

    #[test]
    fn the_way_to_the_screen_leads_back_to_the_photo() {
        for pose in poses() {
            let map = Map::new(pose, PHOTO, 0.37, (512., 300.));
            assert!(near(map.to((300., 200.)), (512., 300.)));
            assert!((map.scale() - 0.37).abs() < 1e-5);
            for p in [(0., 0.), (599., 17.), (120., 400.)] {
                assert!(near(map.from(map.to(p)), p), "{pose:?}");
            }
        }
    }

    #[test]
    fn a_straightened_photo_fills_its_frame() {
        for pose in poses() {
            let whole = Frame::whole(PHOTO, pose).within(PHOTO, pose);
            assert!(is_filled(whole, pose), "{pose:?}");
            // It keeps the shape of the photo, and all of it while the photo is level.
            let all = pose.turned(PHOTO);
            assert!((whole.size.0 / whole.size.1 - all.0 / all.1).abs() < 1e-3);
            assert_eq!(whole.size == all, pose.is_level(), "{pose:?}");
        }
        // The steeper the turn the less is left, to both sides alike.
        let left = |angle: f32| Frame::whole(PHOTO, LEVEL).within(PHOTO, Pose { angle, ..LEVEL }).size.0;
        assert!(left(5.) > left(20.) && left(20.) > left(45.));
        assert!((left(20.) - left(-20.)).abs() < 1e-3);
    }

    #[test]
    fn straightening_back_gives_the_frame_back() {
        let set = Frame { middle: (100., 90.), size: (180., 160.) };
        let leaning = set.within(PHOTO, Pose { angle: 30., ..LEVEL });
        assert!(leaning != set && is_filled(leaning, Pose { angle: 30., ..LEVEL }));
        assert_eq!(set.within(PHOTO, LEVEL), set);
    }

    #[test]
    fn a_frame_keeps_what_is_in_it_through_turns_and_mirrors() {
        let frame = Frame { middle: (150., 90.), size: (200., 100.) };
        let seen = |frame: Frame, pose: Pose| {
            let map = Map::new(pose, PHOTO, 1., (0., 0.));
            let s = frame.sides(PHOTO, pose);
            let p = map.from((s[0], s[1]));
            let q = map.from((s[2], s[3]));
            [p.0.min(q.0), p.1.min(q.1), p.0.max(q.0), p.1.max(q.1)]
        };
        let turned = Frame { size: (100., 200.), ..frame };
        assert_eq!(seen(frame, LEVEL), [50., 40., 250., 140.]);
        assert_eq!(seen(turned, LEVEL.rotated()), [50., 40., 250., 140.]);
        assert_eq!(seen(frame, LEVEL.flipped()), [50., 40., 250., 140.]);
    }

    #[test]
    fn a_corner_follows_the_pointer_and_stops_at_the_edge() {
        let whole = Frame::whole(PHOTO, LEVEL);
        let cut = whole.pulled((1, 1), (100., 50.), None, 20., PHOTO, LEVEL);
        assert_eq!(cut.sides(PHOTO, LEVEL), [-300., -200., 100., 50.]);
        // Pulled out again, further than there is photo.
        let out = cut.pulled((1, 1), (900., 900.), None, 20., PHOTO, LEVEL).sides(PHOTO, LEVEL);
        assert!(out.iter().zip([-300., -200., 300., 200.]).all(|(a, b)| (a - b).abs() < 0.11), "{out:?}");
        // And never smaller than allowed, also when the pointer passes the other side.
        assert_eq!(cut.pulled((1, 0), (-900., 0.), None, 20., PHOTO, LEVEL).size, (20., 250.));
        assert_eq!(cut.pulled((-1, -1), (900., 900.), None, 20., PHOTO, LEVEL).size, (20., 20.));
    }

    #[test]
    fn a_ratio_is_kept_whatever_is_pulled() {
        for pose in poses() {
            for ratio in [1., 4. / 3., 9. / 16.] {
                let mut frame = Frame::largest(ratio, (300., 200.), PHOTO, pose);
                assert!(is_filled(frame, pose));
                for (grip, to) in [((1, 1), (40., 60.)), ((-1, 0), (-80., 0.)), ((0, 1), (0., 90.)), ((-1, 1), (-900., 900.)), ((1, -1), (0., -500.))] {
                    frame = frame.pulled(grip, to, Some(ratio), 20., PHOTO, pose);
                    assert!((frame.size.0 / frame.size.1 - ratio).abs() < 0.01, "{pose:?} {grip:?}: {frame:?}");
                    assert!(is_filled(frame, pose), "{pose:?} {grip:?}: {frame:?}");
                    assert!(frame.size.0.min(frame.size.1) >= 19.);
                }
            }
        }
    }

    #[test]
    fn a_frame_stays_in_a_photo_that_leans() {
        for pose in poses() {
            let mut frame = Frame::whole(PHOTO, pose).within(PHOTO, pose);
            for (grip, to) in [((1, 1), (50., 20.)), ((-1, -1), (-500., -500.)), ((1, 0), (500., 0.)), ((0, -1), (0., -500.))] {
                frame = frame.pulled(grip, to, None, 20., PHOTO, pose);
                assert!(is_filled(frame, pose), "{pose:?} {grip:?}");
                frame = frame.moved((77., -500.), PHOTO, pose);
                assert!(is_filled(frame, pose), "{pose:?} moved");
            }
        }
        // Along the edge it goes on: pushed up and to the right it still moves to the right.
        let small = Frame { middle: (100., 50.), size: (100., 100.) };
        let moved = small.moved((60., -80.), PHOTO, LEVEL);
        assert!(far(moved.middle, (160., 50.)) < 0.1, "{moved:?}");
    }

    #[test]
    fn the_result_has_whole_pixels() {
        for pose in poses() {
            let frame = Frame { middle: (203.3, 150.7), size: (100.4, 77.7) };
            let (snapped, size) = frame.snapped(PHOTO, pose);
            assert_eq!((snapped.size.0, snapped.size.1), (size.0 as f32, size.1 as f32));
            assert!(is_filled(snapped, pose) && size.0.abs_diff(100) <= 1 && size.1.abs_diff(77) <= 1, "{pose:?} {size:?}");
        }
        assert_eq!(Frame::whole(PHOTO, LEVEL.rotated()).snapped(PHOTO, LEVEL.rotated()).1, (400, 600));
    }
}
