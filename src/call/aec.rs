//! The echo canceller Windows brings along, the Voice Capture DSP. It opens the microphone itself, listens
//! to what the loudspeaker plays, and hands over 16 kHz speech with that taken out.

use std::cell::{Cell, UnsafeCell};
use std::ffi::c_void;
use std::mem::ManuallyDrop;

use anyhow::{Context as _, Result};
use windows::Win32::Foundation::{E_NOINTERFACE, E_POINTER, PROPERTYKEY, S_OK};
use windows::Win32::Media::Audio::{IMMDeviceEnumerator, MMDeviceEnumerator, WAVE_FORMAT_PCM, WAVEFORMATEX};
use windows::Win32::Media::Audio::{DEVICE_STATE_ACTIVE, EDataFlow, eCapture, eRender};
use windows::Win32::Media::DxMediaObjects::*;
use windows::Win32::Media::MediaFoundation::CWMAudioAEC;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{CLSCTX_ALL, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::core::{BOOL, GUID, HRESULT, IUnknown, IUnknown_Vtbl, Interface};

use super::RATE;

const SETTINGS: GUID = GUID::from_u128(0x6f52c567_0360_4bd2_9617_ccbf1421c939);
const SYSTEM_MODE: u32 = 2;
const SOURCE_MODE: u32 = 3;
const DEVICE_INDEXES: u32 = 4;
const FEATURE_MODE: u32 = 5;
const GAIN_CONTROL: u32 = 9;
/// One microphone, with the echo taken out.
const SINGLE_CHANNEL_AEC: i32 = 0;

const AUDIO: GUID = GUID::from_u128(0x73647561_0000_0010_8000_00aa00389b71);
const PCM: GUID = GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);
const WAVE_FORMAT: GUID = GUID::from_u128(0x05589f81_c356_11ce_bf01_00aa0055595a);

/// A tenth of a second of 16-bit samples.
const ROOM: usize = RATE as usize / 10 * 2;

pub struct Canceller {
    dsp: IMediaObject,
    buffer: Box<Buffer>,
}

impl Canceller {
    /// `microphone` and `speaker` are the ids Windows gives its devices, `None` for the usual one.
    /// The canceller belongs to the thread that opens it.
    pub fn open(microphone: Option<&str>, speaker: Option<&str>) -> Result<Self> {
        let dsp = Self::prepare(microphone, speaker)?;
        // SAFETY: a plain call on a live interface.
        unsafe { dsp.AllocateStreamingResources()? };
        Ok(Self { dsp, buffer: Buffer::new() })
    }

    /// Everything up to the moment where the microphone is opened.
    fn prepare(microphone: Option<&str>, speaker: Option<&str>) -> Result<IMediaObject> {
        // SAFETY: every pointer is a live local, the format block is freed after the DSP has copied it.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let dsp: IMediaObject = CoCreateInstance(&CWMAudioAEC, None, CLSCTX_INPROC_SERVER)?;
            let store: IPropertyStore = dsp.cast()?;
            let set = |pid: u32, value: PROPVARIANT| store.SetValue(&PROPERTYKEY { fmtid: SETTINGS, pid }, &value);
            set(SYSTEM_MODE, SINGLE_CHANNEL_AEC.into())?;
            set(SOURCE_MODE, true.into())?;
            if microphone.is_some() || speaker.is_some() {
                let index = |id: Option<&str>, flow| id.map_or(Ok(-1), |id| index_of(id, flow));
                let (render, capture) = (index(speaker, eRender)?, index(microphone, eCapture)?);
                set(DEVICE_INDEXES, ((render << 16) | (capture & 0xffff)).into())?;
            }
            set(FEATURE_MODE, true.into())?;
            set(GAIN_CONTROL, true.into())?;

            let format = WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_PCM as u16,
                nChannels: 1,
                nSamplesPerSec: RATE,
                nAvgBytesPerSec: RATE * 2,
                nBlockAlign: 2,
                wBitsPerSample: 16,
                cbSize: 0,
            };
            let mut kind = DMO_MEDIA_TYPE::default();
            MoInitMediaType(&mut kind, size_of::<WAVEFORMATEX>() as u32)?;
            (kind.majortype, kind.subtype, kind.formattype) = (AUDIO, PCM, WAVE_FORMAT);
            (kind.bFixedSizeSamples, kind.lSampleSize) = (BOOL(1), 2);
            kind.pbFormat.cast::<WAVEFORMATEX>().write_unaligned(format);
            let set = dsp.SetOutputType(0, Some(&kind), 0);
            let _ = MoFreeMediaType(&mut kind);
            set?;
            Ok(dsp)
        }
    }

    /// Adds what has been heard since the last call. Never waits; ask about every 10 ms.
    pub fn read(&mut self, out: &mut Vec<f32>) -> Result<()> {
        loop {
            self.buffer.length.set(0);
            let mut slot = [DMO_OUTPUT_DATA_BUFFER {
                pBuffer: self.buffer.lend(),
                dwStatus: 0,
                rtTimestamp: 0,
                rtTimelength: 0,
            }];
            let mut status = 0;
            // SAFETY: the DSP gives the buffer back before the call returns, and the buffer lives in `self`.
            unsafe { self.dsp.ProcessOutput(0, &mut slot, &mut status)? };
            out.extend(self.buffer.samples());
            if slot[0].dwStatus & DMO_OUTPUT_DATA_BUFFERF_INCOMPLETE.0 as u32 == 0 {
                return Ok(());
            }
        }
    }
}

