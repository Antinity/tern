//! Voice notes: recording, Ogg-Opus coding, playback with pitch-true speed, and waveforms.

use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use parking_lot::Mutex;

pub const RATE: u32 = 48_000;
const FRAME: usize = 960;
/// Bars in a WhatsApp waveform.
pub const BARS: usize = 64;

/// What is played stands in memory as a whole: an hour is 700 MB.
const LONGEST: usize = 3600 * RATE as usize;
const TOO_LONG: &str = "It is longer than an hour. Open it in another program";

// ---- decoding -----------------------------------------------------------------------------

/// How long a file plays, from what it says about itself or by counting, without decoding it.
pub fn seconds(path: &Path) -> Result<u32> {
    use std::io::{BufReader, Read};
    let mut head = Vec::new();
    std::fs::File::open(path)?.take(300).read_to_end(&mut head)?;
    let file = std::fs::File::open(path)?;
    if head.starts_with(b"OggS") && head.windows(8).any(|w| w == b"OpusHead") {
        let mut reader = ogg::PacketReader::new(BufReader::new(file));
        let mut end = 0;
        while let Some(packet) = reader.read_packet()? {
            end = packet.absgp_page();
        }
        return Ok((end / RATE as u64) as u32);
    }
    let mut format = probe(Box::new(file), path.extension().and_then(|e| e.to_str()))?;
    let track = format.default_track().context("no sound in this file")?;
    let (id, params) = (track.id, track.codec_params.clone());
    let mut units = params.n_frames.unwrap_or(0);
    if units == 0 {
        while let Ok(packet) = format.next_packet() {
            units += if packet.track_id() == id { packet.dur } else { 0 };
        }
    }
    Ok(match (params.time_base, params.sample_rate) {
        (Some(base), _) => base.calc_time(units).seconds as u32,
        (None, Some(rate)) => (units / rate.max(1) as u64) as u32,
        _ => 0,
    })
}

/// Decodes a file to mono samples at [`RATE`].
pub fn decode(path: &Path) -> Result<Vec<f32>> {
    let bytes = std::fs::read(path)?;
    if bytes.starts_with(b"OggS") && bytes.windows(8).take(200).any(|w| w == b"OpusHead") {
        decode_opus(bytes)
    } else {
        decode_other(bytes, path.extension().and_then(|e| e.to_str()))
    }
}

fn decode_opus(bytes: Vec<u8>) -> Result<Vec<f32>> {
    let mut reader = ogg::PacketReader::new(Cursor::new(bytes));
    let head = reader.read_packet()?.context("empty audio file")?;
    if head.data.len() < 19 || !head.data.starts_with(b"OpusHead") {
        bail!("not an Opus stream");
    }
    let stereo = head.data[9] >= 2;
    let mut skip = u16::from_le_bytes([head.data[10], head.data[11]]) as usize;
    let (channels, n) = if stereo { (ropus::Channels::Stereo, 2) } else { (ropus::Channels::Mono, 1) };
    let mut decoder = ropus::Decoder::new(RATE, channels).map_err(|e| anyhow!("{e:?}"))?;
    // 120 ms is the longest packet Opus allows.
    let mut pcm = vec![0i16; 5760 * n];
    let mut out = Vec::new();
    while let Some(packet) = reader.read_packet()? {
        if packet.data.starts_with(b"OpusTags") {
            continue;
        }
        if out.len() > LONGEST {
            bail!(TOO_LONG);
        }
        // One bad packet is a click, not a lost message.
        let Ok(len) = decoder.decode(&packet.data, &mut pcm, ropus::DecodeMode::Normal) else { continue };
        for frame in pcm[..len * n].chunks(n) {
            if skip > 0 {
                skip -= 1;
                continue;
            }
            out.push(frame.iter().map(|&s| s as f32 / 32768.).sum::<f32>() / n as f32);
        }
    }
    Ok(out)
}

fn probe(source: Box<dyn symphonia::core::io::MediaSource>, ext: Option<&str>) -> Result<Box<dyn symphonia::core::formats::FormatReader>> {
    use symphonia::core::{io::MediaSourceStream, probe::Hint};
    let mut hint = Hint::new();
    if let Some(ext) = ext {
        hint.with_extension(ext);
    }
    let stream = MediaSourceStream::new(source, Default::default());
    Ok(symphonia::default::get_probe().format(&hint, stream, &Default::default(), &Default::default())?.format)
}

