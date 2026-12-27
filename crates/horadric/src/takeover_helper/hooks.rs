//! The elevated helper's own stops, for the Hireling (docs/plan/skydive.md,
//! Control and safety): low level mouse and keyboard hooks in the helper,
//! which runs as administrator and so hears the human's input whatever is
//! in front, where a hook in the app most likely hears none while a
//! program that runs as administrator is.
//!
//! What the hooks hear is kept in this process's own memory, and that is
//! what the engine asks before every input the helper sends
//! (`hireling_stops::helper_may_send`): nothing outside the helper can
//! write it, so no program can say "no stop" in its place. It is also
//! published in named memory the helper labels high, for the app to stop
//! the Hireling's turn too; a program that is not elevated can read that
//! but not write it, so the app may take its word on what to spare.
//!
//! The hooks are in from the app's yes to the Hireling's first action
//! here until the run goes quiet, and they count only while it is under
//! way: not while the helper or the app may be asking the human something
//! ([`hold`]), whose answer is a click that must not hold up what it
//! allows. A touch ends nothing: the engine waits with its next input until
//! the hand is off. Esc twice is the stop, but in a program that does not
//! run as administrator the app's own hooks hear it and know whether it is
//! meant for the Hireling, so it is left to them
//! ([`stops::helper_esc_counts`]): the run here goes on long after the
//! app's has ended. Hooks that will not go in are
//! tried again with every beat, and the Hireling acts meanwhile (decided
//! 2026-12-21).
//! Each callback reads the flags, compares, stores a number; the rest is
//! done on the hook thread after it returns, so Windows never drops a hook
//! for being slow.

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Mutex;
use std::time::Duration;

use horadric_core::hireling_stops::{self as stops, Buttons, EscTaps, Flag, Input, Movement, Tap};
use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_ALREADY_EXISTS, HANDLE, HLOCAL,
    INVALID_HANDLE_VALUE, LPARAM, LRESULT, WPARAM,
};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SDDL_REVISION_1, SE_KERNEL_OBJECT,
};
use windows::Win32::Security::{
    GetAce, GetSidSubAuthority, GetSidSubAuthorityCount, ACE_HEADER, ACL,
    LABEL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
    SYSTEM_MANDATORY_LABEL_ACE,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, FILE_MAP_READ, FILE_MAP_WRITE, PAGE_READWRITE,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetForegroundWindow, GetMessageW, GetWindowThreadProcessId, PeekMessageW,
    PostThreadMessageW, SetTimer, SetWindowsHookExW, UnhookWindowsHookEx, HC_ACTION, HHOOK,
    KBDLLHOOKSTRUCT, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN,
    WM_SYSKEYDOWN, WM_TIMER, WM_USER, WM_XBUTTONDOWN,
};

use crate::takeover::touch::{clock, read};

/// This process is the helper: every send of the Hireling's here asks its
/// own hooks too.
static IN_HELPER: AtomicBool = AtomicBool::new(false);
/// The session said it runs beside a dev instance, so the app's memory and
/// this one carry the dev names. An elevated process does not inherit the
/// session's environment, so it is told. A wrong word only names memory
/// the helper then can not find, and its own hooks still hear the human.
static DEV: AtomicBool = AtomicBool::new(false);

/// A run is under way here: a touch counts, and Esc is swallowed but in
/// [`LEFT`].
static ACTING: AtomicBool = AtomicBool::new(false);
/// The helper or the app may be asking the human: their answer is no touch.
static HOLD: AtomicBool = AtomicBool::new(false);
/// What the hooks heard, on the stops' clock. This process's own memory:
/// the one word on the human's input the helper trusts to send.
static TOUCH: AtomicU64 = AtomicU64::new(0);
static STOP: AtomicU64 = AtomicU64::new(0);
/// The hook thread's beat while the hooks are in, 0 while they are out.
static HOOKED_BEAT: AtomicU64 = AtomicU64::new(0);
/// When the human last said yes in the helper's own question: their hand
/// moving off it is no touch for a moment.
static OWN_YES: AtomicU64 = AtomicU64::new(0);
/// When the last yes to an action here came.
static LAST_YES: AtomicU64 = AtomicU64::new(0);
/// When an action here last said it still waits for the human's hand.
static LAST_WAIT: AtomicU64 = AtomicU64::new(0);
/// Since when the human holds a mouse button down, 0 while none was heard.
static HELD: AtomicU64 = AtomicU64::new(0);

