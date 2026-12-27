//! The orb: the Hireling's one face, a rune cube floating over whatever is
//! open with fog round it and one quiet line under it, no plate, no
//! buttons (decided 2026-12-15, docs/plan/skydive.md, The orb). The cube
//! and its window are [`float::Float`]; this is what the Hireling's side
//! calls and what the human does on it.
//!
//! # The interface
//!
//! What the Hireling's side calls, all on the UI thread:
//!
//! - [`show`], [`hide`], [`chord`]: up or away. Shown where the human
//!   last dragged it, else (never dragged, or that monitor gone) at the
//!   bottom middle of the primary monitor.
//! - [`set_state`] with an [`OrbState`]: what the cube does.
//! - [`act`]: an action landed, and the cube snaps a quarter turn.
//! - [`set_heard`]: the words as they are heard, dictation's drafts. An
//!   empty text clears them.
//! - [`set_line`]: a few words of what it does or says. [`set_error`]: what
//!   went wrong, the cube red until the line fades.
//! - [`set_voice`]: the voice switch as the app has it.
//! - [`set_listening`]: whether its microphone is open. [`mic_on`]:
//!   whether its mic switch is on, which the app opens the microphone by.
//!   [`toggle_mic`]: the switch flipped, as a click on the cube flips it,
//!   for the mute shortcut. [`set_mute_key`]: that shortcut's name.
//! - [`set_talk`]: the talk key's name while push to talk is on, for the
//!   hover hint. [`set_held`]: the key is held, and the cube listens.
//!   [`show_by_key`]: up because the key went down, and [`auto_shown`]
//!   says so, for the app to put it away again once the answer is done.
//!   [`set_pick`]: the cube asks for the talk keys, its line and hint
//!   over everything but a held key, the keyboard taken so a key pressed
//!   reaches the capture. [`set_push`]: whether its menu offers that.
//! - [`set_fog`], [`fog`]: the fog setting. [`set_simple`], [`simple`]:
//!   the flat cube in place of the real stone.
//! - [`set_face`], [`face`]: the cube, or the band at the screen's top
//!   edge in its place (see The edge below).
//! - [`window`], [`owns`]: the cube's windows while it is up, for
//!   takeover's covered check and the Hireling's guards to leave out.
//! - [`clear_of`]: moves it to another corner when a click's point is on
//!   the cube or near it, before the click is let through.
//!
//! What the app learns, as [`crate::app::Input::Orb`] with an [`Event`],
//! queued by [`crate::app::push`] like every other window's input. The app
//! hands each one to `App::orb_event` (`orb/app_side.rs`).
//!
//! # What the human does on it
//!
//! A click on the cube mutes or unmutes the microphone; while it asks for
//! the talk keys, a click takes the keyboard for them instead. While its
//! voice is heard a click only hushes it, as the first key typed to it does: the
//! human wants a word in, not the work undone. While it thinks or acts, a
//! click stops it. A drag moves it. A
//! right click opens a small menu with the rest. The chord again while it
//! is up takes the keyboard for typing to it: a bare line with a caret
//! under the cube, Enter sends, Esc leaves; the chord once more hides it.
//! It never takes the keyboard but for those, and gives it back to the
//! window that had it.
//!
//! # The edge
//!
//! The cube always lies on top of the work, which tires on a small
//! screen. The other face ([`Face::Edge`], [`edge::Edge`]) is a black
//! band along the top of the screen that moves with whoever speaks and
//! takes no input at all. Everything above holds for it but what is done
//! on the cube: no click, no drag, no menu, no typing, no line of words.
//! The chord brings it up and puts it away, the mute shortcut mutes,
//! and Settings turns the cube back on.
//! While it asks for the talk keys a tag hangs from its middle
//! ([`tag::Tag`]) with the asking's line and hint, taking the keyboard
//! and a click as the cube does then.

pub mod cube;
pub mod cube_shot;
pub mod edge;
pub mod float;
mod place;
mod spots;
pub mod stone;
mod tag;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use horadric_core::cube::{heard_line, said_line, tail, Mood, CROP_H, CROP_W, HALF, LINE_CHARS};
pub use horadric_core::edge::Face;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, MonitorFromPoint, HDC, HMONITOR, MONITORINFO,
    MONITORINFOEXW, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VIRTUAL_KEY, VK_BACK, VK_CONTROL, VK_ESCAPE, VK_MENU, VK_RETURN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, IsWindow, KillTimer, SetForegroundWindow, SetTimer, ShowWindow, SW_HIDE,
};

use self::edge::Edge;
use self::float::Float;
use self::place::Box4;
use crate::app::hireling::goals;
use crate::menu::{self, Item};
use crate::window::Shared;

/// What the Hireling is doing, which is what the cube shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OrbState {
    /// At rest: the cube listens, or shows it is muted.
    #[default]
    Idle,
    Thinking,
    Acting,
    Speaking,
    /// The human types to it: the orb's own, while it has the keyboard.
    Typing,
    /// Something went wrong; back to idle once its line has faded.
    Error,
}

