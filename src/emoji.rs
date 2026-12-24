//! Whose emoji are drawn, and drawing them.
//!
//! Twemoji is built in. Everything else comes from the person's own computer or, when they ask for it,
//! from the project that makes it. In a line of text a font that draws nothing ([`BLANK`]) keeps a
//! place of the same size for every emoji, and [`paint`] puts the artwork there; single emoji go
//! through [`paint`] alone. An emoji the chosen set lacks is taken from Twemoji.
//!
//! The state is one for the program rather than a toolkit global: measuring text and searching
//! emoji need it where there is no context at hand.

pub mod pack;

use std::collections::{HashMap, HashSet};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use gpui::{App, AppContext as _, Bounds, Pixels, Point, RenderImage, SharedString, TextAlign, TextLayout, TextRun, Window, WrapBoundary, point, px, size};
use parking_lot::Mutex;
use sha2::Digest as _;

use crate::settings::ActiveSettings;
use crate::theme::EmojiSet;
use pack::Pack;

/// The font of the built-in set, for text with the parts of an emoji that no set has as a whole.
pub const TWEMOJI: &str = "Twemoji Mozilla";
/// The font that keeps places free, made by scripts/blank_font.py.
pub const BLANK: &str = "Tern Blank";
/// How large an emoji is in text of size 1, and the place it gets there.
pub const SIDE: f32 = 1.2;
const PLACE: f32 = 1.28;
/// Half the height of a capital letter: emoji are centred on it.
const MIDDLE: f32 = 0.364;

/// Pictures kept in memory. A window full of emoji shows about 150 different ones.
const KEEP: usize = 600;

// ---- where sets come from ---------------------------------------------------------------------

/// A font that is fetched from its makers when asked for.
pub struct Source {
    url: &'static str,
    file: &'static str,
    pub bytes: u64,
    sha256: &'static str,
}

/// Pinned to one commit each, so that what arrives is what was looked at.
const NOTO: Source = Source {
    url: "https://raw.githubusercontent.com/googlefonts/noto-emoji/e20cbc2bbec1926686be9f9bee7d1d2cfa1fea0e/2D/fonts/NotoColorEmoji.ttf",
    file: "NotoColorEmoji-18.0.ttf",
    bytes: 10_730_124,
    sha256: "15671215ab769fdc7162a045d56fd7d7e477c51b04e6b3c761d914d8fdd6cc44",
};
const OPENMOJI: Source = Source {
    url: "https://raw.githubusercontent.com/hfg-gmuend/openmoji/f9fc506a3f913be9897ab0181d611d4c910a4104/font/OpenMoji-color-glyf_colr_0/OpenMoji-color-glyf_colr_0.ttf",
    file: "OpenMoji-17.0.ttf",
    bytes: 2_681_320,
    sha256: "8376fee074649ece235faba0d157d851f3d93632f0540ad1165feba1aba9ba37",
};

pub fn source(set: EmojiSet) -> Option<&'static Source> {
    match set {
        EmojiSet::Noto => Some(&NOTO),
        EmojiSet::OpenMoji => Some(&OPENMOJI),
        _ => None,
    }
}

/// Fetches a font into memory, telling how far it is from 0 to 1, and checks that it is the right one.
fn fetch(source: &Source, mut progress: impl FnMut(f32)) -> anyhow::Result<Vec<u8>> {
    use whatsapp_rust::http::{HttpClient, HttpRequest, UreqHttpClient};
    let client = UreqHttpClient::new().with_max_body_bytes(source.bytes + 1);
    let answer = client.execute_streaming(HttpRequest::get(source.url).with_header("User-Agent", "Tern")).map_err(|e| anyhow::anyhow!("{e}"))?;
    anyhow::ensure!(answer.status_code == 200, "the server answered {}", answer.status_code);
    let mut body = answer.body;
    let mut data = Vec::with_capacity(source.bytes as usize);
    let mut part = vec![0; 64 * 1024];
    loop {
        let n = body.read(&mut part)?;
        if n == 0 {
            break;
        }
        data.extend_from_slice(&part[..n]);
        progress(data.len() as f32 / source.bytes as f32);
    }
    anyhow::ensure!(crate::settings::hex(&sha2::Sha256::digest(&data)) == source.sha256, "the file is not the one Tern expects");
    Ok(data)
}

