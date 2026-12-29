//! Dictation: Ctrl+Space in a stage pane listens to the microphone, and
//! what was said is typed where the keyboard is, the Folio's composer or
//! the session's prompt. Nothing is sent: the human reads it and presses
//! Enter.
//!
//! Tapped, Ctrl+Space listens until it is pressed again. Held, it listens
//! until it is let go, like a walkie talkie. Esc throws away what was
//! heard. Fifteen seconds without a word ends it too. Whisper runs on this
//! machine ([`horadric_memory::speech`]), so the words never leave it.
//!
//! The words show while they are said, dimmed until they are final: in
//! the Folio's composer at the caret, in a session's header otherwise.
//! Whisper does not stream, so the speech is cut into phrases at each
//! pause. A phrase that ended is written down for good while the next is
//! spoken, and the phrase being spoken is written again every moment for
//! the draft. When the key is let go only the last phrase is left to
//! write, which is why the words come quickly however long the dictation.
//!
//! The first press on a machine without the model fetches it instead,
//! 332 MB for the small English one, with a bar counting up, and says
//! when it is ready: speech
//! recorded then would wait minutes to be written down, or be lost if the
//! fetch failed.
//!
//! Three threads: the UI's, which owns the state below; one per recording,
//! which owns the microphone and cuts the phrases; and one that keeps the
//! model loaded between dictations and writes down what each recording
//! heard. The last two reach the pane with [`WM_DICTATE`].
//!
//! The chord is set in Settings, under Keys. A second, global one
//! dictates into any program ([`anywhere`]). The Hireling's orb listens
//! with the same ear and writer while it is up ([`open`]).

mod ahead;
pub mod anywhere;
mod echo;
pub mod held;
pub mod open;
mod output;
mod plate;
mod turn;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use horadric_core::hireling_trace::{self as trace, mark_here};
use horadric_memory::ears::{self, Ears, Engine, Which};
use horadric_memory::pieces::Kept;
use horadric_memory::speech::{self, words::Words, Model};

use crate::hotkey::{Action, Chord};
use windows::core::{GUID, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, PROPERTYKEY, WPARAM};
use windows::Win32::Media::Audio::{
    eCapture, eConsole, IAudioCaptureClient, IAudioClient, IMMDevice, IMMDeviceEnumerator,
    MMDeviceEnumerator, PlaySoundW, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_E_DEVICE_INVALIDATED,
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, DEVICE_STATE_ACTIVE, SND_ASYNC, SND_MEMORY,
    SND_NODEFAULT, WAVEFORMATEX,
};
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED, STGM_READ,
};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_USER};

/// Posted to the pane that is dictating when what it shows changes, and
/// when the words are ready to [`take`].
pub const WM_DICTATE: u32 = WM_USER + 11;

/// Held at least this long, letting go of Ctrl+Space ends the dictation.
/// A shorter press was a tap, and the next tap ends it.
const HOLD: Duration = Duration::from_millis(400);

/// A dictation stops by itself after this, in case the human walked away.
/// The Hireling's ears never do: they are cut off by nothing but a pause
/// or their key.
const LONGEST: Duration = Duration::from_secs(180);

/// What WASAPI is asked for: Whisper's own rate, mono, as floats. Shared
/// mode converts whatever the microphone gives, so nothing is resampled
/// here.
const RATE: u32 = speech::SAMPLE_RATE as u32;

/// Samples in `ms` milliseconds.
const fn ms(ms: usize) -> usize {
    speech::SAMPLE_RATE * ms / 1000
}

/// A quiet this long after speech ends a phrase. Shorter cuts words that
/// trail off; longer leaves more to write when the key is let go.
const PAUSE: usize = ms(600);

/// Of the quiet that ended a phrase, this much stays with it, so its last
/// word is not clipped.
const TAIL: usize = ms(250);

/// Quiet before a phrase is kept up to this, so its first word is whole.
const LEAD: usize = ms(400);

/// In dictation a phrase spoken without a pause is cut here anyway: its
/// live draft is written again from the phrase's start, and past this it
/// falls too far behind the voice. The model reads longer speech fine.
const LONGEST_PHRASE: usize = ms(20_000);

/// No word for this long ends the dictation, as Claude Code's does.
const HUSH: usize = ms(15_000);

/// How often the phrase being spoken is written again for the draft, at
/// most: the writer skips a turn while it is still on the last one.
const DRAFT_EVERY: Duration = Duration::from_millis(500);

/// [`DRAFT_EVERY`] when Parakeet listens: it writes a phrase in a tenth
/// of Whisper's time, so the draft can keep closer to the voice.
const DRAFT_EVERY_PARAKEET: Duration = Duration::from_millis(200);

/// The writer has Parakeet loaded, so drafts go at its pace.
static PARAKEET_ON: AtomicBool = AtomicBool::new(false);

/// Dictations recording now, in a pane or anywhere. The orb's open
/// microphone hears nothing while one does, so words dictated into a
/// program never also become a command to the Hireling.
static RECORDING: AtomicUsize = AtomicUsize::new(0);

/// Whether a dictation is recording now ([`RECORDING`]).
fn recording() -> bool {
    RECORDING.load(Ordering::Acquire) > 0
}

fn draft_every() -> Duration {
    if PARAKEET_ON.load(Ordering::Relaxed) {
        DRAFT_EVERY_PARAKEET
    } else {
        DRAFT_EVERY
    }
}

/// Below this RMS nothing at all came in: a muted microphone or a line in
/// with nothing plugged into it.
const NO_SOUND: f32 = 0.000_3;

/// Speech is at least this loud, and well above the room's own noise.
const VOICE: f32 = 0.006;

/// How many times the room's noise a stretch must be to count as speech.
const OVER_FLOOR: f32 = 3.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Listening,
    /// The model is being fetched or loaded before it can write.
    Fetching,
    Writing,
}

struct Now {
    pane: isize,
    /// Which dictation, so a late draft of the last one is not shown.
    id: u64,
    phase: Phase,
    since: Instant,
    /// Set to end the recording; `keep` says whether what was heard is
    /// written down or thrown away.
    stop: Arc<AtomicBool>,
    keep: Arc<AtomicBool>,
    /// The words so far, the final and the draft, shown dimmed.
    draft: String,
}

/// How long a failure, or word that the model is ready, stays shown.
const AFTER_FOR: Duration = Duration::from_secs(8);

/// The chord that dictates in a pane, Ctrl+Space until Settings sets
/// another.
static CHORD: Mutex<Option<Chord>> = Mutex::new(None);

/// The chord that dictates in a stage pane or a Folio from now on.
pub fn use_chord(chord: Chord) {
    if let Ok(mut c) = CHORD.lock() {
        *c = Some(chord);
    }
}

pub fn chord() -> Chord {
    CHORD
        .lock()
        .ok()
        .and_then(|c| *c)
        .unwrap_or_else(|| Action::Dictate.default_chord(false))
}

/// Whether `key` coming up ends a hold of the chord: its key or any of
/// its modifiers.
pub fn lets_go(key: u16) -> bool {
    let c = chord();
    // VK_SHIFT, VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN.
    key == c.key
        || (c.mods.shift && key == 0x10)
        || (c.mods.ctrl && key == 0x11)
        || (c.mods.alt && key == 0x12)
        || (c.mods.win && (key == 0x5B || key == 0x5C))
}

fn ready() -> String {
    format!("Dictation is ready. Press {} and talk.", chord().name())
}

fn to_stop() -> String {
    format!("Listening. {} to stop, Esc to drop it.", chord().name())
}

/// Whether what was said is tidied by Haiku before it is typed
/// ([`speech::tidy`]), from Settings. Off at first: the words leave the
/// machine for it.
static TIDY: AtomicBool = AtomicBool::new(false);

/// Tidying waits this long for Haiku before the words go in as said.
const TIDY_LONGEST: Duration = Duration::from_secs(12);

/// The microphone picked in Settings, by its endpoint id. None, or one
/// unplugged since, is the one Windows records from by default.
static MIC: Mutex<Option<String>> = Mutex::new(None);

/// The model and the language picked in Settings.
static PICKED: Mutex<Voice> = Mutex::new(Voice {
    model: Model::SmallEn,
    language: Language::English,
    translate: false,
});

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Voice {
    pub model: Model,
    pub language: Language,
    /// Written as English whatever is spoken, by Whisper's translate task.
    pub translate: bool,
}

impl Voice {
    /// The language Parakeet is asked about. Translating is Whisper's
    /// task, so Parakeet is never picked for it, whatever is spoken.
    pub fn engine_language(self) -> &'static str {
        if self.translate {
            "translate"
        } else {
            self.language.code()
        }
    }
}

/// The model translating needs: the one asked for when it can translate,
/// else the small multilingual one, so it stays quick.
pub fn translating_model(model: Model) -> Model {
    if model.can_translate() {
        model
    } else {
        Model::Small
    }
}

/// The languages Settings offers. Whisper hears some ninety; these are
/// the ones asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    English,
    Danish,
}

impl Language {
    pub const ALL: [Language; 2] = [Language::English, Language::Danish];