/// What the human did on the orb, for the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The chord or a call brought it up; a warm session can start now.
    Summoned,
    /// A command typed to it, sent with Enter.
    Text(String),
    /// The voice switch, from its menu.
    Voice(bool),
    /// The mic switch, by a click on the cube or its menu.
    Mic(bool),
    /// The fog, from its menu: kept with the settings.
    Fog(bool),
    /// The face, from its menu: kept with the settings.
    Face(Face),
    /// Show the session at work on the stage.
    Show,
    /// Stop what it does now, by a click on the cube while it works or
    /// its menu.
    Stop,
    /// Cut the voice and the rest of the reply it would say, by a click
    /// on the cube or the first key typed to it while it speaks. What it
    /// does goes on.
    Hush,
    /// It went away, by the chord or its menu.
    Hidden,
    /// Choose the talk keys, by its menu or a click while it asks for them.
    PickKeys,
}

/// The one line's words, whose they are, and until when they show.
#[derive(Debug, Clone, Default)]
struct Line {
    text: String,
    own: bool,
    until: Option<Instant>,
}

/// How long a line shows after it was last set: words heard a moment
/// after the voice stopped, what it does or says long enough to read, an
/// error longer.
const HEARD_FOR: Duration = Duration::from_millis(3000);
const SAID_FOR: Duration = Duration::from_millis(5000);
const ERROR_FOR: Duration = Duration::from_millis(8000);

/// How often the open microphone and the voice are looked at for the
/// cube's motion, and the line for its time.
const PULSE_MS: u32 = 40;

/// How near a click may come to the cube before it moves away, in DIPs.
const CLEAR: f32 = 24.0;
/// Air between the picture's bottom and the work area's, in DIPs, where
/// it opens by default. The picture already holds the fog and the line
/// under the cube, and the work area ends at the taskbar, so a little air
/// is all that keeps the line from touching the bar.
const BOTTOM_GAP: f32 = 12.0;

/// The longest command typed to it, in characters.
const TYPED_MAX: usize = 2000;

/// The caret drawn after what is typed.
const CARET: char = '▏';

