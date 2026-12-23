//! One set of emoji: a font with outlines, a font with pictures, or a folder of pictures.
//!
//! The toolkit draws colour outlines (COLR version 0) and nothing else, so pictures in fonts are taken
//! out here and drawn as pictures. Whether a set has an emoji is decided by shaping it: it has to come
//! out as exactly one glyph with colours, or its pieces would be drawn beside each other.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::Context as _;
use gpui::{SharedString, SvgRenderer};
use harfrust::{BufferFlags, FontRef, ShaperData, UnicodeBuffer};
use image::{Rgba, RgbaImage, imageops};
use parking_lot::Mutex;
use ttf_parser::{GlyphId, RasterImageFormat, RawFace, Tag};

/// The longest a folder is searched: a pack has about 4000 files, or a few times that in several sizes.
const MOST_FILES: usize = 40_000;

pub struct Pack {
    kind: Kind,
    /// What was found out about each emoji; shaping is cheap but not free.
    known: Mutex<HashMap<Box<str>, Option<Found>>>,
}

enum Kind {
    Outlines { face: Face, family: SharedString, frame: Frame },
    Pictures(Face),
    Folder(HashMap<String, PathBuf>),
}

/// What an emoji is in a set: the glyph of a font, or the name in a folder.
#[derive(Clone, Debug, PartialEq)]
enum Found {
    Glyph(u16),
    Name(String),
}

/// Where a font puts its artwork, in units of the font size: the middle, measured from the start of
/// the baseline, and the longer side.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub x: f32,
    pub y: f32,
    pub side: f32,
}

/// What a font can be used for, read from its list of tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Colours {
    Outlines,
    Pictures,
    /// Only in a form nothing here can draw: SVG drawings or COLR version 1.
    Foreign,
    None,
}

pub fn colours(data: &[u8]) -> Option<Colours> {
    let raw = RawFace::parse(data, 0).ok()?;
    let has = |tag: &[u8; 4]| raw.table(Tag::from_bytes(tag));
    // A newer table may still carry the simple outlines beside the elaborate ones.
    let simple = has(b"COLR").and_then(|t| t.get(2..4)).is_some_and(|n| n != [0, 0]);
    Some(match () {
        _ if simple && has(b"CPAL").is_some() => Colours::Outlines,
        _ if (has(b"CBDT").is_some() && has(b"CBLC").is_some()) || has(b"sbix").is_some() => Colours::Pictures,
        _ if has(b"COLR").is_some() || has(b"SVG ").is_some() => Colours::Foreign,
        _ => Colours::None,
    })
}

/// The names a font answers to.
fn is_called(data: &[u8], names: &[&str]) -> bool {
    ttf_parser::Face::parse(data, 0)
        .is_ok_and(|f| f.names().into_iter().filter(|n| n.name_id == 1).filter_map(|n| n.to_string()).any(|n| names.contains(&n.as_str())))
}

// ---- fonts ------------------------------------------------------------------------------------

enum Bytes {
    /// Apple's font has a quarter of a gigabyte; only the pages that are looked at are ever read.
    Mapped(memmap2::Mmap),
    Held(Cow<'static, [u8]>),
}

impl std::ops::Deref for Bytes {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Bytes::Mapped(m) => m,
            Bytes::Held(b) => b,
        }
    }
}

struct Face {
    bytes: Bytes,
    shaper: ShaperData,
}

impl Face {
    fn new(bytes: Bytes) -> anyhow::Result<Self> {
        ttf_parser::Face::parse(&bytes, 0).context("not a font")?;
        let shaper = ShaperData::new(&FontRef::from_index(&bytes, 0).map_err(|e| anyhow::anyhow!("not a font: {e}"))?);
        Ok(Self { bytes, shaper })
    }

    /// The one glyph a text turns into, if it does.
    fn shape(&self, text: &str) -> Option<u16> {
        let font = FontRef::from_index(&self.bytes, 0).ok()?;
        let mut buffer = UnicodeBuffer::new();
        buffer.push_str(text);
        buffer.set_flags(BufferFlags::BEGINNING_OF_TEXT | BufferFlags::END_OF_TEXT | BufferFlags::REMOVE_DEFAULT_IGNORABLES);
        buffer.guess_segment_properties();
        let shaped = self.shaper.shaper(&font).build().shape(buffer, Default::default());
        match shaped.glyph_infos() {
            [one] if one.glyph_id != 0 => u16::try_from(one.glyph_id).ok(),
            _ => None,
        }
    }

