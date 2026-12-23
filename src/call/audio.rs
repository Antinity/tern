//! Microphone and loudspeaker for the time of a call, in the frames WhatsApp uses.
//!
//! Each side has a thread that owns its device and opens another when it disappears. The channels to the
//! engine stay the same all along, so a pulled headset is a short silence and not the end of the call.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use async_channel::{Receiver, Sender};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, ErrorKind, FromSample, SampleFormat, SizedSample};
use parking_lot::Mutex;

use super::resample::{Chopper, Jitter, Resampler};
use super::{FRAME, Preferences, RATE};
use crate::call::aec::Canceller;

/// Sound waits this long before it is played, which is what the network may be late by.
const CUSHION: usize = 2 * FRAME;
/// A microphone that hands over nothing for this long has stopped working.
const DEAD: Duration = Duration::from_millis(1500);

const NO_MICROPHONE: &str = "No microphone was found. Connect one, and check that Windows lets apps use it under Settings, Privacy, Microphone.";
const NO_SPEAKER: &str = "No speaker or headphones were found. Connect them and call again.";

// ---- devices ------------------------------------------------------------------------------

fn name(device: &Device) -> Option<String> {
    device.description().ok().map(|d| d.name().to_owned())
}

/// Microphones and loudspeakers.
pub fn devices() -> (Vec<String>, Vec<String>) {
    let host = cpal::default_host();
    let names = |list: Option<Vec<Device>>| list.unwrap_or_default().iter().filter_map(name).collect();
    (names(host.input_devices().ok().map(Iterator::collect)), names(host.output_devices().ok().map(Iterator::collect)))
}

/// The device of this name, or the one Windows uses when it is gone or none was chosen. Also its
/// id, when it is a chosen one.
fn find(wanted: Option<&str>, input: bool) -> Option<(Device, Option<String>)> {
    let host = cpal::default_host();
    let named = wanted.and_then(|wanted| {
        let mut all = host.devices().ok()?.filter(|d| if input { d.supports_input() } else { d.supports_output() });
        all.find(|d| name(d).as_deref() == Some(wanted))
    });
    match named {
        Some(device) => {
            let id = device.id().ok().map(|id| id.id().to_owned());
            Some((device, id))
        }
        None => Some((if input { host.default_input_device() } else { host.default_output_device() }?, None)),
    }
}

/// Some errors only tell that the sound goes another way now.
fn is_fatal(error: &cpal::Error) -> bool {
    !matches!(error.kind(), ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied | ErrorKind::Xrun)
}

/// Loudness of a piece as the window shows it.
fn level(samples: impl ExactSizeIterator<Item = f32>) -> f32 {
    let n = samples.len().max(1) as f32;
    ((samples.map(|s| s * s).sum::<f32>() / n).sqrt() * 6.).min(1.).sqrt()
}

// ---- the line -----------------------------------------------------------------------------

/// Both devices, open until this is dropped.
pub struct Line {
    open: Arc<AtomicBool>,
    muted: Arc<AtomicBool>,
}

/// What the engine reads from and writes to: frames of exactly [`FRAME`] samples at [`RATE`].
pub struct Ports {
    pub heard: Receiver<Vec<i16>>,
    pub play: Sender<Vec<i16>>,
}

impl Line {
    /// Opens both devices. Takes a moment, so not on a thread somebody waits for.
    pub fn open(preferences: &Preferences) -> Result<(Self, Ports)> {
        let line = Self { open: Arc::new(AtomicBool::new(true)), muted: Default::default() };
        // A few frames at most: sound that could not be sent in time is worth nothing.
        let (said, heard) = async_channel::bounded(4);
        let (play, played) = async_channel::bounded(16);
        let (tell, told) = mpsc::channel();
        let (open, wanted, ready) = (line.open.clone(), preferences.clone(), tell.clone());
        std::thread::Builder::new().name("call-speaker".into()).spawn(move || speaker(wanted, &open, &played, ready))?;
        let (open, wanted, muted) = (line.open.clone(), preferences.clone(), line.muted.clone());
        std::thread::Builder::new().name("call-microphone".into()).spawn(move || microphone(wanted, &open, &muted, &said, tell))?;
        for _ in 0..2 {
            // Dropping the line on the way out closes whichever did open.
            told.recv().context("the sound devices did not start")??;
        }
        Ok((line, Ports { heard, play }))
    }

