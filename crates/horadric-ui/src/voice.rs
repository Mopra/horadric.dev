//! The Hireling's voice (docs/plan/skydive.md step 9): Phonon, a neural
//! voice run here ([`horadric_memory::phonon`]), for English once its
//! model is fetched ([`fetch`]), and Windows' own speech synthesis, the
//! OneCore voices through `Windows.Media.SpeechSynthesis`, for Danish,
//! until then, and whenever Phonon fails. Each sentence is made on one
//! thread and played on another, so the next is made while this one is
//! heard; Phonon's comes in 80 ms pieces, played as they are made. What
//! is said and how it is cut into sentences is the pure
//! `horadric_core::speak_split`, and how Phonon is told to say it
//! `horadric_core::speak_text`.
//!
//! Played through WASAPI, not `PlaySound` as the loot sounds and the
//! microphone's ticks are. `PlaySound` has one sound per process, so a
//! tick would cut a sentence off; it cannot say when its first sample
//! went out (the latency the plan measures) or when the last was heard
//! (the microphone must not take the voice for a command); and it cannot
//! be cut mid sentence from another thread. The microphone already reads
//! through the same `IAudioClient`.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{LazyLock, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use horadric_core::hireling_trace::mark_here;
use horadric_core::speak_split::{self, Engine, Feed, Lang, Pcm, VoiceInfo, VoiceSetting};
use horadric_core::speak_text;
use horadric_memory::phonon::{self, Speaker};
use horadric_memory::speech::words;
use windows::core::HSTRING;
use windows::Media::SpeechSynthesis::{
    SpeechAppendedSilence, SpeechPunctuationSilence, SpeechSynthesizer, VoiceInformation,
};
use windows::Storage::Streams::{Buffer, DataReader, InputStreamOptions};
use windows::Win32::Media::Audio::{
    eConsole, eRender, IAudioClient, IAudioRenderClient, IMMDeviceEnumerator, MMDeviceEnumerator,
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, WAVEFORMATEX,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED,
};

pub mod fetch;

/// Phonon's sound as it is played: 16 bit mono at 24 kHz, which Windows
/// converts to the device's rate as it does the synthesizer's.
const PHONON_PCM: Pcm = Pcm {
    channels: 1,
    rate: phonon::RATE,
    bits: 16,
};

/// Short sentences a reply often begins with, made ahead in [`warm`] in
/// Phonon's voice so they sound at once and in the same voice as what
/// follows.
const CUES: [&str; 6] = [
    "On it.",
    "Done.",
    "Okay.",
    "Got it.",
    "Sure.",
    "One moment.",
];

/// How long after the last sample the voice still counts as speaking:
/// the room's echo and the microphone's own buffering.
const ECHO: Duration = Duration::from_millis(250);

/// A stream paused this long after a full stop has likely ended its reply,
/// so the last sentence is spoken without waiting for more.
const PAUSE: Duration = Duration::from_millis(300);

/// A stream silent this long is over: the next text begins a new reply,
/// with its own count of sentences, and a hush from [`stop`] is lifted.
const IDLE: Duration = Duration::from_millis(1500);

/// The device's buffer, in 100 ns units. Short so a stop is heard at once.
const BUFFER: i64 = 1_500_000;

static ON: AtomicBool = AtomicBool::new(true);

/// Moved on by [`stop`]: what was queued or made before it is dropped.
static ROUND: AtomicU64 = AtomicU64::new(0);

/// Held by [`stop`] while it moves [`ROUND`] on and tells the phone, and
/// by the playing thread while it checks the round and sends a frame: a
/// frame checked before a stop and sent after it would play stale words.
static SENDING: Mutex<()> = Mutex::new(());

/// Whether frames went to the phone since its last stop. A hush comes from
/// the phone, the orb and the app at once; the phone is told only once.
static SENT: AtomicBool = AtomicBool::new(false);

/// Sentences queued, being made or being heard.
static PENDING: AtomicUsize = AtomicUsize::new(0);

/// Of [`PENDING`], the warm ups, which make no sound: the microphone must
/// not go deaf while the voice loads at the orb's summons, which is when
/// the human starts to speak.
static WARMING: AtomicUsize = AtomicUsize::new(0);

/// How loud what is heard now is, 0 to 1, as `f32` bits: the orb's cube
/// moves with the voice.
static LEVEL: AtomicU32 = AtomicU32::new(0);

/// When the last sentence stopped sounding.
static QUIET_SINCE: Mutex<Option<Instant>> = Mutex::new(None);

static SETTING: LazyLock<Mutex<VoiceSetting>> = LazyLock::new(Default::default);

/// The reply being streamed in, and when its last text came.
static FEED: LazyLock<Mutex<(Feed, Option<Instant>)>> = LazyLock::new(Default::default);

/// The first sentence's timing since [`measure`] last cleared it.
static HEARD: Mutex<Option<Timing>> = Mutex::new(None);

/// Why the voice could not speak, the last time it could not.
static FAULT: Mutex<Option<String>> = Mutex::new(None);

static WORK: OnceLock<Sender<Job>> = OnceLock::new();

/// How fast Phonon renders here, as `f64` bits, 0 until measured.
static SPEED: AtomicU64 = AtomicU64::new(0);

/// Why Phonon would not load or run this time, if it would not.
static BROKEN: Mutex<Option<String>> = Mutex::new(None);

/// How long a sentence took, from the call that asked for it.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// Until its WAV, or Phonon's first piece, was made.
    pub made: Duration,
    /// Until its first sample was handed to the sound device.
    pub heard: Duration,
    pub engine: &'static str,
}

enum Job {
    Say {
        text: String,
        round: u64,
        asked: Instant,
    },
    /// Loads the synthesizer's voice and opens the device, unheard, so
    /// the first real sentence does not pay for either.
    Warm,
}

/// Sound to play: a whole sentence from Windows, a piece of one from
/// Phonon.
struct Clip {
    pcm: Pcm,
    data: Vec<u8>,
    round: u64,
    asked: Instant,
    made: Duration,
    warm: bool,
    /// More of the same sentence follows, so the device plays on rather
    /// than drain and stop. Each sentence ends with one clip without.
    more: bool,
    /// The sentence's first sound, whose going out is its first audio.
    first: bool,
    engine: &'static str,
}

