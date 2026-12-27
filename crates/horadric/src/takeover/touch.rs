//! The engine's half of the Hireling's stops (docs/plan/skydive.md, step
//! 3): a look at the human's touch right before every `SendInput`, and
//! programs that run as administrator only behind the `hireling_elevated`
//! setting, through the elevated helper and its own hooks.
//!
//! The app's hooks tell the human's input from sent input; this process
//! can not, since all it has is `GetAsyncKeyState`. And after the app says
//! yes the engine still brings the window forward and reads its target
//! again before it sends, so a touch in that gap would be seen by nobody.
//! So the app keeps the times in named shared memory, and [`may_send`]
//! reads them in `send`: a read of memory costs no call and no round trip,
//! where a question to the app is milliseconds and leaves the same gap
//! again.
//!
//! A touch holds the input back and ends nothing (decided 2026-12-21): the
//! action waits until the hand has been off for a second
//! ([`wait_for_hand`]), reads its target again and goes on. Only the human's
//! stop ends it: Esc twice, the talk chord, a stop said or typed, takeover
//! turned off. A watch that is gone holds nothing back.
//!
//! None of this applies to any session but the Hireling's: every other
//! keeps its glide, which the held Esc stops. Windows asking for
//! administrator rights is the one exception: no session sends input while
//! it does ([`uac_up`]).
//!
//! In the elevated helper this runs too, and there the helper's own hooks
//! (`takeover_helper/hooks.rs`) are asked too: the app's memory can be
//! written by any program of the user, so in an elevated process it may only
//! ever hold back more.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use horadric_core::hireling_stops::{self as stops, Flag, Hand, Refusal, WORDS};
use horadric_core::hireling_trace::mark_here;
use serde_json::Value;
use windows::core::HSTRING;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Memory::{
    MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, GetThreadDesktop, GetUserObjectInformationW, OpenInputDesktop,
    DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, HDESK, UOI_NAME,
};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetLastInputInfo, LASTINPUTINFO, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_MOVE,
    MOUSEEVENTF_VIRTUALDESK,
};
use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, SetCursorPos};

use crate::takeover_helper::hooks;

use super::{absolute, foreground, mouse, mouse_held, send, BLOCKED};

/// The app said this session is the Hireling's, in an answer to
/// `desktop.allow`. Kept for the process, since a session never stops
/// being one.
static TOLD: AtomicBool = AtomicBool::new(false);

/// The app said this session is not the Hireling's: the environment's
/// word alone, which a session could give itself, then counts for nothing.
static DENIED: AtomicBool = AtomicBool::new(false);

/// When the app said yes to the action under way, on the stops' clock
/// ([`clock`]).
static GO_AHEAD: AtomicU64 = AtomicU64::new(0);

/// In the elevated helper: when the app's yes reached it, on its own
/// clock, which the session it came through can not move.
static RECEIVED: AtomicU64 = AtomicU64::new(0);

/// When the human's hand was last found off, before the target of the
/// action under way was read: a touch since then has it read again.
static LOOKED: AtomicU64 = AtomicU64::new(0);

/// How often a wait looks whether the hand is off.
const LOOK_EVERY: Duration = Duration::from_millis(50);
/// How often a long wait calls back: the app may have takeover turned off
/// meanwhile, and a helper that says nothing for longer than
/// `takeover_helper::SILENCE` is taken for hung.
const TICK: Duration = Duration::from_secs(20);
/// How often a wait asks the app for its hooks back once they went silent.
const ASK_AGAIN_US: u64 = 2_000_000;

thread_local! {
    /// Why the last send of this action was refused, for its result. On
    /// the thread that sends, which is the one that reports.
    static REFUSED: Cell<Option<&'static str>> = const { Cell::new(None) };
    /// This thread runs the Hireling's reflexes in the app's process,
    /// which has no `HORADRIC_HIRELING` of its own.
    static REFLEX: Cell<bool> = const { Cell::new(false) };
}

/// Whether this is the Hireling's session: a reflex's thread, the app's
/// word, or `HORADRIC_HIRELING=1` in this process until the app has said
/// no. Everything of the engine that is the Hireling's asks this one. A
/// session that only claims to be it is judged as any other session is.
pub(crate) fn hireling() -> bool {
    static ENV: OnceLock<bool> = OnceLock::new();
    let env =
        *ENV.get_or_init(|| stops::is_hireling(std::env::var(stops::HIRELING_ENV).ok().as_deref()));
    is_it(
        env,
        REFLEX.get(),
        TOLD.load(Ordering::Acquire),
        DENIED.load(Ordering::Acquire),
    )
}

