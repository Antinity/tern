//! Plays videos inside the app: Media Foundation decodes, the interface paces and draws.
//!
//! Decoding runs on its own thread and stays a few frames ahead; a full channel is what makes it wait.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use anyhow::{Context as _, Result, anyhow, ensure};
use gpui::RenderImage;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::core::{GUID, HSTRING, w};

use crate::audio;

/// Media Foundation counts in units of 100 nanoseconds.
const TICKS: f64 = 10_000_000.;
/// Larger pictures than a screen shows only cost memory: each frame is width × height × 4 bytes.
const LARGEST: u32 = 1600;
const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

/// Comes before everything else here: the libraries of Media Foundation are only looked for when they are used,
/// and calling into one that is not there would end the program.
pub fn start() -> Result<()> {
    static STARTED: OnceLock<Result<(), String>> = OnceLock::new();
    // SAFETY: plain initialisation; this thread may already be in an apartment, which is fine too. The names are
    // of libraries of Windows, which are looked for in its own folder.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        STARTED
            .get_or_init(|| {
                for library in [w!("mf.dll"), w!("mfplat.dll"), w!("mfreadwrite.dll")] {
                    LoadLibraryExW(library, None, LOAD_LIBRARY_SEARCH_SYSTEM32)
                        .map_err(|_| "This edition of Windows cannot play videos. Add its Media Feature Pack in the optional features of Windows.")?;
                }
                MFStartup(MF_VERSION, MFSTARTUP_FULL).map_err(|e| e.to_string())
            })
            .clone()
            .map_err(|e| anyhow!(e))
    }
}

/// Scales a size down to fit `most`, to even numbers, which every converter accepts.
pub fn bounded(w: u32, h: u32, most: u32) -> (u32, u32) {
    let long = w.max(h).max(1);
    let share = (most as f64 / long as f64).min(1.);
    let even = |v: u32| (((v as f64 * share).round() as u32) & !1).max(2);
    (even(w), even(h))
}

/// Copies rows out of a decoder's buffer: padding dropped, bottom-up pictures turned over, opaque.
fn pack(data: &[u8], w: usize, h: usize, stride: i32) -> Option<Vec<u8>> {
    let pitch = stride.unsigned_abs() as usize;
    if pitch < w * 4 || data.len() < pitch * (h - 1) + w * 4 {
        return None;
    }
    let mut out = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        let from = if stride < 0 { h - 1 - y } else { y } * pitch;
        out.extend_from_slice(&data[from..from + w * 4]);
    }
    for p in out.as_chunks_mut::<4>().0 {
        p[3] = 255;
    }
    Some(out)
}

/// The boxes of an MP4 file between two places in it: the name of each, and where its content begins and ends. When one
/// does not fit in there, this ends with an error behind those before it.
fn boxes(file: &mut (impl Read + Seek), mut at: u64, end: u64) -> (Vec<([u8; 4], u64, u64)>, Result<()>) {
    let mut found = vec![];
    let mut next = |at: u64| {
        let mut head = [0; 16];
        file.seek(SeekFrom::Start(at))?;
        file.read_exact(&mut head[..8])?;
        let (size, start) = match u32::from_be_bytes(head[..4].try_into()?) {
            0 => (end - at, 8),
            1 => {
                file.read_exact(&mut head[8..])?;
                (u64::from_be_bytes(head[8..].try_into()?), 16)
            }
            n => (n as u64, 8),
        };
        let to = at.checked_add(size).filter(|to| size >= start && *to <= end).context(DAMAGED)?;
        anyhow::Ok((head[4..8].try_into()?, at + start, to))
    };
    while end.saturating_sub(at) >= 8 {
        match next(at) {
            // A real one has a few dozen.
            Ok(one) if found.len() < 4096 => {
                at = one.2;
                found.push(one);
            }
            Ok(_) => return (found, Err(anyhow!(DAMAGED))),
            Err(error) => return (found, Err(error)),
        }
    }
    (found, Ok(()))
}

const DAMAGED: &str = "This video is damaged and cannot be played.";