/// Speaks `text` as one sentence, after any queued before it.
pub fn speak(text: &str) {
    if !on() {
        return;
    }
    if let Some(s) = speak_split::clean(text) {
        queue(s);
    }
}

/// Takes the next piece of a streamed reply, and speaks each sentence the
/// moment it is complete. Only the first [`speak_split::MOST`] of a reply
/// are spoken. A pause in the stream ends the reply on its own; call
/// [`feed_end`] when the caller knows sooner.
pub fn feed(chunk: &str) {
    if !on() {
        return;
    }
    let sentences = {
        let Ok(mut f) = FEED.lock() else { return };
        f.1 = Some(Instant::now());
        f.0.push(chunk)
    };
    for s in sentences {
        queue(s);
    }
}

/// The streamed reply is over: its last sentence is spoken even without
/// a full stop, and the next [`feed`] begins a new reply.
pub fn feed_end() {
    let sentences = match FEED.lock() {
        Ok(mut f) => {
            f.1 = None;
            f.0.finish()
        }
        Err(_) => return,
    };
    if on() {
        for s in sentences {
            queue(s);
        }
    }
}

/// Cuts speech off at once, and the rest of the reply being streamed. A
/// [`speak`] after it is heard: "On it" after the talk key.
pub fn stop() {
    let sink = sink();
    {
        let _sending = SENDING.lock().unwrap_or_else(|e| e.into_inner());
        ROUND.fetch_add(1, Ordering::AcqRel);
        // The phone holds what it was sent ahead, which only it can drop.
        if let Some(sink) = sink.filter(|_| SENT.swap(false, Ordering::AcqRel)) {
            sink(Sound::Stop);
        }
    }
    if let Ok(mut f) = FEED.lock() {
        // Only a reply being streamed is hushed: a hush with none would
        // last into the next reply, whose end is what lifts it.
        if f.1.is_some() {
            f.0.hush();
        }
    }
}

/// The switch on the orb. Off stops what is being said.
pub fn set_on(on: bool) {
    ON.store(on, Ordering::Relaxed);
    if !on {
        stop();
    }
}

pub fn is_on() -> bool {
    ON.load(Ordering::Relaxed)
}

/// Whether the voice speaks: the orb's switch, or a phone talking with the
/// Hireling, whose human came for its voice whatever the PC's switch says.
fn on() -> bool {
    ON.load(Ordering::Relaxed) || elsewhere()
}

/// The rate the voice goes to a phone at: Phonon's own, so its pieces go
/// as they are made.
pub const PHONE_RATE: u32 = 24_000;

/// Samples in one frame to a phone: 80 ms, Phonon's piece.
const PHONE_FRAME: usize = PHONE_RATE as usize * 80 / 1000;

/// How far ahead of the phone's playing the frames may go. Enough to ride
/// out the network's jitter, short enough that a hush leaves little said
/// after it and that [`speaking`] ends near when the phone falls silent.
const PHONE_LEAD: Duration = Duration::from_millis(300);

/// What goes to the phone instead of the PC's speakers.
pub enum Sound {
    /// [`PHONE_FRAME`] samples, the last of a sentence fewer: 16 bit mono
    /// at [`PHONE_RATE`].
    Frame(Vec<i16>),
    /// A sentence was said whole.
    End,
    /// What was sent is cut: the phone drops what it still holds.
    Stop,
}

pub type Sink = std::sync::Arc<dyn Fn(Sound) + Send + Sync>;

/// While a phone talks with the Hireling, its voice goes there and only
/// there (decided 2026-12-20): the PC stays silent.
static SINK: Mutex<Option<Sink>> = Mutex::new(None);

/// Sends the voice to `sink`, or back to the PC's speakers with None.
/// What was being said stops either way: half a sentence in one place and
/// the rest in another says nothing whole.
pub fn set_sink(sink: Option<Sink>) {
    stop();
    if let Ok(mut s) = SINK.lock() {
        *s = sink;
    }
}

fn sink() -> Option<Sink> {
    SINK.lock().ok().and_then(|s| s.clone())
}

/// Whether the voice plays on a phone, not here: the PC makes no sound of
/// the Hireling's then, its microphone's ticks neither.
pub fn elsewhere() -> bool {
    SINK.lock().is_ok_and(|s| s.is_some())
}

/// A clip's sound as a phone takes it: 16 bit mono at [`PHONE_RATE`], its
/// channels averaged and its rate moved by straight lines between samples,
/// which for speech is clean enough. Empty for anything but 16 bit.
fn for_phone(pcm: Pcm, data: &[u8]) -> Vec<i16> {
    if pcm.bits != 16 || pcm.channels == 0 || pcm.rate == 0 {
        return Vec::new();
    }
    let channels = usize::from(pcm.channels);
    let mono: Vec<f32> = data
        .chunks_exact(pcm.frame())
        .map(|f| {
            let sum: i32 = (f.as_chunks::<2>().0.iter())
                .map(|b| i32::from(i16::from_le_bytes(*b)))
                .sum();
            sum as f32 / channels as f32
        })
        .collect();
    if pcm.rate == PHONE_RATE {
        return mono.iter().map(|x| *x as i16).collect();
    }
    let Some(last) = mono.len().checked_sub(1) else {
        return Vec::new();
    };
    let step = f64::from(pcm.rate) / f64::from(PHONE_RATE);
    let n = (mono.len() as f64 / step).floor() as usize;
    (0..n)
        .map(|i| {
            let at = i as f64 * step;
            let j = (at.floor() as usize).min(last);
            let k = (j + 1).min(last);
            let t = (at - j as f64) as f32;
            (mono[j] + (mono[k] - mono[j]) * t).round() as i16
        })
        .collect()
}

/// The voice on its way to a phone, on the playing thread.
struct Far {
    /// The round its frames belong to: a stop throws the rest away.
    round: u64,
    /// When the phone will have played all that was sent, as near as can
    /// be told from here.
    clock: Instant,
    /// The start of a frame not yet full, which the next piece fills.
    held: Vec<i16>,
}