/// [`hireling`] from what each source says. The app's yes outlives a no,
/// since a session never stops being the Hireling's.
fn is_it(env: bool, reflex: bool, told: bool, denied: bool) -> bool {
    reflex || told || (env && !denied)
}

/// Whether the app has not said yet who this session is.
pub(crate) fn unsaid() -> bool {
    !REFLEX.get() && !TOLD.load(Ordering::Acquire) && !DENIED.load(Ordering::Acquire)
}

/// Whether this thread runs one of the Hireling's reflexes, in the app's
/// own process.
pub(crate) fn in_reflex() -> bool {
    REFLEX.get()
}

/// Runs `f` as the Hireling, on this thread: for its reflexes, whose
/// engine runs in the app's process.
pub(crate) fn as_reflex<T>(f: impl FnOnce() -> T) -> T {
    struct Reset(bool);
    impl Drop for Reset {
        fn drop(&mut self) {
            REFLEX.set(self.0);
        }
    }
    let _reset = Reset(REFLEX.replace(true));
    f()
}

/// For a click that sends no input but works the program all the same (a
/// list expanded, a box ticked, a row picked through UI Automation): the
/// same look at the stops and the window in front as a send, but not at
/// the human's touch, since such a click takes neither the mouse nor the
/// keyboard from them, so they go on working while it is done. Esc twice,
/// the talk chord, Windows asking for administrator rights and a locked PC
/// still stop it here, a spoken stop and takeover turned off in the app
/// before this.
pub(super) fn may_act() -> Result<(), String> {
    may_do(Look::Act)
}

/// For a value set through UI Automation. No input is sent, so `send`
/// never looks, yet a touch holds it back as it holds typed keys: it
/// overwrites a field the human may be typing in.
pub(super) fn may_set() -> Result<(), String> {
    may_do(Look::Input)
}

/// What a look before an action is for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Look {
    /// Takes the mouse or the keyboard, or writes where the human may be
    /// typing: waits for their hand.
    Input,
    /// Takes neither, or is the rest of a stroke whose button is down.
    Act,
}

fn may_do(what: Look) -> Result<(), String> {
    if may(what) {
        return Ok(());
    }
    // Taken, so `explain` does not say it a second time.
    Err(format!(
        "nothing was done: {}",
        REFUSED.take().unwrap_or("the Hireling may not act now")
    ))
}

/// Takes the app's word on whether this session is the Hireling's, from
/// any of its answers. The app knows by having started the session itself,
/// so its yes holds even when `HORADRIC_HIRELING` never reached this
/// process: without it the app would take this for the Hireling (no glide)
/// while the engine skipped the looks at the human's stops. Its no holds
/// against that variable: without it a session that set it for itself
/// would have none of its risky actions told to the app.
pub(crate) fn told(answer: &Value) {
    // A reflex's thread is the Hireling's already, and the flag is the
    // whole process's: in the app's process it would make every other
    // use of the engine there the Hireling's too.
    if REFLEX.get() {
        return;
    }
    match answer["hireling"].as_bool() {
        Some(true) => TOLD.store(true, Ordering::Release),
        Some(false) => DENIED.store(true, Ordering::Release),
        None => {}
    }
}

/// Takes the app's answer to an operate action: the yes is when this
/// action's input may begin, and a stop from then on ends it. The app says
/// when it decided (`at`), which closes the gap of the answer's way here as
/// well.
pub(super) fn heard(answer: &Value) {
    told(answer);
    if answer["allowed"] == true {
        let now = clock();
        // Never ahead of now: a stop before it would be hidden.
        let at = answer["at"].as_u64().map_or(now, |at| at.min(now));
        GO_AHEAD.store(at, Ordering::Release);
        LOOKED.store(at, Ordering::Release);
        REFUSED.set(None);
        if !hireling() {
            return;
        }
        // The helper's hooks count from when it had the yes.
        if hooks::is_helper() {
            RECEIVED.store(now, Ordering::Release);
            hooks::watch();
        }
        // The app may have started again since its memory was found, with
        // memory of its own.
        if !watched() {
            open();
        }
        if !watched() {
            mark_here("input.unwatched", None, "");
        }
    }
}

/// Whether `send` may go on, asked right before every `SendInput`. Always
/// for any session but the Hireling's.
pub(super) fn may_send() -> bool {
    may(Look::Input)
}

