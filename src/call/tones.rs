//! The sounds around a call, made here from a few sines: nothing to ship and nothing to license. Only a
//! ringtone of one's own comes from a file.

use std::f32::consts::{PI, TAU};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use parking_lot::Mutex;

use super::audio;
use crate::settings::Ringtone;

const RATE: u32 = crate::audio::RATE;

// ---- playing ------------------------------------------------------------------------------

/// A sound that goes on until this is dropped.
pub struct Playing {
    on: Arc<AtomicBool>,
    over: async_channel::Receiver<()>,
}

impl Playing {
    /// Lets it play to its end without anybody holding it.
    pub fn detach(self) {
        std::mem::forget(self);
    }

    /// Waits until there is nothing more to hear. False when there was no loudspeaker to play it.
    pub fn end(&self) -> impl Future<Output = bool> + use<> {
        let over = self.over.clone();
        async move { over.recv().await.is_err() }
    }
}

impl Drop for Playing {
    fn drop(&mut self) {
        self.on.store(false, Ordering::Relaxed);
    }
}

/// Nothing is heard in tests and while pictures are taken, though it takes as long as it would.
fn is_silent() -> bool {
    #[cfg(feature = "shots")]
    if crate::shots::playing() {
        return true;
    }
    cfg!(test)
}

/// Plays what `make` returns, once or over and over, on the loudspeaker chosen for calls. Everything
/// slow happens on a thread of its own. `loud` is asked all the time, so a new volume is heard at once.
pub fn play(make: impl FnOnce() -> Vec<f32> + Send + 'static, again: bool, loud: fn() -> f32) -> Playing {
    let on = Arc::new(AtomicBool::new(true));
    let (tell, over) = async_channel::bounded(1);
    let playing = Playing { on: on.clone(), over };
    let thread = std::thread::Builder::new().name("call-tone".into()).spawn(move || {
        // Whoever waits for the end hears of it when this goes with the thread.
        let tell = tell;
        let sound = make();
        if sound.is_empty() {
            return;
        }
        let (wanted, broken) = (super::preferences().speaker, Arc::new(AtomicBool::new(false)));
        let length = Duration::from_secs_f32(sound.len() as f32 / RATE as f32);
        let fill = feed(sound, again, on.clone(), loud);
        let stream = (!is_silent()).then(|| audio::open_speaker(wanted.as_deref(), RATE, broken.clone(), fill));
        if let Some(Err(error)) = &stream {
            let _ = tell.try_send(());
            return log::debug!("a call sound could not be played: {error:#}");
        }
        let since = std::time::Instant::now();
        // The device plays a little behind what it has been given.
        let end = length + Duration::from_millis(150);
        while on.load(Ordering::Relaxed) && !broken.load(Ordering::Relaxed) && (again || since.elapsed() < end) {
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(30));
    });
    if let Err(error) = thread {
        log::debug!("a call sound could not be started: {error}");
    }
    playing
}

/// Hands a sound over piece by piece.
fn feed(sound: Vec<f32>, again: bool, on: Arc<AtomicBool>, loud: fn() -> f32) -> impl FnMut(&mut [f32]) + Send + 'static {
    let (mut at, mut now) = (0, loud());
    move |out| {
        // The end and a new volume take a few milliseconds, which is at once and yet no click.
        let to = if on.load(Ordering::Relaxed) { loud() } else { 0. };
        for v in out {
            now += (to - now).clamp(-1. / 200., 1. / 200.);
            *v = sound.get(at).map_or(0., |s| s * now);
            at = if again { (at + 1) % sound.len() } else { at + 1 };
        }
    }
}

// ---- ringing ------------------------------------------------------------------------------

/// The ringtone that is being tried out. Somebody who calls meanwhile silences it.
static TRIED: Mutex<Weak<AtomicBool>> = Mutex::new(Weak::new());

/// The volume of the ringtone. Loudness is heard in steps of the same factor, so without the square nearly
/// all of the slider would sound alike.
fn volume() -> f32 {
    super::PREFERENCES.read().volume.powi(2)
}