impl Far {
    fn new() -> Self {
        Far {
            round: ROUND.load(Ordering::Acquire),
            clock: Instant::now(),
            held: Vec::new(),
        }
    }

    /// Sends `clip` to `sink`, frame by frame, no further ahead of the
    /// phone than [`PHONE_LEAD`]. The sentence's last clip is sent whole
    /// and waited out, so [`speaking`] holds until the phone falls silent.
    fn send(&mut self, sink: &Sink, clip: &Clip) {
        if self.round != clip.round {
            *self = Far::new();
            self.round = clip.round;
        }
        let mut pcm = std::mem::take(&mut self.held);
        pcm.extend(for_phone(clip.pcm, &clip.data));
        let mut frames = pcm.chunks(PHONE_FRAME).peekable();
        let mut first = clip.first;
        while let Some(frame) = frames.next() {
            let last = frames.peek().is_none();
            if last && clip.more && frame.len() < PHONE_FRAME {
                self.held = frame.to_vec();
                break;
            }
            if !self.wait_until(PHONE_LEAD, clip.round) {
                return;
            }
            if std::mem::take(&mut first) {
                heard(clip);
            }
            let rms = (frame.iter().map(|x| f32::from(*x).powi(2)).sum::<f32>()
                / frame.len().max(1) as f32)
                .sqrt()
                / 32768.0;
            let frame_out = frame.to_vec();
            {
                // The wait above may have passed just before a stop.
                let _sending = SENDING.lock().unwrap_or_else(|e| e.into_inner());
                if ROUND.load(Ordering::Acquire) != clip.round {
                    LEVEL.store(0, Ordering::Relaxed);
                    return;
                }
                LEVEL.store(((rms * 5.0).sqrt().min(1.0)).to_bits(), Ordering::Relaxed);
                SENT.store(true, Ordering::Release);
                sink(Sound::Frame(frame_out));
            }
            let now = Instant::now();
            let long =
                Duration::from_micros(frame.len() as u64 * 1_000_000 / u64::from(PHONE_RATE));
            self.clock = self.clock.max(now) + long;
        }
        if !clip.more {
            {
                let _sending = SENDING.lock().unwrap_or_else(|e| e.into_inner());
                if ROUND.load(Ordering::Acquire) != clip.round {
                    LEVEL.store(0, Ordering::Relaxed);
                    return;
                }
                sink(Sound::End);
            }
            if self.wait_until(Duration::ZERO, clip.round) {
                // The phone played it all: a stop now has nothing to drop.
                let _sending = SENDING.lock().unwrap_or_else(|e| e.into_inner());
                if ROUND.load(Ordering::Acquire) == clip.round {
                    SENT.store(false, Ordering::Release);
                }
            }
            LEVEL.store(0, Ordering::Relaxed);
        }
    }

    /// Waits until the phone is no more than `lead` behind what was sent.
    /// False when a stop came meanwhile.
    fn wait_until(&self, lead: Duration, round: u64) -> bool {
        loop {
            if ROUND.load(Ordering::Acquire) != round {
                LEVEL.store(0, Ordering::Relaxed);
                return false;
            }
            if self.clock.saturating_duration_since(Instant::now()) <= lead {
                return true;
            }
            thread::sleep(Duration::from_millis(5));
        }
    }
}

/// Whether the voice is speaking or about to, or was a moment ago: the
/// microphone takes nothing it hears then as a command.
pub fn speaking() -> bool {
    PENDING.load(Ordering::Acquire) > WARMING.load(Ordering::Acquire)
        || QUIET_SINCE
            .lock()
            .ok()
            .and_then(|q| *q)
            .is_some_and(|t| t.elapsed() < ECHO)
}

/// How loud the voice is this moment, 0 to 1: silent when it says
/// nothing.
pub fn level() -> f32 {
    f32::from_bits(LEVEL.load(Ordering::Relaxed))
}

/// The loudness of 20 ms of `clip` from frame `from`, 0 to 1. Only 16 bit
/// samples, the synthesizer's; its first channel is enough.
fn loudness(clip: &Clip, from: usize) -> f32 {
    let pcm = clip.pcm;
    if pcm.bits != 16 {
        return 0.0;
    }
    let frame = pcm.frame();
    let n = (pcm.rate as usize / 50).max(1);
    let (mut sum, mut count) = (0.0f32, 0usize);
    for i in from..from + n {
        let Some(b) = clip.data.get(i * frame..i * frame + 2) else {
            break;
        };
        let x = i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0;
        sum += x * x;
        count += 1;
    }
    if count == 0 {
        return 0.0;
    }
    // Speech sits near a tenth of full scale: lifted so a voice moves the
    // cube well and a shout does not leave the scale.
    ((sum / count as f32).sqrt() * 5.0).sqrt().min(1.0)
}

/// The settings as saved, read at start.
pub fn use_setting(setting: VoiceSetting) {
    ON.store(setting.on, Ordering::Relaxed);
    if let Ok(mut s) = SETTING.lock() {
        *s = setting;
    }
}

/// The settings to save.
pub fn setting() -> VoiceSetting {
    let mut s = SETTING.lock().map(|s| s.clone()).unwrap_or_default();
    s.on = ON.load(Ordering::Relaxed);
    s
}

/// Speaks with voice `id` from the next sentence on, None for Windows'
/// default. Either way a sentence in another language gets a voice for it.
pub fn set_voice(id: Option<String>) {
    if let Ok(mut s) = SETTING.lock() {
        s.voice = id;
    }
}

/// The speaking rate, 1 for normal, from the next sentence on.
pub fn set_rate(rate: f64) {
    if let Ok(mut s) = SETTING.lock() {
        s.rate = rate;
    }
}

/// An installed voice, for the Settings row.
#[derive(Debug, Clone)]
pub struct Voice {
    pub id: String,
    pub name: String,
    pub language: String,
}

/// The speeds the Settings window offers, by name.
pub const SPEEDS: [(&str, f64); 5] = [
    ("Slow", 0.8),
    ("Normal", 1.0),
    ("Quick", 1.25),
    ("Quicker", 1.5),
    ("Fast", 2.0),
];