/// Whether Windows may be asked to read a film. Its reader of MP4 files takes for granted that every track has all of
/// its parts, and ends the whole program where one is missing. Anybody can send such a file.
fn is_whole(path: &Path) -> Result<()> {
    let mut file = BufReader::new(File::open(path)?);
    let end = file.get_ref().metadata()?.len();
    let mut start = [0; 8];
    let first = file.read_exact(&mut start).map(|()| &start[4..]);
    let by_name = path.extension().is_some_and(|e| ["mp4", "m4v", "mov", "qt", "3gp", "3gpp", "3g2"].iter().any(|k| e.eq_ignore_ascii_case(k)));
    let by_look = first.is_ok_and(|name| [&b"ftyp"[..], b"moov", b"mdat", b"free", b"skip", b"wide", b"pnot", b"styp", b"uuid"].contains(&name));
    if !by_name && !by_look {
        return Ok(());
    }
    let (all, rest) = boxes(&mut file, 0, end);
    let films: Vec<_> = all.into_iter().filter(|(name, ..)| name == b"moov").collect();
    // Something behind the film that is no box is common. Before it, it could be hiding one.
    if films.is_empty() {
        rest?;
    }
    for (_, from, to) in films {
        let (parts, rest) = boxes(&mut file, from, to);
        rest?;
        for (_, mut from, mut to) in parts.into_iter().filter(|(name, ..)| name == b"trak") {
            for part in [b"mdia", b"minf", b"stbl"] {
                let (parts, rest) = boxes(&mut file, from, to);
                rest?;
                let one = parts.into_iter().find(|(name, ..)| name == part).context(DAMAGED)?;
                (from, to) = (one.1, one.2);
            }
        }
    }
    Ok(())
}

struct Reader {
    reader: IMFSourceReader,
    width: u32,
    height: u32,
    stride: i32,
    /// Quarter turns clockwise the picture still needs.
    turns: u32,
    seconds: f64,
    /// How much of the pictures is one, from the top left. H.264 only knows sizes that 16 divides, and what is
    /// added for that is green.
    real: (u32, u32),
}

struct Picture {
    at: f64,
    width: u32,
    height: u32,
    bgra: Vec<u8>,
}

impl Reader {
    /// `light` leaves the pictures at their size and the graphics card alone, which is enough for small films.
    fn open(path: &Path, light: bool) -> Result<Self> {
        is_whole(path)?;
        start()?;
        // SAFETY: every pointer passed is a live local, and every interface comes from the calls above it.
        unsafe {
            let mut attributes = None;
            MFCreateAttributes(&mut attributes, 1)?;
            let attributes = attributes.context("no attributes")?;
            let converter = if light { &MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING } else { &MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING };
            attributes.SetUINT32(converter, 1)?;
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path), &attributes)?;
            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
            reader.SetStreamSelection(VIDEO, true)?;
            let native = reader.GetNativeMediaType(VIDEO, 0)?;
            let size = native.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let real = ((size >> 32) as u32, size as u32);
            let (w, h) = bounded(real.0, real.1, LARGEST);
            let wanted = MFCreateMediaType()?;
            wanted.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            wanted.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            if !light {
                wanted.SetUINT64(&MF_MT_FRAME_SIZE, ((w as u64) << 32) | h as u64)?;
            }
            reader.SetCurrentMediaType(VIDEO, None, &wanted)?;
            let duration = reader
                .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
                .ok()
                .and_then(|v| u64::try_from(&v).ok())
                .unwrap_or(0);
            let mut this = Self { reader, width: w, height: h, stride: 0, turns: 0, seconds: duration as f64 / TICKS, real };
            this.learn()?;
            Ok(this)
        }
    }

    /// The decoder may settle on another size than asked for, also half-way.
    fn learn(&mut self) -> Result<()> {
        // SAFETY: reads attributes of a type the reader just returned.
        unsafe {
            let t = self.reader.GetCurrentMediaType(VIDEO)?;
            let size = t.GetUINT64(&MF_MT_FRAME_SIZE)?;
            (self.width, self.height) = ((size >> 32) as u32, size as u32);
            ensure!(self.width > 0 && self.height > 0, "the video has no picture");
            self.stride = t.GetUINT32(&MF_MT_DEFAULT_STRIDE).map_or(self.width as i32 * 4, |s| s as i32);
            self.turns = t.GetUINT32(&MF_MT_VIDEO_ROTATION).unwrap_or(0) / 90 % 4;
        }
        Ok(())
    }

    fn seek(&self, seconds: f64) -> Result<()> {
        let to = windows::Win32::System::Com::StructuredStorage::PROPVARIANT::from((seconds.max(0.) * TICKS) as i64);
        // SAFETY: the null format means time in 100 ns units, which is what the value holds.
        unsafe { self.reader.SetCurrentPosition(&GUID::zeroed(), &to)? };
        Ok(())
    }

    /// The next picture, or `None` at the end.
    fn next(&mut self) -> Result<Option<Picture>> {
        loop {
            let (mut flags, mut at, mut sample) = (0u32, 0i64, None);
            // SAFETY: the out pointers live across the call, and the buffer is unlocked before it is released.
            unsafe {
                self.reader.ReadSample(VIDEO, 0, None, Some(&mut flags), Some(&mut at), Some(&mut sample))?;
                if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
                    self.learn()?;
                }
                let Some(sample) = sample else {
                    if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                        return Ok(None);
                    }
                    continue;
                };
                let buffer = sample.ConvertToContiguousBuffer()?;
                let (mut data, mut len) = (std::ptr::null_mut(), 0u32);
                buffer.Lock(&mut data, None, Some(&mut len))?;
                let bytes = std::slice::from_raw_parts(data, len as usize);
                let packed = pack(bytes, self.width as usize, self.height as usize, self.stride);
                buffer.Unlock()?;
                let bgra = packed.context("the video has an unexpected layout")?;
                return Ok(Some(self.upright(Picture { at: at as f64 / TICKS, width: self.width, height: self.height, bgra })));
            }
        }
    }

    fn upright(&self, p: Picture) -> Picture {
        if self.turns == 0 {
            return p;
        }
        // The channel order does not matter for turning.
        let Some(image) = image::RgbaImage::from_raw(p.width, p.height, p.bgra) else {
            return Picture { at: p.at, width: 1, height: 1, bgra: vec![0, 0, 0, 255] };
        };
        let image = match self.turns {
            1 => image::imageops::rotate90(&image),
            2 => image::imageops::rotate180(&image),
            _ => image::imageops::rotate270(&image),
        };
        Picture { at: p.at, width: image.width(), height: image.height(), bgra: image.into_raw() }
    }
}

