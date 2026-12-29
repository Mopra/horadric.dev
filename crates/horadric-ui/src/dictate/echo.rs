//! Echo cancelling for the Hireling's open microphone, so it can be cut
//! off by voice through speakers too (decided 2026-12-20: "currently I
//! can't interrupt it or anything").
//!
//! Through speakers the microphone hears the Hireling's own voice, and
//! without this the ear is deaf while it speaks. Windows can take the
//! output back out of what the microphone hears, two ways, both Windows'
//! own and no crate:
//!
//! - A capture stream of the communications category
//!   ([`Route::Communications`]), whose processing the driver or Windows'
//!   own Voice Clarity runs. Whether that holds echo cancelling depends on
//!   the driver, so it is asked ([`IAudioEffectsManager`]) and the stream is
//!   used only when it says so.
//! - Else the Voice Capture DSP ([`Route::Dsp`], `CLSID_CWMAudioAEC`), which
//!   records the microphone itself with the default output as its echo
//!   reference, on any driver.
//!
//! Either runs beside the plain stream, never instead of it: recognition
//! in a quiet room keeps the plain sound it was tuned on, and the
//! cancelled sound is heard only while the PC sounds through speakers,
//! the voice or anything else (see `open::Through`). Open the whole time
//! the ear is, since the canceller learns the room as the voice plays and
//! would start deaf to it at each sentence if it were opened for it.
//!
//! `HORADRIC_HIRELING_AEC=0` turns it off, read once, for a machine where
//! it does harm.

use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

use windows::core::{Interface, GUID};
use windows::Win32::Media::Audio::{
    AudioCategory_Communications, AudioClientProperties, IAudioCaptureClient, IAudioClient,
    IAudioClient2, IAudioEffectsManager, IAudioSessionControl, IAudioSessionControl2, IMMDevice,
    IMMDeviceEnumerator, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AUDCLNT_STREAMOPTIONS_NONE, AUDIO_EFFECT,
    AUDIO_EFFECT_STATE_ON, WAVEFORMATEX,
};
use windows::Win32::System::Com::{CoTaskMemFree, CLSCTX_ALL};

use super::RATE;

/// `AUDIO_EFFECT_TYPE_ACOUSTIC_ECHO_CANCELLATION`, written out rather than
/// compiling in all of kernel streaming's bindings for one id.
const AEC: GUID = GUID::from_u128(0x6f64adbe_8211_11e2_8c70_2c27d7f001fa);

/// Whether echo cancelling is to be tried at all.
/// The output device the canceller takes out the sound of, when it is not
/// Windows' default: the DSP is pointed at the speakers that sound
/// ([`dsp::Dsp::open`]). None for the default output.
static REFERENCED: Mutex<Option<String>> = Mutex::new(None);

/// What [`REFERENCED`] holds.
pub(super) fn referenced() -> Option<String> {
    REFERENCED.lock().ok().and_then(|r| r.clone())
}

fn set_referenced(id: Option<String>) {
    if let Ok(mut r) = REFERENCED.lock() {
        *r = id;
    }
}

pub(super) fn wanted() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("HORADRIC_HIRELING_AEC").map_or(true, |v| v.trim() != "0"))
}

/// Which of Windows' cancellers this is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Route {
    Communications,
    Dsp,
}

impl Route {
    /// The word for it in the trace.
    pub(super) fn word(self) -> &'static str {
        match self {
            Route::Communications => "communications stream",
            Route::Dsp => "voice capture dsp",
        }
    }
}

enum Source {
    Stream {
        client: IAudioClient,
        capture: IAudioCaptureClient,
    },
    Dsp(dsp::Dsp),
}

/// The microphone with the PC's output taken back out of it, at [`RATE`],
/// mono, started.
pub(super) struct Cancelled {
    source: Source,
    pub(super) route: Route,
}

