//! Changes the rate of a running stream of samples, and evens out its arrival.

use std::collections::VecDeque;

/// Zero crossings of the sinc on each side: enough to keep speech clean without adding delay.
const CROSSINGS: usize = 12;

/// A windowed sinc between two whole rates. The step is kept as a fraction, so a long call never drifts.
pub struct Resampler {
    /// One row of weights for every place an output sample can have between two input samples.
    table: Vec<f32>,
    taps: usize,
    /// Rows in the table, and how many of them one output sample moves on.
    up: usize,
    down: usize,
    row: usize,
    history: Vec<f32>,
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Self {
        let (from, to) = (from.max(1), to.max(1));
        let g = gcd(from, to);
        let (up, down) = ((to / g) as usize, (from / g) as usize);
        // Going down, everything the lower rate cannot carry has to go first or it folds back as noise.
        let cut = if to < from { to as f64 / from as f64 * 0.92 } else { 0.96 };
        let half = (CROSSINGS as f64 / cut).ceil() as usize;
        let taps = half * 2;
        let mut table = Vec::with_capacity(up * taps);
        for row in 0..up {
            let at = row as f64 / up as f64;
            let weights: Vec<f64> = (0..taps)
                .map(|k| {
                    let x = k as f64 - (half - 1) as f64 - at;
                    let w = (x / half as f64).clamp(-1., 1.) * std::f64::consts::PI;
                    let window = 0.42 + 0.5 * w.cos() + 0.08 * (2. * w).cos();
                    let y = x * cut * std::f64::consts::PI;
                    window * if y.abs() < 1e-9 { 1. } else { y.sin() / y }
                })
                .collect();
            let sum: f64 = weights.iter().sum();
            table.extend(weights.iter().map(|w| (w / sum) as f32));
        }
        Self { table, taps, up, down, row: 0, history: vec![0.; half - 1] }
    }

    pub fn push(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if self.up == self.down {
            return out.extend_from_slice(input);
        }
        self.history.extend_from_slice(input);
        let mut at = 0;
        while at + self.taps <= self.history.len() {
            let weights = &self.table[self.row * self.taps..][..self.taps];
            out.push(weights.iter().zip(&self.history[at..]).map(|(w, s)| w * s).sum());
            self.row += self.down;
            at += self.row / self.up;
            self.row %= self.up;
        }
        // Going down in large steps, the next place may lie beyond what has arrived.
        let used = at.min(self.history.len());
        self.history.drain(..used);
        debug_assert_eq!(used, at, "the step is never longer than the filter");
    }
}

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// Cuts a stream into the frames a call is made of.
#[derive(Default)]
pub struct Chopper {
    rest: Vec<f32>,
}

impl Chopper {
    pub fn push(&mut self, samples: &[f32], mut frame: impl FnMut(Vec<i16>)) {
        self.rest.extend_from_slice(samples);
        let whole = self.rest.len() / super::FRAME * super::FRAME;
        for part in self.rest[..whole].chunks_exact(super::FRAME) {
            frame(part.iter().map(|s| (s.clamp(-1., 1.) * 32767.) as i16).collect());
        }
        self.rest.drain(..whole);
    }
}

/// Holds sound back a little so that frames which arrive unevenly play evenly.
pub struct Jitter {
    waiting: VecDeque<f32>,
    /// Playing starts once this much is there, and starts over after running dry.
    enough: usize,
    /// More than this is delay nobody needs: the oldest goes.
    most: usize,
    playing: bool,
    /// The last sample played: sound that breaks off fades from here and does not click.
    last: f32,
}

impl Jitter {
    pub fn new(enough: usize) -> Self {
        Self { waiting: VecDeque::new(), enough, most: enough * 5 / 2, playing: false, last: 0. }
    }

    pub fn push(&mut self, frame: &[i16]) {
        self.waiting.extend(frame.iter().map(|&s| s as f32 / 32768.));
        if self.waiting.len() > self.most {
            self.waiting.drain(..self.waiting.len() - self.enough);
        }
        self.playing |= self.waiting.len() >= self.enough;
    }