impl Drop for Canceller {
    fn drop(&mut self) {
        // SAFETY: a plain call on a live interface; nothing is left to do when it fails.
        let _ = unsafe { self.dsp.FreeStreamingResources() };
    }
}

/// The DSP wants a device's place in Windows' own list.
fn index_of(id: &str, flow: EDataFlow) -> Result<i32> {
    // SAFETY: the id is copied before its memory is given back.
    unsafe {
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let list = all.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)?;
        for i in 0..list.GetCount()? {
            let name = list.Item(i)?.GetId()?;
            let same = name.to_string().is_ok_and(|n| n == id);
            windows::Win32::System::Com::CoTaskMemFree(Some(name.0.cast()));
            if same {
                return Ok(i as i32);
            }
        }
    }
    None.context("the device is gone")
}

/// The smallest `IMediaBuffer` there can be. It lives in the canceller and is only ever lent, so it
/// does not count its references.
#[repr(C)]
struct Buffer {
    table: *const IMediaBuffer_Vtbl,
    length: Cell<u32>,
    data: UnsafeCell<[u8; ROOM]>,
}

impl Buffer {
    fn new() -> Box<Self> {
        Box::new(Self { table: &TABLE, length: Cell::new(0), data: UnsafeCell::new([0; ROOM]) })
    }

    fn lend(&self) -> ManuallyDrop<Option<IMediaBuffer>> {
        let this = self as *const Self as *mut c_void;
        // SAFETY: the first field is the function table COM looks for, and `ManuallyDrop` never releases it.
        ManuallyDrop::new(Some(unsafe { IMediaBuffer::from_raw(this) }))
    }

    fn samples(&self) -> impl Iterator<Item = f32> {
        // SAFETY: nobody writes while no call into the DSP is running.
        let data = unsafe { &*self.data.get() };
        let used = (self.length.get() as usize).min(ROOM);
        data[..used].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.)
    }
}

static TABLE: IMediaBuffer_Vtbl = IMediaBuffer_Vtbl {
    base__: IUnknown_Vtbl { QueryInterface: query, AddRef: count, Release: count },
    SetLength: set_length,
    GetMaxLength: max_length,
    GetBufferAndLength: buffer_and_length,
};

// SAFETY, for all of these: COM calls them with the pointer from `lend`, which is a live `Buffer`.
unsafe extern "system" fn query(this: *mut c_void, id: *const GUID, out: *mut *mut c_void) -> HRESULT {
    unsafe {
        let known = *id == IMediaBuffer::IID || *id == IUnknown::IID;
        *out = if known { this } else { std::ptr::null_mut() };
        if known { S_OK } else { E_NOINTERFACE }
    }
}
unsafe extern "system" fn count(_: *mut c_void) -> u32 {
    1
}
unsafe extern "system" fn set_length(this: *mut c_void, length: u32) -> HRESULT {
    unsafe { (*this.cast::<Buffer>()).length.set(length) };
    S_OK
}
unsafe extern "system" fn max_length(_: *mut c_void, most: *mut u32) -> HRESULT {
    unsafe { *most = ROOM as u32 };
    S_OK
}
unsafe extern "system" fn buffer_and_length(this: *mut c_void, data: *mut *mut u8, length: *mut u32) -> HRESULT {
    unsafe {
        let this = &*this.cast::<Buffer>();
        if data.is_null() && length.is_null() {
            return E_POINTER;
        }
        if !data.is_null() {
            *data = this.data.get().cast();
        }
        if !length.is_null() {
            *length = this.length.get();
        }
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_buffer_keeps_the_rules_of_com() {
        let buffer = Buffer::new();
        let lent = buffer.lend();
        let com = lent.as_ref().unwrap();
        // SAFETY: plain calls on a buffer that outlives them.
        unsafe {
            assert_eq!(com.GetMaxLength().unwrap() as usize, ROOM);
            let (mut data, mut length) = (std::ptr::null_mut(), 9);
            com.GetBufferAndLength(Some(&mut data), Some(&mut length)).unwrap();
            assert_eq!(length, 0);
            data.copy_from_nonoverlapping([0, 0x40, 0, 0xc0].as_ptr(), 4);
            com.SetLength(4).unwrap();
            assert!(com.cast::<IUnknown>().is_ok());
            assert!(com.cast::<IPropertyStore>().is_err());
        }
        assert_eq!(buffer.samples().collect::<Vec<_>>(), [0.5, -0.5]);
    }

    /// Sets the canceller up without opening the microphone. Needs a Windows that has it.
    #[test]
    #[ignore]
    fn windows_has_a_canceller_that_takes_our_settings() {
        Canceller::prepare(None, None).unwrap();
        for (flow, input) in [(eRender, false), (eCapture, true)] {
            use cpal::traits::{DeviceTrait, HostTrait};
            let host = cpal::default_host();
            for device in host.devices().unwrap().filter(|d| if input { d.supports_input() } else { d.supports_output() }) {
                let id = device.id().unwrap();
                println!("{input} {} is number {}", device.description().unwrap().name(), index_of(id.id(), flow).unwrap());
            }
        }
    }
}
