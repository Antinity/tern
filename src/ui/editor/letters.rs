//! Text as a drawing: the letters as outlines, so that they can lean, be of any size and look the same on the
//! screen and in the result.
//!
//! The letters come from Inter, which is built in, and the emoji from the chosen set. What Inter lacks, such as
//! Hindi or Chinese, is left to the fonts of Windows and to the renderer, which knows how to set it.

use std::borrow::Cow;
use std::fmt::Write as _;
use std::ops::Range;
use std::sync::LazyLock;

use gpui::{SvgRenderer, SvgTextFont};
use harfrust::{BufferFlags, FontRef, ShaperData, UnicodeBuffer};
use ttf_parser::GlyphId;
use unicode_segmentation::UnicodeSegmentation as _;

use crate::assets::Assets;
use crate::emoji::{self, pack::Outline};
use crate::ui::kit::{each_emoji, is_rtl};

/// The letters are laid out this large. Everything else is a matter of scale.
pub const SIZE: f32 = 100.;
/// From one line to the next, for letters of size 1.
pub const LINE: f32 = 1.25;
/// The place an emoji gets, and the middle of a capital letter, where it is centred. As everywhere in the app.
const PLACE: f32 = 1.28;
const MIDDLE: f32 = 0.364;
/// The font of Windows that has a letter which Inter lacks. Without a name the renderer takes the first one it finds,
/// which may be one without bold letters; when this one is not there it does so anyway.
fn family(c: char) -> &'static str {
    match u32::from(c) {
        0x0900..=0x0dff | 0xa8e0..=0xa8ff => "Nirmala UI",
        0x0e00..=0x0eff | 0x1780..=0x17ff => "Leelawadee UI",
        0x1100..=0x11ff | 0x3130..=0x318f | 0xac00..=0xd7af => "Malgun Gothic",
        0x3040..=0x30ff => "Yu Gothic UI",
        0x2e80..=0x9fff | 0xf900..=0xfaff | 0xff00..=0xffef | 0x20000..=0x3ffff => "Microsoft YaHei UI",
        _ => "Segoe UI",
    }
}
fn other(family: &str) -> SvgTextFont<'_> {
    SvgTextFont { family, size: SIZE, weight: "600", style: "normal" }
}

struct Font {
    data: Cow<'static, [u8]>,
    shaper: ShaperData,
}

static INTER: LazyLock<Option<Font>> = LazyLock::new(|| {
    let data = Assets::get("fonts/Inter-SemiBold.ttf")?.data;
    let shaper = ShaperData::new(&FontRef::from_index(&data, 0).ok()?);
    Some(Font { data, shaper })
});