/// Rings until it is dropped. `own` is where a sound of one's own is kept.
pub fn ring(which: Ringtone, own: PathBuf) -> Playing {
    if let Some(tried) = TRIED.lock().upgrade() {
        tried.store(false, Ordering::Relaxed);
    }
    play(move || chosen(which, &own), true, volume)
}

/// Plays a phrase of a ringtone, to choose by.
pub fn try_out(which: Ringtone, own: PathBuf) -> Playing {
    let playing = play(move || taste(chosen(which, &own)), false, volume);
    *TRIED.lock() = Arc::downgrade(&playing.on);
    playing
}

/// What rings: one of the tones below or the sound of one's own, and the usual one when that is gone.
fn chosen(which: Ringtone, own: &Path) -> Vec<f32> {
    let read = || crate::audio::decode(own).inspect_err(|e| log::warn!("the ringtone of one's own could not be read: {e:#}"));
    let own = if which == Ringtone::Custom { read().ok() } else { None };
    own.filter(|s| !s.is_empty()).unwrap_or_else(|| ringtone(which))
}

/// The beginning, without the silence that only parts one round from the next.
fn taste(mut sound: Vec<f32>) -> Vec<f32> {
    sound.truncate(samples(8.));
    sound.truncate(sound.iter().rposition(|v| v.abs() > FAINT).map_or(0, |last| last + 1));
    fade(&mut sound, 0., 0.3);
    sound
}

// ---- a sound of one's own -----------------------------------------------------------------

/// Nothing below this is heard, 50 dB under the loudest there is.
const FAINT: f32 = 0.003;
const NOTHING: &str = "There is nothing to hear in that file";
const UNKNOWN: &str = "That file is not a sound Tern can play, such as MP3, M4A, OGG, WAV or FLAC";

/// Makes a ringtone of a file and keeps it at `to`, so that the file may move or go. Kept is only what rings,
/// ready to be played: it is small, and nobody's call waits for a long song to be read. The error is a
/// sentence for the person who chose the file.
pub fn adopt(from: &Path, to: &Path) -> Result<()> {
    let size = std::fs::metadata(from).context("That file could not be opened")?.len();
    ensure!(size > 0, NOTHING);
    // It is read as a whole, and ten minutes are never this large.
    ensure!(size < 1 << 29, "That file is too large for a ringtone");
    ensure!(crate::audio::seconds(from).context(UNKNOWN)? <= 600, "That sound is longer than 10 minutes");
    let sound = prepare(crate::audio::decode(from).context(UNKNOWN)?).context(NOTHING)?;
    write(to, &sound).context("The ringtone could not be saved in Tern's folder")
}

/// The first 30 seconds of a sound, as loud as the other ringtones and with soft ends, because it starts
/// over. `None` when there is nothing to hear.
fn prepare(mut sound: Vec<f32>) -> Option<Vec<f32>> {
    // Many files begin with silence, which would only look as if Tern did not ring.
    let begins = sound.iter().position(|v| v.abs() > FAINT)?;
    sound.drain(..begins);
    sound.truncate(samples(30.));
    if !level(&mut sound) {
        return None;
    }
    fade(&mut sound, 0.01, 0.3);
    // A single ding is not to hammer.
    sound.resize(sound.len().max(samples(3.)), 0.);
    Some(sound)
}

/// Lets a sound come and go within so many seconds, or a quarter of it when it is short.
fn fade(sound: &mut [f32], come: f32, go: f32) {
    let [come, go] = [come, go].map(|seconds| samples(seconds).min(sound.len() / 4));
    sound.iter_mut().take(come).enumerate().for_each(|(i, v)| *v *= i as f32 / come as f32);
    sound.iter_mut().rev().take(go).enumerate().for_each(|(i, v)| *v *= i as f32 / go as f32);
}

