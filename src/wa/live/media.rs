//! Files: preparing what is sent and fetching what was received.

use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, imageops::FilterType};
use whatsapp_rust::download::{ClientDownloadError, DownloadLimits};
use whatsapp_rust::wacore::download::Downloadable;
use whatsapp_rust::{MediaRetryResult, MediaReuploadRequest};

use super::*;
use crate::wa::{Upload, card, convert};

/// Larger files are sent from where they are instead of being copied first.
const COPY_LIMIT: u64 = 64_000_000;
/// The upload holds the whole file in memory.
const SEND_LIMIT: u64 = 512_000_000;
/// More than any camera makes. A small file can claim to hold a picture that fills the memory.
const PIXELS: u64 = 250_000_000;
/// The same for pictures of web pages, which nobody here chose.
const PAGE_PIXELS: u64 = 40_000_000;

/// How long the longer side of a photo is when it is sent, and the quality of the JPEG.
type Size = (u32, u8);
/// What WhatsApp's own programs send unless they are asked for more.
pub const USUAL: Size = (1600, 88);
pub const HD: Size = (4096, 92);
/// Phones stop showing a video in a status after this many seconds.
pub const STATUS_SECONDS: u32 = 90;

/// A file ready to be filed and sent.
pub struct Prepared {
    pub kind: Kind,
    pub media: Media,
    pub caption: String,
    /// For the conversation, up to 480 px.
    pub thumb: Option<Vec<u8>>,
    /// Travels inside the message, up to 100 px.
    pub wire_thumb: Option<Vec<u8>>,
    /// It can be opened once.
    pub once: bool,
}

pub fn mime_of(path: &Path) -> &'static str {
    mime_guess2::from_path(path).first_raw().unwrap_or("application/octet-stream")
}

/// How a file of this type is sent. Anything the phone may not play goes as a document.
pub fn choose(mime: &str, as_document: bool) -> Kind {
    if as_document {
        return Kind::Document;
    }
    match mime {
        "image/jpeg" | "image/png" | "image/webp" => Kind::Image,
        "video/mp4" | "video/3gpp" | "video/quicktime" => Kind::Video,
        "audio/mpeg" | "audio/mp4" | "audio/aac" | "audio/ogg" | "audio/amr" | "audio/m4a" | "audio/x-m4a" => Kind::Audio,
        _ => Kind::Document,
    }
}

/// The size of a file that can be sent, or why it cannot.
fn sendable(path: &Path) -> Result<u64> {
    let size = std::fs::metadata(path).ok().filter(|m| m.is_file()).map(|m| m.len());
    let Some(size) = size else { bail!("The file could not be opened. It may have been moved or deleted.") };
    if size == 0 {
        bail!("The file is empty, so there is nothing to send.");
    }
    if size > SEND_LIMIT {
        bail!("The file is larger than {}. Send a smaller one.", human_size(SEND_LIMIT));
    }
    Ok(size)
}

/// Copies, converts and measures a file. Blocking: run it off the network threads.
pub fn prepare(upload: Upload, dir: &Path, id: &str) -> Result<Prepared> {
    match upload {
        Upload::Once(upload) => {
            let ready = prepare(*upload, dir, id)?;
            if !matches!(ready.kind, Kind::Image | Kind::Video | Kind::Voice) {
                // The copy that was made to be sent; the file itself is somewhere else.
                if let Some(copy) = ready.media.path.map(PathBuf::from).filter(|p| p.starts_with(dir)) {
                    let _ = std::fs::remove_file(copy);
                }
                bail!("Phones cannot show this file, so it cannot be viewed once. Send it as a file instead.");
            }
            // Nothing gives away what it is before it is opened.
            Ok(Prepared { once: true, thumb: None, wire_thumb: None, ..ready })
        }
        Upload::Gif { path } => {
            let ready = prepare(Upload::File { path, caption: String::new(), as_document: false, hd: false }, dir, id)?;
            if ready.kind != Kind::Video {
                bail!("This GIF could not be read. Choose another one.");
            }
            Ok(Prepared { kind: Kind::Gif, ..ready })
        }
        Upload::Voice { ogg, seconds, waveform } => {
            let path = dir.join(format!("{id}.ogg"));
            write(&path, &ogg)?;
            let media = Media {
                mime: "audio/ogg; codecs=opus".into(),
                size: ogg.len() as u64,
                seconds,
                waveform,
                path: Some(text(&path)),
                ..Default::default()
            };
            Ok(Prepared { kind: Kind::Voice, media, caption: String::new(), thumb: None, wire_thumb: None, once: false })
        }
        Upload::Sticker { path } => sticker(&path, dir, id),
        Upload::File { path, caption, as_document, hd } => {
            let size = sendable(&path)?;
            let mime = mime_of(&path).to_owned();
            let kind = choose(&mime, as_document);
            let image = match kind {
                Kind::Video => first_picture(&path),
                _ if mime.starts_with("image/") => open(&path).ok(),
                _ => None,
            };
            if kind == Kind::Image && let Some(image) = image {
                return photo(image, caption, hd, dir, id);
            }
            // A photo that cannot be read may still open on the other side.
            let kind = if kind == Kind::Image { Kind::Document } else { kind };
            let file_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Document".into());
            let kept = if size <= COPY_LIMIT {
                let to = dir.join(local_name(id, &mime, if kind == Kind::Document { &file_name } else { "" }));
                std::fs::copy(&path, &to).say("The file could not be copied. Check that the disk is not full.")?;
                to
            } else {
                path.clone()
            };
            let mut media = Media { mime, size, file_name, path: Some(text(&kept)), ..Default::default() };
            if kind == Kind::Video && let Some((width, height, seconds)) = measure_mp4(&path) {
                (media.width, media.height, media.seconds) = (width, height, seconds);
            }
            if kind == Kind::Audio && let Ok(seconds) = crate::audio::seconds(&path) {
                media.seconds = seconds;
            }
            let image = image.as_ref();
            Ok(Prepared {
                kind,
                media,
                caption,
                thumb: image.and_then(|i| jpeg(i, 480, 80).ok()),
                wire_thumb: image.and_then(|i| jpeg(i, 100, 60).ok()),
                once: false,
            })
        }
    }
}

