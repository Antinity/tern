//! Pictures of a video call: the camera into H.264, and the other side's H.264 into pictures.
//!
//! Media Foundation does the coding, always with Windows' own software transforms: they start at once,
//! are on every computer, and need no graphics device to be shared with the window.

use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use async_channel::{Receiver, Sender};
use whatsapp_rust::voip::{TimedVideoFrame, VideoFrame, VideoSource};
use windows::Win32::Foundation::E_NOTIMPL;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{GUID, Interface, PWSTR};

use super::Frame;
use crate::video::{bounded, start};

pub const FPS: u32 = 15;
const BITRATE: u32 = 700_000;
/// The longest side of my own picture.
const LARGEST: u32 = 960;
/// A key frame this often repairs a picture that broke without anybody noticing.
const KEY_EVERY: u32 = FPS * 4;
/// Media Foundation counts in units of 100 nanoseconds.
const TICKS: i64 = 10_000_000;
const CAMERA: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

/// Every camera of a call stamps its pictures from here, so the clock never jumps when one is changed.
static ORIGIN: LazyLock<Instant> = LazyLock::new(Instant::now);

fn stamp() -> u32 {
    // The clock of a video stream runs at 90 kHz and is meant to wrap around.
    (ORIGIN.elapsed().as_micros() as u64 * 9 / 100) as u32
}

// ---- pictures -----------------------------------------------------------------------------

/// A picture as the coders take it: brightness, then colour at half size with both parts in turn.
#[derive(Clone)]
struct Nv12 {
    width: usize,
    height: usize,
    data: Vec<u8>,
}

impl Nv12 {
    /// Copies the visible part out of a buffer with longer rows and more of them.
    fn cut(data: &[u8], stride: usize, rows: usize, width: usize, height: usize) -> Option<Self> {
        let (width, height) = (width & !1, height & !1);
        let colour = stride * rows;
        if width == 0 || height == 0 || stride < width || rows < height || data.len() < colour + stride * (height / 2 - 1) + width {
            return None;
        }
        let mut out = Vec::with_capacity(width * height * 3 / 2);
        for y in 0..height {
            out.extend_from_slice(&data[y * stride..][..width]);
        }
        for y in 0..height / 2 {
            out.extend_from_slice(&data[colour + y * stride..][..width]);
        }
        Some(Self { width, height, data: out })
    }

    fn pixel(&self, x: usize, y: usize) -> [u8; 4] {
        let light = (self.data[y * self.width + x] as i32 - 16) * 298;
        let at = self.width * self.height + y / 2 * self.width + (x & !1);
        let (u, v) = (self.data[at] as i32 - 128, self.data[at + 1] as i32 - 128);
        let part = |c: i32| ((c + 128) >> 8).clamp(0, 255) as u8;
        [part(light + 516 * u), part(light - 100 * u - 208 * v), part(light + 409 * v), 255]
    }

    /// Turns `turns` quarters clockwise, and mirrors when it is my own face.
    fn picture(&self, turns: u8, mirror: bool) -> Frame {
        let (w, h) = (self.width, self.height);
        let (out_w, out_h) = if turns % 2 == 1 { (h, w) } else { (w, h) };
        let mut bgra = Vec::with_capacity(w * h * 4);
        for y in 0..out_h {
            for x in 0..out_w {
                let x = if mirror { out_w - 1 - x } else { x };
                let (from_x, from_y) = match turns % 4 {
                    0 => (x, y),
                    1 => (y, h - 1 - x),
                    2 => (w - 1 - x, h - 1 - y),
                    _ => (w - 1 - y, x),
                };
                bgra.extend_from_slice(&self.pixel(from_x, from_y));
            }
        }
        Frame::new(out_w as u32, out_h as u32, bgra)
    }
}

/// WhatsApp counts a phone's quarter turns against the clock.
fn turns(orientation: u8) -> u8 {
    (4 - (orientation & 3)) % 4
}

// ---- transforms ---------------------------------------------------------------------------

fn media_type(subtype: &GUID) -> Result<IMFMediaType> {
    // SAFETY: plain calls on an interface created here.
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        Ok(t)
    }
}

