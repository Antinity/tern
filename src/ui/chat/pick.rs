//! What a box drawn over messages selects, and what can be done to messages that are to be deleted.
//!
//! Nothing here knows a window: the conversation says where things are and is told what follows from it.

use std::collections::HashSet;

// ---- selecting --------------------------------------------------------------------------------

/// What a box does to the messages it covers. The keys decide, also in the middle of it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Way {
    /// Every message becomes the opposite of what it was before the box.
    #[default]
    Turn,
    /// Ctrl: they are selected.
    Add,
    /// Shift: they are not.
    Remove,
}

impl Way {
    pub fn of(ctrl: bool, shift: bool) -> Self {
        match (ctrl, shift) {
            (true, _) => Self::Add,
            (_, true) => Self::Remove,
            _ => Self::Turn,
        }
    }

    /// What is selected once `covered` has been gone over. It is worked out from what was selected `before`, so
    /// what a box leaves again is as it was. The pictures of an album are covered, and turn, as one.
    pub fn over(self, before: &HashSet<String>, covered: &[Vec<String>]) -> HashSet<String> {
        let mut out = before.clone();
        for ids in covered {
            let on = match self {
                Self::Turn => !ids.iter().all(|id| before.contains(id)),
                Self::Add => true,
                Self::Remove => false,
            };
            if on {
                out.extend(ids.iter().cloned());
            } else {
                ids.iter().for_each(|id| {
                    out.remove(id);
                });
            }
        }
        out
    }
}

/// A place in the conversation, which moves along with it: a row, how far below its upper edge, and how far
/// from the left of the window, because rows only move up and down.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    pub row: usize,
    pub y: f32,
    pub x: f32,
}

/// Where the bubble is in its row: its sides in the window, its edges below the upper edge of the row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub left: f32,
    pub right: f32,
    pub top: f32,
    pub bottom: f32,
}

/// The rows whose bubble a box from one spot to another touches, from top to bottom. One that was never on
/// screen, so that nobody knows its place, counts as wide as the conversation.
pub fn touched(a: Spot, b: Spot, place: impl Fn(usize) -> Option<Place>) -> Vec<usize> {
    let (from, to) = if (a.row, a.y) <= (b.row, b.y) { (a, b) } else { (b, a) };
    let (left, right) = (a.x.min(b.x), a.x.max(b.x));
    let meets = |row: usize| {
        place(row).is_none_or(|p| {
            let beside = p.left <= right && p.right >= left;
            beside && (row > from.row || p.bottom >= from.y) && (row < to.row || p.top <= to.y)
        })
    };
    (from.row..=to.row).filter(|&row| meets(row)).collect()
}

/// This close to an edge the conversation begins to move by itself.
const ZONE: f32 = 64.;
/// Pixels a second with the pointer on the edge.
const SPEED: f32 = 1500.;
/// Outside of the conversation it still gets faster, up to this many times the zone away from where it began.
const BEYOND: f32 = 1.5;

/// How fast the conversation moves, in pixels a second and up when negative, while the pointer is at `y` with a
/// box that was begun at the height `began`. A box begun beside an edge goes nowhere until the pointer has
/// moved towards that edge.
pub fn drift(y: f32, began: f32, top: f32, bottom: f32) -> f32 {
    let zone = ZONE.min((bottom - top) / 4.);
    if zone <= 0. {
        return 0.;
    }
    let near = |left: f32| ((zone - left) / zone).clamp(0., BEYOND);
    let share = if y < began { -near(y - top) } else if y > began { near(bottom - y) } else { 0. };
    SPEED * share * share.abs()
}

// ---- deleting ---------------------------------------------------------------------------------

/// One of the ways to delete messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fate {
    Everyone,
    /// For everyone where that is still possible, and only here where it is not. `mine` when the line between
    /// the two is the one between my messages and those of others.
    Both { mine: bool },
    Me,
}

/// What a dialog about these messages offers, the best first. Of each message: whether it is mine, and whether
/// it can be taken back.
pub fn fates(list: &[(bool, bool)]) -> Vec<Fate> {
    match list.iter().filter(|m| m.1).count() {
        0 => vec![Fate::Me],
        n if n == list.len() => vec![Fate::Everyone, Fate::Me],
        _ => vec![Fate::Both { mine: list.iter().all(|m| m.0 == m.1) }, Fate::Me],
    }
}