/// Opens a set from this computer. The error is a sentence, empty when there simply is none here.
fn open(set: EmojiSet, own: Option<&Path>) -> Result<(Pack, Option<Vec<u8>>), String> {
    let path = match set {
        EmojiSet::Twemoji => return Err(String::new()),
        EmojiSet::Noto | EmojiSet::OpenMoji => source(set).and_then(|s| Some(crate::platform::emoji_dir().ok()?.join(s.file))),
        EmojiSet::Windows => Some(pack::windows_fonts().join("seguiemj.ttf")),
        EmojiSet::Apple => pack::find_apple(),
        EmojiSet::Custom => own.map(Path::to_owned),
    };
    let path = path.ok_or_else(String::new)?;
    if set != EmojiSet::Custom && !path.is_file() {
        return Err(String::new());
    }
    Pack::open(&path)
}

// ---- state ------------------------------------------------------------------------------------

/// How a set stands on this computer.
#[derive(Clone)]
pub enum State {
    Looking,
    Fetching(f32),
    Ready(Arc<Pack>),
    /// Why not; empty when it is simply not here.
    Missing(SharedString),
}

/// An emoji of a set at a size in the pixels of the screen.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Key {
    set: EmojiSet,
    emoji: Box<str>,
    px: u16,
}

/// Pictures in the order they were last wanted. `None` marks what could not be read.
struct Shelf<T> {
    items: HashMap<Key, (T, u64)>,
    clock: u64,
    limit: usize,
}

impl<T: Clone> Shelf<T> {
    fn new(limit: usize) -> Self {
        Self { items: HashMap::new(), clock: 0, limit }
    }
    fn get(&mut self, key: &Key) -> Option<T> {
        self.clock += 1;
        let item = self.items.get_mut(key)?;
        item.1 = self.clock;
        Some(item.0.clone())
    }
    /// The same emoji in the size nearest to the wanted one, for the moment until that is ready.
    fn near(&self, key: &Key) -> Option<T> {
        let same = self.items.iter().filter(|(k, _)| k.set == key.set && k.emoji == key.emoji);
        same.min_by_key(|(k, _)| k.px.abs_diff(key.px)).map(|(_, (item, _))| item.clone())
    }
    /// Adds one and hands back what had to go: an eighth at once, so that not every addition searches.
    fn put(&mut self, key: Key, item: T) -> Vec<T> {
        self.clock += 1;
        self.items.insert(key, (item, self.clock));
        if self.items.len() <= self.limit {
            return vec![];
        }
        let mut ages: Vec<u64> = self.items.values().map(|(_, at)| *at).collect();
        ages.sort_unstable();
        let last = ages[self.items.len() - self.limit + self.limit / 8 - 1];
        self.items.extract_if(|_, (_, at)| *at <= last).map(|(_, (item, _))| item).collect()
    }
    fn forget(&mut self, set: EmojiSet) -> Vec<T> {
        self.items.extract_if(|k, _| k.set == set).map(|(_, (item, _))| item).collect()
    }
}

type Picture = Option<Arc<RenderImage>>;

struct All {
    /// What to draw with, and the file for [`EmojiSet::Custom`].
    now: EmojiSet,
    own: Option<PathBuf>,
    sets: HashMap<EmojiSet, State>,
    pictures: Shelf<Picture>,
    wanted: Vec<Key>,
    asked: HashSet<Key>,
    working: bool,
}

static ALL: LazyLock<Mutex<All>> = LazyLock::new(|| {
    Mutex::new(All {
        now: EmojiSet::Twemoji,
        own: None,
        sets: HashMap::new(),
        pictures: Shelf::new(KEEP),
        wanted: vec![],
        asked: HashSet::new(),
        working: false,
    })
});

/// Twemoji, and the font to draw it with until the toolkit has taken it.
static BUILT_IN: LazyLock<Option<(Arc<Pack>, Mutex<Option<Vec<u8>>>)>> = LazyLock::new(|| {
    let font = crate::assets::Assets::get("fonts/TwemojiMozilla.ttf")?;
    let (pack, font) = Pack::from_memory(font.data).inspect_err(|error| log::error!("the built-in emoji: {error}")).ok()?;
    Some((Arc::new(pack), Mutex::new(font)))
});

fn built_in() -> Option<&'static Arc<Pack>> {
    BUILT_IN.as_ref().map(|(pack, _)| pack)
}

pub fn state(set: EmojiSet) -> State {
    if set == EmojiSet::Twemoji {
        return built_in().cloned().map_or(State::Missing(SharedString::default()), State::Ready);
    }
    ALL.lock().sets.get(&set).cloned().unwrap_or(State::Looking)
}