/// What the orb shows, kept while it is hidden so it comes back as it was.
struct Model {
    state: OrbState,
    line: Line,
    voice: bool,
    /// The mic switch: on, the microphone is open while the orb is up.
    /// Kept while the app runs, so a mute holds when it comes up again.
    mic: bool,
    /// The microphone is open now.
    listening: bool,
    fog: bool,
    /// The flat cube in place of the real stone.
    simple: bool,
    /// The cube, or the band at the screen's edge.
    face: Face,
    /// The cube has the keyboard, and the window that had it before.
    keys: Option<HWND>,
    /// What the human typed and has not sent: kept when the keyboard went
    /// elsewhere by a click, so it is there at the next chord.
    typed: String,
    /// The mute shortcut's name, shown beside the menu's mute line.
    mute_key: Option<String>,
    /// The talk keys' names while push to talk is on, for the hint.
    talk: Option<String>,
    /// The talk key is held: the cube listens, whatever it was doing.
    held: bool,
    /// It came up for the talk key, not the chord: the app puts it away
    /// once the answer is done.
    auto: bool,
    /// Asking for the talk keys: its line and hint.
    pick: Option<(String, &'static str)>,
    /// Push to talk is on, so its menu offers to choose the keys.
    push: bool,
}

impl Default for Model {
    fn default() -> Self {
        Model {
            state: OrbState::Idle,
            line: Line::default(),
            voice: true,
            mic: true,
            listening: false,
            fog: true,
            simple: false,
            face: Face::Cube,
            keys: None,
            typed: String::new(),
            mute_key: None,
            talk: None,
            held: false,
            auto: false,
            pick: None,
            push: false,
        }
    }
}

/// What was last handed to the cube, so it is handed only changes: each
/// call draws a frame.
#[derive(Default, PartialEq)]
struct Pushed {
    mood: Option<Mood>,
    line: Option<(String, bool)>,
    hint: String,
    fog: Option<bool>,
    simple: Option<bool>,
}

thread_local! {
    static SHARED: RefCell<Option<Rc<Shared>>> = const { RefCell::new(None) };
    static MODEL: RefCell<Option<Model>> = const { RefCell::new(None) };
    static FLOAT: RefCell<Option<Box<Float>>> = const { RefCell::new(None) };
    /// The band while the edge is the face and it is up: never beside a
    /// cube.
    static EDGE: RefCell<Option<Box<Edge>>> = const { RefCell::new(None) };
    /// Cubes put away whose windows may still be in a message of theirs:
    /// dropped from the message loop, never from inside one.
    // The windows hold a pointer to their Float, so each stays in the box
    // it was made in: moving it into the Vec would leave them dangling.
    #[allow(clippy::vec_box)]
    static GRAVE: RefCell<Vec<Box<Float>>> = const { RefCell::new(Vec::new()) };
    static PUSHED: RefCell<Pushed> = RefCell::new(Pushed::default());
    static PULSE: Cell<usize> = const { Cell::new(0) };
}

fn with_model<T>(f: impl FnOnce(&mut Model) -> T) -> T {
    MODEL.with(|m| f(m.borrow_mut().get_or_insert_with(Model::default)))
}

/// The cube while it is up. Never called with the model borrowed: the
/// cube's calls may come back here.
fn with_float<T>(f: impl FnOnce(&Float) -> T) -> Option<T> {
    FLOAT.with(|x| x.borrow().as_deref().map(f))
}

/// The band while it is up.
fn with_edge<T>(f: impl FnOnce(&Edge) -> T) -> Option<T> {
    EDGE.with(|x| x.borrow().as_deref().map(f))
}

/// What the window is drawn with, set by the app as it starts.
pub fn init(shared: &Rc<Shared>) {
    SHARED.with(|s| *s.borrow_mut() = Some(Rc::clone(shared)));
}

fn shared() -> Option<Rc<Shared>> {
    SHARED.with(|s| s.borrow().clone())
}

fn send(e: Event) {
    crate::app::push(crate::app::Input::Orb(e));
}

/// Brings it up where the work is. Already up, it stays where it is.
pub fn show() {
    if with_float(Float::raise).is_some() || with_edge(Edge::raise).is_some() {
        return;
    }
    if put_up() {
        start_pulse();
        send(Event::Summoned);
    }
}

/// Makes the face the model says and shows on it what the model holds.
/// False when it could not be made.
fn put_up() -> bool {
    let Some(shared) = shared() else {
        return false;
    };
    let pos = place_new();
    let (fog, face) = with_model(|m| (m.fog, m.face));
    let made = match face {
        Face::Cube => Float::new(&shared.gpu, pos, fog, Box::new(on_float))
            .map(|f| FLOAT.with(|x| *x.borrow_mut() = Some(f))),
        // On the monitor the cube would be on, by a point inside it.
        Face::Edge => Edge::new(
            &shared.gpu,
            (pos.0 + 1, pos.1 + 1),
            float::handed(),
            Box::new(painted),
        )
        .map(|e| EDGE.with(|x| *x.borrow_mut() = Some(e))),
    };
    match made {
        Ok(()) => {
            PUSHED.with(|p| *p.borrow_mut() = Pushed::default());
            refresh();
            true
        }
        Err(e) => {
            eprintln!("horadric: orb: {e}");
            false
        }
    }
}

/// Takes the face down, whichever is up. False when none was.
fn take_down() -> bool {
    // The band is in no message of its own when this runs: nothing is
    // done on it, so it can go at once.
    if EDGE.with(|x| x.borrow_mut().take()).is_some() {
        return true;
    }
    let Some(f) = FLOAT.with(|x| x.borrow_mut().take()) else {
        return false;
    };
    unsafe {
        let _ = ShowWindow(f.hand(), SW_HIDE);
        let _ = ShowWindow(f.hwnd(), SW_HIDE);
    }
    // Put away from its own menu or a click, it is still in a message of
    // its window: dropped once that is done.
    GRAVE.with(|g| g.borrow_mut().push(f));
    unsafe {
        SetTimer(None, 0, 0, Some(bury));
    }
    true
}

/// Brings it up for the talk key going down, unless it is up already: it
/// is then the human's, and stays.
pub fn show_by_key() {
    if window().is_some() {
        return;
    }
    show();
    if window().is_some() {
        with_model(|m| m.auto = true);
    }
}

/// Whether it is up only because the talk key brought it.
pub fn auto_shown() -> bool {
    window().is_some() && with_model(|m| m.auto)
}

/// Puts it away; the keyboard goes back first if it had it.
pub fn hide() {
    with_model(|m| m.auto = false);
    give_back();
    if !take_down() {
        return;
    }
    if !crate::app::hireling::phone::is_open() {
        stop_pulse();
    }
    send(Event::Hidden);
}

unsafe extern "system" fn bury(_: HWND, _: u32, id: usize, _: u32) {
    let _ = KillTimer(None, id);
    let dead = GRAVE.with(|g| std::mem::take(&mut *g.borrow_mut()));
    drop(dead);
}

/// The chord: up and listening; up already, the keyboard for typing to
/// it; typing, away. The edge has no line to type on: up, the chord puts
/// it away.
pub fn chord() {
    // Called for by the human, it is theirs to put away.
    with_model(|m| m.auto = false);
    if window().is_none() {
        show();
    } else if with_edge(|_| ()).is_some() || with_model(|m| m.keys.is_some()) {
        hide();
    } else {
        take_keys();
    }
}

/// The face's window while it is up: the cube's picture, or the band.
pub fn window() -> Option<HWND> {
    with_float(Float::hwnd).or_else(|| with_edge(Edge::hwnd))
}

/// Whether `h` is one of the face's windows: the cube's picture or the
/// hand that takes the mouse and the keyboard, or the band.
pub fn owns(h: HWND) -> bool {
    with_float(|f| f.hwnd() == h || f.hand() == h).unwrap_or(false)
        || with_edge(|e| e.hwnd() == h || e.owns_tag(h)).unwrap_or(false)
}

pub fn set_state(state: OrbState) {
    if with_model(|m| std::mem::replace(&mut m.state, state)) != state {
        refresh();
    }
}

/// Tells a phone what the cube shows, not the bare state: the voice it
/// plays shows as speaking there as it does here.
fn tell_phone() {
    let voice = crate::voice::speaking();
    let shown = with_model(|m| shown_state(m.state, m.keys.is_some(), voice));
    crate::app::hireling::phone::state(shown);
}

/// A phone began or stopped talking with the Hireling. The pulse runs while
/// one does, cube or none: it is what sees the voice start and stop, and an
/// error's red go, for the phone too.
pub fn phone_open(open: bool) {
    match open {
        true if PULSE.get() == 0 => start_pulse(),
        false if window().is_none() => stop_pulse(),
        _ => {}
    }
}

/// An action landed: a quarter turn snaps.
pub fn act() {
    set_state(OrbState::Acting);
    with_float(Float::act);
}

/// The words of a sentence said to the Hireling, whole.
pub fn set_heard(text: &str) {
    crate::app::hireling::phone::heard(text.trim(), true);
    heard(text);
}

/// The words being said so far.
pub fn set_draft(text: &str) {
    crate::app::hireling::phone::heard(text.trim(), false);
    heard(text);
}

fn heard(text: &str) {
    let text = text.trim();
    with_model(|m| {
        if text.is_empty() {
            if !m.line.own {
                m.line.until = None;
            }
        } else {
            m.line = Line {
                text: heard_line(text),
                own: false,
                until: Some(Instant::now() + HEARD_FOR),
            };
        }
    });
    refresh();
}

pub fn set_line(text: &str) {
    say(text, SAID_FOR);
}

/// What went wrong: the cube turns red, and back once its line faded.
pub fn set_error(text: &str) {
    set_state(OrbState::Error);
    say(text, ERROR_FOR);
}

fn say(text: &str, long: Duration) {
    let text = text.trim();
    // Every line, though the voice says only a reply's first sentences:
    // the phone shows what it did not hear.
    crate::app::hireling::phone::line(text);
    with_model(|m| {
        if text.is_empty() {
            if m.line.own {
                m.line.until = None;
            }
        } else {
            m.line = Line {
                text: said_line(text),
                own: true,
                until: Some(Instant::now() + long),
            };
        }
    });
    refresh();
}

/// The voice switch as the app has it, for the menu.
pub fn set_voice(on: bool) {
    with_model(|m| m.voice = on);
}

/// Whether the microphone is open: closed, the cube shows it muted.
pub fn set_listening(on: bool) {
    if with_model(|m| std::mem::replace(&mut m.listening, on)) != on {
        refresh();
    }
}

/// The mute shortcut's name, None while it is not registered.
pub fn set_mute_key(name: Option<String>) {
    with_model(|m| m.mute_key = name);
}

/// The talk keys' names while push to talk is on, None while it is off.
pub fn set_talk(name: Option<String>) {
    if with_model(|m| std::mem::replace(&mut m.talk, name.clone())) != name {
        refresh();
    }
}

/// The cube shows this line and hint about the talk keys, or no longer;
/// `listen` while it waits for a key. It holds the keyboard while it
/// waits, since a key is captured only while a window of Horadric's is in
/// front, and gives it back after.
pub fn set_pick(pick: Option<(String, &'static str)>, listen: bool) {
    with_model(|m| m.pick = pick);
    // Shown first: the edge's tag is made by it, and takes the keyboard.
    refresh();
    if listen && window().is_some() {
        take_keys();
    } else if !listen && with_model(|m| m.typed.is_empty()) {
        give_back();
    }
}

/// The window that holds the keyboard while it asks for the talk keys:
/// the cube's hand, or the edge's tag.
pub fn key_window() -> Option<HWND> {
    with_float(Float::hand).or_else(|| with_edge(Edge::tag_hwnd).flatten())
}

/// Whether the cube asks for the talk keys now.
pub fn picking() -> bool {
    with_model(|m| m.pick.is_some())
}

pub fn set_push(on: bool) {
    with_model(|m| m.push = on);
}

/// The talk key is held, or let go.
pub fn set_held(on: bool) {
    if with_model(|m| std::mem::replace(&mut m.held, on)) != on {
        refresh();
    }
}

/// Whether the mic switch is on.
pub fn mic_on() -> bool {
    with_model(|m| m.mic)
}

/// The fog setting, from the state file at start or from Settings.
pub fn set_fog(on: bool) {
    if with_model(|m| std::mem::replace(&mut m.fog, on)) != on {
        refresh();
    }
}

pub fn fog() -> bool {
    with_model(|m| m.fog)
}

/// The simple cube setting: the flat cube in place of the real stone.
pub fn set_simple(on: bool) {
    if with_model(|m| std::mem::replace(&mut m.simple, on)) != on {
        refresh();
    }
}

pub fn simple() -> bool {
    with_model(|m| m.simple)
}

/// The face setting. Changed while it is up, the one face is swapped
/// for the other where it stands: the Hireling was not put away, so the
/// app hears nothing of it and the microphone stays as it is.
pub fn set_face(face: Face) {
    if with_model(|m| std::mem::replace(&mut m.face, face)) == face {
        return;
    }
    if window().is_none() {
        return;
    }
    // The band can not hold the keyboard the cube had.
    give_back();
    take_down();
    if !put_up() {
        // Nothing is up now, which the app must know.
        if !crate::app::hireling::phone::is_open() {
            stop_pulse();
        }
        send(Event::Hidden);
    }
}

pub fn face() -> Face {
    with_model(|m| m.face)
}

/// Moves it to another corner of its monitor when the screen point `at`
/// is on the cube or near it: only the cube takes clicks, the fog and the
/// line let them through. True if it moved.
pub fn clear_of(at: (i32, i32)) -> bool {
    let Some((pos, size, mid, scale, on)) = with_float(|f| {
        let (x, y, w, h) = f.rect();
        let m = f.middle();
        (
            (x, y),
            (w, h),
            (x + m.0, y + m.1),
            w as f32 / CROP_W,
            f.on_cube(at),
        )
    }) else {
        return false;
    };
    // The cube's corners reach about 1.7 half edges from its middle as it
    // turns.
    let reach = (HALF * 1.7 + CLEAR) * scale;
    let (dx, dy) = ((at.0 - mid.0) as f32, (at.1 - mid.1) as f32);
    if !on && dx.hypot(dy) > reach {
        return false;
    }
    let (work, _) = monitor_info(monitor_at(mid));
    // The picture round the cube, and a margin past it, holds all of the
    // cube's reach.
    let margin = (CLEAR * scale).round() as i32;
    match place::clear_of(work, size, pos, at, margin) {
        Some(to) => {
            with_float(|f| f.move_to(to));
            true
        }
        None => false,
    }
}

/// What the cube shows at a state: the app's state, the typing over it. `voice` is whether the voice is heard: speaking
/// shows exactly while it is, since a click then only hushes it and the
/// human must be able to tell that from a click that stops the work.
fn shown_state(state: OrbState, typing: bool, voice: bool) -> OrbState {
    if typing {
        OrbState::Typing
    } else {
        match state {
            OrbState::Idle | OrbState::Thinking | OrbState::Acting if voice => OrbState::Speaking,
            // Done speaking with the turn still out: it works on.
            OrbState::Speaking if !voice => OrbState::Thinking,
            s => s,
        }
    }
}

/// The cube's mood for a shown state. At rest it listens while the
/// microphone is open, hears while a voice is heard, and is muted when
/// the microphone is closed, by the switch or for want of a model. At
/// work the work shows, the microphone open or not.
fn mood_of(shown: OrbState, listening: bool, hearing: bool) -> Mood {
    match shown {
        OrbState::Idle if !listening => Mood::Muted,
        OrbState::Idle if hearing => Mood::Hearing,
        OrbState::Idle => Mood::Listening,
        OrbState::Thinking => Mood::Thinking,
        OrbState::Acting => Mood::Acting,
        OrbState::Speaking => Mood::Speaking,
        OrbState::Typing => Mood::Typing,
        OrbState::Error => Mood::Error,
    }
}

/// The one hint, shown while the pointer is on the cube.
fn hint_for(mood: Mood) -> &'static str {
    match mood {
        Mood::Muted => "click to listen",
        Mood::Typing => "enter sends, esc leaves",
        Mood::Speaking => "click or esc hushes it",
        Mood::Thinking | Mood::Acting => "click stops it",
        _ => "click mutes, drag moves",
    }
}

/// The hint, naming the talk key while push to talk is on: held, how to
/// send; at rest, how to talk, or that it is muted.
fn hint(mood: Mood, talk: Option<&str>, mic: bool, held: bool) -> String {
    match talk {
        Some(k) if held => format!("let go of {k} to send"),
        Some(k) if mood == Mood::Muted && mic => format!("hold {k} to talk, click mutes"),
        Some(k) if mood == Mood::Muted => format!("muted, click so {k} talks"),
        _ => hint_for(mood).to_string(),
    }
}

/// The line under the cube, and whether it is the Hireling's own: what is
/// typed with its caret, else the last line while its time lasts.
fn line_of(m: &Model, now: Instant) -> (String, bool) {
    if m.keys.is_some() {
        let typed = tail(m.typed.trim_start(), LINE_CHARS - 1);
        return (format!("{typed}{CARET}"), false);
    }
    match m.line.until {
        Some(t) if t > now => (m.line.text.clone(), m.line.own),
        _ => (String::new(), m.line.own),
    }
}

/// Hands the cube what the model says now, only what changed.
fn refresh() {
    tell_phone();
    if window().is_none() {
        return;
    }
    let hearing = crate::dictate::open::hearing();
    let voice = crate::voice::speaking();
    let (mood, line, fog, simple, hint) = with_model(|m| {
        let shown = shown_state(m.state, m.keys.is_some(), voice);
        // Held, the human is talking: the cube listens over whatever it
        // was doing, so they see it hears them.
        let mood = match (m.held, crate::dictate::held::hearing()) {
            (true, true) => Mood::Hearing,
            (true, false) => Mood::Listening,
            _ if m.pick.is_some() => Mood::Asking,
            _ => mood_of(shown, m.listening, m.listening && hearing),
        };
        let (line, hint) = match &m.pick {
            Some((line, hint)) if !m.held => ((line.clone(), true), hint.to_string()),
            _ => (
                line_of(m, Instant::now()),
                self::hint(mood, m.talk.as_deref(), m.mic, m.held),
            ),
        };
        (mood, line, m.fog, m.simple, hint)
    });
    let was = PUSHED.with(|p| {
        let mut p = p.borrow_mut();
        let was = Pushed {
            mood: p.mood,
            line: p.line.clone(),
            hint: p.hint.clone(),
            fog: p.fog,
            simple: p.simple,
        };
        *p = Pushed {
            mood: Some(mood),
            line: Some(line.clone()),
            hint: hint.clone(),
            fog: Some(fog),
            simple: Some(simple),
        };
        was
    });
    with_float(|f| {
        if was.fog != Some(fog) {
            f.set_fog(fog);
        }
        if was.simple != Some(simple) {
            f.set_simple(simple);
        }
        if was.mood != Some(mood) {
            f.set_mood(mood);
        }
        if was.line.as_ref() != Some(&line) {
            f.set_line(&line.0, line.1);
        }
        if was.hint != hint {
            f.set_hint(&hint);
        }
    });
    if was.mood != Some(mood) {
        with_edge(|e| e.set_mood(mood));
    }
    let pick = with_model(|m| m.pick.clone());
    with_edge(|e| e.set_pick(pick.as_ref().map(|(l, h)| (l.as_str(), *h))));
}

/// What the human did on the edge's tag: what they do on the cube while
/// it asks for the talk keys.
fn on_tag(e: tag::TagEvent) {
    match e {
        tag::TagEvent::Click => {
            if picking() {
                take_keys();
                send(Event::PickKeys);
            }
        }
        tag::TagEvent::KeysLost => {
            with_model(|m| m.keys = None);
        }
    }
}

fn start_pulse() {
    stop_pulse();
    PULSE.set(unsafe { SetTimer(None, 0, PULSE_MS, Some(pulse)) });
}

fn stop_pulse() {
    let id = PULSE.replace(0);
    if id != 0 {
        unsafe {
            let _ = KillTimer(None, id);
        }
    }
}

/// The open microphone and the voice moving the cube, and the line's time
/// running out: an error's red goes with its line.
unsafe extern "system" fn pulse(_: HWND, _: u32, _: usize, _: u32) {
    let now = Instant::now();
    let faded = with_model(|m| {
        let faded = m.line.until.is_some_and(|t| t <= now);
        if faded {
            m.line.until = None;
        }
        faded && m.state == OrbState::Error
    });
    // Through the one setter, so the phone hears the red is gone too.
    if faded {
        set_state(OrbState::Idle);
    }
    refresh();
    let level = match PUSHED.with(|p| p.borrow().mood) {
        Some(Mood::Hearing) if crate::dictate::held::held() => crate::dictate::held::level(),
        Some(Mood::Hearing) => crate::dictate::open::level(),
        Some(Mood::Speaking) => crate::voice::level(),
        _ => 0.0,
    };
    with_float(|f| f.set_voice(level));
    with_edge(|e| e.set_voice(level));
}

/// What the cube's window tells: called inside its window's messages, so
/// nothing here drops the cube ([`hide`] buries it).
fn on_float(e: float::Event) {
    match e {
        float::Event::Click => click(),
        float::Event::Moved(pos) => keep_place(pos),
        float::Event::Hover(_) => {}
        float::Event::Menu => open_menu(),
        float::Event::Key(vk) => key(vk),
        float::Event::Char(unit) => typed(unit),
        float::Event::KeysLost => {
            // Clicked away: the keys went with the click, nothing to give
            // back.
            if with_model(|m| m.keys.take().is_some()) {
                refresh();
            }
        }
        float::Event::Painted => painted(),
    }
}

/// A click on the cube: the keyboard while it asks for the talk keys, a
/// hush while its voice is heard, a stop while it works, else the mic switch. A
/// second click once the voice is cut stops the work. The shortcut
/// that silences it does the same, but for the mic switch.
fn click() {
    if picking() {
        take_keys();
        send(Event::PickKeys);
        return;
    }
    if crate::voice::speaking() {
        send(Event::Hush);
        return;
    }
    if working() {
        send(Event::Stop);
        return;
    }
    toggle_mic();
}

/// Flips the mic switch. The app opens or closes the microphone on the
/// event, which it does only while the cube is up; put away, the switch
/// still holds for the next time it comes up.
pub fn toggle_mic() {
    let on = with_model(|m| {
        m.mic = !m.mic;
        m.mic
    });
    refresh();
    send(Event::Mic(on));
}

/// The cube takes the keyboard, the human having asked by the chord, the
/// menu, or a click while it asks.
fn take_keys() {
    if with_model(|m| m.keys.is_some()) {
        return;
    }
    let front = unsafe { GetForegroundWindow() };
    // Typed to, it is the human's now, not the key's to put away.
    with_model(|m| {
        m.keys = Some(front);
        m.auto = false;
    });
    refresh();
    with_float(Float::take_keys);
    with_edge(Edge::take_keys);
}

/// The keyboard back to the window that had it.
fn give_back() {
    let Some(before) = with_model(|m| m.keys.take()) else {
        return;
    };
    refresh();
    unsafe {
        if !before.is_invalid() && IsWindow(Some(before)).as_bool() && !owns(before) {
            let _ = SetForegroundWindow(before);
        }
    }
}

fn key(vk: u16) {
    let down = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) } < 0;
    // AltGr is Ctrl and Alt, and types letters: no shortcut.
    let ctrl = down(VK_CONTROL) && !down(VK_MENU);
    match VIRTUAL_KEY(vk) {
        VK_RETURN => {
            let text = with_model(|m| std::mem::take(&mut m.typed).trim().to_string());
            give_back();
            if !text.is_empty() {
                send(Event::Text(text));
            }
        }
        VK_ESCAPE => {
            with_model(|m| m.typed.clear());
            give_back();
        }
        VK_BACK => edit(|t| {
            if ctrl {
                let kept = t.trim_end().rfind(' ').map_or(0, |i| i + 1);
                t.truncate(kept);
            } else {
                t.pop();
            }
        }),
        k if ctrl && k.0 == u16::from(b'V') => {
            if let Some(s) = crate::clipboard::get_text() {
                let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
                edit(|t| t.push_str(&s));
            }
        }
        _ => {}
    }
}

