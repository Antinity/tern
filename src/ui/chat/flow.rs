//! Makes room for new messages by moving the older ones instead of replacing the picture.
//!
//! The list always shows its end at its lower edge. While something glides the list is drawn that much
//! taller than its place and cut off, so the end is still below the edge and comes up from there; every
//! row is already where it belongs in relation to the others.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, ContentMask, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement, LayoutId,
    ListOffset, ListState, ParentElement, Pixels, Style, Styled, Window, canvas, div, list, px, relative, size,
};

use crate::theme::Look;

/// About how long rows take to make room, before the chosen speed.
const MS: u64 = 260;

/// What is left of a movement, and what was on screen before it.
#[derive(Default)]
pub struct Glide {
    /// How far the end was below its place when the movement began, and when that was.
    from: f32,
    since: Option<Instant>,
    /// Top and bottom of the rows of the last frame, by their place in the list.
    drawn: HashMap<usize, (f32, f32)>,
    /// How far above the end each row began before something changed.
    held: Vec<(String, f32)>,
    /// Lower edge and window of the last frame.
    edge: Option<(Pixels, gpui::Size<Pixels>)>,
}

impl Glide {
    /// Where the end still has to go at `now`; 0 when nothing moves.
    fn left(&self, now: Instant, length: Duration, ease: impl Fn(f32) -> f32) -> f32 {
        let Some(since) = self.since.filter(|_| !length.is_zero()) else { return 0. };
        let t = now.duration_since(since).as_secs_f32() / length.as_secs_f32();
        if t >= 1. { 0. } else { self.from * (1. - ease(t)) }
    }

    /// Adds to a movement: it goes on from where it is now.
    fn push(&mut self, by: f32, now: Instant, length: Duration, ease: impl Fn(f32) -> f32) {
        if by.abs() >= 0.5 {
            self.from = self.left(now, length, ease) + by;
            self.since = Some(now);
        }
    }

    fn stop(&mut self) {
        (self.from, self.since) = (0., None);
    }

    /// Remembers where the rows are, before the list changes. A second change in the same frame
    /// measures from the same picture.
    pub fn hold(&mut self, keys: &[String]) {
        if !self.held.is_empty() {
            return;
        }
        let Some((_, end)) = keys.len().checked_sub(1).and_then(|last| self.drawn.get(&last)).copied() else { return };
        let mut rows: Vec<_> = self.drawn.iter().filter(|(i, _)| **i < keys.len()).map(|(i, (top, _))| (*i, end - top)).collect();
        rows.sort_by_key(|(i, _)| *i);
        self.held = rows.into_iter().map(|(i, above)| (keys[i].clone(), above)).collect();
    }

    /// The row that was drawn at a height, and how much of it is above that.
    pub fn at(&self, y: Pixels) -> Option<(usize, f32)> {
        let y = f32::from(y);
        self.drawn.iter().find(|(_, (top, bottom))| *top <= y && y < *bottom).map(|(i, (top, _))| (*i, y - top))
    }

    /// The first row in view, and how much of it is hidden above the edge.
    pub fn top(&self, view: Bounds<Pixels>) -> Option<(usize, f32)> {
        let row = self.seen(view).start;
        self.drawn.get(&row).map(|(top, _)| (row, (f32::from(view.top()) - top).max(0.)))
    }

    /// The row at a height or, where there is none, the nearest; and how far below its upper edge that height is.
    pub fn near(&self, y: Pixels) -> Option<(usize, f32)> {
        let y = f32::from(y);
        let away = |(top, bottom): (f32, f32)| (top - y).max(y - bottom).max(0.);
        // Two rows share an edge; it belongs to the lower one, as in `at`.
        let nearest = self.drawn.iter().min_by(|(i, a), (k, b)| away(**a).total_cmp(&away(**b)).then(k.cmp(i)));
        nearest.map(|(i, (top, _))| (*i, y - top))
    }

    /// Where the upper edge of a row is, if it is on screen: above it for the rows before, below for those after.
    pub fn top_of(&self, row: usize) -> f32 {
        match self.drawn.get(&row) {
            Some((top, _)) => *top,
            None if self.drawn.keys().all(|i| *i > row) => f32::NEG_INFINITY,
            None => f32::INFINITY,
        }
    }