/// The published memory's first word, 0 until it was made and checked.
static PUBLISHED: AtomicUsize = AtomicUsize::new(0);
static PUMP: Mutex<Option<u32>> = Mutex::new(None);
static READY: Mutex<Option<Sender<bool>>> = Mutex::new(None);

const ACT: u32 = WM_USER + 1;
const READY_WAIT: Duration = Duration::from_millis(500);
const STALLED_US: u64 = 250_000;

/// Marks this process as the helper, once, before it serves a call.
pub(crate) fn in_helper() {
    IN_HELPER.store(true, Ordering::Release);
}

/// Whether this process is the helper.
pub(crate) fn is_helper() -> bool {
    IN_HELPER.load(Ordering::Acquire)
}

pub(crate) fn set_dev(dev: bool) {
    DEV.store(dev, Ordering::Release);
}

/// Whether the session said it is a dev instance's.
pub(crate) fn dev() -> bool {
    DEV.load(Ordering::Acquire)
}

/// Sets the helper up to act for the Hireling: the published memory and
/// the hook thread with its beat. Whether both are there; the hooks work
/// without the published memory, which only the app reads.
pub(crate) fn serve() -> bool {
    let shown = published().is_some();
    pump().is_some() && shown
}

/// The app said yes to an action here: the hooks go in, if they are not,
/// before this returns, and count from now. False when they could not:
/// they are tried again with every beat.
pub(crate) fn watch() -> bool {
    serve();
    let Some(pump) = pump() else {
        return false;
    };
    let (tx, rx) = mpsc::channel();
    if let Ok(mut ready) = READY.lock() {
        *ready = Some(tx);
    }
    if unsafe { PostThreadMessageW(pump, ACT, WPARAM(0), LPARAM(0)) }.is_err() {
        return false;
    }
    rx.recv_timeout(READY_WAIT) == Ok(true)
}

/// An action here still waits for the human's hand: the run goes on,
/// however long they work.
pub(crate) fn renew() {
    LAST_WAIT.store(clock(), Ordering::Release);
}

/// While `on`, the human may be answering a question, the helper's own or
/// the app's: what they do then is no touch. The run is still under way,
/// so the hooks stay in.
pub(crate) fn hold(on: bool) {
    HOLD.store(on, Ordering::Release);
}

/// The helper's own question is on screen (`on`) or gone. Published, so
/// the app's hooks, if they hear the answer at all, do not take it for a
/// touch either.
pub(crate) fn asking(on: bool) {
    publish(stops::H_ASKING, if on { clock() } else { 0 });
}

/// The human said yes in the helper's own question.
pub(crate) fn said_yes() {
    let now = clock();
    OWN_YES.store(now, Ordering::Release);
    publish(stops::H_YES, now);
}

/// What the helper's own hooks heard, for `helper_may_send`. Not stamped:
/// it never leaves this process.
pub(crate) fn own() -> Flag {
    Flag {
        magic: 0,
        touch: TOUCH.load(Ordering::Acquire),
        stop: STOP.load(Ordering::Acquire),
        beat: HOOKED_BEAT.load(Ordering::Acquire),
        yes: 0,
        held: HELD.load(Ordering::Acquire),
        run: 0,
    }
}

fn publish(word: usize, value: u64) {
    let at = PUBLISHED.load(Ordering::Acquire);
    if at == 0 || word >= stops::HELPER_WORDS {
        return;
    }
    unsafe { (*(at as *const AtomicU64).add(word)).store(value, Ordering::Release) };
}