impl Cancelled {
    /// Opens it on `mic`: the communications stream if its echo
    /// cancelling is on, else the DSP. Why neither, if neither.
    ///
    /// # Safety
    /// COM is set up on this thread.
    pub(super) unsafe fn open(
        mic: &IMMDevice,
        devices: &IMMDeviceEnumerator,
    ) -> Result<Self, String> {
        let why_stream = match communications(mic) {
            Ok((client, capture)) => {
                // Windows' own canceller listens to the default output.
                set_referenced(None);
                return Ok(Cancelled {
                    source: Source::Stream { client, capture },
                    route: Route::Communications,
                });
            }
            Err(e) => e,
        };
        match dsp::Dsp::open(mic, devices) {
            Ok(d) => Ok(Cancelled {
                source: Source::Dsp(d),
                route: Route::Dsp,
            }),
            Err(why_dsp) => Err(format!("{why_stream}; the dsp: {why_dsp}")),
        }
    }

    /// Everything waiting, appended to `chunk`.
    ///
    /// # Safety
    /// On the thread that opened it.
    pub(super) unsafe fn read(&mut self, chunk: &mut Vec<f32>) -> Result<(), String> {
        match &mut self.source {
            Source::Stream { capture, .. } => {
                super::drain(capture, chunk).map_err(|e| format!("reading failed: {e}"))
            }
            Source::Dsp(d) => d.read(chunk),
        }
    }
}

impl Drop for Cancelled {
    fn drop(&mut self) {
        if let Source::Stream { client, .. } = &self.source {
            // SAFETY: a live COM pointer, dropped on the thread that made it.
            let _ = unsafe { client.Stop() };
        }
    }
}

/// A communications stream on `mic` at [`RATE`], mono floats, started,
/// if Windows says echo cancelling runs on it.
unsafe fn communications(mic: &IMMDevice) -> Result<(IAudioClient, IAudioCaptureClient), String> {
    let client: IAudioClient2 = mic
        .Activate(CLSCTX_ALL, None)
        .map_err(|e| format!("no audio client: {e}"))?;
    let props = AudioClientProperties {
        cbSize: size_of::<AudioClientProperties>() as u32,
        bIsOffload: false.into(),
        eCategory: AudioCategory_Communications,
        Options: AUDCLNT_STREAMOPTIONS_NONE,
    };
    client
        .SetClientProperties(&props)
        .map_err(|e| format!("no communications category: {e}"))?;
    let format = mono_float();
    client
        .Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            10_000_000,
            0,
            &format,
            None,
        )
        .map_err(|e| format!("communications stream refused: {e}"))?;
    if !echo_cancelled(&client)? {
        return Err("the communications stream has no echo cancelling".into());
    }
    // A communications stream ducks every other sound by default, which
    // would turn the human's music down the whole time the orb is up.
    if let Ok(session) = client.GetService::<IAudioSessionControl>() {
        if let Ok(s2) = session.cast::<IAudioSessionControl2>() {
            let _ = s2.SetDuckingPreference(true);
        }
    }
    let capture: IAudioCaptureClient = client
        .GetService()
        .map_err(|e| format!("no capture client: {e}"))?;
    client
        .Start()
        .map_err(|e| format!("would not start: {e}"))?;
    Ok((client.cast().map_err(|e| e.to_string())?, capture))
}

/// Whether the stream of `client` runs echo cancelling, turned on if it
/// is there and off and may be. Windows before 11 has no way to ask: no.
unsafe fn echo_cancelled(client: &IAudioClient2) -> Result<bool, String> {
    let effects: IAudioEffectsManager = client
        .GetService()
        .map_err(|e| format!("Windows does not say what the stream's effects are: {e}"))?;
    let mut list: *mut AUDIO_EFFECT = std::ptr::null_mut();
    let mut n = 0u32;
    effects
        .GetAudioEffects(&mut list, &mut n)
        .map_err(|e| format!("the stream's effects could not be read: {e}"))?;
    let found = (!list.is_null())
        .then(|| std::slice::from_raw_parts(list, n as usize))
        .and_then(|all| all.iter().find(|e| e.id == AEC).copied());
    if !list.is_null() {
        CoTaskMemFree(Some(list as *const c_void));
    }
    match found {
        None => Ok(false),
        Some(e) if e.state == AUDIO_EFFECT_STATE_ON => Ok(true),
        Some(e) if e.canSetState.as_bool() => Ok(effects
            .SetAudioEffectState(AEC, AUDIO_EFFECT_STATE_ON)
            .is_ok()),
        Some(_) => Ok(false),
    }
}