thread_local! {
    /// The first half of a character beyond the basic plane.
    static HIGH: Cell<Option<u16>> = const { Cell::new(None) };
}

fn typed(unit: u16) {
    let s = match unit {
        0xD800..=0xDBFF => {
            HIGH.set(Some(unit));
            return;
        }
        0xDC00..=0xDFFF => match HIGH.take() {
            Some(h) => String::from_utf16_lossy(&[h, unit]),
            None => return,
        },
        // Enter, Esc, Backspace and the shortcuts come as keys.
        u if u < 0x20 || u == 0x7F => return,
        u => String::from_utf16_lossy(&[u]),
    };
    // The human started typing over the voice: what they type matters
    // more than the rest of what it was saying.
    if crate::voice::speaking() {
        send(Event::Hush);
    }
    edit(|t| t.push_str(&s));
}

fn edit(f: impl FnOnce(&mut String)) {
    with_model(|m| {
        f(&mut m.typed);
        if m.typed.chars().count() > TYPED_MAX {
            m.typed = m.typed.chars().take(TYPED_MAX).collect();
        }
    });
    refresh();
}

/// Whether the cube shows it at work or its voice is heard: what a click
/// stops, since what the human sees working they must be able to cut.
fn working() -> bool {
    let state = with_model(|m| m.state);
    matches!(
        state,
        OrbState::Thinking | OrbState::Acting | OrbState::Speaking
    ) || crate::voice::speaking()
}