/// Text as part of an SVG, with its upper left corner at 0 and letters of [`SIZE`].
pub struct Block {
    pub width: f32,
    pub height: f32,
    pub svg: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Letters,
    /// Not in Inter, but in this family.
    Other(&'static str),
    Emoji,
}

/// Cuts a line where another font takes over.
fn pieces(line: &str, knows: impl Fn(char) -> bool) -> Vec<(Range<usize>, Kind)> {
    let emoji = each_emoji(line);
    let mut out: Vec<(Range<usize>, Kind)> = vec![];
    for (at, sign) in line.grapheme_indices(true) {
        let range = at..at + sign.len();
        let kind = match () {
            _ if emoji.contains(&range) => Kind::Emoji,
            // A space or a comma stays with what it follows, or words would be set one by one.
            _ if sign.chars().all(|c| c.is_ascii() && !c.is_ascii_alphanumeric()) => match out.last() {
                Some((_, other @ Kind::Other(_))) => *other,
                _ => Kind::Letters,
            },
            _ if sign.chars().all(&knows) => Kind::Letters,
            _ => Kind::Other(sign.chars().next().map_or("Segoe UI", family)),
        };
        match out.last_mut() {
            Some((last, k)) if *k == kind && kind != Kind::Emoji => last.end = range.end,
            _ => out.push((range, kind)),
        }
    }
    out
}

/// Appends the outlines of some letters and tells how wide they are.
fn letters(text: &str, at: (f32, f32), font: &Font, face: &ttf_parser::Face, path: Option<&mut String>) -> f32 {
    let Ok(reference) = FontRef::from_index(&font.data, 0) else { return 0. };
    let mut buffer = UnicodeBuffer::new();
    buffer.push_str(text);
    buffer.set_flags(BufferFlags::BEGINNING_OF_TEXT | BufferFlags::END_OF_TEXT);
    buffer.guess_segment_properties();
    let shaped = font.shaper.shaper(&reference).build().shape(buffer, Default::default());
    let scale = SIZE / f32::from(face.units_per_em());
    let wide = shaped.glyph_positions().iter().map(|p| p.x_advance as f32).sum::<f32>() * scale;
    if let Some(path) = path {
        let mut x = at.0;
        for (glyph, place) in shaped.glyph_infos().iter().zip(shaped.glyph_positions()) {
            let at = (x + place.x_offset as f32 * scale, at.1 - place.y_offset as f32 * scale);
            face.outline_glyph(GlyphId(glyph.glyph_id as u16), &mut Outline { path: &mut *path, at, scale });
            x += place.x_advance as f32 * scale;
        }
    }
    wide
}

fn escaped(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// Lays out text, line by line. `ink` is its colour, 0xrrggbb.
pub fn lay_out(text: &str, ink: u32, renderer: &SvgRenderer) -> Block {
    set(text, Some(ink), renderer)
}
/// How wide and high text of size 1 is.
pub fn measure(text: &str, renderer: &SvgRenderer) -> (f32, f32) {
    let block = set(text, None, renderer);
    (block.width / SIZE, block.height / SIZE)
}

/// Whether there are letters in it that Inter lacks.
pub fn is_foreign(text: &str) -> bool {
    let face = INTER.as_ref().filter(|_| !text.is_ascii()).and_then(|font| ttf_parser::Face::parse(&font.data, 0).ok());
    face.is_some_and(|face| text.split('\n').any(|line| pieces(line, |c| face.glyph_index(c).is_some()).iter().any(|(_, kind)| matches!(kind, Kind::Other(_)))))
}

fn set(text: &str, ink: Option<u32>, renderer: &SvgRenderer) -> Block {
    let empty = Block { width: 0., height: 0., svg: String::new() };
    let Some(font) = INTER.as_ref() else { return empty };
    let Ok(face) = ttf_parser::Face::parse(&font.data, 0) else { return empty };
    let knows = |c: char| face.glyph_index(c).is_some();
    let lines: Vec<Vec<(&str, Kind, f32)>> = text
        .split('\n')
        .map(|line| {
            let mut pieces: Vec<_> = pieces(line, knows)
                .into_iter()
                .map(|(range, kind)| {
                    let piece = &line[range];
                    let wide = match kind {
                        Kind::Letters => letters(piece, (0., 0.), font, &face, None),
                        Kind::Other(family) => renderer.measure_text_width(piece, &other(family)).unwrap_or_default(),
                        Kind::Emoji => PLACE * SIZE,
                    };
                    (piece, kind, wide)
                })
                .collect();
            if is_rtl(line) {
                pieces.reverse();
            }
            pieces
        })
        .collect();
    let wide = |line: &[(&str, Kind, f32)]| line.iter().map(|p| p.2).sum::<f32>();
    let width = lines.iter().map(|l| wide(l)).fold(0f32, f32::max);
    let height = lines.len() as f32 * LINE * SIZE;
    let Some(ink) = ink else { return Block { width, height, ..empty } };

    // Where a text field puts the feet of its letters: the line is as much above them as below.
    let scale = SIZE / f32::from(face.units_per_em());
    let feet = (LINE * SIZE + f32::from(face.ascender()) * scale + f32::from(face.descender()) * scale) / 2.;
    let (mut path, mut rest) = (String::new(), String::new());
    for (i, (line, source)) in lines.iter().zip(text.split('\n')).enumerate() {
        let mut x = if is_rtl(source) { width - wide(line) } else { 0. };
        let y = i as f32 * LINE * SIZE + feet;
        for (piece, kind, wide) in line {
            match kind {
                Kind::Letters => {
                    letters(piece, (x, y), font, &face, Some(&mut path));
                }
                Kind::Other(family) => {
                    let weight = other(family).weight;
                    let piece = escaped(piece);
                    let _ = write!(rest, r##"<text x="{x:.2}" y="{y:.2}" font-family="{family}" font-weight="{weight}" font-size="{SIZE}" xml:space="preserve" fill="#{ink:06x}">{piece}</text>"##);
                }
                Kind::Emoji => {
                    if let Some(drawing) = emoji::drawing(piece, renderer) {
                        let scale = emoji::SIDE * SIZE / emoji::pack::SQUARE;
                        let _ = write!(rest, r#"<g transform="translate({:.2} {:.2}) scale({scale})">{drawing}</g>"#, x + PLACE * SIZE / 2., y - MIDDLE * SIZE);
                    }
                }
            }
            x += wide;
        }
    }
    Block { width, height, svg: format!(r##"<path fill="#{ink:06x}" d="{path}"/>{rest}"##) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn renderer() -> SvgRenderer {
        SvgRenderer::new(Arc::new(Assets))
    }

    #[test]
    fn a_line_is_cut_where_another_font_takes_over() {
        let latin = |c: char| c.is_ascii() || ('À'..='ÿ').contains(&c);
        let kinds = |line: &str| pieces(line, latin).into_iter().map(|(r, k)| (line[r].to_owned(), k)).collect::<Vec<_>>();
        let of = |all: &[(&str, Kind)]| all.iter().map(|(t, k)| (t.to_string(), *k)).collect::<Vec<_>>();
        assert_eq!(kinds("Hé, you"), of(&[("Hé, you", Kind::Letters)]));
        assert_eq!(kinds("ok 👋🏽👍 done"), of(&[("ok ", Kind::Letters), ("👋🏽", Kind::Emoji), ("👍", Kind::Emoji), (" done", Kind::Letters)]));
        assert_eq!(kinds("नमस्ते दुनिया ok"), of(&[("नमस्ते दुनिया ", Kind::Other("Nirmala UI")), ("ok", Kind::Letters)]));
        assert_eq!(kinds("你好, שלום"), of(&[("你好, ", Kind::Other("Microsoft YaHei UI")), ("שלום", Kind::Other("Segoe UI"))]));
        assert!(kinds("").is_empty());
    }

    #[test]
    fn text_is_as_wide_as_its_letters_and_as_high_as_its_lines() {
        let renderer = renderer();
        let (one, high) = measure("Hello", &renderer);
        assert!((2. ..3.2).contains(&one) && high == LINE, "{one}");
        let (two, higher) = measure("Hello\nHello Hello", &renderer);
        assert!(two > one * 2. && higher == LINE * 2.);
        // An emoji takes the same place as in a message.
        assert!((measure("Hello👍", &renderer).0 - one - PLACE).abs() < 0.001);
        // Inter moves some letters closer together.
        assert!(measure("AVAVA", &renderer).0 < measure("A", &renderer).0 * 3. + measure("V", &renderer).0 * 2. - 0.05);
        assert_eq!(measure("", &renderer), (0., LINE));
    }

    #[test]
    fn letters_are_drawn_where_they_belong() {
        let renderer = renderer();
        let block = lay_out("Il", 0xff0000, &renderer);
        let (w, h) = (block.width.ceil(), block.height);
        let svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}">{}</svg>"#, block.svg);
        let image = renderer.render_parsed(&renderer.parse_svg(svg.as_bytes()).unwrap(), 0.5).unwrap();
        let (size, bytes) = (image.size(0), image.as_bytes(0).unwrap());
        let (w, h) = (size.width.0 as usize, size.height.0 as usize);
        let rows: Vec<usize> = (0..h).filter(|y| (0..w).any(|x| bytes[(y * w + x) * 4 + 3] > 128)).collect();
        // Capitals are 0.727 of the size high, and the middle of the line is about the middle of the letters.
        assert!((70..=80).contains(&rows.len()), "{} rows", rows.len());
        assert!((rows[0] + rows[rows.len() - 1]).abs_diff(h) < 12, "{rows:?} of {h}");
        let red = bytes.as_chunks::<4>().0.iter().filter(|p| p[3] == 255).all(|p| p[..3] == [0, 0, 255]);
        assert!(red, "blue, green, red");
    }

    #[test]
    fn emoji_are_drawn_from_the_chosen_set() {
        let renderer = renderer();
        let block = lay_out("👍", 0, &renderer);
        assert!(block.svg.matches("<path").count() > 2, "{}", block.svg);
        // What stands for something in XML is not taken for it.
        assert!(escaped("a<b & c>\u{1}") == "a&lt;b &amp; c&gt;");
    }
}