fn ready(set: EmojiSet) -> Option<Arc<Pack>> {
    if let State::Ready(pack) = state(set) { Some(pack) } else { None }
}

/// Follows the choice in the settings. Until the set is open Twemoji is drawn.
pub fn follow(cx: &mut App) {
    if let Some(font) = BUILT_IN.as_ref().and_then(|(_, font)| font.lock().take())
        && let Err(error) = cx.text_system().add_fonts(vec![font.into()])
    {
        log::error!("the built-in emoji: {error:#}");
    }
    let a = &cx.settings().appearance;
    let (set, own) = (a.emoji, a.emoji_file.clone().map(PathBuf::from));
    let mut all = ALL.lock();
    all.now = set;
    let changed = all.own != own;
    if changed {
        all.own = own;
        all.sets.remove(&EmojiSet::Custom);
        let old = all.pictures.forget(EmojiSet::Custom);
        drop(all);
        drop_pictures(old, cx);
    } else {
        drop(all);
    }
    load(set, cx);
}

/// Opens every set there is on this computer, for a page that shows them side by side.
pub fn load_all(cx: &mut App) {
    EmojiSet::ALL.iter().for_each(|&set| load(set, cx));
}

fn load(set: EmojiSet, cx: &mut App) {
    let own = {
        let mut all = ALL.lock();
        if set == EmojiSet::Twemoji || all.sets.contains_key(&set) {
            return;
        }
        all.sets.insert(set, State::Looking);
        all.own.clone()
    };
    cx.spawn(async move |cx| {
        let file = own.clone();
        let opened = cx.background_spawn(async move { open(set, file.as_deref()) }).await;
        cx.update(|cx| {
            // Another file may have been chosen in the meantime.
            if set != EmojiSet::Custom || ALL.lock().own == own {
                settle(set, opened, cx);
            }
        });
    })
    .detach();
}

fn settle(set: EmojiSet, opened: Result<(Pack, Option<Vec<u8>>), String>, cx: &mut App) {
    let state = match opened {
        Ok((pack, font)) => match font.map(|f| cx.text_system().add_fonts(vec![f.into()])) {
            Some(Err(error)) => State::Missing(format!("Windows could not load this font: {error}").into()),
            _ => State::Ready(Arc::new(pack)),
        },
        Err(why) => State::Missing(why.into()),
    };
    ALL.lock().sets.insert(set, state);
    cx.refresh_windows();
}

/// Fetches a set, and draws with it once it is here.
pub fn download(set: EmojiSet, cx: &mut App) {
    let Some(source) = source(set) else { return };
    {
        let mut all = ALL.lock();
        if matches!(all.sets.get(&set), Some(State::Fetching(_) | State::Ready(_))) {
            return;
        }
        all.sets.insert(set, State::Fetching(0.));
    }
    cx.refresh_windows();
    let work = cx.background_spawn(async move {
        let data = fetch(source, |p| {
            ALL.lock().sets.insert(set, State::Fetching(p));
        })?;
        let dir = crate::platform::emoji_dir()?;
        std::fs::create_dir_all(&dir)?;
        // A crash never leaves half a font under the name that is looked for.
        let part = dir.join(format!("{}.part", source.file));
        std::fs::write(&part, data)?;
        std::fs::rename(part, dir.join(source.file))?;
        anyhow::Ok(open(set, None))
    });
    cx.spawn(async move |cx| {
        let mut work = std::pin::pin!(work);
        let done = loop {
            let tick = cx.background_executor().timer(Duration::from_millis(120));
            match futures::future::select(&mut work, std::pin::pin!(tick)).await {
                futures::future::Either::Left((done, _)) => break done,
                futures::future::Either::Right(_) => cx.update(|cx| cx.refresh_windows()),
            }
        };
        cx.update(|cx| match done {
            Ok(opened) => {
                settle(set, opened, cx);
                if ready(set).is_some() {
                    crate::settings::change(cx, |s| s.appearance.emoji = set);
                }
            }
            Err(error) => {
                log::warn!("fetching emoji: {error:#}");
                settle(set, Err(format!("The download did not work: {error}.")), cx);
            }
        });
    })
    .detach();
}

// ---- drawing ----------------------------------------------------------------------------------