/// The menu's lines, by id.
const MIC: usize = 1;
const VOICE: usize = 2;
const SHOW: usize = 3;
const TYPE: usize = 4;
const FOG: usize = 5;
const SETTINGS: usize = 6;
const HIDE: usize = 7;
const STOP: usize = 8;
const EDGE_FACE: usize = 9;
const PICK: usize = 10;
/// The first running goal's line, and one more for each after it.
const GOALS: usize = 100;

/// The right click's menu: everything the cube does not show. Its modal
/// loop runs inside the cube's message, so nothing the loop handles may
/// drop the cube: [`hide`] buries it instead.
pub(crate) fn open_menu() {
    let (mic, voice, fog, mute_key, push) =
        with_model(|m| (m.mic, m.voice, m.fog, m.mute_key.clone(), m.push));
    let mute = if mic {
        "Mute microphone"
    } else {
        "Unmute microphone"
    };
    let check = |id, label: &str, on| Item::Action {
        id,
        label: label.to_string(),
        checked: on,
        bold: false,
    };
    let mut items = vec![];
    if working() {
        items.push(Item::action(STOP, "Stop"));
        items.push(Item::Separator);
    }
    let goals = goals::menu_lines();
    if !goals.is_empty() {
        for (i, (_, line)) in goals.iter().enumerate() {
            items.push(Item::action(GOALS + i, line));
        }
        items.push(Item::Separator);
    }
    items.extend([
        Item::action(
            MIC,
            match mute_key {
                Some(key) => format!("{mute}	{key}"),
                None => mute.to_string(),
            },
        ),
        check(VOICE, "Voice", voice),
        Item::action(SHOW, "Show what it is doing"),
        Item::action(TYPE, "Type to it"),
        check(FOG, "Fog", fog),
        Item::action(EDGE_FACE, "Move to the screen's edge"),
    ]);
    if push {
        items.push(Item::action(PICK, "Choose talk keys"));
    }
    items.extend([
        Item::Separator,
        Item::action(SETTINGS, "Settings"),
        Item::action(HIDE, "Hide"),
    ]);
    match menu::popup(&items) {
        Some(STOP) => send(Event::Stop),
        Some(MIC) => toggle_mic(),
        Some(VOICE) => {
            let on = with_model(|m| {
                m.voice = !m.voice;
                m.voice
            });
            send(Event::Voice(on));
        }
        Some(SHOW) => send(Event::Show),
        Some(TYPE) => take_keys(),
        Some(FOG) => {
            set_fog(!fog);
            send(Event::Fog(!fog));
        }
        Some(EDGE_FACE) => {
            set_face(Face::Edge);
            send(Event::Face(Face::Edge));
        }
        Some(SETTINGS) => crate::app::open_hireling_settings(),
        Some(PICK) => send(Event::PickKeys),
        Some(HIDE) => hide(),
        Some(i) if i >= GOALS => {
            if let Some((goal, _)) = goals.get(i - GOALS) {
                goals::ask_stop(goal);
            }
        }
        _ => {}
    }
}