    /// Whisper's code for it, as saved.
    pub fn code(self) -> &'static str {
        match self {
            Language::English => "en",
            Language::Danish => "da",
        }
    }

    pub fn from_code(code: &str) -> Option<Language> {
        Language::ALL.into_iter().find(|l| l.code() == code)
    }

    pub fn label(self) -> &'static str {
        match self {
            Language::English => "English",
            Language::Danish => "Danish",
        }
    }
}

/// A model's row in Settings, with what the human weighs it by. The
/// times are a 15 second sentence on an eight core desktop, measured
/// 2026-11-08.
pub fn model_label(model: Model) -> String {
    let (name, speed) = match model {
        Model::SmallEn => ("Small, English", "quickest"),
        Model::LargeEn => ("Large, English", "about 3.5 times as slow"),
        Model::Small => ("Small, any language", "about 1.4 times as slow"),
        Model::Turbo => ("Large, any language", "about 3.7 times as slow"),
    };
    let mb = model.download_size() / 1_000_000;
    let size = if mb >= 1000 {
        format!("{:.1} GB", mb as f32 / 1000.0)
    } else {
        format!("{mb} MB")
    };
    format!("{name}, {speed}, {size}")
}

/// The model and language dictation listens with.
pub fn voice() -> Voice {
    PICKED.lock().map(|v| *v).unwrap_or(Voice {
        model: Model::SmallEn,
        language: Language::English,
        translate: false,
    })
}

/// Dictation listens with `voice` from the next one on; the model is
/// loaded, or fetched, when it next starts.
pub fn use_voice(voice: Voice) {
    if let Ok(mut v) = PICKED.lock() {
        *v = voice;
    }
    // At start the voice is set before the engine, which until then
    // reads Automatic whatever was saved.
    if ENGINE_SET.load(Ordering::Relaxed) {
        ahead::consider();
    }
}

/// The engine picked in Settings: Parakeet or Whisper for English.
static ENGINE: Mutex<Engine> = Mutex::new(Engine::Auto);

pub fn engine() -> Engine {
    ENGINE.lock().map(|e| *e).unwrap_or_default()
}

static ENGINE_SET: AtomicBool = AtomicBool::new(false);

/// Dictation picks its engine by `engine` from the next one on.
pub fn use_engine(engine: Engine) {
    if let Ok(mut e) = ENGINE.lock() {
        *e = engine;
    }
    ENGINE_SET.store(true, Ordering::Relaxed);
    ahead::consider();
}

/// An engine's row in Settings. Automatic's says how Parakeet's fetch
/// ahead ([`ahead`]) stands, since it is what decides which one listens.
pub fn engine_label(engine: Engine) -> String {
    let mb = horadric_memory::parakeet::download_size() / 1_000_000;
    match engine {
        Engine::Auto => match ahead::state() {
            ahead::State::Fetching(got) => {
                format!(
                    "Automatic, fetching Parakeet, {} of {mb} MB",
                    got / 1_000_000
                )
            }
            ahead::State::Failed(_) => {
                "Automatic, Whisper; Parakeet's fetch failed and tries again at the next start"
                    .to_string()
            }
            _ if !horadric_memory::parakeet::has_runtime() => {
                "Automatic, Whisper, Parakeet's runtime is not here".to_string()
            }
            _ if models().is_some_and(|m| horadric_memory::parakeet::is_fetched(&m)) => {
                "Automatic, Parakeet for English".to_string()
            }
            _ => "Automatic, Parakeet for English once it is here".to_string(),
        },
        Engine::Parakeet if !horadric_memory::parakeet::has_runtime() => {
            "Parakeet, missing its runtime, so Whisper".to_string()
        }
        Engine::Parakeet => format!("Parakeet for English, quickest, {mb} MB"),
        Engine::Whisper => "Whisper, the model below".to_string(),
    }
}

/// The model the next dictation listens with ([`ears::pick`]).
fn listening_with() -> Which {
    let v = voice();
    match models() {
        Some(m) => ears::pick(engine(), v.model, v.engine_language(), &m),
        None => Which::Whisper(v.model),
    }
}

/// The voice with translating turned `on` or off. Turning it on needs the
/// small any-language model and a spoken language that is not English,
/// since English with the translate task is no translating: the model
/// the human had is returned as the second value so turning it off puts
/// it back, and Danish, the one other language, is picked.
pub fn with_translate(v: Voice, on: bool, before: Option<Model>) -> (Voice, Option<Model>) {
    if on {
        let model = translating_model(v.model);
        let language = match v.language {
            Language::English => Language::Danish,
            l => l,
        };
        let before = if model != v.model {
            Some(v.model)
        } else {
            before
        };
        (
            Voice {
                model,
                language,
                translate: true,
            },
            before,
        )
    } else {
        let model = before.filter(|_| v.translate).unwrap_or(v.model);
        (
            Voice {
                model,
                translate: false,
                ..v
            },
            None,
        )
    }
}

/// The model the human had before translating switched them to the small
/// one, so turning translating off puts it back.
static BEFORE_TRANSLATE: Mutex<Option<Model>> = Mutex::new(None);

pub fn model_before_translate() -> Option<Model> {
    BEFORE_TRANSLATE.lock().ok().and_then(|b| *b)
}

pub fn use_model_before_translate(model: Option<Model>) {
    if let Ok(mut b) = BEFORE_TRANSLATE.lock() {
        *b = model;
    }
}

/// Translating on or off from Settings, with the model and language it
/// needs ([`with_translate`]).
pub fn use_translate(on: bool) {
    let (v, before) = with_translate(voice(), on, model_before_translate());
    use_model_before_translate(before);
    use_voice(v);
}

/// The voice saved settings name, the small English model and English
/// for what they do not. A state file that translates with a model that
/// cannot is read with the one that can.
pub fn saved_voice(model: Option<&str>, language: Option<&str>, translate: bool) -> Voice {
    let model = model.and_then(Model::from_folder).unwrap_or(Model::SmallEn);
    let language = language
        .and_then(Language::from_code)
        .unwrap_or(Language::English);
    let v = Voice {
        model,
        language,
        translate: false,
    };
    if translate {
        with_translate(v, true, None).0
    } else {
        v
    }
}

thread_local! {
    static NOW: RefCell<Option<Now>> = const { RefCell::new(None) };
    /// What the last dictation left to say, by pane, until the next one
    /// starts: why it failed, or that the model is ready.
    static AFTER: RefCell<Option<(isize, String, Instant)>> = const { RefCell::new(None) };
}

/// Bytes of the model on disk while it is fetched, for the bar.
static FETCHED: AtomicUsize = AtomicUsize::new(0);

/// How loud the microphone is now, 0 to 1, as f32 bits.
static LEVEL: AtomicU32 = AtomicU32::new(0);

/// The writer is on a draft, so the recording sends none until it is done.
static DRAFTING: AtomicBool = AtomicBool::new(false);

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// What the background threads tell the UI, by pane.
enum Note {
    Phase(Phase),
    /// The model was fetched and loaded on the first press.
    Ready,
    /// The words of dictation `id` so far.
    Draft(u64, String),
    Done(Result<String, String>),
}

/// What a pane dictating shows beyond words: a lit microphone, a bar.
#[derive(Clone, Copy, PartialEq)]
pub enum Shown {
    /// How loud the microphone is, 0 to 1.
    Listening(f32),
    /// How much of the model is here, 0 to 1. At 1 it is being loaded.
    Fetching(f32),
    Writing,
}

enum Job {
    /// Fetch and load the model, nothing to write yet.
    Prepare(isize),
    /// A dictation began: load the model while the human talks, and keep
    /// the names its speech may use. `project` is the project folder's
    /// name, for the words only it should know.
    Begin {
        id: u64,
        pane: isize,
        hints: String,
        project: Option<String>,
    },
    /// The phrase being spoken so far, written for the draft.
    Draft { id: u64, pane: isize, pcm: Vec<f32> },
    /// A phrase that ended, written for good. The last one finishes the
    /// dictation, with why nothing was heard should nothing have been.
    Phrase {
        id: u64,
        pane: isize,
        pcm: Vec<f32>,
        last: Option<Option<String>>,
    },
    /// Esc: what was written of `id` is thrown away.
    Drop(u64),
    /// A sentence the orb's open microphone heard ([`open`]), from its
    /// listening `gen`, written and handed back on its own.
    Sentence {
        gen: u64,
        pcm: Vec<f32>,
        turn: Option<String>,
    },
    /// A sentence said with the Hireling's talk key held ([`held`]),
    /// written and handed back on its own unless the key was closed for
    /// good since `epoch`.
    Held {
        epoch: u64,
        pcm: Vec<f32>,
        turn: String,
        said: horadric_core::hireling_said::Said,
    },
    /// A piece of what the talk key holds, whole while the human speaks
    /// on ([`horadric_memory::pieces`]): written ahead, so the wait after
    /// the key comes up is no longer for having spoken long.
    Ahead { pcm: Vec<f32> },
    /// What the open microphone heard of a sentence so far, written for
    /// the orb's draft or, once speech stopped, as the sentence's words
    /// ahead of its pause; handed back as its `seq`. Traced in `turn`
    /// when it is the early writing.
    Hearing {
        gen: u64,
        seq: u64,
        pcm: Vec<f32>,
        turn: Option<String>,
    },
}