    /// Upper and lower edge of a row that is on screen.
    pub fn place(&self, row: usize) -> Option<(f32, f32)> {
        self.drawn.get(&row).copied()
    }

    /// Where the messages end: above what floats over them.
    pub fn end(&self) -> Option<f32> {
        self.edge.map(|(end, _)| end.into())
    }

    /// The rows in view.
    pub fn seen(&self, view: Bounds<Pixels>) -> std::ops::Range<usize> {
        let (above, below) = (f32::from(view.top()), f32::from(view.bottom()));
        let rows = || self.drawn.iter().filter(|(_, (top, bottom))| *bottom > above && *top < below).map(|(i, _)| *i);
        rows().min().unwrap_or(0)..rows().max().map_or(0, |i| i + 1)
    }
}

type Row = Rc<dyn Fn(usize, &mut Window, &mut App) -> AnyElement>;

/// The list of messages, filling its parent.
pub struct Flow {
    state: ListState,
    glide: Rc<RefCell<Glide>>,
    /// A row from before the change, where it is now, and how far above the end it began.
    pivot: Option<(usize, f32)>,
    row: Row,
    look: Look,
    /// How much of the lower end something floats over. The last message ends above it.
    foot: f32,
    /// A row that begins right below what floats over the upper end, which is this high.
    top: Option<(usize, f32)>,
}

impl Flow {
    pub fn top(mut self, row: Option<usize>, below: f32) -> Self {
        self.top = row.map(|row| (row, below)).filter(|_| below > 0.);
        self
    }
}

pub fn flow(state: ListState, glide: Rc<RefCell<Glide>>, keys: &[String], look: &Look, foot: f32, row: impl Fn(usize, &mut Window, &mut App) -> AnyElement + 'static) -> Flow {
    let held = std::mem::take(&mut glide.borrow_mut().held);
    let pivot = held.into_iter().find_map(|(key, above)| Some((keys.iter().position(|k| *k == key)?, above)));
    Flow { state, glide, pivot, row: Rc::new(row), look: look.clone(), foot, top: None }
}