fn pair(a: u32, b: u32) -> u64 {
    ((a as u64) << 32) | b as u64
}

fn sample(data: &[u8], at: i64) -> Result<IMFSample> {
    // SAFETY: the buffer is as long as the data copied into it, and is unlocked before it is used.
    unsafe {
        let buffer = MFCreateMemoryBuffer(data.len() as u32)?;
        let mut to = std::ptr::null_mut();
        buffer.Lock(&mut to, None, None)?;
        std::ptr::copy_nonoverlapping(data.as_ptr(), to, data.len());
        buffer.Unlock()?;
        buffer.SetCurrentLength(data.len() as u32)?;
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        sample.SetSampleTime(at)?;
        sample.SetSampleDuration(TICKS / FPS as i64)?;
        Ok(sample)
    }
}

fn read<T>(sample: &IMFSample, with: impl FnOnce(&[u8]) -> T) -> Result<T> {
    // SAFETY: the slice ends before the buffer is unlocked.
    unsafe {
        let buffer = sample.ConvertToContiguousBuffer()?;
        let (mut data, mut len) = (std::ptr::null_mut(), 0);
        buffer.Lock(&mut data, None, Some(&mut len))?;
        let out = with(if data.is_null() { &[] } else { std::slice::from_raw_parts(data, len as usize) });
        buffer.Unlock()?;
        Ok(out)
    }
}

enum Step {
    Out(IMFSample),
    /// The size or layout is another one now.
    Changed,
    Hungry,
}

fn take(transform: &IMFTransform) -> Result<Step> {
    // SAFETY: what the call leaves in the slot is taken out and released exactly once.
    unsafe {
        let info = transform.GetOutputStreamInfo(0)?;
        let brings = info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32 != 0;
        let mine = if brings {
            None
        } else {
            let sample = MFCreateSample()?;
            sample.AddBuffer(&MFCreateMemoryBuffer(info.cbSize.max(1))?)?;
            Some(sample)
        };
        let mut slot = [MFT_OUTPUT_DATA_BUFFER { pSample: ManuallyDrop::new(mine), ..Default::default() }];
        let mut status = 0;
        let done = transform.ProcessOutput(0, &mut slot, &mut status);
        let out = ManuallyDrop::take(&mut slot[0].pSample);
        drop(ManuallyDrop::take(&mut slot[0].pEvents));
        match done {
            Ok(()) => Ok(out.map_or(Step::Hungry, Step::Out)),
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(Step::Hungry),
            Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => Ok(Step::Changed),
            Err(e) => Err(e.into()),
        }
    }
}

struct Decoder {
    transform: IMFTransform,
    at: i64,
    stride: usize,
    rows: usize,
    width: usize,
    height: usize,
}

impl Decoder {
    fn new() -> Result<Self> {
        start()?;
        // SAFETY: plain calls on an interface created here.
        unsafe {
            let transform: IMFTransform = CoCreateInstance(&CMSH264DecoderMFT, None, CLSCTX_INPROC_SERVER)?;
            if let Ok(attributes) = transform.GetAttributes() {
                // Without it the decoder keeps several pictures back.
                let _ = attributes.SetUINT32(&MF_LOW_LATENCY, 1);
            }
            transform.SetInputType(0, &media_type(&MFVideoFormat_H264)?, 0)?;
            let mut this = Self { transform, at: 0, stride: 0, rows: 0, width: 0, height: 0 };
            this.learn()?;
            this.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            this.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(this)
        }
    }