/// Where a new cube goes: where the human last left it, while that
/// monitor is plugged in, else the bottom middle of the primary.
fn place_new() -> (i32, i32) {
    let primary = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
    let (_, primary_name) = monitor_info(primary);
    let left = spots::last(&primary_name)
        .and_then(|spot| Some((monitor_named(&spot.monitor)?, spot.offset)));
    let monitor = left.map_or(primary, |(m, _)| m);
    let s = scale_of(monitor);
    let size = ((CROP_W * s).ceil() as i32, (CROP_H * s).ceil() as i32);
    let (work, _) = monitor_info(monitor);
    match left {
        Some((_, offset)) => place::kept(work, size, offset),
        None => place::bottom_middle(work, size, (BOTTOM_GAP * s).round() as i32),
    }
}

/// The monitor plugged in under the device name `name`, if any.
fn monitor_named(name: &str) -> Option<HMONITOR> {
    unsafe extern "system" fn each(
        m: HMONITOR,
        _: HDC,
        _: *mut RECT,
        out: LPARAM,
    ) -> windows::core::BOOL {
        let out = unsafe { &mut *(out.0 as *mut Vec<HMONITOR>) };
        out.push(m);
        true.into()
    }
    let mut all: Vec<HMONITOR> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(each),
            LPARAM(&mut all as *mut Vec<HMONITOR> as isize),
        );
    }
    all.into_iter().find(|m| monitor_info(*m).1 == name)
}