/// What both routes give: [`RATE`], mono, 32 bit floats.
fn mono_float() -> WAVEFORMATEX {
    WAVEFORMATEX {
        // WAVE_FORMAT_IEEE_FLOAT.
        wFormatTag: 3,
        nChannels: 1,
        nSamplesPerSec: RATE,
        nAvgBytesPerSec: RATE * 4,
        nBlockAlign: 4,
        wBitsPerSample: 32,
        cbSize: 0,
    }
}

/// The Voice Capture DSP in source mode: it opens the microphone and the
/// output itself and hands back the microphone with the output taken out.
mod dsp {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::{Duration, Instant};

    use windows::core::{Interface, GUID, HRESULT};
    use windows::Win32::Foundation::{E_INVALIDARG, E_NOINTERFACE, E_POINTER, PROPERTYKEY, S_OK};
    use windows::Win32::Media::Audio::{
        eCapture, eConsole, eRender, EDataFlow, IMMDevice, IMMDeviceEnumerator,
        DEVICE_STATE_ACTIVE, WAVEFORMATEX,
    };
    use windows::Win32::Media::DxMediaObjects::{
        IMediaBuffer, IMediaObject, MoFreeMediaType, MoInitMediaType, DMO_MEDIA_TYPE,
        DMO_OUTPUT_DATA_BUFFER, DMO_OUTPUT_DATA_BUFFERF_INCOMPLETE,
    };
    use windows::Win32::Media::MediaFoundation::{
        CWMAudioAEC, FORMAT_WaveFormatEx, MEDIATYPE_Audio, MEDIASUBTYPE_IEEE_FLOAT,
        MEDIASUBTYPE_PCM, SINGLE_CHANNEL_AEC,
    };
    use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;

    use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
    use windows::Win32::System::Com::CLSCTX_ALL;

    use super::super::output::{kind, Kind};
    use super::super::{device_id, RATE};
    use horadric_core::hireling_said::LOUD;

    /// `MFPKEY_WMAAECMA_*` from wmcodecdsp.h, which the `windows` crate
    /// does not carry: the one property set, told apart by number.
    const fn key(n: u32) -> PROPERTYKEY {
        PROPERTYKEY {
            fmtid: GUID::from_u128(0x6f52c567_0360_4bd2_9617_ccbf1421c939),
            // PID_FIRST_USABLE is 2.
            pid: 2 + n,
        }
    }
    const SYSTEM_MODE: PROPERTYKEY = key(0);
    const SOURCE_MODE: PROPERTYKEY = key(1);
    const DEVICE_INDEXES: PROPERTYKEY = key(2);

    /// `WMAAECMA_E_NO_ACTIVE_RENDER_STREAM`: nothing plays, so there is no
    /// echo to take out. Only the cancelled sound under the voice is used,
    /// when something does play.
    const NO_RENDER: HRESULT = HRESULT(0x87CC000Au32 as i32);

    /// A tenth of a second of output at a time, far more than the 20 ms
    /// read each turn.
    const BUFFER_BYTES: usize = RATE as usize / 10 * 4;

    /// How often the default output is looked up again. The DSP takes out
    /// the sound of the one output it was opened on: when the sound moves
    /// to another, it hears no echo to take out and hands over nothing.
    const RECHECK: Duration = Duration::from_secs(2);

