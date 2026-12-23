//! What was done to a photo: how it lies, what is cut out of it and what is drawn on it, and the way back.
//!
//! Marks are kept in the pixels of the photo, so they go with it when it is turned, cut or shown larger.

use std::sync::Arc;

use super::place::{Frame, P, Pose, far};

#[derive(Clone, Debug, PartialEq)]
pub enum Mark {
    Line { points: Vec<P>, pen: Pen },
    Arrow { from: P, to: P, pen: Pen },
    /// Upright as it was drawn, which may lean in the photo.
    Box { corners: [P; 4], pen: Pen },
    Text(Text),
    /// The cells of the veil that were brushed over.
    Hidden(Vec<u32>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pen {
    pub width: f32,
    pub ink: u32,
    /// A marker lets what is below it be read.
    pub soft: bool,
}
/// How much of the photo a marker covers.
pub const SOFT: f32 = 0.45;

#[derive(Clone, Debug, PartialEq)]
pub struct Text {
    pub words: String,
    pub middle: P,
    /// The size of the letters, in pixels of the photo.
    pub size: f32,
    pub ink: u32,
    /// How the photo lay when the text was written: that is the way it stands upright.
    pub pose: Pose,
}

impl Text {
    /// Where its lines and its letters go in the photo, each as long as one pixel. When the photo was held
    /// before a mirror since, the text turns with it but can still be read.
    pub fn axes(&self, now: Pose) -> (P, P) {
        let side = if self.pose.mirrored == now.mirrored { 1. } else { -1. };
        (self.pose.back((side, 0.)), self.pose.back((0., 1.)))
    }
    /// A spot of the photo, seen from the middle of the text along its lines and across them.
    pub fn inside(&self, p: P, now: Pose) -> P {
        let (along, down) = self.axes(now);
        let v = (p.0 - self.middle.0, p.1 - self.middle.1);
        (v.0 * along.0 + v.1 * along.1, v.0 * down.0 + v.1 * down.1)
    }
}

/// What a pen does, in the photo.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    Move(P),
    Line(P),
    /// Bent by the first spot, to the second.
    Curve(P, P),
}
use Step::{Curve, Line, Move};

impl Mark {
    pub fn pen(&self) -> Option<Pen> {
        match self {
            Mark::Line { pen, .. } | Mark::Arrow { pen, .. } | Mark::Box { pen, .. } => Some(*pen),
            _ => None,
        }
    }

    /// The way of the pen, and whether it ends where it began.
    pub fn steps(&self) -> (Vec<Step>, bool) {
        match self {
            Mark::Line { points, .. } => (smooth(points), false),
            Mark::Arrow { from, to, pen } => (arrow(*from, *to, pen.width), false),
            Mark::Box { corners: [a, b, c, d], .. } => (vec![Move(*a), Line(*b), Line(*c), Line(*d)], true),
            _ => (vec![], false),
        }
    }
}

fn middle(a: P, b: P) -> P {
    ((a.0 + b.0) / 2., (a.1 + b.1) / 2.)
}

/// A line through what the hand did. Every point draws the line towards itself without being on it, which takes
/// out the trembling; the ends stay where they were put.
fn smooth(points: &[P]) -> Vec<Step> {
    let Some((&first, rest)) = points.split_first() else { return vec![] };
    let last = match rest {
        // A dot: a line needs a length to have round ends.
        [] => return vec![Move(first), Line((first.0 + 0.01, first.1))],
        [one] => return vec![Move(first), Line(*one)],
        [.., last] => *last,
    };
    // Each point moves a little towards its neighbours.
    let calm: Vec<P> = points.windows(3).map(|p| middle(p[1], middle(p[0], p[2]))).collect();
    let mut steps = vec![Move(first)];
    for (i, p) in calm.iter().enumerate() {
        steps.push(Curve(*p, calm.get(i + 1).map_or(last, |next| middle(*p, *next))));
    }
    steps
}

fn arrow(from: P, to: P, width: f32) -> Vec<Step> {
    let long = far(from, to).max(0.01);
    let back = ((from.0 - to.0) / long, (from.1 - to.1) / long);
    // The head grows with the pen, but a short arrow is not all head.
    let head = (width * 4.2).min(long * 0.55);
    let wing = |angle: f32| {
        let (sin, cos) = angle.sin_cos();
        (to.0 + (back.0 * cos - back.1 * sin) * head, to.1 + (back.0 * sin + back.1 * cos) * head)
    };
    vec![Move(from), Line(to), Move(wing(0.6)), Line(to), Line(wing(-0.6))]
}

/// The nearest spot that makes the way there level, upright or halfway between.
pub fn straight(from: P, to: P) -> P {
    let eighth = std::f32::consts::FRAC_PI_4;
    let angle = ((to.1 - from.1).atan2(to.0 - from.0) / eighth).round() * eighth;
    let long = (to.0 - from.0) * angle.cos() + (to.1 - from.1) * angle.sin();
    (from.0 + angle.cos() * long, from.1 + angle.sin() * long)
}
/// The corner that makes a box between it and `from` a square.
pub fn square(from: P, to: P) -> P {
    let (x, y) = (to.0 - from.0, to.1 - from.1);
    let side = x.abs().max(y.abs());
    (from.0 + side.copysign(x), from.1 + side.copysign(y))
}

/// The shape a frame keeps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Ratio {
    #[default]
    Free,
    Original,
    Square,
    Photo,
    Wide,
}