/// How many bytes a photo has when it is sent, in the usual size and in HD. Blocking, and slow for a large one.
pub fn weigh(path: &Path) -> Option<[u64; 2]> {
    let image = open(path).ok()?;
    let bytes = |(edge, quality): Size| jpeg(&image, edge, quality).ok().map(|b| b.len() as u64);
    let usual = bytes(USUAL)?;
    let hd = size_of(&image, true);
    Some([usual, if hd == USUAL { usual } else { bytes(hd)? }])
}

fn size_of(image: &DynamicImage, hd: bool) -> Size {
    if hd && is_large((image.width(), image.height())) { HD } else { USUAL }
}

/// The width and height of a picture, from its header alone.
pub fn pixels(path: &Path) -> Option<(u32, u32)> {
    ImageReader::open(path).ok()?.with_guessed_format().ok()?.into_dimensions().ok()
}

/// Whether a photo loses something in the usual size.
pub fn is_large((width, height): (u32, u32)) -> bool {
    width.max(height) > USUAL.0
}

/// A photo or video as it is shown before it is posted.
pub struct Look {
    pub kind: Kind,
    pub seconds: u32,
    /// Upright and not larger than it has to be. Windows may not have what it takes to read a video.
    pub picture: Option<Vec<u8>>,
}

/// Looks at a file for a status, or says why it cannot be one. Blocking.
pub fn look(path: &Path) -> Result<Look> {
    sendable(path)?;
    let show = |image: &DynamicImage| jpeg(image, 900, 85).ok();
    match choose(mime_of(path), false) {
        Kind::Image => Ok(Look { kind: Kind::Image, seconds: 0, picture: show(&open(path)?) }),
        Kind::Video => {
            let seconds = measure_mp4(path).map_or(0, |m| m.2);
            if seconds > STATUS_SECONDS {
                bail!("This video lasts {}. In a status it can last {}, so shorten it first.", clock(seconds), clock(STATUS_SECONDS));
            }
            Ok(Look { kind: Kind::Video, seconds, picture: first_picture(path).as_ref().and_then(show) })
        }
        _ => bail!("Only photos and MP4 videos can be a status."),
    }
}

fn open(path: &Path) -> Result<DynamicImage> {
    let file = std::fs::File::open(path).say("The picture could not be opened. It may have been moved or deleted.")?;
    decode(std::io::BufReader::new(file), PIXELS)
}

fn first_picture(video: &Path) -> Option<DynamicImage> {
    image::load_from_memory(&crate::video::poster(video)?.0).ok()
}

/// Photos are always written anew: this turns them upright and drops the place and camera
/// details that cameras hide in the file.
fn photo(image: DynamicImage, caption: String, hd: bool, dir: &Path, id: &str) -> Result<Prepared> {
    let (edge, quality) = size_of(&image, hd);
    let bytes = jpeg(&image, edge, quality)?;
    let path = dir.join(format!("{id}.jpg"));
    write(&path, &bytes)?;
    let (width, height) = fit(image.width(), image.height(), edge);
    let media = Media {
        mime: "image/jpeg".into(),
        size: bytes.len() as u64,
        width,
        height,
        path: Some(text(&path)),
        ..Default::default()
    };
    Ok(Prepared { kind: Kind::Image, media, caption, thumb: Some(jpeg(&image, 480, 80)?), wire_thumb: Some(jpeg(&image, 100, 60)?), once: false })
}

