//! The Hireling's stops on the app's side (docs/plan/skydive.md, step 3):
//! the human's touch, Esc twice and the talk chord.
//!
//! While the Hireling has a run in flight, from its first allowed action
//! of a turn until the turn ends or is stopped, a low level keyboard hook
//! and a low level mouse hook are in. They are out otherwise: a mouse hook
//! is called for every move of the mouse on the machine, and with no run in
//! flight Esc means nothing to the Hireling, however busy it is or loud,
//! since the human presses it for their own programs all the time. What
//! counts is the human's input, never one a
//! program sent (the engine's own included): any key down, any button
//! down, the wheel, and movement past a few pixels (`hireling_stops`). A
//! touch ends nothing: the engine waits with its next input until the hand
//! is off and goes on by itself (decided 2026-12-21). Esc twice or the talk
//! chord stops the run. Esc is left alone, during a run too, where the
//! program in front is plainly the human's own and not one the run acts in
//! ([`stops::Fronts`]).
//!
//! The engine that sends the input is another process, `horadric mcp`, and
//! it must look right before every `SendInput`, after the app's yes. So the
//! times go into named shared memory ([`stops::flag_name`]), which the
//! engine reads without a call: the last touch, the last stop, and the hook
//! thread's beat, which says the hooks are still in. Shared memory and not
//! a named event, because a time tells how long the hand has been off, and
//! a stop after the engine's yes from one before, where one bit does not.
//! Hooks that would not go in are tried again with every beat, and the
//! Hireling acts meanwhile.
//!
//! The hooks live on a thread of their own that does nothing but pump
//! messages: Windows calls a low level hook before it delivers the input
//! to anyone and waits for it, so on the UI thread one slow frame would
//! stall the mouse of the whole machine, and Windows drops a hook that is
//! slow without a word. Not on `input.rs`'s thread: that one lives as long
//! as control is on, which is not the run's life. Each callback reads the
//! flags, compares a point, stores a number; what the Hireling does about
//! a touch is done after it returns.
//!
//! In a program that runs as administrator these hooks most likely hear
//! nothing, and the elevated helper hooks the human's input itself. What
//! it hears it publishes in memory of its own ([`stops::helper_flag_name`]),
//! labelled high so nothing that is not elevated can write it. The app
//! reads it ([`from_helper`]) before every yes and with every beat, to
//! stop the Hireling as its own hooks would, and takes its word on what to
//! spare: the human answering the helper's own question. The helper hears
//! Esc in every other program too, and leaves it to these hooks there
//! ([`stops::helper_esc_counts`]), told by [`stops::W_RUN`] when no run is
//! in flight and nobody is to count it.

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Mutex;
use std::time::Duration;

use horadric_core::hireling_stops::{
    self as stops, Buttons, EscTaps, Fronts, HelperFlag, Input, Movement, Tap,
};
use horadric_core::hireling_trace as trace;
use windows::core::HSTRING;
use windows::Win32::Foundation::{
    CloseHandle, LocalFree, HANDLE, HLOCAL, HWND, INVALID_HANDLE_VALUE, LPARAM, LRESULT, POINT,
    WPARAM,
};
use windows::Win32::Security::Authorization::{GetSecurityInfo, SE_KERNEL_OBJECT};
use windows::Win32::Security::{
    GetAce, GetSidSubAuthority, GetSidSubAuthorityCount, ACE_HEADER, ACL,
    LABEL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SYSTEM_MANDATORY_LABEL_ACE,
};
use windows::Win32::Storage::FileSystem::READ_CONTROL;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, OpenFileMappingW, FILE_MAP_READ, FILE_MAP_WRITE,
    PAGE_READWRITE,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE, VK_LWIN, VK_RWIN};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetAncestor, GetForegroundWindow, GetMessageW, GetWindowThreadProcessId,
    KillTimer, PeekMessageW, PostThreadMessageW, SetTimer, SetWindowsHookExW, UnhookWindowsHookEx,
    WindowFromPoint, GA_ROOT, HC_ACTION, HHOOK, KBDLLHOOKSTRUCT, LLKHF_ALTDOWN, MSG,
    MSLLHOOKSTRUCT, PM_NOREMOVE, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_MBUTTONDOWN, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_SYSKEYDOWN,
    WM_TIMER, WM_USER, WM_XBUTTONDOWN,
};