    pub(super) struct Dsp {
        dmo: IMediaObject,
        buffer: IMediaBuffer,
        /// Samples are 16 bit, the DSP having refused floats.
        pcm16: bool,
        /// What it was opened on, to open it again when the output moves.
        mic: IMMDevice,
        devices: IMMDeviceEnumerator,
        output: String,
        checked: Instant,
    }

    impl Dsp {
        /// # Safety
        /// COM is set up on this thread.
        pub(super) unsafe fn open(
            mic: &IMMDevice,
            devices: &IMMDeviceEnumerator,
        ) -> Result<Self, String> {
            let default = devices
                .GetDefaultAudioEndpoint(eRender, eConsole)
                .map_err(|e| format!("no output: {e}"))?;
            let default = device_id(&default).unwrap_or_default();
            let target = sounding(devices, &default);
            // Pointed at other speakers it may be refused: the default, as
            // it always was, is tried then.
            let opened = match target != default {
                true => Dsp::open_on(mic, devices, &target)
                    .or_else(|_| Dsp::open_on(mic, devices, &default)),
                false => Dsp::open_on(mic, devices, &default),
            }?;
            super::set_referenced((opened.output != default).then(|| opened.output.clone()));
            Ok(opened)
        }

        /// The DSP on `mic`, taking out the sound of the output `output`.
        unsafe fn open_on(
            mic: &IMMDevice,
            devices: &IMMDeviceEnumerator,
            output: &str,
        ) -> Result<Self, String> {
            let capture = index(devices, eCapture, &device_id(mic).unwrap_or_default())
                .ok_or("the microphone is not in Windows' list")?;
            let output = output.to_string();
            let render =
                index(devices, eRender, &output).ok_or("the output is not in Windows' list")?;
            let dmo: IMediaObject = CoCreateInstance(&CWMAudioAEC, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("not on this Windows: {e}"))?;
            let props: IPropertyStore = dmo.cast().map_err(|e| e.to_string())?;
            let set = |k: &PROPERTYKEY, v: PROPVARIANT| {
                props
                    .SetValue(k, &v)
                    .map_err(|e| format!("setting refused: {e}"))
            };
            set(&SYSTEM_MODE, PROPVARIANT::from(SINGLE_CHANNEL_AEC.0))?;
            set(&SOURCE_MODE, PROPVARIANT::from(true))?;
            set(
                &DEVICE_INDEXES,
                PROPVARIANT::from(((render << 16) | capture) as i32),
            )?;
            let pcm16 = match output_type(&dmo, false) {
                Ok(()) => false,
                Err(_) => {
                    output_type(&dmo, true).map_err(|e| format!("no 16 kHz mono output: {e}"))?;
                    true
                }
            };
            dmo.AllocateStreamingResources()
                .map_err(|e| format!("would not start: {e}"))?;
            Ok(Dsp {
                dmo,
                buffer: Buffer::made(BUFFER_BYTES),
                pcm16,
                mic: mic.clone(),
                devices: devices.clone(),
                output,
                checked: Instant::now(),
            })
        }

        /// Opens it again on the speakers that sound when that is no
        /// longer the output it listens to. Kept as it is when that fails,
        /// and tried again at the next look.
        unsafe fn follow(&mut self) {
            if self.checked.elapsed() < RECHECK {
                return;
            }
            self.checked = Instant::now();
            let Some(default) = (self.devices.GetDefaultAudioEndpoint(eRender, eConsole).ok())
                .and_then(|d| device_id(&d))
            else {
                return;
            };
            if sounding(&self.devices, &default) == self.output {
                return;
            }
            if let Ok(moved) = Dsp::open(&self.mic, &self.devices) {
                let note = match moved.output == default {
                    true => "on, voice capture dsp, moved with the output",
                    false => "on, voice capture dsp, moved to other speakers that sound",
                };
                *self = moved;
                super::super::echo_traced(note);
            }
        }