    /// Fonts disagree on whether the sign that asks for colour belongs to a sequence, so it is tried
    /// with, and then without.
    fn find(&self, emoji: &str, good: impl Fn(u16) -> bool) -> Option<Found> {
        let bare = plain(emoji);
        let tries = [emoji.to_owned(), bare.clone(), format!("{bare}\u{fe0f}")];
        tries.into_iter().find_map(|text| self.shape(&text).filter(|g| good(*g))).map(Found::Glyph)
    }

    fn table(&self, tag: &[u8; 4]) -> Option<&[u8]> {
        RawFace::parse(&self.bytes, 0).ok()?.table(Tag::from_bytes(tag))
    }

    /// The outlines a glyph is stacked from, and the number of the colour of each.
    fn layers(&self, glyph: u16) -> Vec<(u16, u16)> {
        self.table(b"COLR").and_then(|t| layers(t, glyph)).unwrap_or_default()
    }

    /// A colour of the first palette: red, green, blue and opacity. One that is not there stands for that of the text.
    fn colour(&self, number: u16) -> [u8; 4] {
        let read = |table: &[u8]| {
            let colours = u32::from_be_bytes(table.get(8..12)?.try_into().ok()?) as usize;
            let first = usize::from(u16::from_be_bytes(table.get(12..14)?.try_into().ok()?));
            let at = colours + 4 * (first + usize::from(number));
            let [b, g, r, a] = table.get(at..at + 4)?.try_into().ok()?;
            Some([r, g, b, a])
        };
        self.table(b"CPAL").and_then(read).unwrap_or([0, 0, 0, 255])
    }

    /// The box around the artwork of typical emoji, which they all fill.
    fn frame(&self) -> Option<Frame> {
        let face = ttf_parser::Face::parse(&self.bytes, 0).ok()?;
        let boxes = ["😀", "🟥", "🟢", "🐶", "❤️"]
            .iter()
            .filter_map(|e| self.shape(e))
            .flat_map(|g| self.layers(g))
            .filter_map(|(g, _)| face.glyph_bounding_box(GlyphId(g)));
        let all = boxes.reduce(|a, b| ttf_parser::Rect {
            x_min: a.x_min.min(b.x_min),
            y_min: a.y_min.min(b.y_min),
            x_max: a.x_max.max(b.x_max),
            y_max: a.y_max.max(b.y_max),
        })?;
        let em = f32::from(face.units_per_em());
        let middle = |a: i16, z: i16| (f32::from(a) + f32::from(z)) / 2. / em;
        let long = |a: i16, z: i16| (f32::from(z) - f32::from(a)) / em;
        Some(Frame { x: middle(all.x_min, all.x_max), y: middle(all.y_min, all.y_max), side: long(all.x_min, all.x_max).max(long(all.y_min, all.y_max)) })
    }

    /// The picture of a glyph, from the size next above twice the wanted one: shrinking keeps it crisp.
    fn picture(&self, glyph: u16, px: u16) -> Option<RgbaImage> {
        let face = ttf_parser::Face::parse(&self.bytes, 0).ok()?;
        let found = [px.saturating_mul(2), u16::MAX].into_iter().find_map(|size| {
            face.glyph_raster_image(GlyphId(glyph), size).filter(|p| p.format == RasterImageFormat::PNG && !p.data.is_empty())
        })?;
        Some(image::load_from_memory_with_format(found.data, image::ImageFormat::Png).ok()?.into_rgba8())
    }
}

/// The layers of `glyph` in a COLR table and their colours; the part of version 0, which newer versions kept.
fn layers(colr: &[u8], glyph: u16) -> Option<Vec<(u16, u16)>> {
    let short = |at: usize| Some(u16::from_be_bytes(colr.get(at..at + 2)?.try_into().ok()?));
    let long = |at: usize| Some(u32::from_be_bytes(colr.get(at..at + 4)?.try_into().ok()?) as usize);
    let (count, bases, stack) = (usize::from(short(2)?), long(4)?, long(8)?);
    let (mut low, mut high) = (0, count);
    while low < high {
        let mid = (low + high) / 2;
        let at = bases + 6 * mid;
        match short(at)?.cmp(&glyph) {
            std::cmp::Ordering::Less => low = mid + 1,
            std::cmp::Ordering::Greater => high = mid,
            std::cmp::Ordering::Equal => {
                let (first, n) = (usize::from(short(at + 2)?), usize::from(short(at + 4)?));
                return (first..first + n).map(|i| Some((short(stack + 4 * i)?, short(stack + 4 * i + 2)?))).collect();
            }
        }
    }
    None
}