    /// Chooses the layout of the pictures and learns their size.
    fn learn(&mut self) -> Result<()> {
        // SAFETY: the area is read into a local of its own type.
        unsafe {
            for i in 0.. {
                let t = self.transform.GetOutputAvailableType(0, i).context("the decoder has no usable layout")?;
                if t.GetGUID(&MF_MT_SUBTYPE)? != MFVideoFormat_NV12 {
                    continue;
                }
                self.transform.SetOutputType(0, &t, 0)?;
                let size = t.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(0);
                (self.width, self.rows) = ((size >> 32) as usize, size as u32 as usize);
                self.height = self.rows;
                self.stride = t.GetUINT32(&MF_MT_DEFAULT_STRIDE).map_or(self.width, |s| (s as i32).unsigned_abs() as usize);
                // Pictures are coded in blocks of 16; the area says what is to be seen.
                let mut area = MFVideoArea::default();
                let bytes = std::slice::from_raw_parts_mut((&raw mut area).cast(), size_of::<MFVideoArea>());
                if t.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, bytes, None).is_ok() && area.Area.cx > 0 && area.Area.cy > 0 {
                    self.width = self.width.min(area.Area.cx as usize);
                    self.height = self.rows.min(area.Area.cy as usize);
                }
                return Ok(());
            }
        }
        bail!("the decoder has no usable layout")
    }

    fn decode(&mut self, unit: &[u8]) -> Result<Option<Nv12>> {
        self.at += TICKS / FPS as i64;
        // SAFETY: the sample is alive across the call.
        unsafe { self.transform.ProcessInput(0, &sample(unit, self.at)?, 0)? };
        let mut newest = None;
        loop {
            match take(&self.transform)? {
                Step::Out(sample) => {
                    newest = read(&sample, |data| Nv12::cut(data, self.stride, self.rows, self.width, self.height))?;
                    ensure!(newest.is_some(), "a picture has an unexpected layout");
                }
                Step::Changed => self.learn()?,
                Step::Hungry => return Ok(newest),
            }
        }
    }
}

struct Encoder {
    transform: IMFTransform,
    controls: ICodecAPI,
    at: i64,
    /// Sent again before every key frame, so that anybody can join there.
    header: Vec<u8>,
}

impl Encoder {
    fn new(width: u32, height: u32) -> Result<Self> {
        start()?;
        // SAFETY: plain calls on interfaces created here.
        unsafe {
            let transform: IMFTransform = CoCreateInstance(&CMSH264EncoderMFT, None, CLSCTX_INPROC_SERVER)?;
            let controls: ICodecAPI = transform.cast()?;
            for (key, value) in [
                (CODECAPI_AVLowLatencyMode, VARIANT::from(true)),
                (CODECAPI_AVEncCommonRateControlMode, VARIANT::from(eAVEncCommonRateControlMode_CBR.0 as u32)),
                (CODECAPI_AVEncCommonMeanBitRate, VARIANT::from(BITRATE)),
                (CODECAPI_AVEncMPVGOPSize, VARIANT::from(KEY_EVERY)),
            ] {
                if let Err(error) = controls.SetValue(&key, &value) {
                    log::debug!("the encoder does not take {key:?}: {error}");
                }
            }
            let shape = |t: &IMFMediaType| -> Result<()> {
                t.SetUINT64(&MF_MT_FRAME_SIZE, pair(width, height))?;
                t.SetUINT64(&MF_MT_FRAME_RATE, pair(FPS, 1))?;
                t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
                t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                Ok(())
            };
            let out = media_type(&MFVideoFormat_H264)?;
            shape(&out)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, BITRATE)?;
            out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Base.0 as u32)?;
            transform.SetOutputType(0, &out, 0)?;
            let input = media_type(&MFVideoFormat_NV12)?;
            shape(&input)?;
            transform.SetInputType(0, &input, 0)?;
            let kept = transform.GetOutputCurrentType(0)?;
            let mut header = vec![0; kept.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER).unwrap_or(0) as usize];
            if !header.is_empty() {
                kept.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut header, None)?;
            }
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(Self { transform, controls, at: 0, header })
        }
    }

    fn encode(&mut self, picture: &Nv12, key: bool) -> Result<Vec<Vec<u8>>> {
        let mut units = vec![];
        // SAFETY: plain calls; the sample is alive across them.
        unsafe {
            if key {
                self.controls.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &VARIANT::from(1u32))?;
            }
            self.at += TICKS / FPS as i64;
            self.transform.ProcessInput(0, &sample(&picture.data, self.at)?, 0)?;
        }
        while let Step::Out(sample) = take(&self.transform)? {
            let mut unit = read(&sample, <[u8]>::to_vec)?;
            if contains(&unit, 5) && !contains(&unit, 7) {
                unit.splice(0..0, self.header.iter().copied());
            }
            units.push(unit);
        }
        Ok(units)
    }
}