/// The place in [`SPEEDS`] nearest `rate`.
pub fn speed_at(rate: f64) -> usize {
    let off = |i: usize| (SPEEDS[i].1 - rate).abs();
    (0..SPEEDS.len())
        .min_by(|a, b| off(*a).total_cmp(&off(*b)))
        .unwrap_or(1)
}

/// The voices last listed, for the Settings row's name without asking
/// Windows at every redraw.
static KNOWN: Mutex<Option<Vec<Voice>>> = Mutex::new(None);

/// What makes the voice from the next sentence on. Phonon is fetched if
/// it is wanted and not here.
pub fn set_engine(engine: Engine) {
    if let Ok(mut s) = SETTING.lock() {
        s.engine = engine;
    }
    if engine != Engine::Windows && is_on() {
        fetch::consider();
    }
}

/// Whether the voice list in Settings is Phonon's: Phonon is wanted and
/// can run here, fetched or not yet.
fn lists_phonon() -> bool {
    setting().engine != Engine::Windows && horadric_memory::parakeet::has_runtime()
}

/// The Engine row in Settings: the choice, and for Phonon how it stands.
pub fn engine_label() -> String {
    let s = setting();
    let mb = phonon::download_size() / 1_000_000;
    let name = s.engine.label();
    if s.engine == Engine::Windows {
        return "Windows' own voices".into();
    }
    if !horadric_memory::parakeet::has_runtime() {
        return format!("{name}, Windows, ONNX Runtime is not beside Horadric");
    }
    match fetch::state() {
        fetch::State::Fetching(got) => {
            return format!(
                "{name}, Windows until Phonon is here, {} of {mb} MB",
                got / 1_000_000
            );
        }
        fetch::State::Failed(_) => {
            return format!(
                "{name}, Windows; Phonon's fetch failed and tries again at the next start"
            );
        }
        _ => {}
    }
    if !fetch::present() {
        return format!("{name}, Phonon is fetched when the voice first speaks, {mb} MB");
    }
    if BROKEN.lock().ok().and_then(|b| b.clone()).is_some() {
        return format!("{name}, Windows; Phonon would not run this time");
    }
    match speed() {
        Some(x) if s.engine == Engine::Auto && x < speak_split::KEEPS_UP => {
            format!("Automatic, Windows; Phonon renders only {x:.1} times real time here")
        }
        Some(x) => format!("{name}, Phonon, {x:.0} times real time here; Danish with Windows"),
        None => format!("{name}, Phonon; Danish with Windows"),
    }
}

/// How fast Phonon renders here, once measured.
fn speed() -> Option<f64> {
    let x = f64::from_bits(SPEED.load(Ordering::Relaxed));
    (x > 0.0).then_some(x)
}

/// The voices the Settings row lists, and the one picked: Phonon's while
/// it is the engine, else Windows' own.
pub fn voice_choices() -> (Vec<String>, usize) {
    if lists_phonon() {
        let now = phonon::voice(setting().natural.as_deref()).id;
        let labels = phonon::VOICES
            .iter()
            .map(|v| format!("{}, {}", v.name, v.about))
            .collect();
        let at = phonon::VOICES.iter().position(|v| v.id == now).unwrap_or(0);
        return (labels, at);
    }
    let (voices, _) = voices();
    let now = setting().voice;
    let at = now
        .and_then(|id| voices.iter().position(|v| v.id == id))
        .map_or(0, |i| i + 1);
    let labels = std::iter::once("Windows default".to_string())
        .chain(voices.into_iter().map(|v| v.name))
        .collect();
    (labels, at)
}

/// The voice at `i` in [`voice_choices`].
pub fn pick_voice(i: usize) {
    if lists_phonon() {
        if let Some(v) = phonon::VOICES.get(i) {
            if let Ok(mut s) = SETTING.lock() {
                s.natural = Some(v.id.to_string());
            }
            // Its voice prompt and cues are made now, not at its first word.
            warm();
        }
        return;
    }
    let (voices, _) = voices();
    set_voice(
        i.checked_sub(1)
            .and_then(|i| voices.get(i))
            .map(|v| v.id.clone()),
    );
}

/// The name of the voice it speaks with, as the Settings row shows it.
pub fn voice_label() -> String {
    if lists_phonon() {
        let v = phonon::voice(setting().natural.as_deref());
        return format!("{}, {}", v.name, v.about);
    }
    let Some(id) = setting().voice else {
        return "Windows default".into();
    };
    let known = KNOWN.lock().ok().and_then(|k| k.clone());
    let known = known.unwrap_or_else(|| voices().0);
    (known.iter())
        .find(|v| v.id == id)
        .map_or("A voice no longer installed".into(), |v| v.name.clone())
}

/// The voices installed, and Windows' default by its id. On a thread of
/// its own, since COM there is ours to set up whatever the caller's
/// thread has done with it.
pub fn voices() -> (Vec<Voice>, Option<String>) {
    thread::spawn(|| unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let mut out = Vec::new();
        if let Ok(all) = SpeechSynthesizer::AllVoices() {
            for v in &all {
                out.push(Voice {
                    id: v.Id().map(|h| h.to_string()).unwrap_or_default(),
                    name: v.DisplayName().map(|h| h.to_string()).unwrap_or_default(),
                    language: v.Language().map(|h| h.to_string()).unwrap_or_default(),
                });
            }
        }
        let default = SpeechSynthesizer::DefaultVoice()
            .and_then(|v| v.Id())
            .ok()
            .map(|h| h.to_string());
        (out, default)
    })
    .join()
    .map(|(out, default)| {
        if let Ok(mut k) = KNOWN.lock() {
            *k = Some(out.clone());
        }
        (out, default)
    })
    .unwrap_or_default()
}

/// Starts the voice's threads and loads what the first sentence needs,
/// so it is heard as soon as it can be. Worth calling when the orb shows.
pub fn warm() {
    WARMING.fetch_add(1, Ordering::AcqRel);
    PENDING.fetch_add(1, Ordering::AcqRel);
    if work().send(Job::Warm).is_err() {
        done(true);
    }
}