/// A run is in flight: a touch holds its next input back, and Esc is
/// swallowed where [`FRONTS`] says it counts.
static ACTING: AtomicBool = AtomicBool::new(false);
/// Whose the program in front is, for Esc. Held for a look or a push only,
/// and the hooks' callbacks never wait for it.
static FRONTS: Mutex<Fronts> = Mutex::new(Fronts::new());
/// What the hooks heard and the Hireling has not been told, [`STOPPED`]. A
/// touch is none of it: it is the engine's to wait for, from the memory.
static HEARD: AtomicU8 = AtomicU8::new(0);
const STOPPED: u8 = 2;
/// The talk chord's stop, told straight from [`chord_down`].
const CHORD: u8 = 4;
/// When [`act`] was last called, for the run's end when nobody says so.
static LAST_ACT: AtomicU64 = AtomicU64::new(0);
/// When the human last touched the mouse or the keys in a run.
static LAST_TOUCH: AtomicU64 = AtomicU64::new(0);
/// When an action of the run last said it still waits for the human's
/// hand ([`renew`]).
static LAST_WAIT: AtomicU64 = AtomicU64::new(0);

/// The shared memory's first word, 0 until it was made.
static MEMORY: AtomicUsize = AtomicUsize::new(0);

/// The `hireling_elevated` setting: the Hireling works in programs that
/// run as administrator, through the elevated helper and its own hooks.
/// Off until the human has tried those (docs/hireling-testing.md).
static ELEVATED: AtomicBool = AtomicBool::new(false);

/// The elevated helper's memory, mapped read only, 0 until it was found.
static HELPER: AtomicUsize = AtomicUsize::new(0);
/// Its label says only an elevated process could have written it.
static HELPER_TRUSTED: AtomicBool = AtomicBool::new(false);
/// When the helper's memory was last looked for, so a missing one costs
/// a call at most twice a second.
static HELPER_LOOKED: AtomicU64 = AtomicU64::new(0);
/// The helper's touch and stop the Hireling was last told of.
static HELPER_SEEN: Mutex<(u64, u64)> = Mutex::new((0, 0));
const HELPER_LOOK_US: u64 = 500_000;
/// The hook thread, made once and kept: idle in `GetMessageW` it costs
/// nothing, and starting it again for every run would cost each first
/// action a thread's start.
static PUMP: Mutex<Option<u32>> = Mutex::new(None);
/// Where the hook thread says the hooks are in, for [`act`] waiting on it.
static READY: Mutex<Option<Sender<bool>>> = Mutex::new(None);

/// What the hook thread is told.
const ACT: u32 = WM_USER + 1;
const REST: u32 = WM_USER + 2;
/// The hooks heard something; posted by the hook thread to itself, so the
/// callback returns at once.
const HEARD_MSG: u32 = WM_USER + 3;

/// How long [`act`] waits for the hooks to go in.
const READY_WAIT: Duration = Duration::from_millis(500);
/// A beat this late means the hook thread stalled, and Windows may have
/// dropped its hooks for it.
const STALLED_US: u64 = 250_000;

/// Said on the orb when Windows asks the human to let the elevated helper
/// run: only they may answer it, and the Hireling never touches it.
pub(crate) const WINDOWS_ASKS: &str =
    "Windows is asking you for administrator rights for my helper. Only you can answer it.";

