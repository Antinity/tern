//! The photo itself: reading it, showing it from any side in any size, and cutting the result out of it.
//!
//! The toolkit cannot turn a picture by some degrees, and a photo of 24 million pixels drawn small by the
//! graphics card flickers. So what is shown is worked out here, in the very pixels of the screen, on a few
//! threads and away from the interface.

use std::path::Path;

use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader};

use super::place::{Map, P, Pose, Sides};
use super::veil::Mask;

/// Blue, green, red and opacity from the lowest byte up, the order of the graphics card.
pub type Pixel = u32;
const OPAQUE: Pixel = 0xff00_0000;

/// More than any camera makes. A small file can claim to hold a picture that fills the memory.
const MOST: u64 = 120_000_000;
/// The photo is kept in half the size again and again until it is about this wide.
const SMALLEST: usize = 256;

pub struct Sheet {
    pub w: usize,
    pub h: usize,
    pub px: Vec<Pixel>,
}

pub struct Photo {
    /// The photo upright and opaque, and the same in half the size, a quarter and so on.
    sheets: Vec<Sheet>,
    /// What its colours mean, when the file says so. Everything else a camera notes stays behind.
    pub profile: Option<Vec<u8>>,
    /// It came without loss, like a screenshot, and should not lose anything here either.
    pub exact: bool,
}

fn pixel(r: u8, g: u8, b: u8) -> Pixel {
    OPAQUE | u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b)
}
pub fn channels(p: Pixel) -> [u8; 3] {
    [(p >> 16) as u8, (p >> 8) as u8, p as u8]
}

/// A mix of two pixels with `share` of 256 parts of the second, two channels at a time.
#[inline(always)]
fn mix(a: Pixel, b: Pixel, share: u32) -> Pixel {
    const EVEN: u32 = 0x00ff_00ff;
    let even = (((a & EVEN) * (256 - share) + (b & EVEN) * share + 0x0080_0080) >> 8) & EVEN;
    let odd = ((a >> 8) & EVEN) * (256 - share) + ((b >> 8) & EVEN) * share + 0x0080_0080;
    even | (odd & !EVEN)
}

/// Works on whole rows of a picture on several threads. `work` gets the number of its first row.
///
/// Half of the processors at most: the rest of the computer goes on.
pub fn by_rows<T: Send>(out: &mut [T], width: usize, work: impl Fn(usize, &mut [T]) + Sync) {
    let rows = out.len() / width.max(1);
    let hands = std::thread::available_parallelism().map_or(2, |n| n.get().div_ceil(2)).min(6);
    let part = rows.div_ceil(hands).max(1);
    std::thread::scope(|scope| {
        for (i, rows) in out.chunks_mut(part * width).enumerate() {
            let work = &work;
            scope.spawn(move || work(i * part, rows));
        }
    });
}

impl Sheet {
    fn halved(&self) -> Self {
        const EVEN: u32 = 0x00ff_00ff;
        let (w, h) = (self.w.div_ceil(2), self.h.div_ceil(2));
        let mut px = vec![0; w * h];
        by_rows(&mut px, w, |first, rows| {
            for (y, row) in rows.chunks_exact_mut(w).enumerate() {
                let at = |y: usize| &self.px[y.min(self.h - 1) * self.w..][..self.w];
                let (above, below) = (at((first + y) * 2), at((first + y) * 2 + 1));
                for (x, out) in row.iter_mut().enumerate() {
                    let (l, r) = (x * 2, (x * 2 + 1).min(self.w - 1));
                    let four = [above[l], above[r], below[l], below[r]];
                    let even = four.iter().map(|p| p & EVEN).sum::<u32>() + 0x0002_0002;
                    let odd = four.iter().map(|p| (p >> 8) & EVEN).sum::<u32>() + 0x0002_0002;
                    *out = ((even >> 2) & EVEN) | (((odd >> 2) & EVEN) << 8);
                }
            }
        });
        Self { w, h, px }
    }