/// Whether an emoji can be drawn in one piece, from the chosen set or the built-in one.
pub fn can_draw(emoji: &str) -> bool {
    chosen(emoji).is_some()
}

/// The set an emoji is drawn from.
fn chosen(emoji: &str) -> Option<(EmojiSet, Arc<Pack>)> {
    let now = ALL.lock().now;
    [now, EmojiSet::Twemoji].into_iter().find_map(|set| ready(set).filter(|p| p.has(emoji)).map(|p| (set, p)))
}

/// An emoji as part of an SVG, for a picture that leaves the app: a square of [`pack::SQUARE`] around the origin.
pub fn drawing(emoji: &str, svg: &gpui::SvgRenderer) -> Option<String> {
    let emoji = emoji.trim_end_matches('\u{200d}');
    chosen(emoji)?.1.drawing(emoji, svg).or_else(|| built_in()?.drawing(emoji, svg))
}

/// Draws an emoji `side` high and wide around `centre`.
pub fn paint(emoji: &str, side: Pixels, centre: Point<Pixels>, window: &mut Window, cx: &mut App) {
    let emoji = emoji.trim_end_matches('\u{200d}');
    let Some((set, pack)) = chosen(emoji) else {
        // One that is newer than every font here: a quiet, empty place instead of an error sign.
        let mut ink = window.text_style().color;
        ink.a *= 0.35;
        let place = Bounds::centered_at(centre, size(side * 0.8, side * 0.8));
        window.paint_quad(gpui::outline(place, ink, gpui::BorderStyle::Solid).corner_radii(side * 0.2));
        return;
    };
    paint_with(set, &pack, emoji, side, centre, window, cx);
}

/// Draws an emoji of one set, whichever is in use. Nothing when that set does not have it.
pub fn paint_from(set: EmojiSet, emoji: &str, side: Pixels, centre: Point<Pixels>, window: &mut Window, cx: &mut App) {
    if let Some(pack) = ready(set).filter(|p| p.has(emoji)) {
        paint_with(set, &pack, emoji, side, centre, window, cx);
    }
}

fn paint_with(set: EmojiSet, pack: &Arc<Pack>, emoji: &str, side: Pixels, centre: Point<Pixels>, window: &mut Window, cx: &mut App) {
    if !pack.is_pictures() {
        return paint_outline(pack, emoji, side, centre, window, cx);
    }
    let scale = window.scale_factor();
    // On whole pixels, so that nothing is blurred a second time on the screen.
    let pixels = (f32::from(side) * scale).round().clamp(1., 1024.);
    let start = |v: Pixels| px((f32::from(v) * scale - pixels / 2.).round() / scale);
    let place = Bounds::new(point(start(centre.x), start(centre.y)), size(px(pixels / scale), px(pixels / scale)));
    match picture(Key { set, emoji: emoji.into(), px: pixels as u16 }, cx) {
        Some(Some(image)) => {
            window.paint_image(place, place, Default::default(), image, 0, false).ok();
        }
        // It could not be read after all.
        Some(None) if set != EmojiSet::Twemoji => {
            if let Some(pack) = built_in() {
                paint_outline(pack, emoji, side, centre, window, cx)
            }
        }
        _ => {}
    }
}

fn paint_outline(pack: &Pack, emoji: &str, side: Pixels, centre: Point<Pixels>, window: &mut Window, cx: &mut App) {
    let Some((text, family, frame)) = pack.outline(emoji) else { return };
    let font_size = side / frame.side;
    let run = TextRun { len: text.len(), font: gpui::font(family), color: gpui::black(), background_color: None, underline: None, strikethrough: None };
    let line = window.text_system().shape_line(text, font_size, &[run], None);
    let origin = point(centre.x - font_size * frame.x, centre.y + font_size * frame.y - line.ascent);
    line.paint(origin, line.ascent + line.descent, TextAlign::Left, None, window, cx).ok();
}