/// [`may_send`] for the rest of a stroke whose button is down: a touch
/// does not cut it, since letting go halfway drops what is dragged where
/// nobody wants it. A stop does.
pub(super) fn may_go_on() -> bool {
    may(Look::Act)
}

/// Whether input that carries nothing may be sent (the move of nothing
/// that lets this process bring a window forward): only Windows' own
/// question is in its way.
pub(super) fn may_nudge() -> bool {
    uac_up().is_none()
}

/// Whether an action may go on now.
fn may(what: Look) -> bool {
    if let Some(why) = uac_up() {
        mark_here("input.refused", None, "uac");
        REFUSED.set(Some(why));
        return false;
    }
    if !hireling() {
        return true;
    }
    let Err(r) = check(what) else {
        return true;
    };
    mark_here("input.refused", None, r.word());
    REFUSED.set(Some(r.says()));
    false
}

/// Whether an action that failed did so with the human's hand on the mouse
/// or the keys since its target was read, so that it is done again once
/// the hand is off ([`wait_for_hand`]). Whatever it failed of: a window of
/// theirs that took the front or lies over the target is the same touch.
pub(super) fn touched() -> bool {
    hireling() && check(Look::Input) == Err(Refusal::Touched)
}

/// Waits until the human's hand is off the mouse and the keys, for a
/// second since the last touch, and says whether it had to. The caller
/// reads its target after it: the human may have moved it. Without end,
/// since the hand may stay for as long as they like. Their stop ends it, a
/// stop since the app's yes when the action is `allowed` already and one
/// from now on when not, and so does an error of `tick`, called every
/// [`TICK`] of a long wait. No wait for any session but the Hireling's.
///
/// Hooks that are gone from the start hold nothing back. Ones that go
/// silent during the wait say nothing of the hand they last heard, so then
/// `tick` is called to have the app put them back, and Windows' own last
/// input is gone by meanwhile.
pub(super) fn wait_for_hand(
    allowed: bool,
    mut tick: impl FnMut(Duration) -> Result<(), String>,
) -> Result<bool, String> {
    if !hireling() {
        return Ok(false);
    }
    let begun = clock();
    let since = match allowed {
        true => GO_AHEAD.load(Ordering::Acquire),
        false => begun,
    };
    let mut ticked = begun;
    REFUSED.set(None);
    let mut touched_last = begun;
    let mut waited = false;
    let mut heard = false;
    let mut asked = 0;
    loop {
        if hooks::is_helper() {
            hooks::renew();
        }
        let now = clock();
        let watched = watched();
        heard |= watched;
        let silent = heard && !watched;
        let at = match hand(since, now) {
            Hand::Off if silent => stops::hand_unheard(input_idle()),
            at => at,
        };
        let wait = match at {
            Hand::Stopped => {
                mark_here("input.refused", None, Refusal::Stopped.word());
                return Err(Refusal::Stopped.says().to_string());
            }
            Hand::On(left) => {
                touched_last = now;
                Duration::from_micros(left).min(LOOK_EVERY)
            }
            Hand::Off
                if stops::held_counts(
                    mouse_held(),
                    press_heard(now),
                    now.saturating_sub(touched_last),
                ) =>
            {
                LOOK_EVERY
            }
            Hand::Off => {
                LOOKED.store(now, Ordering::Release);
                if waited {
                    let ms = now.saturating_sub(begun) / 1000;
                    mark_here("input.waited", None, &format!("{ms} ms"));
                }
                return Ok(waited);
            }
        };
        waited = true;
        let ask = silent && now.saturating_sub(asked) >= ASK_AGAIN_US;
        if ask || now.saturating_sub(ticked) >= TICK.as_micros() as u64 {
            (ticked, asked) = (now, now);
            tick(Duration::from_micros(now.saturating_sub(begun)))?;
        }
        std::thread::sleep(wait);
    }
}

/// How long ago Windows had any input, in microseconds, a program's own
/// included: nothing of ours is sent while an action waits.
fn input_idle() -> Option<u64> {
    let mut info = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    let said = unsafe { GetLastInputInfo(&mut info) }.as_bool();
    // Both wrap together, 49 days up.
    said.then(|| u64::from(unsafe { GetTickCount() }.wrapping_sub(info.dwTime)) * 1000)
}

/// Whether hooks that answer heard the human press a mouse button that is
/// not up yet.
fn press_heard(now: u64) -> bool {
    let own = hooks::is_helper() && watched() && hooks::own().held != 0;
    own || read().is_some_and(|f| f.held != 0 && stops::watched(Some(&f), now))
}