        /// # Safety
        /// On the thread that opened it.
        pub(super) unsafe fn read(&mut self, chunk: &mut Vec<f32>) -> Result<(), String> {
            self.follow();
            loop {
                self.buffer.SetLength(0).map_err(|e| e.to_string())?;
                let mut out = [DMO_OUTPUT_DATA_BUFFER {
                    pBuffer: std::mem::ManuallyDrop::new(Some(self.buffer.clone())),
                    ..Default::default()
                }];
                let mut status = 0u32;
                let done = self.dmo.ProcessOutput(0, &mut out, &mut status);
                let more = out[0].dwStatus & DMO_OUTPUT_DATA_BUFFERF_INCOMPLETE.0 as u32 != 0;
                std::mem::ManuallyDrop::drop(&mut out[0].pBuffer);
                match done {
                    Ok(()) => {}
                    Err(e) if e.code() == NO_RENDER => return Ok(()),
                    Err(e) => return Err(format!("reading failed: {e}")),
                }
                let mut data = std::ptr::null_mut();
                let mut len = 0u32;
                self.buffer
                    .GetBufferAndLength(Some(&mut data), Some(&mut len))
                    .map_err(|e| e.to_string())?;
                if !data.is_null() {
                    let bytes = std::slice::from_raw_parts(data, len as usize);
                    if self.pcm16 {
                        chunk.extend(
                            bytes
                                .as_chunks::<2>()
                                .0
                                .iter()
                                .map(|b| i16::from_le_bytes(*b) as f32 / 32768.0),
                        );
                    } else {
                        chunk.extend(
                            bytes
                                .as_chunks::<4>()
                                .0
                                .iter()
                                .map(|b| f32::from_le_bytes(*b)),
                        );
                    }
                }
                if !more {
                    return Ok(());
                }
            }
        }
    }

    impl Drop for Dsp {
        fn drop(&mut self) {
            // SAFETY: a live COM pointer, dropped on the thread that made it.
            let _ = unsafe { self.dmo.FreeStreamingResources() };
        }
    }