    pub fn next(&mut self) -> f32 {
        let sample = if self.playing { self.waiting.pop_front() } else { None };
        self.playing = sample.is_some();
        self.last = sample.unwrap_or(self.last * 0.97);
        self.last
    }
}

#[cfg(test)]
mod tests {
    use super::super::FRAME;
    use super::*;

    fn convert(from: u32, to: u32, input: &[f32]) -> Vec<f32> {
        let mut r = Resampler::new(from, to);
        let mut out = vec![];
        // Uneven pieces, as devices hand them over.
        for part in input.chunks(333) {
            r.push(part, &mut out);
        }
        out
    }
    fn tone(hz: f32, rate: u32) -> Vec<f32> {
        (0..rate).map(|i| (i as f32 * hz * std::f32::consts::TAU / rate as f32).sin() * 0.5).collect()
    }
    fn loudest(s: &[f32]) -> f32 {
        s.iter().fold(0., |m, v| m.max(v.abs()))
    }

    #[test]
    fn a_second_stays_a_second() {
        for rate in [8_000, 22_050, 44_100, 48_000, 96_000, 192_000] {
            let down = convert(rate, 16_000, &tone(440., rate));
            assert!(down.len() <= 16_000 && down.len() > 15_900, "{rate}: {}", down.len());
            let up = convert(16_000, rate, &tone(440., 16_000));
            assert!((up.len() as f32 / rate as f32 - 1.).abs() < 0.01, "{rate}: {}", up.len());
        }
    }

    #[test]
    fn a_steady_level_is_kept() {
        for (from, to) in [(48_000, 16_000), (44_100, 16_000), (16_000, 48_000), (16_000, 44_100)] {
            let out = convert(from, to, &vec![0.25; 20_000]);
            assert!(out[200..].iter().all(|v| (v - 0.25).abs() < 1e-3), "{from} to {to}");
        }
    }

    #[test]
    fn a_tone_keeps_its_pitch_and_strength() {
        for (from, to) in [(48_000, 16_000), (44_100, 16_000), (16_000, 48_000), (16_000, 44_100)] {
            let out = convert(from, to, &tone(1_000., from));
            let body = &out[to as usize / 10..];
            let ups = body.windows(2).filter(|w| w[0] <= 0. && w[1] > 0.).count() as f32;
            let hz = ups / (body.len() as f32 / to as f32);
            assert!((hz - 1_000.).abs() < 5., "{from} to {to}: {hz}");
            assert!((loudest(body) - 0.5).abs() < 0.01, "{from} to {to}: {}", loudest(body));
        }
    }

    #[test]
    fn what_the_lower_rate_cannot_carry_is_removed() {
        let out = convert(48_000, 16_000, &tone(11_000., 48_000));
        assert!(loudest(&out[200..]) < 0.005, "{}", loudest(&out[200..]));
    }

    #[test]
    fn frames_are_exact_and_lose_nothing() {
        let (mut chopper, mut frames) = (Chopper::default(), vec![]);
        for part in vec![0.5; FRAME * 3 + 100].chunks(441) {
            chopper.push(part, |f| frames.push(f));
        }
        assert_eq!(frames.iter().map(Vec::len).collect::<Vec<_>>(), [FRAME; 3]);
        assert_eq!((chopper.rest.len(), frames[0][0]), (100, 16383));
    }

    #[test]
    fn uneven_arrival_plays_evenly_and_lateness_is_dropped() {
        let mut j = Jitter::new(2 * FRAME);
        j.push(&[8192; FRAME]);
        assert_eq!(j.next(), 0., "one frame is not enough to start");
        j.push(&[8192; FRAME]);
        assert!((0..2 * FRAME).all(|_| (j.next() - 0.25).abs() < 1e-6));
        // Dry: it fades and waits until there is enough again.
        assert!(j.next() < 0.25);
        j.push(&[8192; FRAME]);
        assert!(j.next() < 0.25);
        for _ in 0..10 {
            j.push(&[4096; FRAME]);
        }
        assert!(j.waiting.len() <= j.most && j.next() == 0.125);
    }
}