    /// The engine sends silence by itself; this only keeps the level still.
    pub fn mute(&self, on: bool) {
        self.muted.store(on, Ordering::Relaxed);
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        self.open.store(false, Ordering::Relaxed);
    }
}

// ---- microphone ---------------------------------------------------------------------------

/// A microphone at [`RATE`], with the echo of the loudspeaker taken out when Windows can do that.
enum Microphone {
    Clean(Canceller),
    Plain { _stream: cpal::Stream, pieces: mpsc::Receiver<Vec<f32>>, broken: Arc<AtomicBool>, rate: Resampler },
}

impl Microphone {
    fn clean(wanted: &Preferences) -> Result<Self> {
        let (_, microphone) = find(wanted.microphone.as_deref(), true).context(NO_MICROPHONE)?;
        let (_, speaker) = find(wanted.speaker.as_deref(), false).context(NO_SPEAKER)?;
        let mut clean = Canceller::open(microphone.as_deref(), speaker.as_deref())?;
        // It says that it started before it has touched the microphone; only sound proves it.
        let (since, mut first) = (Instant::now(), vec![]);
        while first.is_empty() {
            clean.read(&mut first)?;
            if since.elapsed() > DEAD {
                bail!("it hands over no sound");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(Self::Clean(clean))
    }

    fn plain(wanted: &Preferences) -> Result<Self> {
        let (device, _) = find(wanted.microphone.as_deref(), true).context(NO_MICROPHONE)?;
        let config = device.default_input_config().context(NO_MICROPHONE)?;
        let format = config.sample_format();
        let config: cpal::StreamConfig = config.into();
        let (tell, pieces) = mpsc::channel();
        let broken = Arc::new(AtomicBool::new(false));
        let stream = match format {
            SampleFormat::F32 => listen::<f32>(&device, config, tell, broken.clone()),
            SampleFormat::I16 => listen::<i16>(&device, config, tell, broken.clone()),
            SampleFormat::I32 => listen::<i32>(&device, config, tell, broken.clone()),
            other => bail!("This microphone uses a format Tern does not know ({other}). Choose another one in Settings."),
        }
        .context(NO_MICROPHONE)?;
        stream.play().context(NO_MICROPHONE)?;
        Ok(Self::Plain { _stream: stream, pieces, broken, rate: Resampler::new(config.sample_rate, RATE) })
    }

    /// Adds what was heard, waiting no longer than a moment for it.
    fn read(&mut self, out: &mut Vec<f32>) -> Result<()> {
        match self {
            Self::Clean(clean) => {
                clean.read(out)?;
                if out.is_empty() {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            Self::Plain { pieces, broken, rate, .. } => {
                if broken.load(Ordering::Relaxed) {
                    bail!("the device is gone");
                }
                match pieces.recv_timeout(Duration::from_millis(20)) {
                    Ok(piece) => rate.push(&piece, out),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => bail!("the device has stopped"),
                }
            }
        }
        Ok(())
    }
}

fn listen<T: SizedSample>(
    device: &Device,
    config: cpal::StreamConfig,
    tell: mpsc::Sender<Vec<f32>>,
    broken: Arc<AtomicBool>,
) -> Result<cpal::Stream>
where
    f32: FromSample<T>,
{
    let channels = config.channels.max(1) as usize;
    Ok(device.build_input_stream(
        config,
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            let one = |frame: &[T]| frame.iter().map(|&s| <f32 as FromSample<T>>::from_sample_(s)).sum::<f32>() / channels as f32;
            let _ = tell.send(data.chunks(channels).map(one).collect());
        },
        move |error| {
            log::debug!("microphone: {error}");
            broken.fetch_or(is_fatal(&error), Ordering::Relaxed);
        },
        None,
    )?)
}

fn microphone(
    mut wanted: Preferences,
    open: &AtomicBool,
    muted: &AtomicBool,
    said: &Sender<Vec<i16>>,
    ready: mpsc::Sender<Result<()>>,
) {
    let mut ready = Some(ready);
    let mut chopper = Chopper::default();
    // The canceller is tried once for each pair of devices: where it does not work it never will.
    let mut cancel = true;
    let mut heard = vec![];
    while open.load(Ordering::Relaxed) {
        if !wanted.has_same_sound() {
            (wanted, cancel) = (super::preferences(), true);
        }
        let clean = if cancel { Microphone::clean(&wanted).inspect_err(|e| log::info!("no echo cancelling: {e:#}")).ok() } else { None };
        cancel &= clean.is_some();
        let mut source = match clean.map_or_else(|| Microphone::plain(&wanted), Ok) {
            Ok(source) => source,
            Err(error) => {
                if let Some(ready) = ready.take() {
                    return drop(ready.send(Err(error)));
                }
                // Silence goes on meanwhile, or the other side takes the call for broken.
                for _ in 0..8 {
                    let _ = said.force_send(vec![0; FRAME]);
                    std::thread::sleep(Duration::from_millis(60));
                }
                continue;
            }
        };
        if let Some(ready) = ready.take() {
            let _ = ready.send(Ok(()));
        }
        let mut alive = Instant::now();
        while open.load(Ordering::Relaxed) && wanted.has_same_sound() {
            heard.clear();
            if let Err(error) = source.read(&mut heard) {
                log::warn!("the microphone stopped: {error:#}");
                break;
            }
            if !heard.is_empty() {
                alive = Instant::now();
            } else if alive.elapsed() > DEAD {
                log::warn!("the microphone went quiet");
                cancel = false;
                break;
            }
            chopper.push(&heard, |frame| {
                let loud = if muted.load(Ordering::Relaxed) { 0. } else { level(frame.iter().map(|&s| s as f32 / 32768.)) };
                super::set_my_level(loud);
                // The oldest frame makes room when the network is behind.
                let _ = said.force_send(frame);
            });
        }
    }
}

// ---- loudspeaker --------------------------------------------------------------------------

/// Frames on their way to a loudspeaker of any rate. Shared by the streams that follow each other.
struct Playout {
    frames: Receiver<Vec<i16>>,
    jitter: Jitter,
}

impl Playout {
    fn piece(&mut self, out: &mut [f32]) {
        while let Ok(frame) = self.frames.try_recv() {
            super::set_their_level(level(frame.iter().map(|&s| s as f32 / 32768.)));
            self.jitter.push(&frame);
        }
        out.fill_with(|| self.jitter.next());
    }
}

fn speaker(mut wanted: Preferences, open: &AtomicBool, frames: &Receiver<Vec<i16>>, ready: mpsc::Sender<Result<()>>) {
    let mut ready = Some(ready);
    let playout = Arc::new(Mutex::new(Playout { frames: frames.clone(), jitter: Jitter::new(CUSHION) }));
    while open.load(Ordering::Relaxed) {
        if !wanted.has_same_sound() {
            wanted = super::preferences();
        }
        let broken = Arc::new(AtomicBool::new(false));
        let shared = playout.clone();
        let stream = open_speaker(wanted.speaker.as_deref(), RATE, broken.clone(), move |out| shared.lock().piece(out));
        match (stream, ready.take()) {
            (Err(error), Some(ready)) => return drop(ready.send(Err(error))),
            (Err(_), None) => std::thread::sleep(Duration::from_millis(500)),
            (Ok(_stream), ready) => {
                if let Some(ready) = ready {
                    let _ = ready.send(Ok(()));
                }
                while open.load(Ordering::Relaxed) && !broken.load(Ordering::Relaxed) && wanted.has_same_sound() {
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
    }
}

/// Plays what `fill` makes at `rate`, a small piece at a time, until the stream is dropped.
pub(super) fn open_speaker(
    wanted: Option<&str>,
    rate: u32,
    broken: Arc<AtomicBool>,
    fill: impl FnMut(&mut [f32]) + Send + 'static,
) -> Result<cpal::Stream> {
    let (device, _) = find(wanted, false).context(NO_SPEAKER)?;
    let config = device.default_output_config().context(NO_SPEAKER)?;
    let format = config.sample_format();
    let config: cpal::StreamConfig = config.into();
    let stream = match format {
        SampleFormat::F32 => talk::<f32>(&device, config, rate, broken, fill),
        SampleFormat::I16 => talk::<i16>(&device, config, rate, broken, fill),
        SampleFormat::I32 => talk::<i32>(&device, config, rate, broken, fill),
        other => bail!("This speaker uses a format Tern does not know ({other}). Choose another one in Settings."),
    }
    .context(NO_SPEAKER)?;
    stream.play().context(NO_SPEAKER)?;
    Ok(stream)
}

fn talk<T: SizedSample + FromSample<f32>>(
    device: &Device,
    config: cpal::StreamConfig,
    rate: u32,
    broken: Arc<AtomicBool>,
    mut fill: impl FnMut(&mut [f32]) + Send + 'static,
) -> Result<cpal::Stream> {
    let channels = config.channels.max(1) as usize;
    let mut rate = Resampler::new(rate, config.sample_rate);
    let mut piece = [0.; FRAME / 10];
    let (mut ready, mut used) = (Vec::new(), 0);
    Ok(device.build_output_stream(
        config,
        move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
            for frame in data.chunks_mut(channels) {
                while used == ready.len() {
                    (used, _) = (0, ready.clear());
                    fill(&mut piece);
                    rate.push(&piece, &mut ready);
                }
                frame.fill(T::from_sample(ready[used].clamp(-1., 1.)));
                used += 1;
            }
        },
        move |error| {
            log::debug!("speaker: {error}");
            broken.fetch_or(is_fatal(&error), Ordering::Relaxed);
        },
        None,
    )?)
}

// ---- standard Opus ------------------------------------------------------------------------

/// Some phones answer in standard Opus and not in WhatsApp's own codec.
pub struct Opus {
    decoder: ropus::Decoder,
    encoder: ropus::Encoder,
}

impl Opus {
    pub fn new() -> Result<Self> {
        let mono = ropus::Channels::Mono;
        let decoder = ropus::Decoder::new(RATE, mono).map_err(|e| anyhow::anyhow!("{e:?}"))?;
        let encoder = ropus::Encoder::builder(RATE, mono, ropus::Application::Voip)
            .bitrate(ropus::Bitrate::Bits(24_000))
            .build()
            .map_err(|e| anyhow::anyhow!("{e:?}"))?;
        Ok(Self { decoder, encoder })
    }

    pub fn decode(&mut self, packet: &[u8]) -> Option<Vec<i16>> {
        // 120 ms is the longest packet there is.
        let mut pcm = vec![0; 2 * FRAME];
        let n = self.decoder.decode(packet, &mut pcm, ropus::DecodeMode::Normal).ok()?;
        pcm.truncate(n);
        Some(pcm)
    }

    pub fn encode(&mut self, frame: &[i16]) -> Option<Vec<u8>> {
        let mut packet = vec![0; 1275];
        let n = self.encoder.encode(frame, &mut packet).ok()?;
        packet.truncate(n);
        Some(packet)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_go_from_silence_to_full() {
        assert_eq!(level([0.; 100].into_iter()), 0.);
        assert_eq!(level([1.; 100].into_iter()), 1.);
        let speech = level([0.05; 100].into_iter());
        assert!(speech > 0.3 && speech < 0.8, "{speech}");
    }

    #[test]
    fn standard_opus_goes_both_ways() {
        let mut opus = Opus::new().unwrap();
        let tone: Vec<i16> = (0..FRAME).map(|i| ((i as f32 * 0.17).sin() * 8000.) as i16).collect();
        let mut back = vec![];
        for _ in 0..5 {
            let packet = opus.encode(&tone).unwrap();
            assert!(packet.len() < 400);
            back = opus.decode(&packet).unwrap();
        }
        assert_eq!(back.len(), FRAME);
        assert!(level(back.iter().map(|&s| s as f32 / 32768.)) > 0.8);
        assert!(opus.decode(&[]).is_none_or(|p| p.len() <= 2 * FRAME));
    }

    /// Plays nothing but silence, to see that a real loudspeaker takes frames as fast as they come.
    #[test]
    #[ignore]
    fn a_real_speaker_keeps_time() {
        let (play, played) = async_channel::unbounded();
        let (open, (tell, told)) = (Arc::new(AtomicBool::new(true)), mpsc::channel());
        let (goes_on, frames) = (open.clone(), played.clone());
        let thread = std::thread::spawn(move || speaker(Preferences::default(), &goes_on, &frames, tell));
        told.recv().unwrap().unwrap();
        let playout = Arc::new(Mutex::new(0usize));
        let (count, broken) = (playout.clone(), Arc::new(AtomicBool::new(false)));
        let stream = open_speaker(None, RATE, broken.clone(), move |out| {
            out.fill(0.);
            *count.lock() += out.len();
        })
        .unwrap();
        for _ in 0..20 {
            play.try_send(vec![0; FRAME]).unwrap();
        }
        std::thread::sleep(Duration::from_millis(500));
        let before = *playout.lock();
        std::thread::sleep(Duration::from_secs(2));
        let rate = (*playout.lock() - before) as f32 / 2.;
        println!("{rate} samples a second, {} frames left", played.len());
        assert!((rate - RATE as f32).abs() < 800. && played.is_empty() && !broken.load(Ordering::Relaxed));
        drop(stream);
        // Another device is chosen, and it is not there: the usual one goes on.
        crate::call::prefer(Preferences { speaker: Some("Nothing".into()), ..Default::default() });
        std::thread::sleep(Duration::from_millis(400));
        for _ in 0..5 {
            play.try_send(vec![0; FRAME]).unwrap();
        }
        std::thread::sleep(Duration::from_millis(400));
        assert!(played.is_empty(), "the new stream takes over");
        crate::call::prefer(Preferences::default());
        open.store(false, Ordering::Relaxed);
        thread.join().unwrap();
    }

    /// Needs a microphone and a loudspeaker: `cargo test -- --ignored real_devices --nocapture`.
    #[test]
    #[ignore]
    fn real_devices_carry_a_tone() {
        println!("{:?}", devices());
        for wanted in [Microphone::clean, Microphone::plain] {
            match wanted(&Preferences::default()) {
                Ok(mut m) => {
                    let (mut all, since) = (vec![], Instant::now());
                    while since.elapsed() < Duration::from_secs(2) {
                        m.read(&mut all).unwrap();
                        // `read` waits only when it adds nothing.
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    println!("{} samples in 2 s, level {}", all.len(), level(all.iter().copied()));
                    assert!((all.len() as f32 - 32_000.).abs() < 6_000.);
                }
                Err(error) => println!("not available: {error:#}"),
            }
        }
        let (line, ports) = Line::open(&Preferences::default()).unwrap();
        let mut phase = 0f32;
        for _ in 0..30 {
            let frame = ports.heard.recv_blocking().unwrap();
            assert_eq!(frame.len(), FRAME);
            let tone = (0..FRAME).map(|_| {
                phase += 440. * std::f32::consts::TAU / RATE as f32;
                (phase.sin() * 1500.) as i16
            });
            ports.play.try_send(tone.collect()).unwrap();
        }
        println!("levels {:?}", crate::call::levels());
        drop(line);
    }
}
