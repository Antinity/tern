//! What a call needs from this computer: microphone, loudspeaker, camera and the pictures of both sides.
//!
//! The engine behind it is shared by the real account and the made-up one; the call window only reads
//! what is here and never waits for it.

use std::sync::Arc;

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

/// The newest picture of the other side, when its camera is on.
pub fn theirs() -> Option<Frame> {
    None
}
/// The newest picture of my own camera.
pub fn mine() -> Option<Frame> {
    None
}
/// How loud I and the other side are right now, from 0 to 1.
pub fn levels() -> (f32, f32) {
    (0., 0.)
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Devices {
    pub microphones: Vec<String>,
    pub speakers: Vec<String>,
    pub cameras: Vec<String>,
}
/// The devices there are, by the names Windows shows. May take a moment; not for the interface thread.
pub fn devices() -> Devices {
    Devices::default()
}

/// Sounds that go on until this is dropped.
pub struct Sound {}

/// The ringtone for somebody calling me.
pub fn ring() -> Sound {
    Sound {}
}