/// Whether an Annex-B unit holds a part of this type: 5 is a key picture, 7 what decodes it.
fn contains(unit: &[u8], kind: u8) -> bool {
    unit.windows(4).any(|w| w[..3] == [0, 0, 1] && w[3] & 0x1f == kind)
}

// ---- the other side -----------------------------------------------------------------------

/// Shows the other side's pictures until the returned channel is closed. `lost` asks for a key frame.
pub fn show(lost: impl Fn() + Send + 'static) -> Sender<VideoFrame> {
    let (tx, frames) = async_channel::bounded::<VideoFrame>(30);
    let thread = std::thread::Builder::new().name("call-picture".into()).spawn(move || {
        let mut decoder = None;
        let mut asked: Option<Instant> = None;
        while let Ok(frame) = frames.recv_blocking() {
            if decoder.is_none() && frame.keyframe {
                decoder = Decoder::new().inspect_err(|e| log::warn!("no pictures in this call: {e:#}")).ok();
            }
            let picture = match &mut decoder {
                Some(d) => d.decode(&frame.data),
                None => Err(anyhow!("waiting for a key frame")),
            };
            match picture {
                Ok(Some(picture)) => super::show_theirs(Some(picture.picture(turns(frame.orientation), false))),
                Ok(None) => {}
                Err(error) => {
                    decoder = None;
                    if asked.is_none_or(|a| a.elapsed() > Duration::from_secs(1)) {
                        log::debug!("asking for a key frame: {error:#}");
                        asked = Some(Instant::now());
                        lost();
                    }
                }
            }
        }
        super::show_theirs(None);
    });
    if let Err(error) = thread {
        log::warn!("no pictures in this call: {error}");
    }
    tx
}

// ---- my camera ----------------------------------------------------------------------------

/// What the engine sends. Without a camera nothing ever arrives, which is a call that only watches.
pub struct Feed(pub Receiver<TimedVideoFrame>);

impl VideoSource for Feed {
    /// Never fed: the engine takes the stamped pictures below.
    fn frames(&self) -> Receiver<Vec<u8>> {
        async_channel::bounded(1).1
    }
    fn timed_frames(&self) -> Option<Receiver<TimedVideoFrame>> {
        Some(self.0.clone())
    }
}

/// My camera, on until this is dropped.
pub struct Camera {
    open: Arc<AtomicBool>,
    key: Arc<AtomicBool>,
}

impl Camera {
    /// Turns the camera on: the one of this name, or the first there is. Takes a second or two.
    /// Another one that is chosen during the call takes over.
    pub fn open(mut wanted: Option<String>) -> Result<(Self, Feed)> {
        let this = Self { open: Arc::new(AtomicBool::new(true)), key: Arc::new(AtomicBool::new(true)) };
        let (open, key) = (this.open.clone(), this.key.clone());
        let (tx, rx) = async_channel::bounded(4);
        let (tell, told) = mpsc::channel();
        std::thread::Builder::new().name("call-camera".into()).spawn(move || {
            let mut shooter = match Shooter::open(wanted.as_deref()) {
                Ok(shooter) => {
                    let _ = tell.send(Ok(()));
                    Some(shooter)
                }
                Err(error) => {
                    let _ = tell.send(Err(error));
                    None
                }
            };
            while let Some(mut running) = shooter.take() {
                if let Err(error) = running.run(wanted.as_deref(), &open, &key, &tx) {
                    log::warn!("the camera stopped: {error:#}");
                    break;
                }
                if !open.load(Ordering::Relaxed) {
                    break;
                }
                // Two may share what is behind them, so the one goes before the other starts.
                drop(running);
                let before = std::mem::replace(&mut wanted, super::preferences().camera);
                key.store(true, Ordering::Relaxed);
                shooter = Shooter::open(wanted.as_deref())
                    .inspect_err(|e| log::warn!("the other camera did not start: {e:#}"))
                    .or_else(|_| Shooter::open(before.as_deref()))
                    .ok();
            }
            super::show_mine(None);
        })?;
        told.recv().context("the camera did not start")??;
        Ok((this, Feed(rx)))
    }

