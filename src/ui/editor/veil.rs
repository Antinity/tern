//! Hiding: the photo lies below a grid, and every cell the brush touches gets one colour.
//!
//! Letters that are only made coarse can be found out again: whoever knows the font makes every number coarse in
//! the same way and compares. So a hidden cell takes nothing from what is below it. Its colour is that of what can
//! still be seen around, and a chance shade on top of it makes it look like what it is. Two photos that differ
//! only below the brush become the same picture.

use std::hash::{BuildHasher, RandomState};
use std::sync::Arc;

use super::photo::{Photo, Pixel, by_rows, channels};
use super::place::{P, far};

/// How many cells there are along the side of a photo that is as high as it is wide.
const ALONG: f32 = 30.;
/// A cell is never smaller than this, however small the photo is.
const LEAST: f32 = 12.;
/// How much lighter or darker chance makes a cell.
const CHANCE: f32 = 24.;

/// The grid over a photo.
pub struct Veil {
    side: usize,
    columns: usize,
    rows: usize,
    /// The colour of the photo in each cell, for its neighbours.
    colours: Vec<[f32; 3]>,
    /// From -1 to 1.
    shades: Vec<f32>,
}

impl Veil {
    pub fn new(photo: &Photo) -> Self {
        // The keys of the hash are drawn by chance, once for each photo, and nobody keeps them.
        let chance = RandomState::new();
        Self::with(photo, |cell| (chance.hash_one(cell) % 2001) as f32 / 1000. - 1.)
    }

    fn with(photo: &Photo, chance: impl Fn(usize) -> f32) -> Self {
        let sheet = photo.whole();
        let side = (((sheet.w * sheet.h) as f32).sqrt() / ALONG).max(LEAST).round() as usize;
        let (columns, rows) = (sheet.w.div_ceil(side), sheet.h.div_ceil(side));
        let mut colours = vec![[0f32; 3]; columns * rows];
        by_rows(&mut colours, columns, |first, cells| {
            for (i, cell) in cells.iter_mut().enumerate() {
                let (left, top) = (i % columns * side, (first + i / columns) * side);
                let (right, bottom) = ((left + side).min(sheet.w), (top + side).min(sheet.h));
                let mut sum = [0u64; 3];
                for y in top..bottom {
                    for p in &sheet.px[y * sheet.w + left..y * sheet.w + right] {
                        channels(*p).into_iter().zip(&mut sum).for_each(|(v, sum)| *sum += u64::from(v));
                    }
                }
                *cell = sum.map(|v| v as f32 / ((right - left) * (bottom - top)) as f32);
            }
        });
        Self { side, columns, rows, shades: (0..colours.len()).map(chance).collect(), colours }
    }

    /// The cells of which a brush of this radius touches anything on its way from one spot to another.
    pub fn touched(&self, from: P, to: P, radius: f32) -> Vec<u32> {
        let (way, side) = (far(from, to), self.side as f32);
        let steps = (way / (side / 4.)).ceil().max(1.);
        // Between two steps the brush reaches a little further out than it does at them.
        let reach = radius.hypot(way / steps / 2.);
        let mut cells = vec![];
        for step in 0..=steps as usize {
            let share = step as f32 / steps;
            let (x, y) = (from.0 + (to.0 - from.0) * share, from.1 + (to.1 - from.1) * share);
            let span = |at: f32, count: usize| {
                let cell = |v: f32| (v / side).floor().clamp(0., count as f32) as usize;
                cell(at - reach)..(cell(at + reach) + 1).min(count)
            };
            for row in span(y, self.rows) {
                for column in span(x, self.columns) {
                    let beside = |at: f32, cell: usize| (cell as f32 * side - at).max(at - (cell + 1) as f32 * side).max(0.);
                    if beside(x, column).hypot(beside(y, row)) <= reach {
                        cells.push((row * self.columns + column) as u32);
                    }
                }
            }
        }
        cells.sort_unstable();
        cells.dedup();
        cells
    }

    /// The four corners of a cell.
    pub fn corners(&self, cell: u32) -> [P; 4] {
        let side = self.side as f32;
        let (x, y) = ((cell as usize % self.columns) as f32 * side, (cell as usize / self.columns) as f32 * side);
        [(x, y), (x + side, y), (x + side, y + side), (x, y + side)]
    }