fn sticker(path: &Path, dir: &Path, id: &str) -> Result<Prepared> {
    let bytes = std::fs::read(path).say("The sticker could not be opened. It may have been moved or deleted.")?;
    let animated = bytes.starts_with(b"RIFF") && bytes.get(12..16) == Some(b"VP8X") && bytes.get(20).is_some_and(|f| f & 2 != 0);
    let image = decode(Cursor::new(&bytes), PIXELS)?;
    let ready = image::guess_format(&bytes).ok() == Some(ImageFormat::WebP) && image.width() <= 512 && image.height() <= 512;
    let (bytes, width, height) = if ready {
        (bytes, image.width(), image.height())
    } else {
        let small = image.resize(512, 512, FilterType::Lanczos3).to_rgba8();
        let mut canvas = image::RgbaImage::new(512, 512);
        let (x, y) = ((512 - small.width()) / 2, (512 - small.height()) / 2);
        image::imageops::overlay(&mut canvas, &small, x as i64, y as i64);
        let mut out = Cursor::new(vec![]);
        canvas.write_to(&mut out, ImageFormat::WebP).say("The picture could not be turned into a sticker.")?;
        (out.into_inner(), 512, 512)
    };
    let to = dir.join(format!("{id}.webp"));
    write(&to, &bytes)?;
    let media = Media {
        mime: "image/webp".into(),
        size: bytes.len() as u64,
        width,
        height,
        animated: animated && ready,
        path: Some(text(&to)),
        ..Default::default()
    };
    Ok(Prepared { kind: Kind::Sticker, media, caption: String::new(), thumb: None, wire_thumb: None, once: false })
}

fn decode(source: impl std::io::BufRead + Seek, most: u64) -> Result<DynamicImage> {
    const UNREADABLE: &str = "The picture could not be read. Save it as a JPEG or PNG and try again.";
    let mut decoder = ImageReader::new(source).with_guessed_format().say(UNREADABLE)?.into_decoder().say(UNREADABLE)?;
    let (width, height) = decoder.dimensions();
    if width as u64 * height as u64 > most {
        bail!("The picture is too large. Make it smaller and try again.");
    }
    let turn = decoder.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut image = DynamicImage::from_decoder(decoder).say(UNREADABLE)?;
    image.apply_orientation(turn);
    Ok(image)
}

fn fit(width: u32, height: u32, edge: u32) -> (u32, u32) {
    let largest = width.max(height).max(1);
    if largest <= edge {
        return (width, height);
    }
    let scale = |v: u32| ((v as u64 * edge as u64 + largest as u64 / 2) / largest as u64).max(1) as u32;
    (scale(width), scale(height))
}

/// A JPEG of at most `edge` pixels; transparent parts become white, as on the phone.
fn jpeg(image: &DynamicImage, edge: u32, quality: u8) -> Result<Vec<u8>> {
    let (width, height) = fit(image.width(), image.height(), edge);
    let small = if (width, height) == (image.width(), image.height()) {
        image.clone()
    } else {
        image.resize_exact(width, height, FilterType::Triangle)
    };
    let rgb = if small.color().has_alpha() {
        let mut canvas = image::RgbaImage::from_pixel(width, height, image::Rgba([255; 4]));
        image::imageops::overlay(&mut canvas, &small.to_rgba8(), 0, 0);
        DynamicImage::ImageRgba8(canvas).to_rgb8()
    } else {
        small.to_rgb8()
    };
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality)
        .encode_image(&rgb)
        .say("The picture could not be prepared for sending.")?;
    Ok(out)
}

pub fn link_thumb(bytes: &[u8]) -> Option<Vec<u8>> {
    jpeg(&decode(Cursor::new(bytes), PAGE_PIXELS).ok()?, 300, 75).ok()
}

/// A centred square for profile and group pictures.
pub fn square(path: &Path) -> Result<Vec<u8>> {
    let image = open(path)?;
    let edge = image.width().min(image.height());
    let cut = image.crop_imm((image.width() - edge) / 2, (image.height() - edge) / 2, edge, edge);
    jpeg(&cut, 640, 88)
}

fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    std::fs::write(path, bytes).say("The file could not be saved. Check that the disk is not full.")
}

pub(super) fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Width, height and length of an MP4, from the `moov` box.
fn measure_mp4(path: &Path) -> Option<(u32, u32, u32)> {
    let mut file = std::fs::File::open(path).ok()?;
    let end = file.metadata().ok()?.len();
    let mut at = 0;
    while at + 8 <= end {
        file.seek(SeekFrom::Start(at)).ok()?;
        let mut head = [0u8; 16];
        let got = file.read(&mut head).ok()?;
        if got < 8 {
            return None;
        }
        let (size, start) = match u32::from_be_bytes(head[..4].try_into().ok()?) {
            0 => (end - at, 8),
            1 => (u64::from_be_bytes(head[8..].try_into().ok()?), 16),
            n => (n as u64, 8),
        };
        if &head[4..8] == b"moov" {
            let mut moov = vec![0; size.checked_sub(start)?.min(16_000_000) as usize];
            file.seek(SeekFrom::Start(at + start)).ok()?;
            let got = file.read(&mut moov).ok()?;
            return Some(read_moov(&moov[..got]));
        }
        at = at.checked_add(size.max(8))?;
    }
    None
}