impl Ratio {
    pub const ALL: [Ratio; 5] = [Ratio::Free, Ratio::Original, Ratio::Square, Ratio::Photo, Ratio::Wide];

    /// Lying or standing, as it is chosen.
    pub fn label(self, tall: bool) -> &'static str {
        match (self, tall) {
            (Ratio::Free, _) => "Free",
            (Ratio::Original, _) => "Original",
            (Ratio::Square, _) => "Square",
            (Ratio::Photo, false) => "4:3",
            (Ratio::Photo, true) => "3:4",
            (Ratio::Wide, false) => "16:9",
            (Ratio::Wide, true) => "9:16",
        }
    }
}

/// Everything that was done.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Edits {
    pub pose: Pose,
    pub ratio: Ratio,
    /// The ratio stands on its short side.
    pub tall: bool,
    /// The frame as it was set. Straightening may leave less of it, and gives it back.
    pub frame: Option<Frame>,
    /// From the lowest to the highest.
    pub marks: Vec<Arc<Mark>>,
}

impl Edits {
    /// What is cut out of a photo of this size in some pose.
    pub fn frame_in(&self, photo: P, pose: Pose) -> Frame {
        self.frame.unwrap_or(Frame::whole(photo, pose)).within(photo, pose)
    }
    /// Width by height of the frame, unless it is free.
    pub fn proportion(&self, photo: P) -> Option<f32> {
        let turn = |ratio: f32| if self.tall { 1. / ratio } else { ratio };
        let whole = self.pose.turned(photo);
        match self.ratio {
            Ratio::Free => None,
            Ratio::Original => Some(whole.0 / whole.1),
            Ratio::Square => Some(1.),
            Ratio::Photo => Some(turn(4. / 3.)),
            Ratio::Wide => Some(turn(16. / 9.)),
        }
    }
    /// Chooses a shape and takes as much of the photo as it allows. Chosen again, a shape lies down or stands up.
    pub fn choose(&mut self, ratio: Ratio, photo: P) {
        let whole = self.pose.turned(photo);
        let turns = matches!(ratio, Ratio::Photo | Ratio::Wide);
        self.tall = turns && if self.ratio == ratio { !self.tall } else { whole.1 > whole.0 };
        self.ratio = ratio;
        if let Some(proportion) = self.proportion(photo) {
            self.frame = Some(Frame::largest(proportion, self.frame_in(photo, self.pose).middle, photo, self.pose));
        }
    }
    pub fn rotate(&mut self) {
        self.pose = self.pose.rotated();
        self.tall = !self.tall;
        if let Some(frame) = &mut self.frame {
            frame.size = (frame.size.1, frame.size.0);
        }
    }
    pub fn flip(&mut self) {
        self.pose = self.pose.flipped();
    }