/// A WAV file of 16 bits and one channel, which `audio::decode` reads at once.
fn write(to: &Path, sound: &[f32]) -> Result<()> {
    let size = sound.len() as u32 * 2;
    let mut wav = b"RIFF".to_vec();
    wav.extend((36 + size).to_le_bytes());
    wav.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    wav.extend([RATE, RATE * 2].iter().flat_map(|v| v.to_le_bytes()));
    wav.extend(b"\x02\0\x10\0data");
    wav.extend(size.to_le_bytes());
    wav.extend(sound.iter().flat_map(|v| ((v * 32767.) as i16).to_le_bytes()));
    // The one before rings until this one is complete.
    let new = to.with_extension("tmp");
    std::fs::write(&new, wav)?;
    Ok(std::fs::rename(new, to)?)
}

// ---- loudness -----------------------------------------------------------------------------

/// How loud every ringtone is, in LUFS.
const LOUDNESS: f32 = -18.7;

/// How loud a sound is to the ear, by ITU-R BS.1770: the power of what is left after a filter that hears the
/// way we do, without the pauses. Plain power would make a chirp much louder than a hum. `None` for silence.
fn loudness(sound: &[f32]) -> Option<f32> {
    /// The head, which lifts what is high, and the ear, which misses what is low, at 48 kHz.
    const FILTERS: [([f64; 3], [f64; 2]); 2] = [
        ([1.53512485958697, -2.69169618940638, 1.19839281085285], [-1.69065929318241, 0.73248077421585]),
        ([1., -2., 1.], [-1.99004745483398, 0.99007225036621]),
    ];
    let mut kept = [[0f64; 2]; 2];
    let mut hear = |v: f32| {
        FILTERS.iter().zip(&mut kept).fold(v as f64, |v, ((b, a), z)| {
            let out = b[0] * v + z[0];
            *z = [b[1] * v - a[0] * out + z[1], b[2] * v - a[1] * out];
            out
        })
    };
    let step = RATE as usize / 10;
    let steps: Vec<f64> = sound.chunks(step).map(|piece| piece.iter().map(|&v| hear(v).powi(2)).sum::<f64>() / step as f64).collect();
    let mean = |of: &[f64]| of.iter().sum::<f64>() / of.len() as f64;
    // Blocks of 0.4 seconds. The faint ones do not count, and then those far below the others.
    let mut blocks: Vec<f64> = steps.windows(steps.len().clamp(1, 4)).map(mean).collect();
    blocks.retain(|p| *p > 1.2e-7);
    let floor = mean(&blocks) / 10.;
    blocks.retain(|p| *p > floor);
    (!blocks.is_empty()).then(|| (10. * mean(&blocks).log10() - 0.691) as f32)
}

/// Makes a sound as loud as all the ringtones, or as loud as its peaks allow. False for silence.
fn level(sound: &mut [f32]) -> bool {
    let Some(now) = loudness(sound) else { return false };
    let peak = sound.iter().fold(0f32, |m, v| m.max(v.abs()));
    let gain = 10f32.powf((LOUDNESS - now) / 20.).min(0.95 / peak);
    sound.iter_mut().for_each(|v| *v *= gain);
    true
}

// ---- instruments --------------------------------------------------------------------------

fn hz(note: f32) -> f32 {
    440. * 2f32.powf((note - 69.) / 12.)
}
fn samples(seconds: f32) -> usize {
    (seconds * RATE as f32) as usize
}

/// Adds a sound of `length` seconds, given by its value so many seconds after it began.
fn add(out: &mut [f32], at: f32, length: f32, mut wave: impl FnMut(f32) -> f32) {
    for (i, v) in out.iter_mut().skip(samples(at)).take(samples(length)).enumerate() {
        *v += wave(i as f32 / RATE as f32);
    }
}