/// How wide and high an emoji is as part of an SVG (see [`Pack::drawing`]).
pub const SQUARE: f32 = 100.;

/// Writes the outlines of a font, whose heights go up, as a path of an SVG, whose heights go down.
pub struct Outline<'a> {
    pub path: &'a mut String,
    pub at: (f32, f32),
    pub scale: f32,
}
impl Outline<'_> {
    fn put(&mut self, letter: char, points: &[(f32, f32)]) {
        self.path.push(letter);
        for (x, y) in points {
            // Writing to a string cannot fail.
            let _ = write!(self.path, "{:.2} {:.2} ", self.at.0 + x * self.scale, self.at.1 - y * self.scale);
        }
    }
}
impl ttf_parser::OutlineBuilder for Outline<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.put('M', &[(x, y)]);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.put('L', &[(x, y)]);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.put('Q', &[(x1, y1), (x, y)]);
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.put('C', &[(x1, y1), (x2, y2), (x, y)]);
    }
    fn close(&mut self) {
        self.path.push('Z');
    }
}

/// Bytes as a file inside another file takes them.
fn base64(bytes: &[u8]) -> String {
    const SIGNS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for three in bytes.chunks(3) {
        let all = three.iter().fold(0u32, |all, b| all << 8 | u32::from(*b)) << (8 * (3 - three.len()));
        for i in 0..4 {
            out.push(if i > three.len() { '=' } else { SIGNS[(all >> (18 - 6 * i)) as usize & 63] as char });
        }
    }
    out
}

/// The character that stands for a glyph in a font made by [`numbered`].
fn letter(glyph: u16) -> Option<char> {
    char::from_u32(0xF_0000 + u32::from(glyph))
}

/// The font under a family name of its own, with one private character for every glyph. Windows joins
/// some sequences differently than is found out here (a face in clouds came out as a face and a cloud),
/// so what is drawn is the very glyph that was found. The name keeps it apart from fonts that are
/// installed: on some computers a different one is called "Segoe UI Emoji".
fn numbered(font: &[u8], family: &str) -> anyhow::Result<Vec<u8>> {
    let glyphs = ttf_parser::Face::parse(font, 0)?.number_of_glyphs();
    let text: Vec<u8> = family.encode_utf16().flat_map(u16::to_be_bytes).collect();
    let ids = [1u16, 4, 6];
    let mut name = Vec::new();
    for v in [0, ids.len() as u16, 6 + 12 * ids.len() as u16] {
        name.extend(v.to_be_bytes());
    }
    for id in ids {
        for v in [3, 1, 0x409, id, text.len() as u16, 0] {
            name.extend(u16::to_be_bytes(v));
        }
    }
    name.extend(text);

    // One table for all of Unicode, in format 12, with a single group that covers every glyph.
    let mut cmap = Vec::new();
    for v in [0u16, 1, 3, 10, 0, 12, 12, 0] {
        cmap.extend(v.to_be_bytes());
    }
    for v in [28u32, 0, 1, 0xF_0000, 0xF_0000 + u32::from(glyphs) - 1, 0] {
        cmap.extend(v.to_be_bytes());
    }
    replaced(font, &[(b"name", name), (b"cmap", cmap)])
}