/// A job is over, made or dropped: heard, or a warm up.
fn done(warm: bool) {
    // PENDING first: between the two, more warming than pending reads as
    // quiet, which it is, where the other order would read as speaking.
    PENDING.fetch_sub(1, Ordering::AcqRel);
    if warm {
        WARMING.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Speaks `text` after warming up and waits for it to end: how long it
/// took to be made and to be heard. For `horadric hireling say`, with
/// `engine` in place of the saved one.
pub fn measure(text: &str, engine: Engine) -> Result<Timing, String> {
    if let Ok(mut s) = SETTING.lock() {
        s.engine = engine;
    }
    warm();
    settle(Duration::from_secs(20))?;
    if let Ok(mut h) = HEARD.lock() {
        *h = None;
    }
    speak(text);
    settle(Duration::from_secs(60))?;
    HEARD.lock().ok().and_then(|h| *h).ok_or_else(|| {
        FAULT
            .lock()
            .ok()
            .and_then(|f| f.clone())
            .unwrap_or_else(|| "nothing was heard".into())
    })
}

/// A sentence made without being played, for `horadric hireling say
/// --out`.
pub struct Render {
    pub pcm: Pcm,
    pub data: Vec<u8>,
    /// What the engine was given.
    pub said: String,
    /// Until the first sound was made.
    pub first: Duration,
    /// Until all of it was.
    pub took: Duration,
    pub engine: &'static str,
}

impl Render {
    /// How long it sounds.
    pub fn length(&self) -> Duration {
        let frames = self.data.len() / self.pcm.frame().max(1);
        Duration::from_secs_f64(frames as f64 / self.pcm.rate as f64)
    }
}

/// Makes `text` with `engine` (Phonon or Windows) without playing it, the
/// model loaded and warmed first so the timing is a sentence's own. A
/// `voice` file is Phonon's voice in place of the one set.
pub fn render(
    text: &str,
    engine: Engine,
    voice: Option<&std::path::Path>,
) -> Result<Render, String> {
    let cleaned = speak_split::clean(text).ok_or("there is nothing to say")?;
    let setting = setting();
    if engine == Engine::Windows {
        let said = cleaned.clone();
        return thread::spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            let mut maker = Maker::new().map_err(|e| e.to_string())?;
            maker.make("Ready.").map_err(|e| e.to_string())?;
            let began = Instant::now();
            let (pcm, data) = maker.make(&said).map_err(|e| e.to_string())?;
            let took = began.elapsed();
            Ok(Render {
                pcm,
                data,
                said,
                first: took,
                took,
                engine: "windows",
            })
        })
        .join()
        .map_err(|_| "the synthesizer's thread failed".to_string())?;
    }
    let models = fetch::models().ok_or("there is no state folder")?;
    if !phonon::is_fetched(&models) {
        return Err("Phonon's model is not fetched".into());
    }
    let mut speaker = Speaker::load(&models.join(phonon::FOLDER))?;
    match voice {
        Some(path) => speaker.use_voice_file(&path.display().to_string(), path)?,
        None => speaker.use_voice(phonon::voice(setting.natural.as_deref()).id)?,
    }
    speaker.warm()?;
    let said = speak_text::english(&cleaned);
    let options = phonon::Options {
        rate: setting.rate() as f32,
        ..Default::default()
    };
    let mut pcm = Vec::new();
    let made = speaker.say(&said, &options, &|| false, &mut |p| {
        pcm.extend_from_slice(p)
    })?;
    Ok(Render {
        pcm: PHONON_PCM,
        data: sixteen_bit(&pcm),
        said,
        first: made.first.unwrap_or(made.took),
        took: made.took,
        engine: "phonon",
    })
}