static NOTES: Mutex<Vec<(isize, Note)>> = Mutex::new(Vec::new());

fn note(pane: isize, n: Note) {
    if pane == NO_PANE {
        return;
    }
    if let Ok(mut q) = NOTES.lock() {
        q.push((pane, n));
    }
    poke(pane);
}

/// The pane of a job no pane waits on: the open microphone's, which is
/// told through [`open::heard`].
const NO_PANE: isize = 0;

fn poke(pane: isize) {
    if pane == NO_PANE {
        return;
    }
    unsafe {
        let _ = PostMessageW(
            Some(HWND(pane as *mut c_void)),
            WM_DICTATE,
            WPARAM(0),
            LPARAM(0),
        );
    }
}

fn models() -> Option<PathBuf> {
    Some(horadric_hooks::state_dir()?.join("models"))
}

/// The human's list of words dictation should know ([`speech::words`]),
/// read again at each dictation so an edit counts from the next.
pub fn words_file() -> Option<PathBuf> {
    Some(horadric_hooks::state_dir()?.join("dictation-words.txt"))
}

/// Opens the list of words in the human's editor for text, made with its
/// explaining header first if there is none yet.
pub fn edit_words() {
    let Some(path) = words_file() else { return };
    if !path.exists() {
        let _ = std::fs::write(&path, speech::words::HEADER);
    }
    unsafe {
        windows::Win32::UI::Shell::ShellExecuteW(
            None,
            windows::core::w!("open"),
            &HSTRING::from(path.as_os_str()),
            None,
            None,
            windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
        );
    }
}

/// A recording device plugged in now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Microphone {
    pub id: String,
    pub name: String,
}

/// Whether dictation is tidied by Haiku before it is typed.
pub fn tidies() -> bool {
    TIDY.load(Ordering::Relaxed)
}

pub fn use_tidy(on: bool) {
    TIDY.store(on, Ordering::Relaxed);
}

/// `raw` tidied by a local model when one answers well, else by Haiku
/// through the human's own `claude`, run with no tools, hooks, MCP
/// servers or saved session, so it is no session of theirs. None when
/// neither can be asked, they are too slow together, or they answer with
/// something that is not `raw` tidied.
fn tidy(raw: &str) -> Option<String> {
    crate::haiku::ask_checked(
        speech::tidy::MODEL,
        speech::tidy::SYSTEM,
        &speech::tidy::prompt(raw),
        TIDY_LONGEST,
        crate::haiku::Reach::Either,
        |reply| speech::tidy::tidied(raw, reply),
    )
}

/// Dictation listens to the microphone `id` from now on, None for
/// Windows' default.
pub fn use_microphone(id: Option<String>) {
    if let Ok(mut m) = MIC.lock() {
        *m = id;
    }
}

/// The microphones plugged in, and which of them Windows records from by
/// default. On a thread of its own, since COM there is ours to set up
/// whatever the caller's thread has done with it.
pub fn microphones() -> (Vec<Microphone>, Option<String>) {
    thread::spawn(|| unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let found = list_microphones().unwrap_or_default();
        CoUninitialize();
        found
    })
    .join()
    .unwrap_or_default()
}

unsafe fn list_microphones() -> windows::core::Result<(Vec<Microphone>, Option<String>)> {
    let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let all = devices.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
    let mut mics = Vec::new();
    for i in 0..all.GetCount()? {
        let device = all.Item(i)?;
        if let Some(id) = device_id(&device) {
            mics.push(Microphone {
                name: device_name(&device).unwrap_or_else(|| id.clone()),
                id,
            });
        }
    }
    let default = devices
        .GetDefaultAudioEndpoint(eCapture, eConsole)
        .ok()
        .and_then(|d| device_id(&d));
    Ok((mics, default))
}

unsafe fn device_id(device: &IMMDevice) -> Option<String> {
    let id = device.GetId().ok()?;
    let s = id.to_string().ok();
    CoTaskMemFree(Some(id.0 as *const c_void));
    s
}

/// Its name as Windows' Sound settings show it, "Microphone (StreamCam)".
unsafe fn device_name(device: &IMMDevice) -> Option<String> {
    // PKEY_Device_FriendlyName.
    let key = PROPERTYKEY {
        fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
        pid: 14,
    };
    let value = device
        .OpenPropertyStore(STGM_READ)
        .ok()?
        .GetValue(&key)
        .ok()?;
    let text = PropVariantToStringAlloc(&value).ok()?;
    let s = text.to_string().ok();
    CoTaskMemFree(Some(text.0 as *const c_void));
    s.filter(|s| !s.is_empty())
}

/// The microphone picked if it is still plugged in, else Windows' default.
unsafe fn microphone(devices: &IMMDeviceEnumerator) -> windows::core::Result<IMMDevice> {
    let picked = MIC.lock().ok().and_then(|m| m.clone());
    let plugged = picked
        .and_then(|id| devices.GetDevice(&HSTRING::from(id)).ok())
        .filter(|d| d.GetState().is_ok_and(|s| s == DEVICE_STATE_ACTIVE));
    match plugged {
        Some(d) => Ok(d),
        None => devices.GetDefaultAudioEndpoint(eCapture, eConsole),
    }
}

/// Ctrl+Space went down in `pane`, or its microphone was clicked. `dir`
/// is the project's folder and `before` the text ahead of the caret, for
/// Whisper to go on from.
pub fn press(pane: HWND, dir: Option<&Path>, before: &str) {
    let busy = NOW.with(|n| {
        let mut n = n.borrow_mut();
        match n.as_ref() {
            Some(now) if now.phase == Phase::Listening => {
                now.stop.store(true, Ordering::Release);
                true
            }
            Some(_) => true,
            None => {
                AFTER.with(|f| f.borrow_mut().take());
                let here = models().is_some_and(|m| listening_with().is_fetched(&m));
                *n = Some(if here {
                    let project = dir
                        .and_then(|d| d.file_name())
                        .map(|n| n.to_string_lossy().into_owned());
                    start(pane.0 as isize, hints(dir, before), project)
                } else {
                    prepare(pane.0 as isize)
                });
                false
            }
        }
    });
    if !busy {
        changed(pane);
    }
}

/// Ctrl+Space, or Space, came up: a hold ends here.
pub fn release(pane: HWND) {
    NOW.with(|n| {
        if let Some(now) = n.borrow().as_ref() {
            if now.pane == pane.0 as isize
                && now.phase == Phase::Listening
                && now.since.elapsed() >= HOLD
            {
                now.stop.store(true, Ordering::Release);
            }
        }
    });
}

/// Esc while listening or writing: what was heard is dropped. False when
/// `pane` is not dictating, so Esc does what it always does.
pub fn cancel(pane: HWND) -> bool {
    NOW.with(|n| {
        let mut n = n.borrow_mut();
        let Some(now) = n.as_ref() else { return false };
        if now.pane != pane.0 as isize || now.phase == Phase::Fetching {
            return false;
        }
        now.keep.store(false, Ordering::Release);
        now.stop.store(true, Ordering::Release);
        let _ = writer().send(Job::Drop(now.id));
        *n = None;
        true
    })
}

/// The words heard so far in `pane`, not yet typed, for the composer to
/// show dimmed at its caret. None when it is not dictating or nothing
/// has been made out yet.
pub fn draft(pane: HWND) -> Option<String> {
    NOW.with(|n| {
        n.borrow()
            .as_ref()
            .filter(|now| now.pane == pane.0 as isize && !now.draft.is_empty())
            .map(|now| now.draft.clone())
    })
}

/// What `pane`'s header shows while it dictates, where its detail would
/// be: how loud the microphone is, and the end of the words so far.
pub fn status(pane: HWND) -> Option<String> {
    let said = draft(pane).map(|d| tail(&d, 90));
    match shown(pane) {
        Some(Shown::Listening(level)) => Some(match said {
            Some(said) => format!("{} {said}", meter(level)),
            None => format!("{} {}", meter(level), to_stop()),
        }),
        Some(Shown::Writing) => Some(match said {
            Some(said) => format!("Writing it down: {said}"),
            None => "Writing it down.".to_string(),
        }),
        _ => notice(pane),
    }
}

/// What the Folio says above its composer while `pane` dictates. The
/// words themselves are in the composer.
pub fn notice(pane: HWND) -> Option<String> {
    let after = AFTER.with(|f| {
        f.borrow()
            .as_ref()
            .filter(|(p, _, at)| *p == pane.0 as isize && at.elapsed() < AFTER_FOR)
            .map(|(_, e, _)| e.clone())
    });
    let Some(shown) = shown(pane) else {
        return after;
    };
    Some(match shown {
        Shown::Listening(_) => to_stop(),
        Shown::Fetching(f) if f < 1.0 => {
            let mb = listening_with().download_size() / 1_000_000;
            format!(
                "Dictation needs its speech model first, downloaded once: {} of {mb} MB.",
                (f * mb as f32) as usize
            )
        }
        Shown::Fetching(_) => "Loading the speech model.".to_string(),
        Shown::Writing => "Writing it down.".to_string(),
    })
}