    /// The other side cannot show my picture until it gets a whole one.
    pub fn whole_picture(&self) {
        self.key.store(true, Ordering::Relaxed);
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        self.open.store(false, Ordering::Relaxed);
    }
}

fn sources() -> Result<Vec<(String, IMFActivate)>> {
    start()?;
    // SAFETY: the list and every name are freed after they are copied; the list owns one reference each.
    unsafe {
        let mut attributes = None;
        MFCreateAttributes(&mut attributes, 1)?;
        let attributes = attributes.context("no attributes")?;
        attributes.SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID)?;
        let (mut list, mut count) = (std::ptr::null_mut(), 0);
        MFEnumDeviceSources(&attributes, &mut list, &mut count)?;
        let found = (0..count as usize)
            .filter_map(|i| {
                let source = (*list.add(i)).take()?;
                let (mut name, mut len) = (PWSTR::null(), 0);
                source.GetAllocatedString(&MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, &mut name, &mut len).ok()?;
                let text = name.to_string().unwrap_or_default();
                CoTaskMemFree(Some(name.0.cast()));
                Some((text, source))
            })
            .collect();
        CoTaskMemFree(Some(list.cast()));
        Ok(found)
    }
}

pub fn cameras() -> Vec<String> {
    sources().inspect_err(|e| log::debug!("cameras could not be listed: {e:#}")).unwrap_or_default().into_iter().map(|s| s.0).collect()
}

struct Shooter {
    source: IMFMediaSource,
    reader: IMFSourceReader,
    width: usize,
    height: usize,
    stride: usize,
    encoder: Encoder,
}

impl Shooter {
    fn open(wanted: Option<&str>) -> Result<Self> {
        let mut all = sources()?;
        ensure!(!all.is_empty(), "No camera was found. Connect one and try again.");
        let i = wanted.and_then(|w| all.iter().position(|s| s.0 == w)).unwrap_or(0);
        let (_, chosen) = all.swap_remove(i);
        const REFUSED: &str = "The camera could not be opened. Close other apps that use it, and check that Windows lets apps use it under Settings, Privacy, Camera.";
        // SAFETY: every pointer is a live local.
        unsafe {
            let source: IMFMediaSource = chosen.ActivateObject().context(REFUSED)?;
            let mut attributes = None;
            MFCreateAttributes(&mut attributes, 1)?;
            let attributes = attributes.context("no attributes")?;
            attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
            let reader = MFCreateSourceReaderFromMediaSource(&source, &attributes).context(REFUSED)?;
            let (native, w, h) = Self::choose(&reader).context(REFUSED)?;
            reader.SetCurrentMediaType(CAMERA, None, &native).context(REFUSED)?;
            let (w, h) = bounded(w, h, LARGEST);
            let layout = media_type(&MFVideoFormat_NV12)?;
            layout.SetUINT64(&MF_MT_FRAME_SIZE, pair(w, h))?;
            reader.SetCurrentMediaType(CAMERA, None, &layout).context(REFUSED)?;
            let kept = reader.GetCurrentMediaType(CAMERA)?;
            let size = kept.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let (width, height) = ((size >> 32) as u32, size as u32);
            let stride = kept.GetUINT32(&MF_MT_DEFAULT_STRIDE).map_or(width as usize, |s| (s as i32).unsigned_abs() as usize);
            let encoder = Encoder::new(width & !1, height & !1)?;
            Ok(Self { source, reader, width: width as usize, height: height as usize, stride, encoder })
        }
    }