/// A run of the Hireling's is in flight from now: the hooks go in, if they
/// are not, before this returns. Called right before the app answers yes
/// to a Hireling session's operate action, every time, since the time of
/// that yes goes into the memory for the engine, and is what this says.
/// Hooks that will not go in are tried again with every beat, and the
/// Hireling is not held up for them (decided 2026-12-21).
///
/// `target` is where it acts, and so where Esc is its stop.
pub(crate) fn act(target: Target) -> u64 {
    let kept = memory().is_some();
    // Found now if it is up, so what it heard before this run is behind it.
    from_helper();
    // The yes counts from before the wait for the hooks, so a stop during
    // it is a stop of this action.
    let now = clock();
    LAST_ACT.store(now, Ordering::Release);
    if !acting() {
        if let Ok(mut fronts) = FRONTS.lock() {
            fronts.begin(front());
        }
    }
    match target {
        Target::Window(hwnd) => drives(hwnd),
        Target::Opens(may_be) => {
            // Asked with the lock let go, or a key pressed meanwhile would
            // go uncounted.
            let theirs = FRONTS.lock().map(|f| f.theirs().to_vec());
            let taken: Vec<u32> = theirs
                .unwrap_or_default()
                .into_iter()
                .filter(|pid| may_be(*pid))
                .collect();
            if let Ok(mut fronts) = FRONTS.lock() {
                taken.into_iter().for_each(|pid| fronts.drives(Some(pid)));
            }
        }
    }
    set_acting(true);
    if !(kept && hooks_asked_in()) {
        eprintln!("horadric: the Hireling's hooks are not in, so it acts unwatched for now");
        trace::mark_here("hireling.unwatched", None, "");
    }
    write(stops::W_YES, now);
    now
}

/// An action allowed before still waits for the human's hand, however long
/// they work: the run goes on and the hooks stay in, or go back in when
/// the run was taken for over. No new yes, so a stop since the old one
/// still ends the action.
pub(crate) fn renew() {
    if crate::app::hireling::paused() {
        return;
    }
    LAST_WAIT.store(clock(), Ordering::Release);
    if set_acting(true) {
        return;
    }
    if let Some(pump) = pump() {
        unsafe {
            let _ = PostThreadMessageW(pump, ACT, WPARAM(0), LPARAM(0));
        }
    }
}

/// Has the hook thread put the hooks in and waits for its word on it.
fn hooks_asked_in() -> bool {
    let Some(pump) = pump() else {
        return false;
    };
    let (tx, rx) = mpsc::channel();
    if let Ok(mut ready) = READY.lock() {
        *ready = Some(tx);
    }
    unsafe { PostThreadMessageW(pump, ACT, WPARAM(0), LPARAM(0)) }.is_ok()
        && rx.recv_timeout(READY_WAIT) == Ok(true)
}

/// The run is over: the turn ended, or it was stopped. The hooks come out,
/// once a first Esc tap has had its time to be doubled.
pub(crate) fn rest() {
    set_acting(false);
    if let Some(pump) = pump_id() {
        unsafe {
            let _ = PostThreadMessageW(pump, REST, WPARAM(0), LPARAM(0));
        }
    }
}

/// Where an allowed action acts.
pub(crate) enum Target<'a> {
    Window(isize),
    /// It starts or opens something, which a program that runs already may
    /// take, as a browser does an address: whether the one of this process
    /// id may. One that comes up new counts anyway, being nobody's yet.
    Opens(&'a dyn Fn(u32) -> bool),
}

/// The run acts in window `hwnd`, or opened it.
pub(crate) fn drives(hwnd: isize) {
    if let Ok(mut fronts) = FRONTS.lock() {
        fronts.drives(process_of(HWND(hwnd as *mut _)));
    }
}

/// Whether a run is in flight from now, told to the elevated helper too.
/// What it was.
fn set_acting(on: bool) -> bool {
    let was = ACTING.swap(on, Ordering::AcqRel);
    tell_run();
    was
}

fn tell_run() {
    let run = if acting() {
        stops::RUN_ON
    } else {
        stops::RUN_OFF
    };
    write(stops::W_RUN, run);
}

/// The process a window is of. Read from Windows' own tables, so a program
/// that hangs holds up neither the app nor a hook's callback.
fn process_of(hwnd: HWND) -> Option<u32> {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    (pid != 0).then_some(pid)
}

/// The program in front. None for Horadric itself, which is where the
/// human looks at the Hireling: Esc there is never another program's.
fn front() -> Option<u32> {
    others(unsafe { GetForegroundWindow() })
}

/// The program at `pt`, as [`front`]: a click is heard before it brings
/// its window forward, so what is in front is what the human leaves.
fn under(pt: POINT) -> Option<u32> {
    others(unsafe { GetAncestor(WindowFromPoint(pt), GA_ROOT) })
}

