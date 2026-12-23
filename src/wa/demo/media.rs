//! Pictures, clips, documents and voice notes of the offline account.
//!
//! They are compiled in and written to a temporary folder, because the store and the interface
//! work with absolute paths.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::model::{Kind, Media};

#[derive(rust_embed::RustEmbed)]
#[folder = "assets/demo"]
struct Files;

/// Raw reference of a message whose file can never be fetched.
pub const MISSING: &str = "missing";

pub fn bytes(name: &str) -> Option<Vec<u8>> {
    Files::get(name).map(|f| f.data.into_owned())
}

/// Writes an embedded file to `dir/folder/as_name` unless it is already there.
pub fn place(dir: &Path, folder: &str, name: &str, as_name: &str) -> Result<PathBuf> {
    let to = dir.join(folder).join(as_name);
    if !to.exists() {
        let data = bytes(name).with_context(|| format!("no demo file {name}"))?;
        std::fs::create_dir_all(to.parent().unwrap_or(dir))?;
        std::fs::write(&to, data)?;
    }
    Ok(to)
}

/// Each message has a copy of its own, so freeing the media of one chat never breaks another.
pub fn place_for(dir: &Path, name: &str, id: &str) -> Result<PathBuf> {
    let ext = name.rsplit('.').next().unwrap_or("bin");
    place(dir, "media", name, &format!("{id}.{ext}"))
}

pub fn sticker_names() -> Vec<String> {
    let mut v: Vec<String> = Files::iter().filter(|f| f.starts_with("sticker/")).map(|f| f.to_string()).collect();
    v.sort();
    v
}

pub fn mime(name: &str) -> String {
    mime_guess2::from_path(name).first_or_octet_stream().to_string()
}

/// Size in pixels and a small JPEG for the bubble, or `None` when the picture cannot be read.
pub fn thumb(data: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let picture = image::load_from_memory(data).ok()?;
    let mut out = std::io::Cursor::new(Vec::new());
    picture.thumbnail(320, 320).to_rgb8().write_to(&mut out, image::ImageFormat::Jpeg).ok()?;
    Some((picture.width(), picture.height(), out.into_inner()))
}

/// What the store should know about a file that is about to be sent.
pub fn describe(path: &Path, as_document: bool) -> Result<(Kind, Media, Option<Vec<u8>>)> {
    let data = std::fs::read(path)?;
    let mime = mime(&path.to_string_lossy());
    let mut media = Media {
        size: data.len() as u64,
        file_name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        ..Default::default()
    };
    let mut preview = None;
    let kind = match mime.split('/').next() {
        _ if as_document => Kind::Document,
        Some("image") => match thumb(&data) {
            Some((w, h, small)) => {
                (media.width, media.height, preview) = (w, h, Some(small));
                Kind::Image
            }
            // Formats we cannot decode still arrive, as a file.
            None => Kind::Document,
        },
        Some("video") => Kind::Video,
        Some("audio") => Kind::Audio,
        _ => Kind::Document,
    };
    if kind == Kind::Audio {
        media.seconds = crate::audio::decode(path).map_or(0, |s| (s.len() / 48_000) as u32);
    }
    media.mime = mime;
    Ok((kind, media, preview))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    const RATE: u32 = 48_000;

    /// Syllables of a buzzing voice through two resonances, with breaths between phrases.
    fn speech(seconds: f32, pitch: f32, seed: u32) -> Vec<f32> {
        let mut rng = seed;
        let mut next = || {
            rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (rng >> 16) as f32 / 65_535.
        };
        let mut out = Vec::new();
        let mut phase = 0f32;
        let total = (seconds * RATE as f32) as usize;
        while out.len() < total {
            let len = (RATE as f32 * (0.11 + 0.16 * next())) as usize;
            let (f1, f2) = (300. + 500. * next(), 900. + 1300. * next());
            let (loud, bend) = (0.35 + 0.65 * next(), 0.9 + 0.25 * next());
            for i in 0..len {
                let t = i as f32 / len as f32;
                phase += pitch * (1. + (bend - 1.) * t) / RATE as f32;
                let env = (t * std::f32::consts::PI).sin().powf(0.6) * loud;
                let voice: f32 = (1..18)
                    .map(|h| {
                        let f = pitch * h as f32;
                        let gain = 1. / (1. + ((f - f1) / 130.).powi(2)) + 0.5 / (1. + ((f - f2) / 180.).powi(2)) + 0.03;
                        (phase * h as f32 * TAU).sin() * gain
                    })
                    .sum();
                out.push(voice * env * 0.22);
            }
            let pause = if next() > 0.8 { 0.35 + 0.4 * next() } else { 0.03 };
            out.extend(std::iter::repeat_n(0., (RATE as f32 * pause) as usize));
        }
        out.truncate(total);
        out
    }

    fn song(seconds: f32) -> Vec<f32> {
        let chords = [[220., 261.6, 329.6], [174.6, 220., 261.6], [261.6, 329.6, 392.], [196., 246.9, 293.7]];
        (0..(seconds * RATE as f32) as usize)
            .map(|i| {
                let t = i as f32 / RATE as f32;
                let chord = chords[(t / 2.) as usize % 4];
                let step = (t * 4.) as usize;
                let since = t * 4. - step as f32;
                let note = chord[step % 3] * if step % 4 == 3 { 2. } else { 1. };
                let pluck = (t * note * TAU).sin() * (-since * 3.).exp() * 0.35;
                pluck + (t * chord[0] / 2. * TAU).sin() * 0.18
            })
            .collect()
    }

    /// Writes assets/demo/voice; run by hand when the clips should change.
    #[test]
    #[ignore]
    fn make_voices() {
        let dir = Path::new("assets/demo/voice");
        std::fs::create_dir_all(dir).unwrap();
        for (name, samples) in
            [("1", speech(7., 118., 7)), ("2", speech(19., 205., 21)), ("3", speech(12., 180., 5)), ("song", song(24.))]
        {
            let r = crate::audio::encode(&samples, RATE).unwrap();
            std::fs::write(dir.join(format!("{name}.ogg")), r.ogg).unwrap();
            std::fs::write(dir.join(format!("{name}.wave")), r.waveform).unwrap();
        }
    }

    #[test]
    fn voices_can_be_played() {
        let dir = std::env::temp_dir().join(format!("tern-voice-{}", std::process::id()));
        let path = place(&dir, "v", "voice/1.ogg", "1.ogg").unwrap();
        assert!(crate::audio::decode(&path).unwrap().len() > RATE as usize * 6);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