/// The font with some of its tables exchanged.
fn replaced(font: &[u8], tables: &[(&[u8; 4], Vec<u8>)]) -> anyhow::Result<Vec<u8>> {
    let count = usize::from(u16::from_be_bytes(font.get(4..6).context("no tables")?.try_into()?));
    let mut out = font.to_vec();
    for (tag, table) in tables {
        let entry = (0..count).map(|i| 12 + 16 * i).find(|&at| font.get(at..at + 4) == Some(tag.as_slice())).context("a table is missing")?;
        out.resize(out.len().next_multiple_of(4), 0);
        let at = u32::try_from(out.len())?;
        out.extend(table);
        out.resize(out.len().next_multiple_of(4), 0);
        let sum = out[at as usize..].as_chunks::<4>().0.iter().fold(0u32, |s, c| s.wrapping_add(u32::from_be_bytes(*c)));
        for (i, v) in [sum, at, table.len() as u32].into_iter().enumerate() {
            out[entry + 4 + 4 * i..entry + 8 + 4 * i].copy_from_slice(&v.to_be_bytes());
        }
    }
    Ok(out)
}

// ---- folders ----------------------------------------------------------------------------------

/// An emoji without the signs that only ask for its coloured form; packs leave them out at will.
pub fn plain(emoji: &str) -> String {
    emoji.chars().filter(|c| *c != '\u{fe0f}').collect()
}

/// The emoji a file is named after: `1f600`, `1F468-200D-1F469`, `emoji_u1f1f3_1f1f1`, `u263a-fe0f`,
/// also with a size behind it.
fn named(stem: &str) -> Option<String> {
    let stem = stem.to_ascii_lowercase();
    let stem = stem.strip_prefix("emoji").unwrap_or(&stem).trim_start_matches(['_', '-', ' ']);
    let mut text = String::new();
    let mut best = None;
    for part in stem.split(['-', '_', ' ', '.']) {
        let digits = part.strip_prefix("u+").or_else(|| part.strip_prefix('u')).unwrap_or(part);
        let Some(c) = (digits.len() >= 2).then(|| u32::from_str_radix(digits, 16).ok()).flatten().and_then(char::from_u32) else { break };
        text.push(c);
        // What follows an emoji without making another one is a size or a version.
        if emojis::get(&text).is_some() || emojis::get(&format!("{text}\u{fe0f}")).is_some() {
            best = Some(plain(&text));
        }
    }
    best
}

fn is_picture(path: &Path) -> bool {
    path.extension().is_some_and(|e| ["png", "webp", "svg"].iter().any(|k| e.eq_ignore_ascii_case(k)))
}

fn index(folder: &Path) -> HashMap<String, PathBuf> {
    let mut found: HashMap<String, (u64, PathBuf)> = HashMap::new();
    let mut open = vec![(folder.to_owned(), 0)];
    let mut seen = 0;
    while let Some((dir, depth)) = open.pop() {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            seen += 1;
            if seen > MOST_FILES {
                break;
            }
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                if depth < 3 {
                    open.push((path, depth + 1));
                }
                continue;
            }
            let Some(emoji) = path.file_stem().filter(|_| is_picture(&path)).and_then(|s| named(&s.to_string_lossy())) else { continue };
            // Of several sizes the largest is the best to shrink.
            let size = entry.metadata().map_or(0, |m| m.len());
            if found.get(&emoji).is_none_or(|(s, _)| *s < size) {
                found.insert(emoji, (size, path));
            }
        }
    }
    found.into_iter().map(|(e, (_, p))| (e, p)).collect()
}

fn read(path: &Path, px: u16, svg: &SvgRenderer) -> Option<RgbaImage> {
    let bytes = std::fs::read(path).ok()?;
    if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg")) {
        return Some(image::load_from_memory(&bytes).ok()?.into_rgba8());
    }
    // Drawn once as it is to learn its size, then as large as needed.
    let first = svg.render_single_frame(&bytes, 1.).ok()?.size(0);
    let scale = f32::from(px) * 2. / (first.width.0.max(first.height.0).max(1)) as f32;
    let drawn = svg.render_single_frame(&bytes, scale).ok()?;
    let size = drawn.size(0);
    let mut picture = RgbaImage::from_raw(size.width.0 as u32, size.height.0 as u32, drawn.as_bytes(0)?.to_vec())?;
    picture.pixels_mut().for_each(|p| p.0.swap(0, 2));
    Some(picture)
}

// ---- both -------------------------------------------------------------------------------------