/// One stroke on a wooden bar: the tone, and the fourth and tenth above it that die away faster.
fn strike(out: &mut [f32], at: f32, note: f32, loud: f32) {
    // Low bars ring longer than high ones.
    let ring = 0.32 * 2f32.powf((72. - note) / 24.);
    add(out, at, ring * 7., |t| {
        let turn = TAU * hz(note) * t;
        let bar = turn.sin() * (-t / ring).exp()
            + (turn * 3.93).sin() * 0.22 * (-t / (ring * 0.28)).exp()
            + (turn * 9.6).sin() * 0.06 * (-t / (ring * 0.09)).exp();
        bar * loud * (t / 0.003).min(1.)
    });
}

/// Struck glass: two tones so close that they shimmer, an octave, and a ting that is gone at once.
fn glass(out: &mut [f32], at: f32, note: f32, loud: f32) {
    let ring = 0.62 * 2f32.powf((84. - note) / 30.);
    add(out, at, ring * 7., |t| {
        let turn = TAU * hz(note) * t;
        let left = |share: f32| (-t / (ring * share)).exp();
        let glass = (turn.sin() + (turn * 1.0025).sin() * 0.45) * left(1.)
            + (turn * 2.).sin() * 0.22 * left(0.5)
            + (turn * 2.76).sin() * 0.13 * left(0.22)
            + (turn * 5.4).sin() * 0.08 * left(0.07);
        glass * loud * (t / 0.002).min(1.)
    });
}

/// A key of an electric piano: the harder it is played, the fuller it sounds at first.
fn key(out: &mut [f32], at: f32, note: f32, loud: f32) {
    let ring = 0.8 * 2f32.powf((64. - note) / 30.);
    add(out, at, ring * 7., |t| {
        let turn = TAU * hz(note) * t;
        let full = (0.35 + 3.2 * loud) * (-t / (ring * 0.35)).exp();
        let hammer = (turn * 7.1).sin() * 0.1 * (-t / 0.05).exp();
        // All keys sway together, as in the loudspeaker such a piano has.
        let sway = 0.92 + 0.08 * (TAU * 4.6 * (at + t)).cos();
        ((turn + full * turn.sin()).sin() * (-t / ring).exp() + hammer) * sway * loud * (t / 0.004).min(1.)
    });
}

/// A small brass bell.
fn gong(out: &mut [f32], at: f32, note: f32, loud: f32) {
    add(out, at, 0.9, |t| {
        let turn = TAU * hz(note) * t;
        let bell = turn.sin() * (-t / 0.13).exp()
            + (turn * 2.01).sin() * 0.5 * (-t / 0.07).exp()
            + (turn * 3.02).sin() * 0.22 * (-t / 0.03).exp()
            + (turn * 5.1).sin() * 0.1 * (-t / 0.012).exp();
        bell * loud * (t / 0.0008).min(1.)
    });
}

/// A low tone that comes and goes without a beginning.
fn swell(out: &mut [f32], at: f32, note: f32, loud: f32) {
    const LONG: f32 = 0.62;
    add(out, at, LONG, |t| {
        let turn = TAU * hz(note) * t;
        let tone = turn.sin() + (turn * 2.).sin() * 0.28 + (turn * 3.).sin() * 0.07;
        tone * loud * (PI * (t / LONG).powf(0.6)).sin().powi(2)
    });
}

/// One syllable of a bird: a whistle that bends on its way from one pitch to another, both in hertz.
fn chirp(out: &mut [f32], at: f32, [from, to]: [f32; 2], length: f32, loud: f32) {
    let mut turn = 0.;
    add(out, at, length, |t| {
        let way = t / length;
        turn += TAU * from * (to / from).powf(way) * (1. + 0.08 * (PI * way).sin()) / RATE as f32;
        // Rounding may take it a hair below nothing, which has no such power.
        let breath = (PI * way.powf(0.7)).sin().max(0.).powf(1.5);
        (turn.sin() + (turn * 2.).sin() * 0.18 + (turn * 3.).sin() * 0.05) * breath * loud
    });
}

// ---- ringtones ----------------------------------------------------------------------------

/// Beat, note, loudness.
type Notes = [(f32, f32, f32)];