    /// The colour at a spot, mixed from the four pixels around it.
    fn soft(&self, (x, y): P) -> Pixel {
        let (x, y) = ((x - 0.5).clamp(0., (self.w - 1) as f32), (y - 0.5).clamp(0., (self.h - 1) as f32));
        let (i, j) = (x as usize, y as usize);
        let (across, down) = (((x - i as f32) * 256.) as u32, ((y - j as f32) * 256.) as u32);
        let (next, row, below) = ((i + 1).min(self.w - 1), j * self.w, (j + 1).min(self.h - 1) * self.w);
        let top = mix(self.px[row + i], self.px[row + next], across);
        mix(top, mix(self.px[below + i], self.px[below + next], across), down)
    }

    /// A run of colours along a line, as [`Self::soft`] has them, for a line that stays inside: from a spot on, one
    /// `step` after the other. This is what is done a million times for every picture on the screen.
    #[inline(always)]
    fn run(&self, start: P, step: P, out: &mut [[u8; 4]]) {
        // Whole pixels above the lower sixteen bits.
        let fixed = |v: f32| (f64::from(v) * 65536.) as i64;
        let (mut x, mut y) = (fixed(start.0 - 0.5), fixed(start.1 - 0.5));
        let (across, down) = (fixed(step.0), fixed(step.1));
        for out in out {
            let at = (y >> 16) as usize * self.w + (x >> 16) as usize;
            let (right, below) = ((x >> 8) as u32 & 255, (y >> 8) as u32 & 255);
            let (Some(&[a, b]), Some(&[c, d])) = (self.px[at..].first_chunk(), self.px[at + self.w..].first_chunk()) else { return };
            *out = mix(mix(a, b, right), mix(c, d, right), below).to_le_bytes();
            (x, y) = (x + across, y + down);
        }
    }

    /// The colour at a spot from the sixteen pixels around it, which keeps edges sharp.
    fn sharp(&self, (x, y): P) -> Pixel {
        // Catmull and Rom's weights for the pixels before, at, after and beyond a spot.
        let weights = |t: f32| {
            let (t2, t3) = (t * t, t * t * t);
            [-0.5 * t3 + t2 - 0.5 * t, 1.5 * t3 - 2.5 * t2 + 1., -1.5 * t3 + 2. * t2 + 0.5 * t, 0.5 * t3 - 0.5 * t2]
        };
        let (x, y) = (x - 0.5, y - 0.5);
        let (i, j) = (x.floor(), y.floor());
        let (across, down) = (weights(x - i), weights(y - j));
        let mut sum = [0f32; 3];
        for (n, down) in down.into_iter().enumerate() {
            let row = (j as isize + n as isize - 1).clamp(0, self.h as isize - 1) as usize * self.w;
            let mut along = [0f32; 3];
            for (m, across) in across.into_iter().enumerate() {
                let p = self.px[row + (i as isize + m as isize - 1).clamp(0, self.w as isize - 1) as usize];
                along = [along[0] + ((p >> 16) & 255) as f32 * across, along[1] + ((p >> 8) & 255) as f32 * across, along[2] + (p & 255) as f32 * across];
            }
            sum = [sum[0] + along[0] * down, sum[1] + along[1] * down, sum[2] + along[2] * down];
        }
        let [r, g, b] = sum.map(|v| (v + 0.5) as u8);
        pixel(r, g, b)
    }
}

/// From which to which pixel of a row a value that grows by `step` from one to the next stays between two others.
fn stays(start: f32, step: f32, low: f32, high: f32, count: usize) -> (usize, usize) {
    if step.abs() < 1e-6 {
        return if (low..=high).contains(&start) { (0, count) } else { (0, 0) };
    }
    let (a, b) = ((low - start) / step, (high - start) / step);
    let (from, to) = (a.min(b).ceil().max(0.), (a.max(b).floor() + 1.).max(0.));
    ((from as usize).min(count), (to as usize).min(count))
}

/// What is wanted of the photo: the part between these sides, as seen in this pose, in so many pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sight {
    pub pose: Pose,
    pub area: Sides,
    pub size: (u32, u32),
}