/// Wraps blue-green-red-alpha bytes for the screen.
pub fn render_image(width: u32, height: u32, bgra: Vec<u8>) -> Option<Arc<RenderImage>> {
    let buffer = image::RgbaImage::from_raw(width, height, bgra)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])))
}

/// The first picture of a video as a JPEG, with its size and length in seconds.
pub fn poster(path: &Path) -> Option<(Vec<u8>, u32, u32, u32)> {
    let mut reader = Reader::open(path, false).ok()?;
    let mut p = reader.next().ok()??;
    for px in p.bgra.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    let rgb = image::DynamicImage::ImageRgba8(image::RgbaImage::from_raw(p.width, p.height, p.bgra)?).to_rgb8();
    let mut out = std::io::Cursor::new(vec![]);
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 82).encode_image(&rgb).ok()?;
    Some((out.into_inner(), p.width, p.height, reader.seconds.round() as u32))
}

/// A small film held as a whole, for the many that move side by side. An open decoder takes 65 MB and seven
/// threads, the pictures of a film as wide as a thumb take five.
pub struct Reel {
    /// When each picture is due, and the picture.
    frames: Vec<(f64, Arc<RenderImage>)>,
    seconds: f64,
}

/// How many pictures of a film are held, and how close to each other they may be.
const HELD: f64 = 120.;
const CLOSE: f64 = 0.03;

impl Reel {
    /// Reads all of a film, its pictures no wider than this. Blocking; one is read at a time.
    pub fn read(path: &Path, wide: u32) -> Result<Self> {
        static TURN: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
        let _turn = TURN.lock();
        let mut reader = Reader::open(path, true)?;
        let gap = (reader.seconds / HELD).max(CLOSE);
        let mut frames: Vec<(f64, Arc<RenderImage>)> = vec![];
        while let Some(p) = reader.next()? {
            if frames.last().is_some_and(|(at, _)| p.at - at < gap) {
                continue;
            }
            // The channel order does not matter for this either.
            let whole = image::RgbaImage::from_raw(p.width, p.height, p.bgra).context("half a picture")?;
            let (w, h) = (p.width.min(reader.real.0), p.height.min(reader.real.1));
            let part = image::imageops::crop_imm(&whole, 0, 0, w, h);
            let picture = if w > wide { image::imageops::thumbnail(&*part, wide, (h * wide / w).max(1)) } else { part.to_image() };
            let (w, h) = picture.dimensions();
            frames.extend(render_image(w, h, picture.into_raw()).map(|image| (p.at, image)));
        }
        let last = frames.last().context("the film has no pictures")?.0;
        Ok(Self { frames, seconds: reader.seconds.max(last + CLOSE) })
    }