/// Samples from -1 to 1 as 16 bit little endian PCM.
fn sixteen_bit(pcm: &[f32]) -> Vec<u8> {
    pcm.iter()
        .flat_map(|x| ((x.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_le_bytes())
        .collect()
}

/// Waits until nothing is queued or sounding.
fn settle(longest: Duration) -> Result<(), String> {
    let began = Instant::now();
    while PENDING.load(Ordering::Acquire) > 0 {
        if began.elapsed() > longest {
            return Err("the voice did not finish".into());
        }
        thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

fn queue(text: String) {
    mark_here("voice.text", Some(text.len() as u64), "");
    PENDING.fetch_add(1, Ordering::AcqRel);
    let job = Job::Say {
        text,
        round: ROUND.load(Ordering::Acquire),
        asked: Instant::now(),
    };
    if work().send(job).is_err() {
        PENDING.fetch_sub(1, Ordering::AcqRel);
    }
}

fn work() -> &'static Sender<Job> {
    WORK.get_or_init(|| {
        let (jobs, job_rx) = mpsc::channel();
        let (clips, clip_rx) = mpsc::channel();
        let _ = thread::Builder::new()
            .name("voice-make".into())
            .spawn(move || make_loop(job_rx, clips));
        let _ = thread::Builder::new()
            .name("voice-play".into())
            .spawn(move || play_loop(clip_rx));
        jobs
    })
}

fn fault(what: String) {
    if std::env::var_os("HORADRIC_DEBUG").is_some() {
        eprintln!("horadric: voice: {what}");
    }
    if let Ok(mut f) = FAULT.lock() {
        *f = Some(what);
    }
}

/// Ends a streamed reply that has gone quiet: see [`PAUSE`] and [`IDLE`].
fn tend_feed() {
    let sentences = {
        let Ok(mut f) = FEED.lock() else { return };
        let Some(at) = f.1 else { return };
        let quiet = at.elapsed();
        if quiet >= IDLE {
            f.1 = None;
            f.0.finish()
        } else if quiet >= PAUSE && f.0.ends_sentence() {
            f.0.flush()
        } else {
            Vec::new()
        }
    };
    if on() {
        for s in sentences {
            queue(s);
        }
    }
}

/// The Hireling's list of how words are said ([`words::SAY_HEADER`]).
pub fn pronounce_file() -> Option<std::path::PathBuf> {
    Some(horadric_hooks::state_dir()?.join("pronounce-words.txt"))
}

/// The list as last read and the modified time it was read at, so a
/// sentence reads the disk only when the file changed (a hand edit, or a
/// word the Hireling learned) and not once a sentence.
static PRONOUNCED: Mutex<Option<(Option<std::time::SystemTime>, words::Words)>> = Mutex::new(None);

/// `text` with the words the human taught the Hireling to say respelled.
fn pronounced(text: &str) -> String {
    let Some(path) = pronounce_file() else {
        return text.to_string();
    };
    let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
    let Ok(mut cache) = PRONOUNCED.lock() else {
        return text.to_string();
    };
    if cache.as_ref().is_none_or(|(at, _)| *at != modified) {
        *cache = Some((modified, words::Words::load(&path, None)));
    }
    cache
        .as_ref()
        .map_or_else(|| text.to_string(), |(_, w)| w.apply(text))
}

fn make_loop(jobs: Receiver<Job>, clips: Sender<Clip>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let mut maker = None;
    let mut natural = Natural::default();
    loop {
        let job = match jobs.recv_timeout(Duration::from_millis(50)) {
            Ok(job) => job,
            Err(RecvTimeoutError::Timeout) => {
                tend_feed();
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => return,
        };
        let setting = SETTING.lock().map(|s| s.clone()).unwrap_or_default();
        let wants_phonon = setting.engine != Engine::Windows;
        let (text, round, asked, warm) = match job {
            Job::Say { text, round, asked } => (text, round, asked, false),
            // A word is made so the voice's data is loaded, never played.
            Job::Warm => {
                if wants_phonon {
                    fetch::consider();
                    natural.warm(&setting);
                }
                (
                    "Ready.".to_string(),
                    ROUND.load(Ordering::Acquire),
                    Instant::now(),
                    true,
                )
            }
        };
        // Before the language is told, and so for both engines.
        let text = if warm { text } else { pronounced(&text) };
        let stale = round != ROUND.load(Ordering::Acquire);
        let lang = speak_split::language(&text);
        if !warm && !stale && wants_phonon && lang == Lang::English {
            fetch::consider();
            natural.load();
            if speak_split::natural(setting.engine, lang, natural.speaker.is_some(), speed()) {
                match natural.say(&text, &setting, round, asked, &clips) {
                    Ok(()) => continue,
                    Err(e) => fault(format!("Phonon could not speak, so Windows does: {e}")),
                }
            }
        }
        if maker.is_none() {
            maker = Maker::new()
                .map_err(|e| fault(format!("no speech synthesis: {e}")))
                .ok();
        }
        let made = match maker.as_mut() {
            Some(m) if !stale => m
                .make(&text)
                .map_err(|e| fault(format!("could not speak: {e}")))
                .ok(),
            _ => None,
        };
        let Some((mut pcm, mut data)) = made else {
            done(warm);
            continue;
        };
        if warm {
            data.clear();
            // The device opens for what will speak, so the first sentence
            // does not wait on opening it again.
            if natural.speaker.is_some()
                && speak_split::natural(setting.engine, Lang::English, true, speed())
            {
                pcm = PHONON_PCM;
            }
        }
        let clip = Clip {
            pcm,
            data,
            round,
            asked,
            made: asked.elapsed(),
            warm,
            more: false,
            first: true,
            engine: "windows",
        };
        if clips.send(clip).is_err() {
            done(warm);
        }
    }
}

/// Phonon as the making thread holds it.
#[derive(Default)]
struct Natural {
    speaker: Option<Speaker>,
    /// The cues made ahead, for the voice and rate they were made with.
    cues: Vec<(&'static str, Vec<u8>)>,
    cues_for: Option<(&'static str, u32)>,
}

impl Natural {
    /// Loads Phonon if it is here and has not failed this run.
    fn load(&mut self) {
        if self.speaker.is_some() || BROKEN.lock().map_or(true, |b| b.is_some()) {
            return;
        }
        let Some(models) = fetch::models().filter(|_| fetch::present()) else {
            return;
        };
        let loaded = Speaker::load(&models.join(phonon::FOLDER)).and_then(|mut s| {
            s.warm()?;
            Ok(s)
        });
        match loaded {
            Ok(s) => self.speaker = Some(s),
            Err(e) => self.fail(e),
        }
    }

    /// Phonon will not do this run: Windows speaks instead.
    fn fail(&mut self, why: String) {
        fault(format!("Phonon: {why}"));
        self.speaker = None;
        if let Ok(mut b) = BROKEN.lock() {
            *b = Some(why);
        }
    }

    /// Loads, prompts the voice and makes the cues, so the first
    /// sentence pays for none of it; and measures how fast it renders.
    fn warm(&mut self, setting: &VoiceSetting) {
        self.load();
        let Some(speaker) = self.speaker.as_mut() else {
            return;
        };
        let voice = phonon::voice(setting.natural.as_deref()).id;
        let rate = setting.rate() as f32;
        if self.cues_for == Some((voice, rate.to_bits())) {
            return;
        }
        let began = Instant::now();
        let mut samples = 0;
        let mut cues = Vec::new();
        let made = speaker.use_voice(voice).and_then(|()| {
            for (i, cue) in CUES.iter().enumerate() {
                let options = phonon::Options {
                    // A fixed take, the same each time.
                    seed: Some(i as u64 + 1),
                    rate,
                    ..Default::default()
                };
                let mut pcm = Vec::new();
                speaker.say(&speak_text::english(cue), &options, &|| false, &mut |p| {
                    pcm.extend_from_slice(p)
                })?;
                samples += pcm.len();
                cues.push((*cue, sixteen_bit(&pcm)));
            }
            Ok(())
        });
        if let Err(e) = made {
            return self.fail(e);
        }
        let speed = samples as f64 / phonon::RATE as f64 / began.elapsed().as_secs_f64().max(1e-6);
        SPEED.store(speed.to_bits(), Ordering::Relaxed);
        self.cues = cues;
        self.cues_for = Some((voice, rate.to_bits()));
    }

    /// Speaks `text` in pieces as they are made. Err when nothing was
    /// heard of it, so Windows can say it instead.
    fn say(
        &mut self,
        text: &str,
        setting: &VoiceSetting,
        round: u64,
        asked: Instant,
        clips: &Sender<Clip>,
    ) -> Result<(), String> {
        let Some(speaker) = self.speaker.as_mut() else {
            return Err("it is not loaded".into());
        };
        let send = |data: Vec<u8>, more: bool, first: bool| {
            let clip = Clip {
                pcm: PHONON_PCM,
                data,
                round,
                asked,
                made: asked.elapsed(),
                warm: false,
                more,
                first,
                engine: "phonon",
            };
            if clips.send(clip).is_err() && !more {
                done(false);
            }
        };
        let voice = phonon::voice(setting.natural.as_deref()).id;
        let rate = setting.rate() as f32;
        if self.cues_for == Some((voice, rate.to_bits())) {
            let cue = self
                .cues
                .iter()
                .find(|(c, _)| c.eq_ignore_ascii_case(text.trim()));
            if let Some((_, data)) = cue {
                send(data.clone(), false, true);
                return Ok(());
            }
        }
        if let Err(e) = speaker.use_voice(voice) {
            self.fail(e.clone());
            return Err(e);
        }
        let spoken = speak_text::english(text);
        let mut sent = false;
        let options = phonon::Options {
            rate,
            ..Default::default()
        };
        let stopped = || ROUND.load(Ordering::Acquire) != round;
        let made = speaker.say(&spoken, &options, &stopped, &mut |pcm| {
            send(sixteen_bit(pcm), true, !sent);
            sent = true;
        });
        if let Err(e) = made {
            self.fail(e.clone());
            if !sent {
                return Err(e);
            }
        }
        // Every sentence ends with one clip that is not `more`: the play
        // thread drains the device on it and lets the sentence go.
        send(Vec::new(), false, !sent);
        Ok(())
    }
}

/// Makes WAVs of sentences, in a voice for each one's language.
struct Maker {
    synth: SpeechSynthesizer,
    infos: Vec<VoiceInfo>,
    voices: Vec<VoiceInformation>,
    default: Option<String>,
    current: Option<String>,
}

impl Maker {
    fn new() -> windows::core::Result<Self> {
        let synth = SpeechSynthesizer::new()?;
        if let Ok(o) = synth.Options() {
            // The voice's own pauses between sentences, which are already
            // apart, and after commas, which a spoken reply has few of.
            let _ = o.SetAppendedSilence(SpeechAppendedSilence::Min);
            let _ = o.SetPunctuationSilence(SpeechPunctuationSilence::Min);
        }
        let mut infos = Vec::new();
        let mut voices = Vec::new();
        for v in &SpeechSynthesizer::AllVoices()? {
            infos.push(VoiceInfo {
                id: v.Id()?.to_string(),
                language: v.Language()?.to_string(),
            });
            voices.push(v);
        }
        let id = |v: windows::core::Result<VoiceInformation>| {
            v.and_then(|v| v.Id()).ok().map(|h| h.to_string())
        };
        Ok(Self {
            default: id(SpeechSynthesizer::DefaultVoice()),
            current: id(synth.Voice()),
            synth,
            infos,
            voices,
        })
    }

    /// `text` as PCM, its leading silence cut.
    fn make(&mut self, text: &str) -> windows::core::Result<(Pcm, Vec<u8>)> {
        let setting = SETTING.lock().map(|s| s.clone()).unwrap_or_default();
        let lang = speak_split::language(text);
        let chosen = speak_split::choose(
            &self.infos,
            self.default.as_deref(),
            setting.voice.as_deref(),
            lang,
        )
        .and_then(|v| self.infos.iter().position(|i| i.id == v.id));
        if let Some(i) = chosen {
            if self.current.as_deref() != Some(self.infos[i].id.as_str()) {
                self.synth.SetVoice(&self.voices[i])?;
                self.current = Some(self.infos[i].id.clone());
            }
        }
        self.synth.Options()?.SetSpeakingRate(setting.rate())?;
        let stream = self
            .synth
            .SynthesizeTextToStreamAsync(&HSTRING::from(text))?
            .join()?;
        let size = stream.Size()? as u32;
        let buffer = Buffer::Create(size)?;
        let read = stream
            .ReadAsync(&buffer, size, InputStreamOptions::None)?
            .join()?;
        let reader = DataReader::FromBuffer(&read)?;
        let mut bytes = vec![0u8; reader.UnconsumedBufferLength()? as usize];
        reader.ReadBytes(&mut bytes)?;
        let bad = || windows::core::Error::new(windows::core::HRESULT(-1), "not a PCM WAV");
        let (pcm, data) = speak_split::wav(&bytes).ok_or_else(bad)?;
        let skip = if pcm.bits == 16 {
            let samples: Vec<i16> = data
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&b| i16::from_le_bytes(b))
                .collect();
            speak_split::onset(&samples, pcm.channels as usize, pcm.rate) * pcm.frame()
        } else {
            0
        };
        Ok((pcm, data[skip.min(data.len())..].to_vec()))
    }
}

/// The sound device open for one format.
struct Out {
    device: String,
    pcm: Pcm,
    client: IAudioClient,
    render: IAudioRenderClient,
    /// The buffer's size in frames.
    size: u32,
}

fn play_loop(clips: Receiver<Clip>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let devices: Option<IMMDeviceEnumerator> =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.ok();
    let mut out: Option<Out> = None;
    // The device is running mid sentence, between Phonon's pieces.
    let mut live = false;
    let mut far = Far::new();
    for clip in clips {
        if let Some(sink) = sink() {
            if live {
                // The phone took over mid sentence: the PC falls silent.
                if let Some(o) = out.as_ref() {
                    unsafe {
                        let _ = o.client.Stop();
                        let _ = o.client.Reset();
                    }
                }
                live = false;
            }
            if clip.round == ROUND.load(Ordering::Acquire) && !clip.warm {
                far.send(&sink, &clip);
                if !clip.more {
                    if let Ok(mut q) = QUIET_SINCE.lock() {
                        *q = Some(Instant::now());
                    }
                }
            }
            if !clip.more {
                done(clip.warm);
            }
            continue;
        }
        if clip.round == ROUND.load(Ordering::Acquire) {
            if let Some(devices) = &devices {
                // Once more on a fresh device when it fails: one unplugged
                // or switched since the last sentence.
                let played = unsafe { play(devices, &mut out, &clip, &mut live) }.or_else(|_| {
                    out = None;
                    unsafe { play(devices, &mut out, &clip, &mut live) }
                });
                if let Err(e) = played {
                    out = None;
                    live = false;
                    fault(format!("could not play: {e}"));
                }
            } else {
                fault("no sound devices".into());
            }
            if !clip.more && !clip.warm {
                if let Ok(mut q) = QUIET_SINCE.lock() {
                    *q = Some(Instant::now());
                }
            }
        } else if live {
            // Stopped between two pieces: what is still in the device's
            // buffer goes too.
            if let Some(o) = out.as_ref() {
                unsafe {
                    let _ = o.client.Stop();
                    let _ = o.client.Reset();
                }
            }
            live = false;
            LEVEL.store(0, Ordering::Relaxed);
        }
        if !clip.more {
            done(clip.warm);
        }
    }
}

/// Plays `clip` on the default speakers, opening them for its format
/// when `out` is not already. An empty clip only opens them. A clip with
/// `more` after it returns once written, the device still `live`;
/// otherwise once it has been heard, the device stopped.
unsafe fn play(
    devices: &IMMDeviceEnumerator,
    out: &mut Option<Out>,
    clip: &Clip,
    live: &mut bool,
) -> windows::core::Result<()> {
    let device = devices.GetDefaultAudioEndpoint(eRender, eConsole)?;
    let raw = device.GetId()?;
    let id = raw.to_string().unwrap_or_default();
    CoTaskMemFree(Some(raw.0 as *const _));
    let fits = out
        .as_ref()
        .is_some_and(|o| o.device == id && o.pcm == clip.pcm);
    if !fits {
        *out = None;
        *live = false;
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        let frame = clip.pcm.frame() as u16;
        let format = WAVEFORMATEX {
            // WAVE_FORMAT_PCM.
            wFormatTag: 1,
            nChannels: clip.pcm.channels,
            nSamplesPerSec: clip.pcm.rate,
            nAvgBytesPerSec: clip.pcm.rate * frame as u32,
            nBlockAlign: frame,
            wBitsPerSample: clip.pcm.bits,
            cbSize: 0,
        };
        // Windows converts the voice's rate to the device's in shared mode.
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            BUFFER,
            0,
            &format,
            None,
        )?;
        *out = Some(Out {
            device: id,
            pcm: clip.pcm,
            size: client.GetBufferSize()?,
            render: client.GetService()?,
            client,
        });
    }
    let Some(o) = out.as_ref() else {
        return Ok(());
    };
    let frame = clip.pcm.frame();
    let frames = clip.data.len() / frame;
    let mut at = 0;
    let mut started = *live;
    let mut last_write = Instant::now();
    let budget = Duration::from_micros(BUFFER as u64 / 10) + Duration::from_millis(200);
    // Ok(true): written, more to come, keep the device running.
    let played = loop {
        if ROUND.load(Ordering::Acquire) != clip.round {
            break Ok(false);
        }
        let padding = match o.client.GetCurrentPadding() {
            Ok(p) => p,
            Err(e) => break Err(e),
        };
        if at == frames {
            if clip.more {
                break Ok(true);
            }
            if padding == 0 || last_write.elapsed() > budget {
                break Ok(false);
            }
        } else {
            let n = (o.size - padding).min((frames - at) as u32);
            if n > 0 {
                let buf = match o.render.GetBuffer(n) {
                    Ok(b) => b,
                    Err(e) => break Err(e),
                };
                std::ptr::copy_nonoverlapping(
                    clip.data.as_ptr().add(at * frame),
                    buf,
                    n as usize * frame,
                );
                if let Err(e) = o.render.ReleaseBuffer(n, 0) {
                    break Err(e);
                }
                if at == 0 && clip.first {
                    heard(clip);
                }
                at += n as usize;
                last_write = Instant::now();
                if !started {
                    if let Err(e) = o.client.Start() {
                        break Err(e);
                    }
                    started = true;
                }
            }
        }
        let playing = at.saturating_sub(padding as usize);
        LEVEL.store(loudness(clip, playing).to_bits(), Ordering::Relaxed);
        thread::sleep(Duration::from_millis(5));
    };
    if let Ok(true) = played {
        *live = started;
        return Ok(());
    }
    *live = false;
    LEVEL.store(0, Ordering::Relaxed);
    let _ = o.client.Stop();
    let _ = o.client.Reset();
    played.map(|_| ())
}

/// The first sample of `clip` went out.
fn heard(clip: &Clip) {
    let heard = clip.asked.elapsed();
    mark_here(
        "voice.first_audio",
        Some(heard.as_millis() as u64),
        &format!("ms after its text, {}", clip.engine),
    );
    if let Ok(mut h) = HEARD.lock() {
        if h.is_none() {
            *h = Some(Timing {
                made: clip.made,
                heard,
                engine: clip.engine,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(samples: &[i16]) -> Vec<u8> {
        samples.iter().flat_map(|s| s.to_le_bytes()).collect()
    }

    #[test]
    fn phonon_goes_to_the_phone_as_it_is() {
        let pcm = [0, 100, -100, i16::MAX, i16::MIN];
        assert_eq!(for_phone(PHONON_PCM, &bytes(&pcm)), pcm);
    }

    #[test]
    fn stereo_is_averaged_and_the_rate_moved() {
        let stereo = Pcm {
            channels: 2,
            rate: 48_000,
            bits: 16,
        };
        // 48 kHz stereo, each frame's two channels averaging to its index.
        let frames: Vec<i16> = (0..480).flat_map(|i| [i - 10, i + 10]).collect();
        let out = for_phone(stereo, &bytes(&frames));
        assert_eq!(out.len(), 240);
        assert_eq!(&out[..4], &[0, 2, 4, 6]);
    }

    #[test]
    fn a_lower_rate_is_drawn_between_its_samples() {
        let low = Pcm {
            channels: 1,
            rate: 16_000,
            bits: 16,
        };
        let out = for_phone(low, &bytes(&[0, 300, 600]));
        assert_eq!(out, [0, 200, 400, 600]);
    }

    #[test]
    fn what_is_not_sixteen_bit_is_not_sent() {
        let eight = Pcm {
            channels: 1,
            rate: 24_000,
            bits: 8,
        };
        assert!(for_phone(eight, &[1, 2, 3]).is_empty());
    }
}