    /// The smallest picture that is large enough, at a rate that is fast enough.
    fn choose(reader: &IMFSourceReader) -> Result<(IMFMediaType, u32, u32)> {
        let mut best: Option<(u64, IMFMediaType, u32, u32)> = None;
        for i in 0.. {
            // SAFETY: plain calls; the list ends with an error.
            unsafe {
                let Ok(t) = reader.GetNativeMediaType(CAMERA, i) else { break };
                let (Ok(size), Ok(rate)) = (t.GetUINT64(&MF_MT_FRAME_SIZE), t.GetUINT64(&MF_MT_FRAME_RATE)) else { continue };
                let (w, h) = ((size >> 32) as u32, size as u32);
                let fps = (rate >> 32) as u32 / (rate as u32).max(1);
                let cost = cost(w, h, fps);
                if best.as_ref().is_none_or(|b| cost < b.0) {
                    best = Some((cost, t, w, h));
                }
            }
        }
        best.map(|b| (b.1, b.2, b.3)).context("the camera offers no picture")
    }

    /// Films until the camera is turned off or another one than `wanted` is chosen.
    fn run(&mut self, wanted: Option<&str>, open: &AtomicBool, key: &AtomicBool, tx: &Sender<TimedVideoFrame>) -> Result<()> {
        let gap = Duration::from_secs(1) / FPS;
        let mut due = Instant::now();
        while open.load(Ordering::Relaxed) && super::PREFERENCES.read().camera.as_deref() == wanted {
            let (mut flags, mut sample) = (0, None);
            // SAFETY: the out pointers live across the call.
            unsafe { self.reader.ReadSample(CAMERA, 0, None, Some(&mut flags), None, Some(&mut sample))? };
            if flags & (MF_SOURCE_READERF_ERROR.0 | MF_SOURCE_READERF_ENDOFSTREAM.0) as u32 != 0 {
                bail!("the camera is gone");
            }
            let Some(sample) = sample else { continue };
            // Cameras run at 25 or 30 pictures a second; a call takes the ones that are due.
            let now = Instant::now();
            if now + gap / 4 < due {
                continue;
            }
            due = (due + gap).max(now);
            let at = stamp();
            let picture = read(&sample, |data| Nv12::cut(data, self.stride, self.height, self.width, self.height))?;
            let picture = picture.context("the camera has an unexpected layout")?;
            if open.load(Ordering::Relaxed) {
                super::show_mine(Some(picture.picture(0, true)));
            }
            for data in self.encoder.encode(&picture, key.swap(false, Ordering::Relaxed))? {
                let unit = TimedVideoFrame::builder().data(data).timestamp(at).build();
                if tx.try_send(unit).is_err() {
                    // Whatever follows a hole cannot be decoded, so start over with a whole picture.
                    key.store(true, Ordering::Relaxed);
                }
            }
        }
        Ok(())
    }
}

impl Drop for Shooter {
    fn drop(&mut self) {
        // SAFETY: a plain call; the light of the camera goes out with it.
        if let Err(error) = unsafe { self.source.Shutdown() }
            && error.code() != E_NOTIMPL
        {
            log::debug!("the camera did not close: {error}");
        }
    }
}