fn others(hwnd: HWND) -> Option<u32> {
    process_of(hwnd).filter(|pid| *pid != unsafe { GetCurrentProcessId() })
}

/// [`Fronts::esc_counts`] for the program in front, from the callback.
fn esc_counts() -> bool {
    match FRONTS.try_lock() {
        Ok(fronts) => fronts.esc_counts(front()),
        // A yes is being written down this moment.
        Err(_) => true,
    }
}

/// The human pressed something in `program`, from the callback.
fn human_in(program: Option<u32>) {
    if let Ok(mut fronts) = FRONTS.try_lock() {
        fronts.human_in(program);
    }
}

/// Whether the human holds a Windows key, from the callback.
fn win_held() -> bool {
    [VK_LWIN, VK_RWIN]
        .iter()
        .any(|k| unsafe { GetAsyncKeyState(i32::from(k.0)) } < 0)
}

/// Whether a run is in flight.
pub(crate) fn acting() -> bool {
    ACTING.load(Ordering::Acquire)
}

/// Whether the hooks heard a stop the Hireling has not been told of yet:
/// it is stopped already, the telling is on its way. The elevated helper's
/// are looked at here too, so a yes is never given after a stop only the
/// helper heard. A touch is none of this: the engine waits it out.
pub(crate) fn heard_pending() -> bool {
    from_helper();
    HEARD.load(Ordering::Acquire) & STOPPED != 0
}

/// The `hireling_elevated` setting from the state file, at the app's
/// start, or from Settings.
pub(crate) fn set_elevated_saved(on: bool) {
    ELEVATED.store(on, Ordering::Release);
    // A helper may outlive the app that started it, and with it what that
    // one last said of a run: said anew, before the first run of this one.
    if on {
        memory();
    }
}

/// The `hireling_elevated` setting, for the state file and the rule that
/// keeps the Hireling out of programs that run as administrator.
pub(crate) fn elevated_saved() -> bool {
    ELEVATED.load(Ordering::Acquire)
}

/// Takes in what the elevated helper's hooks heard since last time: a
/// touch the engine waits for and a double Esc that stops a run in flight,
/// as the app's own hooks would. Written into the app's memory too, so the
/// engine's look between a script's actions sees it.
fn from_helper() {
    let Some(h) = helper_flag() else {
        return;
    };
    let Ok(mut seen) = HELPER_SEEN.lock() else {
        return;
    };
    let news = stops::helper_news(*seen, &h, acting());
    if !news.touch && !news.stop {
        return;
    }
    *seen = (h.touch.max(seen.0), h.stop.max(seen.1));
    drop(seen);
    if news.touch {
        write(stops::W_TOUCH, h.touch);
        LAST_TOUCH.store(h.touch, Ordering::Release);
    }
    if news.stop {
        write(stops::W_STOP, h.stop);
    }
    if news.ends {
        heard_from_helper(STOPPED);
    }
}

/// Hands the helper's news to the hook thread, as its own hooks do, or
/// straight to the Hireling when there is no hook thread yet.
fn heard_from_helper(bits: u8) {
    if HEARD.fetch_or(bits, Ordering::AcqRel) & bits == bits {
        return;
    }
    match pump_id() {
        Some(pump) => unsafe {
            let _ = PostThreadMessageW(pump, HEARD_MSG, WPARAM(0), LPARAM(0));
        },
        None => {
            let bits = HEARD.swap(0, Ordering::AcqRel);
            if bits != 0 {
                set_acting(false);
                told(bits);
            }
        }
    }
}

/// The helper's memory as it is now, None while no helper made one.
fn helper_flag() -> Option<HelperFlag> {
    let at = helper_view()?;
    Some(read_helper(at))
}

/// The helper's memory, read in a hook's callback too: only loads.
fn read_helper(at: usize) -> HelperFlag {
    let mut w = [0u64; stops::HELPER_WORDS];
    for (i, word) in w.iter_mut().enumerate() {
        // The view is HELPER_SIZE long and stays mapped for the app's life.
        *word = unsafe { (*(at as *const AtomicU64).add(i)).load(Ordering::Acquire) };
    }
    HelperFlag::from_words(w)
}