    /// Which picture is due after so many seconds, when the film plays over and over.
    pub fn due(&self, seconds: f64) -> usize {
        let at = seconds % self.seconds;
        self.frames.partition_point(|(due, _)| *due <= at).saturating_sub(1)
    }
    pub fn picture(&self, i: usize) -> Option<Arc<RenderImage>> {
        self.frames.get(i).map(|(_, image)| image.clone())
    }
    /// All of them, to be freed.
    pub fn into_pictures(self) -> impl Iterator<Item = Arc<RenderImage>> {
        self.frames.into_iter().map(|(_, image)| image)
    }
}

enum Step {
    Frame { turn: u64, at: f64, image: Arc<RenderImage> },
    End { turn: u64 },
}

/// An opened video whose decoder is running.
pub struct Source {
    pub width: u32,
    pub height: u32,
    pub seconds: f64,
    steps: async_channel::Receiver<Step>,
    seeks: async_channel::Sender<(u64, f64)>,
}

/// Opens a file and starts decoding. Takes a moment; call it off the interface thread.
pub fn open(path: PathBuf) -> Result<Source> {
    let (tx, steps) = async_channel::bounded(4);
    let (seeks, wishes) = async_channel::unbounded();
    let (say, hear) = std::sync::mpsc::channel();
    std::thread::Builder::new().name("video".into()).spawn(move || {
        let mut reader = match Reader::open(&path, false) {
            Ok(r) => r,
            Err(error) => return drop(say.send(Err(error))),
        };
        let quarter = reader.turns % 2 == 1;
        let (w, h) = if quarter { (reader.height, reader.width) } else { (reader.width, reader.height) };
        if say.send(Ok((w, h, reader.seconds))).is_ok() {
            decode(&mut reader, &tx, &wishes);
        }
    })?;
    let (width, height, seconds) = hear.recv().context("the decoder stopped")??;
    Ok(Source { width, height, seconds, steps, seeks })
}

fn decode(reader: &mut Reader, tx: &async_channel::Sender<Step>, wishes: &async_channel::Receiver<(u64, f64)>) {
    let (mut turn, mut from) = (0, 0.);
    loop {
        // Only the last of several seeks matters.
        let mut wish = None;
        while let Ok(w) = wishes.try_recv() {
            wish = Some(w);
        }
        if let Some((t, to)) = wish {
            (turn, from) = (t, to);
            if let Err(error) = reader.seek(to) {
                log::warn!("seeking in a video: {error:#}");
            }
        }
        let step = match reader.next() {
            // Seeking lands on the key frame before the place asked for.
            Ok(Some(p)) if p.at + 0.02 < from => continue,
            Ok(Some(p)) => match render_image(p.width, p.height, p.bgra) {
                Some(image) => Step::Frame { turn, at: p.at, image },
                None => continue,
            },
            Ok(None) => Step::End { turn },
            Err(error) => {
                log::warn!("decoding a video: {error:#}");
                Step::End { turn }
            }
        };
        let ended = matches!(step, Step::End { .. });
        if tx.send_blocking(step).is_err() {
            return;
        }
        if ended {
            // Rest until somebody seeks; the channel closes when the video is closed.
            match wishes.recv_blocking() {
                Ok((t, to)) => {
                    (turn, from) = (t, to);
                    if reader.seek(to).is_err() {
                        return;
                    }
                }
                Err(_) => return,
            }
        }
    }
}

/// A video on screen: its clock, its sound and the picture that is due.
pub struct Playback {
    source: Source,
    looping: bool,
    /// Where the clock stood when it last started or stopped.
    base: f64,
    since: Option<Instant>,
    turn: u64,
    next: Option<(f64, Arc<RenderImage>)>,
    pub shown: Option<Arc<RenderImage>>,
    ended: bool,
    sound: audio::Player,
    sound_seconds: f64,
}

impl Playback {
    pub fn new(source: Source, looping: bool) -> Self {
        Self {
            source,
            looping,
            base: 0.,
            since: Some(Instant::now()),
            turn: 0,
            next: None,
            shown: None,
            ended: false,
            sound: audio::Player::default(),
            sound_seconds: 0.,
        }
    }