/// A bar of block letters as tall as `level`, for a header that has only
/// text to show it with.
fn meter(level: f32) -> char {
    const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    BARS[((level * BARS.len() as f32) as usize).min(BARS.len() - 1)]
}

/// The last `most` letters of `s` or so, from a word's start, so the words
/// being said stay in sight in a line too short for all of them.
fn tail(s: &str, most: usize) -> String {
    let count = s.chars().count();
    if count <= most {
        return s.to_string();
    }
    let cut: String = s.chars().skip(count - most).collect();
    let from = cut.find(' ').map_or(0, |i| i + 1);
    format!("…{}", &cut[from..])
}

/// Where `pane` is in a dictation, None when it is not dictating.
pub fn shown(pane: HWND) -> Option<Shown> {
    let phase = NOW.with(|n| {
        n.borrow()
            .as_ref()
            .filter(|now| now.pane == pane.0 as isize)
            .map(|now| now.phase)
    })?;
    Some(match phase {
        Phase::Listening => Shown::Listening(f32::from_bits(LEVEL.load(Ordering::Relaxed))),
        Phase::Fetching => {
            let total = listening_with().download_size().max(1);
            Shown::Fetching((FETCHED.load(Ordering::Relaxed) as f32 / total as f32).min(1.0))
        }
        Phase::Writing => Shown::Writing,
    })
}

/// On [`WM_DICTATE`]: the words heard in `pane`, once they are ready.
/// Everything else posted to it is applied to the state here.
pub fn take(pane: HWND) -> Option<Result<String, String>> {
    let notes: Vec<Note> = {
        let mut q = NOTES.lock().ok()?;
        let (mine, rest) = q.drain(..).partition(|(p, _)| *p == pane.0 as isize);
        *q = rest;
        mine.into_iter().map(|(_, n)| n).collect()
    };
    let mut done = None;
    for n in notes {
        match n {
            Note::Phase(p) => NOW.with(|n| {
                if let Some(now) = n.borrow_mut().as_mut() {
                    if now.pane == pane.0 as isize {
                        now.phase = p;
                    }
                }
            }),
            Note::Draft(id, text) => NOW.with(|n| {
                if let Some(now) = n.borrow_mut().as_mut() {
                    if now.pane == pane.0 as isize && now.id == id {
                        now.draft = text;
                    }
                }
            }),
            Note::Ready => {
                end(pane);
                linger(pane, ready());
            }
            Note::Done(r) => {
                end(pane);
                if let Err(e) = &r {
                    linger(pane, e.clone());
                }
                done = Some(r);
            }
        }
    }
    done
}

fn end(pane: HWND) {
    NOW.with(|n| {
        let mut n = n.borrow_mut();
        if n.as_ref().is_some_and(|now| now.pane == pane.0 as isize) {
            *n = None;
        }
    });
}

/// Shows `said` in `pane` for a while, and has it looked at again once
/// that is over so it goes.
fn linger(pane: HWND, said: String) {
    let p = pane.0 as isize;
    AFTER.with(|f| *f.borrow_mut() = Some((p, said, Instant::now())));
    thread::spawn(move || {
        thread::sleep(AFTER_FOR + Duration::from_millis(100));
        poke(p);
    });
}

fn changed(pane: HWND) {
    unsafe {
        let _ = PostMessageW(Some(pane), WM_DICTATE, WPARAM(0), LPARAM(0));
    }
}

/// At most this many of the human's spellings go in the hints, so the
/// prompt stays short.
const HINTED_SPELLINGS: usize = 12;

/// The words Whisper is told come before the speech: Claude, the
/// project's name and branch, the spellings in the human's list, and the
/// end of what is already typed, last so the speech goes on from it. Kept
/// short: given a paragraph, distil-whisper loops or drops a sentence, so
/// Claude's last reply is not in it, much as it would help.
fn hints(dir: Option<&Path>, before: &str) -> String {
    let mut out = vec!["Claude".to_string()];
    let project = dir.and_then(|d| d.file_name()).and_then(|n| n.to_str());
    if let Some(dir) = dir {
        if let Some(name) = project {
            out.push(name.to_string());
        }
        if let Some(branch) = branch(dir) {
            out.push(branch);
        }
    }
    let words = words_file()
        .map(|f| Words::load(&f, project))
        .unwrap_or_default();
    let fresh: Vec<String> = words
        .spellings()
        .iter()
        .filter(|s| !out.iter().any(|o| o.eq_ignore_ascii_case(s)))
        .take(HINTED_SPELLINGS)
        .cloned()
        .collect();
    out.extend(fresh);
    let mut said = format!("{}.", out.join(", "));
    let before = tail(before.trim(), 100);
    let before = before.trim_start_matches('…');
    if !before.is_empty() {
        said.push(' ');
        said.push_str(before);
    }
    said
}

/// The branch checked out in `dir`, read from `.git/HEAD` so no git
/// starts for it. None in a worktree, where `.git` is a file.
fn branch(dir: &Path) -> Option<String> {
    let head = std::fs::read_to_string(dir.join(".git").join("HEAD")).ok()?;
    let name = head.trim().strip_prefix("ref: refs/heads/")?;
    Some(name.replace(['-', '_', '/'], " "))
}

fn start(pane: isize, hints: String, project: Option<String>) -> Now {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let stop = Arc::new(AtomicBool::new(false));
    let keep = Arc::new(AtomicBool::new(true));
    let (s, k) = (stop.clone(), keep.clone());
    LEVEL.store(0, Ordering::Relaxed);
    let _ = writer().send(Job::Begin {
        id,
        pane,
        hints,
        project,
    });
    thread::spawn(move || listen(id, pane, &s, &k));
    Now {
        pane,
        id,
        phase: Phase::Listening,
        since: Instant::now(),
        stop,
        keep,
        draft: String::new(),
    }
}

/// The recording thread: the microphone until `stop`, each phrase sent
/// to the writer as it ends and the one being spoken now and then for
/// the draft.
fn listen(id: u64, pane: isize, stop: &AtomicBool, keep: &AtomicBool) {
    let mut pcm: Vec<f32> = Vec::with_capacity(RATE as usize * 30);
    let mut ear = Ear::default();
    let mut drafted = (Instant::now(), 0usize);
    let mut shown = 0usize;
    let send = |job: Job| {
        let _ = writer().send(job);
    };
    RECORDING.fetch_add(1, Ordering::AcqRel);
    tick(true);
    let heard = record(stop, &mut |chunk: &[f32]| {
        let at = pcm.len();
        if at == 0 {
            mark_here("mic.open", None, "");
        }
        pcm.extend_from_slice(chunk);
        if let Some(phrase) = ear.hear(at, chunk) {
            send(Job::Phrase {
                id,
                pane,
                pcm: pcm[phrase].to_vec(),
                last: None,
            });
        }
        // Speech sits around 0.05 to 0.2; the square root spreads it over
        // the bar rather than leaving it at the bottom.
        let level = (speech::loudness(chunk) * 8.0).sqrt().min(1.0);
        LEVEL.store(level.to_bits(), Ordering::Relaxed);
        let step = (level * 8.0) as usize;
        if step != shown {
            shown = step;
            poke(pane);
        }
        let end = pcm.len();
        if ear.voiced
            && end > drafted.1
            && drafted.0.elapsed() >= draft_every()
            && !DRAFTING.swap(true, Ordering::AcqRel)
        {
            drafted = (Instant::now(), end);
            send(Job::Draft {
                id,
                pane,
                pcm: pcm[ear.start..end].to_vec(),
            });
        }
        ear.hushed(end)
    });
    RECORDING.fetch_sub(1, Ordering::AcqRel);
    LEVEL.store(0, Ordering::Relaxed);
    mark_here("mic.closed", Some(pcm.len() as u64), "samples");
    tick(false);
    if !keep.load(Ordering::Acquire) {
        return;
    }
    match heard {
        Ok(mic) => {
            note(pane, Note::Phase(Phase::Writing));
            let rest = ear.rest(pcm.len());
            let why = ear.why_nothing(&mic);
            send(Job::Phrase {
                id,
                pane,
                pcm: if ear.spoke {
                    pcm[rest].to_vec()
                } else {
                    Vec::new()
                },
                last: Some(why),
            });
        }
        Err(e) => {
            send(Job::Drop(id));
            note(pane, Note::Done(Err(e)));
        }
    }
}

/// A soft tick as the microphone opens, higher, and as it closes, lower,
/// so the human hears when to talk and that it stopped without looking.
/// Not held back in a presentation as the loot sounds are: the human just
/// pressed the key.
fn tick(open: bool) {
    // A phone talks with the Hireling: the PC makes none of its sounds.
    if crate::voice::elsewhere() {
        return;
    }
    // Played asynchronously, the buffer has to outlive the call.
    static OPEN: OnceLock<Vec<u8>> = OnceLock::new();
    static CLOSE: OnceLock<Vec<u8>> = OnceLock::new();
    let wav = if open {
        OPEN.get_or_init(|| crate::loot::wav(&tick_samples(1320.0)))
    } else {
        CLOSE.get_or_init(|| crate::loot::wav(&tick_samples(880.0)))
    };
    unsafe {
        let _ = PlaySoundW(
            PCWSTR(wav.as_ptr().cast()),
            None,
            SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
        );
    }
}