/// Two bars that climb and come home.
const MARIMBA: [(f32, f32, f32); 18] = [
    (0., 55., 0.20),
    (0., 71., 0.24),
    (0.5, 74., 0.17),
    (1., 79., 0.24),
    (1.5, 78., 0.16),
    (2., 74., 0.22),
    (2., 62., 0.13),
    (3., 69., 0.17),
    (3.5, 71., 0.20),
    (4., 52., 0.20),
    (4., 74., 0.24),
    (4.5, 76., 0.17),
    (5., 81., 0.24),
    (5.5, 79., 0.16),
    (6., 78., 0.20),
    (6., 62., 0.13),
    (6.75, 74., 0.14),
    (7., 79., 0.18),
];
/// Up one chord and up the next, whose last note leads back to the first.
const BELLS: [(f32, f32, f32); 12] = [
    (0., 76., 0.22),
    (1., 83., 0.17),
    (2., 88., 0.17),
    (3., 90., 0.18),
    (4., 95., 0.24),
    (6., 92., 0.15),
    (8., 81., 0.22),
    (9., 88., 0.17),
    (10., 92., 0.17),
    (11., 95., 0.18),
    (12., 97., 0.23),
    (14., 90., 0.16),
];
/// Two wide chords, and a melody that comes down over them behind the beat.
const PIANO: [(f32, f32, f32); 16] = [
    (0., 53., 0.15),
    (0., 60., 0.11),
    (0., 64., 0.11),
    (0., 69., 0.13),
    (0., 79., 0.17),
    (1., 76., 0.13),
    (1.5, 72., 0.15),
    (2.5, 74., 0.13),
    (3., 52., 0.15),
    (3., 59., 0.10),
    (3., 62., 0.11),
    (3., 67., 0.12),
    (3.5, 76., 0.17),
    (4.5, 74., 0.13),
    (5., 71., 0.13),
    (6., 67., 0.12),
];
/// Twice the two beats of a heart, a fifth apart.
const PULSE: [(f32, f32, f32); 4] = [(0., 57., 0.30), (0.42, 64., 0.24), (1.3, 57., 0.30), (1.72, 64., 0.24)];

fn score(out: &mut [f32], instrument: fn(&mut [f32], f32, f32, f32), beat: f32, notes: &Notes) {
    for &(at, note, loud) in notes {
        instrument(out, at * beat, note, loud);
    }
}

/// A little tern above the beach: "kirrick" twice and a run that falls, then all of it a tone higher.
fn tern(out: &mut [f32]) {
    for (at, up, loud) in [(0., 1., 0.3), (1.55, 1.122, 0.26)] {
        for at in [at, at + 0.42] {
            chirp(out, at, [1900. * up, 2500. * up], 0.085, 0.6 * loud);
            chirp(out, at + 0.105, [2750. * up, 2150. * up], 0.15, loud);
        }
        for i in 0..5 {
            let down = up * 0.97f32.powi(i);
            chirp(out, at + 0.88 + 0.085 * i as f32, [2500. * down, 2050. * down], 0.062, (0.8 - 0.11 * i as f32) * loud);
        }
    }
    // Outdoors something always answers.
    let dry = out.to_vec();
    for (late, share) in [(0.137, 0.22), (0.241, 0.13), (0.389, 0.07)] {
        out.iter_mut().skip(samples(late)).zip(&dry).for_each(|(v, d)| *v += d * share);
    }
}

/// Two bells a third apart, and a clapper that goes to and fro between them. It rings twice.
fn telephone(out: &mut [f32]) {
    for start in [0., 0.66] {
        for i in 0..10 {
            let (bell, swing) = (if i % 2 == 0 { 81. } else { 85. }, (0.6 + 0.2 * i as f32).min(1.));
            gong(out, start + 0.044 * i as f32, bell, 0.16 * swing);
        }
    }
}