impl Photo {
    /// How large a picture is once it is upright, from the first bytes of its file.
    pub fn shape(path: &Path) -> Option<P> {
        let mut decoder = ImageReader::open(path).ok()?.with_guessed_format().ok()?.into_decoder().ok()?;
        let (w, h) = decoder.dimensions();
        use image::metadata::Orientation::{Rotate90, Rotate90FlipH, Rotate270, Rotate270FlipH};
        let lies = matches!(decoder.orientation(), Ok(Rotate90 | Rotate270 | Rotate90FlipH | Rotate270FlipH));
        Some(if lies { (h as f32, w as f32) } else { (w as f32, h as f32) })
    }

    /// Reads a picture, upright. The error is a sentence.
    pub fn read(path: &Path) -> Result<Self, String> {
        const UNREADABLE: &str = "This picture cannot be edited here. Save it as a JPEG or PNG and try again.";
        let unreadable = |error: image::ImageError| {
            log::warn!("editing a picture: {error}");
            UNREADABLE.to_owned()
        };
        let gone = |error: std::io::Error| format!("The picture could not be opened: {error}");
        let reader = ImageReader::open(path).and_then(|r| r.with_guessed_format()).map_err(gone)?;
        let exact = reader.format() == Some(ImageFormat::Png);
        let mut decoder = reader.into_decoder().map_err(unreadable)?;
        let (w, h) = decoder.dimensions();
        if u64::from(w) * u64::from(h) > MOST {
            return Err(format!("This picture is {w} × {h} pixels, which is too large to edit here. Save it smaller and try again."));
        }
        let turn = decoder.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
        let profile = decoder.icc_profile().ok().flatten();
        let mut picture = DynamicImage::from_decoder(decoder).map_err(unreadable)?;
        picture.apply_orientation(turn);
        Ok(Self { profile, exact, ..Self::of(picture) })
    }

    pub fn of(picture: DynamicImage) -> Self {
        let (w, h) = (picture.width() as usize, picture.height() as usize);
        let px = match picture {
            DynamicImage::ImageRgb8(p) => p.as_raw().as_chunks::<3>().0.iter().map(|&[r, g, b]| pixel(r, g, b)).collect(),
            // What is transparent becomes white, as it does when it is sent.
            other => other.into_rgba8().as_raw().as_chunks::<4>().0.iter().map(|&[r, g, b, a]| mix(pixel(255, 255, 255), pixel(r, g, b), u32::from(a) + u32::from(a >> 7))).collect(),
        };
        let mut sheets = vec![Sheet { w, h, px }];
        while let Some(last) = sheets.last().filter(|s| s.w.max(s.h) > SMALLEST) {
            let half = last.halved();
            sheets.push(half);
        }
        Self { sheets, profile: None, exact: false }
    }

    pub fn size(&self) -> P {
        (self.sheets[0].w as f32, self.sheets[0].h as f32)
    }

    /// The photo in a size of which one pixel is at most `most` of the photo wide, and how wide it is.
    pub fn sheet(&self, most: f32) -> (&Sheet, f32) {
        let n = (most.max(1.).log2() as usize).min(self.sheets.len() - 1);
        (&self.sheets[n], (1u32 << n) as f32)
    }

    /// The photo for the screen, four bytes for each pixel. What is beside the photo is transparent.
    pub fn show(&self, sight: &Sight, mask: &Mask) -> Vec<u8> {
        let (w, photo) = (sight.size.0 as usize, self.size());
        let [left, top, right, bottom] = sight.area;
        let (across, down) = ((right - left) / sight.size.0 as f32, (bottom - top) / sight.size.1 as f32);
        let (sheet, side) = self.sheet(across);
        let step = sight.pose.back((across, 0.));
        let mut out = vec![[0u8; 4]; w * sight.size.1 as usize];
        // As far from every edge as a mix of neighbours and the soft edge of the photo reach.
        let edge = across.max(side) * 1.5;
        by_rows(&mut out, w, |first, rows| {
            for (y, row) in rows.chunks_exact_mut(w).enumerate() {
                let start = sight.pose.back((left + across * 0.5, top + down * ((first + y) as f32 + 0.5)));
                let start = (start.0 + photo.0 / 2., start.1 + photo.1 / 2.);
                let at = |x: usize| (start.0 + step.0 * x as f32, start.1 + step.1 * x as f32);
                let (a, b) = stays(start.0, step.0, edge, photo.0 - edge, w);
                let (c, d) = stays(start.1, step.1, edge, photo.1 - edge, w);
                let (from, to) = (a.max(c), b.min(d).max(a.max(c)));
                let p = at(from);
                sheet.run((p.0 / side, p.1 / side), (step.0 / side, step.1 / side), &mut row[from..to]);
                for x in (0..from).chain(to..w) {
                    let p = at(x);
                    // How far inside, in pixels of the screen: the edge of a photo that leans is drawn softly.
                    let inside = p.0.min(photo.0 - p.0).min(p.1).min(photo.1 - p.1) / across + 0.5;
                    if inside > 0. {
                        let opacity = (inside.min(1.) * 255.) as u32;
                        row[x] = (sheet.soft((p.0 / side, p.1 / side)) & !OPAQUE | opacity << 24).to_le_bytes();
                    }
                }
                mask.over(start, step, row);
            }
        });
        out.into_flattened()
    }