fn hand(since: u64, now: u64) -> Hand {
    let app = read();
    match hooks::is_helper() {
        true => stops::helper_hand(&hooks::own(), app.as_ref(), since, now),
        false => stops::hand(app.as_ref(), since, now),
    }
}

/// Whether the hooks that hear the human's stop and touch answer, so a
/// held Esc need not be looked for.
pub(super) fn watched() -> bool {
    let now = clock();
    if hooks::is_helper() {
        let own = Flag {
            magic: stops::MAGIC,
            ..hooks::own()
        };
        return stops::watched(Some(&own), now);
    }
    stops::watched(read().as_ref(), now)
}

/// Why the human stopped the Hireling since the app's last yes (Esc twice,
/// the talk chord, a stop said or typed): for `takeover_do` to drop the
/// rest of a script between actions, before the next is even asked about.
/// None for any other session.
pub(super) fn stopped() -> Option<&'static str> {
    if !hireling() {
        return None;
    }
    (check(Look::Act) == Err(Refusal::Stopped)).then_some(Refusal::Stopped.says())
}

fn check(what: Look) -> Result<(), Refusal> {
    let go_ahead = GO_AHEAD.load(Ordering::Acquire);
    let looked = LOOKED.load(Ordering::Acquire);
    if hooks::is_helper() {
        let received = RECEIVED.load(Ordering::Acquire);
        let (own, app) = (hooks::own(), read());
        return match what {
            Look::Input => stops::helper_may_send(&own, app, go_ahead, received, looked, clock()),
            Look::Act => stops::helper_may_act(&own, app, go_ahead, received),
        };
    }
    match what {
        Look::Input => stops::may_send(read(), go_ahead, looked, clock()),
        Look::Act => stops::may_act(read(), go_ahead),
    }
}

/// Why no input may be sent while Windows asks for administrator rights,
/// for any session: on the secure desktop the input desktop is Windows'
/// own, and with that turned off its question is a window of
/// `consent.exe` in front. That question is the human's alone, so it is
/// never clicked or typed in, and the session is told to say so.
fn uac_up() -> Option<&'static str> {
    let mine = unsafe { GetThreadDesktop(GetCurrentThreadId()) }
        .ok()
        .and_then(desktop_name);
    let input = unsafe { OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS) }
        .ok()
        .and_then(|d| {
            let name = desktop_name(d);
            let _ = unsafe { CloseDesktop(d) };
            name
        });
    if !stops::input_desktop_ours(input.as_deref(), mine.as_deref()) {
        return Some(stops::UAC_PROMPT);
    }
    let (id, pid) = foreground()?;
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(super::hwnd(id), &mut buf) };
    let class = String::from_utf16_lossy(&buf[..n.max(0) as usize]);
    let (_, path) = super::exe_of(pid);
    stops::consent_window(&class, &path).then_some(stops::UAC_PROMPT)
}

/// A desktop's name, as Windows keeps it.
fn desktop_name(d: HDESK) -> Option<String> {
    let mut buf = [0u16; 64];
    let mut needed = 0u32;
    unsafe {
        GetUserObjectInformationW(
            HANDLE(d.0),
            UOI_NAME,
            Some(buf.as_mut_ptr().cast()),
            (buf.len() * 2) as u32,
            Some(&mut needed),
        )
        .ok()?;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..end]))
}

/// Now on the stops' clock, the one the app stamps the memory with:
/// `QueryPerformanceCounter`, one counter for the whole machine that
/// never goes back, where the wall clock does when Windows sets it.
pub(crate) fn clock() -> u64 {
    static PER_SECOND: OnceLock<i64> = OnceLock::new();
    let per_second = *PER_SECOND.get_or_init(|| {
        let mut f = 0;
        let _ = unsafe { QueryPerformanceFrequency(&mut f) };
        f
    });
    let mut ticks = 0;
    let _ = unsafe { QueryPerformanceCounter(&mut ticks) };
    stops::ticks_us(ticks, per_second)
}

/// Puts the pointer back after a click. For the Hireling a `SendInput`
/// move, which the app's hook surely sees as sent, where whether it sees
/// a `SetCursorPos` as sent is not leaned on. It goes through `send`, so
/// after a touch the pointer is left where the human has it.
pub(super) fn put_back(x: i32, y: i32, desk: [i32; 4]) {
    if !hireling() {
        let _ = unsafe { SetCursorPos(x, y) };
        return;
    }
    let (ax, ay) = absolute(x, y, desk);
    let at = MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK | MOUSEEVENTF_MOVE;
    send(&[mouse(ax, ay, at)]);
}