    pub fn size(&self) -> (f32, f32) {
        (self.source.width as f32, self.source.height as f32)
    }
    pub fn seconds(&self) -> f64 {
        self.source.seconds
    }
    pub fn position(&self) -> f64 {
        let at = self.base + self.since.map_or(0., |s| s.elapsed().as_secs_f64());
        if self.source.seconds > 0. { at.min(self.source.seconds) } else { at }
    }
    pub fn is_playing(&self) -> bool {
        self.since.is_some()
    }

    /// The sound arrives later than the picture; it joins in where the picture is.
    pub fn add_sound(&mut self, samples: Vec<f32>) {
        if samples.is_empty() {
            return;
        }
        self.sound_seconds = samples.len() as f64 / audio::RATE as f64;
        if let Err(error) = self.sound.play("video".into(), Arc::new(samples), 1.) {
            log::warn!("sound of a video: {error:#}");
            self.sound_seconds = 0.;
            return;
        }
        self.sync_sound();
    }

    fn sync_sound(&mut self) {
        if self.sound_seconds == 0. {
            return;
        }
        let share = self.position() / self.sound_seconds;
        self.sound.seek(share as f32);
        let should = self.is_playing() && share < 1.;
        match should {
            true if !self.sound.is_playing() => {
                if let Err(error) = self.sound.toggle() {
                    log::warn!("sound of a video: {error:#}");
                }
            }
            false if self.sound.is_playing() => self.sound.pause(),
            _ => {}
        }
    }

    pub fn toggle(&mut self) {
        if self.is_playing() {
            self.base = self.position();
            self.since = None;
        } else if self.ended {
            self.since = Some(Instant::now());
            return self.seek(0.);
        } else {
            self.since = Some(Instant::now());
        }
        self.sync_sound();
    }

    pub fn seek(&mut self, seconds: f64) {
        self.turn += 1;
        self.base = seconds.clamp(0., self.source.seconds.max(0.));
        if self.since.is_some() {
            self.since = Some(Instant::now());
        }
        self.ended = false;
        self.next = None;
        let _ = self.source.seeks.try_send((self.turn, self.base));
        // Room in the channel is what lets the decoder see the wish.
        while self.source.steps.try_recv().is_ok() {}
        self.sync_sound();
    }