fn decode_other(bytes: Vec<u8>, ext: Option<&str>) -> Result<Vec<f32>> {
    use symphonia::core::{audio::SampleBuffer, codecs::DecoderOptions};
    let mut format = probe(Box::new(Cursor::new(bytes)), ext)?;
    let track = format.default_track().context("no sound in this file")?;
    let id = track.id;
    let mut decoder = symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default())?;
    let (mut out, mut rate) = (Vec::new(), RATE);
    while let Ok(packet) = format.next_packet() {
        if packet.track_id() != id {
            continue;
        }
        let Ok(audio) = decoder.decode(&packet) else { continue };
        let spec = *audio.spec();
        rate = spec.rate;
        let n = spec.channels.count().max(1);
        let mut buf = SampleBuffer::<f32>::new(audio.capacity() as u64, spec);
        buf.copy_interleaved_ref(audio);
        out.extend(buf.samples().chunks(n).map(|f| f.iter().sum::<f32>() / n as f32));
        if out.len() as u64 > LONGEST as u64 * rate as u64 / RATE as u64 {
            bail!(TOO_LONG);
        }
    }
    if out.is_empty() {
        bail!("this sound format is not supported");
    }
    Ok(resample(&out, rate, RATE))
}

fn resample(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || input.is_empty() {
        return input.to_vec();
    }
    let step = from as f64 / to as f64;
    (0..(input.len() as f64 / step) as usize)
        .map(|i| {
            let p = i as f64 * step;
            let (a, t) = (p as usize, p.fract() as f32);
            input[a] * (1. - t) + input.get(a + 1).copied().unwrap_or(input[a]) * t
        })
        .collect()
}

/// Loudness per bar, 0 to 100, normalised to the loudest one.
pub fn waveform(samples: &[f32]) -> Vec<u8> {
    if samples.is_empty() {
        return vec![0; BARS];
    }
    let rms: Vec<f32> = (0..BARS)
        .map(|i| {
            let part = &samples[i * samples.len() / BARS..((i + 1) * samples.len() / BARS).max(i * samples.len() / BARS + 1).min(samples.len())];
            (part.iter().map(|s| s * s).sum::<f32>() / part.len().max(1) as f32).sqrt()
        })
        .collect();
    let peak = rms.iter().cloned().fold(1e-4, f32::max);
    rms.iter().map(|v| (v / peak * 100.) as u8).collect()
}

/// Changes tempo without changing pitch: overlapping windows, each shifted to line up with
/// the last (WSOLA).
pub fn stretch(input: &[f32], speed: f32) -> Vec<f32> {
    const WIN: usize = 1440;
    const HOP: usize = WIN / 2;
    const SEEK: usize = 360;
    if (speed - 1.).abs() < 0.01 || input.len() < WIN * 2 + SEEK {
        return input.to_vec();
    }
    let mut out = vec![0f32; (input.len() as f32 / speed) as usize + WIN];
    let fade: Vec<f32> = (0..WIN).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / WIN as f32).cos()).collect();
    let mut from = 0usize;
    let mut at = 0usize;
    loop {
        for i in 0..WIN {
            out[at + i] += input[from + i] * fade[i];
        }
        at += HOP;
        let ideal = (at as f32 * speed) as usize;
        if ideal + WIN + SEEK >= input.len() || at + WIN > out.len() {
            break;
        }
        // The samples that would naturally follow the last window are what the next should match.
        let natural = &input[from + HOP..from + HOP + HOP];
        let start = ideal.saturating_sub(SEEK);
        let mut best = (f32::MIN, ideal);
        for cand in (start..ideal + SEEK).step_by(6) {
            let score: f32 = natural.iter().zip(&input[cand..]).step_by(6).map(|(a, b)| a * b).sum();
            if score > best.0 {
                best = (score, cand);
            }
        }
        from = best.1;
    }
    out.truncate(at + HOP);
    out
}

// ---- playback -----------------------------------------------------------------------------