/// The result of an action, with a refusal of its input said plainly: a
/// failed send otherwise reads as Windows having blocked it.
pub(super) fn explain<T>(result: Result<T, String>) -> Result<T, String> {
    let why = REFUSED.take();
    match (result, why) {
        (Err(no), Some(why)) if no.contains(BLOCKED) => Err(no.replace(BLOCKED, why)),
        (Err(no), Some(why)) => Err(format!("{no} ({why})")),
        (result, _) => result,
    }
}

/// What a Hireling session hears of a window whose program runs above it,
/// unless the human turned on `hireling_elevated`: Windows lets no program
/// send input to one that runs as administrator, so only the elevated
/// helper can, and that is the human's to turn on. The app says the same
/// by its own copy of the setting.
pub(super) fn refuse_walled(walled: Option<&str>) -> Option<String> {
    let why = walled.filter(|_| hireling() && !elevated_allowed())?;
    // Short and plain: the talker says it aloud as it is.
    Some(format!(
        "That program runs as administrator (or Windows will not say how it runs), and Windows \
         does not let me into it. Turn on \"Work in programs running as administrator\" in \
         Settings, Hireling, and I can, or start the program again without administrator rights. \
         Nothing was read or sent ({why})."
    ))
}

/// Whether the `hireling_elevated` setting is on in the app's state file,
/// read again at most every two seconds. The file is the user's to write,
/// so this is no wall: it only spares the call a trip, and the app's own
/// copy and the helper's hooks decide.
fn elevated_allowed() -> bool {
    static READ: Mutex<Option<(std::time::Instant, bool)>> = Mutex::new(None);
    let Ok(mut read) = READ.lock() else {
        return false;
    };
    if let Some((at, on)) = *read {
        if at.elapsed() < std::time::Duration::from_secs(2) {
            return on;
        }
    }
    let on = horadric_hooks::state_dir()
        .and_then(|dir| std::fs::read(dir.join("state.json")).ok())
        .is_some_and(|state| stops::elevated_on(&state));
    *read = Some((std::time::Instant::now(), on));
    on
}

/// The memory's words as they are now, None when the app has none.
pub(crate) fn read() -> Option<Flag> {
    let mut view = VIEW.lock().ok()?;
    if view.is_none() {
        *view = map();
    }
    let at = view.as_ref()?.at as *const AtomicU64;
    let mut w = [0u64; WORDS];
    for (i, word) in w.iter_mut().enumerate() {
        // The view is a page at least, page aligned, and stays mapped
        // while the lock is held; the app writes each word whole.
        *word = unsafe { (*at.add(i)).load(Ordering::Acquire) };
    }
    Some(Flag::from_words(w))
}

/// The app's memory, mapped read only.
struct View {
    mapping: isize,
    at: usize,
}

impl Drop for View {
    fn drop(&mut self) {
        unsafe {
            let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.at as *mut _,
            });
            let _ = CloseHandle(HANDLE(self.mapping as *mut _));
        }
    }
}

static VIEW: Mutex<Option<View>> = Mutex::new(None);

/// Opens the app's memory afresh, in place of what was open. Some when it
/// was there to open.
fn open() -> Option<()> {
    let fresh = map()?;
    *VIEW.lock().ok()? = Some(fresh);
    Some(())
}

/// Maps the app's memory, read only.
fn map() -> Option<View> {
    let name = HSTRING::from(stops::flag_name(horadric_hooks::dev() || hooks::dev()));
    unsafe {
        let mapping = OpenFileMappingW(FILE_MAP_READ.0, false, &name).ok()?;
        // All of it, a page at least: an app from before the last word was
        // added made it shorter, and that word then reads 0.
        let at = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0).Value;
        if at.is_null() {
            let _ = CloseHandle(mapping);
            return None;
        }
        Some(View {
            mapping: mapping.0 as isize,
            at: at as usize,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::is_it;

    #[test]
    fn the_apps_word_on_who_the_hireling_is_goes_over_the_environments() {
        // Its own env, before the app has said anything and after its yes.
        assert!(is_it(true, false, false, false));
        assert!(is_it(false, false, true, false));
        // A session that set the variable for itself is told no.
        assert!(!is_it(true, false, false, true));
        assert!(!is_it(false, false, false, false));
        // A reflex's thread is it whatever the process is.
        assert!(is_it(false, true, false, true));
        assert!(is_it(true, false, true, true));
    }
}