fn read_moov(moov: &[u8]) -> (u32, u32, u32) {
    let (mut width, mut height, mut seconds) = (0, 0, 0);
    for (name, body) in boxes(moov) {
        let number = |at: usize| body.get(at..at + 4).map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
        match name {
            b"mvhd" => {
                let (scale, length) = if body.first() == Some(&1) { (number(20), number(28)) } else { (number(12), number(16)) };
                seconds = length.checked_div(scale).unwrap_or(0);
            }
            b"trak" => {
                for (_, t) in boxes(body).filter(|(name, _)| *name == b"tkhd") {
                    let Some(tail) = t.len().checked_sub(44) else { continue };
                    let read = |at: usize| u32::from_be_bytes([t[at], t[at + 1], t[at + 2], t[at + 3]]);
                    let (w, h) = (read(t.len() - 8) >> 16, read(t.len() - 4) >> 16);
                    if w > width {
                        // Phones film sideways and note the turn in the track's matrix.
                        let turned = read(tail) == 0;
                        (width, height) = if turned { (h, w) } else { (w, h) };
                    }
                }
            }
            _ => {}
        }
    }
    (width, height, seconds)
}

/// Takes out of a video where and with what it was filmed, which phones write into it. The boxes that hold such things
/// are emptied and get the name of one that every player skips, so that nothing else moves.
pub fn without_place(data: &mut [u8]) {
    let mut at = 0;
    while let Some(head) = data.get(at..at + 8) {
        let short = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as u64;
        let long = data.get(at + 8..at + 16).map(|b| u64::from_be_bytes(b.try_into().unwrap()));
        let (size, start) = match short {
            0 => ((data.len() - at) as u64, 8),
            1 => (long.unwrap_or(0), 16),
            n => (n, 8),
        };
        let end = at.saturating_add(usize::try_from(size).unwrap_or(usize::MAX)).min(data.len());
        // Damaged, or not such a file at all. It is left as it is.
        if size < start as u64 || at + start > end {
            return;
        }
        match &data[at + 4..at + 8] {
            b"moov" | b"trak" => without_place(&mut data[at + start..end]),
            b"udta" | b"meta" | b"uuid" => {
                data[at + 4..at + 8].copy_from_slice(b"free");
                data[at + start..end].fill(0);
            }
            _ => {}
        }
        at = end;
    }
}

fn boxes(mut data: &[u8]) -> impl Iterator<Item = (&[u8; 4], &[u8])> {
    std::iter::from_fn(move || {
        let size = u32::from_be_bytes(data.get(..4)?.try_into().ok()?) as usize;
        let name = data.get(4..8)?.try_into().ok()?;
        let body = data.get(8..size.max(8).min(data.len()))?;
        data = &data[size.max(8).min(data.len())..];
        Some((name, body))
    })
}

/// A file name for downloaded media. The id and name come from other people, so everything that
/// could leave the folder or name a Windows device is dropped.
pub fn local_name(id: &str, mime: &str, file_name: &str) -> String {
    let safe = |s: &str, extra: &str| -> String {
        s.chars().map(|c| if c.is_alphanumeric() || extra.contains(c) { c } else { '_' }).collect()
    };
    let id: String = safe(id, "").chars().take(64).collect();
    let name = safe(file_name, " .-()");
    let name = name.trim_matches([' ', '.']);
    if !name.is_empty() {
        // Keep the end, where the extension is.
        let skip = name.chars().count().saturating_sub(100);
        return format!("{id}-{}", name.chars().skip(skip).collect::<String>());
    }
    let mime = mime.split(';').next().unwrap_or_default().trim();
    let extension = match mime {
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        "audio/ogg" => "ogg",
        "audio/mpeg" => "mp3",
        "audio/mp4" | "audio/aac" | "audio/x-m4a" => "m4a",
        "video/mp4" => "mp4",
        _ => mime_guess2::get_mime_extensions_str(mime).and_then(|e| e.first().copied()).unwrap_or("bin"),
    };
    format!("{id}.{extension}")
}

/// The part of a message that points at a file on WhatsApp's servers.
fn attachment(m: &wa::Message) -> Option<&(dyn Downloadable + Send + Sync)> {
    if let Some(i) = m.image_message.as_option() {
        Some(i)
    } else if let Some(v) = m.video_message.as_option().or(m.ptv_message.as_option()) {
        Some(v)
    } else if let Some(a) = m.audio_message.as_option() {
        Some(a)
    } else if let Some(d) = m.document_message.as_option() {
        Some(d)
    } else if let Some(s) = m.sticker_message.as_option() {
        Some(s)
    } else {
        None
    }
}