/// The published memory, made and checked on first use. Labelled high
/// and readable by this user, so the app reads it and nothing that is not
/// elevated writes it. Made by an earlier helper and still held open by
/// the app, it is taken as it is once its label says an elevated process
/// made it; made by anything else, it is not used at all.
fn published() -> Option<usize> {
    let at = PUBLISHED.load(Ordering::Acquire);
    if at != 0 {
        return Some(at);
    }
    let name = HSTRING::from(stops::helper_flag_name(dev()));
    let user = unsafe { user_sid_string() }?;
    // System and administrators all, the user read and see the label, and
    // a high label nothing below may write through.
    let sddl = HSTRING::from(format!(
        "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x20005;;;{user})S:(ML;;NW;;;HI)"
    ));
    let at = unsafe {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl.as_ptr()),
            SDDL_REVISION_1,
            &mut sd,
            None,
        )
        .ok()?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: false.into(),
        };
        let made = CreateFileMappingW(
            INVALID_HANDLE_VALUE,
            Some(&attributes),
            PAGE_READWRITE,
            0,
            stops::HELPER_SIZE as u32,
            &name,
        );
        let existed = GetLastError() == ERROR_ALREADY_EXISTS;
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        let mapping = made.ok()?;
        if existed && !labelled_high(mapping) {
            eprintln!("horadric: the helper's memory was made by a program that is not elevated");
            let _ = CloseHandle(mapping);
            return None;
        }
        let at = MapViewOfFile(
            mapping,
            FILE_MAP_READ | FILE_MAP_WRITE,
            0,
            0,
            stops::HELPER_SIZE,
        )
        .Value as usize;
        // The mapping stays open for the helper's life, so the memory does.
        at
    };
    if at == 0 {
        return None;
    }
    PUBLISHED.store(at, Ordering::Release);
    publish(stops::H_MAGIC, stops::HELPER_MAGIC);
    Some(at)
}

/// This process's user, as SDDL names it.
unsafe fn user_sid_string() -> Option<String> {
    let sid = super::OwnersOnly::user_sid().ok()?;
    let mut text = PWSTR::null();
    ConvertSidToStringSidW(PSID(sid.as_ptr() as *mut _), &mut text).ok()?;
    let s = text.to_string().ok();
    let _ = LocalFree(Some(HLOCAL(text.0 as _)));
    s
}

/// Whether the object `handle` is labelled so that only an elevated
/// process could have made it (`hireling_stops::labelled_high`).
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

fn pump() -> Option<u32> {
    let mut pump = PUMP.lock().ok()?;
    if let Some(id) = *pump {
        return Some(id);
    }
    let (tx, rx) = mpsc::channel::<u32>();
    std::thread::Builder::new()
        .name("hireling-helper-touch".into())
        .spawn(move || run(tx))
        .ok()?;
    *pump = rx.recv().ok();
    *pump
}

thread_local! {
    static HOOKS: Cell<Option<(HHOOK, HHOOK)>> = const { Cell::new(None) };
    static MOVES: RefCell<Movement> = RefCell::new(Movement::default());
    static BUTTONS: Cell<Buttons> = const { Cell::new(Buttons::NONE) };
    static TAPS: RefCell<EscTaps> = RefCell::new(EscTaps::default());
    static LAST_BEAT: Cell<u64> = const { Cell::new(0) };
    /// The program in front when the beat last looked, if Esc there is not
    /// the helper's to count, else 0. Looked up at the beat and not in the
    /// callback, which must answer at once: a program that came to the
    /// front since is not this one, and Esc counts in it.
    static LEFT: Cell<u32> = const { Cell::new(0) };
}

fn run(ready: Sender<u32>) {
    unsafe {
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE);
        let _ = ready.send(GetCurrentThreadId());
        // Always, while the helper serves the Hireling: the app spares
        // nothing on the word of a helper whose beat stopped.
        let timer = SetTimer(None, 0, stops::BEAT_EVERY_MS, None);
        beat();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            if !msg.hwnd.is_invalid() {
                continue;
            }
            match msg.message {
                ACT => {
                    let fresh = HOOKS.get().is_none();
                    let ok = hooks_in() || hooks_in();
                    if fresh {
                        MOVES.with(|m| m.borrow_mut().reset());
                    }
                    // Here and not after the wait, so no beat between the
                    // two finds the run not yet under way and takes the
                    // hooks out again.
                    LAST_YES.store(clock(), Ordering::Release);
                    ACTING.store(true, Ordering::Release);
                    if let Some(tx) = READY.lock().ok().and_then(|mut r| r.take()) {
                        let _ = tx.send(ok);
                    }
                }
                WM_TIMER if msg.wParam.0 == timer => beat(),
                _ => {}
            }
        }
    }
}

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
            HOOKED_BEAT.store(clock(), Ordering::Release);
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
    HELD.store(0, Ordering::Release);
}