/// The tick as the talk key opens the microphone and as it lets go, for
/// when the cube can not show it: over a game in exclusive full screen.
pub fn tick_open() {
    tick(true);
}

pub fn tick_close() {
    tick(false);
}

/// A short, quiet sine at `pitch` that falls away quickly, at the loot
/// sounds' rate. Quiet so a laptop's microphone hears little of it.
fn tick_samples(pitch: f32) -> Vec<i16> {
    let rate = crate::loot::RATE as f32;
    let n = (0.07 * rate) as usize;
    (0..n)
        .map(|i| {
            let t = i as f32 / rate;
            let attack = (t / 0.003).min(1.0);
            let v = (std::f32::consts::TAU * pitch * t).sin() * attack * (-t / 0.018).exp() * 0.12;
            (v * i16::MAX as f32) as i16
        })
        .collect()
}

/// Cuts a recording into phrases at its pauses, and tells speech from the
/// room's noise. Pure, so it is tested without a microphone.
struct Ear {
    /// The quiet that ends a phrase, in samples.
    pause: usize,
    /// The room's noise, the RMS of its quietest stretches lately.
    floor: Option<f32>,
    /// Where the phrase being heard starts, in samples.
    start: usize,
    /// Speech was heard in that phrase.
    voiced: bool,
    /// Where speech was last heard.
    last_voice: usize,
    /// Speech was heard at all, and the loudest any stretch was.
    spoke: bool,
    peak: f32,
    /// Where speech began in the phrase being heard, and how many of its
    /// samples were speech.
    first_voice: usize,
    voiced_len: usize,
    /// Of the phrase cut last: its samples of speech, and how far apart
    /// its first and last speech were.
    cut_speech: (usize, usize),
    /// Speech is at least this loud as well, 0 for no more than the room
    /// asks: the open ear raises it over what an echo canceller leaves of
    /// the Hireling's voice.
    least: f32,
    /// A phrase is cut this long anyway, pause or not; `None` for never,
    /// as the open ear wants: its turn ends only on a real pause.
    longest: Option<usize>,
}

impl Default for Ear {
    fn default() -> Self {
        Ear::with_pause(PAUSE)
    }
}

impl Ear {
    /// An ear that ends a phrase after `pause` samples of quiet.
    fn with_pause(pause: usize) -> Self {
        Ear {
            pause,
            floor: None,
            start: 0,
            voiced: false,
            last_voice: 0,
            spoke: false,
            peak: 0.0,
            first_voice: 0,
            voiced_len: 0,
            cut_speech: (0, 0),
            least: 0.0,
            longest: Some(LONGEST_PHRASE),
        }
    }

    /// `chunk` came in, starting at sample `at`: the phrase it ended, if
    /// it ended one.
    fn hear(&mut self, at: usize, chunk: &[f32]) -> Option<Range<usize>> {
        if chunk.is_empty() {
            return None;
        }
        let rms = speech::loudness(chunk);
        self.peak = self.peak.max(rms);
        // Falls at once to a quieter stretch, rises slowly, so speech
        // never lifts it far.
        let floor = match self.floor {
            Some(f) if rms > f => f + (rms - f) * 0.002,
            _ => rms,
        };
        self.floor = Some(floor);
        let end = at + chunk.len();
        if rms > VOICE.max(floor * OVER_FLOOR).max(self.least) {
            if !self.voiced {
                self.first_voice = at;
            }
            self.voiced_len += chunk.len();
            self.voiced = true;
            self.spoke = true;
            self.last_voice = end;
            if self
                .longest
                .is_some_and(|longest| end - self.start >= longest)
            {
                return Some(self.cut(end));
            }
            return None;
        }
        if !self.voiced {
            // Silence before a phrase is not worth writing.
            self.start = self.start.max(end.saturating_sub(LEAD));
            return None;
        }
        (end - self.last_voice >= self.pause).then(|| self.cut((self.last_voice + TAIL).min(end)))
    }

    fn cut(&mut self, end: usize) -> Range<usize> {
        let phrase = self.start..end;
        self.cut_speech = (
            std::mem::take(&mut self.voiced_len),
            self.last_voice.saturating_sub(self.first_voice),
        );
        self.start = end;
        self.voiced = false;
        phrase
    }

    /// What was heard of the phrase so far is dropped, at sample `end`:
    /// the microphone went deaf in the middle of it.
    fn forget(&mut self, end: usize) {
        self.start = end;
        self.voiced = false;
        self.voiced_len = 0;
    }

    /// The phrase still being heard when the recording stopped at `end`.
    fn rest(&self, end: usize) -> Range<usize> {
        self.start.min(end)..end
    }

    /// No word for [`HUSH`] at sample `end`: the human is done, or never
    /// began.
    fn hushed(&self, end: usize) -> bool {
        end.saturating_sub(self.last_voice) >= HUSH
    }

    /// Why nothing will be written, when nothing was said into `mic`.
    fn why_nothing(&self, mic: &str) -> Option<String> {
        if self.spoke {
            None
        } else if self.peak < NO_SOUND {
            Some(format!(
                "No sound came from {mic}. Pick your microphone in Settings, under Dictation."
            ))
        } else {
            Some(format!(
                "Heard no speech from {mic}. Speak closer, or pick another microphone in Settings, under Dictation."
            ))
        }
    }
}

fn prepare(pane: isize) -> Now {
    let _ = writer().send(Job::Prepare(pane));
    Now {
        pane,
        id: 0,
        phase: Phase::Fetching,
        since: Instant::now(),
        stop: Arc::new(AtomicBool::new(false)),
        keep: Arc::new(AtomicBool::new(false)),
        draft: String::new(),
    }
}

/// What the writer keeps of a dictation while it is spoken.
#[derive(Default)]
struct Take {
    hints: String,
    /// The phrases written for good.
    said: String,
    /// The last draft of the phrase being spoken, and the words at its
    /// start two drafts in a row agreed on, which no later draft changes.
    draft: String,
    settled: String,
    /// The human's fixes, made on what is shown and typed but not on what
    /// Whisper is told, which is its own spelling.
    words: Words,
}

impl Take {
    /// What Whisper is told came before the next phrase: the hints and
    /// the last phrase or so, which keeps the sentence going across a cut.
    fn prompt(&self) -> String {
        format!(
            "{} {}",
            self.hints,
            tail(&self.said, 100).trim_start_matches('…')
        )
    }

    fn with(&self, more: &str) -> String {
        join(&self.said, more)
    }

    /// A new draft of the phrase being spoken came: what two drafts now
    /// agree on is settled for the rest of it.
    fn drafted(&mut self, text: String) {
        let agreed = agreed(&self.draft, &text);
        if agreed.len() > self.settled.len() {
            self.settled = agreed;
        }
        self.draft = text;
    }

    /// The phrase was written for good: the next starts with nothing
    /// settled.
    fn phrase_done(&mut self, text: &str) {
        self.said = self.with(text);
        self.draft.clear();
        self.settled.clear();
    }
}

/// The words `old` and `new` start with alike (LocalAgreement, as
/// whisper_streaming does it), less the last word of `new`, which may be
/// a word cut off as it was said.
fn agreed(old: &str, new: &str) -> String {
    let new: Vec<&str> = new.split_whitespace().collect();
    let firm = &new[..new.len().saturating_sub(1)];
    let same = old
        .split_whitespace()
        .zip(firm)
        .take_while(|(a, b)| a == *b)
        .count();
    firm[..same].join(" ")
}

fn join(a: &str, b: &str) -> String {
    match (a.trim(), b.trim()) {
        ("", b) => b.to_string(),
        (a, "") => a.to_string(),
        (a, b) => format!("{a} {b}"),
    }
}