    /// The output the DSP should take the sound out of: the default when
    /// it is speakers that sound or nothing sounds anywhere, else the
    /// loudest other speakers that sound, a stream on the monitor's
    /// speakers with a headset as the default.
    unsafe fn sounding(devices: &IMMDeviceEnumerator, default: &str) -> String {
        let peak = |d: &IMMDevice| {
            d.Activate::<IAudioMeterInformation>(CLSCTX_ALL, None)
                .and_then(|m| m.GetPeakValue())
                .unwrap_or(0.0)
        };
        let Ok(all) = devices.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) else {
            return default.to_string();
        };
        let mut speakers = Vec::new();
        for i in 0..all.GetCount().unwrap_or(0) {
            let Ok(d) = all.Item(i) else { continue };
            let Some(id) = device_id(&d) else { continue };
            if kind(&d) == Kind::Speakers {
                speakers.push((id, peak(&d)));
            }
        }
        pick_output(default, &speakers)
    }

    /// [`sounding`]'s choice from `speakers`, each with its peak.
    pub(super) fn pick_output(default: &str, speakers: &[(String, f32)]) -> String {
        let loud = |id: &str| speakers.iter().any(|(s, p)| s == id && *p >= LOUD);
        if loud(default) {
            return default.to_string();
        }
        (speakers.iter())
            .filter(|(_, p)| *p >= LOUD)
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map_or_else(|| default.to_string(), |(id, _)| id.clone())
    }

    /// Where the endpoint `id` is in Windows' list of active ones of
    /// `flow`, which is how the DSP is told its devices.
    unsafe fn index(devices: &IMMDeviceEnumerator, flow: EDataFlow, id: &str) -> Option<u32> {
        let all = devices.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE).ok()?;
        (0..all.GetCount().ok()?)
            .find(|i| all.Item(*i).ok().and_then(|d| device_id(&d)).as_deref() == Some(id))
    }

    /// Asks the DSP for [`RATE`] mono, in floats or 16 bit samples.
    unsafe fn output_type(dmo: &IMediaObject, pcm16: bool) -> windows::core::Result<()> {
        let bits = if pcm16 { 16 } else { 32 };
        let format = WAVEFORMATEX {
            // WAVE_FORMAT_PCM or WAVE_FORMAT_IEEE_FLOAT.
            wFormatTag: if pcm16 { 1 } else { 3 },
            nChannels: 1,
            nSamplesPerSec: RATE,
            nAvgBytesPerSec: RATE * bits / 8,
            nBlockAlign: (bits / 8) as u16,
            wBitsPerSample: bits as u16,
            cbSize: 0,
        };
        let mut mt = DMO_MEDIA_TYPE::default();
        MoInitMediaType(&mut mt, size_of::<WAVEFORMATEX>() as u32)?;
        mt.majortype = MEDIATYPE_Audio;
        mt.subtype = if pcm16 {
            MEDIASUBTYPE_PCM
        } else {
            MEDIASUBTYPE_IEEE_FLOAT
        };
        mt.lSampleSize = 0;
        mt.bFixedSizeSamples = true.into();
        mt.bTemporalCompression = false.into();
        mt.formattype = FORMAT_WaveFormatEx;
        std::ptr::write_unaligned(mt.pbFormat.cast::<WAVEFORMATEX>(), format);
        let set = dmo.SetOutputType(0, Some(&mt), 0);
        let _ = MoFreeMediaType(&mut mt);
        set
    }

    /// The buffer the DSP writes into: a COM object written out by hand,
    /// as `desk::window_rdp`'s sink is, since the `implement` macro would
    /// need `windows-core` as a dependency of this crate for one object.
    #[repr(C)]
    struct Buffer {
        vtable: &'static BufferVtable,
        refs: AtomicU32,
        data: Vec<u8>,
        len: u32,
    }

    #[repr(C)]
    struct BufferVtable {
        query: unsafe extern "system" fn(*mut Buffer, *const GUID, *mut *mut c_void) -> HRESULT,
        add_ref: unsafe extern "system" fn(*mut Buffer) -> u32,
        release: unsafe extern "system" fn(*mut Buffer) -> u32,
        set_length: unsafe extern "system" fn(*mut Buffer, u32) -> HRESULT,
        max_length: unsafe extern "system" fn(*mut Buffer, *mut u32) -> HRESULT,
        buffer_and_length:
            unsafe extern "system" fn(*mut Buffer, *mut *mut u8, *mut u32) -> HRESULT,
    }

    static VTABLE: BufferVtable = BufferVtable {
        query: Buffer::query,
        add_ref: Buffer::add_ref,
        release: Buffer::release,
        set_length: Buffer::set_length,
        max_length: Buffer::max_length,
        buffer_and_length: Buffer::buffer_and_length,
    };

    impl Buffer {
        fn made(bytes: usize) -> IMediaBuffer {
            let b = Box::new(Buffer {
                vtable: &VTABLE,
                refs: AtomicU32::new(1),
                data: vec![0; bytes],
                len: 0,
            });
            // SAFETY: a COM object laid out as `IMediaBuffer` with its one
            // reference handed to the wrapper, which releases it.
            unsafe { IMediaBuffer::from_raw(Box::into_raw(b).cast()) }
        }

        unsafe extern "system" fn query(
            this: *mut Buffer,
            iid: *const GUID,
            out: *mut *mut c_void,
        ) -> HRESULT {
            if iid.is_null() || out.is_null() {
                return E_POINTER;
            }
            if *iid == IMediaBuffer::IID || *iid == windows::core::IUnknown::IID {
                Buffer::add_ref(this);
                *out = this.cast();
                return S_OK;
            }
            *out = std::ptr::null_mut();
            E_NOINTERFACE
        }

        unsafe extern "system" fn add_ref(this: *mut Buffer) -> u32 {
            (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
        }

        unsafe extern "system" fn release(this: *mut Buffer) -> u32 {
            let left = (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
            if left == 0 {
                drop(Box::from_raw(this));
            }
            left
        }

        unsafe extern "system" fn set_length(this: *mut Buffer, len: u32) -> HRESULT {
            if len as usize > (*this).data.len() {
                return E_INVALIDARG;
            }
            (*this).len = len;
            S_OK
        }

        unsafe extern "system" fn max_length(this: *mut Buffer, out: *mut u32) -> HRESULT {
            if out.is_null() {
                return E_POINTER;
            }
            *out = (*this).data.len() as u32;
            S_OK
        }

        unsafe extern "system" fn buffer_and_length(
            this: *mut Buffer,
            data: *mut *mut u8,
            len: *mut u32,
        ) -> HRESULT {
            if !data.is_null() {
                *data = (*this).data.as_mut_ptr();
            }
            if !len.is_null() {
                *len = (*this).len;
            }
            S_OK
        }
    }

    #[cfg(test)]
    mod tests {
        use super::pick_output;

        #[test]
        fn the_canceller_listens_to_the_speakers_that_sound() {
            let s = |id: &str, p: f32| (id.to_string(), p);
            // Speakers as the default and sounding: as always.
            assert_eq!(pick_output("a", &[s("a", 0.3), s("b", 0.5)]), "a");
            // A headset as the default, a stream on the monitor.
            assert_eq!(pick_output("head", &[s("mon", 0.3), s("tv", 0.0)]), "mon");
            // Nothing sounds: the default.
            assert_eq!(pick_output("head", &[s("mon", 0.001)]), "head");
            assert_eq!(pick_output("a", &[]), "a");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use windows::Win32::Media::Audio::{eConsole, eRender, IAudioRenderClient, MMDeviceEnumerator};
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, COINIT_MULTITHREADED};

    use super::*;

    /// Which of the two cancellers open on this machine's default
    /// microphone, and why not. Makes no sound.
    #[test]
    #[ignore = "opens the real microphone"]
    fn echo_routes_on_this_machine() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let devices: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).unwrap();
            let mic = super::super::microphone(&devices).unwrap();
            println!(
                "communications stream: {:?}",
                communications(&mic).map(|_| "echo cancelling on")
            );
            match dsp::Dsp::open(&mic, &devices) {
                Ok(mut d) => {
                    // A second of it, to see it hands sound over, the
                    // second half with silence playing.
                    let mut got = Vec::new();
                    let mut fault = None;
                    let hush = silence(&devices);
                    for i in 0..100 {
                        std::thread::sleep(Duration::from_millis(20));
                        if i == 50 {
                            println!(
                                "voice capture dsp: {} samples with nothing playing",
                                got.len()
                            );
                            hush.start();
                        }
                        hush.feed();
                        if let Err(e) = d.read(&mut got) {
                            fault = Some(e);
                        }
                    }
                    println!("voice capture dsp: {} samples in all, {fault:?}", got.len());
                }
                Err(e) => println!("voice capture dsp: {e}"),
            }
        }
    }

    /// A stream of silence on the default output, which makes no sound
    /// but gives the canceller something playing.
    struct Silence {
        client: IAudioClient,
        feed: IAudioRenderClient,
    }

    impl Silence {
        unsafe fn start(&self) {
            self.client.Start().unwrap();
        }

        unsafe fn feed(&self) {
            let size = self.client.GetBufferSize().unwrap();
            let free = size - self.client.GetCurrentPadding().unwrap();
            if free > 0 {
                let _ = self.feed.GetBuffer(free).unwrap();
                // AUDCLNT_BUFFERFLAGS_SILENT.
                self.feed.ReleaseBuffer(free, 2).unwrap();
            }
        }
    }

    unsafe fn silence(devices: &IMMDeviceEnumerator) -> Silence {
        let out = devices.GetDefaultAudioEndpoint(eRender, eConsole).unwrap();
        let client: IAudioClient = out.Activate(CLSCTX_ALL, None).unwrap();
        client
            .Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                2_000_000,
                0,
                &mono_float(),
                None,
            )
            .unwrap();
        let feed = client.GetService().unwrap();
        Silence { client, feed }
    }

    /// Five seconds of a tone through the default output, read through
    /// the canceller and the plain stream side by side: the residual is
    /// what is left of the tone. Run it on speakers in a quiet room with
    /// `cargo test -p horadric-ui echo_residual -- --ignored --nocapture`.
    #[test]
    #[ignore = "plays a tone and opens the real microphone"]
    fn echo_residual_on_speakers() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let devices: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).unwrap();
            let mic = super::super::microphone(&devices).unwrap();
            let (plain_client, plain) = super::super::open_stream(&mic).unwrap();
            let mut cancelled = match Cancelled::open(&mic, &devices) {
                Ok(c) => c,
                Err(why) => panic!("no echo cancelling here: {why}"),
            };
            println!("route: {}", cancelled.route.word());
            let out = devices.GetDefaultAudioEndpoint(eRender, eConsole).unwrap();
            let render: IAudioClient = out.Activate(CLSCTX_ALL, None).unwrap();
            let format = mono_float();
            render
                .Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                    2_000_000,
                    0,
                    &format,
                    None,
                )
                .unwrap();
            let feed: IAudioRenderClient = render.GetService().unwrap();
            let size = render.GetBufferSize().unwrap();
            // A second of quiet first, for the room; then the tone, a
            // chord so it is not one pure note an echo canceller finds
            // easy, at a voice's loudness.
            let quiet = Duration::from_secs(1);
            let tone = Duration::from_secs(5);
            let began = Instant::now();
            let mut played = 0u64;
            let (mut room, mut raw, mut left) = (Vec::new(), Vec::new(), Vec::new());
            let mut started = false;
            while began.elapsed() < quiet + tone {
                std::thread::sleep(Duration::from_millis(20));
                let at = began.elapsed();
                if at >= quiet && !started {
                    render.Start().unwrap();
                    started = true;
                }
                if at >= quiet {
                    let free = size - render.GetCurrentPadding().unwrap();
                    if free > 0 {
                        let data = feed.GetBuffer(free).unwrap().cast::<f32>();
                        for i in 0..free as u64 {
                            let t = (played + i) as f32 / RATE as f32;
                            let x = [220.0f32, 277.0, 330.0, 440.0]
                                .iter()
                                .map(|f| (t * f * std::f32::consts::TAU).sin())
                                .sum::<f32>();
                            *data.add(i as usize) = x * 0.06;
                        }
                        feed.ReleaseBuffer(free, 0).unwrap();
                        played += u64::from(free);
                    }
                }
                let mut a = Vec::new();
                let mut b = Vec::new();
                super::super::drain(&plain, &mut a).unwrap();
                cancelled.read(&mut b).unwrap();
                let rms = |c: &[f32]| super::super::speech::loudness(c);
                if at < quiet {
                    room.push(rms(&a));
                } else if at >= quiet + Duration::from_secs(1) {
                    // The first second under the tone is the canceller
                    // learning the room.
                    raw.push(rms(&a));
                    left.push(rms(&b));
                }
            }
            let _ = render.Stop();
            let _ = plain_client.Stop();
            let mean = |v: &[f32]| v.iter().sum::<f32>() / v.len().max(1) as f32;
            let top = |v: &[f32]| v.iter().copied().fold(0.0f32, f32::max);
            println!("room, plain stream: mean {:.5}", mean(&room));
            println!(
                "tone, plain stream: mean {:.5} peak {:.5}",
                mean(&raw),
                top(&raw)
            );
            println!(
                "tone, cancelled:    mean {:.5} peak {:.5}",
                mean(&left),
                top(&left)
            );
            println!(
                "speech counts from {:.5} (dictate::VOICE); the residual's peak should sit under it",
                super::super::VOICE
            );
        }
    }
}
