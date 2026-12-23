//! The finished picture: what is in the frame, with the marks drawn on it, as a new file.
//!
//! The marks become an SVG, made from the same way of the pen as the paths on the screen, so the two look alike.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use gpui::{DevicePixels, SvgRenderer, SvgSize, size};
use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder, RgbImage};
use parking_lot::Mutex;

use super::jpeg;
use super::letters::{self, Block};
use super::marks::{Edits, Mark, SOFT, Step};
use super::photo::{Photo, by_rows, cut};
use super::place::{Map, P, Pose, Sides};
use super::veil::Veil;

/// The marks are drawn piece by piece, so that a large photo does not need its own size in memory once more.
const TILE: usize = 2048;
const BAND: usize = 256;
/// A picture that came without loss leaves without loss, unless that would take long and make a huge file.
const EXACT: u32 = 16_000_000;
/// It is made smaller once more when it is sent; this first time nothing of it should be seen.
const QUALITY: u8 = 93;

/// One mark as part of an SVG in the pixels of the target, and where it is there.
struct Drawn {
    svg: String,
    place: Sides,
}

/// The way of a pen as SVG writes it, in the photo.
fn way(steps: &[Step], closed: bool) -> String {
    let mut out = String::new();
    for step in steps {
        // Writing to a string cannot fail.
        let _ = match step {
            Step::Move(p) => write!(out, "M{:.2} {:.2}", p.0, p.1),
            Step::Line(p) => write!(out, "L{:.2} {:.2}", p.0, p.1),
            Step::Curve(by, p) => write!(out, "Q{:.2} {:.2} {:.2} {:.2}", by.0, by.1, p.0, p.1),
        };
    }
    if closed {
        out.push('Z');
    }
    out
}