/// Whether the helper says to spare the human's `input` at `now`: they are
/// answering its own question, or moving off its yes.
fn helper_spares(input: Input, now: u64) -> bool {
    let at = HELPER.load(Ordering::Acquire);
    at != 0
        && stops::helper_spares(
            &read_helper(at),
            HELPER_TRUSTED.load(Ordering::Acquire),
            input,
            now,
        )
}

/// Maps the helper's memory once it is there, kept for the app's life:
/// a later helper finds it and writes on. What was in it before counts as
/// seen.
fn helper_view() -> Option<usize> {
    let at = HELPER.load(Ordering::Acquire);
    if at != 0 {
        return Some(at);
    }
    let now = clock();
    let last = HELPER_LOOKED.load(Ordering::Acquire);
    if last != 0 && now.saturating_sub(last) < HELPER_LOOK_US {
        return None;
    }
    HELPER_LOOKED.store(now, Ordering::Release);
    let name = HSTRING::from(stops::helper_flag_name(horadric_hooks::dev()));
    let (at, trusted) = unsafe {
        let mapping = OpenFileMappingW(FILE_MAP_READ.0 | READ_CONTROL.0, false, &name).ok()?;
        let trusted = labelled_high(mapping);
        let at = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, stops::HELPER_SIZE).Value as usize;
        // The view keeps the memory, the handle is not needed.
        let _ = CloseHandle(mapping);
        (at, trusted)
    };
    if at == 0 {
        return None;
    }
    let h = read_helper(at);
    if let Ok(mut seen) = HELPER_SEEN.lock() {
        *seen = (h.touch, h.stop);
    }
    HELPER_TRUSTED.store(trusted, Ordering::Release);
    HELPER.store(at, Ordering::Release);
    Some(at)
}

/// Whether the object `handle` carries a label only an elevated process
/// could have put on it (`hireling_stops::labelled_high`). The elevated
/// helper checks the same of this memory before it writes in it.
unsafe fn labelled_high(handle: HANDLE) -> bool {
    let mut sacl: *mut ACL = std::ptr::null_mut();
    let mut sd = PSECURITY_DESCRIPTOR::default();
    let read = GetSecurityInfo(
        handle,
        SE_KERNEL_OBJECT,
        LABEL_SECURITY_INFORMATION,
        None,
        None,
        None,
        Some(&mut sacl),
        Some(&mut sd),
    );
    let mut high = false;
    if read.is_ok() && !sacl.is_null() {
        let mut ace: *mut core::ffi::c_void = std::ptr::null_mut();
        if GetAce(sacl, 0, &mut ace).is_ok() && !ace.is_null() {
            let header = &*(ace as *const ACE_HEADER);
            // SYSTEM_MANDATORY_LABEL_ACE_TYPE
            if header.AceType == 0x11 {
                let label = &*(ace as *const SYSTEM_MANDATORY_LABEL_ACE);
                let sid = PSID(&label.SidStart as *const u32 as *mut _);
                let count = *GetSidSubAuthorityCount(sid);
                if count > 0 {
                    let rid = *GetSidSubAuthority(sid, u32::from(count) - 1);
                    high = stops::labelled_high(rid, label.Mask);
                }
            }
        }
    }
    if !sd.0.is_null() {
        let _ = LocalFree(Some(HLOCAL(sd.0)));
    }
    high
}

/// The talk chord went down. While the Hireling acts it is a stop: a
/// prompt sent while a turn runs is only taken at a tool boundary, so "no,
/// stop" would wait behind the rest of a script. Its first key down was a
/// touch, which holds the run's input back but leaves it in flight. True
/// when it was a stop. A sentence the orb's open microphone hears is a
/// stop the same way.
pub(crate) fn chord_down() -> bool {
    if !acting() {
        return false;
    }
    write(stops::W_STOP, clock());
    rest();
    told(CHORD);
    true
}

/// The human said or typed "stop": written into the memory as Esc twice
/// is, so the engine refuses any input of an action already allowed, and
/// a `takeover_do` script drops the rest. Written even when no run is in
/// flight: it only refuses what was allowed before now.
pub(crate) fn stop_now() {
    if memory().is_some() {
        write(stops::W_STOP, clock());
    }
}