impl Element for Flow {
    type RequestLayoutState = ();
    type PrepaintState = AnyElement;

    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), window: &mut Window, cx: &mut App) -> AnyElement {
        if let Some((row, below)) = self.top.take() {
            // The list only knows how to put a row at its own edge, and not how high those above it are. They are
            // measured now, so that this frame already begins in the right place.
            let space = size(AvailableSpace::Definite(bounds.size.width), AvailableSpace::MinContent);
            let (mut at, mut above) = (row, 0.);
            while at > 0 && above < below {
                at -= 1;
                above += f32::from((self.row)(at, window, cx).layout_as_root(space, window, cx).height);
            }
            self.state.scroll_to(ListOffset { item_ix: at, offset_in_item: px((above - below).max(0.)) });
        }
        let count = self.state.item_count();
        let length = self.look.duration(MS);
        let moves = self.look.a.motion.flow && !length.is_zero();
        let at_end = self.state.logical_scroll_top().item_ix >= count;
        // Only what has been laid out has a height, and this frame must already start in the right place.
        let grown = self.pivot.take().filter(|_| moves && at_end).map(|(pivot, above)| {
            let space = size(AvailableSpace::Definite(bounds.size.width), AvailableSpace::MinContent);
            let now: Pixels = (pivot..count).map(|i| (self.row)(i, window, cx).layout_as_root(space, window, cx).height).sum();
            f32::from(now) - above
        });
        let (now, window_size) = (Instant::now(), window.viewport_size());
        let mut glide = self.glide.borrow_mut();
        let look = self.look.clone();
        let ease = move |t| look.ease(t);
        // The field below growing pushes the messages too; a window that changes its size does not.
        let end = bounds.bottom() - px(self.foot);
        let pushed = glide.edge.filter(|(_, w)| *w == window_size).map_or(0., |(edge, _)| f32::from(edge - end));
        glide.edge = Some((end, window_size));
        if moves && at_end {
            let tall = f32::from(bounds.size.height);
            glide.push((grown.unwrap_or(0.) + pushed).clamp(-tall, tall), now, length, &ease);
        } else {
            // Scrolled away, the list holds on to its upper edge, so its height can change unseen.
            glide.stop();
        }
        let left = glide.left(now, length, &ease);
        if glide.since.is_some_and(|since| now.duration_since(since) < length) {
            window.request_animation_frame();
        } else {
            glide.stop();
        }
        glide.drawn.clear();
        drop(glide);

        let (row, glide) = (self.row.clone(), self.glide.clone());
        let mut list = list(self.state.clone(), move |i, window, cx| {
            let glide = glide.clone();
            let note = move |b: Bounds<Pixels>, _: &mut Window, _: &mut App| {
                glide.borrow_mut().drawn.insert(i, (b.top().into(), b.bottom().into()));
            };
            div().relative().w_full().child(row(i, window, cx)).child(canvas(note, |_, _, _, _| {}).absolute().inset_0().size_full()).into_any_element()
        })
        .size_full()
        .pb(px(self.foot))
        .into_any_element();
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            let height = (bounds.size.height + px(left)).max(px(0.));
            list.layout_as_root(size(bounds.size.width, height).map(AvailableSpace::Definite), window, cx);
            list.prepaint_at(bounds.origin, window, cx);
        });
        list
    }

    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), list: &mut AnyElement, window: &mut Window, cx: &mut App) {
        window.with_content_mask(Some(ContentMask { bounds }), |window| list.paint(window, cx));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LENGTH: Duration = Duration::from_millis(200);

    #[test]
    fn a_second_message_goes_on_from_where_the_movement_is() {
        let (mut g, start) = (Glide::default(), Instant::now());
        assert_eq!(g.left(start, LENGTH, |t| t), 0.);
        g.push(40., start, LENGTH, |t| t);
        assert_eq!(g.left(start, LENGTH, |t| t), 40.);
        let half = start + LENGTH / 2;
        assert!((g.left(half, LENGTH, |t| t) - 20.).abs() < 0.01);
        g.push(30., half, LENGTH, |t| t);
        // On screen: the old rows stay put, because the content below them grew by the same 30.
        assert!((g.left(half, LENGTH, |t| t) - 50.).abs() < 0.01);
        assert_eq!(g.left(half + LENGTH, LENGTH, |t| t), 0.);
    }

    #[test]
    fn without_motion_nothing_is_left() {
        let (mut g, now) = (Glide::default(), Instant::now());
        g.push(40., now, Duration::ZERO, |t| t);
        assert_eq!(g.left(now, Duration::ZERO, |t| t), 0.);
    }

    #[test]
    fn rows_are_found_where_they_were_drawn() {
        let g = Glide { drawn: HashMap::from([(3, (40., 90.)), (4, (90., 200.)), (5, (200., 260.)), (6, (260., 300.))]), ..Default::default() };
        let view = Bounds::new(gpui::point(px(0.), px(60.)), size(px(100.), px(190.)));
        assert_eq!((g.seen(view), g.top(view)), (3..6, Some((3, 20.))));
        assert_eq!((g.at(px(100.)), g.at(px(500.))), (Some((4, 10.)), None));
        assert_eq!((g.near(px(90.)), g.near(px(30.)), g.near(px(500.))), (Some((4, 0.)), Some((3, -10.)), Some((6, 240.))));
        assert_eq!((g.top_of(5), g.top_of(2), g.top_of(7)), (200., f32::NEG_INFINITY, f32::INFINITY));
        assert_eq!((Glide::default().seen(view), Glide::default().top(view)), (0..0, None));
    }

    #[test]
    fn rows_are_remembered_from_the_first_change() {
        let keys = |n: usize| (0..n).map(|i| format!("m{i}")).collect::<Vec<_>>();
        let mut g = Glide { drawn: HashMap::from([(1, (100., 140.)), (2, (140., 200.))]), ..Default::default() };
        g.hold(&keys(3));
        assert_eq!(g.held, [("m1".to_owned(), 100.), ("m2".to_owned(), 60.)]);
        g.drawn.clear();
        g.hold(&keys(4));
        assert_eq!(g.held.len(), 2);
    }
}