/// The picture in the middle of a square of `px`, in the order of colours the toolkit wants.
pub fn fitted(picture: &RgbaImage, px: u16) -> RgbaImage {
    let side = f32::from(px.max(1));
    let (w, h) = (picture.width() as f32, picture.height() as f32);
    let scale = side / w.max(h).max(1.);
    let (w, h) = (((w * scale).round() as u32).max(1), ((h * scale).round() as u32).max(1));
    // Colours count by how opaque they are, or the edge would pick up what transparent pixels hide.
    let mut soft = picture.clone();
    soft.pixels_mut().for_each(|p| {
        let a = u16::from(p.0[3]);
        p.0[..3].iter_mut().for_each(|c| *c = ((u16::from(*c) * a + 127) / 255) as u8);
    });
    let mut small = if soft.dimensions() == (w, h) { soft } else { imageops::resize(&soft, w, h, imageops::FilterType::CatmullRom) };
    small.pixels_mut().for_each(|p| {
        let Rgba([r, g, b, a]) = *p;
        let full = |c: u8| if a == 0 { 0 } else { ((u32::from(c) * 255 + u32::from(a) / 2) / u32::from(a)).min(255) as u8 };
        *p = Rgba([full(b), full(g), full(r), a]);
    });
    let mut out = RgbaImage::new(u32::from(px.max(1)), u32::from(px.max(1)));
    let (x, y) = ((out.width() - w) / 2, (out.height() - h) / 2);
    imageops::replace(&mut out, &small, i64::from(x), i64::from(y));
    out
}

impl Pack {
    fn new(kind: Kind) -> Self {
        Self { kind, known: Mutex::default() }
    }

    /// Opens a font or folder. An outline font also comes back under a name of its own, to be handed to
    /// the toolkit. The error is a sentence for the person who chose the file.
    pub fn open(path: &Path) -> Result<(Self, Option<Vec<u8>>), String> {
        if path.is_dir() {
            let files = index(path);
            if files.len() < 10 {
                return Err("This folder has no emoji pictures. They are named after their code, like 1f600.png.".into());
            }
            return Ok((Self::new(Kind::Folder(files)), None));
        }
        let unreadable = |error: std::io::Error| format!("The file could not be opened: {error}");
        let file = std::fs::File::open(path).map_err(unreadable)?;
        // SAFETY: the map is only read, as bytes, by parsers that check every offset. Windows keeps a
        // mapped file from being shortened or replaced.
        let bytes = Bytes::Mapped(unsafe { memmap2::Mmap::map(&file) }.map_err(unreadable)?);
        Self::font(bytes)
    }

    pub fn from_memory(data: Cow<'static, [u8]>) -> Result<(Self, Option<Vec<u8>>), String> {
        Self::font(Bytes::Held(data))
    }