/// How many seconds a ringtone plays, how many it is silent before it starts again, and what plays it.
fn parts(which: Ringtone) -> (f32, f32, fn(&mut [f32])) {
    match which {
        Ringtone::Marimba | Ringtone::Custom => (3.9, 0.96, |out| score(out, strike, 0.42, &MARIMBA)),
        Ringtone::Bells => (3.7, 1.3, |out| score(out, glass, 0.15, &BELLS)),
        Ringtone::Piano => (4.3, 1.3, |out| score(out, key, 0.5, &PIANO)),
        Ringtone::Tern => (3.2, 1.4, tern),
        Ringtone::Telephone => (1.6, 1.8, telephone),
        Ringtone::Pulse => (2.4, 1.6, |out| score(out, swell, 1., &PULSE)),
    }
}

/// One round of a ringtone: a phrase and a breath.
fn ringtone(which: Ringtone) -> Vec<f32> {
    let (phrase, rest, play) = parts(which);
    let mut out = vec![0.; samples(phrase + rest)];
    play(&mut out);
    // What still rings is damped, as with a hand, or there would be no silence.
    for (i, v) in out[samples(phrase)..].iter_mut().enumerate() {
        *v *= (i as f32 / (-0.09 * RATE as f32)).exp();
    }
    level(&mut out);
    out
}

// ---- the other sounds ---------------------------------------------------------------------

/// The slow tone of a line that rings at the other end.
pub fn ringback() -> Vec<f32> {
    let mut out = vec![0.; 5 * RATE as usize];
    let long = RATE as usize;
    for (i, v) in out.iter_mut().take(long).enumerate() {
        let edge = (i.min(long - i) as f32 / (0.03 * RATE as f32)).min(1.);
        let t = i as f32 / RATE as f32;
        *v = ((TAU * 425. * t).sin() + (TAU * 850. * t).sin() * 0.08) * 0.05 * edge;
    }
    out
}

pub fn over() -> Vec<f32> {
    two_strokes([74., 67.], 0.13, 0.16)
}

/// A message: two light strokes, the second a fourth above the first.
pub fn message() -> Vec<f32> {
    two_strokes([79., 84.], 0.09, 0.13)
}