    pub fn mask<'a>(&self, hidden: impl IntoIterator<Item = &'a u32>) -> Mask {
        let mut all: Vec<u32> = hidden.into_iter().copied().collect();
        if all.is_empty() {
            return Mask::default();
        }
        all.sort_unstable();
        all.dedup();
        let is_hidden = |cell: usize| all.binary_search(&(cell as u32)).is_ok();
        let place = |cell: usize| ((cell % self.columns) as isize, (cell / self.columns) as isize);
        // What can still be seen right beside something hidden.
        let rim: Vec<usize> = (0..self.colours.len())
            .filter(|&cell| {
                let (x, y) = place(cell);
                let near = |(dx, dy): (isize, isize)| {
                    let (x, y) = (x + dx, y + dy);
                    let inside = (0..self.columns as isize).contains(&x) && (0..self.rows as isize).contains(&y);
                    inside && is_hidden(y as usize * self.columns + x as usize)
                };
                !is_hidden(cell) && [(-1, 0), (1, 0), (0, -1), (0, 1), (-1, -1), (1, -1), (-1, 1), (1, 1)].into_iter().any(near)
            })
            .collect();
        let mut cells = vec![0; self.colours.len()];
        for &cell in &all {
            let (x, y) = place(cell as usize);
            // The nearer, the more it counts. Of a photo that is hidden completely nothing is left but grey.
            let (mut sum, mut shares) = ([128f32 * 1e-9; 3], 1e-9);
            for &seen in &rim {
                let (u, v) = place(seen);
                let share = 1. / (((u - x).pow(2) + (v - y).pow(2)) as f32).powi(2);
                (0..3).for_each(|i| sum[i] += self.colours[seen][i] * share);
                shares += share;
            }
            let shade = self.shades[cell as usize] * CHANCE;
            // On white and on black there is room for the shade as well, or it could not be seen.
            let [r, g, b] = sum.map(|v| u32::from(((v / shares).clamp(CHANCE, 255. - CHANCE) + shade + 0.5) as u8));
            cells[cell as usize] = 0xff00_0000 | r << 16 | g << 8 | b;
        }
        Mask { side: self.side, columns: self.columns, cells: cells.into() }
    }
}

/// The colours of the cells that are hidden, and 0 for the others.
#[derive(Clone, Default, PartialEq)]
pub struct Mask {
    side: usize,
    columns: usize,
    cells: Arc<[Pixel]>,
}