/// The picture if it is ready; the inner `None` says that there is none.
fn picture(key: Key, cx: &mut App) -> Option<Picture> {
    let mut all = ALL.lock();
    if let Some(found) = all.pictures.get(&key) {
        return Some(found);
    }
    let near = all.pictures.near(&key);
    if all.asked.insert(key.clone()) {
        all.wanted.push(key);
    }
    if !std::mem::replace(&mut all.working, true) {
        drop(all);
        cx.spawn(async move |cx| {
            loop {
                // What was asked for last is what is on the screen now.
                let batch: Vec<Key> = {
                    let mut all = ALL.lock();
                    let from = all.wanted.len().saturating_sub(32);
                    let batch = all.wanted.split_off(from);
                    all.working = !batch.is_empty();
                    batch
                };
                if batch.is_empty() {
                    break;
                }
                let svg = cx.update(|cx| cx.svg_renderer());
                let made = cx.background_spawn(async move { batch.into_iter().map(|k| (make(&k, &svg), k)).collect::<Vec<_>>() }).await;
                cx.update(|cx| {
                    let gone: Vec<_> = {
                        let mut all = ALL.lock();
                        made.into_iter()
                            .flat_map(|(picture, key)| {
                                all.asked.remove(&key);
                                all.pictures.put(key, picture)
                            })
                            .collect()
                    };
                    drop_pictures(gone, cx);
                    cx.refresh_windows();
                });
            }
        })
        .detach();
    }
    near
}

fn make(key: &Key, svg: &gpui::SvgRenderer) -> Picture {
    let picture = ready(key.set)?.picture(&key.emoji, key.px, svg)?;
    Some(Arc::new(RenderImage::new([image::Frame::new(picture)])))
}

/// Pictures nobody holds any more also have to leave the graphics card.
fn drop_pictures(old: Vec<Picture>, cx: &mut App) {
    old.into_iter().flatten().for_each(|image| cx.drop_image(image, None));
}

// ---- in text ----------------------------------------------------------------------------------

/// Which font an emoji gets in a line of text: the one that keeps its place free, or, when no set can
/// draw it in one piece, the one that has its parts.
pub fn family(emoji: &str) -> &'static str {
    use unicode_segmentation::UnicodeSegmentation;
    let has_parts = |e: &str| built_in().is_some_and(|p| e.split('\u{200d}').flat_map(|s| s.graphemes(true)).any(|s| p.has(s)));
    if can_draw(emoji.trim_end_matches('\u{200d}')) || !has_parts(emoji) { BLANK } else { TWEMOJI }
}

/// Draws the emoji into the places [`BLANK`] kept for them in a text that was just painted.
pub fn paint_places(layout: &TextLayout, window: &mut Window, cx: &mut App) {
    // The text as it was laid out: what did not fit has already been cut off.
    let text = layout.text();
    let places: HashMap<usize, &str> = crate::ui::kit::each_emoji(&text)
        .into_iter()
        .filter(|r| family(&text[r.clone()]) == BLANK)
        .map(|r| (r.start, &text[r]))
        .collect();
    if places.is_empty() {
        return;
    }
    let (bounds, high, align) = (layout.bounds(), layout.line_height(), window.text_style().text_align);
    let (mut top, mut first) = (bounds.top(), 0);
    for line in layout.line_layouts() {
        let l = &line.unwrapped_layout;
        let middle = (high - l.ascent - l.descent) / 2. + l.ascent - l.font_size * MIDDLE;
        let wrap_x = |i: usize| line.wrap_boundaries.get(i).map(|w| l.runs[w.run_ix].glyphs[w.glyph_ix].position.x);
        // Text that is not at the left starts later in the row by what the row leaves free.
        let shift = |row: usize, from: Pixels| {
            let free = bounds.size.width - (wrap_x(row).unwrap_or(l.width) - from);
            match align {
                TextAlign::Left => px(0.),
                TextAlign::Center => free / 2.,
                TextAlign::Right => free,
            }
        };
        let (mut row, mut from) = (0, px(0.));
        for (run_ix, run) in l.runs.iter().enumerate() {
            for (glyph_ix, glyph) in run.glyphs.iter().enumerate() {
                if line.wrap_boundaries.get(row) == Some(&WrapBoundary { run_ix, glyph_ix }) {
                    (row, from) = (row + 1, glyph.position.x);
                }
                let Some(emoji) = places.get(&(first + glyph.index)) else { continue };
                // The signs an emoji ends with share its place and must not draw it again.
                if run.glyphs.get(glyph_ix.wrapping_sub(1)).is_some_and(|g| g.index == glyph.index) {
                    continue;
                }
                let x = bounds.left() + shift(row, from) + glyph.position.x - from + l.font_size * (PLACE / 2.);
                paint(emoji, l.font_size * SIDE, point(x, top + high * row as f32 + middle), window, cx);
            }
        }
        top += high * (line.wrap_boundaries.len() + 1) as f32;
        first += line.len() + 1;
    }
}

#[cfg(test)]
mod tests;