    /// The photo as it came.
    pub fn whole(&self) -> &Sheet {
        &self.sheets[0]
    }

    /// The photo with everything below the mask overwritten, for the result to be cut out of. Whatever is done
    /// with the pixels afterwards, nothing of what was there can come back. `None` when nothing is hidden.
    pub fn covered(&self, mask: &Mask) -> Option<Sheet> {
        let Sheet { w, h, px } = self.whole();
        let mut px = (!mask.is_empty()).then(|| px.clone())?;
        by_rows(&mut px, *w, |first, rows| {
            for (y, row) in rows.chunks_exact_mut(*w).enumerate() {
                mask.cover(first + y, row);
            }
        });
        Some(Sheet { w: *w, h: *h, px })
    }
}

/// A piece of a row of the result, from pixel `x` of row `y` on: what `map` leads there from the photo.
pub fn cut(photo: &Sheet, map: &Map, level: bool, (x, y): (usize, usize), row: &mut [[u8; 3]]) {
    let start = map.from((x as f32 + 0.5, y as f32 + 0.5));
    let step = map.way_back((1., 0.));
    for (x, out) in row.iter_mut().enumerate() {
        let p = (start.0 + step.0 * x as f32, start.1 + step.1 * x as f32);
        // As long as the photo is level, every pixel of the result is one of the photo.
        let colour = if level { photo.px[(p.1 as usize).min(photo.h - 1) * photo.w + (p.0 as usize).min(photo.w - 1)] } else { photo.sharp(p) };
        *out = channels(colour);
    }
}

#[cfg(test)]
pub mod tests {
    use super::super::place::Frame;
    use super::*;

    /// A photo in which every pixel says where it is.
    pub fn numbered(w: u32, h: u32) -> DynamicImage {
        DynamicImage::ImageRgb8(image::RgbImage::from_fn(w, h, |x, y| image::Rgb([x as u8, y as u8, (x / 256 * 16 + y / 256) as u8])))
    }

    #[test]
    fn mixing_goes_from_one_pixel_to_the_other() {
        let (a, b) = (pixel(0, 100, 255), pixel(255, 200, 0));
        assert_eq!((mix(a, b, 0), mix(a, b, 256)), (a, b));
        assert_eq!(channels(mix(a, b, 128)), [128, 150, 128]);
    }

    #[test]
    fn halves_are_averages() {
        let photo = Photo::of(DynamicImage::ImageRgb8(image::RgbImage::from_fn(1025, 600, |x, y| image::Rgb([if x % 2 == 0 { 0 } else { 200 }, if y % 2 == 0 { 40 } else { 80 }, 9]))));
        assert_eq!(photo.sheets.iter().map(|s| (s.w, s.h)).collect::<Vec<_>>(), [(1025, 600), (513, 300), (257, 150), (129, 75)]);
        assert_eq!(channels(photo.sheets[1].px[513 * 7 + 9]), [100, 60, 9]);
        // One pixel of the screen never stands for more than two of the sheet it is taken from.
        for (most, side) in [(0.2, 1.), (1., 1.), (1.9, 1.), (2., 2.), (5., 4.), (500., 8.)] {
            assert_eq!(photo.sheet(most).1, side);
        }
    }