/// The shared memory, made on first use and kept for the app's life.
fn memory() -> Option<usize> {
    let at = MEMORY.load(Ordering::Acquire);
    if at != 0 {
        return Some(at);
    }
    let name = HSTRING::from(stops::flag_name(horadric_hooks::dev()));
    let at = unsafe {
        // Default security: any program of this user may open it, which
        // only lets it stop the Hireling or, already running as the human,
        // hide a touch or a stop (the plan's "Who else can write it").
        let mapping = CreateFileMappingW(
            INVALID_HANDLE_VALUE,
            None,
            PAGE_READWRITE,
            0,
            stops::SIZE as u32,
            &name,
        )
        .ok()?;
        // All of it, a page at least: an engine from before the last word
        // was added may hold it open at the size it was then.
        MapViewOfFile(mapping, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, 0).Value as usize
    };
    if at == 0 {
        return None;
    }
    MEMORY.store(at, Ordering::Release);
    // Before the stamp that has it read.
    tell_run();
    write(stops::W_MAGIC, stops::MAGIC);
    Some(at)
}

/// Now on the stops' clock, every time the memory holds and the yes the
/// app sends with its answer (`at`): `QueryPerformanceCounter`, one
/// counter for the whole machine, so the engine's process reads the same
/// one, and it never goes back. The wall clock, which Windows sets back
/// now and then, would make a touch after a yes read as one before it.
/// Kept here and in the engine's `takeover/touch.rs` alike, the
/// arithmetic in `hireling_stops::ticks_us`.
fn clock() -> u64 {
    static PER_SECOND: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    let per_second = *PER_SECOND.get_or_init(|| {
        let mut f = 0;
        let _ = unsafe { QueryPerformanceFrequency(&mut f) };
        f
    });
    let mut ticks = 0;
    let _ = unsafe { QueryPerformanceCounter(&mut ticks) };
    stops::ticks_us(ticks, per_second)
}

/// Writes one word whole, so the engine never reads half of it.
fn write(word: usize, value: u64) {
    let at = MEMORY.load(Ordering::Acquire);
    if at == 0 || word >= stops::WORDS {
        return;
    }
    unsafe { (*(at as *const AtomicU64).add(word)).store(value, Ordering::Release) };
}

fn pump_id() -> Option<u32> {
    *PUMP.lock().ok()?
}

/// The hook thread, started the first time.
fn pump() -> Option<u32> {
    let mut pump = PUMP.lock().ok()?;
    if let Some(id) = *pump {
        return Some(id);
    }
    let (tx, rx) = mpsc::channel::<u32>();
    std::thread::Builder::new()
        .name("hireling-touch".into())
        .spawn(move || run(tx))
        .ok()?;
    *pump = rx.recv().ok();
    *pump
}

thread_local! {
    // The hook thread's own: the callbacks run on it.
    static HOOKS: Cell<Option<(HHOOK, HHOOK)>> = const { Cell::new(None) };
    static MOVES: RefCell<Movement> = RefCell::new(Movement::default());
    static BUTTONS: Cell<Buttons> = const { Cell::new(Buttons::NONE) };
    static TAPS: RefCell<EscTaps> = RefCell::new(EscTaps::default());
    static BEAT_TIMER: Cell<usize> = const { Cell::new(0) };
    static LINGER_TIMER: Cell<usize> = const { Cell::new(0) };
    static LAST_BEAT: Cell<u64> = const { Cell::new(0) };
}

fn run(ready: Sender<u32>) {
    unsafe {
        // Makes the thread's queue, so a message posted at once is kept.
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE);
        let _ = ready.send(GetCurrentThreadId());
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            if !msg.hwnd.is_invalid() {
                continue;
            }
            match msg.message {
                ACT => {
                    end_timer(&LINGER_TIMER);
                    let fresh = HOOKS.get().is_none();
                    // Asked twice: a hook Windows refuses once it most
                    // often takes the next time.
                    let ok = hooks_in() || hooks_in();
                    beat_on();
                    if fresh {
                        MOVES.with(|m| m.borrow_mut().reset());
                    }
                    if let Some(tx) = READY.lock().ok().and_then(|mut r| r.take()) {
                        let _ = tx.send(ok);
                    }
                }
                REST => maybe_out(),
                HEARD_MSG => {
                    let bits = HEARD.swap(0, Ordering::AcqRel);
                    if bits != 0 {
                        set_acting(false);
                        told(bits);
                    }
                    maybe_out();
                }
                WM_TIMER if msg.wParam.0 == BEAT_TIMER.get() => beat(),
                WM_TIMER if msg.wParam.0 == LINGER_TIMER.get() => {
                    end_timer(&LINGER_TIMER);
                    maybe_out();
                }
                _ => {}
            }
        }
    }
}