impl Fate {
    pub fn label(self) -> &'static str {
        match self {
            Self::Everyone => "Delete for everyone",
            Self::Both { mine: true } => "Unsend mine, hide the rest",
            Self::Both { mine: false } => "Unsend what I can, hide the rest",
            Self::Me => "Delete for me",
        }
    }

    /// What that means for `n` messages of which `back` can be taken back.
    pub fn about(self, n: usize, back: usize) -> String {
        match self {
            Self::Everyone => "The others see that something was deleted".into(),
            Self::Both { .. } => format!("{back} for everyone, {} only for you", n - back),
            Self::Me => "From your devices, the others keep theirs".into(),
        }
    }

    /// Whether a message that can be taken back is.
    pub fn takes_back(self) -> bool {
        self != Self::Me
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(ids: &str) -> HashSet<String> {
        ids.chars().map(String::from).collect()
    }
    fn each(ids: &str) -> Vec<Vec<String>> {
        ids.chars().map(|c| vec![c.to_string()]).collect()
    }

    #[test]
    fn keys_decide_what_a_box_does() {
        assert_eq!([Way::of(false, false), Way::of(true, false), Way::of(false, true), Way::of(true, true)], [Way::Turn, Way::Add, Way::Remove, Way::Add]);
        let before = set("ab");
        assert_eq!(Way::Turn.over(&before, &each("bc")), set("ac"));
        assert_eq!(Way::Add.over(&before, &each("bc")), set("abc"));
        assert_eq!(Way::Remove.over(&before, &each("bc")), set("a"));
    }

    #[test]
    fn what_a_box_leaves_is_as_it_was() {
        let before = set("ab");
        for way in [Way::Turn, Way::Add, Way::Remove] {
            assert_eq!(way.over(&before, &[]), before);
        }
        // Out to d and back to b: c and d are as if nothing had happened, whatever the key was on the way.
        assert_eq!(Way::Turn.over(&before, &each("bcd")), set("acd"));
        assert_eq!(Way::Turn.over(&before, &each("b")), set("a"));
    }

    #[test]
    fn an_album_turns_as_one() {
        let album = [vec!["a".to_owned(), "b".to_owned()]];
        assert_eq!(Way::Turn.over(&set(""), &album), set("ab"));
        // Half of it was selected before its last picture came: it is completed first, and then let go.
        assert_eq!(Way::Turn.over(&set("a"), &album), set("ab"));
        assert_eq!(Way::Turn.over(&set("ab"), &album), set(""));
    }

    /// Bubbles 40 high with a gap of 10 above each: mine at the right in rows 1 and 3, others at the left.
    fn place(row: usize) -> Option<Place> {
        let (left, right) = if row % 2 == 1 { (300., 500.) } else { (20., 220.) };
        Some(Place { left, right, top: 10., bottom: 50. })
    }
    fn spot(row: usize, y: f32, x: f32) -> Spot {
        Spot { row, y, x }
    }

    #[test]
    fn a_box_touches_what_it_covers_up_or_down() {
        let (a, b) = (spot(1, 20., 0.), spot(3, 20., 600.));
        assert_eq!(touched(a, b, place), [1, 2, 3]);
        assert_eq!(touched(b, a, place), [1, 2, 3]);
        // From below the bubble of row 1 to the gap above that of row 3.
        assert_eq!(touched(spot(1, 55., 0.), spot(3, 5., 600.), place), [2]);
        assert_eq!(touched(spot(2, 2., 0.), spot(2, 8., 600.), place), [] as [usize; 0]);
    }

    #[test]
    fn a_narrow_box_at_one_side_leaves_the_other_alone() {
        assert_eq!(touched(spot(0, 0., 540.), spot(5, 60., 480.), place), [1, 3, 5]);
        assert_eq!(touched(spot(0, 0., 0.), spot(5, 60., 30.), place), [0, 2, 4]);
        assert_eq!(touched(spot(0, 0., 240.), spot(5, 60., 280.), place), [] as [usize; 0]);
        // Rows that were passed too quickly to be drawn are not left out.
        assert_eq!(touched(spot(0, 0., 540.), spot(5, 60., 480.), |row| place(row).filter(|_| row > 2)), [0, 1, 2, 3, 5]);
    }

    #[test]
    fn the_edge_pulls_harder_the_closer_the_pointer_is() {
        let at = |y: f32| drift(y, 400., 100., 700.);
        assert_eq!((at(400.), at(300.), at(600.)), (0., 0., 0.));
        assert!(at(690.) > at(670.) && at(670.) > 0.);
        assert!(at(110.) < at(130.) && at(130.) < 0.);
        assert_eq!((at(700.), at(100.)), (SPEED, -SPEED));
        // Outside it still gets faster, but not without end.
        assert!(at(720.) > SPEED);
        assert_eq!(at(9000.), at(800.));
    }

    #[test]
    fn a_box_begun_beside_an_edge_stays_there() {
        assert_eq!((drift(690., 695., 100., 700.), drift(120., 110., 100., 700.)), (0., 0.));
        assert!(drift(699., 695., 100., 700.) > 0. && drift(105., 110., 100., 700.) < 0.);
        // A conversation that is hardly there has no zones that overlap.
        assert_eq!(drift(130., 120., 100., 160.), 0.);
        assert_eq!(drift(1., 0., 0., 0.), 0.);
    }

    #[test]
    fn the_dialog_offers_what_is_possible() {
        let (mine, old, theirs) = ((true, true), (true, false), (false, false));
        assert_eq!(fates(&[theirs, theirs]), [Fate::Me]);
        assert_eq!(fates(&[old]), [Fate::Me]);
        assert_eq!(fates(&[mine, mine]), [Fate::Everyone, Fate::Me]);
        assert_eq!(fates(&[mine, theirs, mine]), [Fate::Both { mine: true }, Fate::Me]);
        // Then "mine" would promise too much, or too little.
        assert_eq!(fates(&[mine, old]), [Fate::Both { mine: false }, Fate::Me]);
        assert_eq!(fates(&[(false, true), theirs]), [Fate::Both { mine: false }, Fate::Me]);
    }

    #[test]
    fn the_numbers_add_up() {
        let both = Fate::Both { mine: true };
        assert_eq!((both.label(), both.about(8, 3).as_str()), ("Unsend mine, hide the rest", "3 for everyone, 5 only for you"));
        assert!(both.takes_back() && Fate::Everyone.takes_back() && !Fate::Me.takes_back());
    }
}