/// Points a message at a file's new place and returns the key it is locked with.
fn relocate(m: &mut wa::Message, to: Option<String>) -> Option<Vec<u8>> {
    macro_rules! each {
        ($($field:ident),+) => { $(
            if let Some(v) = m.$field.as_option_mut() {
                if to.is_some() {
                    v.direct_path = to;
                    v.url = None;
                }
                return v.media_key.clone();
            }
        )+ };
    }
    each!(image_message, video_message, ptv_message, audio_message, document_message, sticker_message);
    None
}

/// Marks a file as one from the internet, as browsers do. Windows then asks before it runs a program
/// and Office opens a document for reading only.
fn mark_foreign(path: &Path) {
    let mark = format!("{}:Zone.Identifier", text(path));
    if let Err(error) = std::fs::write(mark, "[ZoneTransfer]\r\nZoneId=3\r\n") {
        log::debug!("a file could not be marked: {error}");
    }
}

/// Ends once a file has not grown for a minute.
async fn stands_still(file: &Path) {
    let size = || std::fs::metadata(file).map_or(0, |m| m.len());
    let (mut last, mut quiet) = (size(), 0);
    while quiet < 6 {
        tokio::time::sleep(Duration::from_secs(10)).await;
        let now = size();
        quiet = if now == last { quiet + 1 } else { 0 };
        last = now;
    }
}

enum Failure {
    /// The servers no longer have the file.
    Gone,
    Other(anyhow::Error),
}

impl From<anyhow::Error> for Failure {
    fn from(error: anyhow::Error) -> Self {
        Self::Other(error)
    }
}

impl Live {
    /// Fetches a message's file. `asked` is false for automatic downloads, which fail quietly.
    pub async fn download(self: &Arc<Self>, chat: String, id: String, asked: bool) {
        let key = (chat.clone(), id.clone());
        if !self.state.lock().downloading.insert(key.clone()) {
            return;
        }
        // What a message says about the size of its file is up to whoever sent it.
        let most = self.policy.read().auto_limit + 1_000_000;
        let limits = if asked { DownloadLimits::default() } else { DownloadLimits::new(most, most) };
        let result = self.fetch(&chat, &id, limits).await;
        self.state.lock().downloading.remove(&key);
        match result {
            Ok(path) => {
                self.keep(self.store.update_detail(&chat, &id, |d| {
                    if let Some(media) = &mut d.media {
                        media.path = Some(path.clone());
                    }
                }));
                // The message may have been deleted meanwhile.
                self.discard(Ok(vec![path]));
                self.emit(Out::Messages(chat));
            }
            Err(error) if asked => self.emit(Out::DownloadFailed { chat, id, error: error.to_string() }),
            Err(error) => log::debug!("automatic download failed: {error}"),
        }
    }

    async fn fetch(&self, chat: &str, id: &str, limits: DownloadLimits) -> Result<String> {
        let stored = self.keep(self.store.message(chat, id)).flatten().context("This message is no longer here.")?;
        let gone = if stored.is_post() {
            "This file is no longer on WhatsApp's servers."
        } else {
            "This file is no longer on WhatsApp's servers. Ask for it to be sent again."
        };
        let media = stored.detail.media.context("This message has no file.")?;
        if let Some(path) = media.path.filter(|p| Path::new(p).exists()) {
            return Ok(path);
        }
        let raw = self.keep(self.store.raw(chat, id)).flatten();
        let mut message = card::with_file(raw.and_then(|r| convert::decode(&r)).context(gone)?.into_base_message());
        let client = self.client()?;
        let name = if stored.kind == Kind::Document { media.file_name.as_str() } else { "" };
        let target = self.paths.media().join(local_name(id, &media.mime, name));
        let foreign = || {
            if stored.kind == Kind::Document {
                mark_foreign(&target);
            }
            Ok(text(&target))
        };
        match self.save(&client, &message, &target, limits).await {
            Ok(()) => return foreign(),
            Err(Failure::Gone) => {}
            Err(Failure::Other(error)) => return Err(error),
        }
        // Files leave the servers after a few weeks; the phone can put them back.
        let key: [u8; 32] = relocate(&mut message, None).and_then(|k| k.try_into().ok()).context(gone)?;
        let (place, _) = self.locate(&client, chat, id).await?;
        let request = MediaReuploadRequest { target: place.reference()?, media_key: &key };
        let answer = client
            .media_reupload()
            .request(&request)
            .await
            .say("This file has expired and your phone did not answer. Open WhatsApp on your phone and try again.")?;
        let MediaRetryResult::Success { direct_path, .. } = answer else { bail!("{gone}") };
        relocate(&mut message, Some(direct_path));
        match self.save(&client, &message, &target, limits).await {
            Ok(()) => foreign(),
            Err(Failure::Gone) => bail!("{gone}"),
            Err(Failure::Other(error)) => Err(error),
        }
    }