/// Starts the beat, which also tries the hooks again when they would not
/// go in.
fn beat_on() {
    if BEAT_TIMER.get() == 0 {
        BEAT_TIMER.set(unsafe { SetTimer(None, 0, stops::BEAT_EVERY_MS, None) });
    }
}

/// Puts both hooks in, unless they are in. Whether they are.
fn hooks_in() -> bool {
    if HOOKS.get().is_some() {
        return true;
    }
    let module = unsafe { GetModuleHandleW(None) }.ok().map(Into::into);
    let keys = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard), module, 0) };
    let mouse = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), module, 0) };
    match (keys, mouse) {
        (Ok(k), Ok(m)) => {
            HOOKS.set(Some((k, m)));
            forget_buttons();
            LAST_BEAT.set(0);
            write(stops::W_BEAT, clock());
            true
        }
        (k, m) => {
            for hook in [k.ok(), m.ok()].into_iter().flatten() {
                let _ = unsafe { UnhookWindowsHookEx(hook) };
            }
            false
        }
    }
}

/// What is held is not known across a time without hooks: a button may
/// have gone up unheard.
fn forget_buttons() {
    BUTTONS.set(Buttons::NONE);
    write(stops::W_HELD, 0);
}

/// Takes both hooks out and stops the beat.
fn hooks_out() {
    end_timer(&BEAT_TIMER);
    forget_buttons();
    if let Some((k, m)) = HOOKS.take() {
        unsafe {
            let _ = UnhookWindowsHookEx(k);
            let _ = UnhookWindowsHookEx(m);
        }
    }
}

/// Out unless a run is in flight, or a first Esc tap waits for its second,
/// or a swallowed Esc for its up, which then have the rest of their time.
fn maybe_out() {
    if ACTING.load(Ordering::Acquire) {
        return;
    }
    let left = TAPS.with(|t| t.borrow().left(clock()));
    if left == 0 {
        end_timer(&LINGER_TIMER);
        hooks_out();
        return;
    }
    if LINGER_TIMER.get() == 0 {
        let ms = (left / 1000) as u32 + 1;
        LINGER_TIMER.set(unsafe { SetTimer(None, 0, ms, None) });
    }
}

fn end_timer(timer: &'static std::thread::LocalKey<Cell<usize>>) {
    let id = timer.replace(0);
    if id != 0 {
        unsafe {
            let _ = KillTimer(None, id);
        }
    }
}

/// The beat, ten times a second while the hooks are wanted. A late one
/// means this thread stalled, and Windows may have taken a hook out for
/// being slow without saying so: both go in again, to be sure. Hooks that
/// are not in are tried again, and until they are the memory has no beat.
fn beat() {
    from_helper();
    let now = clock();
    let acted = LAST_ACT.load(Ordering::Acquire);
    let touched = LAST_TOUCH.load(Ordering::Acquire);
    let waited = LAST_WAIT.load(Ordering::Acquire);
    if ACTING.load(Ordering::Acquire) && stops::run_over(now, acted, touched, waited) {
        set_acting(false);
        maybe_out();
        if BEAT_TIMER.get() == 0 {
            return;
        }
    }
    let last = LAST_BEAT.replace(now);
    if last != 0 && now.saturating_sub(last) > STALLED_US {
        if let Some((k, m)) = HOOKS.take() {
            unsafe {
                let _ = UnhookWindowsHookEx(k);
                let _ = UnhookWindowsHookEx(m);
            }
        }
    }
    // Again each time: two threads that end and begin a run at once can
    // have told it in the wrong order.
    tell_run();
    if hooks_in() {
        write(stops::W_BEAT, now);
    }
}