    fn font(bytes: Bytes) -> Result<(Self, Option<Vec<u8>>), String> {
        let damaged = |_| "This font is damaged.".to_owned();
        match colours(&bytes).ok_or("This file is not a font.")? {
            Colours::Pictures => Ok((Self::new(Kind::Pictures(Face::new(bytes).map_err(damaged)?)), None)),
            Colours::Outlines => {
                static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
                let family = format!("Tern Emoji {}", NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
                let own = numbered(&bytes, &family).map_err(damaged)?;
                let face = Face::new(bytes).map_err(damaged)?;
                let frame = face.frame().ok_or("This font has colours, but no emoji.")?;
                Ok((Self::new(Kind::Outlines { face, family: family.into(), frame }), Some(own)))
            }
            Colours::Foreign => Err("This font keeps its emoji as SVG or COLRv1 drawings, which Tern cannot show. Look for a version with CBDT, sbix or COLRv0 in its name.".into()),
            Colours::None => Err("This font has no emoji in colour.".into()),
        }
    }

    fn found(&self, emoji: &str) -> Option<Found> {
        if let Some(known) = self.known.lock().get(emoji) {
            return known.clone();
        }
        let found = match &self.kind {
            Kind::Outlines { face, .. } => face.find(emoji, |g| !face.layers(g).is_empty()),
            Kind::Pictures(face) => {
                let parsed = ttf_parser::Face::parse(&face.bytes, 0).ok()?;
                face.find(emoji, |g| parsed.glyph_raster_image(GlyphId(g), u16::MAX).is_some_and(|p| !p.data.is_empty()))
            }
            Kind::Folder(files) => {
                let text = plain(emoji);
                files.contains_key(&text).then_some(Found::Name(text))
            }
        };
        self.known.lock().insert(emoji.into(), found.clone());
        found
    }

    pub fn has(&self, emoji: &str) -> bool {
        self.found(emoji).is_some()
    }

    /// What to write so that this font draws the emoji, the family, and where it ends up.
    pub fn outline(&self, emoji: &str) -> Option<(SharedString, SharedString, Frame)> {
        let Kind::Outlines { family, frame, .. } = &self.kind else { return None };
        let Found::Glyph(glyph) = self.found(emoji)? else { return None };
        Some((letter(glyph)?.to_string().into(), family.clone(), *frame))
    }

    pub fn is_pictures(&self) -> bool {
        !matches!(self.kind, Kind::Outlines { .. })
    }

    /// The picture of an emoji as a square of `px`. Reads and decodes; not for the interface thread.
    pub fn picture(&self, emoji: &str, px: u16, svg: &SvgRenderer) -> Option<RgbaImage> {
        let picture = match (&self.kind, self.found(emoji)?) {
            (Kind::Pictures(face), Found::Glyph(glyph)) => face.picture(glyph, px)?,
            (Kind::Folder(files), Found::Name(name)) => read(files.get(&name)?, px, svg)?,
            _ => return None,
        };
        Some(fitted(&picture, px))
    }
}

impl Pack {
    /// An emoji as part of an SVG: a [`SQUARE`] around the origin. Reads and decodes; not for a full window of them.
    pub fn drawing(&self, emoji: &str, svg: &SvgRenderer) -> Option<String> {
        if let (Kind::Outlines { face, frame, .. }, Found::Glyph(glyph)) = (&self.kind, self.found(emoji)?) {
            let font = ttf_parser::Face::parse(&face.bytes, 0).ok()?;
            let scale = SQUARE / frame.side;
            let mut out = String::new();
            for (layer, colour) in face.layers(glyph) {
                let mut path = String::new();
                let pen = &mut Outline { path: &mut path, at: (-frame.x * scale, frame.y * scale), scale: scale / f32::from(font.units_per_em()) };
                font.outline_glyph(GlyphId(layer), pen);
                let [r, g, b, a] = face.colour(colour);
                let _ = write!(out, r##"<path fill="#{r:02x}{g:02x}{b:02x}" fill-opacity="{:.3}" d="{path}"/>"##, f32::from(a) / 255.);
            }
            return Some(out);
        }
        // As large as the pictures in fonts are.
        let mut picture = self.picture(emoji, 160, svg)?;
        picture.pixels_mut().for_each(|p| p.0.swap(0, 2));
        let mut png = std::io::Cursor::new(vec![]);
        picture.write_to(&mut png, image::ImageFormat::Png).ok()?;
        let (half, data) = (SQUARE / 2., base64(png.get_ref()));
        Some(format!(r#"<image x="-{half}" y="-{half}" width="{SQUARE}" height="{SQUARE}" href="data:image/png;base64,{data}"/>"#))
    }
}

/// Apple's emoji font, if someone put it on this computer: under its own name, or in the place of
/// Windows' one.
pub fn find_apple() -> Option<PathBuf> {
    let own = std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Microsoft/Windows/Fonts"));
    let all: Vec<PathBuf> = own
        .into_iter()
        .chain([windows_fonts()])
        .flat_map(|d| std::fs::read_dir(d).into_iter().flatten().flatten())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("ttf") || e.eq_ignore_ascii_case("otf")))
        .collect();
    let map = |p: &Path| {
        let file = std::fs::File::open(p).ok()?;
        // SAFETY: as in `Pack::open`.
        unsafe { memmap2::Mmap::map(&file) }.ok().filter(|m| colours(m) == Some(Colours::Pictures))
    };
    let telling = |p: &&PathBuf| p.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase().replace([' ', '-', '_'], "").contains("applecoloremoji"));
    let by_name = all.iter().find(|p| telling(p) && map(p).is_some());
    by_name.or_else(|| all.iter().find(|p| map(p).is_some_and(|m| is_called(&m, &["Segoe UI Emoji", "Apple Color Emoji"])))).cloned()
}

pub fn windows_fonts() -> PathBuf {
    std::env::var_os("WINDIR").map_or_else(|| PathBuf::from("C:/Windows"), PathBuf::from).join("Fonts")
}
