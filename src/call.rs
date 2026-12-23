//! What a call needs from this computer: microphone, loudspeaker, camera and the pictures of both sides.
//!
//! The engine behind it is shared by the real account and the made-up one; the call window only reads
//! what is here and never waits for it.

mod aec;
pub mod audio;
mod resample;
pub mod tones;
pub mod video;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use parking_lot::{Mutex, RwLock};

use crate::settings::Ringtone;

/// WhatsApp speaks 16 kHz in frames of 60 ms.
pub const RATE: u32 = 16_000;
pub const FRAME: usize = 960;

/// What the person chose for calls. `None` is whatever Windows uses.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Preferences {
    pub microphone: Option<String>,
    pub speaker: Option<String>,
    pub camera: Option<String>,
    pub ringtone: bool,
    pub tone: Ringtone,
    /// Of the ringtone, from 0 to 1.
    pub volume: f32,
}

static PREFERENCES: RwLock<Preferences> =
    RwLock::new(Preferences { microphone: None, speaker: None, camera: None, ringtone: true, tone: Ringtone::Marimba, volume: 1. });
static THEIRS: RwLock<Option<Frame>> = RwLock::new(None);
static MINE: RwLock<Option<Frame>> = RwLock::new(None);
static SERIAL: AtomicU64 = AtomicU64::new(1);
/// Both levels as the bits of an `f32`: mine, theirs.
static LEVELS: [AtomicU32; 2] = [AtomicU32::new(0), AtomicU32::new(0)];

/// Takes over what is set. A call that is going on moves to the new devices.
pub fn prefer(preferences: Preferences) {
    *PREFERENCES.write() = preferences;
}
pub fn preferences() -> Preferences {
    PREFERENCES.read().clone()
}

impl Preferences {
    /// Whether the sound still goes where it was asked to go. The echo canceller needs to know both devices,
    /// so a change of one concerns both sides.
    fn has_same_sound(&self) -> bool {
        let now = PREFERENCES.read();
        now.microphone == self.microphone && now.speaker == self.speaker
    }
}

/// A picture of one side, upright, as the window paints it.
#[derive(Clone)]
pub struct Frame {
    /// Goes up with every new picture, so that the window knows when to paint again.
    pub serial: u64,
    pub width: u32,
    pub height: u32,
    /// Four bytes per pixel: blue, green, red, opaque.
    pub bgra: Arc<Vec<u8>>,
}

impl Frame {
    pub fn new(width: u32, height: u32, bgra: Vec<u8>) -> Self {
        Self { serial: SERIAL.fetch_add(1, Ordering::Relaxed), width, height, bgra: Arc::new(bgra) }
    }
}

/// The newest picture of the other side, when its camera is on.
pub fn theirs() -> Option<Frame> {
    THEIRS.read().clone()
}
/// The newest picture of my own camera.
pub fn mine() -> Option<Frame> {
    MINE.read().clone()
}
/// How loud I and the other side are right now, from 0 to 1.
pub fn levels() -> (f32, f32) {
    let level = |i: usize| f32::from_bits(LEVELS[i].load(Ordering::Relaxed));
    (level(0), level(1))
}

pub fn show_theirs(frame: Option<Frame>) {
    *THEIRS.write() = frame;
}
pub fn show_mine(frame: Option<Frame>) {
    *MINE.write() = frame;
}
pub fn set_my_level(level: f32) {
    LEVELS[0].store(level.clamp(0., 1.).to_bits(), Ordering::Relaxed);
}
pub fn set_their_level(level: f32) {
    LEVELS[1].store(level.clamp(0., 1.).to_bits(), Ordering::Relaxed);
}
/// Leaves nothing of a call that is over behind.
pub fn clear() {
    show_theirs(None);
    show_mine(None);
    set_my_level(0.);
    set_their_level(0.);
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Devices {
    pub microphones: Vec<String>,
    pub speakers: Vec<String>,
    pub cameras: Vec<String>,
}
/// The devices there are, by the names Windows shows. May take a moment; not for the interface thread.
pub fn devices() -> Devices {
    let (microphones, speakers) = audio::devices();
    Devices { microphones, speakers, cameras: video::cameras() }
}

/// Sounds that go on until this is dropped.
pub struct Sound {
    _playing: Option<tones::Playing>,
}

/// Where the ringtone that was made of a file of one's own is, in the folder of the profile.
pub fn own_ringtone(root: &Path) -> PathBuf {
    root.join("ringtone.wav")
}

/// The ringtone for somebody calling me; silent when it is turned off in the settings.
pub fn ring(own: PathBuf) -> Sound {
    let Preferences { ringtone, tone, .. } = preferences();
    Sound { _playing: ringtone.then(|| tones::ring(tone, own)) }
}
/// What the caller hears while the other phone rings.
pub fn ringback() -> Sound {
    Sound { _playing: Some(tones::play(tones::ringback, true, || 1.)) }
}
/// A short falling tone: the call is over. Plays to its end by itself.
pub fn over() {
    tones::play(tones::over, false, || 1.).detach();
}
/// A short rising one: a message has come. Many at once sound like one.
pub fn message() {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let mut last = LAST.lock();
    if last.is_none_or(|at| at.elapsed() > Duration::from_secs(2)) {
        *last = Some(Instant::now());
        tones::play(tones::message, false, || 1.).detach();
    }
}