/// How far a camera's mode is from what a call needs; less is better.
fn cost(w: u32, h: u32, fps: u32) -> u64 {
    let small = if w.max(h) < 640 { 1 << 40 } else { 0 };
    let slow = if fps < FPS { 1 << 41 } else { 0 };
    let area = w as u64 * h as u64;
    small + slow + area.abs_diff(960 * 540) * 4 + fps as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A bright square on a dark ground with a colour of its own, moving with `t`.
    fn scene(width: usize, height: usize, t: usize) -> Nv12 {
        let mut data = vec![40; width * height];
        for y in 40..120 {
            for x in 40 + t * 4..120 + t * 4 {
                data[y * width + x] = 200;
            }
        }
        data.extend([90, 160].repeat(width * height / 4));
        Nv12 { width, height, data }
    }

    #[test]
    fn a_picture_survives_the_round_trip() {
        // 360 is no multiple of 16, so the decoder has rows to hide.
        let (w, h) = (640, 360);
        let mut encoder = Encoder::new(w as u32, h as u32).unwrap();
        let mut decoder = Decoder::new().unwrap();
        let (mut seen, mut keys) = (vec![], 0);
        for t in 0..20 {
            for unit in encoder.encode(&scene(w, h, t), t == 0 || t == 10).unwrap() {
                assert!(unit.starts_with(&[0, 0, 0, 1]) || unit.starts_with(&[0, 0, 1]));
                if contains(&unit, 5) {
                    assert!(contains(&unit, 7) && contains(&unit, 8), "a key frame brings its header");
                    keys += 1;
                }
                if let Some(picture) = decoder.decode(&unit).unwrap() {
                    seen.push((t, picture));
                }
            }
        }
        assert_eq!(keys, 2, "one at the start and one when asked");
        assert!(seen.len() >= 18, "low latency: {} of 20 came out", seen.len());
        let (t, last) = seen.last().unwrap();
        assert_eq!((last.width, last.height, last.data.len()), (w, h, w * h * 3 / 2));
        let want = scene(w, h, *t);
        let off: u64 = last.data.iter().zip(&want.data).map(|(a, b)| a.abs_diff(*b) as u64).sum();
        let off = off as f64 / want.data.len() as f64;
        assert!(off < 3., "mean difference {off}");
    }

    #[test]
    fn rubbish_is_an_error_or_nothing_and_never_a_picture() {
        let mut decoder = Decoder::new().unwrap();
        assert!(decoder.decode(&[0, 0, 0, 1, 0x65, 1, 2, 3]).ok().flatten().is_none());
    }

    #[test]
    fn colours_and_turns() {
        // Two by two: the brightness counts up, no colour.
        let grey = Nv12 { width: 2, height: 2, data: vec![16, 82, 148, 235, 128, 128] };
        let row = |f: &Frame| f.bgra.chunks(4).map(|p| p[0]).collect::<Vec<_>>();
        assert_eq!(row(&grey.picture(0, false)), [0, 77, 154, 255]);
        assert_eq!(row(&grey.picture(1, false)), [154, 0, 255, 77]);
        assert_eq!(row(&grey.picture(2, false)), [255, 154, 77, 0]);
        assert_eq!(row(&grey.picture(3, false)), [77, 255, 0, 154]);
        assert_eq!(row(&grey.picture(0, true)), [77, 0, 255, 154]);
        let red = Nv12 { width: 2, height: 2, data: vec![81, 81, 81, 81, 90, 240] };
        let p = red.picture(0, false).bgra;
        assert!(p[0] < 5 && p[1] < 5 && p[2] > 250 && p[3] == 255, "{:?}", &p[..4]);
        assert_eq!([0, 1, 2, 3].map(turns), [0, 3, 2, 1]);
    }

    #[test]
    fn padding_is_cut_away() {
        let data = [1, 2, 0, 3, 4, 0, 0, 0, 0, 5, 6, 0];
        let p = Nv12::cut(&data, 3, 3, 2, 2).unwrap();
        assert_eq!(p.data, [1, 2, 3, 4, 5, 6]);
        assert!(Nv12::cut(&data[..9], 3, 3, 2, 2).is_none());
    }

    #[test]
    fn a_camera_mode_fits_a_call() {
        let modes = [(1920, 1080, 30), (1280, 720, 30), (640, 480, 30), (320, 240, 30), (960, 540, 5), (640, 360, 30)];
        let best = modes.iter().min_by_key(|m| cost(m.0, m.1, m.2)).unwrap();
        assert_eq!(*best, (640, 480, 30));
        assert!(cost(1920, 1080, 30) < cost(960, 540, 5) && cost(960, 540, 5) > cost(320, 240, 30));
    }

    /// Needs a camera: `cargo test -- --ignored a_real_camera --nocapture`.
    #[test]
    #[ignore]
    fn a_real_camera_delivers() {
        println!("{:?}", cameras());
        let (camera, feed) = Camera::open(None).unwrap();
        let since = Instant::now();
        let units: Vec<_> = (0..45).map(|_| feed.0.recv_blocking().unwrap()).collect();
        let bytes: usize = units.iter().map(|u| u.data.len()).sum();
        println!("45 pictures and {bytes} bytes in {:?}", since.elapsed());
        assert!(contains(&units[0].data, 7) && super::super::mine().is_some());
        drop(camera);
    }
}