/// Keeps where the human dragged it, the one place it opens at next.
fn keep_place(pos: (i32, i32)) {
    let Some(mid) = with_float(|f| {
        let m = f.middle();
        (pos.0 + m.0, pos.1 + m.1)
    }) else {
        return;
    };
    let (work, device) = monitor_info(monitor_at(mid));
    if !device.is_empty() {
        spots::set(&device, (pos.0 - work[0], pos.1 - work[1]));
    }
}

fn monitor_at(p: (i32, i32)) -> HMONITOR {
    unsafe { MonitorFromPoint(POINT { x: p.0, y: p.1 }, MONITOR_DEFAULTTONEAREST) }
}

/// The monitor's work area and device name.
fn monitor_info(monitor: HMONITOR) -> (Box4, String) {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    unsafe {
        if GetMonitorInfoW(
            monitor,
            &mut info as *mut MONITORINFOEXW as *mut MONITORINFO,
        )
        .as_bool()
        {
            let w = info.monitorInfo.rcWork;
            let end = info
                .szDevice
                .iter()
                .position(|c| *c == 0)
                .unwrap_or(info.szDevice.len());
            (
                [w.left, w.top, w.right, w.bottom],
                String::from_utf16_lossy(&info.szDevice[..end]),
            )
        } else {
            ([0, 0, 1280, 720], String::new())
        }
    }
}