/// The thread that keeps the model and writes down each recording.
fn writer() -> &'static Sender<Job> {
    static WRITER: OnceLock<Sender<Job>> = OnceLock::new();
    WRITER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        thread::spawn(move || {
            let mut listener: Option<(Which, Ears)> = None;
            let mut takes: HashMap<u64, Take> = HashMap::new();
            // The pieces of the Hireling's sentence going on, and the
            // voice they were written with.
            let mut kept = Kept::default();
            let mut kept_with = voice();
            for job in rx {
                let pane = match &job {
                    Job::Prepare(p)
                    | Job::Begin { pane: p, .. }
                    | Job::Draft { pane: p, .. }
                    | Job::Phrase { pane: p, .. } => *p,
                    Job::Drop(id) => {
                        takes.remove(id);
                        continue;
                    }
                    Job::Sentence { .. }
                    | Job::Hearing { .. }
                    | Job::Ahead { .. }
                    | Job::Held { .. } => NO_PANE,
                };
                if let Job::Begin {
                    id, hints, project, ..
                } = &job
                {
                    let words = words_file()
                        .map(|f| Words::load(&f, project.as_deref()))
                        .unwrap_or_default();
                    takes.insert(
                        *id,
                        Take {
                            hints: hints.clone(),
                            words,
                            ..Take::default()
                        },
                    );
                }
                // The model is changed only between dictations, and the
                // old one goes before the new loads: a large one is
                // gigabytes.
                let wanted = voice();
                let with = listening_with();
                let starts = matches!(
                    job,
                    Job::Prepare(_)
                        | Job::Begin { .. }
                        | Job::Sentence { .. }
                        | Job::Hearing { .. }
                        | Job::Ahead { .. }
                        | Job::Held { .. }
                );
                if starts && listener.as_ref().is_some_and(|(m, _)| *m != with) {
                    listener = None;
                    kept.clear();
                }
                if starts && std::mem::replace(&mut kept_with, wanted) != wanted {
                    kept.clear();
                }
                if listener.is_none() {
                    match load(pane, with) {
                        Ok(l) => {
                            PARAKEET_ON.store(with.is_parakeet(), Ordering::Relaxed);
                            listener = Some((with, l));
                        }
                        Err(e) => {
                            match job {
                                Job::Begin { id, .. } | Job::Phrase { id, .. } => {
                                    takes.remove(&id);
                                }
                                Job::Sentence { gen, turn, .. } => {
                                    open::heard(gen, Err(e), turn);
                                    continue;
                                }
                                Job::Hearing { gen, seq, .. } => {
                                    open::written(gen, seq, Err(e), Duration::ZERO);
                                    continue;
                                }
                                Job::Held {
                                    epoch, turn, said, ..
                                } => {
                                    held::heard(epoch, Err(e), turn, said);
                                    continue;
                                }
                                // Said when the key comes up, once.
                                Job::Ahead { .. } => continue,
                                _ => {}
                            }
                            DRAFTING.store(false, Ordering::Release);
                            note(pane, Note::Done(Err(e)));
                            continue;
                        }
                    }
                }
                let Some((_, l)) = listener.as_mut() else { continue };
                if starts {
                    // Only the codes Settings offers are given, and every
                    // multilingual model knows them.
                    let _ = l.set_language(wanted.language.code());
                    let _ = l.set_translate(wanted.translate);
                }
                match job {
                    Job::Prepare(_) => note(pane, Note::Ready),
                    Job::Begin { .. } => {}
                    Job::Draft { id, pcm, .. } => {
                        if let Some(take) = takes.get_mut(&id) {
                            let prompt = take.prompt();
                            if let Ok(text) = l.transcribe_from(&pcm, &prompt, &take.settled) {
                                mark_here("whisper.draft", Some(pcm.len() as u64), "samples");
                                note(pane, Note::Draft(id, take.words.apply(&take.with(&text))));
                                take.drafted(text);
                            }
                        }
                        DRAFTING.store(false, Ordering::Release);
                    }
                    Job::Phrase { id, pcm, last, .. } => {
                        let Some(take) = takes.get_mut(&id) else {
                            continue;
                        };
                        let which = if last.is_some() { "last" } else { "" };
                        mark_here("whisper.phrase.start", Some(pcm.len() as u64), which);
                        let text = if pcm.is_empty() {
                            Ok(String::new())
                        } else {
                            l.transcribe_from(&pcm, &take.prompt(), &take.settled)
                        };
                        mark_here("whisper.phrase", None, which);
                        match text {
                            Ok(text) => take.phrase_done(&text),
                            Err(e) => {
                                takes.remove(&id);
                                note(pane, Note::Done(Err(e)));
                                continue;
                            }
                        }
                        match last {
                            None => note(pane, Note::Draft(id, take.words.apply(&take.said))),
                            Some(why) => {
                                let take = takes.remove(&id).unwrap_or_default();
                                let said = take.words.apply(&take.said);
                                match (said.is_empty(), why) {
                                    (false, _) if tidies() => {
                                        // Haiku takes seconds, and the next
                                        // dictation should not wait on it.
                                        let turn = horadric_core::hireling_trace::current();
                                        thread::spawn(move || {
                                            let mark = |stage: &str| {
                                                if let Some(t) = &turn {
                                                    horadric_core::hireling_trace::mark(
                                                        t, stage, None, "",
                                                    );
                                                }
                                            };
                                            mark("tidy.start");
                                            let tidied = tidy(&said)
                                                .map(|t| take.words.apply(&t))
                                                .unwrap_or(said);
                                            mark("tidy.end");
                                            note(pane, Note::Done(Ok(tidied)));
                                        });
                                    }
                                    (false, _) => note(pane, Note::Done(Ok(said))),
                                    (true, Some(why)) => note(pane, Note::Done(Err(why))),
                                    (true, None) => note(
                                        pane,
                                        Note::Done(Err(
                                            "Heard no words. Speak closer to the microphone, or pick another in Settings, under Dictation."
                                                .to_string(),
                                        )),
                                    ),
                                }
                            }
                        }
                    }
                    Job::Sentence { gen, pcm, turn } => {
                        let mark = |stage: &str| {
                            if let Some(t) = &turn {
                                horadric_core::hireling_trace::mark(
                                    t,
                                    stage,
                                    Some(pcm.len() as u64),
                                    "open",
                                );
                            }
                        };
                        mark("whisper.phrase.start");
                        let text = write_open(l, &pcm, &mut kept);
                        mark("whisper.phrase");
                        kept.clear();
                        open::heard(gen, text, turn);
                    }
                    Job::Hearing {
                        gen,
                        seq,
                        pcm,
                        turn,
                    } => {
                        let mark = |stage: &str| {
                            if let Some(t) = &turn {
                                horadric_core::hireling_trace::mark(
                                    t,
                                    stage,
                                    Some(pcm.len() as u64),
                                    "open early",
                                );
                            }
                        };
                        mark("whisper.phrase.start");
                        let began = Instant::now();
                        let text = write_open(l, &pcm, &mut kept);
                        mark("whisper.phrase");
                        open::written(gen, seq, text, began.elapsed());
                    }
                    Job::Ahead { pcm } => {
                        // One that failed is written with the rest.
                        let _ = kept.add(&pcm, |p| hear_open(l, p));
                    }
                    Job::Held {
                        epoch,
                        pcm,
                        turn,
                        said,
                    } => {
                        let mark = |stage: &str| {
                            horadric_core::hireling_trace::mark(
                                &turn,
                                stage,
                                Some(pcm.len() as u64),
                                "talk key",
                            );
                        };
                        mark("whisper.phrase.start");
                        let text = write_open(l, &pcm, &mut kept);
                        mark("whisper.phrase");
                        kept.clear();
                        held::heard(epoch, text, turn, said);
                    }
                    Job::Drop(_) => {}
                }
            }
        });
        tx
    })
}

/// What one of the Hireling's ears heard in `pcm`, however long, with the
/// human's fixes made: on the whole, since a fix may span two pieces.
fn write_open(l: &mut Ears, pcm: &[f32], kept: &mut Kept) -> Result<String, String> {
    let words = words_file()
        .map(|f| Words::load(&f, None))
        .unwrap_or_default();
    kept.write(pcm, |p| hear_open(l, p))
        .map(|t| words.apply(&t))
}

/// One piece of it, as the model hears it.
fn hear_open(l: &mut Ears, pcm: &[f32]) -> Result<String, String> {
    l.transcribe_from(pcm, &hints(None, ""), "")
}

/// The model, fetched first if it is not here, the bar moved on at each
/// whole percent.
fn load(pane: isize, model: Which) -> Result<Ears, String> {
    let models = models().ok_or("no state folder")?;
    if !model.is_fetched(&models) {
        note(pane, Note::Phase(Phase::Fetching));
    }
    let total = model.download_size().max(1);
    let done = Cell::new(model.fetched_bytes(&models));
    FETCHED.store(done.get(), Ordering::Relaxed);
    let dir = model.ensure(&models, |url, limit| {
        let base = done.get();
        let percent = Cell::new(base * 100 / total);
        let body = crate::net::get_counting(url, limit, &|n| {
            FETCHED.store(base + n, Ordering::Relaxed);
            if (base + n) * 100 / total != percent.get() {
                percent.set((base + n) * 100 / total);
                poke(pane);
            }
        });
        done.set(base + limit);
        body
    })?;
    FETCHED.store(total, Ordering::Relaxed);
    poke(pane);
    model.load(&dir)
}

/// The microphone until `stop` is set or `heard` says it is done, each
/// stretch of samples handed to `heard` at [`RATE`], mono. The
/// microphone's name when it ends.
fn record(stop: &AtomicBool, heard: &mut dyn FnMut(&[f32]) -> bool) -> Result<String, String> {
    record_both(stop, false, Some(LONGEST), &mut |plain, _| heard(plain))
}

/// Handed each stretch of samples, and the same one with the echo taken
/// out when there is a canceller. True once it is done.
type Heard<'a> = dyn FnMut(&[f32], Option<&[f32]>) -> bool + 'a;