impl Mask {
    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }
    /// The cells that are hidden here and not in another mask, and their colours.
    pub fn beyond<'a>(&'a self, other: &'a Mask) -> impl Iterator<Item = (u32, Pixel)> + 'a {
        let new = move |(i, c): (usize, &Pixel)| (*c != 0 && other.cells.get(i).is_none_or(|o| *o == 0)).then_some((i as u32, *c));
        self.cells.iter().enumerate().filter_map(new)
    }
    /// Covers what is hidden in a row of the screen, whose first pixel is at a spot of the photo and each of the
    /// others a `step` further. What is beside the photo stays transparent.
    pub fn over(&self, start: P, step: P, row: &mut [[u8; 4]]) {
        if self.cells.is_empty() {
            return;
        }
        let part = 1. / self.side as f32;
        let (start, step) = ((start.0 * part, start.1 * part), (step.0 * part, step.1 * part));
        for (x, out) in row.iter_mut().enumerate() {
            let (column, line) = ((start.0 + step.0 * x as f32) as usize, (start.1 + step.1 * x as f32) as usize);
            let cell = self.cells.get(line * self.columns + column.min(self.columns - 1)).copied().unwrap_or(0);
            if cell != 0 && out[3] != 0 {
                *out = (cell & 0x00ff_ffff | u32::from(out[3]) << 24).to_le_bytes();
            }
        }
    }
    /// Overwrites what is hidden in one row of the photo.
    pub fn cover(&self, y: usize, row: &mut [Pixel]) {
        let cells = &self.cells[y / self.side * self.columns..][..self.columns];
        for (pixels, cell) in row.chunks_mut(self.side).zip(cells).filter(|(_, cell)| **cell != 0) {
            pixels.fill(*cell);
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use image::{DynamicImage, Rgb, RgbImage};

    /// White paper with a row of dark strokes, as numbers on a screenshot are: `code` says where they stand.
    pub fn written(code: u32) -> Photo {
        Photo::of(DynamicImage::ImageRgb8(RgbImage::from_fn(900, 600, |x, y| {
            let stroke = (290..310).contains(&y) && (200..520).contains(&x) && (code >> ((x - 200) / 10)) & 1 == 1 && x % 10 < 6;
            let paper = 250 - (x / 60 + y / 60) as u8;
            Rgb(if stroke { [20, 20, 30] } else { [paper; 3] })
        })))
    }
    /// The same chance every time, to compare what is left of two photos.
    pub fn veil(photo: &Photo) -> Veil {
        Veil::with(photo, |cell| (cell * 7919 % 2001) as f32 / 1000. - 1.)
    }

    #[test]
    fn what_was_hidden_makes_no_difference() {
        let results: Vec<_> = [0u32, 0x5a5a_5a5a, 0xffff_ffff, 0x9e37_79b9]
            .into_iter()
            .map(|code| {
                let photo = written(code);
                let veil = veil(&photo);
                let mask = veil.mask(&veil.touched((205., 300.), (515., 300.), 14.));
                photo.covered(&mask).unwrap().px
            })
            .collect();
        assert!(results.iter().all(|r| *r == results[0]), "something of the numbers is left");
        // They were there before, and one that was not brushed over still is.
        assert!(written(0).whole().px != written(0xffff_ffff).whole().px);
        let photo = written(0xffff_ffff);
        let veil = veil(&photo);
        assert!(photo.covered(&veil.mask(&veil.touched((205., 100.), (515., 100.), 14.))).unwrap().px != results[0]);
    }

    #[test]
    fn everything_below_the_brush_is_hidden() {
        let photo = written(0x5a5a_5a5a);
        let veil = veil(&photo);
        let (from, to, radius) = ((133., 71.), (412., 388.), 17.);
        let mask = veil.mask(&veil.touched(from, to, radius));
        for y in 0..600 {
            let mut row = [[7, 7, 7, 255]; 900];
            mask.over((0.5, y as f32 + 0.5), (1., 0.), &mut row);
            for (x, pixel) in row.iter().enumerate() {
                let p = (x as f32 + 0.5, y as f32 + 0.5);
                let share = (((p.0 - from.0) * (to.0 - from.0) + (p.1 - from.1) * (to.1 - from.1)) / far(from, to).powi(2)).clamp(0., 1.);
                let away = far(p, (from.0 + (to.0 - from.0) * share, from.1 + (to.1 - from.1) * share));
                if away <= radius {
                    assert!(*pixel != [7, 7, 7, 255], "{p:?} can still be seen");
                }
                // And nothing further away than a cell reaches.
                if away > radius + veil.side as f32 * 1.6 {
                    assert!(*pixel == [7, 7, 7, 255], "{p:?} was not brushed over");
                }
            }
        }
        // Beyond the photo there is nothing to hide.
        assert!(veil.touched((-500., -500.), (-300., -400.), 20.).is_empty());
        assert!(veil.touched((880., 590.), (1500., 1500.), 60.).iter().all(|c| (*c as usize) < veil.colours.len()));
    }

    #[test]
    fn a_hidden_cell_has_one_colour_and_the_rest_is_as_it_was() {
        let photo = written(0xffff_ffff);
        let veil = veil(&photo);
        let cells = veil.touched((190., 300.), (530., 300.), 20.);
        let mask = veil.mask(&cells);
        let covered = photo.covered(&mask).unwrap();
        for (y, row) in covered.px.chunks_exact(900).enumerate() {
            for (x, p) in row.iter().enumerate() {
                let cell = (y / veil.side * veil.columns + x / veil.side) as u32;
                let wanted = if cells.contains(&cell) { mask.cells[cell as usize] } else { photo.whole().px[y * 900 + x] };
                assert_eq!(*p, wanted);
            }
        }
        assert!(photo.covered(&Mask::default()).is_none());
        assert_eq!(mask.beyond(&Mask::default()).count(), cells.len());
        assert_eq!(mask.beyond(&mask).count(), 0);
    }

    #[test]
    fn hidden_cells_look_like_what_is_around_them_and_can_be_told_apart() {
        let photo = written(0);
        let veil = veil(&photo);
        let mask = veil.mask(&veil.touched((300., 300.), (500., 300.), 30.));
        let shades: Vec<u8> = mask.beyond(&Mask::default()).map(|(_, c)| channels(c)[1]).collect();
        assert!(shades.iter().all(|v| *v > 190) && shades.iter().max().unwrap() - shades.iter().min().unwrap() > 20);
        // A photo that is hidden completely says nothing at all.
        let all: Vec<u32> = (0..veil.colours.len() as u32).collect();
        assert!(veil.mask(&all).cells.iter().all(|c| channels(*c)[0].abs_diff(128) <= 25));
    }

    #[test]
    fn cells_are_as_large_as_the_photo_asks_for() {
        let side = |w: u32, h: u32| Veil::new(&Photo::of(DynamicImage::ImageRgb8(RgbImage::new(w, h)))).side;
        // On a screenshot a cell is higher than two lines of text, and small pictures do not become finer.
        assert_eq!((side(1920, 1080), side(200, 100)), (48, 12));
    }
}