fn scale_of(monitor: HMONITOR) -> f32 {
    let (mut dx, mut dy) = (96u32, 96u32);
    unsafe {
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
    }
    dx.max(96) as f32 / 96.0
}

thread_local! {
    /// The trace turn whose next paint is the first the human sees of it.
    static UNSHOWN: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Marks `orb.shown` in turn `turn` at the cube's next frame: how long
/// after the human stopped speaking the orb first showed anything, which
/// the work the app does before it returns to painting adds to.
pub fn trace_shown(turn: &str) {
    UNSHOWN.with(|u| *u.borrow_mut() = Some(turn.to_string()));
}

/// A frame reached the screen.
fn painted() {
    if let Some(turn) = UNSHOWN.with(|u| u.borrow_mut().take()) {
        horadric_core::hireling_trace::mark(&turn, "orb.shown", None, "");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn at_rest_the_cube_listens_hears_or_is_muted() {
        let rest = |listening, hearing| mood_of(OrbState::Idle, listening, hearing);
        assert_eq!(rest(true, false), Mood::Listening);
        assert_eq!(rest(true, true), Mood::Hearing);
        assert_eq!(rest(false, false), Mood::Muted);
        // At work, the work shows, the microphone open or not.
        assert_eq!(mood_of(OrbState::Thinking, false, false), Mood::Thinking);
        assert_eq!(mood_of(OrbState::Acting, true, true), Mood::Acting);
        assert_eq!(mood_of(OrbState::Speaking, true, false), Mood::Speaking);
        assert_eq!(mood_of(OrbState::Error, true, false), Mood::Error);
    }

    #[test]
    fn typing_shows_over_the_work() {
        assert_eq!(
            shown_state(OrbState::Thinking, true, true),
            OrbState::Typing
        );
        assert_eq!(
            shown_state(OrbState::Thinking, false, false),
            OrbState::Thinking
        );
        assert_eq!(mood_of(OrbState::Typing, false, false), Mood::Typing);
    }

    #[test]
    fn speaking_shows_exactly_while_the_voice_is_heard() {
        for state in [OrbState::Idle, OrbState::Thinking, OrbState::Acting] {
            assert_eq!(shown_state(state, false, true), OrbState::Speaking);
        }
        // Cut or done, a turn still out is at work again.
        assert_eq!(
            shown_state(OrbState::Speaking, false, false),
            OrbState::Thinking
        );
        // An error is never hidden behind the voice.
        assert_eq!(shown_state(OrbState::Error, false, true), OrbState::Error);
        // The hint says what a click does then.
        assert!(hint_for(Mood::Speaking).contains("hush"));
        assert!(hint_for(Mood::Acting).contains("stops"));
    }

    #[test]
    fn the_hint_names_the_talk_key_while_push_to_talk_is_on() {
        let k = Some("Mouse 5");
        assert_eq!(
            hint(Mood::Muted, k, true, false),
            "hold Mouse 5 to talk, click mutes"
        );
        assert_eq!(
            hint(Mood::Muted, k, false, false),
            "muted, click so Mouse 5 talks"
        );
        assert_eq!(
            hint(Mood::Listening, k, true, true),
            "let go of Mouse 5 to send"
        );
        assert_eq!(hint(Mood::Acting, k, true, false), hint_for(Mood::Acting));
        assert_eq!(hint(Mood::Muted, None, false, false), hint_for(Mood::Muted));
    }

    #[test]
    fn the_line_is_the_caret_or_the_last_words_in_their_time() {
        let now = Instant::now();
        let mut m = Model {
            line: Line {
                text: "clicking reply".into(),
                own: true,
                until: Some(now + SAID_FOR),
            },
            ..Model::default()
        };
        assert_eq!(line_of(&m, now), ("clicking reply".to_string(), true));
        assert_eq!(line_of(&m, now + SAID_FOR).0, "");
        m.keys = Some(HWND::default());
        assert_eq!(line_of(&m, now).0, CARET.to_string());
        m.typed = "move it to friday at ten please".into();
        let (l, own) = line_of(&m, now);
        assert!(!own);
        assert!(l.ends_with(CARET));
        assert!(l.chars().count() <= LINE_CHARS, "{l}");
    }
}