#[derive(Default)]
struct Track {
    samples: Arc<Vec<f32>>,
    pos: f64,
    playing: bool,
    failed: bool,
}

/// One sound at a time, like every messenger.
#[derive(Default)]
pub struct Player {
    track: Arc<Mutex<Track>>,
    stream: Option<cpal::Stream>,
    original: Arc<Vec<f32>>,
    speed: f32,
    pub key: Option<String>,
}

impl Player {
    pub fn play(&mut self, key: String, samples: Arc<Vec<f32>>, speed: f32) -> Result<()> {
        let stretched = stretch(&samples, speed);
        self.play_stretched(key, samples, stretched, speed)
    }

    /// The same with the work of [`stretch`] already done, which takes a while for a long sound.
    pub fn play_stretched(&mut self, key: String, samples: Arc<Vec<f32>>, stretched: Vec<f32>, speed: f32) -> Result<()> {
        self.original = samples;
        self.speed = speed;
        *self.track.lock() = Track { samples: Arc::new(stretched), pos: 0., playing: true, failed: false };
        self.key = Some(key);
        self.stream = Some(self.open()?);
        Ok(())
    }

    fn open(&self) -> Result<cpal::Stream> {
        let device = cpal::default_host().default_output_device().context("No speaker or headphones found")?;
        let config = device.default_output_config()?;
        let format = config.sample_format();
        let config: cpal::StreamConfig = config.into();
        let stream = match format {
            SampleFormat::F32 => output::<f32>(&device, config, self.track.clone()),
            SampleFormat::I16 => output::<i16>(&device, config, self.track.clone()),
            SampleFormat::I32 => output::<i32>(&device, config, self.track.clone()),
            other => bail!("this speaker uses an unusual format ({other})"),
        }?;
        stream.play()?;
        Ok(stream)
    }

    pub fn toggle(&mut self) -> Result<()> {
        let playing = {
            let mut t = self.track.lock();
            if t.pos as usize >= t.samples.len() {
                t.pos = 0.;
            }
            t.playing = !t.playing;
            t.playing
        };
        if playing {
            // A fresh stream follows a changed default device.
            self.stream = Some(self.open()?);
        } else {
            self.stream = None;
        }
        Ok(())
    }

    pub fn pause(&mut self) {
        self.track.lock().playing = false;
        self.stream = None;
    }

    pub fn stop(&mut self) {
        self.pause();
        self.key = None;
        self.original = Default::default();
        *self.track.lock() = Track::default();
    }

    /// The sound at its own speed, for [`stretch`].
    pub fn original(&self) -> Arc<Vec<f32>> {
        self.original.clone()
    }

    /// Goes on at another speed. `stretched` is [`Self::original`] at that speed.
    pub fn set_speed(&mut self, stretched: Vec<f32>, speed: f32) {
        let at = self.progress();
        self.speed = speed;
        let mut t = self.track.lock();
        t.pos = at as f64 * stretched.len() as f64;
        t.samples = Arc::new(stretched);
    }

    pub fn seek(&mut self, share: f32) {
        let mut t = self.track.lock();
        t.pos = share.clamp(0., 1.) as f64 * t.samples.len() as f64;
    }

    /// 0 to 1.
    pub fn progress(&self) -> f32 {
        let t = self.track.lock();
        if t.samples.is_empty() { 0. } else { (t.pos / t.samples.len() as f64).min(1.) as f32 }
    }

    pub fn is_playing(&self) -> bool {
        let t = self.track.lock();
        t.playing && !t.failed
    }

    pub fn finished(&self) -> bool {
        let t = self.track.lock();
        !t.samples.is_empty() && t.pos as usize >= t.samples.len()
    }
}

fn output<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    track: Arc<Mutex<Track>>,
) -> Result<cpal::Stream> {
    let channels = config.channels as usize;
    let step = RATE as f64 / config.sample_rate as f64;
    let failed = track.clone();
    Ok(device.build_output_stream(
        config,
        move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
            let mut t = track.lock();
            for frame in data.chunks_mut(channels) {
                let mut v = 0.;
                if t.playing {
                    let i = t.pos as usize;
                    if i < t.samples.len() {
                        let f = t.pos.fract() as f32;
                        v = t.samples[i] * (1. - f) + t.samples.get(i + 1).copied().unwrap_or(0.) * f;
                        t.pos += step;
                    } else {
                        t.playing = false;
                    }
                }
                frame.fill(T::from_sample(v.clamp(-1., 1.)));
            }
        },
        move |error| {
            log::warn!("playback: {error}");
            failed.lock().failed = true;
        },
        None,
    )?)
}