/// A human touch while a run is in flight: only written down, for the
/// engine to wait until the hand is off.
fn touch(now: u64) {
    write(stops::W_TOUCH, now);
    LAST_TOUCH.store(now, Ordering::Release);
}

/// Esc twice: a stop, which is a touch as well.
fn stop(now: u64) {
    write(stops::W_STOP, now);
    write(stops::W_TOUCH, now);
    heard(STOPPED);
}

/// Tells the hook thread itself, after the callback has returned.
fn heard(bit: u8) {
    if HEARD.fetch_or(bit, Ordering::AcqRel) & bit == 0 {
        unsafe {
            let _ = PostThreadMessageW(GetCurrentThreadId(), HEARD_MSG, WPARAM(0), LPARAM(0));
        }
    }
}

unsafe extern "system" fn keyboard(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let k = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        if !stops::key_injected(k.flags.0) {
            let down = matches!(wparam.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
            let now = clock();
            // Answering the helper's own question: Esc there is its no.
            let acting = ACTING.load(Ordering::Acquire) && !helper_spares(Input::Key, now);
            if k.vkCode == u32::from(VK_ESCAPE.0) {
                let acting = acting && down && esc_counts();
                let swallow = TAPS.with(|t| {
                    let mut t = t.borrow_mut();
                    if !down {
                        return t.up();
                    }
                    let (tap, swallow) = t.down(now, acting);
                    match tap {
                        Tap::First if acting => touch(now),
                        Tap::Second => stop(now),
                        _ => {}
                    }
                    swallow
                });
                if swallow {
                    // With the run over the hooks were in for this up only.
                    if !down && !ACTING.load(Ordering::Acquire) {
                        let me = GetCurrentThreadId();
                        let _ = PostThreadMessageW(me, REST, WPARAM(0), LPARAM(0));
                    }
                    return LRESULT(1);
                }
            } else if down && acting {
                let alt = k.flags.contains(LLKHF_ALTDOWN);
                if stops::key_places(k.vkCode, alt, win_held()) {
                    human_in(front());
                }
                touch(now);
            }
        }
    }
    CallNextHookEx(None::<HHOOK>, code, wparam, lparam)
}

unsafe extern "system" fn mouse(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let m = &*(lparam.0 as *const MSLLHOOKSTRUCT);
        let injected = stops::mouse_injected(m.flags);
        let acting = ACTING.load(Ordering::Acquire);
        if let Some((which, down)) = stops::button(wparam.0 as u32, m.mouseData) {
            // Kept while spared and with no run in flight too, or the up
            // of one pressed then would be all that is heard of it.
            if !injected {
                let mut b = BUTTONS.get();
                write(stops::W_HELD, b.see(which, down, clock()));
                BUTTONS.set(b);
            }
        }
        match wparam.0 as u32 {
            WM_MOUSEMOVE => {
                let now = clock();
                // Seen even while spared, so the first move after the
                // grace is measured from where the pointer is then.
                let moved = MOVES.with(|v| v.borrow_mut().see(now, m.pt.x, m.pt.y, injected));
                if moved && acting && !helper_spares(Input::Move, now) {
                    touch(now);
                }
            }
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN | WM_MOUSEWHEEL
            | WM_MOUSEHWHEEL
                if !injected && acting =>
            {
                let now = clock();
                if !helper_spares(Input::Button, now) {
                    // The wheel turns what is under the pointer, which need
                    // not be what is in front.
                    if stops::button(wparam.0 as u32, m.mouseData).is_some() {
                        human_in(under(m.pt));
                    }
                    touch(now);
                }
            }
            _ => {}
        }
    }
    CallNextHookEx(None::<HHOOK>, code, wparam, lparam)
}

/// Hands what the hooks heard to the Hireling, which takes it from any
/// thread: Esc twice and the talk chord end the talker's turn and drop
/// what it planned. The engine has refused any input after either already,
/// from the shared memory.
fn told(bits: u8) {
    if bits & (STOPPED | CHORD) != 0 {
        trace::mark_here("hireling.stop", None, "");
        crate::app::hireling::interrupt();
    }
}