    /// Moves on to the picture that is due. Returns whether to draw again, and the pictures to free.
    pub fn tick(&mut self) -> (bool, Vec<Arc<RenderImage>>) {
        let (mut old, mut changed) = (vec![], self.is_playing());
        loop {
            if self.next.is_none() {
                match self.source.steps.try_recv() {
                    Ok(Step::Frame { turn, at, image }) if turn == self.turn => self.next = Some((at, image)),
                    Ok(Step::End { turn }) if turn == self.turn => self.ended = true,
                    Ok(_) => continue,
                    Err(_) => break,
                }
            }
            let now = self.position();
            // After opening or seeking a picture is shown at once, also while paused.
            let Some((_, image)) = self.next.take_if(|(at, _)| *at <= now || self.shown.is_none()) else { break };
            old.extend(self.shown.replace(image));
            changed = true;
        }
        if self.ended && self.since.is_some() && self.position() >= self.source.seconds - 0.02 {
            if self.looping {
                self.seek(0.);
            } else {
                self.base = self.source.seconds;
                self.since = None;
                self.sync_sound();
            }
        }
        (changed, old)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_are_packed_upright_and_opaque() {
        // Two rows of one pixel with four bytes of padding.
        let data = [1, 2, 3, 0, 9, 9, 9, 9, 4, 5, 6, 0, 9, 9, 9, 9];
        assert_eq!(pack(&data, 1, 2, 8), Some(vec![1, 2, 3, 255, 4, 5, 6, 255]));
        assert_eq!(pack(&data, 1, 2, -8), Some(vec![4, 5, 6, 255, 1, 2, 3, 255]));
        assert_eq!(pack(&data[..8], 1, 2, 8), None);
    }

    #[test]
    fn a_reel_holds_a_whole_film_and_starts_over() {
        let path = std::env::temp_dir().join(format!("tern-reel-{}.mp4", std::process::id()));
        std::fs::write(&path, include_bytes!("../assets/demo/clip/goat.mp4")).unwrap();
        let reel = Reel::read(&path, 160).unwrap();
        assert!((2.3..2.6).contains(&reel.seconds) && (20..=HELD as usize).contains(&reel.frames.len()), "{} in {} s", reel.frames.len(), reel.seconds);
        let size = reel.picture(0).unwrap().size(0);
        assert_eq!((size.width.0, size.height.0), (160, 120));
        let last = reel.frames.len() - 1;
        assert_eq!((reel.due(0.), reel.due(reel.seconds - 0.001), reel.due(reel.seconds * 3.)), (0, last, 0));
        assert!(reel.due(1.) > 0 && reel.due(1.) == reel.due(1. + reel.seconds) && reel.picture(last + 1).is_none());
        std::fs::remove_file(path).ok();
    }

    /// The two converters have to agree about which way is up, about colours, and about where a picture ends.
    #[test]
    fn a_reel_looks_like_the_film() {
        let path = std::env::temp_dir().join(format!("tern-light-{}.mp4", std::process::id()));
        // 360 pixels each way, which 16 does not divide.
        std::fs::write(&path, include_bytes!("../assets/demo/clip/note.mp4")).unwrap();
        let film = Reader::open(&path, false).unwrap().next().unwrap().unwrap();
        let reel = Reel::read(&path, 4000).unwrap().picture(0).unwrap();
        assert_eq!((film.width, film.height, reel.size(0).width.0, reel.size(0).height.0), (360, 360, 360, 360));
        let (a, b) = (&film.bgra, reel.as_bytes(0).unwrap());
        let far = |part: std::ops::Range<usize>| a[part.clone()].iter().zip(&b[part.clone()]).map(|(a, b)| a.abs_diff(*b) as usize).sum::<usize>() / part.len();
        let row = 360 * 4;
        assert!(far(0..a.len()) < 12 && far(a.len() - row..a.len()) < 20, "{} and {} steps apart", far(0..a.len()), far(a.len() - row..a.len()));
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn large_videos_shrink_to_even_sizes() {
        assert_eq!(bounded(3840, 2160, 1600), (1600, 900));
        assert_eq!(bounded(641, 361, 1600), (640, 360));
        assert_eq!(bounded(1, 1, 1600), (2, 2));
    }

    /// Windows does not refuse these but ends the program that asks, so whoever breaks this sees no failed test: the
    /// whole run stops with an access violation.
    #[test]
    fn a_film_with_a_part_missing_is_not_given_to_windows() {
        let path = std::env::temp_dir().join(format!("tern-damaged-{}.mp4", std::process::id()));
        let film = include_bytes!("../assets/demo/clip/note.mp4");
        let refused = |film: &[u8]| {
            std::fs::write(&path, film).unwrap();
            let refused = is_whole(&path).is_err();
            assert_eq!(poster(&path).is_none(), refused);
            refused
        };
        assert!(!refused(film));
        // Junk at the end is common, and does no harm.
        assert!(!refused(&[&film[..], &[0, 0, 0, 2, 9, 9, 9, 9, 9]].concat()));
        for part in [b"mdia", b"minf", b"stbl"] {
            let mut film = film.to_vec();
            let at = film.windows(4).position(|w| w == part).unwrap();
            film[at..at + 4].copy_from_slice(b"free");
            assert!(refused(&film));
            // The same with a size that leads out of where it is.
            film[at..at + 4].copy_from_slice(part);
            film[at - 4] = 0x7f;
            assert!(refused(&film));
        }
        let at = film.windows(4).position(|w| w == b"moov").unwrap() - 4;
        let empty = [&film[..at], &[0, 0, 0, 16], b"moov", &[0, 0, 0, 8], b"trak", &film[at..]].concat();
        assert!(refused(&empty), "there may be more than one");
        // Hidden behind something that does not fit, whatever Windows makes of that.
        assert!(refused(&[&[0, 0, 0, 1], &b"free"[..], &empty].concat()));
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn a_file_that_is_no_video_is_refused() {
        let path = std::env::temp_dir().join(format!("tern-not-a-video-{}.mp4", std::process::id()));
        std::fs::write(&path, b"nothing").ok();
        assert!(poster(&path).is_none());
        assert!(open(path.clone()).is_err() && Reel::read(&path, 100).is_err());
        std::fs::remove_file(path).ok();
    }
}