    #[test]
    fn what_is_transparent_becomes_white() {
        let photo = Photo::of(DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(2, 1, image::Rgba([10, 20, 30, 0]))));
        assert_eq!(channels(photo.sheets[0].px[0]), [255; 3]);
        let photo = Photo::of(DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(2, 1, image::Rgba([10, 20, 30, 255]))));
        assert_eq!(channels(photo.sheets[0].px[0]), [10, 20, 30]);
    }

    #[test]
    fn the_screen_shows_what_the_result_will_be() {
        let photo = Photo::of(numbered(300, 200));
        for quarters in 0..4 {
            for mirrored in [false, true] {
                let pose = Pose { mirrored, quarters, angle: 0. };
                let frame = Frame { middle: (120., 80.), size: pose.turned((100., 60.)) };
                let area = frame.sides(photo.size(), pose);
                let size = (frame.size.0 as u32, frame.size.1 as u32);
                let shown = photo.show(&Sight { pose, area, size }, &Mask::default());
                let map = Map::new(pose, photo.size(), 1., (-area[0], -area[1]));
                for y in 0..size.1 as usize {
                    let mut row = vec![[0; 3]; size.0 as usize];
                    cut(photo.whole(), &map, true, (0, y), &mut row);
                    let shown = &shown.as_chunks::<4>().0[y * size.0 as usize..][..size.0 as usize];
                    assert!(row.iter().zip(shown).all(|(a, b)| *a == [b[2], b[1], b[0]] && b[3] == 255), "{pose:?} in row {y}");
                }
            }
        }
    }

    #[test]
    fn a_run_is_what_its_spots_are_one_by_one() {
        let photo = Photo::of(numbered(300, 200));
        for angle in [0., 13., -40.] {
            let step = Pose { angle, ..Pose::default() }.back((1.3, 0.));
            let mut row = [[0; 4]; 60];
            photo.whole().run((120.2, 100.7), step, &mut row);
            for (x, got) in row.iter().enumerate() {
                let wanted = photo.whole().soft((120.2 + step.0 * x as f32, 100.7 + step.1 * x as f32)).to_le_bytes();
                assert!(got.iter().zip(wanted).all(|(a, b)| a.abs_diff(b) <= 1), "{angle}, {x}: {got:?} {wanted:?}");
            }
        }
        assert_eq!(stays(0., 1., 2., 5., 10), (2, 6));
        assert_eq!(stays(10., -2., 3., 7., 10), (2, 4));
        assert_eq!((stays(4., 0., 3., 7., 10), stays(9., 0., 3., 7., 10), stays(-90., 1., 3., 7., 10)), ((0, 10), (0, 0), (10, 10)));
    }

    #[test]
    fn beside_a_photo_that_leans_there_is_nothing() {
        let photo = Photo::of(numbered(300, 200));
        let sight = Sight { pose: Pose { angle: 20., ..Pose::default() }, area: [-150., -100., 150., 100.], size: (300, 200) };
        let shown = photo.show(&sight, &Mask::default());
        let opacity = |x: usize, y: usize| shown[(y * 300 + x) * 4 + 3];
        assert_eq!((opacity(299, 0), opacity(150, 100), opacity(0, 199)), (0, 255, 0));
    }

    #[test]
    fn straightened_pixels_come_from_where_they_were() {
        let photo = Photo::of(numbered(250, 200));
        let pose = Pose { angle: -12., ..Pose::default() };
        let map = Map::new(pose, photo.size(), 1., (50., 40.));
        for (x, y) in [(3usize, 5usize), (50, 40), (90, 70)] {
            let mut one = [[0; 3]];
            cut(photo.whole(), &map, false, (x, y), &mut one);
            let p = map.from((x as f32 + 0.5, y as f32 + 0.5));
            assert!((f32::from(one[0][0]) + 0.5 - p.0).abs() < 1.01 && (f32::from(one[0][1]) + 0.5 - p.1).abs() < 1.01, "{one:?} at {p:?}");
        }
    }
}