fn two_strokes([first, second]: [f32; 2], apart: f32, loud: f32) -> Vec<f32> {
    let mut out = vec![0.; samples(0.9)];
    strike(&mut out, 0., first, loud);
    strike(&mut out, apart, second, loud);
    // The last stroke must not end in a step.
    fade(&mut out, 0., 0.2);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peak(sound: &[f32]) -> f32 {
        sound.iter().fold(0f32, |m, v| m.max(v.abs()))
    }
    fn tone(hz: f64, seconds: f32, loud: f32) -> Vec<f32> {
        (0..samples(seconds)).map(|i| (std::f64::consts::TAU * hz * i as f64 / RATE as f64).sin() as f32 * loud).collect()
    }
    /// Whether a sound is so many seconds long, but for a few samples too faint to count.
    fn lasts(sound: &[f32], seconds: f32) -> bool {
        sound.len().abs_diff(samples(seconds)) < 50
    }
    /// The highest step from one sample to the next: a click is a large one.
    fn step(sound: &[f32]) -> f32 {
        sound.windows(2).fold(0f32, |m, w| m.max((w[1] - w[0]).abs()))
    }
    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tern-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_other_sounds_are_loud_enough_and_never_clip() {
        for (name, sound, least, most) in [("ringback", ringback(), 0.03, 0.1), ("over", over(), 0.1, 0.4)] {
            let peak = peak(&sound);
            assert!(peak > least && peak < most, "{name}: {peak}");
            // Starting over, or ending, is no click.
            assert!(sound[0].abs() < 0.01 && sound[sound.len() - 1].abs() < 0.01, "{name}");
        }
    }

    #[test]
    fn loudness_is_the_one_of_the_standard() {
        // What it says about itself: a full sine near 1 kHz on one channel is -3.01.
        let full = loudness(&tone(997., 3., 1.)).unwrap();
        assert!((full + 3.01).abs() < 0.05, "{full}");
        // A pause does not make a sound quieter, and the ear hears less of what is low.
        let mut pause = tone(997., 3., 1.);
        pause.resize(samples(9.), 0.);
        assert!((loudness(&pause).unwrap() - full).abs() < 0.5);
        assert!(loudness(&tone(50., 3., 1.)).unwrap() < full - 1.);
        assert!(loudness(&[]).is_none() && loudness(&[0.; 9000]).is_none());
        assert!(loudness(&tone(997., 0.05, 1.)).is_some(), "shorter than a block");
    }

    #[test]
    fn every_ringtone_is_as_loud_as_the_others_and_breathes_between_two_rounds() {
        for &which in Ringtone::ALL {
            let sound = ringtone(which);
            let seconds = sound.len() as f32 / RATE as f32;
            let (phrase, rest, _) = parts(which);
            assert!((seconds - phrase - rest).abs() < 0.001 && (3.0..6.0).contains(&seconds), "{which:?}: {seconds}");
            assert!((0.25..0.95).contains(&peak(&sound)), "{which:?}: {}", peak(&sound));
            let loud = loudness(&sound).unwrap();
            assert!((loud - LOUDNESS).abs() < 1., "{which:?}: {loud}");
            // Silent at both ends, so starting over is no click, and quiet for a while before that.
            assert!(sound[0].abs() < 1e-4 && sound[sound.len() - 1].abs() < 1e-4, "{which:?}");
            assert!(peak(&sound[sound.len() - samples(0.7)..]) < FAINT, "{which:?} does not breathe");
            assert!(sound.iter().all(|v| v.is_finite()), "{which:?}");
        }
    }

    #[test]
    fn a_file_of_ones_own_is_cut_levelled_and_starts_over_without_a_click() {
        // Two seconds of silence, then a hum at a tenth and at the whole of what a file can hold.
        for loud in [0.1, 1.] {
            let mut file = vec![0.; samples(2.)];
            file.extend(tone(220., 40., loud));
            let sound = prepare(file).unwrap();
            assert_eq!(sound.len(), samples(30.), "only the first 30 seconds of sound");
            assert!((loudness(&sound).unwrap() - LOUDNESS).abs() < 0.5 && peak(&sound) <= 0.95);
            let usual = step(&sound[samples(1.)..samples(2.)]);
            let mut twice = vec![0.; sound.len() * 2];
            feed(sound, true, Arc::new(AtomicBool::new(true)), || 1.)(&mut twice);
            assert!(step(&twice) < usual * 1.05, "a click where it starts over");
            assert!(peak(&twice[samples(30.)..samples(31.)]) > 0.1, "the second round follows at once");
        }
        let ding = prepare(tone(880., 0.4, 0.5)).unwrap();
        assert!(ding.len() == samples(3.) && ding[samples(0.4)..].iter().all(|v| *v == 0.), "a ding every three seconds");
        assert!(prepare(vec![]).is_none() && prepare(vec![0.; 100_000]).is_none());
    }

    #[test]
    fn a_peak_is_never_cut_off_to_be_as_loud_as_the_others() {
        // Quiet, but for one bang.
        let mut file = tone(440., 5., 0.01);
        file[samples(2.)] = 1.;
        assert!((peak(&prepare(file).unwrap()) - 0.95).abs() < 0.001);
    }

    #[test]
    fn files_become_ringtones_or_say_why_not() {
        let dir = folder("adopt");
        let (from, to) = (dir.join("Morning song.wav"), dir.join("ringtone.wav"));
        write(&from, &tone(440., 5., 0.3)).unwrap();
        adopt(&from, &to).unwrap();
        // The original may go.
        std::fs::remove_file(&from).unwrap();
        let kept = chosen(Ringtone::Custom, &to);
        assert!(lasts(&kept, 5.) && (loudness(&kept).unwrap() - LOUDNESS).abs() < 0.5);
        // An Opus file, as voice messages are.
        let note = dir.join("note.ogg");
        std::fs::write(&note, crate::audio::encode(&tone(330., 4., 0.3), RATE).unwrap().ogg).unwrap();
        adopt(&note, &to).unwrap();
        assert!((chosen(Ringtone::Custom, &to).len() as f32 / RATE as f32 - 4.).abs() < 0.1);

        let before = std::fs::read(&to).unwrap();
        let why = |name: &str, content: &[u8]| {
            let file = dir.join(name);
            std::fs::write(&file, content).unwrap();
            adopt(&file, &to).unwrap_err().to_string()
        };
        assert_eq!(why("empty.mp3", b""), NOTHING);
        assert_eq!(why("letter.mp3", "Dear Noor, ".repeat(900).as_bytes()), UNKNOWN);
        let wav = |sound: &[f32]| {
            write(&from, sound).unwrap();
            std::fs::read(&from).unwrap()
        };
        assert_eq!(why("silence.wav", &wav(&vec![0.; samples(2.)])), NOTHING);
        assert_eq!(why("long.wav", &wav(&vec![0.1; samples(602.)])), "That sound is longer than 10 minutes");
        assert_eq!(adopt(&dir.join("gone.mp3"), &to).unwrap_err().to_string(), "That file could not be opened");
        assert_eq!(std::fs::read(&to).unwrap(), before, "what could not be used replaced nothing");

        // Gone or broken, the usual one rings.
        std::fs::write(&to, b"RIFF").unwrap();
        assert_eq!(chosen(Ringtone::Custom, &to), ringtone(Ringtone::Marimba));
        std::fs::remove_file(&to).unwrap();
        assert_eq!(chosen(Ringtone::Custom, &to), ringtone(Ringtone::Marimba));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_taste_is_one_phrase_and_ends_softly() {
        for &which in Ringtone::ALL {
            let (phrase, _, _) = parts(which);
            let sound = taste(ringtone(which));
            let seconds = sound.len() as f32 / RATE as f32;
            assert!(seconds > phrase - 0.5 && seconds < phrase + 0.5, "{which:?}: {seconds}");
        }
        let long = taste(prepare(tone(220., 60., 0.5)).unwrap());
        assert!(lasts(&long, 8.) && long[long.len() - 1].abs() < 0.001);
    }

    #[test]
    fn volume_and_the_end_come_at_once_and_without_a_click() {
        static LOUD: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(100);
        let on = Arc::new(AtomicBool::new(true));
        let mut fill = feed(vec![0.5; 48_000], true, on.clone(), || LOUD.load(Ordering::Relaxed) as f32 / 100.);
        let mut out = vec![0.; 480];
        fill(&mut out);
        assert!(out.iter().all(|v| *v == 0.5));
        LOUD.store(20, Ordering::Relaxed);
        fill(&mut out);
        assert!((out[479] - 0.1).abs() < 1e-3 && step(&out) < 0.003);
        on.store(false, Ordering::Relaxed);
        fill(&mut out);
        assert!(out[479] == 0. && step(&out) < 0.003);
    }

    #[test]
    fn somebody_who_calls_silences_what_is_tried_out() {
        let tried = try_out(Ringtone::Pulse, PathBuf::new());
        assert!(tried.on.load(Ordering::Relaxed));
        let ring = ring(Ringtone::Pulse, PathBuf::new());
        assert!(!tried.on.load(Ordering::Relaxed) && ring.on.load(Ordering::Relaxed));
        assert!(smol::block_on(tried.end()), "it was played, if only for a moment");
    }

    /// Writes the sounds to the temporary folder, to be listened to.
    #[test]
    #[ignore]
    fn write_them_down() {
        let rings = Ringtone::ALL.iter().map(|&r| (r.label(), ringtone(r)));
        for (name, sound) in rings.chain([("ringback", ringback()), ("over", over())]) {
            let path = std::env::temp_dir().join(format!("tern-{name}.wav"));
            write(&path, &sound).unwrap();
            println!("{}", path.display());
        }
    }
}
