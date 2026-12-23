//! The sounds around a call, made here from a few sines: nothing to ship and nothing to license.

use std::f32::consts::TAU;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use super::audio;

const RATE: u32 = 48_000;

/// A sound that goes on until this is dropped.
pub struct Playing {
    on: Arc<AtomicBool>,
}

impl Playing {
    /// Lets it play to its end without anybody holding it.
    pub fn detach(self) {
        std::mem::forget(self);
    }
}

impl Drop for Playing {
    fn drop(&mut self) {
        self.on.store(false, Ordering::Relaxed);
    }
}

/// Plays what `make` returns, once or over and over, on the loudspeaker chosen for calls. Everything
/// slow happens on a thread of its own.
pub fn play(make: fn() -> Vec<f32>, again: bool) -> Playing {
    let on = Arc::new(AtomicBool::new(true));
    let playing = Playing { on: on.clone() };
    let thread = std::thread::Builder::new().name("call-tone".into()).spawn(move || {
        let sound = make();
        if sound.is_empty() {
            return;
        }
        let (wanted, broken) = (super::preferences().speaker, Arc::new(AtomicBool::new(false)));
        let length = Duration::from_secs_f32(sound.len() as f32 / RATE as f32);
        let (go, mut at, mut gate) = (on.clone(), 0, 1f32);
        let fill = move |out: &mut [f32]| {
            // Cut off within a few milliseconds, which is at once and yet no click.
            let step = if go.load(Ordering::Relaxed) { 0. } else { 1. / 200. };
            for v in out {
                gate = (gate - step).max(0.);
                *v = sound.get(at).map_or(0., |s| s * gate);
                at = if again { (at + 1) % sound.len() } else { at + 1 };
            }
        };
        let _stream = match audio::open_speaker(wanted.as_deref(), RATE, broken.clone(), fill) {
            Ok(stream) => stream,
            Err(error) => return log::debug!("a call sound could not be played: {error:#}"),
        };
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

// ---- the sounds ---------------------------------------------------------------------------

fn hz(note: f32) -> f32 {
    440. * 2f32.powf((note - 69.) / 12.)
}

/// One stroke on a wooden bar: the tone, and the fourth and tenth above it that die away faster.
fn strike(out: &mut [f32], at: f32, note: f32, loud: f32) {
    let from = (at * RATE as f32) as usize;
    // Low bars ring longer than high ones.
    let ring = 0.32 * 2f32.powf((72. - note) / 24.);
    for (i, v) in out.iter_mut().skip(from).take((ring * 7. * RATE as f32) as usize).enumerate() {
        let t = i as f32 / RATE as f32;
        let turn = TAU * hz(note) * t;
        let bar = turn.sin() * (-t / ring).exp()
            + (turn * 3.93).sin() * 0.22 * (-t / (ring * 0.28)).exp()
            + (turn * 9.6).sin() * 0.06 * (-t / (ring * 0.09)).exp();
        *v += bar * loud * (t / 0.003).min(1.);
    }
}

/// Two bars that climb and come home, then a breath.
pub fn ringtone() -> Vec<f32> {
    const BEAT: f32 = 0.42;
    /// Beat, note, loudness.
    const PHRASE: [(f32, f32, f32); 18] = [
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
    let mut out = vec![0.; ((8. * BEAT + 1.5) * RATE as f32) as usize];
    for (beat, note, loud) in PHRASE {
        strike(&mut out, beat * BEAT, note, loud);
    }
    out
}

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
    let mut out = vec![0.; (0.9 * RATE as f32) as usize];
    strike(&mut out, 0., 74., 0.16);
    strike(&mut out, 0.13, 67., 0.16);
    // The last stroke must not end in a step.
    let n = out.len();
    let tail = RATE as usize / 5;
    for (i, v) in out[n - tail..].iter_mut().enumerate() {
        *v *= 1. - i as f32 / tail as f32;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sounds_are_loud_enough_and_never_clip() {
        for (name, sound, least, most) in
            [("ringtone", ringtone(), 0.2, 0.9), ("ringback", ringback(), 0.03, 0.1), ("over", over(), 0.1, 0.4)]
        {
            let peak = sound.iter().fold(0f32, |m, v| m.max(v.abs()));
            assert!(peak > least && peak < most, "{name}: {peak}");
            // Starting over, or ending, is no click.
            assert!(sound[0].abs() < 0.01 && sound[sound.len() - 1].abs() < 0.01, "{name}");
        }
    }

    #[test]
    fn the_ringtone_breathes_between_two_rounds() {
        let sound = ringtone();
        let quiet = &sound[sound.len() - RATE as usize / 2..];
        assert!(quiet.iter().all(|v| v.abs() < 0.03));
        assert!((4.0..6.0).contains(&(sound.len() as f32 / RATE as f32)));
    }

    /// Writes the sounds to the temporary folder, to be listened to.
    #[test]
    #[ignore]
    fn write_them_down() {
        for (name, sound) in [("ringtone", ringtone()), ("ringback", ringback()), ("over", over())] {
            let rec = crate::audio::encode(&sound, RATE).unwrap();
            let path = std::env::temp_dir().join(format!("tern-{name}.ogg"));
            std::fs::write(&path, rec.ogg).unwrap();
            println!("{}", path.display());
        }
    }
}