/// Text in the pixels of a target: the matrix from its block to there, and how far it reaches from its middle.
pub fn lay(block: &Block, right: P, down: P, middle: P) -> (String, P) {
    let (w, h) = (block.width / 2., block.height / 2.);
    let start = (middle.0 - right.0 * w - down.0 * h, middle.1 - right.1 * w - down.1 * h);
    let svg = format!(r#"<g transform="matrix({} {} {} {} {} {})">{}</g>"#, right.0, right.1, down.0, down.1, start.0, start.1, block.svg);
    // Some letters and signs reach out of their line.
    let edge = letters::SIZE * 0.2;
    let reach = |a: f32, b: f32| a.abs() * (w + edge) + b.abs() * (h + edge);
    (svg, (reach(right.0, down.0), reach(right.1, down.1)))
}

fn drawn(mark: &Mark, map: &Map, pose: Pose, renderer: &SvgRenderer) -> Option<Drawn> {
    if let Mark::Text(text) = mark {
        let block = letters::lay_out(&text.words, text.ink, renderer);
        let (along, down) = text.axes(pose);
        let part = text.size / letters::SIZE;
        let long = |v: P| (v.0 * part, v.1 * part);
        let middle = map.to(text.middle);
        let (svg, reach) = lay(&block, long(map.way(along)), long(map.way(down)), middle);
        return Some(Drawn { svg, place: [middle.0 - reach.0, middle.1 - reach.1, middle.0 + reach.0, middle.1 + reach.1] });
    }
    let pen = mark.pen()?;
    let (steps, closed) = mark.steps();
    let edge = pen.width * map.scale() / 2. + 1.;
    let mut place = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    let spots = steps.iter().flat_map(|s| match *s {
        Step::Move(p) | Step::Line(p) => [p, p],
        Step::Curve(by, p) => [by, p],
    });
    for (x, y) in spots.map(|p| map.to(p)) {
        place = [place[0].min(x - edge), place[1].min(y - edge), place[2].max(x + edge), place[3].max(y + edge)];
    }
    let (ink, width, opacity) = (pen.ink, pen.width, if pen.soft { SOFT } else { 1. });
    let Map { right: r, down: d, at } = map;
    let svg = format!(
        r##"<path transform="matrix({} {} {} {} {} {})" fill="none" stroke="#{ink:06x}" stroke-opacity="{opacity}" stroke-width="{width}" stroke-linecap="round" stroke-linejoin="round" d="{}"/>"##,
        r.0, r.1, d.0, d.1, at.0, at.1, way(&steps, closed)
    );
    Some(Drawn { svg, place })
}

/// Lays a drawing over pixels: blue, green, red and opacity over red, green and blue.
fn blend(over: &[u8], below: &mut [[u8; 3]]) {
    for (&[b, g, r, a], out) in over.as_chunks::<4>().0.iter().zip(below).filter(|(o, _)| o[3] > 0) {
        for (new, old) in [r, g, b].into_iter().zip(out) {
            *old = ((u32::from(new) * u32::from(a) + u32::from(*old) * (255 - u32::from(a)) + 127) / 255) as u8;
        }
    }
}

/// Cuts the frame out of the photo and draws the marks on it.
fn compose(photo: &Photo, edits: &Edits, veil: &Veil, renderer: &SvgRenderer) -> Result<RgbImage, String> {
    let (whole, pose) = (photo.size(), edits.pose);
    let (frame, (w, h)) = edits.frame_in(whole, pose).snapped(whole, pose);
    let sides = frame.sides(whole, pose);
    let map = Map::new(pose, whole, 1., (-sides[0], -sides[1]));
    let covered = photo.covered(&veil.mask(edits.hidden()));
    let sheet = covered.as_ref().unwrap_or(photo.whole());
    let marks: Vec<Drawn> = edits.marks.iter().filter_map(|m| drawn(m, &map, pose, renderer)).collect();
    let width = w as usize;
    let mut out = vec![[0u8; 3]; width * h as usize];
    let failed = Mutex::new(None);
    by_rows(&mut out, width, |first, rows| {
        for (i, band) in rows.chunks_mut(BAND * width).enumerate() {
            let (top, high) = (first + i * BAND, band.len() / width);
            for (y, row) in band.chunks_exact_mut(width).enumerate() {
                cut(sheet, &map, pose.is_level(), (0, top + y), row);
            }
            for left in (0..width).step_by(TILE) {
                let wide = TILE.min(width - left);
                let (l, t, r, b) = (left as f32, top as f32, (left + wide) as f32, (top + high) as f32);
                let here: String = marks.iter().filter(|m| m.place[0] < r && m.place[2] > l && m.place[1] < b && m.place[3] > t).map(|m| m.svg.as_str()).collect();
                if here.is_empty() {
                    continue;
                }
                let svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{wide}" height="{high}" viewBox="{l} {t} {wide} {high}">{here}</svg>"#);
                let tile = size(DevicePixels(wide as i32), DevicePixels(high as i32));
                match renderer.parse_svg(svg.as_bytes()).and_then(|svg| renderer.render_parsed(&svg, SvgSize::ExactSize(tile))) {
                    Ok(image) => {
                        let bytes = image.as_bytes(0).unwrap_or_default();
                        for (over, row) in bytes.chunks_exact(wide * 4).zip(band.chunks_exact_mut(width)) {
                            blend(over, &mut row[left..left + wide]);
                        }
                    }
                    Err(error) => *failed.lock() = Some(error.to_string()),
                }
            }
        }
    });
    if let Some(error) = failed.into_inner() {
        log::warn!("drawing on a picture: {error}");
        return Err("What you drew could not be put on the picture. Undo the last step and try again.".into());
    }
    RgbImage::from_raw(w, h, out.into_flattened()).ok_or_else(|| "The picture could not be made.".into())
}

/// Makes the picture and writes it into a folder as a new file. The error is a sentence.
pub fn finish(photo: &Photo, edits: &Edits, veil: &Veil, renderer: &SvgRenderer, folder: &Path) -> Result<PathBuf, String> {
    let picture = compose(photo, edits, veil, renderer)?;
    let exact = photo.exact && picture.width() * picture.height() <= EXACT;
    let bytes = if exact { png(&picture, photo.profile.as_deref()) } else { jpeg::write(&picture, QUALITY, photo.profile.as_deref()) };
    let bytes = bytes.map_err(|error| format!("The picture could not be saved: {error}"))?;
    let name = format!("edited-{}.{}", chrono::Local::now().format("%Y%m%d-%H%M%S%3f"), if exact { "png" } else { "jpg" });
    let path = folder.join(name);
    std::fs::create_dir_all(folder).and_then(|_| std::fs::write(&path, bytes)).map_err(|error| format!("The picture could not be saved: {error}"))?;
    Ok(path)
}

fn png(picture: &RgbImage, profile: Option<&[u8]>) -> image::ImageResult<Vec<u8>> {
    let mut bytes = vec![];
    let mut encoder = PngEncoder::new(&mut bytes);
    if let Some(profile) = profile {
        let _ = encoder.set_icc_profile(profile.to_vec());
    }
    encoder.write_image(picture.as_raw(), picture.width(), picture.height(), ExtendedColorType::Rgb8)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::super::marks::{Pen, Ratio, Text};
    use super::super::photo::tests::numbered;
    use super::super::place::{Frame, far};
    use super::super::veil;
    use super::*;
    use crate::assets::Assets;
    use image::codecs::jpeg::JpegEncoder;
    use image::{DynamicImage, ImageDecoder};
    use std::sync::Arc;

    fn renderer() -> SvgRenderer {
        SvgRenderer::new(Arc::new(Assets))
    }
    fn plain(w: u32, h: u32) -> Photo {
        Photo::of(DynamicImage::ImageRgb8(RgbImage::from_pixel(w, h, image::Rgb([200, 210, 220]))))
    }
    fn made(photo: &Photo, edits: &Edits) -> RgbImage {
        compose(photo, edits, &veil::tests::veil(photo), &renderer()).unwrap()
    }
    const RED: Pen = Pen { width: 10., ink: 0xff0000, soft: false };

    #[test]
    fn nothing_done_changes_no_pixel() {
        let photo = Photo::of(numbered(321, 200));
        assert_eq!(made(&photo, &Edits::default()).as_raw(), numbered(321, 200).as_rgb8().unwrap().as_raw());
    }

    #[test]
    fn turns_mirrors_and_frames_give_the_pixels_that_were_there() {
        let (photo, source) = (Photo::of(numbered(321, 200)), numbered(321, 200));
        let mut edits = Edits { frame: Some(Frame { middle: (120., 90.), size: (100., 60.) }), ..Default::default() };
        assert_eq!(made(&photo, &edits), *source.crop_imm(70, 60, 100, 60).as_rgb8().unwrap());
        edits.rotate();
        assert_eq!(made(&photo, &edits), *source.crop_imm(70, 60, 100, 60).rotate90().as_rgb8().unwrap());
        edits.flip();
        assert_eq!(made(&photo, &edits), *source.crop_imm(70, 60, 100, 60).rotate90().fliph().as_rgb8().unwrap());
        edits.rotate();
        assert_eq!(made(&photo, &edits), *source.crop_imm(70, 60, 100, 60).rotate90().fliph().rotate90().as_rgb8().unwrap());
    }

    #[test]
    fn a_straightened_result_has_no_empty_corners() {
        let photo = plain(300, 200);
        for angle in [-45., -10., 3.5, 45.] {
            let mut edits = Edits::default();
            edits.pose.angle = angle;
            let result = made(&photo, &edits);
            assert!(result.width() < 300 && result.height() < 200);
            assert!(result.pixels().all(|p| p.0 == [200, 210, 220]), "{angle}");
        }
        let mut edits = Edits::default();
        edits.choose(Ratio::Square, photo.size());
        assert_eq!(made(&photo, &edits).dimensions(), (200, 200));
    }

    #[test]
    fn marks_are_where_they_were_drawn_however_the_photo_lies() {
        let photo = plain(300, 200);
        let line = Mark::Line { points: vec![(60., 50.), (140., 50.)], pen: RED };
        let mut edits = Edits { marks: vec![Arc::new(line)], ..Default::default() };
        let is_red = |p: &image::Rgb<u8>| p.0 == [255, 0, 0];
        for turn in 0..8 {
            let result = made(&photo, &edits);
            let map = Map::new(edits.pose, photo.size(), 1., (result.width() as f32 / 2., result.height() as f32 / 2.));
            for (spot, red) in [((62., 50.), true), ((138., 52.), true), ((100., 47.), true), ((100., 58.), false), ((50., 50.), false), ((200., 150.), false)] {
                let q = map.to(spot);
                assert_eq!(is_red(result.get_pixel(q.0 as u32, q.1 as u32)), red, "{spot:?} after {turn} turns");
            }
            if turn == 3 { edits.flip() } else { edits.rotate() }
        }
    }

    #[test]
    fn a_marker_lets_the_photo_shine_through() {
        let photo = plain(100, 100);
        let there = [10., 30., 50., 70., 90., 70., 50., 30., 10.].map(|x| (x, 50.)).to_vec();
        let line = Mark::Line { points: there, pen: Pen { width: 30., ink: 0, soft: true } };
        let result = made(&photo, &Edits { marks: vec![Arc::new(line)], ..Default::default() });
        // Also where it went over itself: one stroke is one layer.
        let [r, _, _] = result.get_pixel(50, 50).0;
        assert!(r.abs_diff((200. * (1. - SOFT)) as u8) <= 2, "{r}");
    }

    #[test]
    fn a_large_drawing_has_no_seams() {
        // Wider and higher than a piece it is drawn in.
        let photo = plain(TILE as u32 + 300, BAND as u32 * 3);
        let line = Mark::Line { points: vec![(100., 100.), (TILE as f32 + 250., 700.)], pen: Pen { width: 60., ..RED } };
        let result = made(&photo, &Edits { marks: vec![Arc::new(line)], ..Default::default() });
        for i in 0..=400 {
            let share = i as f32 / 400.;
            let p = (100. + (TILE as f32 + 150.) * share, 100. + 600. * share);
            assert_eq!(result.get_pixel(p.0 as u32, p.1 as u32).0, [255, 0, 0], "at {p:?}");
        }
    }

    #[test]
    fn text_is_in_the_middle_of_its_place() {
        let photo = plain(400, 200);
        let text = Text { words: "Hoi\nHH".into(), middle: (200., 100.), size: 40., ink: 0x0000ff, pose: Pose::default() };
        let mut edits = Edits { marks: vec![Arc::new(Mark::Text(text))], ..Default::default() };
        let middle = |result: &RgbImage| {
            let blue: Vec<P> = result.enumerate_pixels().filter(|(_, _, p)| p.0 == [0, 0, 255]).map(|(x, y, _)| (x as f32, y as f32)).collect();
            assert!(blue.len() > 400, "{} pixels", blue.len());
            let side = |f: fn(&P) -> f32| (blue.iter().map(f).fold(f32::MAX, f32::min) + blue.iter().map(f).fold(0., f32::max)) / 2.;
            (side(|p| p.0), side(|p| p.1))
        };
        assert!(far(middle(&made(&photo, &edits)), (200., 100.)) < 5.);
        // Held before a mirror it stays where it is in the photo, and can still be read: the dot is last.
        edits.retouch(0, |t| (t.words, t.middle) = ("W.".into(), (100., 100.)));
        edits.flip();
        let result = made(&photo, &edits);
        assert!(far(middle(&result), (300., 100.)) < 5.);
        let blue = |x: std::ops::Range<u32>| x.flat_map(|x| (0..200).map(move |y| (x, y))).filter(|(x, y)| result.get_pixel(*x, *y).0 == [0, 0, 255]).count();
        assert!(blue(270..300) > blue(300..330));
    }

    #[test]
    fn numbers_that_were_hidden_are_not_in_the_file() {
        let folder = std::env::temp_dir().join(format!("tern-editor-{}", std::process::id()));
        let results: Vec<_> = [0u32, 0x9e37_79b9, 0xffff_ffff]
            .into_iter()
            .map(|code| {
                let photo = veil::tests::written(code);
                let veil = veil::tests::veil(&photo);
                let hidden = veil.touched((205., 300.), (515., 300.), 14.);
                // Straightened, every pixel is mixed from sixteen around it, also right beside what is hidden.
                let edits = Edits { pose: Pose { angle: 4., ..Default::default() }, marks: vec![Arc::new(Mark::Hidden(hidden))], ..Default::default() };
                std::fs::read(finish(&photo, &edits, &veil, &renderer(), &folder).unwrap()).unwrap()
            })
            .collect();
        std::fs::remove_dir_all(&folder).unwrap();
        assert!(results[0].len() > 1000 && results.iter().all(|r| *r == results[0]));
    }

    /// A photo as a phone writes it: lying on its side, with the place it was taken at.
    fn phone(folder: &Path) -> PathBuf {
        let mut bytes = vec![];
        let mut encoder = JpegEncoder::new_with_quality(&mut bytes, 95);
        // Little endian, one directory: turned by a quarter, and a name of the camera to look for.
        let mut exif = b"II*\0\x08\0\0\0\x02\0\x0f\x01\x02\0\x0a\0\0\0\x26\0\0\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0".to_vec();
        exif.extend(b"SecretCam\0");
        encoder.set_exif_metadata(exif).unwrap();
        encoder.set_icc_profile(b"a profile of colours".to_vec()).unwrap();
        let picture = RgbImage::from_fn(80, 40, |x, _| image::Rgb(if x < 40 { [230, 20, 20] } else { [20, 20, 230] }));
        encoder.write_image(&picture, 80, 40, ExtendedColorType::Rgb8).unwrap();
        std::fs::create_dir_all(folder).unwrap();
        let path = folder.join("phone.jpg");
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn the_file_stands_upright_and_says_nothing_about_the_camera() {
        let folder = std::env::temp_dir().join(format!("tern-editor-phone-{}", std::process::id()));
        let source = phone(&folder);
        let before = std::fs::read(&source).unwrap();
        assert!(before.windows(9).any(|w| w == b"SecretCam"));
        let photo = Photo::read(&source).unwrap();
        assert_eq!(photo.size(), (40., 80.));
        let path = finish(&photo, &Edits::default(), &Veil::new(&photo), &renderer(), &folder).unwrap();
        let (after, name) = (std::fs::read(&path).unwrap(), path.file_name().unwrap().to_string_lossy().into_owned());
        let mut decoder = image::ImageReader::open(&path).unwrap().into_decoder().unwrap();
        let (turn, profile) = (decoder.orientation().unwrap(), decoder.icc_profile().unwrap());
        let result = DynamicImage::from_decoder(decoder).unwrap().to_rgb8();
        // The photo itself is as it was.
        assert_eq!(std::fs::read(&source).unwrap(), before);
        std::fs::remove_dir_all(&folder).unwrap();
        assert!(name.starts_with("edited-") && name.ends_with(".jpg"), "{name}");
        assert!(!after.windows(9).any(|w| w == b"SecretCam") && !after.windows(4).any(|w| w == b"Exif"));
        assert_eq!((result.dimensions(), turn), ((40, 80), image::metadata::Orientation::NoTransforms));
        assert_eq!(profile.as_deref(), Some(b"a profile of colours".as_slice()));
        assert!(result.get_pixel(20, 10).0[0] > 200 && result.get_pixel(20, 70).0[2] > 200, "what was on the left is on top");
    }

    #[test]
    fn a_screenshot_stays_exact() {
        let folder = std::env::temp_dir().join(format!("tern-editor-exact-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let source = folder.join("screen.png");
        numbered(120, 90).save(&source).unwrap();
        let photo = Photo::read(&source).unwrap();
        let path = finish(&photo, &Edits::default(), &Veil::new(&photo), &renderer(), &folder).unwrap();
        let result = image::open(&path).unwrap().to_rgb8();
        assert!(path.extension().is_some_and(|e| e == "png"));
        assert!(Photo::read(&folder.join("none.jpg")).is_err_and(|e| e.contains("could not be opened")));
        std::fs::write(folder.join("words.jpg"), "no picture").unwrap();
        assert!(Photo::read(&folder.join("words.jpg")).is_err_and(|e| e.contains("JPEG or PNG")));
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(result, *numbered(120, 90).as_rgb8().unwrap());
    }

    /// Prints how long a photo of 24 million pixels takes. `cg.sh tst measured -- --ignored --nocapture`
    #[test]
    #[ignore = "measures"]
    fn a_large_photo_is_measured() {
        let time = |what: &str, since: std::time::Instant| println!("{what}: {:.1} ms", since.elapsed().as_secs_f32() * 1000.);
        let source = DynamicImage::ImageRgb8(RgbImage::from_fn(6000, 4000, |x, y| image::Rgb([(x / 24) as u8, (y / 16) as u8, ((x ^ y) & 255) as u8])));
        let start = std::time::Instant::now();
        let photo = Photo::of(source);
        time("levels", start);
        let start = std::time::Instant::now();
        let veil = Veil::new(&photo);
        time("averages of the cells", start);
        for angle in [0., 7.] {
            let pose = Pose { angle, ..Default::default() };
            let start = std::time::Instant::now();
            let sight = super::super::photo::Sight { pose, area: [-3000., -2000., 3000., 2000.], size: (1500, 1000) };
            assert!(!photo.show(&sight, &Default::default()).is_empty());
            time(&format!("shown at {angle} degrees"), start);
        }
        let points = |n: usize| (0..300).map(|i| (i as f32 * 19., 2000. + (i as f32 * 0.2 + n as f32).sin() * 1500.)).collect();
        let marks: Vec<_> = (0..40).map(|n| Arc::new(Mark::Line { points: points(n), pen: RED })).collect();
        let (start, map) = (std::time::Instant::now(), Map::new(Pose::default(), photo.size(), 0.2, (600., 400.)));
        assert!(marks.iter().all(|m| super::super::stage::path(m, &map).is_some()));
        time("40 lines bent for the screen", start);
        for angle in [0., 7.] {
            let edits = Edits { pose: Pose { angle, ..Default::default() }, marks: marks.clone(), ..Default::default() };
            let start = std::time::Instant::now();
            let result = compose(&photo, &edits, &veil, &renderer()).unwrap();
            time(&format!("composed at {angle} degrees with 40 lines"), start);
            let start = std::time::Instant::now();
            let bytes = jpeg::write(&result, QUALITY, None).unwrap();
            time(&format!("written as a JPEG of {} KB", bytes.len() / 1024), start);
        }
    }
}