    pub fn hidden(&self) -> impl Iterator<Item = &u32> {
        self.marks.iter().filter_map(|m| if let Mark::Hidden(cells) = &**m { Some(cells) } else { None }).flatten()
    }
    pub fn text(&self, at: usize) -> Option<&Text> {
        if let Mark::Text(text) = &**self.marks.get(at)? { Some(text) } else { None }
    }
    /// Changes a text in place.
    pub fn retouch(&mut self, at: usize, change: impl FnOnce(&mut Text)) {
        if let Some(Mark::Text(text)) = self.marks.get(at).map(|m| &**m) {
            let mut text = text.clone();
            change(&mut text);
            self.marks[at] = Arc::new(Mark::Text(text));
        }
    }
}

/// What is done bit by bit and taken back at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Run {
    /// Until the button is let go.
    Drag,
    Angle,
    /// The keyboard moves or resizes the frame or a text.
    Nudge,
}

/// The edits, the ones before and the ones that were taken back.
#[derive(Default)]
pub struct History {
    pub now: Edits,
    past: Vec<Edits>,
    future: Vec<Edits>,
    run: Option<Run>,
}

impl History {
    /// Does something. Changes of the same run become one step.
    pub fn change(&mut self, run: Option<Run>, change: impl FnOnce(&mut Edits)) {
        let before = self.now.clone();
        change(&mut self.now);
        if self.now == before {
            return;
        }
        if run.is_none() || self.run != run {
            self.past.push(before);
        }
        self.run = run;
        self.future.clear();
    }
    /// The run is over: the next change is a step of its own.
    pub fn settle(&mut self) {
        self.run = None;
    }
    pub fn undo(&mut self) -> bool {
        self.settle();
        let Some(before) = self.past.pop() else { return false };
        self.future.push(std::mem::replace(&mut self.now, before));
        true
    }
    pub fn redo(&mut self) -> bool {
        self.settle();
        let Some(after) = self.future.pop() else { return false };
        self.past.push(std::mem::replace(&mut self.now, after));
        true
    }
    pub fn can_undo(&self) -> bool {
        !self.past.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.future.is_empty()
    }
    /// Whether the photo would come out differently than it went in.
    pub fn is_changed(&self) -> bool {
        self.now.pose != Pose::default() || self.now.frame.is_some() || !self.now.marks.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PHOTO: P = (600., 400.);
    const PEN: Pen = Pen { width: 6., ink: 0xff3b30, soft: false };

    #[test]
    fn undo_goes_back_exactly_and_redo_forward() {
        let mut history = History::default();
        let mut seen = vec![history.now.clone()];
        let mut step = |history: &mut History, change: &dyn Fn(&mut Edits)| {
            history.change(None, |e| change(e));
            seen.push(history.now.clone());
        };
        step(&mut history, &|e| e.marks.push(Arc::new(Mark::Arrow { from: (1., 2.), to: (30., 40.), pen: PEN })));
        step(&mut history, &|e| e.rotate());
        step(&mut history, &|e| e.choose(Ratio::Wide, PHOTO));
        step(&mut history, &|e| e.pose.angle = 7.5);
        step(&mut history, &|e| e.flip());
        step(&mut history, &|e| e.marks.push(Arc::new(Mark::Hidden(vec![3, 4, 5]))));
        step(&mut history, &|e| *e = Edits::default());
        assert!(!history.is_changed() && history.can_undo());
        for before in seen.iter().rev().skip(1) {
            assert!(history.undo());
            assert_eq!(history.now, *before);
        }
        assert!(!history.undo() && !history.is_changed());
        for after in seen.iter().skip(1) {
            assert!(history.redo());
            assert_eq!(history.now, *after);
        }
        assert!(!history.redo());
        // Something new ends what could have been brought back.
        history.undo();
        history.change(None, |e| e.rotate());
        assert!(!history.can_redo());
    }

    #[test]
    fn a_run_is_one_step() {
        let mut history = History::default();
        for angle in 1..20 {
            history.change(Some(Run::Angle), |e| e.pose.angle = angle as f32);
        }
        history.settle();
        history.change(Some(Run::Angle), |e| e.pose.angle = 30.);
        history.change(Some(Run::Drag), |e| e.rotate());
        // What changes nothing is no step.
        history.change(None, |_| {});
        assert!(history.undo() && history.now.pose.quarters == 0 && history.now.pose.angle == 30.);
        assert!(history.undo() && history.now.pose.angle == 19.);
        assert!(history.undo() && history.now == Edits::default() && !history.can_undo());
    }

    #[test]
    fn a_shape_lies_down_or_stands_up_with_the_photo() {
        let mut edits = Edits::default();
        edits.choose(Ratio::Photo, PHOTO);
        let near = |a: P, b: P| assert!(far(a, b) < 0.01, "{a:?} {b:?}");
        near(edits.frame.unwrap().size, (400. * 4. / 3., 400.));
        assert!(!edits.tall);
        edits.choose(Ratio::Photo, PHOTO);
        assert_eq!((edits.tall, edits.ratio.label(edits.tall)), (true, "3:4"));
        near(edits.frame.unwrap().size, (300., 400.));
        // Turned, the frame keeps what is in it, and its shape.
        let before = edits.frame.unwrap();
        edits.rotate();
        let after = edits.frame.unwrap();
        assert_eq!((after.middle, after.size), (before.middle, (before.size.1, before.size.0)));
        assert!((edits.proportion(PHOTO).unwrap() - after.size.0 / after.size.1).abs() < 0.01);
        // The original shape follows the photo.
        edits.choose(Ratio::Original, PHOTO);
        near(edits.frame.unwrap().size, (400., 600.));
    }

    #[test]
    fn a_smooth_line_begins_and_ends_where_the_hand_did() {
        let hand = [(0., 0.), (10., 2.), (20., -2.), (30., 2.), (40., 0.)];
        let steps = smooth(&hand);
        assert_eq!(steps.first(), Some(&Move((0., 0.))));
        let Some(Curve(_, end)) = steps.last() else { panic!("{steps:?}") };
        assert_eq!(*end, (40., 0.));
        // The trembling gets less.
        let reach = |points: &mut dyn Iterator<Item = P>| points.map(|p| p.1.abs()).fold(0., f32::max);
        let after = reach(&mut steps.iter().filter_map(|s| if let Curve(_, p) = s { Some(*p) } else { None }));
        assert!(after < 1., "{after}");
        assert_eq!(smooth(&[(5., 5.)]).len(), 2, "a dot is drawn as well");
        assert!(smooth(&[]).is_empty());
    }

    #[test]
    fn an_arrow_points_at_its_end() {
        let steps = arrow((0., 0.), (100., 0.), 5.);
        let [Move(_), Line(tip), Move(a), Line(_), Line(b)] = steps[..] else { panic!("{steps:?}") };
        assert_eq!(tip, (100., 0.));
        assert!(a.0 < 90. && (a.0 - b.0).abs() < 1e-3 && (a.1 + b.1).abs() < 1e-3 && a.1.abs() > 8.);
        // One that is hardly longer than its pen is wide still has a shaft.
        let [_, _, Move(a), ..] = arrow((0., 0.), (10., 0.), 5.)[..] else { panic!() };
        assert!(a.0 > 5.);
    }

    #[test]
    fn shift_makes_lines_straight_and_boxes_square() {
        let near = |a: P, b: P| assert!(far(a, b) < 0.01, "{a:?} {b:?}");
        near(straight((10., 10.), (110., 14.)), (110., 10.));
        near(straight((0., 0.), (-3., -50.)), (0., -50.));
        near(straight((0., 0.), (60., 40.)), (50., 50.));
        assert_eq!(square((10., 10.), (40., -5.)), (40., -20.));
    }

    #[test]
    fn text_turns_with_the_photo_but_is_never_mirrored() {
        let text = |pose| Text { words: "x".into(), middle: (100., 100.), size: 20., ink: 0, pose };
        for quarters in 0..4 {
            for mirrored in [false, true] {
                let written = text(Pose { mirrored, quarters, angle: 11. });
                for now in [written.pose, written.pose.rotated(), written.pose.flipped(), written.pose.flipped().rotated()] {
                    let (along, down) = written.axes(now);
                    let (along, down) = (now.out(along), now.out(down));
                    // The letters go on to the right of their feet, not to the left.
                    assert!(along.0 * down.1 - along.1 * down.0 > 0.99, "{now:?}");
                }
                let (along, _) = written.axes(written.pose);
                assert!(far(written.pose.out(along), (1., 0.)) < 1e-3, "it is upright where it was written");
                assert!(far(written.inside((100. + along.0 * 7., 100. + along.1 * 7.), written.pose), (7., 0.)) < 1e-3);
            }
        }
    }
}