// ---- recording ----------------------------------------------------------------------------

pub struct Recorder {
    samples: Arc<Mutex<Vec<f32>>>,
    rate: u32,
    /// None while pictures are taken.
    _stream: Option<cpal::Stream>,
}

pub struct Recording {
    pub ogg: Vec<u8>,
    pub seconds: u32,
    pub waveform: Vec<u8>,
}

impl Recorder {
    pub fn start() -> Result<Self> {
        // The off-screen driver listens to nobody: twelve seconds that go up and down as speech does.
        #[cfg(feature = "shots")]
        if crate::shots::playing() {
            let hum = |t: f32| (t * 2.3).sin().abs() * (t * 0.7 + 1.).sin().abs() * (t * 900.).sin() * 0.14;
            let samples = (0..12 * RATE).map(|i| hum(i as f32 / RATE as f32)).collect();
            return Ok(Self { samples: Arc::new(Mutex::new(samples)), rate: RATE, _stream: None });
        }
        let device = cpal::default_host().default_input_device().context("No microphone found")?;
        let config = device
            .default_input_config()
            .context("Windows is not letting Tern use the microphone. Check Settings, Privacy, Microphone")?;
        let format = config.sample_format();
        let config: cpal::StreamConfig = config.into();
        let rate = config.sample_rate;
        let samples = Arc::new(Mutex::new(Vec::with_capacity(rate as usize * 30)));
        let stream = match format {
            SampleFormat::F32 => input::<f32>(&device, config, samples.clone()),
            SampleFormat::I16 => input::<i16>(&device, config, samples.clone()),
            SampleFormat::I32 => input::<i32>(&device, config, samples.clone()),
            other => bail!("this microphone uses an unusual format ({other})"),
        }?;
        stream.play()?;
        Ok(Self { samples, rate, _stream: Some(stream) })
    }

    pub fn seconds(&self) -> f32 {
        self.samples.lock().len() as f32 / self.rate as f32
    }

    /// Recent loudness, newest last, for the live meter.
    pub fn levels(&self, bars: usize) -> Vec<f32> {
        let s = self.samples.lock();
        let chunk = (self.rate / 14) as usize;
        let mut out = vec![0.; bars];
        for (i, part) in s.rchunks(chunk).take(bars).enumerate() {
            let rms = (part.iter().map(|v| v * v).sum::<f32>() / part.len() as f32).sqrt();
            out[bars - 1 - i] = (rms * 7.).min(1.).sqrt();
        }
        out
    }

    /// Stops the microphone and returns the raw recording; encode it off the UI thread.
    pub fn stop(self) -> (Vec<f32>, u32) {
        let samples = std::mem::take(&mut *self.samples.lock());
        (samples, self.rate)
    }
}

fn input<T: SizedSample>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    into: Arc<Mutex<Vec<f32>>>,
) -> Result<cpal::Stream>
where
    f32: FromSample<T>,
{
    let channels = config.channels as usize;
    Ok(device.build_input_stream(
        config,
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            let mut out = into.lock();
            for frame in data.chunks(channels) {
                out.push(frame.iter().map(|&s| <f32 as FromSample<T>>::from_sample_(s)).sum::<f32>() / channels as f32);
            }
        },
        |error| log::warn!("recording: {error}"),
        None,
    )?)
}