/// [`record`], and with `cancel` the same microphone through an echo
/// canceller beside it ([`echo`]), handed over as the second stretch: None
/// when there is no canceller, so the PC's own sound is not taken out. It
/// ends by itself after `longest`, or never.
fn record_both(
    stop: &AtomicBool,
    cancel: bool,
    longest: Option<Duration>,
    heard: &mut Heard<'_>,
) -> Result<String, String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let mic = capture(stop, cancel, longest, heard)
            .map_err(|e| format!("The microphone could not be read: {e}"));
        CoUninitialize();
        mic
    }
}

/// The echo canceller on `mic`, if it is wanted and Windows gives one.
/// What came of it is traced, once each time it changes: the microphone
/// is opened again every few minutes.
unsafe fn open_echo(mic: &IMMDevice, devices: &IMMDeviceEnumerator) -> Option<echo::Cancelled> {
    let began = Instant::now();
    let (cancelled, note) = match echo::wanted() {
        false => (
            None,
            "off, HORADRIC_HIRELING_AEC=0: deaf to the voice through speakers".to_string(),
        ),
        true => match echo::Cancelled::open(mic, devices) {
            Ok(c) => {
                let note = format!("on, {}", c.route.word());
                (Some(c), note)
            }
            Err(why) => (
                None,
                format!("none, deaf to the voice through speakers: {why}"),
            ),
        },
    };
    echo_traced(&note);
    if let Ok(mut last) = ECHO_OPENED.lock() {
        *last = Some((cancelled.is_some(), began.elapsed().as_millis() as u64));
    }
    cancelled
}

/// Whether the canceller came up the last time the microphone was opened
/// with one wanted, and how long that took in ms: the plain stream is
/// buffered meanwhile, so it is how late the first sound comes.
static ECHO_OPENED: Mutex<Option<(bool, u64)>> = Mutex::new(None);

/// What [`ECHO_OPENED`] holds, for a sentence's trace.
fn echo_opened() -> Option<(bool, u64)> {
    ECHO_OPENED.lock().ok().and_then(|e| *e)
}

/// Marks the canceller's state in a turn of its own, unless it is what was
/// marked last.
fn echo_traced(note: &str) {
    static LAST: Mutex<String> = Mutex::new(String::new());
    let Ok(mut last) = LAST.lock() else { return };
    if *last == note {
        return;
    }
    *last = note.to_string();
    let turn = trace::new_turn("app", trace::now());
    trace::mark(&turn, trace::ECHO, None, note);
}

/// A stream that hands over no packets this long is dead: shared mode
/// sends one every 10 ms even from a muted microphone.
const NO_PACKETS: Duration = Duration::from_secs(2);

/// Nothing but exact zeros this long, after real sound came, and the
/// stream is taken for dead. A microphone in a quiet room still hisses; a
/// Bluetooth headset whose voice link dropped sends zeros for good.
const FLATLINE: Duration = Duration::from_secs(5);

/// How often the microphone to use is looked up again, to follow a change
/// of Windows' default.
const RECHECK: Duration = Duration::from_secs(2);

/// Reopens in a row that brought not one packet before it gives up and
/// says the microphone could not be read.
const MOST_REOPENS: u32 = 3;

/// Tells a capture stream gone dead from a quiet room, from what it hands
/// over each turn. Pure, so it is tested without a microphone.
#[derive(Default)]
struct Pulse {
    since_packet: Duration,
    flat_for: Duration,
    /// Real sound came on this stream, so zeros now mean it died.
    sounded: bool,
    /// Any packet came on this stream.
    got: bool,
}

impl Pulse {
    /// `step` passed and `chunk` came (empty when no packet did); `moved`
    /// when the microphone to use is no longer this stream's. Why the
    /// stream must be opened again, if it must.
    fn beat(&mut self, step: Duration, chunk: &[f32], moved: bool) -> Option<&'static str> {
        if chunk.is_empty() {
            self.since_packet += step;
        } else {
            self.since_packet = Duration::ZERO;
            self.got = true;
            if chunk.iter().all(|&x| x == 0.0) {
                self.flat_for += step;
            } else {
                self.flat_for = Duration::ZERO;
                self.sounded = true;
            }
        }
        if moved {
            Some("the microphone to use changed")
        } else if self.since_packet >= NO_PACKETS {
            Some("no packets came")
        } else if self.sounded && self.flat_for >= FLATLINE {
            Some("it went flat")
        } else {
            None
        }
    }
}

/// Why the stream was reopened, for the trace and a debug run: a stream
/// that died looks like a pause to the ear, which cannot tell the two.
fn reopened(why: &str, mic: &str) {
    mark_here("mic.reopen", None, why);
    if std::env::var_os("HORADRIC_DEBUG").is_some() {
        eprintln!("horadric: dictate: {mic} reopened, {why}");
    }
}

/// The microphone, opened again whenever its stream dies, until `stop`,
/// `heard` says it is done or `longest` passed, if given. A Bluetooth headset
/// that switches profiles, or a default that moves, leaves a stream that
/// errs, sends nothing or sends zeros; held on to, it stayed deaf until
/// the headset was restarted.
unsafe fn capture(
    stop: &AtomicBool,
    cancel: bool,
    longest: Option<Duration>,
    heard: &mut Heard<'_>,
) -> windows::core::Result<String> {
    let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let began = Instant::now();
    let over = || longest.is_some_and(|l| began.elapsed() >= l);
    let mut chunk = Vec::with_capacity(RATE as usize / 10);
    let mut done = false;
    let mut empty_reopens = 0u32;
    let mut name = "the microphone".to_string();
    let mut first = true;
    loop {
        // The first open fails at once, as before. A reopen can land while
        // a Bluetooth headset is still switching profiles and its endpoint
        // is being rebuilt, so a failed reopen is tried again like a dead
        // stream rather than ending the dictation.
        let opened = microphone(&devices).and_then(|mic| {
            let stream = open_stream(&mic)?;
            Ok((mic, stream))
        });
        let (mic, (client, capture)) = match opened {
            Ok(o) => o,
            Err(e) if first => return Err(e),
            Err(e) => {
                empty_reopens += 1;
                if empty_reopens > MOST_REOPENS {
                    return Err(e);
                }
                reopened(&format!("opening failed: {e}"), &name);
                thread::sleep(Duration::from_millis(200));
                if stop.load(Ordering::Acquire) || over() {
                    return Ok(name);
                }
                continue;
            }
        };
        first = false;
        let id = device_id(&mic);
        name = device_name(&mic).unwrap_or_else(|| "the microphone".to_string());
        let mut pulse = Pulse::default();
        let mut checked = Instant::now();
        let mut last = Instant::now();
        let mut why = None;
        let mut echo = if cancel {
            open_echo(&mic, &devices)
        } else {
            None
        };
        let mut cancelled = Vec::with_capacity(RATE as usize / 10);
        while !done && !stop.load(Ordering::Acquire) && !over() {
            thread::sleep(Duration::from_millis(20));
            chunk.clear();
            let read = drain(&capture, &mut chunk);
            cancelled.clear();
            if let Some(Err(e)) = echo.as_mut().map(|c| c.read(&mut cancelled)) {
                echo = None;
                echo_traced(&format!(
                    "failed, deaf to the voice through speakers again: {e}"
                ));
            }
            // The DSP holds what the microphone heard while nothing
            // played and hands it all over once something does: that is
            // the past, heard already on the plain stream.
            let keep = chunk.len() + ms(40);
            if cancelled.len() > keep {
                cancelled.drain(..cancelled.len() - keep);
            }
            // What came is heard before the stream is given up on: when
            // the default moves mid word, this chunk is real speech.
            if !chunk.is_empty() {
                done = heard(&chunk, echo.as_ref().map(|_| cancelled.as_slice()));
            }
            if let Err(e) = read {
                why = Some(format!("reading failed: {e}"));
                break;
            }
            let moved = checked.elapsed() >= RECHECK && {
                checked = Instant::now();
                microphone(&devices).is_ok_and(|now| device_id(&now) != id)
            };
            let step = last.elapsed();
            last = Instant::now();
            if let Some(w) = pulse.beat(step, &chunk, moved) {
                why = Some(w.to_string());
                break;
            }
        }
        let _ = client.Stop();
        drop(echo);
        let Some(why) = why.filter(|_| !done) else {
            return Ok(name);
        };
        reopened(&why, &name);
        empty_reopens = if pulse.got { 0 } else { empty_reopens + 1 };
        if empty_reopens > MOST_REOPENS {
            return Err(windows::core::Error::new(
                AUDCLNT_E_DEVICE_INVALIDATED,
                format!("{name} stopped sending sound ({why})"),
            ));
        }
        thread::sleep(Duration::from_millis(200));
        if stop.load(Ordering::Acquire) || over() {
            return Ok(name);
        }
    }
}