    /// Streams to a neighbour and renames, so a half-finished file never looks complete.
    async fn save(&self, client: &Client, message: &wa::Message, target: &Path, limits: DownloadLimits) -> std::result::Result<(), Failure> {
        const DISK: &str = "The file could not be saved. Check that the disk is not full.";
        let file = attachment(message).context("This message has no file.")?;
        let part = PathBuf::from(format!("{}.part", text(target)));
        let writer = std::fs::File::create(&part).say(DISK)?;
        // The library waits for a server that went silent for as long as it takes.
        let result = tokio::select! {
            result = client.download_to_writer(file, writer, limits) => result,
            _ = stands_still(&part) => {
                let _ = std::fs::remove_file(&part);
                return Err(anyhow!("The download stopped. Check your connection and try again.").into());
            }
        };
        match result {
            Ok(writer) => {
                drop(writer);
                std::fs::rename(&part, target).say(DISK)?;
                Ok(())
            }
            Err(error) => {
                let _ = std::fs::remove_file(&part);
                log::debug!("download failed: {error}");
                Err(match error {
                    ClientDownloadError::ReferenceRejected(_) => Failure::Gone,
                    ClientDownloadError::WriterIo(_) => anyhow!(DISK).into(),
                    _ => anyhow!("The file could not be downloaded. Check your connection and try again.").into(),
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tern-media-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn types_choose_how_files_are_sent() {
        assert_eq!(choose("image/png", false), Kind::Image);
        assert_eq!(choose("image/png", true), Kind::Document);
        assert_eq!(choose("image/gif", false), Kind::Document);
        assert_eq!(choose("video/mp4", false), Kind::Video);
        assert_eq!(choose("video/x-matroska", false), Kind::Document);
        assert_eq!(choose("audio/mpeg", false), Kind::Audio);
        assert_eq!(choose("application/pdf", false), Kind::Document);
    }

    #[test]
    fn names_from_strangers_stay_in_the_folder() {
        assert_eq!(local_name("../../x", "image/jpeg", ""), "______x.jpg");
        assert_eq!(local_name("AB", "application/pdf", "..\\..\\evil:name.pdf"), "AB-_.._evil_name.pdf");
        assert_eq!(local_name("AB", "audio/ogg; codecs=opus", ""), "AB.ogg");
        assert!(local_name("AB", "", &format!("{}.pdf", "é".repeat(300))).ends_with(".pdf"));
        assert_eq!(local_name("AB", "nonsense", ""), "AB.bin");
    }

    #[test]
    fn photos_become_jpegs_with_small_thumbnails() {
        let dir = folder("photo");
        let source = dir.join("in.png");
        image::RgbaImage::from_pixel(1200, 600, image::Rgba([255, 0, 0, 0])).save(&source).unwrap();
        let p = prepare(Upload::File { path: source, caption: "hi".into(), as_document: false, hd: false }, &dir, "ID").unwrap();
        assert_eq!((p.kind, p.media.width, p.media.height, p.caption.as_str()), (Kind::Image, 1200, 600, "hi"));
        let saved = image::open(p.media.path.unwrap()).unwrap().to_rgb8();
        assert!(saved.get_pixel(5, 5).0.iter().all(|v| *v > 250), "transparent becomes white");
        let thumb = image::load_from_memory(&p.thumb.unwrap()).unwrap();
        let wire = image::load_from_memory(&p.wire_thumb.unwrap()).unwrap();
        assert_eq!((thumb.width(), wire.width(), wire.height()), (480, 100, 50));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A picture that JPEG cannot make small, so that sizes mean something.
    fn grain(width: u32, height: u32) -> image::RgbImage {
        let mut seed = 7u32;
        image::RgbImage::from_fn(width, height, |x, y| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            image::Rgb([(x / 9) as u8, (y / 7) as u8, (seed >> 25) as u8])
        })
    }

    #[test]
    fn photos_come_in_two_sizes_and_weigh_what_was_said() {
        let dir = folder("hd");
        let source = dir.join("in.png");
        grain(4400, 2200).save(&source).unwrap();
        assert_eq!(pixels(&source), Some((4400, 2200)));
        let said = weigh(&source).unwrap();
        for (hd, width) in [(false, 1600), (true, 4096)] {
            let upload = Upload::File { path: source.clone(), caption: String::new(), as_document: false, hd };
            let m = prepare(upload, &dir, "ID").unwrap().media;
            assert_eq!((m.width, m.height, m.size), (width, width / 2, said[hd as usize]));
            assert_eq!(std::fs::metadata(m.path.unwrap()).unwrap().len(), m.size);
        }
        assert!(said[1] > said[0]);
        // For one that is not larger than usual it makes no difference.
        assert!(is_large((1601, 10)) && is_large((10, 4096)) && !is_large((1600, 1600)));
        grain(900, 1200).save(&source).unwrap();
        let [usual, hd] = weigh(&source).unwrap();
        let m = prepare(Upload::File { path: source, caption: String::new(), as_document: false, hd: true }, &dir, "ID").unwrap().media;
        assert_eq!((m.width, m.height, m.size, hd), (900, 1200, usual, usual));
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn clip(dir: &Path) -> PathBuf {
        let path = dir.join("goat.mp4");
        std::fs::write(&path, include_bytes!("../../../assets/demo/clip/goat.mp4")).unwrap();
        path
    }

    #[test]
    fn a_video_does_not_say_where_it_was_filmed() {
        fn boxed(name: &[u8; 4], body: &[u8]) -> Vec<u8> {
            [&(body.len() as u32 + 8).to_be_bytes()[..], name, body].concat()
        }
        let place = b"+52.3702+004.8952/";
        let film = include_bytes!("../../../assets/demo/clip/goat.mp4");
        let at = film.windows(4).position(|w| w == b"moov").unwrap() - 4;
        let size = u32::from_be_bytes(film[at..at + 4].try_into().unwrap()) as usize;
        // As phones write it: for the whole film, for a picture of it, and once more in a way of Apple's.
        let trak = boxed(b"trak", &boxed(b"udta", place));
        let more = [boxed(b"udta", &boxed(b"\xa9xyz", place)), trak, boxed(b"meta", place)].concat();
        let moov = boxed(b"moov", &[&film[at + 8..at + size], &more].concat());
        let mut data = [&film[..at], &moov, &film[at + size..], &boxed(b"uuid", place)].concat();
        let has_place = |data: &[u8]| data.windows(place.len()).filter(|w| w == place).count();
        let (before, size) = (read_moov(&moov[8..]), data.len());
        assert_eq!(has_place(&data), 4);
        // The film itself may contain any bytes, and is not looked into.
        let mut long = [&1u32.to_be_bytes()[..], b"mdat", &(16 + place.len() as u64).to_be_bytes(), place].concat();
        long.extend(boxed(b"meta", place));
        without_place(&mut long);
        assert_eq!(has_place(&long), 1);

        // Nothing breaks where it ends too early.
        for end in (0..data.len()).step_by(997) {
            without_place(&mut data[..end].to_vec());
        }
        without_place(&mut data);
        assert_eq!((has_place(&data), data.len(), read_moov(&data[at + 8..at + moov.len()])), (0, size, before));
        let mut whole = [&film[..], &boxed(b"uuid", place)].concat();
        without_place(&mut whole);
        assert_eq!((has_place(&whole), whole.windows(4).any(|w| w == b"udta")), (0, false));
        let dir = folder("place");
        std::fs::write(dir.join("clean.mp4"), &whole).unwrap();
        assert!(first_picture(&dir.join("clean.mp4")).is_some(), "it still plays");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn what_is_viewed_once_shows_nothing_of_itself() {
        let dir = folder("once");
        let source = dir.join("in.png");
        grain(300, 200).save(&source).unwrap();
        let file = |path: PathBuf| Upload::File { path, caption: "look".into(), as_document: false, hd: false };
        let p = prepare(Upload::Once(Box::new(file(source))), &dir, "ID").unwrap();
        assert_eq!((p.once, p.kind, p.thumb, p.wire_thumb, p.caption.as_str()), (true, Kind::Image, None, None, "look"));
        assert_eq!(prepare(Upload::Once(Box::new(file(clip(&dir)))), &dir, "ID").unwrap().kind, Kind::Video);
        // What would go out as a document would stay there for good.
        let text = dir.join("in.txt");
        std::fs::write(&text, "hi").unwrap();
        assert!(prepare(Upload::Once(Box::new(file(text.clone()))), &dir, "NO").err().unwrap().to_string().contains("viewed once"));
        assert!(text.exists() && !dir.join("NO-in.txt").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn videos_and_gifs_come_with_their_first_picture() {
        let dir = folder("clip");
        let video = prepare(Upload::File { path: clip(&dir), caption: String::new(), as_document: false, hd: false }, &dir, "V").unwrap();
        assert_eq!((video.kind, video.media.width, video.media.height, video.media.seconds), (Kind::Video, 480, 360, 2));
        let small = image::load_from_memory(&video.wire_thumb.unwrap()).unwrap();
        assert_eq!((small.width(), small.height()), (100, 75));
        let gif = prepare(Upload::Gif { path: clip(&dir) }, &dir, "G").unwrap();
        assert_eq!((gif.kind, gif.media.mime.as_str(), gif.thumb.is_some()), (Kind::Gif, "video/mp4", true));
        let broken = dir.join("answer.html");
        std::fs::write(&broken, "<p>no</p>").unwrap();
        assert!(prepare(Upload::Gif { path: broken }, &dir, "G").is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_status_is_a_photo_or_a_short_video() {
        let dir = folder("status");
        let video = look(&clip(&dir)).unwrap();
        assert_eq!((video.kind, video.seconds, video.picture.is_some()), (Kind::Video, 2, true));
        let photo = dir.join("in.png");
        grain(1800, 1200).save(&photo).unwrap();
        let shown = image::load_from_memory(&look(&photo).unwrap().picture.unwrap()).unwrap();
        assert_eq!((shown.width(), shown.height()), (900, 600));
        // The same film, said to last ten times as long.
        let mut long = std::fs::read(clip(&dir)).unwrap();
        let at = long.windows(4).position(|w| w == b"mvhd").unwrap() + 4 + 16;
        let second = u32::from_be_bytes(long[at - 4..at].try_into().unwrap());
        long[at..at + 4].copy_from_slice(&(151 * second).to_be_bytes());
        std::fs::write(dir.join("long.mp4"), long).unwrap();
        let why = |name: &str| look(&dir.join(name)).err().unwrap().to_string();
        assert!(why("long.mp4").contains("lasts 2:31") && why("long.mp4").contains("1:30"));
        std::fs::write(dir.join("notes.pdf"), b"%PDF").unwrap();
        assert!(why("notes.pdf").contains("Only photos and MP4 videos") && why("nothing.png").contains("could not be opened"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn stickers_are_made_to_fit() {
        let dir = folder("sticker");
        let source = dir.join("in.png");
        image::RgbaImage::new(1000, 200).save(&source).unwrap();
        let p = prepare(Upload::Sticker { path: source }, &dir, "ID").unwrap();
        assert_eq!((p.kind, p.media.width, p.media.height, p.media.mime.as_str()), (Kind::Sticker, 512, 512, "image/webp"));
        let again = prepare(Upload::Sticker { path: p.media.path.clone().unwrap().into() }, &dir, "ID2").unwrap();
        assert_eq!(std::fs::read(again.media.path.unwrap()).unwrap(), std::fs::read(p.media.path.unwrap()).unwrap());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn missing_and_empty_files_are_explained() {
        let dir = folder("missing");
        let send = |path: PathBuf| prepare(Upload::File { path, caption: String::new(), as_document: false, hd: false }, &dir, "ID").err().unwrap().to_string();
        assert!(send(dir.join("nope.pdf")).contains("could not be opened"));
        std::fs::write(dir.join("empty.pdf"), b"").unwrap();
        assert!(send(dir.join("empty.pdf")).contains("empty"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn pictures_that_would_fill_the_memory_are_refused() {
        // A valid header is all it takes to claim 60 000 by 60 000 pixels.
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        png.extend(60_000u32.to_be_bytes());
        png.extend(60_000u32.to_be_bytes());
        png.extend([8, 6, 0, 0, 0]);
        let sum = png[12..].iter().fold(!0u32, |mut c, b| {
            c ^= *b as u32;
            (0..8).for_each(|_| c = if c & 1 == 1 { (c >> 1) ^ 0xedb8_8320 } else { c >> 1 });
            c
        });
        png.extend((!sum).to_be_bytes());
        png.extend(b"\0\0\0\0IDAT\x35\xaf\x06\x1e");
        assert!(decode(Cursor::new(&png), PIXELS).unwrap_err().to_string().contains("too large"));
        assert!(link_thumb(&png).is_none());
    }

    #[test]
    fn documents_are_marked_as_foreign() {
        let dir = folder("foreign");
        let path = dir.join("setup.exe");
        std::fs::write(&path, b"MZ").unwrap();
        mark_foreign(&path);
        assert!(std::fs::read_to_string(format!("{}:Zone.Identifier", text(&path))).unwrap().contains("ZoneId=3"));
        assert_eq!(std::fs::read(&path).unwrap(), b"MZ");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn video_headers_are_read() {
        let boxed = |name: &[u8], body: Vec<u8>| [&(body.len() as u32 + 8).to_be_bytes()[..], name, &body].concat();
        let mut mvhd = vec![0; 100];
        mvhd[12..16].copy_from_slice(&1000u32.to_be_bytes());
        mvhd[16..20].copy_from_slice(&7500u32.to_be_bytes());
        let mut tkhd = vec![0; 84];
        tkhd[76..80].copy_from_slice(&(1920u32 << 16).to_be_bytes());
        tkhd[80..84].copy_from_slice(&(1080u32 << 16).to_be_bytes());
        let mut upright = tkhd.clone();
        upright[40..44].copy_from_slice(&0x10000u32.to_be_bytes());
        let moov = |t: Vec<u8>| [boxed(b"mvhd", mvhd.clone()), boxed(b"trak", boxed(b"tkhd", t))].concat();
        assert_eq!(read_moov(&moov(upright)), (1920, 1080, 7));
        assert_eq!(read_moov(&moov(tkhd)), (1080, 1920, 7));
        assert_eq!(read_moov(&[0, 0, 0, 2, 1]), (0, 0, 0));
    }
}