/// Encodes a voice note the way WhatsApp expects: mono Opus at 48 kHz in Ogg.
pub fn encode(samples: &[f32], rate: u32) -> Result<Recording> {
    let samples = resample(samples, rate, RATE);
    if samples.len() < RATE as usize / 2 {
        bail!("That recording was too short to send");
    }
    let mut encoder = ropus::Encoder::builder(RATE, ropus::Channels::Mono, ropus::Application::Voip)
        .bitrate(ropus::Bitrate::Bits(24_000))
        .build()
        .map_err(|e| anyhow!("{e:?}"))?;
    let pre_skip = encoder.lookahead() as u16;
    let mut ogg = Vec::new();
    {
        use ogg::writing::PacketWriteEndInfo::*;
        let mut w = ogg::PacketWriter::new(&mut ogg);
        let serial = rand::random();
        let mut head = b"OpusHead\x01\x01".to_vec();
        head.extend(pre_skip.to_le_bytes());
        head.extend(RATE.to_le_bytes());
        head.extend([0, 0, 0]);
        w.write_packet(head, serial, EndPage, 0)?;
        let mut tags = b"OpusTags".to_vec();
        tags.extend(4u32.to_le_bytes());
        tags.extend(b"tern");
        tags.extend(0u32.to_le_bytes());
        w.write_packet(tags, serial, EndPage, 0)?;
        let total = samples.len().div_ceil(FRAME);
        let mut packet = [0u8; 4000];
        for (i, chunk) in samples.chunks(FRAME).enumerate() {
            let mut pcm = [0i16; FRAME];
            for (o, s) in pcm.iter_mut().zip(chunk) {
                *o = (s.clamp(-1., 1.) * 32767.) as i16;
            }
            let n = encoder.encode(&pcm, &mut packet).map_err(|e| anyhow!("{e:?}"))?;
            let end = if i + 1 == total { EndStream } else { NormalPacket };
            w.write_packet(packet[..n].to_vec(), serial, end, ((i + 1) * FRAME) as u64 + pre_skip as u64)?;
        }
    }
    Ok(Recording { seconds: (samples.len() as f32 / RATE as f32).round().max(1.) as u32, waveform: waveform(&samples), ogg })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hz: f32, seconds: f32, rate: u32) -> Vec<f32> {
        (0..(rate as f32 * seconds) as usize).map(|i| (i as f32 * hz * std::f32::consts::TAU / rate as f32).sin() * 0.5).collect()
    }
    fn crossings(s: &[f32]) -> usize {
        s.windows(2).filter(|w| w[0] <= 0. && w[1] > 0.).count()
    }

    #[test]
    fn a_voice_note_survives_the_round_trip() {
        let rec = encode(&tone(440., 2., 44_100), 44_100).unwrap();
        assert_eq!((rec.seconds, rec.waveform.len()), (2, BARS));
        let back = decode_opus(rec.ogg).unwrap();
        assert!((back.len() as f32 / RATE as f32 - 2.).abs() < 0.05);
        let hz = crossings(&back) as f32 / 2.;
        assert!((hz - 440.).abs() < 8., "{hz}");
    }

    #[test]
    fn speed_keeps_pitch() {
        let s = tone(300., 2., RATE);
        for speed in [1.5, 2.0] {
            let fast = stretch(&s, speed);
            let secs = fast.len() as f32 / RATE as f32;
            assert!((secs - 2. / speed).abs() < 0.08, "{secs}");
            let hz = crossings(&fast) as f32 / secs;
            assert!((hz - 300.).abs() < 12., "{speed}: {hz}");
        }
    }

    #[test]
    fn lengths_are_known_without_decoding() {
        let dir = std::env::temp_dir().join(format!("tern-seconds-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let note = dir.join("note.ogg");
        std::fs::write(&note, encode(&tone(440., 3., RATE), RATE).unwrap().ogg).unwrap();
        assert_eq!(seconds(&note).unwrap(), 3);
        // A WAV file of four seconds: 16 bits, mono, 8 kHz.
        let mut wav = b"RIFF\x24\xfa\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
        wav.extend(8000u32.to_le_bytes());
        wav.extend(16000u32.to_le_bytes());
        wav.extend(b"\x02\0\x10\0data\0\xfa\0\0");
        wav.extend(vec![0; 64_000]);
        let file = dir.join("four.wav");
        std::fs::write(&file, wav).unwrap();
        assert_eq!(seconds(&file).unwrap(), 4);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn short_recordings_are_refused() {
        assert!(encode(&tone(440., 0.2, RATE), RATE).is_err());
    }
}