/// A shared mode stream on `mic` at [`RATE`], mono floats, started.
unsafe fn open_stream(
    mic: &IMMDevice,
) -> windows::core::Result<(IAudioClient, IAudioCaptureClient)> {
    let client: IAudioClient = mic.Activate(CLSCTX_ALL, None)?;
    let format = WAVEFORMATEX {
        // WAVE_FORMAT_IEEE_FLOAT.
        wFormatTag: 3,
        nChannels: 1,
        nSamplesPerSec: RATE,
        nAvgBytesPerSec: RATE * 4,
        nBlockAlign: 4,
        wBitsPerSample: 32,
        cbSize: 0,
    };
    // A second of buffer, in 100 ns units; it is drained every 20 ms.
    client.Initialize(
        AUDCLNT_SHAREMODE_SHARED,
        AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
        10_000_000,
        0,
        &format,
        None,
    )?;
    let capture: IAudioCaptureClient = client.GetService()?;
    client.Start()?;
    Ok((client, capture))
}

/// Every packet waiting in `capture`, appended to `chunk`.
unsafe fn drain(capture: &IAudioCaptureClient, chunk: &mut Vec<f32>) -> windows::core::Result<()> {
    while capture.GetNextPacketSize()? > 0 {
        let mut data = std::ptr::null_mut();
        let (mut frames, mut flags) = (0u32, 0u32);
        capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
        if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
            chunk.extend(std::iter::repeat_n(0.0, frames as usize));
        } else {
            chunk.extend_from_slice(std::slice::from_raw_parts(
                data.cast::<f32>(),
                frames as usize,
            ));
        }
        capture.ReleaseBuffer(frames)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translating_keeps_only_a_model_that_can() {
        assert_eq!(translating_model(Model::SmallEn), Model::Small);
        assert_eq!(translating_model(Model::LargeEn), Model::Small);
        assert_eq!(translating_model(Model::Turbo), Model::Small);
        assert_eq!(translating_model(Model::Small), Model::Small);
        let v = saved_voice(Some("whisper-large-v3-turbo"), Some("da"), true);
        assert_eq!((v.model, v.translate), (Model::Small, true));
        // English is no language to translate from, and the old model
        // comes back when translating goes off.
        let e = Voice {
            model: Model::LargeEn,
            language: Language::English,
            translate: false,
        };
        let (on, before) = with_translate(e, true, None);
        assert_eq!((on.model, on.language), (Model::Small, Language::Danish));
        assert_eq!(before, Some(Model::LargeEn));
        let (off, before) = with_translate(on, false, before);
        assert_eq!(
            (off.model, off.translate, before),
            (Model::LargeEn, false, None)
        );
        assert_eq!(
            saved_voice(Some("whisper-large-v3-turbo"), None, false).model,
            Model::Turbo
        );
    }

    /// `secs` of a tone `loud` RMS, in 20 ms chunks as WASAPI gives them.
    fn sound(loud: f32, secs: f32) -> Vec<Vec<f32>> {
        let amp = loud * std::f32::consts::SQRT_2;
        let n = (secs * RATE as f32) as usize;
        let all: Vec<f32> = (0..n).map(|i| (i as f32 * 0.3).sin() * amp).collect();
        all.chunks(ms(20)).map(<[f32]>::to_vec).collect()
    }

    /// The phrases `ear` cuts from the stretches heard from sample `at`
    /// on, and where they end.
    fn hear(ear: &mut Ear, mut at: usize, parts: &[(f32, f32)]) -> (Vec<Range<usize>>, usize) {
        let mut cuts = Vec::new();
        for &(loud, secs) in parts {
            for c in sound(loud, secs) {
                cuts.extend(ear.hear(at, &c));
                at += c.len();
            }
        }
        (cuts, at)
    }

    #[test]
    fn a_pause_ends_a_phrase() {
        let mut ear = Ear::default();
        let (cuts, end) = hear(
            &mut ear,
            0,
            &[(0.001, 1.0), (0.1, 2.0), (0.001, 1.0), (0.1, 1.0)],
        );
        assert_eq!(cuts.len(), 1);
        // The silence before it is kept short, and a little after it.
        assert_eq!(cuts[0].start, ms(1000) - LEAD);
        assert_eq!(cuts[0].end, ms(3000) + TAIL);
        // The second phrase is still being spoken.
        assert!(ear.voiced);
        assert!(ear.rest(end).start >= cuts[0].end);
    }

    #[test]
    fn a_breath_does_not() {
        let mut ear = Ear::default();
        let (cuts, _) = hear(&mut ear, 0, &[(0.1, 1.0), (0.001, 0.3), (0.1, 1.0)]);
        assert!(cuts.is_empty());
    }

    #[test]
    fn a_long_phrase_is_cut_anyway() {
        let mut ear = Ear::default();
        // Words with a dip between them, as speech has, never a pause.
        let words: Vec<(f32, f32)> = (0..60).flat_map(|_| [(0.1, 0.3), (0.02, 0.1)]).collect();
        let (cuts, _) = hear(&mut ear, 0, &words);
        assert_eq!(cuts.len(), 1);
        assert!(cuts[0].len() >= LONGEST_PHRASE);
    }

    #[test]
    fn steady_noise_is_not_speech() {
        let mut ear = Ear::default();
        hear(&mut ear, 0, &[(0.004, 3.0)]);
        assert!(!ear.spoke);
        assert!(ear
            .why_nothing("Mic")
            .is_some_and(|w| w.starts_with("Heard no speech")));
    }

    #[test]
    fn a_dead_line_is_told_from_a_quiet_room() {
        let mut ear = Ear::default();
        hear(&mut ear, 0, &[(0.0, 2.0)]);
        assert!(ear
            .why_nothing("Line In")
            .is_some_and(|w| w.starts_with("No sound came from Line In")));
    }

    #[test]
    fn fifteen_quiet_seconds_end_it() {
        let mut ear = Ear::default();
        let (_, end) = hear(&mut ear, 0, &[(0.1, 1.0), (0.001, 10.0)]);
        assert!(!ear.hushed(end));
        let (_, end) = hear(&mut ear, end, &[(0.001, 6.0)]);
        assert!(ear.hushed(end));
    }

    #[test]
    fn the_tail_starts_at_a_word() {
        assert_eq!(tail("short", 10), "short");
        assert_eq!(tail("one two three four", 9), "…four");
    }

    #[test]
    fn two_drafts_settle_the_words_they_share() {
        assert_eq!(agreed("", "move the panes"), "");
        assert_eq!(agreed("move the pan", "move the panes to"), "move the");
        assert_eq!(
            agreed("move the panes to", "move the panes to the left"),
            "move the panes to"
        );
        // The newest last word may be cut off, so it never settles.
        assert_eq!(agreed("move the", "move the"), "move");
        let mut take = Take::default();
        take.drafted("open the".into());
        take.drafted("open the sett".into());
        assert_eq!(take.settled, "open the");
        // A worse draft takes back nothing already settled.
        take.drafted("often".into());
        assert_eq!(take.settled, "open the");
        take.phrase_done("open the settings.");
        assert_eq!(
            (take.said.as_str(), take.settled.as_str()),
            ("open the settings.", "")
        );
    }

    #[test]
    fn a_tick_is_short_quiet_and_ends_in_silence() {
        let s = tick_samples(1320.0);
        assert!(s.len() < crate::loot::RATE as usize / 10);
        let loudest = s.iter().map(|v| v.unsigned_abs()).max().unwrap();
        assert!(loudest < i16::MAX as u16 / 6, "{loudest}");
        assert!(s.last().unwrap().unsigned_abs() < 200);
    }

    #[test]
    fn a_dead_stream_is_told_from_a_quiet_room() {
        let step = Duration::from_millis(20);
        let hiss = vec![0.001f32; ms(20)];
        let zeros = vec![0.0f32; ms(20)];
        // A quiet room hisses for a minute and is never reopened.
        let mut pulse = Pulse::default();
        assert!((0..3000).all(|_| pulse.beat(step, &hiss, false).is_none()));
        // Zeros from the start are a muted microphone, left alone.
        let mut pulse = Pulse::default();
        assert!((0..3000).all(|_| pulse.beat(step, &zeros, false).is_none()));
        // Sound, then zeros for good: a headset's voice link dropped.
        let mut pulse = Pulse::default();
        pulse.beat(step, &hiss, false);
        let flat = (1..=1000).find(|_| pulse.beat(step, &zeros, false).is_some());
        assert_eq!(flat, Some(250));
        // No packets at all for two seconds.
        let mut pulse = Pulse::default();
        pulse.beat(step, &hiss, false);
        let none = (1..=1000).find(|_| pulse.beat(step, &[], false).is_some());
        assert_eq!(none, Some(100));
        // A late packet keeps it alive.
        let mut pulse = Pulse::default();
        for _ in 0..90 {
            pulse.beat(step, &[], false);
        }
        assert!(pulse.beat(step, &hiss, false).is_none());
        assert!(pulse.beat(step, &[], false).is_none());
        // A new default is followed at once.
        assert!(Pulse::default().beat(step, &hiss, true).is_some());
    }

    #[test]
    fn phrases_join_with_one_space() {
        assert_eq!(join("", " hello "), "hello");
        assert_eq!(join("hello", ""), "hello");
        assert_eq!(join("hello", "world"), "hello world");
    }
}