fn hooks_out() {
    HOOKED_BEAT.store(0, Ordering::Release);
    forget_buttons();
    if let Some((k, m)) = HOOKS.take() {
        unsafe {
            let _ = UnhookWindowsHookEx(k);
            let _ = UnhookWindowsHookEx(m);
        }
    }
}

/// Ten times a second: the published beat always, the hooks' own while
/// they are in. A late beat means this thread stalled and Windows may
/// have dropped a hook for it, so both go in again, as do hooks a run
/// under way is without. A run gone quiet, or stopped with no second Esc
/// to wait for, takes them out.
fn beat() {
    let now = clock();
    LEFT.set(left_to_the_app(now));
    publish(stops::H_BEAT, now);
    let yes = LAST_YES.load(Ordering::Acquire);
    let touched = TOUCH.load(Ordering::Acquire);
    let waited = LAST_WAIT.load(Ordering::Acquire);
    if ACTING.load(Ordering::Acquire) && stops::run_over(now, yes, touched, waited) {
        ACTING.store(false, Ordering::Release);
    }
    let waiting = TAPS.with(|t| t.borrow().left(now)) > 0;
    if !ACTING.load(Ordering::Acquire) && !waiting {
        hooks_out();
        return;
    }
    let last = LAST_BEAT.replace(now);
    if last != 0 && now.saturating_sub(last) > STALLED_US {
        hooks_out();
    }
    if hooks_in() {
        HOOKED_BEAT.store(now, Ordering::Release);
    }
}

/// The program in front, 0 when there is none.
fn front() -> u32 {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid)) };
    pid
}

/// What [`LEFT`] is at `now`.
fn left_to_the_app(now: u64) -> u32 {
    if !ACTING.load(Ordering::Acquire) {
        return 0;
    }
    let pid = front();
    let plain = pid != 0 && crate::takeover::runs_plain(pid);
    match plain && !stops::helper_esc_counts(plain, read().as_ref(), now) {
        true => pid,
        false => 0,
    }
}

/// Whether the human's input counts now: a run under way and nobody
/// being asked anything.
fn counting() -> bool {
    ACTING.load(Ordering::Acquire) && !HOLD.load(Ordering::Acquire)
}

/// A human touch: the run's next input waits for the hand to be off, and
/// the app hears of it.
fn touch(now: u64) {
    TOUCH.store(now, Ordering::Release);
    publish(stops::H_TOUCH, now);
}

/// Esc twice: a stop, which is a touch as well.
fn stop(now: u64) {
    STOP.store(now, Ordering::Release);
    publish(stops::H_STOP, now);
    touch(now);
    ACTING.store(false, Ordering::Release);
}

unsafe extern "system" fn keyboard(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let k = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        if !stops::key_injected(k.flags.0) {
            let down = matches!(wparam.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
            let acting = counting();
            let now = clock();
            if k.vkCode == u32::from(VK_ESCAPE.0) {
                let left = LEFT.get();
                let acting = acting && !(left != 0 && down && left == front());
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
                // Kept from the program in front, so the stop closes or
                // discards nothing there.
                if swallow {
                    return LRESULT(1);
                }
            } else if down && acting {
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
        let acting = counting();
        if let Some((which, down)) = stops::button(wparam.0 as u32, m.mouseData) {
            if !injected {
                let mut b = BUTTONS.get();
                HELD.store(b.see(which, down, clock()), Ordering::Release);
                BUTTONS.set(b);
            }
        }
        match wparam.0 as u32 {
            WM_MOUSEMOVE => {
                let now = clock();
                let moved = MOVES.with(|v| v.borrow_mut().see(now, m.pt.x, m.pt.y, injected));
                let yes = OWN_YES.load(Ordering::Acquire);
                if moved && acting && stops::is_touch(Input::Move, now, yes) {
                    touch(now);
                }
            }
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN | WM_MOUSEWHEEL
            | WM_MOUSEHWHEEL
                if !injected && acting =>
            {
                touch(clock());
            }
            _ => {}
        }
    }
    CallNextHookEx(None::<HHOOK>, code, wparam, lparam)
}
