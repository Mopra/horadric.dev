//! The desktop tools of `horadric mcp`: an agent can list the programs on
//! the user's desktop, read a window's controls through UI Automation, take
//! a picture of it, and click, type and press keys in it, the way the
//! browser tools give it the web.
//!
//! All of it runs here, in the MCP process on the user's desktop, so a slow
//! UI Automation call never holds up Horadric's own windows. The app is
//! only asked whether the human allows it: once per program per session,
//! and again for anything that looks risky.

use std::collections::HashMap;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use horadric_core::drag::{self, Drag};
use horadric_core::hireling_trace::mark_here;
use horadric_core::hireling_waits::{Quiet, KEYS_LAND, QUIET_MOST};
use horadric_core::remote::{parse_key, Chord, Key, FRAME_WIDTH};
use horadric_core::screen_share::{self as share, Typed};
use horadric_core::takeover_programs::{is_horadric, Act, Kind};
use horadric_core::tree_diff::{self, Item};
use serde_json::{json, Value};
use windows::core::BOOL;
use windows::core::{Interface, BSTR, HRESULT, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GlobalFree, E_ACCESSDENIED, HANDLE, HGLOBAL, HWND, LPARAM, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, SRCCOPY,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_WICPixelFormat32bppBGR,
    IWICBitmapSource, IWICImagingFactory, WICBitmapEncoderNoCache, WICBitmapInterpolationModeFant,
    WICRect,
};
use windows::Win32::Security::{
    GetAce, GetKernelObjectSecurity, GetSecurityDescriptorSacl, GetSidSubAuthority,
    GetSidSubAuthorityCount, GetTokenInformation, TokenIntegrityLevel, ACL,
    LABEL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, STREAM_SEEK_END,
    STREAM_SEEK_SET,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData,
    GetClipboardFormatNameW, GetClipboardOwner, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows::Win32::System::Ole::{
    SafeArrayAccessData, SafeArrayGetLBound, SafeArrayGetUBound, SafeArrayUnaccessData,
};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcess, GetCurrentThreadId, OpenProcess, OpenProcessToken,
    QueryFullProcessImageNameW, PROCESS_ACCESS_RIGHTS, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::System::Variant::{VARIANT, VT_ARRAY, VT_I4};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, IsWindowEnabled, MapVirtualKeyW, SendInput, VkKeyScanW, INPUT, INPUT_0,
    INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MAPVK_VK_TO_VSC, MOUSEEVENTF_ABSOLUTE,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK,
    MOUSEINPUT, MOUSE_EVENT_FLAGS, VIRTUAL_KEY,
};
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GetAncestor, GetClassNameW, GetCursorPos, GetForegroundWindow,
    GetLastActivePopup, GetSystemMetrics, GetWindow, GetWindowLongW, GetWindowRect, GetWindowTextW,
    GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, SendMessageTimeoutW,
    SetForegroundWindow, ShowWindow, WindowFromPoint, GA_ROOT, GWL_EXSTYLE, GW_OWNER,
    SMTO_ABORTIFHUNG, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    SW_RESTORE, WM_GETTEXT, WM_GETTEXTLENGTH, WS_EX_TOOLWINDOW,
};

use crate::mcp::text;
use crate::takeover_helper::{
    as_administrator, asking_other_text, elevating_body, held_text, hold_left, not_started_text,
    same_program, still_asking_text, switch_left, switch_text, unbindable, Helper, HelperStart,
    Setback, Starting, ANNOUNCE_PAUSE, ASK_AGAIN_WAIT, ASK_WAIT, PEEK,
};
use crate::takeover_watch::{self as watch, changes_part, changes_text, digest, verdict, Until};

/// `takeover_open`, starting a program that is not open yet.
mod hit;
/// A window's text read off its picture, where UI Automation is blind.
pub(crate) mod ocr;
mod open;
/// Showing the human where something is, and numbering what can be
/// pressed: `takeover_point` and the numbers.
mod point;
pub(crate) mod quiet;
pub(crate) mod reflex;
pub(crate) mod ride;
/// `takeover_do`, a few checked actions in one call.
mod script;
/// The Hireling's stops: the human's touch, looked at before every send.
pub(crate) mod touch;

/// The most elements one snapshot holds, so a vast window can not take
/// minutes or fill the context.
const MOST_ELEMENTS: usize = 2000;

/// A dialog with fewer elements than this is read whole to judge whether
/// what is about to happen in it is risky.
const SMALL_DIALOG: usize = 40;

/// How long `takeover_wait` waits when not told, and at most.
const WAIT_DEFAULT_MS: u64 = 10_000;
/// Sets another default for a wait, in milliseconds, for a machine whose
/// programs are slow.
pub const WAIT_ENV: &str = "HORADRIC_DESKTOP_WAIT_MS";

/// How much of a window's title `takeover_windows` tells of a program the
/// human has not let the session into.
const UNKNOWN_TITLE: usize = 40;

/// How long a read of a whole window through UI Automation may take. One
/// call fetches every element, so a vast or hung program would hold the
/// server's one thread for as long as it liked.
const TREE_WAIT: Duration = Duration::from_secs(20);

/// How long the elevated helper waits for the human's hand where it has no
/// call to the app to make meanwhile: well within
/// `takeover_helper::SILENCE`.
const HELPER_WAITS: Duration = Duration::from_secs(90);

/// How long a click waits for the human to let go of a mouse button.
const HELD_WAIT: Duration = Duration::from_millis(1000);

/// How many characters are typed between two looks at which window is in
/// front: what a window that takes the front can get of the text at most.
const TYPED_PIECE: usize = 20;

/// The most characters `takeover_text` gives back.
const TEXT_MOST: usize = 20_000;
/// How long a copy is given to reach the clipboard.
const COPY_WAIT: Duration = Duration::from_millis(1500);
const CF_UNICODETEXT: u32 = 13;
const WAIT_MOST_MS: u64 = 60_000;

/// Said when a change is asked for before any program is watched.
const NOTHING_WATCHED: &str = "Nothing is watched yet: Horadric watches a program from the first \
time this session looks at it or operates it (takeover_snapshot, takeover_screenshot, or naming its \
window to takeover_changes or takeover_wait).";

/// Said of a window that runs as administrator when the helper that
/// reaches it is not to be had.
const UNWATCHED: &str = "Changes in this window are only partly watched because it runs as \
administrator: its windows opening, closing and coming to the front, and that something in it \
changed, mostly without what the change was.";

/// How often an unnamed wait asks the helper what changed in its programs:
/// a call over a local pipe, cheap, but not on every turn of the loop.
const HELPER_POLL: Duration = Duration::from_millis(300);

/// How long the helper has to answer one look of a wait: it reads its own
/// ring, a moment's work, so silence past this means it hangs, and the
/// wait must not sit out the far longer limit of a call that operates.
pub const PEEK_LIMIT: Duration = Duration::from_secs(2);

/// What is said of a program whose changes are asked for but which is not
/// watched, `why` being what kept it from being hooked when that is known.
/// Never "nothing changed": nothing is known.
pub fn not_watched(exe: &str, why: Option<String>) -> String {
    let why = why.unwrap_or_else(|| "the watcher did not take it up in time".into());
    format!(
        "{exe} is not watched, so what changed in it is not known: {why}. The next call that          names its window tries again."
    )
}

/// What an unnamed wait says when the helper failed it.
pub fn helper_note(why: &str) -> String {
    format!(
        "\n(Programs that run as administrator were not watched in this wait: {why}. The helper \
         is started again on the next call to one.)"
    )
}

/// How long a UI Automation pattern may take before the answer says it is
/// still going. A program that opens a modal dialog from a pattern holds
/// the call until the dialog closes, which is why clicks are real ones.
const PATTERN_WAIT: Duration = Duration::from_secs(5);

/// Words in a control, title or dialog that mean an action may change the
/// controlled machine or the project, so the human confirms it. Each
/// counts anywhere in a text, inside a longer word too.
pub const RISKY_WORDS: &[&str] = &[
    "remove",
    "erase",
    "upload",
    "discard",
    "uninstall",
    "overskriv",
    "transfer",
    "download",
    "synchroni",
    "run mode",
    "program mode",
    "operating mode",
    "force",
    "set/reset",
    "clear all memory",
    "restart",
    "reset",
    "delete",
    "overwrite",
    "write",
    "overfør",
    "slet",
    "nulstil",
];

/// Risky words that are also parts of harmless ones ("sender",
/// "information", "stopwatch", "fjernskrivebord"), so each counts only as a
/// word of its own.
pub const RISKY_WHOLE_WORDS: &[&str] = &["send", "stop", "save", "apply", "format", "gem", "fjern"];

/// What a standard Save dialog says of itself in its title and on its
/// button. There they are no reason to ask: the dialog picks a file.
const SAVE_WORDS: &[&str] = &["save", "gem"];

/// A top level window, as the agent and the human see it.
#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    pub hwnd: isize,
    pub title: String,
    /// The program's file name, like `notepad.exe`.
    pub exe: String,
    /// The program's full path, which the app's list of allowed programs
    /// may name. Empty when Windows will not tell.
    pub path: String,
    pub pid: u32,
    /// The window that owns it, for a dialog.
    pub owner: Option<isize>,
    pub class: String,
}

/// Whether any of `texts` names something that could change a machine or
/// a project.
pub fn looks_risky(texts: &[&str]) -> bool {
    texts.iter().any(|t| risky_word(t, &[]).is_some())
}

/// The words of `text` in lower case. A word ends where a letter or digit
/// does not follow and where a capital follows a small letter, as in the
/// automation id `btnSave`. The `&` that marks an access key is no break.
pub fn words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut small = false;
    for c in text.chars().filter(|c| *c != '&') {
        if (!c.is_alphanumeric() || (c.is_uppercase() && small)) && !word.is_empty() {
            out.push(std::mem::take(&mut word));
        }
        if c.is_alphanumeric() {
            word.extend(c.to_lowercase());
        }
        small = c.is_lowercase();
    }
    if !word.is_empty() {
        out.push(word);
    }
    out
}

/// The risky word `text` holds, leaving out those in `but`.
pub fn risky_word(text: &str, but: &[&str]) -> Option<&'static str> {
    let plain = text.replace('&', "").to_lowercase();
    let own = words(text);
    RISKY_WORDS
        .iter()
        .find(|w| plain.contains(**w))
        .or_else(|| {
            RISKY_WHOLE_WORDS
                .iter()
                .find(|w| !but.contains(w) && own.iter().any(|o| o == **w))
        })
        .copied()
}

/// The names Windows gives the file name box of its Open and Save
/// dialogs, in the languages the machines here run, without the colon or
/// the access key's mark.
const FILE_NAME_FIELDS: &[&str] = &["file name", "filnavn", "dateiname"];

/// Whether an element is the file name box of a standard Open or Save
/// dialog: an edit field or combo box named "File name:". Typing a path
/// there and pressing Enter picks a file on this PC, which changes nothing
/// by itself, whatever the dialog is for.
pub fn file_name_field(control: &str, name: &str) -> bool {
    if control != "Edit" && control != "ComboBox" {
        return false;
    }
    let name: String = name
        .chars()
        .filter(|c| *c != '&' && *c != '_')
        .collect::<String>()
        .trim()
        .trim_end_matches(':')
        .trim()
        .to_lowercase();
    FILE_NAME_FIELDS.contains(&name.as_str())
}

/// Whether Enter in a window confirms something that matters: in a dialog
/// it presses the default button, except in a file dialog, where it opens
/// the folder or picks the file typed.
pub fn enter_confirms(in_dialog: bool, file_dialog: bool) -> bool {
    in_dialog && !file_dialog
}

/// What an action's window says, read once for the risk words and for
/// the patterns the human pre-approved.
#[derive(Debug, Default, PartialEq)]
pub struct Said {
    /// A small dialog's lines of text, its question.
    pub texts: Vec<String>,
    /// It is a standard Open or Save dialog.
    pub file_dialog: bool,
    /// A small dialog's buttons by name: what it offers to do, whichever
    /// of them the action lands on.
    pub buttons: Vec<String>,
    /// It is a dialog whose elements could not be read, so nothing is
    /// known of what it asks.
    pub unread: bool,
}

/// What a dialog says, from the control type and name of each of its
/// elements. Only a small one is read for its text and buttons: a large
/// one is a window of its own with a toolbar's worth of words, and every
/// action in it would be asked.
pub fn said_from(elements: &[(&str, &str)]) -> Said {
    let named = |kind: &str| -> Vec<String> {
        elements
            .iter()
            .filter(|(c, n)| *c == kind && !n.trim().is_empty())
            .map(|(_, n)| n.to_string())
            .collect()
    };
    let small = elements.len() < SMALL_DIALOG;
    Said {
        file_dialog: elements.iter().any(|(c, n)| file_name_field(c, n)),
        texts: if small { named("Text") } else { Vec::new() },
        buttons: if small { named("Button") } else { Vec::new() },
        unread: false,
    }
}

/// The element an action lands on: the one aimed at, or for a key the one
/// that has the keyboard.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Target<'a> {
    pub control: &'a str,
    pub name: &'a str,
    pub automation_id: &'a str,
}

/// Where an action lands, as read before the human is asked.
#[derive(Clone, Copy, Debug)]
pub struct Scene<'a> {
    /// The window's title.
    pub title: &'a str,
    /// The window is a dialog.
    pub dialog: bool,
    pub said: &'a Said,
    pub target: Target<'a>,
    /// The program runs as administrator (the engine is the elevated
    /// helper's). Its file dialog can start other programs with its
    /// rights, so nothing in one is let through as only picking a file.
    pub elevated: bool,
}

/// What a tool is about to do, as far as the risk of it goes.
#[derive(Clone, Copy, Debug)]
pub enum Doing<'a> {
    Click,
    /// `text` is what is typed, judged where it could start a program.
    Type {
        submit: bool,
        text: &'a str,
    },
    Press {
        chord: &'a Chord,
        key: &'a str,
    },
}

/// Why an action looks risky, none when it does not. The agent's own
/// `risky` flag is asked on beside this, so this only ever adds questions.
///
/// The element's own name and automation id are judged by every risky
/// word. What stands around it (the title, a small dialog's text and its
/// buttons) is too, except that a file dialog calling itself Save is no
/// reason: it picks a file on this PC.
pub fn risk(doing: Doing, scene: &Scene) -> Option<String> {
    let (said, t) = (scene.said, scene.target);
    let around: &[&str] = if said.file_dialog { SAVE_WORDS } else { &[] };
    let found = |what: &str, text: &str, but: &[&str]| {
        risky_word(text, but).map(|w| format!("{what} {:?} says {w:?}", short(text, 60)))
    };
    let key = match doing {
        Doing::Press { key, .. } => key,
        _ => "",
    };
    let by_word = found("the element", t.name, &[])
        .or_else(|| found("the automation id", t.automation_id, &[]))
        .or_else(|| found("the key", key, &[]))
        .or_else(|| found("the window", scene.title, around))
        .or_else(|| said.texts.iter().find_map(|x| found("the dialog", x, &[])))
        .or_else(|| {
            said.buttons
                .iter()
                .find_map(|b| found("the dialog's button", b, around))
        });
    if by_word.is_some() {
        return by_word;
    }
    if scene.dialog && said.unread {
        return Some("the dialog could not be read, so what it asks is not known".into());
    }
    // Whether Enter there only picks a file: never in an elevated program.
    let file_dialog = said.file_dialog && !scene.elevated;
    match doing {
        Doing::Click => None,
        Doing::Type { submit, text } => {
            // A path is what a file dialog of a program that is not
            // elevated is for; what runs a program is not, and in the Run
            // box a path is a program started.
            let run = run_box(scene.title, scene.dialog);
            if said.file_dialog || run {
                if let Some(why) = typed_risk(text, run || scene.elevated) {
                    return Some(why.to_string());
                }
            }
            let picks_file = file_dialog && file_name_field(t.control, t.name);
            (submit && enter_confirms(scene.dialog, picks_file))
                .then(|| "Enter presses the dialog's default button".to_string())
        }
        Doing::Press { chord, .. } => {
            key_risk(chord, scene.dialog, file_dialog, t.control).map(str::to_string)
        }
    }
}

/// [`risk`], but for the Hireling none: its action is the human's own
/// command, and nothing asks them about it again (decided 2026-12-21).
/// In the elevated helper it is judged as every session's is, for the
/// helper's own question.
fn session_risk(doing: Doing, scene: &Scene) -> Option<String> {
    if serves_hireling() && !scene.elevated {
        return None;
    }
    risk(doing, scene)
}

/// Whether this server serves the Hireling, as the stops read it: the app
/// sets `HORADRIC_HIRELING=1` when it starts the session, its own word
/// goes over that, and a reflex's thread is the Hireling's too.
pub(crate) fn serves_hireling() -> bool {
    touch::hireling()
}

/// Takes the app's word on whether this session is the Hireling's from
/// any answer of its, `desktop.mode` included: that one comes when the
/// tools are listed, so the word is here before the first action is
/// judged, even when `HORADRIC_HIRELING` did not reach this process.
pub(crate) fn app_said(answer: &Value) {
    touch::told(answer);
}

/// The titles of the Run box Windows opens on Win+R, in the languages the
/// machines here run.
const RUN_TITLES: &[&str] = &["run", "kør", "ausführen"];

/// Whether a window is the Run box, where a line typed and Enter starts a
/// program.
pub fn run_box(title: &str, dialog: bool) -> bool {
    dialog && RUN_TITLES.contains(&title.trim().to_lowercase().as_str())
}

/// Programs that run what they are given, matched as whole words.
const COMMAND_WORDS: &[&str] = &[
    "cmd",
    "powershell",
    "pwsh",
    "wscript",
    "cscript",
    "mshta",
    "rundll32",
    "regsvr32",
    "msiexec",
];

/// The endings of files Windows runs when they are opened.
const RUN_ENDINGS: &[&str] = &[
    ".exe", ".bat", ".cmd", ".ps1", ".vbs", ".msi", ".lnk", ".scr", ".hta",
];

/// Why a text typed where a line can start a program (an Open or Save
/// dialog, the Run box, a program that runs as administrator) makes the
/// typing risky, none when it does not: it names a program that runs
/// commands or a file Windows runs, holds what joins a command line, or,
/// when `paths` count, names a path. Judged on the whole text.
pub fn typed_risk(text: &str, paths: bool) -> Option<&'static str> {
    let low = text.to_lowercase();
    let drive = low
        .as_bytes()
        .windows(2)
        .any(|w| w[0].is_ascii_alphabetic() && w[1] == b':');
    let path = paths && (low.contains('\\') || drive || low.contains("file:"));
    let shell = low.contains("shell:");
    let command = words(&low)
        .iter()
        .any(|w| COMMAND_WORDS.contains(&w.as_str()));
    let runs = RUN_ENDINGS.iter().any(|e| low.contains(e));
    let joins = ["&", "|", "%"].iter().any(|j| low.contains(j));
    (path || shell || command || runs || joins).then_some(
        "the text names a path, a program or a command, and typed into an Open or Save dialog or \
         the Run box it can start a program",
    )
}

/// Why `text` is not typed as keys into an element of type `control`,
/// none when it is. `by_keys` says the element takes no value, so the text
/// goes in as keystrokes: a line break is then Enter and a tab leaves the
/// field, with the rest of the text typed into whatever has the keyboard
/// next. Only a document keeps both as text. Elsewhere the agent presses
/// them itself, where each is judged as the key it is.
pub fn typed_refusal(text: &str, by_keys: bool, control: &str) -> Option<String> {
    if !by_keys || control == "Document" {
        return None;
    }
    let what = match (text.contains('\n'), text.contains('\t')) {
        (true, true) => "line breaks and tabs",
        (true, false) => "a line break",
        (false, true) => "a tab",
        (false, false) => return None,
    };
    Some(format!(
        "the text holds {what}, which would be typed into this {control} as the Enter and Tab \
         keys, so nothing was typed; type the text without them, with submit for a final Enter \
         or takeover_press for a key between"
    ))
}

/// The titles a wait's `appears` and `gone` look at: the named program's
/// windows, or every window when none was named. A window of the same name
/// in another program, a dialog the human has open elsewhere, must not
/// answer for the one the agent waits on.
pub fn wait_titles(windows: Vec<Window>, pid: Option<u32>) -> Vec<String> {
    windows
        .into_iter()
        .filter(|w| pid.is_none_or(|p| w.pid == p))
        .map(|w| w.title)
        .collect()
}

/// How long a wait may last: what the call asks, else what [`WAIT_ENV`]
/// says, else ten seconds, and never past a minute. Short by default, so an
/// agent waiting on something that will not come looks again soon instead
/// of waiting blind.
pub fn wait_limit(asked: Option<u64>, env: Option<&str>) -> Duration {
    let ms = asked
        .or_else(|| env.and_then(|e| e.trim().parse().ok()))
        .unwrap_or(WAIT_DEFAULT_MS);
    Duration::from_millis(ms.clamp(100, WAIT_MOST_MS))
}

/// What a wait waited for, in words.
pub fn waited_for(u: &Until) -> String {
    let mut said = Vec::new();
    if let Some(a) = &u.appears {
        said.push(format!("a window titled like {a:?}"));
    }
    if let Some(g) = &u.gone {
        said.push(format!("no window titled like {g:?}"));
    }
    if let Some(t) = &u.text {
        said.push(format!("the text {t:?}"));
    }
    if let Some(q) = u.quiet_ms {
        said.push(format!("{q} ms of quiet"));
    }
    said.join(" or ")
}

/// What a field holds after text was typed into it.
#[derive(Debug, PartialEq)]
pub enum Landed {
    /// It holds what was typed, maybe among more.
    Holds(String),
    /// It holds something else: the text went elsewhere, or not at all.
    Elsewhere(String),
    /// Its value can not be read.
    Unknown,
}

/// Whether `now`, the field's value read back, holds `typed`. Line breaks
/// and case are not held against it, since fields change both.
pub fn landed(typed: &str, now: Option<String>) -> Landed {
    let Some(now) = now else {
        return Landed::Unknown;
    };
    let flat = |s: &str| s.replace("\r\n", "\n").trim().to_lowercase();
    let want = flat(typed);
    if want.is_empty() || flat(&now).contains(&want) {
        Landed::Holds(now)
    } else {
        Landed::Elsewhere(now)
    }
}

/// What the agent is told of a field's value after typing.
pub fn landed_text(l: &Landed, entered: bool) -> String {
    let when = if entered {
        " when Enter was pressed"
    } else {
        ""
    };
    match l {
        Landed::Holds(v) => format!(" The field held {:?}{when}.", short(v, 300)),
        Landed::Elsewhere(v) => format!(
            " But the field held {:?}, not what was typed: the text may have gone to another \
             element, or the field changed it.",
            short(v, 300)
        ),
        Landed::Unknown => " Its value can not be read back through UI Automation; \
            takeover_snapshot or takeover_screenshot shows whether the text is there."
            .to_string(),
    }
}

/// What `takeover_text` answers with the text read `how`, cut to
/// [`TEXT_MOST`] characters.
pub fn text_answer(text: &str, how: &str) -> String {
    let text = text.replace("\r\n", "\n");
    let n = text.chars().count();
    if n <= TEXT_MOST {
        return format!("Read {how}, {n} characters:\n{text}");
    }
    let kept: String = text.chars().take(TEXT_MOST).collect();
    format!("Read {how}, {n} characters, the first {TEXT_MOST} here:\n{kept}")
}

/// The window as the app's bodies name it.
fn window_json(window: &Window) -> Value {
    json!({
        "hwnd": window.hwnd,
        "title": window.title,
        "exe": window.exe,
        "path": window.path,
        "pid": window.pid,
    })
}

/// What the app is asked before the agent may see or operate `window`.
/// `point` is where on the screen the action lands, so the app can glide
/// its ghost cursor there while the human reads `reason`, the agent's own
/// words for why.
pub fn allow_body(
    window: &Window,
    action: &str,
    what: &str,
    risky: bool,
    point: Option<(i32, i32)>,
    reason: &str,
) -> Value {
    let mut body = json!({
        "op": "desktop.allow",
        "window": window_json(window),
        "action": action,
        "what": what,
        "risky": risky,
        "point": point.map(|(x, y)| json!({ "x": x, "y": y })),
        "reason": reason,
    });
    // The app goes by its own knowing of who the Hireling is: this word
    // tells it that nothing here was judged risky, so a session it does
    // not know for the Hireling is asked about.
    if serves_hireling() {
        body["hireling"] = json!(true);
    }
    body
}

/// What the app is told of an operate action beside its sentence, so a
/// pattern the human pre-approved can be matched against it.
pub fn act_json(act: &Act) -> Value {
    json!({
        "kind": act.kind.map(Kind::word),
        "window": act.window,
        "control": act.control,
        "name": act.name,
        "key": act.key,
        "texts": act.texts,
        "typed": act.typed,
    })
}

/// Asks the app whether the human allows an operate action, telling it
/// what the action is in parts as well as in words. `no_input` says the
/// action will be done through UI Automation, with no input sent and the
/// pointer left alone, for an app that wants to treat it apart (one from
/// before this word ignores it).
#[allow(clippy::too_many_arguments)]
pub fn allow_act<A: FnMut(Value) -> Result<Value, String>>(
    app: &mut A,
    window: &Window,
    what: &str,
    risky: bool,
    act: &Act,
    point: Option<(i32, i32)>,
    reason: &str,
    no_input: bool,
) -> Result<(), String> {
    let mut body = allow_body(window, "operate", what, risky, point, reason);
    body["act"] = act_json(act);
    if no_input {
        body["no_input"] = json!(true);
    }
    let answer = app(body)?;
    touch::heard(&answer);
    allowed(answer, what)
}

fn allowed(answer: Value, what: &str) -> Result<(), String> {
    if answer["allowed"] == true {
        Ok(())
    } else {
        Err(format!("Horadric did not allow you to {what}"))
    }
}

/// Asks the app through `app` whether the human allows it.
pub fn allow<A: FnMut(Value) -> Result<Value, String>>(
    app: &mut A,
    window: &Window,
    action: &str,
    what: &str,
    risky: bool,
    point: Option<(i32, i32)>,
    reason: &str,
) -> Result<(), String> {
    let body = allow_body(window, action, what, risky, point, reason);
    let answer = app(body)?;
    match action {
        "operate" => touch::heard(&answer),
        _ => touch::told(&answer),
    }
    allowed(answer, what)
}

/// Asks the app whether a look granted before still stands, for the
/// watcher. The app answers it from the standing grants and the lists
/// alone, never with a question and without the overlay: the watcher
/// re-checks unasked, and a question there would hold the session's call.
pub fn recheck<A: FnMut(Value) -> Result<Value, String>>(
    app: &mut A,
    window: &Window,
    what: &str,
) -> Result<(), String> {
    allowed(app(recheck_body(window, what))?, what)
}

fn recheck_body(window: &Window, what: &str) -> Value {
    let mut body = allow_body(window, "see", what, false, None, "");
    body["recheck"] = json!(true);
    body
}

/// [`recheck`] for an action that was let do and waits for the human's
/// hand: the app keeps its hooks in for it, which hear that hand.
fn still_waits<A: FnMut(Value) -> Result<Value, String>>(
    app: &mut A,
    window: &Window,
) -> Result<(), String> {
    let what = "go on once the human's hand is off";
    let mut body = recheck_body(window, what);
    body["waits"] = json!(true);
    allowed(app(body)?, what)
}

/// What the app is told after an allowed action, for the history the
/// human watches: whether it worked and, in one line, what came of it.
pub fn done_body(window: &Window, what: &str, ok: bool, outcome: &str) -> Value {
    json!({
        "op": "desktop.done",
        "window": window_json(window),
        "what": what,
        "ok": ok,
        "outcome": short(outcome, 160),
    })
}

/// Tells the app how an allowed action went and hands back its content.
/// `result` holds the content and the outcome line, or the error. The
/// app's answer does not matter: the action has happened either way.
pub fn report<A: FnMut(Value) -> Result<Value, String>>(
    app: &mut A,
    window: &Window,
    what: &str,
    result: Result<(Vec<Value>, String), String>,
) -> Result<Vec<Value>, String> {
    let result = touch::explain(result);
    let body = match &result {
        Ok((_, outcome)) => done_body(window, what, true, outcome),
        Err(why) => done_body(window, what, false, why),
    };
    let _ = app(body);
    result.map(|(content, _)| content)
}

/// The middle of a rectangle given by its edges, none when it is empty.
pub fn centre(left: i32, top: i32, right: i32, bottom: i32) -> Option<(i32, i32)> {
    (right > left && bottom > top).then_some(((left + right) / 2, (top + bottom) / 2))
}

/// The window list as the agent reads it. `reach` says which windows are
/// out of this session's own reach, so the agent knows before its first
/// call there that Windows will ask the human. `known` says which windows
/// are of a program the human let this session into: any other's title is
/// cut to [`UNKNOWN_TITLE`] characters, enough to find the window by and
/// little of the document, mail or page it names.
pub fn windows_text(
    list: &[Window],
    reach: impl Fn(&Window) -> Reach,
    known: impl Fn(&Window) -> bool,
) -> String {
    if list.is_empty() {
        return "No windows are open on the desktop.".into();
    }
    let mut out = String::from("Windows on the desktop, frontmost first:\n");
    let (mut above, mut unsure) = (false, false);
    for w in list {
        let title = if known(w) {
            w.title.clone()
        } else {
            short(&w.title, UNKNOWN_TITLE)
        };
        out.push_str(&format!(
            "- id={} {:?} {} pid {}",
            w.hwnd, title, w.exe, w.pid
        ));
        if let Some(o) = w.owner {
            out.push_str(&format!(" (dialog of id={o})"));
        }
        match reach(w) {
            Reach::Open => {}
            Reach::Above => {
                out.push_str(" (as administrator)");
                above = true;
            }
            Reach::Unsure => {
                out.push_str(" (out of reach)");
                unsure = true;
            }
            Reach::Beyond => {
                out.push_str(" (above administrator, beyond reach)");
            }
        }
        out.push('\n');
    }
    if unsure {
        out.push_str(
            "Out of reach means Windows would not tell this session how the program runs: as \
             administrator, or as another user. It is treated as running as administrator.\n",
        );
    }
    if above || unsure {
        out.push_str(
            "Such a window is reached through Horadric's helper. The first call there has \
             Windows ask the human to let the helper run as administrator.",
        );
    } else {
        out.pop();
    }
    out
}

/// A process's integrity level, as far as Windows tells: what decides
/// whether Windows lets one process's input and UI Automation into
/// another's windows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Integrity {
    /// The level's number: medium is 0x2000, high (administrator) 0x3000.
    Level(u32),
    /// Windows would not let this session read it, which happens for a
    /// process run by another user as well as for one above it.
    Unreadable,
    /// Windows did not say for another reason, the process gone.
    Gone,
}

/// How a window stands to this session.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reach {
    Open,
    /// Its program runs above this session: Windows drops input to it.
    Above,
    /// Its program would not say, and may run above.
    Unsure,
    /// Its program runs above administrator, a system process: beyond
    /// even the helper, so Windows is not asked for one.
    Beyond,
}

/// The integrity level of a process run as administrator. Above it runs
/// only what Windows itself runs.
pub const HIGH_LEVEL: u32 = 0x3000;

/// How a window of a process at `them` stands to this session at `me`.
/// Only a higher level walls a window off; one that can not be read may
/// be higher, and is kept from plain input to be safe.
pub fn reach(me: Integrity, them: Integrity) -> Reach {
    match (me, them) {
        (Integrity::Level(m), Integrity::Level(t)) if t > m && t > HIGH_LEVEL => Reach::Beyond,
        (Integrity::Level(m), Integrity::Level(t)) if t > m => Reach::Above,
        (Integrity::Level(_), Integrity::Unreadable) => Reach::Unsure,
        _ => Reach::Open,
    }
}

/// What an unnamed wait learned of the programs the helper watches.
#[derive(Debug, Default, PartialEq)]
pub struct Peeked {
    /// The helper's place in its own changes.
    pub newest: u64,
    /// The text waited for showed there, as said of the change.
    pub hit: Option<String>,
    /// Whether nothing changed there for the quiet waited for, when one
    /// was.
    pub quiet: Option<bool>,
    /// What changed there, a line each.
    pub lines: Vec<String>,
    /// At the wait's end: what changed there before and during the wait,
    /// as the agent is told it, empty when nothing is to tell.
    pub said: String,
    /// At the wait's end: a program there may no longer be looked at, so
    /// what the wait found may have come from it.
    pub revoked: bool,
}

/// Reads the helper's answer to [`PEEK`].
pub fn peeked(v: &Value) -> Peeked {
    Peeked {
        newest: v["newest"].as_u64().unwrap_or(0),
        hit: v["hit"].as_str().map(String::from),
        quiet: v["quiet"].as_bool(),
        lines: v["lines"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default(),
        said: v["said"].as_str().unwrap_or_default().to_string(),
        revoked: v["revoked"].as_bool().unwrap_or(false),
    }
}

/// How long the app's yes to looking at a watched program is taken to
/// hold before it is asked again, so a loop of waits does not ask it
/// several times a second.
pub const GRANT_HOLDS: Duration = Duration::from_secs(5);

/// Which of the watched programs the app must be asked about again before
/// their changes are told: those whose last yes, in `still`, is older
/// than [`GRANT_HOLDS`] at `now` or was never given, and only `pid`'s when
/// one program is asked for.
pub fn to_ask_again(
    followed: Vec<Window>,
    still: &HashMap<u32, Instant>,
    pid: Option<u32>,
    now: Instant,
) -> Vec<Window> {
    followed
        .into_iter()
        .filter(|w| pid.is_none_or(|p| w.pid == p))
        .filter(|w| {
            still
                .get(&w.pid)
                .is_none_or(|at| now.saturating_duration_since(*at) >= GRANT_HOLDS)
        })
        .collect()
}

/// How long a wait's loop runs when the helper takes part, of the `most`
/// the wait may last: the last look at the helper and the reading of its
/// changes each get [`PEEK_LIMIT`] of it, so the whole wait stays inside
/// `most`. A wait too short to spare that keeps half for its loop.
pub fn loop_limit(most: Duration, with_helper: bool) -> Duration {
    if !with_helper {
        return most;
    }
    most.saturating_sub(PEEK_LIMIT * 2).max(most / 2)
}

/// Which of a wait's ends holds when the helper's programs count too:
/// `local` is what holds here but quiet, `local_quiet` whether it has
/// been quiet here. Quiet needs both sides quiet, text either side.
pub fn joined_verdict(
    local: Option<String>,
    local_quiet: Option<String>,
    theirs: &Peeked,
) -> Option<String> {
    local
        .or_else(|| {
            theirs
                .hit
                .as_ref()
                .map(|h| format!("{h}, in a program that runs as administrator"))
        })
        .or_else(|| local_quiet.filter(|_| theirs.quiet != Some(false)))
}

/// The window `query` names: its id, else its title (whole, then a part),
/// else its program's file name, case ignored, frontmost first.
pub fn pick_window<'a>(list: &'a [Window], query: &str) -> Option<&'a Window> {
    let query = query.trim();
    if let Ok(id) = query.parse::<isize>() {
        return list.iter().find(|w| w.hwnd == id);
    }
    let q = query.to_lowercase();
    if q.is_empty() {
        return None;
    }
    list.iter()
        .find(|w| w.title.to_lowercase() == q)
        .or_else(|| list.iter().find(|w| w.title.to_lowercase().contains(&q)))
        .or_else(|| list.iter().find(|w| w.exe.to_lowercase().contains(&q)))
}

/// Which element `wanted` names, by its name or its automation id (a
/// program in another language changes the names but not the ids): a
/// whole match before a part of a name, a part of an id last, and at each
/// step one that `apt` marks as fit for the action first.
pub fn pick_name(names: &[String], ids: &[String], apt: &[bool], wanted: &str) -> Option<usize> {
    let w = wanted.trim().to_lowercase();
    if w.is_empty() {
        return None;
    }
    let low = |v: &[String]| -> Vec<String> { v.iter().map(|n| n.trim().to_lowercase()).collect() };
    let (names, ids) = (low(names), low(ids));
    let id = |i: usize| ids.get(i).map(String::as_str).unwrap_or("");
    let fit = |i: usize| apt.get(i).copied().unwrap_or(false);
    let whole = |i: usize| names[i] == w || id(i) == w;
    let part = |i: usize| names[i].contains(&w);
    let part_id = |i: usize| id(i).contains(&w);
    let steps: [&dyn Fn(usize) -> bool; 6] = [
        &|i| fit(i) && whole(i),
        &|i| fit(i) && part(i),
        &whole,
        &part,
        &|i| fit(i) && part_id(i),
        &part_id,
    ];
    steps
        .iter()
        .find_map(|step| (0..names.len()).find(|&i| step(i)))
}

/// A UI Automation control type's name.
pub fn control_name(id: i32) -> &'static str {
    const NAMES: [&str; 41] = [
        "Button",
        "Calendar",
        "CheckBox",
        "ComboBox",
        "Edit",
        "Hyperlink",
        "Image",
        "ListItem",
        "List",
        "Menu",
        "MenuBar",
        "MenuItem",
        "ProgressBar",
        "RadioButton",
        "ScrollBar",
        "Slider",
        "Spinner",
        "StatusBar",
        "Tab",
        "TabItem",
        "Text",
        "ToolBar",
        "ToolTip",
        "Tree",
        "TreeItem",
        "Custom",
        "Group",
        "Thumb",
        "DataGrid",
        "DataItem",
        "Document",
        "SplitButton",
        "Window",
        "Pane",
        "Header",
        "HeaderItem",
        "Table",
        "TitleBar",
        "Separator",
        "SemanticZoom",
        "AppBar",
    ];
    id.checked_sub(50000)
        .and_then(|i| NAMES.get(i as usize))
        .copied()
        .unwrap_or("Element")
}

/// One element of a window's tree, as a snapshot tells it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Node {
    pub depth: usize,
    pub control: &'static str,
    pub name: String,
    pub value: Option<String>,
    pub automation_id: String,
    pub enabled: bool,
    /// Left, top, width and height, from the window's top left corner.
    pub rect: [i32; 4],
    /// What it can do: invoke, toggle, select, expand, value.
    pub actions: Vec<&'static str>,
    /// What it is: checked, expanded, selected, focused, offscreen.
    pub state: Vec<&'static str>,
    /// For a row of a list, a table or a tree: the place in the read of
    /// that list, so a long one is told as its rows in view and a count.
    pub list: Option<usize>,
    /// Inside a row and no row itself: a cell, which its row stands for
    /// unless it does something of its own.
    pub cell: bool,
    /// For a list: how many rows it says it holds (its grid).
    pub rows: Option<u32>,
    /// For a list that scrolls: how much of it is in view, in percent.
    pub view: Option<f64>,
}

/// `s` on one line, cut to `most` characters.
pub fn short(s: &str, most: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= most {
        return s;
    }
    let mut cut: String = s.chars().take(most.saturating_sub(3)).collect();
    cut.push_str("...");
    cut
}

/// One element's line, with `r` its ref.
pub fn node_line(n: &Node, r: &str) -> String {
    let mut l = format!("{}- {}", "  ".repeat(n.depth), n.control);
    if !n.name.is_empty() {
        l.push_str(&format!(" {:?}", short(&n.name, 100)));
    }
    if let Some(v) = n.value.as_deref().filter(|v| !v.is_empty()) {
        l.push_str(&format!(" value={:?}", short(v, 80)));
    }
    if !n.automation_id.is_empty() {
        l.push_str(&format!(" id={}", short(&n.automation_id, 60)));
    }
    if !n.enabled {
        l.push_str(" disabled");
    }
    for s in &n.state {
        l.push(' ');
        l.push_str(s);
    }
    let [x, y, w, h] = n.rect;
    if w > 0 && h > 0 {
        l.push_str(&format!(" at {x},{y} {w}x{h}"));
    }
    if !n.actions.is_empty() {
        l.push_str(&format!(" ({})", n.actions.join(", ")));
    }
    l.push_str(&format!(" [ref={r}]"));
    l
}

/// Whether a session acts on `n`, for the lean read that leaves the rest
/// out ([`tree_diff::actionable`]).
pub fn actionable(n: &Node) -> bool {
    tree_diff::actionable(n.control, &n.actions, &n.state)
}

/// `n` under ref `r` as the diff knows it: no place, no depth, focus apart.
pub fn item_of(n: &Node, r: &str) -> Item {
    Item {
        key: r.to_string(),
        control: n.control.to_string(),
        name: n.name.clone(),
        value: n.value.clone(),
        automation_id: n.automation_id.clone(),
        enabled: n.enabled,
        state: n
            .state
            .iter()
            .filter(|s| **s != "focused")
            .map(|s| s.to_string())
            .collect(),
        focused: n.state.contains(&"focused"),
        ..Item::default()
    }
}

/// The elements of a read a session acts on, as the diff knows them. A
/// cell that does nothing of its own is left to its row: a file's name,
/// size, date and type are one row, not four lines.
pub fn items_of(nodes: &[Node], refs: &[String]) -> Vec<Item> {
    // Each list's rows: all read, and those on screen.
    let mut rows: HashMap<usize, (u32, u32)> = HashMap::new();
    for n in nodes {
        if let Some(l) = n.list {
            let e = rows.entry(l).or_default();
            e.0 += 1;
            e.1 += u32::from(!n.state.contains(&"offscreen"));
        }
    }
    nodes
        .iter()
        .zip(refs)
        .filter(|(n, _)| actionable(n))
        .filter(|(n, _)| !n.cell || !n.actions.is_empty() || n.state.contains(&"focused"))
        .map(|(n, r)| {
            let mut i = item_of(n, r);
            if let Some(l) = n.list {
                i.list = refs.get(l).cloned().unwrap_or_default();
                let (read, in_view) = rows.get(&l).copied().unwrap_or_default();
                i.list_rows = list_rows(nodes.get(l), read, in_view);
            }
            i
        })
        .collect()
}

/// How many rows `list` holds: what its grid says, else worked out from
/// the rows in view and how much of the list is in view, and never fewer
/// than were `read`.
pub fn list_rows(list: Option<&Node>, read: u32, in_view: u32) -> Option<u32> {
    let said = list.and_then(|l| l.rows).filter(|&r| r > 0);
    let worked = list
        .and_then(|l| l.view)
        .filter(|v| *v > 0.0 && *v < 100.0)
        .map(|v| (f64::from(in_view) * 100.0 / v).round() as u32);
    said.or(worked)
        .map(|n| n.max(read))
        .or(Some(read).filter(|&r| r > 0))
}

/// A window's tree as text: `head`, then a line per node with its ref
/// from `refs`, cut to `limit` bytes. `more` says the window had more
/// elements than were read.
pub fn tree_text(head: &str, nodes: &[Node], refs: &[String], more: bool, limit: usize) -> String {
    let mut out = String::from(head);
    for (i, (n, r)) in nodes.iter().zip(refs).enumerate() {
        let line = node_line(n, r);
        if out.len() + line.len() + 1 > limit {
            out.push_str(&format!(
                "\n(cut short here at element {i} of {}: take a takeover_screenshot, or act on \
                 what is above and snapshot again)",
                nodes.len()
            ));
            return out;
        }
        out.push('\n');
        out.push_str(&line);
    }
    if nodes.is_empty() {
        out.push_str(
            "\n(UI Automation shows nothing inside this window: take a takeover_screenshot)",
        );
    }
    if more {
        out.push_str(&format!(
            "\n(the window has more than {MOST_ELEMENTS} elements; these are the first)"
        ));
    }
    out
}

/// Why ref `r` in window `title` is not acted on: the element it named was
/// read as `was` (control type, name) and is `now` something else. None
/// when it is still what it was.
pub fn turned_into(r: &str, title: &str, was: (&str, &str), now: (&str, &str)) -> Option<String> {
    if was == now {
        return None;
    }
    let say = |(control, name): (&str, &str)| {
        if name.is_empty() {
            control.to_string()
        } else {
            format!("{control} {:?}", short(name, 60))
        }
    };
    Some(format!(
        "{r} in {title:?} was {} when the window was read and is {} now, so nothing was done. \
         If that is the one you mean, act by the ref again",
        say(was),
        say(now)
    ))
}

/// Said under every read, so a session keeps using a ref it has rather
/// than reading the window again for it.
const REFS_HOLD: &str = " A ref stays the same in every read while its element lives.";

/// The lean read of a window, for the Hireling: `head`, then only what a
/// session acts on, flat, without places, cut to `limit` bytes. Its tokens
/// are a fraction of the whole tree's, and a click is by ref anyway.
pub fn lean_text(head: &str, nodes: &[Node], refs: &[String], more: bool, limit: usize) -> String {
    let items = items_of(nodes, refs);
    let mut out = format!("{head} Only what can be acted on is listed.");
    if items.is_empty() {
        out.push_str(
            "\n(nothing here can be acted on through UI Automation: take a takeover_screenshot)",
        );
        return out;
    }
    let (text, _) = tree_diff::whole(&items, limit.saturating_sub(out.len() + 1));
    out.push('\n');
    out.push_str(&text);
    if more {
        out.push_str(&format!(
            "\n(the window has more than {MOST_ELEMENTS} elements; these are the first)"
        ));
    }
    out
}

const VK_SHIFT: u16 = 0x10;
const VK_CONTROL: u16 = 0x11;
const VK_MENU: u16 = 0x12;
const VK_LWIN: u16 = 0x5B;
const VK_RETURN: u16 = 0x0D;
const VK_DELETE: u16 = 0x2E;
const VK_F4: u16 = 0x73;
const VK_S: u16 = b'S' as u16;
const VK_TAB: u16 = 0x09;
const VK_SPACE: u16 = 0x20;

/// One key going down or up.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Stroke {
    Vk {
        vk: u16,
        up: bool,
    },
    /// A UTF-16 unit typed as itself, whatever the keyboard layout.
    Unit {
        unit: u16,
        up: bool,
    },
}

/// The strokes that press `key` with `mods` held, let go in reverse.
pub fn chord_strokes(mods: &[u16], key: u16) -> Vec<Stroke> {
    let mut out: Vec<Stroke> = mods
        .iter()
        .map(|&vk| Stroke::Vk { vk, up: false })
        .collect();
    out.push(Stroke::Vk { vk: key, up: false });
    out.push(Stroke::Vk { vk: key, up: true });
    out.extend(mods.iter().rev().map(|&vk| Stroke::Vk { vk, up: true }));
    out
}

/// The strokes that type `text`: line breaks and tabs as their keys, so a
/// field sees Enter and Tab, everything else as its own characters. The
/// split is the one every family types by ([`share::typed`]).
pub fn text_strokes(text: &str) -> Vec<Stroke> {
    strokes_of(text, false)
}

/// [`text_strokes`], where a `soft` line break is Shift+Enter: a new line
/// in a chat box or a form, whose Enter would send it half written.
pub fn strokes_of(text: &str, soft: bool) -> Vec<Stroke> {
    let line: &[u16] = if soft { &[VK_SHIFT] } else { &[] };
    let mut out = Vec::new();
    for part in share::typed(text) {
        match part {
            Typed::Enter => out.extend(chord_strokes(line, VK_RETURN)),
            Typed::Tab => out.extend(chord_strokes(&[], VK_TAB)),
            Typed::Units(units) => out.extend(units.into_iter().flat_map(|unit| {
                [
                    Stroke::Unit { unit, up: false },
                    Stroke::Unit { unit, up: true },
                ]
            })),
        }
    }
    out
}

/// `[x, y, w, h]` cut to what lies inside a `width` by `height` picture,
/// none when nothing does.
pub fn clip(r: [i32; 4], width: i32, height: i32) -> Option<[i32; 4]> {
    let left = r[0].max(0);
    let top = r[1].max(0);
    let right = (r[0] + r[2]).min(width);
    let bottom = (r[1] + r[3]).min(height);
    (right > left && bottom > top).then_some([left, top, right - left, bottom - top])
}

/// A screen point as SendInput's absolute coordinates over the virtual
/// desktop at `left`, `top`, `width` by `height`: 0 to 65535 each way,
/// aimed at the pixel's middle as [`share::absolute`] says why.
pub fn absolute(x: i32, y: i32, desk: [i32; 4]) -> (i32, i32) {
    let [left, top, width, height] = desk;
    (
        share::absolute(x.saturating_sub(left), width),
        share::absolute(y.saturating_sub(top), height),
    )
}

/// Why a chord is not pressed at all: the Windows key acts on the shell,
/// outside the program the human approved. The Hireling presses it, as the
/// human does.
pub fn press_refusal(chord: &Chord) -> Option<String> {
    let win = chord.mods.contains(&VK_LWIN) || chord.key == Key::Vk(VK_LWIN);
    win.then(|| {
        "chords with the Windows key act on Windows itself, not on the approved program, so \
         they are not pressed"
            .to_string()
    })
}

/// Whether a key typed into an element of type `control` is taken as
/// text or as a search in a list, and so presses nothing.
fn takes_keys(control: &str) -> bool {
    matches!(
        control,
        "Edit"
            | "Document"
            | "ComboBox"
            | "Spinner"
            | "List"
            | "ListItem"
            | "Tree"
            | "TreeItem"
            | "DataGrid"
            | "DataItem"
            | "Table"
    )
}

/// Why a key commits or destroys whatever it meets, none when it does
/// not: Delete, Control+S (saving over), Alt+F4 (closing, maybe through a
/// prompt), and the keys that press a button nobody named. In a `dialog`
/// those are Enter (its default button, except in a `file_dialog`, where
/// it picks the file), Space on a button, and a button's access key: Alt
/// with a character, or the character alone when `focus`, the control type
/// of what has the keyboard, takes no text. In an open menu a character
/// alone picks the item with that access key.
pub fn key_risk(
    chord: &Chord,
    dialog: bool,
    file_dialog: bool,
    focus: &str,
) -> Option<&'static str> {
    let held = |vk| chord.mods.contains(&vk);
    // Shift changes the character, not what the key does.
    let alone = chord.mods.iter().all(|m| *m == VK_SHIFT);
    let character = match chord.key {
        Key::Vk(vk) => (0x30..=0x39).contains(&vk) || (0x41..=0x5A).contains(&vk),
        Key::Char(_) => true,
    };
    match chord.key {
        Key::Vk(VK_DELETE) => Some("Delete removes what is selected"),
        Key::Vk(VK_S) if held(VK_CONTROL) => Some("Control+S saves over the file"),
        Key::Vk(VK_F4) if held(VK_MENU) => Some("Alt+F4 closes the window"),
        Key::Vk(VK_RETURN) if enter_confirms(dialog, file_dialog) => {
            Some("Enter presses the dialog's default button")
        }
        Key::Vk(VK_SPACE) if dialog && alone && matches!(focus, "Button" | "SplitButton") => {
            Some("Space presses the button that has the keyboard")
        }
        _ if character && alone && matches!(focus, "Menu" | "MenuBar" | "MenuItem") => {
            Some("a character picks the menu item with that access key")
        }
        _ if character && dialog && held(VK_MENU) && !held(VK_CONTROL) => {
            Some("Alt and a character press the dialog's button with that access key")
        }
        _ if character && dialog && alone && !takes_keys(focus) => Some(
            "a character presses the dialog's button with that access key when the keyboard \
             is not in a field",
        ),
        _ => None,
    }
}

/// Horadric's overlay windows: the ghost cursor, the Thinking plate and
/// the frame. They never take the keyboard, so the keyboard is never given
/// back to one.
pub const OVERLAY_CLASSES: &[&str] = &["HoradricGhost"];

/// Whether, after an action on the program with process id `target`, the
/// keyboard goes back to `before`, the window that was in front before
/// it, given whether that window is `alive` still and which window (and
/// its process) is in front `now`.
///
/// It does, so the human's own typing does not land in the program the
/// agent drives, unless the human was in that program already, the
/// window is gone or an overlay, it is in front already, or something
/// else than the program took the front meanwhile (the human moved on,
/// and is not pulled back). A dialog the action opened gives no reason
/// to stay: it waits behind, and the next action brings it forward.
pub fn give_back(
    before: Option<(isize, u32, &str)>,
    alive: bool,
    target: u32,
    now: Option<(isize, u32)>,
) -> bool {
    let Some((hwnd, pid, class)) = before else {
        return false;
    };
    if hwnd == 0 || !alive || pid == target || OVERLAY_CLASSES.contains(&class) {
        return false;
    }
    match now {
        None => true,
        Some((h, _)) if h == hwnd => false,
        Some((_, p)) => p == target,
    }
}

/// What an action's answer adds when the keyboard went back, or would not.
pub fn given_back_text(title: &str, done: bool) -> String {
    if done {
        format!(" Focus was given back to {title:?}.")
    } else {
        format!(
            " Windows would not give the focus back to {title:?}, so the program keeps \
             the keyboard."
        )
    }
}

/// Whether `control` (a UI Automation control type) or `class` (its
/// window's class) is a plain edit field, whose text Windows itself keeps.
/// WinForms names its TextBox `WindowsForms10.EDIT...`, rich edits are
/// `RichEdit20W` and the like.
pub fn is_edit(control: &str, class: &str) -> bool {
    control == "Edit" || class.to_ascii_lowercase().contains("edit")
}

/// Whether a value read off an element answers `takeover_text`. An empty
/// one does for an edit field, which may well be empty; elsewhere it more
/// likely means the text is not kept in its value, so copying is tried.
pub fn read_counts(value: &str, edit: bool) -> bool {
    edit || !value.trim().is_empty()
}

/// How a click on an element is made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClickWay {
    /// A real click of the mouse at the element's middle.
    Real,
    /// Expanded or collapsed through UI Automation.
    Expand,
    /// It has no place on screen to click.
    Nowhere,
}

/// How to click an element: a `plain` left click or not, whether
/// `only_expands` (its one action is expanding, no invoke, toggle or
/// select) and whether it `has_place` on screen.
///
/// A click is a real one at the element. Its own action through UI
/// Automation (invoke, toggle, select) waits for the program to finish
/// with it, and a program that opens a modal dialog there never does, so
/// the call stood waiting and held every later call of this process to
/// that program. Only an element whose sole action is expanding is left to
/// UI Automation: a click at its middle may only put a caret in it (an
/// editable combo box) or miss the glyph (a tree node), and expanding shows
/// its children rather than running a command of the program's.
///
/// The Hireling's plain left clicks are sorted before this: where the
/// element offers a pattern, the click is done by it in a process of its
/// own, which the hold can not reach past (`quiet`). What is left comes
/// here.
pub fn click_way(plain: bool, only_expands: bool, has_place: bool) -> ClickWay {
    match (plain && only_expands, has_place) {
        (true, _) => ClickWay::Expand,
        (false, true) => ClickWay::Real,
        (false, false) => ClickWay::Nowhere,
    }
}

/// Whether a rectangle on screen has room for a click.
pub fn has_place(r: RECT) -> bool {
    r.right > r.left && r.bottom > r.top
}

/// Whether a click would land on something other than the program with
/// process id `target`: nothing found at the point, or a top window of
/// another process (`under`). A dialog of the program is the program.
pub fn covered(found: bool, under: u32, target: u32) -> bool {
    !found || under != target
}

/// What is said when typing stopped part way because the keyboard left
/// the program: how much went in, so the agent knows what the field holds.
pub fn typed_short(typed: usize, of: usize, why: &str) -> String {
    format!(
        "typing stopped after {typed} of {of} characters: {why}. Nothing more was sent and \
         Enter was not pressed; look with takeover_snapshot at what the field holds before \
         typing again"
    )
}

/// Whether `takeover_text` may click into an element to give it the
/// keyboard: only one that holds text and has no action of its own. A
/// click on a button, a menu item or a link does what it says, which
/// reading must never do.
pub fn click_to_read(control: &str, invoke: bool, toggle: bool) -> bool {
    !invoke
        && !toggle
        && matches!(
            control,
            "Edit"
                | "Document"
                | "List"
                | "DataGrid"
                | "Table"
                | "Tree"
                | "Pane"
                | "Text"
                | "Group"
                | "Custom"
        )
}

const CF_TEXT: u32 = 1;
const CF_BITMAP: u32 = 2;
const CF_METAFILEPICT: u32 = 3;
const CF_OEMTEXT: u32 = 7;
const CF_DIB: u32 = 8;
const CF_ENHMETAFILE: u32 = 14;
const CF_HDROP: u32 = 15;
const CF_LOCALE: u32 = 16;
const CF_DIBV5: u32 = 17;

/// The formats by which a program (a password manager, mostly) tells
/// Windows to keep what it copied out of the clipboard history and the
/// cloud. They are put back with the text they came with.
pub const CLIP_MARKS: [&str; 3] = [
    "ExcludeClipboardContentFromMonitorProcessing",
    "CanIncludeInClipboardHistory",
    "CanUploadToCloudClipboard",
];

/// Whether the clipboard's format `id` holds plain memory, which can be
/// kept and put back whole. Not the ones that are a handle to a drawing or
/// a program's own (Windows makes a bitmap anew from the kept DIB), nor
/// OLE's, which stand for a live object of the program that copied.
pub fn clip_keeps(id: u32, name: &str) -> bool {
    let handle = matches!(
        id,
        CF_BITMAP | CF_METAFILEPICT | CF_ENHMETAFILE | 9 | 0x80..=0x8E | 0x200..=0x3FF
    );
    !handle && !matches!(name, "DataObject" | "Ole Private Data")
}

/// What the clipboard holds that a copy would destroy for good, in words,
/// from its formats by number and registered name: anything but plain
/// text and the marks that go with it. None when all of it can be put
/// back.
pub fn clip_other(formats: &[(u32, String)]) -> Option<String> {
    formats.iter().find_map(|(id, name)| match *id {
        CF_TEXT | CF_OEMTEXT | CF_UNICODETEXT | CF_LOCALE => None,
        CF_BITMAP | CF_DIB | CF_DIBV5 | CF_METAFILEPICT | CF_ENHMETAFILE => {
            Some("a picture".to_string())
        }
        CF_HDROP => Some("files".to_string()),
        _ if CLIP_MARKS.contains(&name.as_str()) => None,
        _ if name.is_empty() => Some(format!("something that is not text (format {id})")),
        _ => Some(format!("more than plain text ({name})")),
    })
}

/// What the agent said of the element it wants, before anything of the
/// window is read: its ref or the name it gave, in its own words.
pub fn wanted(args: &Value) -> String {
    let s = |k: &str| args.get(k).and_then(Value::as_str);
    match (s("ref"), s("name")) {
        (Some(r), _) => format!("element {}", short(r, 20)),
        (None, Some(n)) => format!("the element named {:?}", short(n, 60)),
        (None, None) => "what has the keyboard".to_string(),
    }
}

/// The points of a 5 by 5 grid over `r`, each in the middle of its cell:
/// where a window is looked at to tell whether another covers it.
pub fn probe_points(r: RECT) -> Vec<(i32, i32)> {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let at = |from: i32, size: i32, i: i32| from + (size * (2 * i + 1)) / 10;
    (0..5)
        .flat_map(|y| (0..5).map(move |x| (x, y)))
        .map(|(x, y)| (at(r.left, w, x), at(r.top, h, y)))
        .collect()
}

/// What a failed Windows call says: its message, or for the codes that
/// have none, what the code means, and the code itself.
pub fn error_reason(code: u32, message: &str) -> String {
    let message = message.trim();
    if !message.is_empty() {
        return message.to_string();
    }
    let known = match code {
        0x8013_1505 => "UI Automation timed out: the program did not answer",
        0x8004_0200 => "the element is not enabled",
        0x8004_0201 => "the element is gone",
        0x8004_0202 => "the element has no point to click",
        0x8013_1509 => "the program does not allow that now",
        _ => "Windows gave no reason",
    };
    format!("{known} (0x{code:08X})")
}

// The rest touches Windows, and is verified on screen rather than tested.

/// A COM object moved to another thread. Sound here because COM is set up
/// multithreaded, where UI Automation's objects may be called from any
/// thread of the apartment.
struct Sent<T>(T);
unsafe impl<T> Send for Sent<T> {}
impl<T> Sent<T> {
    fn get(&self) -> &T {
        &self.0
    }
}

struct Com {
    uia: IUIAutomation,
    /// Everything a snapshot shows, for a window's whole tree.
    tree: IUIAutomationCacheRequest,
    /// The same for only what is on screen, for the Hireling's reads:
    /// the program leaves out what is scrolled away, so a folder of five
    /// hundred files is read as the rows in view.
    lean: IUIAutomationCacheRequest,
    /// The same for one element, or each element a search finds.
    one: IUIAutomationCacheRequest,
}

/// What the session's reads of windows left: each window's elements by
/// ref, to act on, and what the session was told of each, to diff the
/// next read against. A ref is made from the element's runtime id
/// ([`tree_diff::ref_of`]), so it means the same element in every read of
/// the window while that element lives; once it is gone the ref names
/// nothing, and an action by it is refused rather than aimed at whatever
/// looks like it now.
#[derive(Default)]
struct Snap {
    /// The newest read of each window, newest last, a few windows only.
    reads: Vec<WindowRead>,
    seen: tree_diff::Seen,
    /// The window the last action was sent to, and what was open before
    /// it, so what rides along is that window and what the action opened
    /// rather than whatever is in front once the keyboard went back.
    acted: Option<ride::Acted>,
    /// The last click done by a UI Automation pattern, so the same click
    /// sent again goes as a real one when the pattern did nothing.
    patterned: Option<quiet::Patterned>,
    /// The last click refused for something passive lying over its
    /// element, so the same click sent again goes through.
    covered: Option<hit::Covered>,
    /// The words the last numbering read off a window's picture, so a
    /// click on such a number says what it clicks.
    pictured: Option<point::Pictured>,
    /// The action under way lands on a surface (`ride::surface`), where
    /// no read can tell that nothing changed.
    on_surface: bool,
}

/// One read of a window: its elements, each beside its ref.
struct WindowRead {
    hwnd: isize,
    refs: Vec<String>,
    elements: Vec<IUIAutomationElement>,
    /// Each element's control type and name as read, so a ref whose
    /// element turned into another is caught (see [`Takeover::by_ref`]).
    looks: Vec<(&'static str, String)>,
    /// Each one's automation id and value as read, for what an
    /// expectation of `takeover_do` was before its action.
    ids: Vec<String>,
    values: Vec<Option<String>>,
}

/// What a ref finds in the kept reads.
enum Found {
    /// The element, and its control type and name when it was read.
    One(IUIAutomationElement, (&'static str, String)),
    /// Two elements of the read share it, so neither is acted on.
    Two,
    /// Not in the newest read of the window, or the window was not read.
    Missing,
}

impl Snap {
    fn keep(
        &mut self,
        hwnd: isize,
        refs: Vec<String>,
        elements: Vec<IUIAutomationElement>,
        nodes: &[Node],
    ) {
        self.reads.retain(|k| k.hwnd != hwnd);
        self.reads.push(WindowRead {
            hwnd,
            refs,
            elements,
            looks: nodes.iter().map(|n| (n.control, n.name.clone())).collect(),
            ids: nodes.iter().map(|n| n.automation_id.clone()).collect(),
            values: nodes.iter().map(|n| n.value.clone()).collect(),
        });
        if self.reads.len() > tree_diff::SEEN_WINDOWS {
            self.reads.remove(0);
        }
    }

    /// An action is about to be sent to `w`. Only the Hireling's answers
    /// carry what it changed, so only it pays for the look.
    fn acting(&mut self, w: &Window) {
        self.acting_on(w, "");
    }

    /// [`Snap::acting`], on an element of control type `control`, empty
    /// for a point that names none.
    fn acting_on(&mut self, w: &Window, control: &str) {
        self.on_surface = ride::surface(control);
        if ride::is_hireling() {
            self.acted = Some(ride::Acted::now(w));
        }
    }

    /// The element named like `wanted` in the newest read of `hwnd`, with
    /// its name and value as read: None when the window was not read,
    /// Some(None) when nothing there was named so.
    fn named_like(&self, hwnd: isize, wanted: &str) -> Option<Option<(String, Option<String>)>> {
        let k = self.reads.iter().find(|k| k.hwnd == hwnd)?;
        let names: Vec<String> = k.looks.iter().map(|(_, n)| n.clone()).collect();
        let i = pick_name(&names, &k.ids, &vec![true; names.len()], wanted);
        Some(i.map(|i| (names[i].clone(), k.values.get(i).cloned().flatten())))
    }

    fn find(&self, hwnd: isize, r: &str) -> Found {
        let Some(k) = self.reads.iter().find(|k| k.hwnd == hwnd) else {
            return Found::Missing;
        };
        match tree_diff::named(&k.refs, r) {
            tree_diff::Named::One(i) => match (k.elements.get(i), k.looks.get(i)) {
                (Some(el), Some(look)) => Found::One(el.clone(), look.clone()),
                _ => Found::Missing,
            },
            tree_diff::Named::Two => Found::Two,
            tree_diff::Named::None => Found::Missing,
        }
    }
}

/// Every element of a window, read at once from one cached tree: the
/// nodes as a snapshot tells them, each one's ref and its element.
struct Tree {
    nodes: Vec<Node>,
    refs: Vec<String>,
    elements: Vec<IUIAutomationElement>,
    more: bool,
    origin: RECT,
}

/// The desktop side of the MCP server, set up on first use.
#[derive(Default)]
pub struct Takeover {
    com: Option<Com>,
    snap: Snap,
    /// The helper that reaches programs running as administrator, once
    /// one has been needed.
    helper: Option<Helper>,
    /// Windows asking the human to let the helper run, still unanswered
    /// when the call that asked gave up waiting.
    starting: Option<Starting>,
    /// When Windows last asked the human for the helper.
    asked: Option<Instant>,
    /// What last kept the helper away, why, and when, so Windows does not
    /// ask the human again on every call.
    setback: Option<(Setback, String, Instant)>,
    /// The last change `takeover_changes` told, per program (none for
    /// all), so the next call starts after it.
    seen: HashMap<Option<u32>, u64>,
    /// When the app last said this session may still look at each watched
    /// program, so changes are not told on a grant taken back since.
    still: HashMap<u32, Instant>,
    /// This is the helper, whose changes are a part of the session's
    /// answer: its ring numbers apart from the session's, so it keeps its
    /// own place and says no numbers.
    part: bool,
    /// The programs, by process id, the app let this session into, and
    /// whether to operate. Nothing of a program is read before it is
    /// here, so what a window holds can not be sounded out by asking for
    /// elements by name; the app still decides every action.
    granted: HashMap<u32, bool>,
}

/// Why a call for an elevated window did not go to the helper.
enum Unreached {
    /// There is no helper for now: the call goes on here as far as Windows
    /// lets it, looking at the title bar and the screen, and says why.
    Walled(String),
    /// The call ends with this: Windows still asks the human, or the
    /// helper was lost in the middle of it.
    Stop(String),
}

/// What is known about the element an action aims at.
struct Aim {
    el: IUIAutomationElement,
    control: &'static str,
    name: String,
    automation_id: String,
    /// On screen.
    rect: RECT,
    invoke: bool,
    toggle: bool,
    select: bool,
    expand: bool,
    expanded: bool,
    writable: bool,
}

impl Aim {
    fn what(&self) -> String {
        if self.name.is_empty() {
            self.control.to_string()
        } else {
            format!("{} {:?}", self.control, short(&self.name, 60))
        }
    }

    /// Where an action on this element in `w` lands, for [`risk`].
    fn scene<'a>(&'a self, w: &'a Window, said: &'a Said, elevated: bool) -> Scene<'a> {
        Scene {
            title: &w.title,
            dialog: is_dialog(w),
            elevated,
            said,
            target: Target {
                control: self.control,
                name: &self.name,
                automation_id: &self.automation_id,
            },
        }
    }
}

/// What has the keyboard in a window. Empty when nothing of the window
/// does, or it can not be told.
#[derive(Default)]
struct Focused {
    control: &'static str,
    name: String,
    automation_id: String,
    /// Its middle on the screen.
    at: Option<(i32, i32)>,
}

/// Tells the app how the read went that [`Takeover::ask_first`] asked
/// for, so the question does not stand open in the history the human
/// watches, and hands the read on.
fn looked<T, A: FnMut(Value) -> Result<Value, String>>(
    app: &mut A,
    root: &Window,
    asked: Option<String>,
    read: Result<T, String>,
) -> Result<T, String> {
    if let Some(what) = asked {
        let body = match &read {
            Ok(_) => done_body(root, &what, true, "Found where it lands."),
            Err(why) => done_body(root, &what, false, why),
        };
        let _ = app(body);
    }
    read
}

const PROPERTIES: [UIA_PROPERTY_ID; 20] = [
    UIA_NamePropertyId,
    // What a ref is made of, cached so a read of two thousand elements
    // does not ask the program two thousand times more.
    UIA_RuntimeIdPropertyId,
    UIA_ControlTypePropertyId,
    UIA_AutomationIdPropertyId,
    UIA_IsEnabledPropertyId,
    UIA_BoundingRectanglePropertyId,
    UIA_IsOffscreenPropertyId,
    UIA_HasKeyboardFocusPropertyId,
    UIA_IsInvokePatternAvailablePropertyId,
    UIA_IsTogglePatternAvailablePropertyId,
    UIA_IsSelectionItemPatternAvailablePropertyId,
    UIA_IsExpandCollapsePatternAvailablePropertyId,
    UIA_IsValuePatternAvailablePropertyId,
    UIA_ValueValuePropertyId,
    UIA_ValueIsReadOnlyPropertyId,
    UIA_ToggleToggleStatePropertyId,
    UIA_ExpandCollapseExpandCollapseStatePropertyId,
    UIA_SelectionItemIsSelectedPropertyId,
    // How many rows a list holds, and how much of it is in view, so a long
    // one is told as a count rather than read whole.
    UIA_GridRowCountPropertyId,
    UIA_ScrollVerticalViewSizePropertyId,
];

fn win_err(e: windows::core::Error) -> String {
    if e.code() == E_ACCESSDENIED {
        return "Windows refused (the program may run as administrator, which an agent that \
                does not can not reach)"
            .into();
    }
    error_reason(e.code().0 as u32, &e.message())
}

fn cached_bool(el: &IUIAutomationElement, p: UIA_PROPERTY_ID) -> bool {
    unsafe { el.GetCachedPropertyValue(p) }
        .ok()
        .and_then(|v: VARIANT| bool::try_from(&v).ok())
        .unwrap_or(false)
}

fn cached_i32(el: &IUIAutomationElement, p: UIA_PROPERTY_ID) -> Option<i32> {
    unsafe { el.GetCachedPropertyValue(p) }
        .ok()
        .and_then(|v: VARIANT| i32::try_from(&v).ok())
}

fn cached_string(el: &IUIAutomationElement, p: UIA_PROPERTY_ID) -> Option<String> {
    unsafe { el.GetCachedPropertyValue(p) }
        .ok()
        .and_then(|v: VARIANT| BSTR::try_from(&v).ok())
        .map(|b| b.to_string())
}

fn hwnd(id: isize) -> HWND {
    HWND(id as *mut _)
}

fn window_rect(id: isize) -> RECT {
    let mut r = RECT::default();
    let _ = unsafe { GetWindowRect(hwnd(id), &mut r) };
    r
}

/// What [`exe_of`] says when Windows will not tell.
const UNKNOWN_EXE: &str = "?";

/// The program's file name and its full path, which is empty when Windows
/// will not tell.
fn exe_of(pid: u32) -> (String, String) {
    let unknown = || (UNKNOWN_EXE.to_string(), String::new());
    unsafe {
        let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return unknown();
        };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            p,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(p);
        if ok.is_err() {
            return unknown();
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        let exe = path.rsplit(['\\', '/']).next().unwrap_or(&path).to_string();
        (exe, path)
    }
}

/// The access right to read an object's security descriptor, its label
/// among it.
const READ_CONTROL: PROCESS_ACCESS_RIGHTS = PROCESS_ACCESS_RIGHTS(0x0002_0000);
/// The type of the ACE that holds an object's integrity label.
const MANDATORY_LABEL_ACE: u8 = 0x11;

/// The last part of `sid`, which for an integrity label is its level.
unsafe fn last_rid(sid: PSID) -> Option<u32> {
    let count = GetSidSubAuthorityCount(sid);
    if count.is_null() || *count == 0 {
        return None;
    }
    let rid = GetSidSubAuthority(sid, u32::from(*count) - 1);
    (!rid.is_null()).then(|| *rid)
}

/// The integrity level of the process whose token is `token`.
unsafe fn token_level(token: HANDLE) -> Option<u32> {
    let mut len = 0;
    let _ = GetTokenInformation(token, TokenIntegrityLevel, None, 0, &mut len);
    if len == 0 {
        return None;
    }
    // In u64s, so the label's pointer inside is aligned.
    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
    GetTokenInformation(
        token,
        TokenIntegrityLevel,
        Some(buf.as_mut_ptr().cast()),
        len,
        &mut len,
    )
    .ok()?;
    let label = &*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL);
    last_rid(label.Label.Sid)
}

/// The integrity level on the process object itself, which another user's
/// process often lets be read when its token is not. No label means
/// medium, as Windows reads it.
unsafe fn object_level(process: HANDLE) -> Option<u32> {
    let mut len = 0;
    let _ = GetKernelObjectSecurity(process, LABEL_SECURITY_INFORMATION.0, None, 0, &mut len);
    if len == 0 {
        return None;
    }
    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
    let sd = PSECURITY_DESCRIPTOR(buf.as_mut_ptr().cast());
    GetKernelObjectSecurity(
        process,
        LABEL_SECURITY_INFORMATION.0,
        Some(sd),
        len,
        &mut len,
    )
    .ok()?;
    let (mut present, mut defaulted) = (BOOL(0), BOOL(0));
    let mut sacl: *mut ACL = std::ptr::null_mut();
    GetSecurityDescriptorSacl(sd, &mut present, &mut sacl, &mut defaulted).ok()?;
    if !present.as_bool() || sacl.is_null() {
        return Some(MEDIUM_LEVEL);
    }
    for i in 0..u32::from((*sacl).AceCount) {
        let mut ace: *mut core::ffi::c_void = std::ptr::null_mut();
        if GetAce(sacl, i, &mut ace).is_err() || ace.is_null() {
            continue;
        }
        // Header (4 bytes) and access mask (4 bytes), then the label.
        let ace = ace as *const u8;
        if *ace == MANDATORY_LABEL_ACE {
            return last_rid(PSID(ace.add(8) as *mut _));
        }
    }
    Some(MEDIUM_LEVEL)
}

/// The level Windows gives a process without a label.
const MEDIUM_LEVEL: u32 = 0x2000;

/// The integrity level of process `pid`, or of this one when none.
fn integrity(pid: Option<u32>) -> Integrity {
    unsafe {
        let process = match pid {
            Some(id) => match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, id) {
                Ok(p) => Some(p),
                Err(e) if e.code() == E_ACCESSDENIED => None,
                Err(_) => return Integrity::Gone,
            },
            None => Some(GetCurrentProcess()),
        };
        let mut level = None;
        if let Some(p) = process {
            let mut token = HANDLE::default();
            if OpenProcessToken(p, TOKEN_QUERY, &mut token).is_ok() {
                level = token_level(token);
                let _ = CloseHandle(token);
            }
            if pid.is_some() {
                let _ = CloseHandle(p);
            }
        }
        if let (None, Some(id)) = (level, pid) {
            if let Ok(p) = OpenProcess(READ_CONTROL, false, id) {
                level = object_level(p);
                let _ = CloseHandle(p);
            }
        }
        level.map_or(Integrity::Unreadable, Integrity::Level)
    }
}

/// Whether process `pid` is known to run as an ordinary program, so hooks
/// in the app, which runs so itself, hear the human's input to it.
pub(crate) fn runs_plain(pid: u32) -> bool {
    matches!(integrity(Some(pid)), Integrity::Level(l) if l <= MEDIUM_LEVEL)
}

/// How `w` stands to this session.
fn reach_of(w: &Window) -> Reach {
    reach(integrity(None), integrity(Some(w.pid)))
}

/// Why `w` can not be read or operated, when its program runs above this
/// session, or may: Windows then shows UI Automation only its title bar
/// and drops input sent to it. Also whether the helper may reach it, so
/// Windows is never asked for a helper that could not. `helper` says this
/// is the helper, which runs as administrator itself and has nothing
/// further to hand a call to.
fn out_of_reach(w: &Window, helper: bool) -> Option<(String, bool)> {
    let program = program_of(w);
    let reason = match (reach_of(w), helper) {
        (Reach::Open, _) => return None,
        (Reach::Beyond, _) | (Reach::Above, true) => {
            let beyond = format!(
                "{program} runs above administrator, as part of Windows, beyond even \
                 Horadric's helper, so Windows shows the agent only its title bar and lets it \
                 neither click nor type there"
            );
            return Some((beyond, false));
        }
        (Reach::Unsure, true) => {
            let unsure = format!(
                "Windows would not tell even Horadric's helper how {program} runs (another \
                 user's program, or part of Windows), so it is kept from clicks and keys that \
                 Windows might drop without a word"
            );
            return Some((unsure, false));
        }
        (Reach::Above, false) => format!(
            "{program} runs as administrator and this session does not, so Windows shows the \
             agent only its title bar and lets it neither click nor type there (pictures come \
             off the screen). It can only be reached through a helper that runs as \
             administrator"
        ),
        (Reach::Unsure, false) => format!(
            "Windows would not tell this session how {program} runs, as administrator or as \
             another user, so it is kept from plain clicks and keys, which Windows would drop \
             without a word if it runs as administrator. It is reached through a helper that \
             runs as administrator"
        ),
    };
    Some((reason, true))
}

/// The program as the agent reads it named, its title when Windows will
/// not tell its file.
fn program_of(w: &Window) -> String {
    if w.exe == UNKNOWN_EXE {
        format!("the program of {:?}", w.title)
    } else {
        w.exe.clone()
    }
}

/// The window at the end of `h`'s chain of owners, the program's main
/// window for a dialog. Windows' own GA_ROOTOWNER follows owners only for
/// popup windows, which a WinForms or WPF dialog is not.
fn root_owner(h: HWND) -> HWND {
    let top = unsafe { GetAncestor(h, GA_ROOT) };
    let mut at = if top.is_invalid() { h } else { top };
    for _ in 0..32 {
        match unsafe { GetWindow(at, GW_OWNER) } {
            Ok(o) if !o.is_invalid() => at = o,
            _ => break,
        }
    }
    at
}

/// Whether `w` is a dialog: owned by another window, or of the standard
/// dialog class.
fn is_dialog(w: &Window) -> bool {
    w.owner.is_some() || w.class == "#32770"
}

pub(crate) fn info(id: isize) -> Window {
    unsafe {
        let h = hwnd(id);
        let mut buf = [0u16; 512];
        let n = GetWindowTextW(h, &mut buf);
        let title = String::from_utf16_lossy(&buf[..n.max(0) as usize]);
        let n = GetClassNameW(h, &mut buf);
        let class = String::from_utf16_lossy(&buf[..n.max(0) as usize]);
        let mut pid = 0;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let owner = GetWindow(h, GW_OWNER)
            .ok()
            .filter(|o| !o.is_invalid())
            .map(|o| o.0 as isize);
        let (exe, path) = exe_of(pid);
        Window {
            hwnd: id,
            title,
            exe,
            path,
            pid,
            owner,
            class,
        }
    }
}

unsafe extern "system" fn each(h: HWND, list: LPARAM) -> windows::core::BOOL {
    (*(list.0 as *mut Vec<isize>)).push(h.0 as isize);
    true.into()
}

/// The windows a person could see on the desktop, frontmost first,
/// Horadric's own left out but for the Hireling, which works in all of
/// them as the human does (see [`horadric_core::hireling_home`]).
pub fn list_windows() -> Vec<Window> {
    let mut all: Vec<isize> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut all as *mut _ as isize));
    }
    let home = serves_hireling();
    all.into_iter()
        .filter(|&id| unsafe {
            let h = hwnd(id);
            if !IsWindowVisible(h).as_bool() {
                return false;
            }
            let mut cloaked = 0u32;
            let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut _, 4);
            if cloaked != 0 {
                return false;
            }
            let r = window_rect(id);
            r.right > r.left && r.bottom > r.top
        })
        .filter_map(|id| {
            // Horadric's tiles and stage are tool windows, kept out of the
            // taskbar; any other program's are not what a person works in.
            let tool =
                unsafe { GetWindowLongW(hwnd(id), GWL_EXSTYLE) } as u32 & WS_EX_TOOLWINDOW.0 != 0;
            if tool && !home {
                return None;
            }
            let mut w = info(id);
            if is_horadric(&w.exe) {
                if !home {
                    return None;
                }
                w.title = horadric_core::hireling_home::title_for(&w.class, &w.title);
                return Some(w);
            }
            (!tool && !w.title.is_empty()).then_some(w)
        })
        .collect()
}

/// Finds the window `query` names, and the top level window the human
/// approves for it: its root owner, the program's main window.
fn find(query: Option<&Value>) -> Result<(Window, Window), String> {
    let query = match query {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => {
            return Err(
                "say which window: an id from takeover_windows, or part of its title".into(),
            )
        }
    };
    let list = list_windows();
    let target = pick_window(&list, &query).cloned().ok_or(format!(
        "no window matches {query:?}; takeover_windows lists them"
    ))?;
    // A program that will not say its file is refused by the caller, once
    // it knows the helper can not tell it either.
    let root_id = root_owner(hwnd(target.hwnd)).0 as isize;
    let mut root = if root_id == 0 || root_id == target.hwnd {
        target.clone()
    } else {
        info(root_id)
    };
    // The human approves a program: a window owned by another process is
    // approved as its own process, never under its owner's name.
    if root.pid != target.pid || root.exe == UNKNOWN_EXE {
        root = target.clone();
    }
    if root.title.is_empty() {
        root.title = target.title.clone();
    }
    Ok((target, root))
}

/// Refuses a window that is switched off: it has a modal dialog up, and
/// Windows may pass what reaches it on to that dialog. Nor is anything
/// behind such a dialog worked through UI Automation, where the human
/// could not click it either.
fn waits_on_dialog(w: &Window) -> Result<(), String> {
    unsafe {
        let h = hwnd(w.hwnd);
        if IsWindowEnabled(h).as_bool() {
            return Ok(());
        }
        let popup = GetLastActivePopup(h);
        let named = if popup.is_invalid() || popup == h {
            "a modal dialog".to_string()
        } else {
            let p = info(popup.0 as isize);
            format!("{:?} (id={})", p.title, p.hwnd)
        };
        Err(format!(
            "{:?} is waiting on {named}, so input would not reach it and nothing was sent; \
             read the dialog and aim at it by its id",
            w.title
        ))
    }
}

/// Brings `w` to the front so keys and clicks reach it. Anything else in
/// front, even a dialog of the same program, is refused: input would go
/// to a window the human did not see named, and a dialog there may be the
/// one that confirms a transfer.
fn bring_forward(w: &Window) -> Result<(), String> {
    waits_on_dialog(w)?;
    unsafe {
        let h = hwnd(w.hwnd);
        if IsIconic(h).as_bool() {
            let _ = ShowWindow(h, SW_RESTORE);
        }
        if GetForegroundWindow() != h {
            ask_front(h);
            thread::sleep(Duration::from_millis(80));
        }
        let front = GetForegroundWindow();
        if front == h {
            return Ok(());
        }
        let ours = root_owner(h);
        if !front.is_invalid() && root_owner(front) == ours {
            let f = info(front.0 as isize);
            return Err(format!(
                "{:?} (id={}) of the same program is in front of {:?}, so input would go there \
                 and nothing was sent; read it and aim at it by its id",
                f.title, f.hwnd, w.title
            ));
        }
        Err(format!(
            "Windows would not bring {:?} to the front, so keys and clicks would go elsewhere; \
             ask the user to click it once",
            w.title
        ))
    }
}

/// Asks Windows to put `h` in front.
unsafe fn ask_front(h: HWND) {
    // Windows lets a process bring a window forward when it sent the last
    // input, and a mouse move by nothing is input enough.
    send_when(touch::may_nudge(), &[mouse(0, 0, MOUSEEVENTF_MOVE)]);
    if !SetForegroundWindow(h).as_bool() {
        let front = GetWindowThreadProcessId(GetForegroundWindow(), None);
        let me = GetCurrentThreadId();
        let _ = AttachThreadInput(me, front, true);
        let _ = SetForegroundWindow(h);
        let _ = BringWindowToTop(h);
        let _ = AttachThreadInput(me, front, false);
    }
}

/// The window in front, and its process.
fn foreground() -> Option<(isize, u32)> {
    let h = unsafe { GetForegroundWindow() };
    if h.is_invalid() {
        return None;
    }
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    Some((h.0 as isize, pid))
}

/// The window in front before an action, to give the keyboard back to.
fn front_before() -> Option<Window> {
    foreground().map(|(id, _)| info(id))
}

/// How things were right before an action, for what its answer tells and
/// for giving the keyboard back.
struct Before {
    windows: Vec<Window>,
    /// The watcher's newest change.
    mark: u64,
    front: Option<Window>,
}

impl Before {
    fn now() -> Before {
        Before {
            windows: list_windows(),
            mark: watch::mark(),
            front: front_before(),
        }
    }

    /// Taken anew after a wait for the human's hand: what they opened
    /// meanwhile is not the action's doing, and the keyboard goes back to
    /// where they are now. `begun` says the action had already brought `w`
    /// forward, which then is no window of theirs to go back to.
    fn again(&mut self, w: &Window, begun: bool) {
        let front = self.front.take();
        *self = Before::now();
        if begun && self.front.as_ref().is_none_or(|f| f.pid == w.pid) {
            self.front = front;
        }
    }
}

/// How long the window given the keyboard back is given to come to the
/// front.
const FRONT_WAIT: Duration = Duration::from_millis(150);

/// Gives the keyboard back to `before` after an action on `w`, when
/// [`give_back`] says so, and what the answer adds about it.
fn hand_back(before: Option<&Window>, w: &Window) -> String {
    let Some(b) = before else {
        return String::new();
    };
    let h = hwnd(b.hwnd);
    let alive = unsafe { IsWindow(Some(h)).as_bool() && IsWindowVisible(h).as_bool() };
    if !give_back(Some((b.hwnd, b.pid, &b.class)), alive, w.pid, foreground()) {
        return String::new();
    }
    // Keys sent a moment ago may still be on their way to the program, and
    // would land in the human's window if it were in front first.
    thread::sleep(Duration::from_millis(50));
    unsafe { ask_front(h) };
    let begun = Instant::now();
    while foreground().map(|(id, _)| id) != Some(b.hwnd) && begun.elapsed() < FRONT_WAIT {
        thread::sleep(Duration::from_millis(10));
    }
    given_back_text(&b.title, foreground().map(|(id, _)| id) == Some(b.hwnd))
}

/// Gives the keyboard back after an action, at once so the program holds
/// it as briefly as can be, and again once the program has settled when
/// the action went through, since a dialog it opened may have taken the
/// front meanwhile.
///
/// Every session but the Hireling waits `settle` by the clock. The
/// Hireling waits for its watched program to go quiet, and hands back
/// again only when something changed: a quiet wait can end before a slow
/// dialog comes, which the plan takes for the Hireling's speed and the
/// watcher tells on the next call. `mark` is the watcher's newest change
/// before the action: one since then, even before the wait, means the
/// program moved and the keyboard is handed back again.
fn after_action(
    before: Option<&Window>,
    w: &Window,
    settle: Duration,
    ok: bool,
    mark: u64,
) -> String {
    let mut said = hand_back(before, w);
    mark_here("handed_back", None, "");
    if !ok {
        return said;
    }
    let by_quiet = serves_hireling() && watch::following(w.pid) && watch::stalled().is_none();
    let again = if by_quiet {
        let (quiet, took) = watch::wait_quiet(mark);
        mark_here("settled", Some(took.as_millis() as u64), quiet.note());
        if quiet == Quiet::Busy {
            said.push_str(&format!(
                " The program was still changing after {} ms, which was not waited out; \
                 takeover_changes tells what came after.",
                QUIET_MOST.as_millis()
            ));
        }
        quiet.hand_back_again()
    } else {
        thread::sleep(settle);
        mark_here("settled", Some(settle.as_millis() as u64), "ms");
        true
    };
    if again {
        let again = hand_back(before, w);
        mark_here("handed_back.again", None, "");
        if !again.is_empty() {
            said = again;
        }
    }
    said
}

fn mouse(dx: i32, dy: i32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn key_input(s: Stroke) -> INPUT {
    let (vk, scan, flags) = match s {
        Stroke::Vk { vk, up } => {
            let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16;
            let mut f = KEYBD_EVENT_FLAGS(0);
            if share::extended_key(vk) {
                f |= KEYEVENTF_EXTENDEDKEY;
            }
            if up {
                f |= KEYEVENTF_KEYUP;
            }
            (vk, scan, f)
        }
        Stroke::Unit { unit, up } => {
            let f = if up {
                KEYEVENTF_UNICODE | KEYEVENTF_KEYUP
            } else {
                KEYEVENTF_UNICODE
            };
            (0, unit, f)
        }
    };
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// Sends `inputs`, whether Windows took them all.
fn send(inputs: &[INPUT]) -> bool {
    inputs.is_empty() || send_when(touch::may_send(), inputs)
}

/// [`send`] for the rest of a stroke whose button is down, which only a
/// stop cuts.
fn send_on(inputs: &[INPUT]) -> bool {
    send_when(touch::may_go_on(), inputs)
}

fn send_when(may: bool, inputs: &[INPUT]) -> bool {
    may && put_in(inputs) == inputs.len()
}

/// Sends `inputs` past every stop. How many of them Windows took.
fn put_in(inputs: &[INPUT]) -> usize {
    unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) as usize }
}

/// Whether the window in front is still of the program with process id
/// `pid`, the rule a click's point is held to. Keys go to whatever is in
/// front, so this is asked right before each lot of them: a window that
/// took the front since (a notification, the human's own click) must get
/// none of the text and never the Enter. The error names what is in front.
fn front_is(pid: u32) -> Result<(), String> {
    let front = foreground();
    if !covered(front.is_some(), front.map_or(0, |(_, p)| p), pid) {
        return Ok(());
    }
    Err(match front {
        Some((id, _)) => {
            let f = info(id);
            format!("{:?} ({}) took the front", f.title, f.exe)
        }
        None => "no window is in front any more".to_string(),
    })
}

/// Whether window `w` is still the one that was found: a handle is used
/// again once its window is gone, and the human may have taken a minute
/// and a half to answer.
fn same_window(w: &Window) -> Result<(), String> {
    let h = hwnd(w.hwnd);
    let mut pid = 0;
    let alive = unsafe {
        GetWindowThreadProcessId(h, Some(&mut pid));
        IsWindow(Some(h)).as_bool()
    };
    if alive && pid == w.pid {
        return Ok(());
    }
    Err(format!(
        "{:?} is gone since it was asked about, so nothing was sent; takeover_windows lists what \
         is open now",
        w.title
    ))
}

/// Sends keys to the program with process id `pid`, as long as it is in
/// front.
fn send_strokes(pid: u32, strokes: &[Stroke]) -> Result<(), String> {
    let inputs: Vec<INPUT> = strokes.iter().map(|&s| key_input(s)).collect();
    for piece in inputs.chunks(40) {
        front_is(pid).map_err(|why| format!("{why}, so the keys were not sent"))?;
        if !send(piece) {
            return Err(BLOCKED.into());
        }
        thread::sleep(Duration::from_millis(15));
    }
    Ok(())
}

/// Types `text` into the program with process id `pid`, a piece at a time
/// so a program reading its queue keeps up, and only while that program
/// is in front, from the character `typed` on, which is moved along: an
/// action that waited for the human's hand types no part twice. The error
/// says how many characters went in before it stopped. `soft` as in
/// [`strokes_of`].
fn type_keys(pid: u32, text: &str, soft: bool, typed: &mut usize) -> Result<(), String> {
    let chars: Vec<char> = text.chars().collect();
    for piece in chars.get(*typed..).unwrap_or_default().chunks(TYPED_PIECE) {
        front_is(pid).map_err(|why| typed_short(*typed, chars.len(), &why))?;
        if esc_stops() {
            return Err(typed_short(*typed, chars.len(), ESC_STOPPED));
        }
        let keys: String = piece.iter().collect();
        let inputs: Vec<INPUT> = strokes_of(&keys, soft).into_iter().map(key_input).collect();
        if !send(&inputs) {
            return Err(typed_short(*typed, chars.len(), BLOCKED));
        }
        *typed += piece.len();
        thread::sleep(Duration::from_millis(15));
    }
    Ok(())
}

/// How far a typing came, so one that waited for the human's hand goes on
/// where it was.
#[derive(Default)]
struct Typing {
    /// The characters typed as keys.
    typed: usize,
    /// The whole text is in, and what the answer says of it: only Enter is
    /// left.
    said: Option<String>,
}

/// What the agent hears when Esc was down where the engine looks.
const ESC_STOPPED: &str = "the human held Esc";

/// Whether Esc is down this moment, as the keyboard says. Looked at by
/// the engine itself between the pieces of typing and before a final
/// Enter, the cheapest way to hear the human there: the overlay's own
/// stop only reaches a click still on its way. It can not tell the
/// human's key from one a program sent, which only ever stops typing.
fn esc_held() -> bool {
    const VK_ESCAPE: i32 = 0x1B;
    unsafe { GetAsyncKeyState(VK_ESCAPE) < 0 }
}

/// Whether a held Esc stops the action here. Not for the Hireling while the
/// hooks are in: they hear Esc twice, which is its stop, and one Esc is as
/// likely meant for the human's own program.
fn esc_stops() -> bool {
    esc_held() && !(serves_hireling() && touch::watched())
}

/// Whether the human holds a mouse button down right now.
fn mouse_held() -> bool {
    // VK_LBUTTON, VK_RBUTTON and VK_MBUTTON.
    [1, 2, 4]
        .iter()
        .any(|&vk| unsafe { GetAsyncKeyState(vk) } as u16 & 0x8000 != 0)
}

/// Waits a moment for the human to let go of the mouse. A click sent
/// while they drag would drop what they hold wherever the pointer is put.
/// The Hireling has waited for it already (`touch::wait_for_hand`).
fn mouse_let_go() -> bool {
    if serves_hireling() {
        return true;
    }
    let begun = Instant::now();
    while mouse_held() {
        if begun.elapsed() >= HELD_WAIT {
            return false;
        }
        thread::sleep(Duration::from_millis(50));
    }
    true
}

/// Where point `p` of a picture of the whole window `o` (as
/// takeover_screenshot takes it, no wider than [`FRAME_WIDTH`]) is in the
/// window's own pixels, none when it is off the picture.
fn picture_to_window(o: RECT, (x, y): (i32, i32)) -> Option<(i32, i32)> {
    let (width, height) = (o.right - o.left, o.bottom - o.top);
    if width <= 0 || height <= 0 {
        return None;
    }
    let (pw, ph) = share::scaled(width as u32, height as u32, Some(FRAME_WIDTH));
    if x >= pw as i32 || y >= ph as i32 {
        return None;
    }
    let along = |at: i32, whole: i32, shown: u32| {
        ((f64::from(at) * f64::from(whole) / f64::from(shown)).round() as i32).min(whole - 1)
    };
    Some((along(x, width, pw), along(y, height, ph)))
}

/// Glides the mouse through `drag`'s strokes in window `w`, whose points
/// are pixels of takeover_screenshot's picture of the whole window. Every
/// point must be on the window and on nothing of another program, as a
/// click's is. The pointer is put back after. `done` counts the strokes
/// drawn, so a drag that waited for the human's hand draws none twice.
fn drag_in(w: &Window, drag: &Drag, done: &mut usize) -> Result<String, String> {
    bring_forward(w)?;
    if !mouse_let_go() {
        return Err(
            "the user is holding a mouse button (dragging something), and a drag now would \
             drop it, so nothing was dragged; try again in a moment"
                .into(),
        );
    }
    let o = window_rect(w.hwnd);
    for p in drag.points() {
        let Some((x, y)) = picture_to_window(o, p) else {
            let (pw, ph) = share::scaled(
                (o.right - o.left).max(0) as u32,
                (o.bottom - o.top).max(0) as u32,
                Some(FRAME_WIDTH),
            );
            return Err(format!(
                "{},{} is outside the window, whose picture from takeover_screenshot is {pw} by \
                 {ph}, so nothing was dragged",
                p.0, p.1
            ));
        };
        unsafe {
            let under = WindowFromPoint(POINT {
                x: o.left + x,
                y: o.top + y,
            });
            let top = GetAncestor(under, GA_ROOT);
            let mut pid = 0;
            GetWindowThreadProcessId(top, Some(&mut pid));
            if covered(!under.is_invalid(), pid, w.pid) {
                let c = info(top.0 as isize);
                return Err(format!(
                    "{},{} is covered by {:?} ({}), so the drag would land on that; nothing \
                     was dragged",
                    p.0, p.1, c.title, c.exe
                ));
            }
        }
    }
    let on_screen = drag.map(|p| {
        let (x, y) = picture_to_window(o, p).unwrap_or(p);
        (o.left + x, o.top + y)
    });
    let desk = unsafe {
        [
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        ]
    };
    let mut was = POINT::default();
    let had = unsafe { GetCursorPos(&mut was) }.is_ok();
    let glided = glide_in(w, &on_screen, desk, done);
    thread::sleep(Duration::from_millis(60));
    if had {
        touch::put_back(was.x, was.y, desk);
    }
    glided?;
    let mut said = drag.done();
    if let Some(first) = said.get(..1) {
        said.replace_range(..1, &first.to_uppercase());
    }
    Ok(format!("{said} in the window."))
}

/// The strokes of [`drag_in`] from `done` on, in screen pixels, sent: a
/// stroke that stops midway lets go of its button and keys, so nothing
/// stays held down.
fn glide_in(w: &Window, drag: &Drag, desk: [i32; 4], done: &mut usize) -> Result<(), String> {
    let at = MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK | MOUSEEVENTF_MOVE;
    let (down, up) = match drag.button {
        "right" => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
        "middle" => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
        _ => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
    };
    let screen = |(x, y): (i32, i32)| absolute(x, y, desk);
    let keys = |up: bool| {
        drag.hold
            .iter()
            .map(move |&(vk, _)| key_input(Stroke::Vk { vk, up }))
    };
    let paths = drag.paths();
    let n = paths.len();
    for (i, path) in paths.iter().enumerate().skip(*done) {
        let (fx, fy) = screen(path[0]);
        let (lx, ly) = screen(path[path.len() - 1]);
        let mut lift = vec![mouse(lx, ly, at | up)];
        lift.extend(keys(true).collect::<Vec<_>>().into_iter().rev());
        // Sent past `send`'s stops: a stop must never leave the human's
        // button or Shift held down.
        let let_go = |lift: &[INPUT]| {
            put_in(lift);
        };
        let more = match i {
            0 => String::new(),
            _ => format!(" ({i} of {n} strokes were done)"),
        };
        let stopped =
            |why: &str| format!("{why}, so the drag stopped and the button was let go{more}");
        let not_begun = |why: &str| format!("{why}, so the button was not pressed{more}");
        front_is(w.pid).map_err(|why| not_begun(&why))?;
        let mut press: Vec<INPUT> = keys(false).collect();
        press.push(mouse(fx, fy, at));
        press.push(mouse(fx, fy, at | down));
        // The button is the last of it, so with any of it left out only the
        // keys that went in are let go. A button up here would be of a
        // button the human holds, and drop what they drag.
        let went = if touch::may_send() { put_in(&press) } else { 0 };
        if went < press.len() {
            let held: Vec<INPUT> = keys(true).take(went).collect();
            if !held.is_empty() {
                let_go(&held);
            }
            return Err(not_begun(BLOCKED));
        }
        thread::sleep(Duration::from_millis(drag::PRESS_MS));
        for (j, &p) in path[1..].iter().enumerate() {
            if esc_stops() {
                let_go(&lift);
                return Err(stopped(ESC_STOPPED));
            }
            // Something that took the front since would get the rest.
            if j % 25 == 24 {
                if let Err(why) = front_is(w.pid) {
                    let_go(&lift);
                    return Err(stopped(&why));
                }
            }
            let (x, y) = screen(p);
            if !send_on(&[mouse(x, y, at)]) {
                let_go(&lift);
                return Err(stopped(BLOCKED));
            }
            thread::sleep(Duration::from_millis(drag::MOVE_MS));
        }
        thread::sleep(Duration::from_millis(drag::DROP_MS));
        if !send_on(&lift) {
            let_go(&lift);
            return Err(stopped(BLOCKED));
        }
        *done = i + 1;
    }
    Ok(())
}

const BLOCKED: &str = "Windows blocked the input (the program may run as administrator, or \
                       the screen is locked)";

/// The strokes for a chord, its character looked up on the keyboard layout.
fn chord_input(chord: &Chord) -> Vec<Stroke> {
    match chord.key {
        Key::Vk(vk) => chord_strokes(&chord.mods, vk),
        Key::Char(c) => {
            let mut units = [0u16; 2];
            let units = c.encode_utf16(&mut units);
            let scan = if units.len() == 1 {
                unsafe { VkKeyScanW(units[0]) }
            } else {
                -1
            };
            if scan == -1 {
                return text_strokes(&c.to_string());
            }
            let vk = (scan as u16) & 0xFF;
            let shifts = (scan as u16 >> 8) & 0xFF;
            let mut mods = chord.mods.clone();
            for (bit, m) in [(1, VK_SHIFT), (2, VK_CONTROL), (4, VK_MENU)] {
                if shifts & bit != 0 && !mods.contains(&m) {
                    mods.push(m);
                }
            }
            chord_strokes(&mods, vk)
        }
    }
}

/// Runs a UI Automation pattern on its own thread, so one the program
/// holds (a button whose dialog is modal) does not hold this server.
/// Whether it finished in time.
fn on_the_side(
    el: &IUIAutomationElement,
    act: impl FnOnce(&IUIAutomationElement) -> windows::core::Result<()> + Send + 'static,
) -> Result<bool, String> {
    let el = Sent(el.clone());
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let r = act(el.get()).map_err(win_err);
        let _ = tx.send(r);
    });
    match rx.recv_timeout(PATTERN_WAIT) {
        Ok(r) => r.map(|()| true),
        Err(_) => Ok(false),
    }
}

/// Reads something through UI Automation on its own thread, as
/// [`on_the_side`] acts, so a program that holds the call does not hold
/// this server. None when it fails or takes too long.
fn read_on_the_side<T: Send + 'static>(
    el: &IUIAutomationElement,
    read: impl FnOnce(&IUIAutomationElement) -> windows::core::Result<T> + Send + 'static,
) -> Option<T> {
    let el = Sent(el.clone());
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let _ = tx.send(read(el.get()).ok());
    });
    rx.recv_timeout(PATTERN_WAIT).ok().flatten()
}

/// Runs a read of a whole window on its own thread and waits `limit` for
/// it, as [`read_on_the_side`] does for one element. `whose` names the
/// window in the error. A read given up on runs to its end unheard: UI
/// Automation has no way to call one off.
fn timed<T: Send + 'static>(
    limit: Duration,
    whose: &str,
    read: impl FnOnce() -> windows::core::Result<T> + Send + 'static,
) -> Result<T, String> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let _ = tx.send(read());
    });
    match rx.recv_timeout(limit) {
        Ok(r) => r.map_err(|e| format!("UI Automation could not read {whose:?}: {}", win_err(e))),
        Err(_) => Err(format!(
            "{whose:?} did not answer UI Automation in {} s: the program is busy or hung, or \
             the window has more controls than can be read in that time. takeover_screenshot \
             still shows it",
            limit.as_secs()
        )),
    }
}

/// Scrolls an element into view through UI Automation where it can be,
/// and where it is then.
fn scroll_into_view(el: &IUIAutomationElement) -> Option<RECT> {
    let scrolled = on_the_side(el, |el| unsafe {
        el.GetCurrentPatternAs::<IUIAutomationScrollItemPattern>(UIA_ScrollItemPatternId)?
            .ScrollIntoView()
    });
    if scrolled != Ok(true) {
        return None;
    }
    read_on_the_side(el, |el| unsafe { el.CurrentBoundingRectangle() }).filter(|r| has_place(*r))
}

/// What a field holds now, read live.
fn value_now(el: &IUIAutomationElement) -> Option<String> {
    read_on_the_side(el, |el| unsafe {
        let p = el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)?;
        Ok(p.CurrentValue()?.to_string())
    })
}

/// Whether a field has any of its text selected, None when it does not say.
fn selects(el: &IUIAutomationElement) -> Option<bool> {
    read_on_the_side(el, |el| unsafe {
        let p = el.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)?;
        let ranges = p.GetSelection()?;
        for i in 0..ranges.Length()? {
            if !ranges.GetElement(i)?.GetText(1)?.is_empty() {
                return Ok(true);
            }
        }
        Ok(false)
    })
}

/// The key that puts the caret where typing goes on in a field the human's
/// hand was in between: `left` when the keyboard had gone from it, `ends`
/// when it ends in what was typed so far, `selected` as [`selects`] says.
/// A field may select all it holds as it gets the keyboard, and the next
/// character would replace it.
fn caret_back(left: bool, ends: bool, selected: Option<bool>) -> Option<(&'static [u16], u16)> {
    const VK_END: u16 = 0x23;
    const VK_RIGHT: u16 = 0x27;
    match (left, ends, selected) {
        (_, true, _) => Some((&[VK_CONTROL], VK_END)),
        // To the end of what is selected, which is then kept.
        (_, _, Some(true)) => Some((&[], VK_RIGHT)),
        // It may be selected and does not say: End keeps it either way.
        (true, _, None) => Some((&[], VK_END)),
        _ => None,
    }
}

/// Another program can hold the clipboard open for a moment.
fn open_clipboard() -> bool {
    for _ in 0..10 {
        if unsafe { OpenClipboard(None) }.is_ok() {
            return true;
        }
        thread::sleep(Duration::from_millis(10));
    }
    false
}

/// The bytes the open clipboard holds in `format`, none when it holds
/// none. Never read past what Windows says the memory holds.
unsafe fn clip_bytes(format: u32) -> Option<Vec<u8>> {
    let mem = HGLOBAL(GetClipboardData(format).ok()?.0);
    let size = GlobalSize(mem);
    let ptr = GlobalLock(mem) as *const u8;
    if ptr.is_null() {
        return None;
    }
    let bytes = std::slice::from_raw_parts(ptr, size).to_vec();
    let _ = GlobalUnlock(mem);
    Some(bytes)
}

/// The open clipboard's text, if it holds any: up to the first NUL, or
/// all of it when the program that put it there set none.
unsafe fn open_clip_text() -> Option<String> {
    let bytes = clip_bytes(CF_UNICODETEXT)?;
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&b| u16::from_ne_bytes(b))
        .take_while(|u| *u != 0)
        .collect();
    Some(String::from_utf16_lossy(&units))
}

/// The clipboard's text, if it holds any.
fn clip_text() -> Option<String> {
    if unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT) }.is_err() || !open_clipboard() {
        return None;
    }
    let text = unsafe { open_clip_text() };
    unsafe {
        let _ = CloseClipboard();
    }
    text
}

/// What the human had on the clipboard before a copy, to put back.
#[derive(Debug, Default)]
struct Kept {
    text: Option<String>,
    /// Those of [`CLIP_MARKS`] it carried, each with its bytes.
    marks: Vec<(&'static str, Vec<u8>)>,
    /// For the Hireling, everything [`clip_keeps`] keeps, by format, in
    /// place of the two above.
    all: Vec<(u32, Vec<u8>)>,
}

/// Takes note of what the clipboard holds so a copy can put it back, or
/// says why a copy must not be made: it holds something that could not be
/// put back, or can not be looked at. For the Hireling a copy is made
/// whatever it holds, and all of it that can be is put back.
fn keep_clip() -> Result<Kept, String> {
    if !open_clipboard() {
        return Err(
            "another program holds the clipboard, so what is on it could not be kept and \
             nothing was copied; try again, or use takeover_snapshot or takeover_screenshot"
                .into(),
        );
    }
    let hireling = serves_hireling();
    let (formats, kept) = unsafe {
        let mut formats = Vec::new();
        let mut at = EnumClipboardFormats(0);
        while at != 0 {
            let mut buf = [0u16; 128];
            let n = GetClipboardFormatNameW(at, &mut buf).max(0) as usize;
            formats.push((at, String::from_utf16_lossy(&buf[..n])));
            at = EnumClipboardFormats(at);
        }
        let marks = CLIP_MARKS
            .iter()
            .filter_map(|mark| {
                let (id, _) = formats.iter().find(|(_, name)| name == mark)?;
                Some((*mark, clip_bytes(*id).unwrap_or_default()))
            })
            .collect();
        let kept = Kept {
            text: open_clip_text(),
            marks,
            all: formats
                .iter()
                .filter(|(id, name)| hireling && clip_keeps(*id, name))
                .filter_map(|(id, _)| Some((*id, clip_bytes(*id)?)))
                .collect(),
        };
        let _ = CloseClipboard();
        (formats, kept)
    };
    match clip_other(&formats).filter(|_| !hireling) {
        Some(what) => Err(format!(
            "the clipboard holds {what}, which takeover_text's select all and copy would \
             destroy since only plain text can be put back, so nothing was copied; read this \
             with takeover_snapshot or takeover_screenshot instead"
        )),
        None => Ok(kept),
    }
}

/// Puts `bytes` on the open clipboard as `format`.
unsafe fn set_clip_bytes(format: u32, bytes: &[u8]) {
    let Ok(mem) = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1)) else {
        return;
    };
    let ptr = GlobalLock(mem) as *mut u8;
    if ptr.is_null() {
        let _ = GlobalFree(Some(mem));
        return;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
    let _ = GlobalUnlock(mem);
    // The clipboard owns the memory once it takes it.
    if SetClipboardData(format, Some(HANDLE(mem.0))).is_err() {
        let _ = GlobalFree(Some(mem));
    }
}

/// Leaves the clipboard as `kept` found it: its text with the marks that
/// kept it out of the clipboard history, or empty. False when the
/// clipboard could not be opened, so it still holds what was copied.
fn put_back(kept: &Kept) -> bool {
    if !open_clipboard() {
        return false;
    }
    unsafe {
        let _ = EmptyClipboard();
        for (format, bytes) in &kept.all {
            set_clip_bytes(*format, bytes);
        }
        if !kept.all.is_empty() {
            let _ = CloseClipboard();
            return true;
        }
        for (name, bytes) in &kept.marks {
            let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
            let format = RegisterClipboardFormatW(PCWSTR(wide.as_ptr()));
            if format != 0 {
                set_clip_bytes(format, bytes);
            }
        }
        if let Some(text) = &kept.text {
            let wide: Vec<u8> = text
                .encode_utf16()
                .chain(std::iter::once(0))
                .flat_map(u16::to_ne_bytes)
                .collect();
            set_clip_bytes(CF_UNICODETEXT, &wide);
        }
        let _ = CloseClipboard();
    }
    true
}

/// Said when [`put_back`] could not.
const NOT_PUT_BACK: &str = " The clipboard could not be opened to put back what it held, so it \
now holds the program's text instead of the user's.";

/// The class of window `h`.
fn class_of(h: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(h, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

/// The text Windows keeps for window `h`, an edit field's contents, asked
/// with a time limit so a hung program does not hold this server.
fn window_text(h: HWND) -> Option<String> {
    let ask = |msg, wparam: usize, lparam: isize| {
        let mut out = 0usize;
        let ok = unsafe {
            SendMessageTimeoutW(
                h,
                msg,
                WPARAM(wparam),
                LPARAM(lparam),
                SMTO_ABORTIFHUNG,
                2000,
                Some(&mut out),
            )
        };
        (ok.0 != 0).then_some(out)
    };
    let len = ask(WM_GETTEXTLENGTH, 0, 0)?;
    let mut buf = vec![0u16; len + 1];
    let got = ask(WM_GETTEXT, buf.len(), buf.as_mut_ptr() as isize)?;
    Some(String::from_utf16_lossy(&buf[..got.min(len)]))
}

impl Takeover {
    /// The desktop as the helper serves it.
    pub fn for_helper() -> Takeover {
        Takeover {
            part: true,
            ..Takeover::default()
        }
    }

    fn com(&mut self) -> Result<&Com, String> {
        if self.com.is_none() {
            let com = unsafe {
                let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                let uia: IUIAutomation =
                    CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
                        .map_err(|e| format!("UI Automation is not available: {}", win_err(e)))?;
                let request = |scope| -> windows::core::Result<IUIAutomationCacheRequest> {
                    let r = uia.CreateCacheRequest()?;
                    for p in PROPERTIES {
                        r.AddProperty(p)?;
                    }
                    r.SetTreeScope(scope)?;
                    Ok(r)
                };
                let lean = || -> windows::core::Result<IUIAutomationCacheRequest> {
                    let r = request(TreeScope_Subtree)?;
                    let shown = uia.CreatePropertyCondition(
                        UIA_IsOffscreenPropertyId,
                        &VARIANT::from(false),
                    )?;
                    r.SetTreeFilter(
                        &uia.CreateAndCondition(&uia.ControlViewCondition()?, &shown)?,
                    )?;
                    Ok(r)
                };
                Com {
                    tree: request(TreeScope_Subtree).map_err(win_err)?,
                    lean: lean().map_err(win_err)?,
                    one: request(TreeScope_Element).map_err(win_err)?,
                    uia,
                }
            };
            self.com = Some(com);
        }
        Ok(self.com.as_ref().expect("set just above"))
    }

    /// Hands a call for an elevated window `w` to the helper, starting it
    /// when there is none. The outer error says the call can not go to the
    /// helper, and whether the call may still go ahead here, as far as
    /// Windows lets it.
    fn through_helper<A: FnMut(Value) -> Result<Value, String>>(
        &mut self,
        name: &str,
        args: &Value,
        app: &mut A,
        settle: Duration,
        w: &Window,
    ) -> Result<Result<Vec<Value>, String>, Unreached> {
        self.helper_for(w, app)?;
        let helper = self.helper.as_mut().expect("started just above");
        // A grant for a program does not cover the same program running as
        // administrator: the app keeps that one apart by this mark, and
        // the helper asks the human about it itself.
        let mut marked = |body: Value| app(as_administrator(body));
        let answer = helper.call(name, args, &mut marked, settle);
        answer.map_err(|why| {
            self.lose_helper(&why);
            Unreached::Stop(format!(
                "{why}. It may already have acted: look before you try again"
            ))
        })
    }

    /// Makes sure the helper runs, asking Windows for it when nothing
    /// holds that back, and waiting only so long for the human's answer.
    fn helper_for<A: FnMut(Value) -> Result<Value, String>>(
        &mut self,
        w: &Window,
        app: &mut A,
    ) -> Result<(), Unreached> {
        // A helper acts in one program, named by its file when Windows is
        // asked to start it. A window whose file Windows will not tell has
        // nothing to bind a helper to.
        if let Some(why) = unbindable(&w.path) {
            return Err(Unreached::Walled(why));
        }
        if self.helper.as_ref().is_some_and(|h| h.serves(&w.path)) {
            return Ok(());
        }
        if let Some(other) = self
            .starting
            .as_ref()
            .filter(|s| !same_program(&s.program, &w.path))
        {
            return Err(Unreached::Stop(asking_other_text(
                &other.program,
                &program_of(w),
            )));
        }
        let most = if self.starting.is_some() {
            ASK_AGAIN_WAIT
        } else {
            // The holds keep an agent from having Windows ask over and
            // over. The Hireling's call is the human's own command.
            let since_asked = match serves_hireling() {
                true => Duration::MAX,
                false => self.asked.map_or(Duration::MAX, |a| a.elapsed()),
            };
            let held = self.setback.as_ref().filter(|_| !serves_hireling());
            if let Some((setback, why, at)) = held {
                if let Some(left) = hold_left(*setback, at.elapsed(), since_asked) {
                    return Err(Unreached::Walled(held_text(*setback, why, left)));
                }
            }
            // The helper there is serves another program, and gives way:
            // dropping it ends it. Not so often that Windows asks the
            // human at every turn between two programs.
            if let Some(other) = self.helper.as_ref() {
                if let Some(left) = switch_left(since_asked) {
                    return Err(Unreached::Walled(switch_text(
                        other.program(),
                        &program_of(w),
                        left,
                    )));
                }
                self.helper = None;
            }
            // The human sees why Windows asks before it does; an app from
            // before this word ignores it.
            let _ = app(elevating_body(window_json(w)));
            thread::sleep(ANNOUNCE_PAUSE);
            self.asked = Some(Instant::now());
            self.starting = Some(Starting::begin(&w.path));
            ASK_WAIT
        };
        let starting = self.starting.as_ref().expect("set just above");
        let Some(started) = starting.wait(most) else {
            return Err(Unreached::Stop(still_asking_text(
                &program_of(w),
                starting.asked.elapsed(),
            )));
        };
        self.starting = None;
        if self.started(started) {
            return Ok(());
        }
        let (setback, why, at) = self.setback.clone().expect("set by a start that failed");
        let since_asked = self.asked.map_or(Duration::MAX, |a| a.elapsed());
        if serves_hireling() {
            return Err(Unreached::Walled(not_started_text(setback, &why)));
        }
        let left = hold_left(setback, at.elapsed(), since_asked).unwrap_or_default();
        Err(Unreached::Walled(held_text(setback, &why, left)))
    }

    /// Keeps how a start of the helper ended: the helper, or the setback
    /// timed from when the start thread saw it end, not from when a call
    /// came by to look. Says whether the helper runs.
    fn started(&mut self, (started, at): (Result<Helper, HelperStart>, Instant)) -> bool {
        let (setback, why) = match started {
            Ok(h) => {
                self.helper = Some(h);
                self.setback = None;
                return true;
            }
            Err(HelperStart::Declined(why)) => (Setback::Declined, why),
            Err(HelperStart::Failed(why)) => (Setback::Failed, why),
        };
        self.setback = Some((setback, why, at));
        false
    }

    /// Picks up a start that ended since the call that asked gave up
    /// waiting, without waiting for one still going.
    fn collect_start(&mut self) {
        if let Some(ended) = self.starting.as_ref().and_then(|s| s.wait(Duration::ZERO)) {
            self.starting = None;
            self.started(ended);
        }
    }

    /// Forgets a helper that is gone, so the next call may start another
    /// once the hold is over.
    fn lose_helper(&mut self, why: &str) {
        self.helper = None;
        self.setback = Some((Setback::Lost, why.to_string(), Instant::now()));
    }

    /// Calls the helper for a look of a wait, which it answers from its
    /// own ring within [`PEEK_LIMIT`]. All it may ask `app` is whether a
    /// program it watches may still be looked at. An error that is not
    /// the helper's answer loses it.
    fn ask_helper<A: FnMut(Value) -> Result<Value, String>>(
        &mut self,
        name: &str,
        args: &Value,
        app: &mut A,
    ) -> Result<Vec<Value>, String> {
        let helper = self.helper.as_mut().ok_or("the helper is not running")?;
        let mut marked = |body: Value| app(as_administrator(body));
        match helper.call_within(name, args, &mut marked, Duration::ZERO, PEEK_LIMIT) {
            Ok(answer) => answer,
            Err(why) => {
                self.lose_helper(&why);
                Err(why)
            }
        }
    }

    /// Does `act` in `w` once the human's hand is off the mouse and the
    /// keys, and again when it failed with their hand back on them, after
    /// waiting for the hand once more: the action is not given up for a touch (decided
    /// 2026-12-21). `act` reads its target anew each time, since the human
    /// may have moved it, and goes on where it was rather than do a part
    /// twice. Their stop ends it, and so does takeover turned off
    /// meanwhile, which the app is asked about. For any other session it is
    /// done once and at once.
    fn hands_free<A, T>(
        &mut self,
        app: &mut A,
        w: &Window,
        root: &Window,
        before: &mut Before,
        mut act: impl FnMut(&mut Takeover) -> Result<T, String>,
    ) -> Result<T, String>
    where
        A: FnMut(Value) -> Result<Value, String>,
    {
        let mut begun = false;
        loop {
            if touch::wait_for_hand(true, |_| still_waits(app, root))? {
                still_waits(app, root)?;
                before.again(w, begun);
            }
            same_window(w)?;
            let done = act(self);
            begun = true;
            if done.is_ok() || !touch::touched() {
                return done;
            }
        }
    }

    /// Answers a tool, asking `app` for the human's leave first. The tool
    /// is known by the verb after its prefix, so the engine serves whichever
    /// family of names called it (`takeover_click`, the older
    /// `desktop_click`) and whoever lists it decides which names exist.
    pub fn tool<A: FnMut(Value) -> Result<Value, String>>(
        &mut self,
        name: &str,
        args: &Value,
        app: &mut A,
        settle: Duration,
    ) -> Result<Vec<Value>, String> {
        let verb = name.split_once('_').map_or(name, |(_, verb)| verb);
        let flag = |k: &str| args.get(k) == Some(&json!(true));
        let s = |k: &str| args.get(k).and_then(Value::as_str);
        self.count_call();
        if let Some(c) = self.snap.covered.as_mut() {
            c.another_call(ride::acts(name));
        }
        if verb == "windows" {
            let known = |w: &Window| self.granted.contains_key(&w.pid);
            let list = list_windows();
            return Ok(vec![text(windows_text(&list, reach_of, known))]);
        }
        if verb == "do" {
            let family = name.split_once('_').map_or("takeover", |(f, _)| f);
            return self.run_script(family, args, app, settle);
        }
        // The helper is never asked to start anything: what it starts
        // would run as administrator.
        if verb == "open" && !self.part {
            let reason = short(s("reason").unwrap_or_default(), 300);
            return self.open(args, &reason, app);
        }
        if name == PEEK && self.part {
            return Ok(vec![self.peek(args, app)]);
        }
        // Without a window these read what is watched already, every
        // program in it approved earlier. Whether each still is, the app
        // is asked again before its changes are told (`regrant`).
        let unnamed = args.get("window").is_none_or(Value::is_null);
        if unnamed {
            // A helper that connected after its call gave up waiting is
            // picked up here too, and a no is timed from when it came.
            self.collect_start();
        }
        match verb {
            "changes" if unnamed => return Ok(vec![text(self.changes(args, None, app))]),
            "wait" if unnamed => return Ok(vec![text(self.wait(args, None, app)?)]),
            _ => {}
        }
        let (w, root) = find(args.get("window"))?;
        let (mut walled, by_helper) = out_of_reach(&w, self.part).unzip();
        if let Some(no) = touch::refuse_walled(walled.as_deref()) {
            return Err(no);
        }
        if let (Some(why), Some(true)) = (&walled, by_helper) {
            match self.through_helper(name, args, app, settle, &w) {
                Ok(answer) => {
                    // The helper asked the app itself, and only answers
                    // well what was allowed.
                    if answer.is_ok() {
                        self.let_in(&w, false);
                    }
                    return answer;
                }
                Err(Unreached::Stop(no)) => return Err(no),
                Err(Unreached::Walled(no)) => walled = Some(format!("{why}, and {no}")),
            }
        }
        // Windows drops input sent to an elevated window without a word,
        // so nothing that types, clicks or copies is sent there at all.
        if let (Some(why), "click" | "type" | "press" | "drag" | "text") = (&walled, verb) {
            return Err(why.clone());
        }
        if w.exe == UNKNOWN_EXE {
            let mut no = format!(
                "can not tell which program {:?} is, so it can not be approved",
                w.title
            );
            if let Some(why) = &walled {
                no.push_str(&format!(" ({why})"));
            }
            return Err(no);
        }
        // The agent's words for the human, kept to one line.
        let reason = short(s("reason").unwrap_or_default(), 300);
        match verb {
            "snapshot" => {
                let what = format!("read the controls of {:?}", w.title);
                let answer = allow(app, &root, "see", &what, false, None, &reason);
                self.heard(&w, false, answer)?;
                watch::follow(&root);
                let result = self.snapshot(&w).map(|mut tree| {
                    if let Some(why) = walled {
                        tree.push_str(&format!("\n(Note: {why}.)"));
                    }
                    (vec![text(tree)], "Read the window's controls.".to_string())
                });
                report(app, &root, &what, result)
            }
            "screenshot" => {
                let what = format!("take a picture of {:?}", w.title);
                let answer = allow(app, &root, "see", &what, false, None, &reason);
                self.heard(&w, false, answer)?;
                watch::follow(&root);
                let crop = match s("ref").map(|r| self.by_ref(&w, r)).transpose() {
                    Ok(crop) => crop,
                    Err(why) => return report(app, &root, &what, Err(why)),
                };
                let result =
                    self.picture(&w, crop.as_ref().map(|a| a.rect))
                        .map(|(png, copied)| {
                            let mut content = vec![json!({
                                "type": "image",
                                "data": horadric_core::release::base64_encode(&png),
                                "mimeType": "image/png",
                            })];
                            if copied {
                                content.push(text(
                                    "Windows would not draw this window for the agent, so this is \
                                 copied off the screen, where the window was in front with \
                                 nothing of another program found over it.",
                                ));
                            }
                            let outcome = if copied {
                                "Took a picture, copied off the screen."
                            } else {
                                "Took a picture."
                            };
                            (content, outcome.to_string())
                        });
                report(app, &root, &what, result)
            }
            "click" => {
                let button = s("button").unwrap_or("left");
                if !matches!(button, "left" | "right" | "middle") {
                    return Err("button is left, right or middle".into());
                }
                let double = flag("double");
                // A number on what only the window's picture showed.
                if let Some(at) = point::at_of(args) {
                    let how = (button, double);
                    let risky = flag("risky");
                    return self.click_bare(app, &w, &root, at, how, risky, &reason, settle);
                }
                let first = format!("click {} in {:?}", wanted(args), w.title);
                let asked = self.ask_first(app, &w, &root, true, first, &reason)?;
                let read = self.aim(&w, args, false).map(|aim| (aim, self.said(&w)));
                let (aim, said) = looked(app, &root, asked, read)?;
                let how = match (button, double) {
                    ("left", false) => "click".to_string(),
                    ("left", true) => "double click".to_string(),
                    (b, false) => format!("{b} click"),
                    (b, true) => format!("{b} double click"),
                };
                let what = format!("{how} {}", aim.what());
                let risky = flag("risky")
                    || session_risk(Doing::Click, &aim.scene(&w, &said, self.part)).is_some();
                let act = act_of(Kind::Click, &w, &said, aim.control, &aim.name, "");
                let point = aim_point(&w, &aim);
                // Picked before the human is asked, so the app is told
                // whether the pointer will be taken.
                let pick = match button == "left" && !double {
                    true => self.click_pattern(&w, &aim)?,
                    false => Pick::Real,
                };
                if let Pick::Took(said) = pick {
                    return Ok(vec![text(said)]);
                }
                let quiet = matches!(pick, Pick::Quiet(..));
                let answer = allow_act(app, &root, &what, risky, &act, point, &reason, quiet);
                self.heard(&w, true, answer)?;
                watch::follow(&root);
                let mut before = Before::now();
                self.snap.acting_on(&w, aim.control);
                mark_here("input.start", None, "click");
                let acted = match pick {
                    Pick::Took(said) => Ok(Some(said)),
                    Pick::Quiet(way, id) => {
                        same_window(&w).and_then(|()| self.click_quietly(&w, &aim, way, id))
                    }
                    Pick::RealAfter | Pick::Real => {
                        if matches!(pick, Pick::RealAfter) {
                            // Used up only now that the click is sent: one
                            // the app refused leaves the next send real too.
                            self.snap.patterned = None;
                            mark_here("click.way", None, "real after pattern");
                        }
                        self.hands_free(app, &w, &root, &mut before, |me| {
                            me.click(&w, &aim, button, double)
                        })
                        .map(Some)
                    }
                };
                // A reflex's pattern that did nothing where a real click
                // can do no harm: the app let a click through that takes
                // no pointer, so the real one is asked about on its own.
                let acted = match acted {
                    Ok(Some(said)) => Ok(said),
                    Err(no) => Err(no),
                    Ok(None) => {
                        mark_here("click.way", None, "real after pattern");
                        let again =
                            allow_act(app, &root, &what, risky, &act, point, &reason, false);
                        self.heard(&w, true, again).and_then(|()| {
                            self.hands_free(app, &w, &root, &mut before, |me| {
                                me.click(&w, &aim, button, double)
                            })
                        })
                    }
                };
                mark_here("input.sent", None, "click");
                let back = after_action(
                    before.front.as_ref(),
                    &w,
                    settle,
                    acted.is_ok(),
                    before.mark,
                );
                let result = acted.map(|mut said| {
                    said.push_str(&came_of(&before.windows, &w, before.mark));
                    said.push_str(&back);
                    (vec![text(said.clone())], said)
                });
                report(app, &root, &what, result)
            }
            "type" => {
                let typed = s("text").ok_or("say what to type: text")?;
                let submit = flag("submit");
                let first = format!("type into {} in {:?}", wanted(args), w.title);
                let asked = self.ask_first(app, &w, &root, true, first, &reason)?;
                let read = self.aim(&w, args, true).map(|aim| (aim, self.said(&w)));
                let (aim, said) = looked(app, &root, asked, read)?;
                // Before the human is asked about a text that will not be
                // typed anyway.
                // For the Hireling a line break in a field is typed as
                // Shift+Enter, and a long text is no matter: the helper,
                // whose question shows all of it, asks about it in parts.
                let hireling = serves_hireling();
                let no = typed_refusal(typed, !aim.writable, aim.control)
                    .or_else(|| horadric_core::takeover_programs::typed_too_long(typed))
                    .filter(|_| !hireling);
                if let Some(no) = no {
                    return Err(no);
                }
                let mut what = format!("type {:?} into {}", short(typed, 60), aim.what());
                if submit {
                    what.push_str(" and press Enter");
                }
                let doing = Doing::Type {
                    // A dialog's default button takes Shift+Enter for Enter.
                    submit: submit || (hireling && !aim.writable && typed.contains('\n')),
                    text: typed,
                };
                let risky = flag("risky")
                    || session_risk(doing, &aim.scene(&w, &said, self.part)).is_some();
                // The whole text goes with the question, which shows all of
                // it: `what` is the short line for the plate and the log.
                let mut act = act_of(Kind::Type, &w, &said, aim.control, &aim.name, "");
                act.typed = typed.to_string();
                let point = aim_point(&w, &aim);
                let answer = allow_act(app, &root, &what, risky, &act, point, &reason, false);
                self.heard(&w, true, answer)?;
                watch::follow(&root);
                let mut before = Before::now();
                self.snap.acting_on(&w, aim.control);
                mark_here("input.start", Some(typed.len() as u64), "type");
                let mut done = Typing::default();
                let acted = self.hands_free(app, &w, &root, &mut before, |me| {
                    me.type_in(&w, &aim, typed, submit, &mut done)
                });
                mark_here("input.sent", None, "type");
                let back = after_action(
                    before.front.as_ref(),
                    &w,
                    settle,
                    acted.is_ok(),
                    before.mark,
                );
                let result = acted.map(|mut said| {
                    said.push_str(&came_of(&before.windows, &w, before.mark));
                    said.push_str(&back);
                    (vec![text(said.clone())], said)
                });
                report(app, &root, &what, result)
            }
            "press" => {
                let key = s("key").ok_or("say which key")?;
                let chord = parse_key(key)?;
                // In the elevated helper the Windows key is asked about.
                let shell = press_refusal(&chord);
                if let Some(why) = shell.clone().filter(|_| !serves_hireling()) {
                    return Err(why);
                }
                let what = format!("press {key} in {:?}", w.title);
                let asked = self.ask_first(app, &w, &root, true, what.clone(), &reason)?;
                let focus = self.focused(&w);
                let said = self.said(&w);
                looked(app, &root, asked, Ok(()))?;
                let scene = Scene {
                    title: &w.title,
                    dialog: is_dialog(&w),
                    elevated: self.part,
                    said: &said,
                    target: Target {
                        control: focus.control,
                        name: &focus.name,
                        automation_id: &focus.automation_id,
                    },
                };
                let doing = Doing::Press { chord: &chord, key };
                let risky = flag("risky")
                    || session_risk(doing, &scene).is_some()
                    || (self.part && shell.is_some());
                // With where the keyboard is: Enter on a button does what
                // the button says, and Delete in a field only edits.
                let act = act_of(Kind::Press, &w, &said, focus.control, &focus.name, key);
                let point = focus.at.or_else(|| window_point(&w));
                let answer = allow_act(app, &root, &what, risky, &act, point, &reason, false);
                self.heard(&w, true, answer)?;
                watch::follow(&root);
                let mut before = Before::now();
                self.snap.acting_on(&w, focus.control);
                // The human may have taken a minute and a half to answer.
                mark_here("input.start", None, "press");
                let pressed = self.hands_free(app, &w, &root, &mut before, |_| {
                    bring_forward(&w)?;
                    send_strokes(w.pid, &chord_input(&chord))
                });
                mark_here("input.sent", None, "press");
                let back = after_action(
                    before.front.as_ref(),
                    &w,
                    settle,
                    pressed.is_ok(),
                    before.mark,
                );
                let result = pressed.map(|()| {
                    let mut said = format!("Pressed {key} in {:?}.", w.title);
                    said.push_str(&came_of(&before.windows, &w, before.mark));
                    said.push_str(&back);
                    (vec![text(said.clone())], said)
                });
                report(app, &root, &what, result)
            }
            "drag" => {
                let drag = Drag::parse(args)?;
                let what = format!("{} in {:?}", drag.what(), w.title);
                let asked = self.ask_first(app, &w, &root, true, what.clone(), &reason)?;
                let said = self.said(&w);
                looked(app, &root, asked, Ok(()))?;
                // A drag aims at points, not at an element, and a short
                // stroke is a click. So what stands where each stroke
                // starts and ends is asked of the program and judged as
                // a click on it would be.
                let o = window_rect(w.hwnd);
                let on_screen = |p| picture_to_window(o, p).map(|(x, y)| (o.left + x, o.top + y));
                let first = drag.points().next().and_then(on_screen);
                let places: Vec<(i32, i32)> = point::stroke_ends(&drag.strokes)
                    .into_iter()
                    .filter_map(on_screen)
                    .collect();
                let begun = Instant::now();
                let ends: Vec<((i32, i32), point::Under)> = places
                    .into_iter()
                    .map(|at| match begun.elapsed() < point::ENDS_BUDGET {
                        true => (at, self.under_point(&w, at)),
                        // Out of time: told as a bare point, not left out.
                        false => (at, point::under(None, None)),
                    })
                    .collect();
                let unders: Vec<&point::Under> = ends.iter().map(|(_, u)| u).collect();
                let elevated = self.part;
                let scene = |u: &point::Under| {
                    let scene = Scene {
                        title: &w.title,
                        dialog: is_dialog(&w),
                        elevated,
                        said: &said,
                        target: Target {
                            control: &u.control,
                            name: &u.name,
                            automation_id: "",
                        },
                    };
                    session_risk(Doing::Click, &scene).is_some()
                };
                let told = point::telling(&unders, scene).cloned().unwrap_or_default();
                let risky = flag("risky") || scene(&told) || unders.iter().any(|u| scene(u));
                let act = act_of(Kind::Click, &w, &said, &told.control, &told.name, "");
                let answer = allow_act(app, &root, &what, risky, &act, first, &reason, false);
                self.heard(&w, true, answer)?;
                watch::follow(&root);
                let mut before = Before::now();
                self.snap.acting(&w);
                mark_here("input.start", None, "drag");
                let mut done = 0;
                let acted = self.hands_free(app, &w, &root, &mut before, |me| {
                    // Once strokes are drawn, what stands there has changed
                    // by them.
                    if done == 0 {
                        ends.iter()
                            .try_for_each(|(at, was)| me.still_under(&w, *at, was))?;
                    }
                    drag_in(&w, &drag, &mut done)
                });
                mark_here("input.sent", None, "drag");
                let back = after_action(
                    before.front.as_ref(),
                    &w,
                    settle,
                    acted.is_ok(),
                    before.mark,
                );
                let result = acted.map(|mut said| {
                    said.push_str(&came_of(&before.windows, &w, before.mark));
                    said.push_str(&back);
                    (vec![text(said.clone())], said)
                });
                report(app, &root, &what, result)
            }
            "text" => {
                // Asked in the agent's words, since the element is found
                // only once the human lets the session look.
                let what = format!("read the text of {} in {:?}", wanted(args), w.title);
                let answer = allow(app, &root, "see", &what, false, None, &reason);
                self.heard(&w, false, answer)?;
                watch::follow(&root);
                let named = args.get("ref").is_some() || args.get("name").is_some();
                let aim = match named.then(|| self.aim(&w, args, false)).transpose() {
                    Ok(aim) => aim,
                    Err(why) => return report(app, &root, &what, Err(why)),
                };
                let thing = aim
                    .as_ref()
                    .map_or_else(|| format!("{:?}", w.title), Aim::what);
                let read = self
                    .text_pattern(&w, aim.as_ref())
                    .map(|t| (t, "through UI Automation"))
                    .or_else(|| self.value_text(&w, aim.as_ref()));
                if let Some((t, how)) = read {
                    let said = text_answer(&t, how);
                    return report(
                        app,
                        &root,
                        &what,
                        Ok((vec![text(said)], "Read its text.".into())),
                    );
                }
                // Before the human is asked about a copy that will not be
                // made: one that would cost them what they had copied.
                let kept = match keep_clip() {
                    Ok(kept) => kept,
                    Err(why) => return report(app, &root, &what, Err(why)),
                };
                // Copying takes keys and the clipboard, so it is operating.
                // An element that will not take the keyboard otherwise is
                // clicked into, but only one that holds text: the click is
                // named in the question and judged as takeover_click's is,
                // and anything with an action of its own is never clicked
                // to be read.
                let clicks = aim
                    .as_ref()
                    .is_some_and(|a| click_to_read(a.control, a.invoke, a.toggle));
                let mut what = format!("select all and copy in {thing}, to read its text");
                if clicks {
                    what.push_str(", clicking into it if it does not take the keyboard");
                }
                let said = self.said(&w);
                let elevated = self.part;
                let by_click = aim
                    .as_ref()
                    .filter(|_| clicks)
                    .and_then(|a| session_risk(Doing::Click, &a.scene(&w, &said, elevated)));
                let risky = flag("risky") || by_click.is_some();
                let point = aim
                    .as_ref()
                    .map_or_else(|| window_point(&w), |a| aim_point(&w, a));
                let answer = allow(app, &root, "operate", &what, risky, point, &reason);
                self.heard(&w, true, answer)?;
                let mut before = Before::now();
                let mut kept = Some(kept);
                let copied = self.hands_free(app, &w, &root, &mut before, |me| {
                    // Kept anew for the Hireling: the human may have copied
                    // something while it waited.
                    let kept = match kept.take().filter(|_| !serves_hireling()) {
                        Some(kept) => kept,
                        None => keep_clip()?,
                    };
                    me.copy_text(&w, aim.as_ref(), clicks, &kept)
                });
                let back = after_action(before.front.as_ref(), &w, Duration::ZERO, false, 0);
                let result = copied.map(|(t, put_back)| {
                    let mut said = text_answer(&t, "by selecting all and copying it");
                    if !put_back {
                        said.push_str(NOT_PUT_BACK);
                    }
                    said.push_str(&back);
                    (vec![text(said)], "Copied its text.".to_string())
                });
                report(app, &root, &what, result)
            }
            "point" => self.point(app, &w, &root, args, &reason),
            "numbers" => self.numbers(app, &w, &root, &reason),
            "changes" | "wait" => {
                let what = if verb == "wait" {
                    format!("wait for a change in {:?}", w.title)
                } else {
                    format!("read what changed in {:?}", w.title)
                };
                let answer = allow(app, &root, "see", &what, false, None, &reason);
                if answer.is_err() {
                    // A no to a program watched since earlier ends that.
                    self.revoke(w.pid);
                }
                self.heard(&w, false, answer)?;
                self.still.insert(w.pid, Instant::now());
                watch::follow(&root);
                let answer = if verb == "wait" {
                    self.wait(args, Some(&w), app)
                } else {
                    Ok(self.changes(args, Some(&w), app))
                };
                let result = answer.map(|mut said| {
                    if let Some(why) = walled {
                        said.push_str(&format!("\n(Note: {why}. {UNWATCHED})"));
                    }
                    let outcome = if verb == "wait" {
                        "Waited for a change."
                    } else {
                        "Read what changed."
                    };
                    (vec![text(said)], outcome.to_string())
                });
                report(app, &root, &what, result)
            }
            _ => Err(format!("there is no tool {name}")),
        }
    }

    /// Takes program `pid` for no longer allowed: unhooks it, drops what
    /// was kept of its changes and forgets the session's place in them.
    fn revoke(&mut self, pid: u32) {
        watch::unfollow(pid);
        self.still.remove(&pid);
        self.seen.remove(&Some(pid));
        self.granted.remove(&pid);
    }

    /// Asks the app again whether this session may still look at each
    /// watched program, or at `pid`'s alone, before changes are told that
    /// no window was named for: a program is watched from its first
    /// approval on, and the human may have taken it off the list of
    /// allowed programs since, which counts at once. It is the question a
    /// named call asks, which the app answers from its standing grant
    /// without a dialog while that holds. A yes holds for
    /// [`GRANT_HOLDS`]. A no, or no answer, ends the watching and drops
    /// what was kept. Says what the agent is told of the programs
    /// dropped, nothing when all may still be looked at.
    fn regrant<A: FnMut(Value) -> Result<Value, String>>(
        &mut self,
        pid: Option<u32>,
        app: &mut A,
    ) -> String {
        let followed = watch::followed();
        // A program that ended is not asked about, nor kept.
        self.still
            .retain(|p, _| followed.iter().any(|w| w.pid == *p));
        let mut said = String::new();
        for w in to_ask_again(followed, &self.still, pid, Instant::now()) {
            let what = format!("keep reading what changes in {}", w.exe);
            match recheck(app, &w, &what) {
                Ok(()) => {
                    self.still.insert(w.pid, Instant::now());
                }
                Err(why) => {
                    self.revoke(w.pid);
                    said.push_str(&format!(
                        "\n({} is no longer watched, and what was kept of its changes is \
                         dropped: {why}. Name its window to ask for it again.)",
                        w.exe
                    ));
                }
            }
        }
        said
    }

    /// What changed since the last call, in `w`'s program or in every
    /// program watched, the helper's too.
    fn changes<A: FnMut(Value) -> Result<Value, String>>(
        &mut self,
        args: &Value,
        w: Option<&Window>,
        app: &mut A,
    ) -> String {
        let pid = w.map(|w| w.pid);
        // A named window was asked for just now. The rest is asked again.
        let revoked = match pid {
            Some(_) => String::new(),
            None => self.regrant(None, app),
        };
        let unwatched = w.filter(|w| !watch::following(w.pid));
        let mut out = if pid.is_none() && !watch::any_followed() {
            NOTHING_WATCHED.to_string()
        } else if let Some(w) = unwatched {
            // Not "nothing changed": nothing is known.
            not_watched(&w.exe, watch::trouble(w.pid))
        } else {
            watch::flush();
            let asked = args
                .get("since")
                .and_then(Value::as_u64)
                .filter(|_| !self.part);
            let kept = self.seen.get(&pid).copied().unwrap_or(0);
            let (since, restarted) = watch::cursor_from(asked, kept, watch::newest());
            let (list, lost, newest) = watch::since(since, pid);
            self.seen.insert(pid, newest);
            let scope = match w {
                Some(w) => format!(" in {:?}", w.title),
                None => " in the watched programs".to_string(),
            };
            let stalled = watch::stalled();
            let told = if self.part {
                changes_part(&list, lost, &scope, stalled)
            } else {
                changes_text(&list, since, newest, lost, &scope, stalled)
            };
            format!("{}{told}", restarted.unwrap_or_default())
        };
        out.push_str(&revoked);
        if pid.is_none() {
            for (exe, why) in watch::troubles() {
                out.push_str(&format!("\n({})", not_watched(&exe, Some(why))));
            }
            if let Some(helper) = self.helper.as_mut() {
                // The agent's `since` counts in this ring; the helper keeps
                // its own place in its own.
                let mut theirs_args = args.clone();
                if let Some(o) = theirs_args.as_object_mut() {
                    o.remove("since");
                }
                let mut marked = |body: Value| app(as_administrator(body));
                let theirs = helper.call(
                    "takeover_changes",
                    &theirs_args,
                    &mut marked,
                    Duration::ZERO,
                );
                match theirs {
                    Ok(Ok(content)) => {
                        let said = content
                            .first()
                            .and_then(|c| c["text"].as_str())
                            .unwrap_or_default()
                            .to_string();
                        out.push_str(&format!(
                            "\nIn programs that run as administrator, counted apart: {said}"
                        ));
                    }
                    Ok(Err(why)) => out.push_str(&format!(
                        "\nWhat changed in programs that run as administrator could not be \
                         read: {why}."
                    )),
                    Err(why) => {
                        self.lose_helper(&why);
                        out.push_str(&format!(
                            "\nWhat changed in programs that run as administrator could not be \
                             read: {why}. The helper is started again on the next call to one."
                        ));
                    }
                }
            }
        }
        out
    }

    /// The helper's side of an unnamed wait, see [`PEEK`]: without `after`
    /// it marks where the wait begins, with it it says what changed since
    /// and whether the text or quiet waited for holds here. With `commit`,
    /// at the wait's end, the changes count as told, as `takeover_changes`
    /// counts them, those from before the wait that were not told yet
    /// among them. The app is asked whether each program may still be
    /// looked at where the wait begins and where it ends, not on every
    /// look between.
    fn peek<A: FnMut(Value) -> Result<Value, String>>(
        &mut self,
        args: &Value,
        app: &mut A,
    ) -> Value {
        let Some(after) = args["after"].as_u64() else {
            let note = self.regrant(None, app);
            watch::flush();
            return json!({
                "newest": watch::newest(),
                "started_ms": watch::now_ms(),
                "note": note,
            });
        };
        let started = args["started_ms"].as_u64().unwrap_or(0);
        let (seen, said, revoked) = if args["commit"] == true {
            let revoked = self.regrant(None, app);
            watch::flush();
            let from = self.seen.get(&None).copied().unwrap_or(0).min(after);
            let (all, lost, newest) = watch::since(from, None);
            self.seen.insert(None, newest);
            let (before, during) = watch::split_at(all, after);
            let mut said = watch::meanwhile_text(&before, &during, lost, watch::stalled(), true);
            said.push_str(&revoked);
            (during, said, !revoked.is_empty())
        } else {
            watch::flush();
            (watch::peek(after, None).0, String::new(), false)
        };
        let (now, stalled) = (watch::now_ms(), watch::stalled());
        let text = Until {
            text: args["text"].as_str().map(String::from),
            ..Until::default()
        };
        let hit = text
            .text
            .is_some()
            .then(|| verdict(&text, &[], &seen, started, now, stalled))
            .flatten();
        let quiet = args["quiet_ms"].as_u64().map(|q| {
            let quiet = Until {
                quiet_ms: Some(q),
                ..Until::default()
            };
            verdict(&quiet, &[], &seen, started, now, stalled).is_some()
        });
        let skip = seen.len().saturating_sub(watch::MOST_LINES);
        let lines: Vec<String> = seen[skip..].iter().map(watch::line).collect();
        json!({
            "newest": watch::newest(),
            "hit": hit,
            "quiet": quiet,
            "lines": lines,
            "said": said,
            "revoked": revoked,
        })
    }

    /// Waits until what `args` asks for holds, in `w`'s program or in any
    /// watched, and says which held and what changed meanwhile. It reads
    /// from the session's place, not from its own start, so what changed
    /// between the last `takeover_changes` and the wait is told too, apart,
    /// and only what came after its start decides what it found.
    fn wait<A: FnMut(Value) -> Result<Value, String>>(
        &mut self,
        args: &Value,
        w: Option<&Window>,
        app: &mut A,
    ) -> Result<String, String> {
        let s = |k: &str| {
            args.get(k)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(String::from)
        };
        let until = Until {
            appears: s("appears"),
            text: s("text"),
            gone: s("gone"),
            quiet_ms: args.get("quiet_ms").and_then(Value::as_u64),
        };
        if until.is_empty() {
            return Err("say what to wait for: appears, gone, text or quiet_ms".into());
        }
        let pid = w.map(|w| w.pid);
        let needs_watch = until.text.is_some() || until.quiet_ms.is_some();
        if let Some(w) = w.filter(|w| needs_watch && !watch::following(w.pid)) {
            // Waiting blind would end as "it did not come" or "quiet".
            return Err(not_watched(&w.exe, watch::trouble(w.pid)));
        }
        // What may no longer be looked at is dropped before the wait and
        // again before its changes are told.
        let mut note = self.regrant(pid, app);
        // Windows' titles reach this session from any program, but what
        // changes inside one that runs as administrator only the helper
        // sees, so an unnamed wait asks it too while it runs.
        let mut theirs: Option<(Value, Peeked)> = None;
        if needs_watch && pid.is_none() && self.helper.is_some() {
            match self.ask_helper(PEEK, &json!({}), app) {
                Ok(content) => {
                    let mark = content.first().cloned().unwrap_or_default();
                    note.push_str(mark["note"].as_str().unwrap_or_default());
                    let ask = json!({
                        "after": mark["newest"],
                        "started_ms": mark["started_ms"],
                        "text": until.text,
                        "quiet_ms": until.quiet_ms,
                    });
                    // Not quiet there until the helper says so.
                    let unheard = Peeked {
                        quiet: until.quiet_ms.map(|_| false),
                        ..Peeked::default()
                    };
                    theirs = Some((ask, unheard));
                }
                Err(why) => note.push_str(&helper_note(&why)),
            }
        }
        if needs_watch && pid.is_none() && !watch::any_followed() && theirs.is_none() {
            return Err(format!(
                "{NOTHING_WATCHED} Name the window to wait in.{note}"
            ));
        }
        // Split, so quiet can be asked of both sides.
        let here = Until {
            quiet_ms: None,
            appears: until.appears.clone(),
            text: until.text.clone(),
            gone: until.gone.clone(),
        };
        let here_quiet = Until {
            quiet_ms: until.quiet_ms,
            ..Until::default()
        };
        let mut polled = Instant::now();
        let most = loop_limit(
            wait_limit(
                args.get("timeout_ms").and_then(Value::as_u64),
                std::env::var(WAIT_ENV).ok().as_deref(),
            ),
            theirs.is_some(),
        );
        let titled = until.appears.is_some() || until.gone.is_some();
        watch::flush();
        let (mark, started, begun) = (watch::newest(), watch::now_ms(), Instant::now());
        let from = self.seen.get(&pid).copied().unwrap_or(0).min(mark);
        let met = loop {
            let titles: Vec<String> = if titled {
                wait_titles(list_windows(), pid)
            } else {
                Vec::new()
            };
            // A look only: what the agent is told comes after the loop.
            let (seen, _, newest) = watch::peek(mark, pid);
            let (now, stalled) = (watch::now_ms(), watch::stalled());
            if theirs.is_some() && polled.elapsed() >= HELPER_POLL {
                polled = Instant::now();
                let ask = theirs.as_ref().map(|(a, _)| a.clone()).unwrap_or_default();
                match self.ask_helper(PEEK, &ask, app) {
                    Ok(content) => {
                        if let (Some((_, p)), Some(c)) = (theirs.as_mut(), content.first()) {
                            *p = peeked(c);
                        }
                    }
                    Err(why) => {
                        note.push_str(&helper_note(&why));
                        theirs = None;
                    }
                }
            }
            let holds = match &theirs {
                None => verdict(&until, &titles, &seen, started, now, stalled),
                Some((_, p)) => joined_verdict(
                    verdict(&here, &titles, &seen, started, now, stalled),
                    here_quiet
                        .quiet_ms
                        .and_then(|_| verdict(&here_quiet, &[], &seen, started, now, stalled)),
                    p,
                ),
            };
            if let Some(v) = holds {
                break Some(v);
            }
            let left = most.saturating_sub(begun.elapsed());
            if left.is_zero() {
                break None;
            }
            watch::wait_for_change(newest, left.min(Duration::from_millis(150)));
        };
        let revoked = self.regrant(pid, app);
        let mut cut = !revoked.is_empty();
        let (all, lost, newest) = watch::since(from, pid);
        self.seen.insert(pid, newest);
        let (before, during) = watch::split_at(all, mark);
        let took = begun.elapsed().as_secs_f32();
        let mut meanwhile = watch::meanwhile_text(&before, &during, lost, watch::stalled(), false);
        if let Some((mut ask, _)) = theirs {
            ask["commit"] = json!(true);
            match self.ask_helper(PEEK, &ask, app) {
                Ok(content) => {
                    let p = content.first().map(peeked).unwrap_or_default();
                    if !p.said.is_empty() {
                        meanwhile
                            .push_str("\nIn programs that run as administrator, counted apart:");
                        meanwhile.push_str(&p.said);
                    }
                    cut |= p.revoked;
                }
                Err(why) => note.push_str(&helper_note(&why)),
            }
        }
        meanwhile.push_str(&revoked);
        meanwhile.push_str(&note);
        if cut {
            // What the wait found may have come from the program dropped,
            // so it is not told.
            return Err(format!(
                "The wait ended after {took:.1} s without an answer: a program it watched may \
                 no longer be looked at.{meanwhile}"
            ));
        }
        match met {
            Some(v) => Ok(format!("Done after {took:.1} s: {v}.{meanwhile}")),
            // An error, so the agent does not take the silence for a yes
            // and wait again in the same blind way.
            None => Err(format!(
                "Timed out after {took:.1} s waiting for {}: it did not come. Do not wait \
                 again for the same thing: look first, with takeover_snapshot or \
                 takeover_screenshot, whether the last action landed where you meant.{meanwhile}",
                waited_for(&until)
            )),
        }
    }

    /// Notes that the app let this session into `w`'s program, to look or
    /// to `operate`.
    fn let_in(&mut self, w: &Window, operate: bool) {
        *self.granted.entry(w.pid).or_default() |= operate;
    }

    /// Keeps what the app answered a question about `w`'s program: a yes
    /// lets the session in, a no takes it for not let in any more.
    fn heard(
        &mut self,
        w: &Window,
        operate: bool,
        answer: Result<(), String>,
    ) -> Result<(), String> {
        match &answer {
            Ok(()) => self.let_in(w, operate),
            Err(_) => {
                self.granted.remove(&w.pid);
            }
        }
        answer
    }

    /// Asks the app before anything of `w` is read, when the session was
    /// not let into its program that far yet. `what` is in the agent's own
    /// words, since the element it names is not looked for until the
    /// human says yes: otherwise "nothing has a name like that" against a
    /// question would tell what a program holds that nobody allowed.
    /// Gives `what` back when it was asked, for [`looked`]. The action
    /// itself is asked for after the read, with what was found.
    fn ask_first<A: FnMut(Value) -> Result<Value, String>>(
        &mut self,
        app: &mut A,
        w: &Window,
        root: &Window,
        operate: bool,
        what: String,
        reason: &str,
    ) -> Result<Option<String>, String> {
        if self.granted.get(&w.pid).is_some_and(|o| *o || !operate) {
            return Ok(None);
        }
        let action = if operate { "operate" } else { "see" };
        let answer = allow(app, root, action, &what, false, None, reason);
        self.heard(w, operate, answer)?;
        Ok(Some(what))
    }

    /// Every element of `w`, read in one go from a cached tree, each with
    /// its ref: only what is on screen when `lean`, and given up after
    /// `limit`.
    fn read_tree(&mut self, w: &Window, lean: bool, limit: Duration) -> Result<Tree, String> {
        let com = self.com()?;
        let request = if lean { &com.lean } else { &com.tree };
        let (uia, tree, id) = (Sent(com.uia.clone()), Sent(request.clone()), w.hwnd);
        let root = timed(limit, &w.title, move || {
            unsafe { uia.get().ElementFromHandleBuildCache(hwnd(id), tree.get()) }.map(Sent)
        })?;
        let root = root.get();
        mark_here("snapshot.cached", None, "");
        let origin = window_rect(w.hwnd);
        let mut read = Tree {
            nodes: Vec::new(),
            refs: Vec::new(),
            elements: Vec::new(),
            more: false,
            origin,
        };
        walk(root, 0, "", &mut read, None, false);
        Ok(read)
    }

    /// Reads `w` whole and keeps its elements by ref, giving back the read
    /// as the diff knows it. The Hireling's reads are of what is on screen.
    fn read_kept(&mut self, w: &Window) -> Result<(Vec<Node>, Vec<String>, bool, RECT), String> {
        self.read_kept_within(w, TREE_WAIT)
    }

    /// [`Takeover::read_kept`], given up after `limit`.
    fn read_kept_within(
        &mut self,
        w: &Window,
        limit: Duration,
    ) -> Result<(Vec<Node>, Vec<String>, bool, RECT), String> {
        let t = self.read_tree(w, ride::is_hireling(), limit)?;
        self.snap.keep(w.hwnd, t.refs.clone(), t.elements, &t.nodes);
        Ok((t.nodes, t.refs, t.more, t.origin))
    }

    fn snapshot(&mut self, w: &Window) -> Result<String, String> {
        mark_here("snapshot.start", None, "");
        let (nodes, refs, more, origin) = self.read_kept(w)?;
        let lean = ride::is_hireling();
        let mut head = format!(
            "Window {:?} id={}, {} pid {}, {} x {} pixels.",
            w.title,
            w.hwnd,
            w.exe,
            w.pid,
            origin.right - origin.left,
            origin.bottom - origin.top
        );
        if !lean {
            head.push_str(
                " Places are x,y from the window's top left corner, then width x height.",
            );
        }
        head.push_str(REFS_HOLD);
        let count = nodes.len();
        let tree = if lean {
            lean_text(&head, &nodes, &refs, more, ride::LEAN_TEXT)
        } else {
            tree_text(&head, &nodes, &refs, more, crate::mcp::MOST_TEXT)
        };
        // What the session now knows of the window, so what the next
        // action changes is told as a diff of it.
        self.snap.seen.put(w.hwnd, items_of(&nodes, &refs));
        mark_here(
            "snapshot.end",
            Some(tree.len() as u64),
            &format!(
                "bytes, {count} elements{}",
                if lean { ", lean" } else { "" }
            ),
        );
        Ok(tree)
    }

    /// The element `r` names in `w`. A ref not in the newest read of `w`
    /// may be of an element that came since, so `w` is read again once;
    /// one still not there is refused, never matched to a look-alike.
    fn by_ref(&mut self, w: &Window, r: &str) -> Result<Aim, String> {
        let r = tree_diff::parse_ref(r).ok_or(format!(
            "{r:?} is not a ref; refs look like e4k2m9q, from takeover_snapshot or an action's \
             answer"
        ))?;
        let mut found = self.snap.find(w.hwnd, &r);
        if matches!(found, Found::Missing) {
            self.read_kept(w)?;
            found = self.snap.find(w.hwnd, &r);
        }
        let gone = || {
            format!(
                "{r} names nothing in {:?} now: the element it named is gone (the window drew \
                 itself again, or that part closed), or the ref is from another window. Nothing \
                 was done. Use a ref from the newest takeover_snapshot or action answer, or the \
                 element's name",
                w.title
            )
        };
        let (el, was) = match found {
            Found::One(el, was) => (el, was),
            Found::Two => {
                return Err(format!(
                    "{r} names two elements of {:?}, so neither is acted on; use the element's \
                     name",
                    w.title
                ))
            }
            Found::Missing => return Err(gone()),
        };
        let one = Sent(self.com()?.one.clone());
        let fresh = read_on_the_side(&el, move |el| {
            unsafe { el.BuildUpdatedCache(one.get()) }.map(Sent)
        })
        .ok_or_else(|| format!("{}, or the program does not answer", gone()))?;
        let aim = aim_of(fresh.0);
        // A runtime id is unique only while its element lives, and the
        // older controls' list items take theirs from their place: after a
        // sort or a delete the ref names whatever moved into that place.
        if let Some(why) = turned_into(&r, &w.title, (was.0, &was.1), (aim.control, &aim.name)) {
            // Read again, so the ref names what it names now, which the
            // session has just been told.
            self.read_kept(w)?;
            return Err(why);
        }
        Ok(aim)
    }

    /// The element `args` names by `ref`, or by `name` from a fresh search,
    /// one that takes text first when `typing`.
    fn aim(&mut self, w: &Window, args: &Value, typing: bool) -> Result<Aim, String> {
        mark_here("aim.start", None, "");
        let aim = self.aim_untimed(w, args, typing);
        mark_here(
            "aim.found",
            None,
            if aim.is_ok() { "" } else { "not found" },
        );
        aim
    }

    fn aim_untimed(&mut self, w: &Window, args: &Value, typing: bool) -> Result<Aim, String> {
        if let Some(r) = args.get("ref").and_then(Value::as_str) {
            return self.by_ref(w, r);
        }
        let Some(wanted) = args.get("name").and_then(Value::as_str) else {
            if typing {
                return self.focused_aim(w);
            }
            return Err("say which element: a ref from takeover_snapshot, or its name".into());
        };
        let found = self.all(w)?;
        let names: Vec<String> = found.iter().map(|a| a.name.clone()).collect();
        let apt: Vec<bool> = found
            .iter()
            .map(|a| {
                if typing {
                    a.writable || matches!(a.control, "Edit" | "Document" | "ComboBox")
                } else {
                    a.invoke || a.toggle || a.select || a.expand
                }
            })
            .collect();
        let ids: Vec<String> = found.iter().map(|a| a.automation_id.clone()).collect();
        let i = pick_name(&names, &ids, &apt, wanted)
            .ok_or_else(|| not_named(&w.title, &found, wanted))?;
        Ok(found.into_iter().nth(i).expect("picked from these"))
    }

    /// What has the keyboard in `w`, for typing that names no element: the
    /// field a click or a key before it focused, like the address bar after
    /// Control+L. A window keeps its focused element while behind, but UI
    /// Automation tells it only in front, so `w` is brought forward first
    /// when it is not.
    fn focused_aim(&mut self, w: &Window) -> Result<Aim, String> {
        if let Some(el) = self.focused_element(w) {
            return Ok(aim_of(el));
        }
        let part = self.part;
        touch::wait_for_hand(false, |waited| match part && waited > HELPER_WAITS {
            // The session would take the silent helper for hung.
            true => Err(horadric_core::hireling_stops::Refusal::Touched
                .says()
                .into()),
            false => Ok(()),
        })?;
        bring_forward(w)?;
        self.focused_element(w).map(aim_of).ok_or(format!(
            "nothing in {:?} has the keyboard, so say which element to type into: its name, or a \
             ref",
            w.title
        ))
    }

    /// Every element in `w`, each with what an action needs to know.
    fn all(&mut self, w: &Window) -> Result<Vec<Aim>, String> {
        let com = self.com()?;
        let (uia, one, id) = (Sent(com.uia.clone()), Sent(com.one.clone()), w.hwnd);
        let found = timed(TREE_WAIT, &w.title, move || unsafe {
            let uia = uia.get();
            let root = uia.ElementFromHandle(hwnd(id))?;
            let every = uia.CreateTrueCondition()?;
            let found = root.FindAllBuildCache(TreeScope_Descendants, &every, one.get())?;
            let n = found.Length().unwrap_or(0);
            let elements: Vec<IUIAutomationElement> =
                (0..n).filter_map(|i| found.GetElement(i).ok()).collect();
            Ok(Sent(elements))
        })?;
        Ok(found.0.into_iter().map(aim_of).collect())
    }

    /// What `w` says, when it is a dialog: a small one's text and buttons,
    /// and whether it is a standard file dialog. A window that is not a
    /// dialog says nothing here; its title speaks for it.
    fn said(&mut self, w: &Window) -> Said {
        if !is_dialog(w) {
            return Said::default();
        }
        match self.all(w) {
            Ok(all) => {
                let elements: Vec<(&str, &str)> =
                    all.iter().map(|a| (a.control, a.name.as_str())).collect();
                said_from(&elements)
            }
            // A dialog that will not be read is not taken for harmless.
            Err(_) => Said {
                unread: true,
                ..Said::default()
            },
        }
    }

    /// The element that has the keyboard, when it is in `w`, with what
    /// [`PROPERTIES`] names cached. Asked on the side: the program in
    /// front answers it, and a hung one would hold this server.
    fn focused_element(&mut self, w: &Window) -> Option<IUIAutomationElement> {
        let com = self.com().ok()?;
        let (uia, one, pid) = (Sent(com.uia.clone()), Sent(com.one.clone()), w.pid);
        let found = timed(PATTERN_WAIT, &w.title, move || unsafe {
            let el = uia.get().GetFocusedElementBuildCache(one.get())?;
            // The process id is not among the cached properties, so it is
            // read live; a cached read of it always fails.
            let theirs = el.CurrentProcessId()?;
            Ok(Sent((theirs == pid as i32).then_some(el)))
        });
        found.ok()?.0
    }

    /// What has the keyboard, when it is in `w`: where a key pressed now
    /// lands.
    fn focused(&mut self, w: &Window) -> Focused {
        let Some(el) = self.focused_element(w) else {
            return Focused::default();
        };
        unsafe {
            Focused {
                control: control_name(el.CachedControlType().map_or(0, |c| c.0)),
                name: el.CachedName().map(|b| b.to_string()).unwrap_or_default(),
                automation_id: el
                    .CachedAutomationId()
                    .map(|b| b.to_string())
                    .unwrap_or_default(),
                at: el
                    .CachedBoundingRectangle()
                    .ok()
                    .and_then(|r| centre(r.left, r.top, r.right, r.bottom)),
            }
        }
    }

    fn click(
        &mut self,
        w: &Window,
        aim: &Aim,
        button: &str,
        double: bool,
    ) -> Result<String, String> {
        let thing = aim.what();
        let plain = button == "left" && !double;
        let only_expands = aim.expand && !aim.invoke && !aim.toggle && !aim.select;
        let expands = click_way(plain, only_expands, true) == ClickWay::Expand;
        if !expands {
            // First, so a minimized window is back on screen before its
            // element is asked where it is.
            bring_forward(w)?;
        }
        // Read anew: the rectangle in `aim` is from before the human was
        // asked, who may have taken a minute and a half, and the window
        // may have moved, scrolled or redrawn since. A click at the old
        // place would land on whatever is there now.
        let mut rect = RECT::default();
        if !expands {
            let now = read_on_the_side(&aim.el, |el| unsafe {
                Ok((
                    el.CurrentBoundingRectangle()?,
                    el.CurrentIsOffscreen()?.as_bool(),
                ))
            });
            let Some((r, offscreen)) = now else {
                return Err(format!(
                    "{thing} is gone from the window or the program does not answer, so \
                     nothing was clicked; take a new takeover_snapshot"
                ));
            };
            // One scrolled out of view may still say where it would be,
            // behind something else of the program.
            rect = if offscreen { RECT::default() } else { r };
        }
        if click_way(plain, only_expands, has_place(rect)) == ClickWay::Nowhere {
            // Brought into view where the program can, so the click still
            // lands on the element and not on a guess.
            if let Some(r) = scroll_into_view(&aim.el) {
                rect = r;
            }
        }
        let moved = !expands && has_place(aim.rect) && rect != aim.rect;
        let point = match click_way(plain, only_expands, has_place(rect)) {
            ClickWay::Expand => {
                // No input is sent, so `send` never looks: the Hireling's
                // stops must hold here too.
                touch::may_act()?;
                mark_here("click.way", None, "expand");
                let expanded = aim.expanded;
                let verb = if expanded { "collapsed" } else { "expanded" };
                let done = on_the_side(&aim.el, move |el| unsafe {
                    let p = el.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(
                        UIA_ExpandCollapsePatternId,
                    )?;
                    if expanded {
                        p.Collapse()
                    } else {
                        p.Expand()
                    }
                });
                return match done {
                    Ok(true) => Ok(format!("Clicked {thing}: {verb} it through UI Automation.")),
                    Ok(false) => Ok(format!(
                        "Clicked {thing}: {verb} it through UI Automation, and the program has \
                         not finished with it after {} seconds.",
                        PATTERN_WAIT.as_secs()
                    )),
                    // A pattern that fails may have done half its work, so
                    // it is not followed by a click that could do it again.
                    Err(e) => Err(format!(
                        "{thing} was not {verb}: UI Automation said {e}; nothing else was tried"
                    )),
                };
            }
            ClickWay::Nowhere => {
                return Err(format!(
                    "{thing} has no place on screen (scrolled out of view or hidden) and could \
                     not be scrolled into view, so nothing was clicked; scroll to it first"
                ))
            }
            // The ghost's point, so the click goes where the human saw it
            // aimed.
            ClickWay::Real => centre(rect.left, rect.top, rect.right, rect.bottom),
        };
        let Some((x, y)) = point else {
            return Err(format!(
                "{thing} has no place on screen, so nothing was clicked"
            ));
        };
        if !mouse_let_go() {
            return Err(format!(
                "the user is holding a mouse button (dragging something), and a click now \
                 would drop it, so {thing} was not clicked; try again in a moment"
            ));
        }
        let desk = unsafe {
            [
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
            ]
        };
        // The click lands on whatever is on top at that point, which must
        // be the approved program and not something covering it. Horadric's
        // overlay lets the mouse through, so Windows does not name it here.
        let top = unsafe {
            let under = WindowFromPoint(POINT { x, y });
            let top = GetAncestor(under, GA_ROOT);
            let mut pid = 0;
            GetWindowThreadProcessId(top, Some(&mut pid));
            if covered(!under.is_invalid(), pid, w.pid) {
                let c = info(top.0 as isize);
                return Err(format!(
                    "{thing} is covered there by {:?} ({}), so a click would land on that; \
                     nothing was clicked",
                    c.title, c.exe
                ));
            }
            top.0 as isize
        };
        // And on the element itself, not on a menu, a popup or an overlay
        // of the same program over it, which the check above lets by.
        let kept = self.snap.covered.take();
        if let Some(over) = self.hit_elsewhere(w, aim, (x, y)) {
            let id = runtime_id(&aim.el).unwrap_or_default();
            let apart = top != w.hwnd;
            let drawn = serves_hireling() && !apart && hit::passive(over.control);
            let again = kept.is_some_and(|c| c.lets(w.hwnd, &id, over.control, apart));
            if drawn || again {
                // What lies over it does nothing of its own, so it is
                // taken as drawn there and the click goes where it was
                // aimed: at once for the Hireling, for any other session
                // when it sends the same click again after a look.
                mark_here("click.hit", None, "let through");
            } else {
                self.snap.covered = hit::Covered::of(w.hwnd, &id, over.control, apart);
                let popup = apart.then(|| info(top));
                let popup = popup.as_ref().map(|p| (p.title.as_str(), p.hwnd));
                let mut no = hit::in_the_way(&thing, &over.what, popup);
                if self.snap.covered.is_some() {
                    no.push_str(hit::AGAIN);
                }
                return Err(no);
            }
        }
        // Taken now: a dialog the click closes has no place after it.
        let o = window_rect(w.hwnd);
        let (ax, ay) = absolute(x, y, desk);
        let at = MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK | MOUSEEVENTF_MOVE;
        let (down, up) = match button {
            "right" => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
            "middle" => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
            _ => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
        };
        let mut inputs = vec![mouse(ax, ay, at)];
        for _ in 0..if double { 2 } else { 1 } {
            inputs.push(mouse(ax, ay, at | down));
            inputs.push(mouse(ax, ay, at | up));
        }
        let mut was = POINT::default();
        let had = unsafe { GetCursorPos(&mut was) }.is_ok();
        mark_here("click.way", None, "real");
        let sent = send(&inputs);
        thread::sleep(Duration::from_millis(60));
        if had {
            touch::put_back(was.x, was.y, desk);
        }
        if !sent {
            return Err(BLOCKED.into());
        }
        Ok(format!(
            "Clicked {thing} with a real {}{} click at {},{} in the window{}.",
            if double { "double " } else { "" },
            button,
            x - o.left,
            y - o.top,
            if moved {
                ", where it had moved to since it was asked about"
            } else {
                ""
            }
        ))
    }

    /// How a plain left click on `aim` goes: by a UI Automation pattern,
    /// with the element's runtime id, or as a real click. Only for the
    /// Hireling, and never in the elevated helper.
    ///
    /// Its own session's answers carry what the click changed, which is
    /// what sends a pattern that did nothing back to the real click when
    /// the model sends the click again. A reflex has no model to send it
    /// again, so its click goes by a pattern only where the element's own
    /// state can confirm it (`quiet::for_reflex`).
    ///
    /// No click at all goes when the element's state shows the pattern did
    /// act after all, only late: a box ticked meanwhile would be unticked
    /// by the real click. That is told as done ([`Pick::Took`]).
    fn click_pattern(&mut self, w: &Window, aim: &Aim) -> Result<Pick, String> {
        if !ride::is_hireling() || self.part {
            return Ok(Pick::Real);
        }
        let offers = quiet::Offers {
            toggle: aim.toggle,
            select: aim.select,
            expand: aim.expand,
            invoke: aim.invoke,
        };
        let way = quiet::pattern_for(offers, aim.control, aim.expanded, quiet::invoke_on());
        let Some(way) = way else {
            return Ok(Pick::Real);
        };
        // The pattern's process finds the element by its runtime id.
        let Some(id) = runtime_id(&aim.el).filter(|id| !id.is_empty()) else {
            return Ok(Pick::Real);
        };
        if touch::in_reflex() {
            let way = quiet::for_reflex(Some(way), state_now(&aim.el, way));
            return Ok(way.map_or(Pick::Real, |way| Pick::Quiet(way, id)));
        }
        let Some(last) = (self.snap.patterned.as_ref()).filter(|p| p.real_for(w.hwnd, &id)) else {
            return Ok(Pick::Quiet(way, id));
        };
        let (before, now) = (last.before, state_now(&aim.el, way));
        if !quiet::acted_late(before, now) {
            // Kept until the click is sent: the app may yet say no.
            return Ok(Pick::RealAfter);
        }
        // Told once: a click sent after this is a new one, by pattern.
        self.snap.patterned = None;
        mark_here("click.way", None, "took after all");
        Ok(Pick::Took(quiet::took_after_all(&aim.what())))
    }

    /// Clicks `aim` by the pattern `way`, with no input sent, no window
    /// brought forward and the pointer left alone. The pattern is called
    /// in a process of its own (see `quiet`), and whatever comes of it,
    /// nothing else is tried here. None is a reflex's pattern that did
    /// nothing where a real click may follow, which the caller asks the
    /// app about anew.
    fn click_quietly(
        &mut self,
        w: &Window,
        aim: &Aim,
        way: quiet::Way,
        id: Vec<i32>,
    ) -> Result<Option<String>, String> {
        let thing = aim.what();
        waits_on_dialog(w)?;
        // No input is sent, so `send` never looks: the Hireling's stops
        // must hold here too.
        touch::may_act()?;
        let r = aim.rect;
        // Where it was when read: only the quick way to find it again,
        // which its runtime id then confirms or not.
        let at = centre(r.left, r.top, r.right, r.bottom);
        let begun = Instant::now();
        let order = quiet::Order {
            way,
            hwnd: w.hwnd,
            at,
            id: id.clone(),
        };
        // Read right before the pattern, not when the click was picked:
        // the human may have answered a minute and a half later.
        let before = state_now(&aim.el, way);
        let came = quiet::run(&order);
        let after = match came {
            quiet::Came::Done => settled_state(&aim.el, way, before),
            _ => None,
        };
        mark_here(
            "click.way",
            Some(begun.elapsed().as_millis() as u64),
            &format!(
                "{} {}{}",
                way.word(),
                came.word(),
                if quiet::took(before, after) {
                    " took"
                } else {
                    ""
                }
            ),
        );
        let did = way.did();
        if touch::in_reflex() {
            // No model sends a reflex's click again, so nothing is kept
            // for a second send.
            self.snap.patterned = None;
            return match quiet::reflex_came(way, &came, before, after) {
                quiet::Reflex::Took => Ok(Some(format!(
                    "Clicked {thing}: {did} it through UI Automation, without the pointer."
                ))),
                quiet::Reflex::Real => Ok(None),
                quiet::Reflex::Unsure => Err(match came {
                    quiet::Came::Done => format!(
                        "{thing} was {did} through UI Automation, but it reads as it did before, \
                         so whether that worked can not be told. It was not clicked a second \
                         time, which could undo it; look at it"
                    ),
                    quiet::Came::Gone => {
                        format!("{thing} is gone from the window, so nothing was clicked")
                    }
                    _ => format!(
                        "{thing} was clicked through UI Automation ({did}), but it is not \
                         confirmed that it worked. It was not clicked a second time; look at \
                         what is open"
                    ),
                }),
            };
        }
        self.snap.patterned = Some(quiet::Patterned::new(w.hwnd, id, &came, before, after));
        match came {
            quiet::Came::Done => Ok(Some(format!(
                "Clicked {thing}: {did} it through UI Automation, without the pointer."
            ))),
            quiet::Came::Unconfirmed => Ok(Some(format!(
                "Clicked {thing} through UI Automation ({did}), but it is not confirmed: the \
                 program had not answered after {} ms, so it probably opened a dialog that \
                 waits for an answer. Look again at what is open before anything else. It was \
                 not clicked a second time, and must not be before you have looked.",
                quiet::DONE_WAIT.as_millis()
            ))),
            quiet::Came::Failed(why) => Err(format!(
                "{thing} was not {did}: UI Automation would not hand out the pattern ({why}). \
                 Nothing was done. Look at what it shows now; if it still needs the click, send \
                 it again and it goes as a real click"
            )),
            quiet::Came::Broke(why) => Err(format!(
                "{thing} may not have been {did}: UI Automation said {why} once the pattern was \
                 called, which may have done part of it. Nothing else was tried and it was not \
                 clicked a second time. Look at what it shows now before anything else"
            )),
            quiet::Came::Gone => Err(format!(
                "{thing} is gone from the window, so nothing was clicked; take a new \
                 takeover_snapshot"
            )),
            quiet::Came::NotDone(why) => Err(format!(
                "{thing} was not clicked: {why}. Nothing was done. Send the click again and it \
                 goes as a real click"
            )),
        }
    }

    /// What the program says is at `point` in place of `aim`, when that is
    /// something else of its own: a menu, a popup or an overlay over the
    /// element. None when the click lands where it was aimed, and when the
    /// program did not say in time (see `hit` for why that lets the click
    /// go on).
    fn hit_elsewhere(&mut self, w: &Window, aim: &Aim, point: (i32, i32)) -> Option<hit::Hit> {
        if !hit::on() {
            return None;
        }
        let begun = Instant::now();
        let com = self.com().ok()?;
        let seen = hit::look(&com.uia, &com.one, &aim.el, point, w.pid);
        mark_here(
            "click.hit",
            Some(begun.elapsed().as_millis() as u64),
            seen.as_ref().map_or("no answer", |h| h.under.word()),
        );
        seen.filter(|h| !hit::lands(h.under))
    }

    fn type_in(
        &mut self,
        w: &Window,
        aim: &Aim,
        typed: &str,
        submit: bool,
        done: &mut Typing,
    ) -> Result<String, String> {
        let thing = aim.what();
        // Come back here after a wait for the human's hand: the keyboard
        // may be theirs now.
        let resumed = done.said.is_some() || done.typed > 0;
        // A line break by keys is Shift+Enter in a field, whose Enter
        // sends it.
        let soft = serves_hireling() && aim.control != "Document";
        let mut said =
            if let Some(said) = done.said.clone() {
                said
            } else if aim.writable {
                // No input is sent, so `send` never looks: the Hireling's
                // stops must hold here too, and the human's touch with
                // them, since this overwrites what they may be typing.
                touch::may_set()?;
                // A Windows field breaks lines on CR LF.
                let value = typed.replace("\r\n", "\n").replace('\n', "\r\n");
                let set = on_the_side(&aim.el, move |el| unsafe {
                    el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)?
                        .SetValue(&BSTR::from(value))
                });
                // A value that was sent but not confirmed may still land, so it
                // is never typed a second time, nor followed by Enter.
                match set {
                    Ok(true) => format!("Set {thing} to {:?}", short(typed, 60)),
                    Ok(false) => {
                        return Ok(format!(
                        "Sent {thing} the value {:?} through UI Automation, and the program has \
                         not confirmed it after {} seconds (a dialog may have opened){}.",
                        short(typed, 60),
                        PATTERN_WAIT.as_secs(),
                        if submit { "; Enter was not pressed" } else { "" }
                    ))
                    }
                    Err(e) => {
                        return Err(format!(
                        "{thing} did not take the value: UI Automation said {e}; nothing was typed"
                    ))
                    }
                }
            } else {
                let keys = match soft {
                    true => typed.replace("\r\n", "\n"),
                    false => typed.to_string(),
                };
                match done.typed {
                    0 => self.focus(w, aim)?,
                    n => self.focus_again(w, aim, &keys.chars().take(n).collect::<String>())?,
                }
                type_keys(w.pid, &keys, soft, &mut done.typed)?;
                format!(
                    "Typed {} characters into {thing} at its caret",
                    typed.chars().count()
                )
            };
        done.said = Some(said.clone());
        // Read back before Enter, which may close the field's dialog, so
        // the agent knows whether the text is where it meant.
        let mut held = landed(typed, value_now(&aim.el));
        // The program takes typed keys in its own time. A field that holds
        // them all at once has had them; any other is given the time.
        if !aim.writable && !matches!(held, Landed::Holds(_)) {
            thread::sleep(KEYS_LAND);
            held = landed(typed, value_now(&aim.el));
        }
        if submit && matches!(held, Landed::Elsewhere(_)) {
            return Err(format!(
                "{said}.{} So Enter was not pressed. Find where the keyboard is with \
                 takeover_snapshot before typing again.",
                landed_text(&held, false)
            ));
        }
        if submit {
            if esc_stops() {
                return Err(format!(
                    "{said}, but Enter was not pressed: {ESC_STOPPED}. Ask in the chat before \
                     going on."
                ));
            }
            if aim.writable || resumed {
                self.focus(w, aim)
                    .map_err(|e| format!("{said}, but Enter was not pressed: {e}"))?;
            }
            // Reading the value back took a while, and Enter in a window
            // that came to the front meanwhile confirms whatever it asks.
            send_strokes(w.pid, &chord_strokes(&[], VK_RETURN))
                .map_err(|e| format!("{said}, but Enter was not pressed: {e}"))?;
            said.push_str(" and pressed Enter");
        }
        said.push('.');
        said.push_str(&landed_text(&held, submit));
        Ok(said)
    }

    /// Puts the keyboard in `aim`, its window in front, or says why not.
    fn focus(&mut self, w: &Window, aim: &Aim) -> Result<(), String> {
        bring_forward(w)?;
        // On the side: a program that is busy or showing a modal dialog
        // holds the call, and with it this server's one thread.
        match on_the_side(&aim.el, |el| unsafe { el.SetFocus() }) {
            Ok(true) => Ok(()),
            Ok(false) => Err(format!(
                "{} did not take the keyboard within {} seconds (the program is not \
                 answering), so nothing was typed",
                aim.what(),
                PATTERN_WAIT.as_secs()
            )),
            Err(e) => Err(format!(
                "{} would not take the keyboard ({e}), so nothing was typed",
                aim.what()
            )),
        }
    }

    /// Puts the keyboard back in `aim` after the human's hand was on it, to
    /// type on after `so_far`. Left alone where it still is, since many
    /// fields select all they hold when given the keyboard, and the next
    /// key would then replace what was typed; where it was gone, the caret
    /// is put back at the end of a field that ends in what was typed. What
    /// is selected there is never typed over, see [`caret_back`].
    fn focus_again(&mut self, w: &Window, aim: &Aim, so_far: &str) -> Result<(), String> {
        bring_forward(w)?;
        let there = self.focused_element(w).and_then(|el| runtime_id(&el));
        let left = there.is_none() || there != runtime_id(&aim.el);
        if left {
            self.focus(w, aim)?;
        }
        let ends = left
            && value_now(&aim.el).is_some_and(|v| {
                let plain = |t: &str| t.replace("\r\n", "\n");
                plain(&v).trim_end().ends_with(plain(so_far).trim_end())
            });
        match caret_back(left, ends, selects(&aim.el)) {
            Some((mods, vk)) => send_strokes(w.pid, &chord_strokes(mods, vk)),
            None => Ok(()),
        }
    }

    /// The text of `aim`, or of the window, through UI Automation's text
    /// pattern, which editors and many output panes have. None when it has
    /// none or it is empty.
    fn text_pattern(&mut self, w: &Window, aim: Option<&Aim>) -> Option<String> {
        let el = match aim {
            Some(a) => a.el.clone(),
            None => {
                let (uia, id) = (Sent(self.com().ok()?.uia.clone()), w.hwnd);
                let root = timed(PATTERN_WAIT, &w.title, move || {
                    unsafe { uia.get().ElementFromHandle(hwnd(id)) }.map(Sent)
                });
                root.ok()?.0
            }
        };
        read_on_the_side(&el, |el| unsafe {
            let p = el.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)?;
            Ok(p.DocumentRange()?.GetText(-1)?.to_string())
        })
        .filter(|t| !t.trim().is_empty())
    }

    /// The text of `aim`, or of what has the keyboard in `w`, from the
    /// value it reports, and how it was read: UI Automation's value, then
    /// the older accessibility value, then for an edit field the text
    /// Windows keeps in its window. A plain WinForms TextBox has no text
    /// pattern and ignores Control+A, but answers these.
    fn value_text(&mut self, w: &Window, aim: Option<&Aim>) -> Option<(String, &'static str)> {
        let (el, control) = match aim {
            Some(a) => (a.el.clone(), a.control),
            None => {
                let el = self.focused_element(w)?;
                let control = control_name(unsafe { el.CachedControlType() }.map_or(0, |c| c.0));
                (el, control)
            }
        };
        let native = unsafe { el.CurrentNativeWindowHandle() }
            .ok()
            .filter(|h| !h.is_invalid());
        let class = native.map(class_of).unwrap_or_default();
        let edit = is_edit(control, &class);
        if let Some(v) = value_now(&el).filter(|v| read_counts(v, edit)) {
            return Some((v, "from its value through UI Automation"));
        }
        let legacy = read_on_the_side(&el, |el| unsafe {
            let p = el.GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(
                UIA_LegacyIAccessiblePatternId,
            )?;
            Ok(p.CurrentValue()?.to_string())
        });
        if let Some(v) = legacy.filter(|v| read_counts(v, edit)) {
            return Some((v, "from its accessibility value"));
        }
        native
            .filter(|_| edit)
            .and_then(window_text)
            .map(|v| (v, "from the field's window text"))
    }

    /// The text of `aim`, or of what has the keyboard in `w`, by selecting
    /// all and copying it, for lists, grids and panes that UI Automation
    /// can not read. `kept` is what the clipboard held, put back after;
    /// the answer says whether it could be. `may_click` lets an element
    /// that will not take the keyboard through UI Automation be clicked
    /// into, which the human was asked about.
    fn copy_text(
        &mut self,
        w: &Window,
        aim: Option<&Aim>,
        may_click: bool,
        kept: &Kept,
    ) -> Result<(String, bool), String> {
        let thing = aim.map_or_else(|| format!("{:?}", w.title), Aim::what);
        match aim {
            // An output pane may not take the keyboard through UI
            // Automation, but does from a click into it.
            Some(a) => match self.focus(w, a) {
                Ok(()) => {}
                Err(_) if may_click => {
                    self.click(w, a, "left", false)?;
                }
                Err(why) => {
                    return Err(format!(
                        "{why}, and takeover_text does not click a {} to give it the keyboard, \
                         since that click would do what it says; takeover_snapshot or \
                         takeover_screenshot of it is what is left",
                        a.control
                    ))
                }
            },
            None => bring_forward(w)?,
        }
        let before = unsafe { GetClipboardSequenceNumber() };
        send_strokes(w.pid, &chord_strokes(&[VK_CONTROL], b'A' as u16))?;
        thread::sleep(Duration::from_millis(80));
        send_strokes(w.pid, &chord_strokes(&[VK_CONTROL], b'C' as u16))?;
        let begun = Instant::now();
        while unsafe { GetClipboardSequenceNumber() } == before && begun.elapsed() < COPY_WAIT {
            thread::sleep(Duration::from_millis(30));
        }
        let changed = unsafe { GetClipboardSequenceNumber() };
        if changed == before {
            return Err(format!(
                "nothing was copied from {thing}: it may not take Control+A and Control+C; \
                 takeover_screenshot of it is what is left"
            ));
        }
        // The clipboard changed, but the human may be the one who copied
        // something in that second and a half. Only what the program
        // itself put there is read, and anything else is left alone: it
        // is theirs, and newer than what was kept.
        let owner = unsafe { GetClipboardOwner() }.ok().map(|h| {
            let mut pid = 0;
            unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
            pid
        });
        if covered(owner.is_some(), owner.unwrap_or(0), w.pid) {
            return Err(format!(
                "the clipboard changed, but Windows does not name {} as the one that put it \
                 there (the user may have copied something meanwhile), so nothing was read \
                 and the clipboard was left as it is now; takeover_snapshot or \
                 takeover_screenshot of {thing} is what is left",
                program_of(w)
            ));
        }
        let copied = clip_text();
        if unsafe { GetClipboardSequenceNumber() } != changed {
            return Err(
                "the clipboard changed again while it was read, so what was read is not \
                 given and the clipboard was left as it is now; try again"
                    .into(),
            );
        }
        // The read leaves the clipboard as it found it, or empty when it
        // held no text, rather than holding what was copied.
        let put_back = put_back(kept);
        match copied.filter(|t| !t.trim().is_empty()) {
            Some(text) => Ok((text, put_back)),
            None if put_back => Err("the copy held no text".into()),
            None => Err(format!("the copy held no text.{NOT_PUT_BACK}")),
        }
    }

    /// The window as a PNG, cut to `crop` (on screen) when given, and
    /// whether it was copied off the screen.
    fn picture(&mut self, w: &Window, crop: Option<RECT>) -> Result<(Vec<u8>, bool), String> {
        self.com()?;
        let h = hwnd(w.hwnd);
        if unsafe { IsIconic(h) }.as_bool() {
            return Err(format!(
                "{:?} is minimized, so there is nothing to see; takeover_snapshot still reads it",
                w.title
            ));
        }
        let o = window_rect(w.hwnd);
        let (width, height) = (o.right - o.left, o.bottom - o.top);
        if width <= 0 || height <= 0 {
            return Err("the window has no size".into());
        }
        let (pixels, copied) = unsafe { print(h, o) }?;
        let part = match crop {
            Some(r) => Some(
                clip(
                    [
                        r.left - o.left,
                        r.top - o.top,
                        r.right - r.left,
                        r.bottom - r.top,
                    ],
                    width,
                    height,
                )
                .ok_or("that element is outside the window's picture")?,
            ),
            None => None,
        };
        let png = unsafe { encode(&pixels, width as u32, height as u32, part) }.map_err(win_err)?;
        Ok((png, copied))
    }
}

/// How a plain left click goes.
enum Pick {
    /// A real click.
    Real,
    /// A real click because the pattern this element was clicked by
    /// before did nothing. The promise of it is used up when it is sent.
    RealAfter,
    /// By this pattern, on the element with this runtime id.
    Quiet(quiet::Way, Vec<i32>),
    /// Not again: the pattern of the click before acted after all, and
    /// this tells it.
    Took(String),
}

/// How long a program is given to show a pattern's doing in the
/// element's state, when it did not at once.
const STATE_SETTLE: Duration = Duration::from_millis(150);

/// The state of `el` that the pattern `way` changes, read live: how it is
/// ticked, whether it is picked, whether it is open. None for an invoke,
/// which leaves none, and when the program does not say.
fn state_now(el: &IUIAutomationElement, way: quiet::Way) -> quiet::State {
    let property = match way {
        quiet::Way::Toggle => UIA_ToggleToggleStatePropertyId,
        quiet::Way::Select => UIA_SelectionItemIsSelectedPropertyId,
        quiet::Way::Expand | quiet::Way::Collapse => {
            UIA_ExpandCollapseExpandCollapseStatePropertyId
        }
        quiet::Way::Invoke => return None,
    };
    // A row's picked is a yes or no, read as one so it is 1 or 0 whatever
    // number Windows keeps a yes as; the others are numbers.
    let yes_or_no = way == quiet::Way::Select;
    read_on_the_side(el, move |el| unsafe {
        let v: VARIANT = el.GetCurrentPropertyValue(property)?;
        Ok(match yes_or_no {
            true => bool::try_from(&v).ok().map(i32::from),
            false => i32::try_from(&v).ok(),
        })
    })
    .flatten()
}

/// The state after a pattern came back well. A program may show it a
/// moment late, so one that reads as `before` is read once more.
fn settled_state(el: &IUIAutomationElement, way: quiet::Way, before: quiet::State) -> quiet::State {
    let after = state_now(el, way);
    let picked = way == quiet::Way::Select && after == Some(1);
    if before.is_none() || picked || quiet::took(before, after) {
        return after;
    }
    thread::sleep(STATE_SETTLE);
    state_now(el, way)
}

/// An operate action in parts, for the patterns the human pre-approved.
fn act_of(kind: Kind, w: &Window, said: &Said, control: &str, name: &str, key: &str) -> Act {
    Act {
        kind: Some(kind),
        window: w.title.clone(),
        control: control.to_string(),
        name: name.to_string(),
        key: key.to_string(),
        texts: said.texts.clone(),
        typed: String::new(),
    }
}

/// What came of an action on `w`, told by the watcher from change `mark`
/// on, or by the windows that are new since `before` when it has nothing.
fn came_of(before: &[Window], w: &Window, mark: u64) -> String {
    if watch::following(w.pid) {
        mark_here("watch.flush", None, "");
        watch::flush();
        mark_here("watch.flushed", None, "");
        let (list, _, _) = watch::since(mark, Some(w.pid));
        let said = digest(&list, 2);
        if !said.is_empty() {
            return said;
        }
    }
    opened(before, w)
}

/// What a new window of the same program, a dialog most likely, says it
/// is, after an action.
fn opened(before: &[Window], w: &Window) -> String {
    let new: Vec<String> = list_windows()
        .into_iter()
        .filter(|n| n.pid == w.pid && !before.iter().any(|b| b.hwnd == n.hwnd))
        .map(|n| format!("{:?} id={}", n.title, n.hwnd))
        .collect();
    if new.is_empty() {
        String::new()
    } else {
        format!(" A window opened: {}.", new.join(", "))
    }
}

/// The middle of `w` on the screen, none when it is minimized and so
/// parked far off it.
fn window_point(w: &Window) -> Option<(i32, i32)> {
    if unsafe { IsIconic(hwnd(w.hwnd)) }.as_bool() {
        return None;
    }
    let r = window_rect(w.hwnd);
    centre(r.left, r.top, r.right, r.bottom)
}

/// Where an action on `aim` lands: its middle, or the window's when it
/// has no place on screen.
fn aim_point(w: &Window, aim: &Aim) -> Option<(i32, i32)> {
    let r = aim.rect;
    centre(r.left, r.top, r.right, r.bottom).or_else(|| window_point(w))
}

fn aim_of(el: IUIAutomationElement) -> Aim {
    unsafe {
        let control = control_name(el.CachedControlType().map(|c| c.0).unwrap_or(0));
        let name = el.CachedName().map(|b| b.to_string()).unwrap_or_default();
        let automation_id = el
            .CachedAutomationId()
            .map(|b| b.to_string())
            .unwrap_or_default();
        let rect = el.CachedBoundingRectangle().unwrap_or_default();
        let value = cached_bool(&el, UIA_IsValuePatternAvailablePropertyId);
        Aim {
            control,
            name,
            automation_id,
            rect,
            invoke: cached_bool(&el, UIA_IsInvokePatternAvailablePropertyId),
            toggle: cached_bool(&el, UIA_IsTogglePatternAvailablePropertyId),
            select: cached_bool(&el, UIA_IsSelectionItemPatternAvailablePropertyId),
            expand: cached_bool(&el, UIA_IsExpandCollapsePatternAvailablePropertyId),
            expanded: cached_i32(&el, UIA_ExpandCollapseExpandCollapseStatePropertyId)
                .is_some_and(|s| s == 1 || s == 2),
            writable: value && !cached_bool(&el, UIA_ValueIsReadOnlyPropertyId),
            el,
        }
    }
}

/// Why no element of window `title` is named like `wanted`, with the
/// names there most like it and their refs, so the model can correct the
/// name in one step rather than read the window first.
fn not_named(title: &str, found: &[Aim], wanted: &str) -> String {
    let names: Vec<String> = found.iter().map(|a| a.name.clone()).collect();
    let near = tree_diff::closest(&names, wanted, 5);
    let mut why = format!("nothing in {title:?} has a name or automation id like {wanted:?}");
    if near.is_empty() {
        why.push_str("; take a takeover_snapshot");
        return why;
    }
    let near: Vec<String> = near
        .iter()
        .map(
            |&i| match runtime_id(&found[i].el).filter(|id| !id.is_empty()) {
                Some(id) => format!("{} [{}]", found[i].what(), tree_diff::ref_of(&id)),
                None => found[i].what(),
            },
        )
        .collect();
    why.push_str(&format!(
        ". Closest there: {}. Act by one of these, or take a takeover_snapshot",
        near.join(", ")
    ));
    why
}

fn node_of(el: &IUIAutomationElement, depth: usize, origin: RECT) -> Node {
    unsafe {
        let r = el.CachedBoundingRectangle().unwrap_or_default();
        let mut actions = Vec::new();
        let has = |p| cached_bool(el, p);
        if has(UIA_IsInvokePatternAvailablePropertyId) {
            actions.push("invoke");
        }
        let toggle = has(UIA_IsTogglePatternAvailablePropertyId);
        if toggle {
            actions.push("toggle");
        }
        let select = has(UIA_IsSelectionItemPatternAvailablePropertyId);
        if select {
            actions.push("select");
        }
        let expand = has(UIA_IsExpandCollapsePatternAvailablePropertyId);
        if expand {
            actions.push("expand");
        }
        let value = has(UIA_IsValuePatternAvailablePropertyId);
        if value && !has(UIA_ValueIsReadOnlyPropertyId) {
            actions.push("value");
        }
        let mut state = Vec::new();
        if toggle {
            match cached_i32(el, UIA_ToggleToggleStatePropertyId) {
                Some(1) => state.push("checked"),
                Some(2) => state.push("mixed"),
                _ => state.push("unchecked"),
            }
        }
        if expand {
            match cached_i32(el, UIA_ExpandCollapseExpandCollapseStatePropertyId) {
                Some(0) => state.push("collapsed"),
                Some(1 | 2) => state.push("expanded"),
                _ => {}
            }
        }
        if select && has(UIA_SelectionItemIsSelectedPropertyId) {
            state.push("selected");
        }
        if has(UIA_HasKeyboardFocusPropertyId) {
            state.push("focused");
        }
        if has(UIA_IsOffscreenPropertyId) {
            state.push("offscreen");
        }
        let control = control_name(el.CachedControlType().map(|c| c.0).unwrap_or(0));
        let list = LISTS.contains(&control);
        Node {
            depth,
            control,
            name: el.CachedName().map(|b| b.to_string()).unwrap_or_default(),
            value: if value {
                cached_string(el, UIA_ValueValuePropertyId)
            } else {
                None
            },
            automation_id: el
                .CachedAutomationId()
                .map(|b| b.to_string())
                .unwrap_or_default(),
            enabled: el.CachedIsEnabled().map(|b| b.as_bool()).unwrap_or(true),
            rect: [
                r.left - origin.left,
                r.top - origin.top,
                r.right - r.left,
                r.bottom - r.top,
            ],
            actions,
            state,
            list: None,
            cell: false,
            rows: list
                .then(|| cached_i32(el, UIA_GridRowCountPropertyId))
                .flatten()
                .and_then(|n| u32::try_from(n).ok()),
            view: list
                .then(|| cached_f64(el, UIA_ScrollVerticalViewSizePropertyId))
                .flatten(),
        }
    }
}

/// The runtime id UI Automation gives `el`, from the cache: unique on the
/// desktop while the element lives.
fn runtime_id(el: &IUIAutomationElement) -> Option<Vec<i32>> {
    let v = unsafe { el.GetCachedPropertyValue(UIA_RuntimeIdPropertyId) }.ok()?;
    // SAFETY: the variant is read as the type it says it holds, and the
    // array is copied out before `v` is dropped, which frees it.
    unsafe {
        let raw = &v.Anonymous.Anonymous;
        if raw.vt.0 != VT_ARRAY.0 | VT_I4.0 {
            return None;
        }
        let sa = raw.Anonymous.parray;
        if sa.is_null() {
            return None;
        }
        let lo = SafeArrayGetLBound(sa, 1).ok()?;
        let hi = SafeArrayGetUBound(sa, 1).ok()?;
        let mut data = std::ptr::null_mut();
        SafeArrayAccessData(sa, &mut data).ok()?;
        let n = usize::try_from(hi - lo + 1).unwrap_or(0);
        let id = if data.is_null() {
            Vec::new()
        } else {
            std::slice::from_raw_parts(data as *const i32, n).to_vec()
        };
        let _ = SafeArrayUnaccessData(sa);
        Some(id)
    }
}

/// What holds rows: a list, a table, a tree.
const LISTS: [&str; 4] = ["List", "DataGrid", "Tree", "Table"];

/// What a row of one is.
const ROWS: [&str; 3] = ["ListItem", "DataItem", "TreeItem"];

fn cached_f64(el: &IUIAutomationElement, p: UIA_PROPERTY_ID) -> Option<f64> {
    unsafe { el.GetCachedPropertyValue(p) }
        .ok()
        .and_then(|v: VARIANT| f64::try_from(&v).ok())
}

/// The cached children of `el` into `read`, each with its element and its
/// ref. `place` is where `el` is in the tree, for an element that gives no
/// runtime id; `list` is the place in the read of the list `el` is in, and
/// `in_row` says `el` is a row or inside one.
fn walk(
    el: &IUIAutomationElement,
    depth: usize,
    place: &str,
    read: &mut Tree,
    list: Option<usize>,
    in_row: bool,
) {
    let Ok(kids) = (unsafe { el.GetCachedChildren() }) else {
        return;
    };
    let n = unsafe { kids.Length() }.unwrap_or(0);
    for i in 0..n {
        if read.nodes.len() >= MOST_ELEMENTS {
            read.more = true;
            return;
        }
        let Ok(kid) = (unsafe { kids.GetElement(i) }) else {
            continue;
        };
        let mut node = node_of(&kid, depth, read.origin);
        let row = ROWS.contains(&node.control);
        if row {
            node.list = list;
        } else {
            node.cell = in_row;
        }
        let inner = if LISTS.contains(&node.control) {
            Some(read.nodes.len())
        } else {
            list
        };
        let here = format!("{place}/{i}{}", node.control);
        let r = match runtime_id(&kid) {
            Some(id) if !id.is_empty() => tree_diff::ref_of(&id),
            _ => tree_diff::ref_of_place(&format!("{here} {:?}", node.name)),
        };
        read.nodes.push(node);
        read.refs.push(r);
        read.elements.push(kid.clone());
        walk(&kid, depth + 1, &here, read, inner, in_row || row);
    }
}

/// Whether window `h` at `at` shows whole on the screen: it is the window
/// in front, and at none of a grid of points over it is there a window of
/// another process. The error says what is in the way.
unsafe fn shows_whole(h: HWND, at: RECT) -> Result<(), String> {
    if GetForegroundWindow() != h {
        return Err("it is not the window in front".into());
    }
    let mut pid = 0;
    GetWindowThreadProcessId(h, Some(&mut pid));
    for (x, y) in probe_points(at) {
        let under = WindowFromPoint(POINT { x, y });
        let top = GetAncestor(under, GA_ROOT);
        let mut theirs = 0;
        GetWindowThreadProcessId(top, Some(&mut theirs));
        if covered(!under.is_invalid(), theirs, pid) {
            return Err(if under.is_invalid() {
                "part of it is off the screen".to_string()
            } else {
                let c = info(top.0 as isize);
                format!("{:?} ({}) covers part of it", c.title, c.exe)
            });
        }
    }
    Ok(())
}

/// The window's pixels, as Windows draws it even when covered: 32 bit BGR
/// rows, top first. A window Windows will not draw for this process (one
/// run as administrator) is copied off the screen at `at` instead, which
/// the second value says, and only when [`shows_whole`] finds nothing of
/// another program over it.
unsafe fn print(h: HWND, at: RECT) -> Result<(Vec<u8>, bool), String> {
    let (width, height) = (at.right - at.left, at.bottom - at.top);
    let screen = GetDC(None);
    let dc = CreateCompatibleDC(Some(screen));
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits = std::ptr::null_mut();
    let result = match CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
        Ok(dib) => {
            let old = SelectObject(dc, dib.into());
            // 2 is PW_RENDERFULLCONTENT, which draws what DirectX and
            // composition put in the window too; the crate has no name for it.
            let drawn = PrintWindow(h, dc, PRINT_WINDOW_FLAGS(2)).as_bool();
            // The screen there shows whatever is on top, and the human
            // let the session see this one program.
            let whole = if drawn { Ok(()) } else { shows_whole(h, at) };
            let copied = !drawn
                && whole.is_ok()
                && BitBlt(
                    dc,
                    0,
                    0,
                    width,
                    height,
                    Some(screen),
                    at.left,
                    at.top,
                    SRCCOPY,
                )
                .is_ok();
            let len = width as usize * height as usize * 4;
            let pixels = std::slice::from_raw_parts(bits as *const u8, len).to_vec();
            SelectObject(dc, old);
            let _ = DeleteObject(dib.into());
            match whole {
                Ok(()) if drawn || copied => Ok((pixels, copied)),
                Ok(()) => Err("Windows could not draw the window".to_string()),
                Err(why) => Err(format!(
                    "Windows would not draw this window for the agent, and it can not be \
                     copied off the screen either: {why}, and the copy would show other \
                     programs. takeover_snapshot still reads the window"
                )),
            }
        }
        Err(e) => Err(win_err(e)),
    };
    let _ = DeleteDC(dc);
    ReleaseDC(None, screen);
    result
}

/// `pixels` as a PNG, cut to `part` and no wider than [`FRAME_WIDTH`].
unsafe fn encode(
    pixels: &[u8],
    width: u32,
    height: u32,
    part: Option<[i32; 4]>,
) -> windows::core::Result<Vec<u8>> {
    let wic: IWICImagingFactory =
        CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
    let bitmap = wic.CreateBitmapFromMemory(
        width,
        height,
        &GUID_WICPixelFormat32bppBGR,
        width * 4,
        pixels,
    )?;
    let mut source: IWICBitmapSource = bitmap.cast()?;
    let (mut w, mut h) = (width, height);
    if let Some([x, y, cw, ch]) = part {
        let clipper = wic.CreateBitmapClipper()?;
        let r = WICRect {
            X: x,
            Y: y,
            Width: cw,
            Height: ch,
        };
        clipper.Initialize(&source, &r)?;
        source = clipper.cast()?;
        (w, h) = (cw as u32, ch as u32);
    }
    let (fw, fh) = share::scaled(w, h, Some(FRAME_WIDTH));
    if (fw, fh) != (w, h) {
        let scaler = wic.CreateBitmapScaler()?;
        scaler.Initialize(&source, fw, fh, WICBitmapInterpolationModeFant)?;
        source = scaler.cast()?;
    }
    let stream = SHCreateMemStream(None).ok_or_else(|| windows::core::Error::from(HRESULT(-1)))?;
    let encoder = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
    encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
    let mut frame = None;
    encoder.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
    let frame = frame.ok_or_else(|| windows::core::Error::from(HRESULT(-1)))?;
    frame.Initialize(None)?;
    frame.WriteSource(&source, std::ptr::null())?;
    frame.Commit()?;
    encoder.Commit()?;
    let mut size = 0u64;
    stream.Seek(0, STREAM_SEEK_END, Some(&mut size))?;
    stream.Seek(0, STREAM_SEEK_SET, None)?;
    let mut out = vec![0u8; size as usize];
    let mut read = 0u32;
    stream
        .Read(out.as_mut_ptr() as *mut _, size as u32, Some(&mut read))
        .ok()?;
    out.truncate(read as usize);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_on_never_replaces_what_the_field_selected() {
        let key = |left, ends, sel| caret_back(left, ends, sel).map(|(m, k)| (m.len(), k));
        // The keyboard never left and nothing is selected: the caret stays.
        assert_eq!(key(false, false, Some(false)), None);
        assert_eq!(key(false, false, None), None);
        // Selected as it got the keyboard, or by the human in between.
        assert_eq!(key(true, false, Some(true)), Some((0, 0x27)));
        assert_eq!(key(false, false, Some(true)), Some((0, 0x27)));
        assert_eq!(key(true, false, Some(false)), None);
        // It does not say what is selected.
        assert_eq!(key(true, false, None), Some((0, 0x23)));
        assert_eq!(key(true, true, Some(true)), Some((1, 0x23)));
    }

    #[test]
    fn a_drag_point_of_the_picture_is_found_in_the_window() {
        let rect = |w, h| RECT {
            left: 100,
            top: 50,
            right: 100 + w,
            bottom: 50 + h,
        };
        // Shown whole: the picture's pixels are the window's.
        assert_eq!(picture_to_window(rect(800, 600), (10, 20)), Some((10, 20)));
        assert_eq!(picture_to_window(rect(800, 600), (800, 20)), None);
        // Wider than the picture: scaled back up.
        let wide = rect(3200, 1800);
        assert_eq!(picture_to_window(wide, (800, 450)), Some((1600, 900)));
        assert_eq!(picture_to_window(wide, (1599, 899)), Some((3198, 1798)));
        assert_eq!(picture_to_window(wide, (1600, 10)), None);
        assert_eq!(picture_to_window(rect(0, 0), (0, 0)), None);
    }

    fn win(hwnd: isize, title: &str, exe: &str) -> Window {
        Window {
            hwnd,
            title: title.into(),
            exe: exe.into(),
            path: format!(r"C:\Program Files\{exe}"),
            pid: 7,
            owner: None,
            class: String::new(),
        }
    }

    #[test]
    fn the_keyboard_goes_back_only_to_the_human_s_own_window() {
        let stage = Some((10, 1, "HoradricTerminal"));
        // The action left the program in front: the keyboard goes back.
        assert!(give_back(stage, true, 7, Some((20, 7))));
        assert!(give_back(stage, true, 7, None));
        // A dialog of the program took the front: back all the same.
        assert!(give_back(stage, true, 7, Some((21, 7))));
        // Already back, or the human went elsewhere meanwhile.
        assert!(!give_back(stage, true, 7, Some((10, 1))));
        assert!(!give_back(stage, true, 7, Some((30, 4))));
        // The human was in the program, or nothing was in front.
        assert!(!give_back(Some((20, 7, "Notepad")), true, 7, Some((20, 7))));
        assert!(!give_back(None, true, 7, Some((20, 7))));
        assert!(!give_back(Some((0, 1, "")), true, 7, Some((20, 7))));
        // Gone, or an overlay that never takes the keyboard.
        assert!(!give_back(stage, false, 7, Some((20, 7))));
        assert!(!give_back(
            Some((10, 1, "HoradricGhost")),
            true,
            7,
            Some((20, 7))
        ));
    }

    #[test]
    fn the_answer_says_where_the_focus_went() {
        assert_eq!(
            given_back_text("Horadric", true),
            " Focus was given back to \"Horadric\"."
        );
        assert!(given_back_text("Horadric", false).contains("keeps the keyboard"));
    }

    #[test]
    fn edit_fields_are_told_by_control_or_class() {
        assert!(is_edit("Edit", ""));
        assert!(is_edit("Pane", "WindowsForms10.EDIT.app.0.141b42a_r9_ad1"));
        assert!(is_edit("Document", "RichEdit20W"));
        assert!(!is_edit("List", "SysListView32"));
    }

    #[test]
    fn an_empty_value_answers_only_for_an_edit_field() {
        assert!(read_counts("", true));
        assert!(read_counts("42", false));
        assert!(!read_counts("  ", false));
    }

    #[test]
    fn a_wait_in_a_program_looks_only_at_its_windows() {
        let mut other = win(2, "Synchronization", "AcmeStudio.exe");
        other.pid = 9;
        let all = vec![win(1, "Ghost target", "python.exe"), other];
        assert_eq!(wait_titles(all.clone(), Some(7)), vec!["Ghost target"]);
        assert_eq!(
            wait_titles(all.clone(), None),
            vec!["Ghost target", "Synchronization"]
        );
        assert!(wait_titles(all, Some(3)).is_empty());
    }

    #[test]
    fn a_wait_is_short_unless_asked_or_set_longer() {
        assert_eq!(wait_limit(None, None), Duration::from_secs(10));
        assert_eq!(wait_limit(None, Some(" 25000 ")), Duration::from_secs(25));
        assert_eq!(wait_limit(None, Some("soon")), Duration::from_secs(10));
        assert_eq!(
            wait_limit(Some(3000), Some("25000")),
            Duration::from_secs(3)
        );
        assert_eq!(wait_limit(Some(10), None), Duration::from_millis(100));
        assert_eq!(wait_limit(Some(600_000), None), Duration::from_secs(60));
    }

    #[test]
    fn a_wait_says_what_it_waited_for() {
        let u = Until {
            appears: Some("Open".into()),
            quiet_ms: Some(800),
            ..Until::default()
        };
        assert_eq!(
            waited_for(&u),
            "a window titled like \"Open\" or 800 ms of quiet"
        );
    }

    #[test]
    fn typed_text_is_checked_against_the_field() {
        let path = r"C:\Proj\PLC.smc2";
        assert_eq!(landed(path, Some(path.into())), Landed::Holds(path.into()));
        assert_eq!(
            landed("10.0.0.5", Some("IP: 10.0.0.5".into())),
            Landed::Holds("IP: 10.0.0.5".into())
        );
        assert_eq!(
            landed("a\nb", Some("A\r\nB".into())),
            Landed::Holds("A\r\nB".into())
        );
        assert_eq!(landed(path, Some("".into())), Landed::Elsewhere("".into()));
        assert_eq!(landed(path, None), Landed::Unknown);
        assert!(landed_text(&Landed::Holds("x".into()), true).contains("when Enter"));
        assert!(landed_text(&Landed::Elsewhere("".into()), false).contains("not what was typed"));
    }

    #[test]
    fn read_text_is_cut_and_says_how_much() {
        assert_eq!(
            text_answer("a\r\nb", "by copying"),
            "Read by copying, 3 characters:\na\nb"
        );
        let long = "x".repeat(TEXT_MOST + 5);
        let said = text_answer(&long, "by copying");
        assert!(said.starts_with(&format!(
            "Read by copying, {} characters, the first",
            TEXT_MOST + 5
        )));
        assert_eq!(said.chars().filter(|&c| c == 'x').count(), TEXT_MOST);
    }

    #[test]
    fn risky_words_are_found_in_any_case_and_language() {
        assert!(looks_risky(&["Transfer to Controller"]));
        assert!(looks_risky(&["OK", "Change to RUN mode?"]));
        assert!(looks_risky(&["Synchronization"]));
        assert!(looks_risky(&["Overfør til PLC"]));
        assert!(looks_risky(&["SLET"]));
        assert!(looks_risky(&["", "Set/Reset"]));
        assert!(!looks_risky(&["OK", "Cancel", "Watch Tab 1"]));
        assert!(!looks_risky(&[]));
        for risky in [
            "Remove",
            "Erase all",
            "Format",
            "Upload to device",
            "Send",
            "Stop",
            "Save",
            "Apply",
            "Discard changes",
            "Uninstall",
            "Overwrite",
            "Gem",
            "Fjern",
            "Slet alt",
            "Overskriv",
            "Send nu",
            "Nulstil",
        ] {
            assert!(looks_risky(&[risky]), "{risky}");
        }
        // The access key's mark hides no word, wherever it stands.
        assert!(looks_risky(&["&Save"]));
        assert!(looks_risky(&["Sa&ve"]));
        assert!(looks_risky(&["De&lete"]));
        assert!(looks_risky(&["_Apply"]));
        // A word that only holds one of the short ones is not it.
        for harmless in [
            "Sender",
            "Information",
            "Stopwatch",
            "Saved searches",
            "Appliance",
            "Gemt",
            "Fjernskrivebord",
            "Formatted text",
        ] {
            assert!(!looks_risky(&[harmless]), "{harmless}");
        }
        // The long ones count inside a word too, as they did.
        assert!(looks_risky(&["Removed items"]));
        assert_eq!(risky_word("btnSendNow", &[]), Some("send"));
        assert_eq!(risky_word("Save As", &["save", "gem"]), None);
        assert_eq!(
            risky_word("Save and apply", &["save", "gem"]),
            Some("apply")
        );
        assert_eq!(
            words("btnSaveAll_2 &Now"),
            ["btn", "save", "all", "2", "now"]
        );
    }

    #[test]
    fn the_allow_body_names_the_program_the_action_and_where_it_lands() {
        let w = win(66, "Proj - Acme Studio", "AcmeStudio.exe");
        assert_eq!(
            allow_body(
                &w,
                "operate",
                "click Button \"Transfer\"",
                true,
                Some((-1200, 340)),
                "Send the fix to the PLC"
            ),
            json!({
                "op": "desktop.allow",
                "window": {
                    "hwnd": 66,
                    "title": "Proj - Acme Studio",
                    "exe": "AcmeStudio.exe",
                    "path": r"C:\Program Files\AcmeStudio.exe",
                    "pid": 7,
                },
                "action": "operate",
                "what": "click Button \"Transfer\"",
                "risky": true,
                "point": { "x": -1200, "y": 340 },
                "reason": "Send the fix to the PLC",
            })
        );
        let seeing = allow_body(&w, "see", "look", false, None, "");
        assert_eq!(seeing["point"], Value::Null);
        assert_eq!(seeing["reason"], "");
        // The watcher's re-check says so, and a no is the watcher's no.
        let mut sent = Value::Null;
        let mut app = |body: Value| {
            sent = body;
            Ok(json!({ "error": "gone" }))
        };
        assert!(recheck(&mut app, &w, "keep reading").is_err());
        assert_eq!(sent["recheck"], true);
        assert_eq!(sent["action"], "see");
    }

    #[test]
    fn a_file_dialog_s_name_box_is_told_by_its_name() {
        assert!(file_name_field("ComboBox", "File name:"));
        assert!(file_name_field("Edit", "File name:"));
        assert!(file_name_field("Edit", "File &name:"));
        assert!(file_name_field("Edit", " Filnavn: "));
        assert!(!file_name_field("Text", "File name:"));
        assert!(!file_name_field("Button", "File name:"));
        assert!(!file_name_field("Edit", "File name filter"));
        assert!(!file_name_field("Edit", "Controller name:"));
    }

    #[test]
    fn enter_confirms_a_dialog_but_not_a_file_dialog() {
        assert!(enter_confirms(true, false));
        assert!(!enter_confirms(true, true));
        assert!(!enter_confirms(false, false));
        // A file dialog still confirms nothing by Enter, but Delete in its
        // file list is risky all the same.
        let k = |s: &str| parse_key(s).unwrap();
        assert!(key_risk(&k("Enter"), true, true, "Edit").is_none());
        assert!(key_risk(&k("Enter"), true, false, "Edit").is_some());
        assert!(key_risk(&k("Delete"), true, true, "List").is_some());
    }

    /// A scene with nothing risky in it but what the test puts there.
    fn scene<'a>(title: &'a str, dialog: bool, said: &'a Said, target: Target<'a>) -> Scene<'a> {
        Scene {
            title,
            dialog,
            said,
            target,
            elevated: false,
        }
    }

    fn target<'a>(control: &'a str, name: &'a str, automation_id: &'a str) -> Target<'a> {
        Target {
            control,
            name,
            automation_id,
        }
    }

    #[test]
    fn typing_a_path_into_a_file_dialog_is_not_risky_by_itself() {
        let said = Said {
            file_dialog: true,
            ..Said::default()
        };
        let name_box = target("ComboBox", "File name:", "1148");
        let typing = Doing::Type {
            submit: true,
            text: "",
        };
        assert_eq!(risk(typing, &scene("Export", true, &said, name_box)), None);
        // A file dialog calling itself Save is no reason either, on its
        // title or its button, but a click on that button is.
        assert_eq!(risk(typing, &scene("Save As", true, &said, name_box)), None);
        assert_eq!(risk(typing, &scene("Gem som", true, &said, name_box)), None);
        let save = target("Button", "&Save", "1");
        assert!(risk(Doing::Click, &scene("Save As", true, &said, save)).is_some());
        // Its title is still judged by every other word.
        let over = scene("Overwrite project", true, &said, name_box);
        assert!(risk(typing, &over).is_some());
        // In any other field of it, Enter confirms as in any dialog.
        let search = target("Edit", "Search", "");
        assert!(risk(typing, &scene("Export", true, &said, search)).is_some());
        let no_enter = Doing::Type {
            submit: false,
            text: "",
        };
        assert_eq!(risk(no_enter, &scene("Export", true, &said, search)), None);
        // In a program that runs as administrator a file dialog excuses
        // nothing: a name typed there, or Enter, can start a program with
        // its rights.
        let elevated = Scene {
            elevated: true,
            ..scene("Export", true, &said, name_box)
        };
        assert!(risk(typing, &elevated).is_some());
        assert_eq!(risk(no_enter, &elevated), None);
        let enter = parse_key("Enter").unwrap();
        let press = Doing::Press {
            chord: &enter,
            key: "Enter",
        };
        assert!(risk(press, &elevated).is_some());
        assert_eq!(risk(press, &scene("Export", true, &said, name_box)), None);
        // A dialog that asks about a transfer is risky whatever is clicked.
        let said = Said {
            texts: vec!["Transfer to the Controller?".into()],
            ..Said::default()
        };
        let yes = target("Button", "Yes", "6");
        let why = risk(Doing::Click, &scene("Acme Studio", true, &said, yes));
        assert!(why.is_some_and(|w| w.contains("transfer")));
    }

    #[test]
    fn what_is_typed_where_a_line_starts_a_program_is_judged_whole() {
        // A path counts where it starts something, a command anywhere it
        // is judged.
        assert!(typed_risk(r"C:\Windows\System32", true).is_some());
        assert!(typed_risk(r"\\server\share", true).is_some());
        assert_eq!(typed_risk(r"C:\Proj\PLC.smc2", false), None);
        for line in [
            "cmd /c del x",
            "PowerShell -enc AAAA",
            "setup.EXE",
            "a && b",
            "%TEMP%",
            "shell:startup",
        ] {
            assert!(typed_risk(line, false).is_some(), "{line}");
        }
        // Words that only hold a command's name are not one.
        assert_eq!(typed_risk("command center", true), None);
        assert_eq!(typed_risk("report 2026", true), None);
        assert!(run_box("Run", true) && run_box(" kør ", true));
        assert!(!run_box("Run", false) && !run_box("Run report", true));

        let said = Said {
            file_dialog: true,
            ..Said::default()
        };
        let name_box = target("ComboBox", "File name:", "1148");
        let typing = |text| Doing::Type {
            submit: false,
            text,
        };
        let export = scene("Export", true, &said, name_box);
        // A path into a file dialog picks a file, a program typed there
        // is asked, and the text past the short line is judged too.
        assert_eq!(risk(typing(r"C:\Proj\out.csv"), &export), None);
        let long = format!("{}notes.txt && evil.exe", "x".repeat(80));
        assert!(risk(typing(&long), &export).is_some());
        // In the Run box a path is a program started.
        let none = Said::default();
        let run = scene("Run", true, &none, target("ComboBox", "Open:", ""));
        assert!(risk(typing(r"C:\Proj"), &run).is_some());
        // Elsewhere what is typed is only text.
        let field = target("Edit", "Notes", "");
        let notes = scene("Watch", false, &none, field);
        assert_eq!(risk(typing("cmd.exe"), &notes), None);
    }

    #[test]
    fn nothing_risky_is_found_where_nothing_is() {
        let said = Said::default();
        let ok = target("Button", "OK", "btnOk");
        assert_eq!(risk(Doing::Click, &scene("Watch", false, &said, ok)), None);
        let field = target("Edit", "Name", "txtName");
        let typing = Doing::Type {
            submit: true,
            text: "",
        };
        assert_eq!(risk(typing, &scene("Watch", false, &said, field)), None);
        let k = parse_key("Down").unwrap();
        let down = Doing::Press {
            chord: &k,
            key: "Down",
        };
        assert_eq!(risk(down, &scene("Watch", true, &said, field)), None);
    }

    #[test]
    fn an_element_is_judged_by_its_automation_id_too() {
        // The agent may aim by the id, and a program in another language
        // keeps its ids.
        let said = Said::default();
        let by_id = target("Button", "Ja", "btnDeleteAll");
        let why = risk(Doing::Click, &scene("Projekt", false, &said, by_id));
        assert!(why.is_some_and(|w| w.contains("automation id")));
        let saves = target("Button", "", "SaveButton");
        assert!(risk(Doing::Click, &scene("Projekt", false, &said, saves)).is_some());
        let plain = target("Button", "Ja", "btnYes");
        assert_eq!(
            risk(Doing::Click, &scene("Projekt", false, &said, plain)),
            None
        );
    }

    #[test]
    fn a_small_dialog_is_judged_by_its_buttons_and_a_large_one_by_its_title() {
        // "Do you want to keep your changes?" says nothing risky, but
        // what it offers does, whichever button is clicked.
        let small = said_from(&[
            ("Text", "Do you want to keep your changes?"),
            ("Button", "&Save"),
            ("Button", "Do&n't Save"),
            ("Button", "Cancel"),
        ]);
        assert_eq!(small.buttons.len(), 3);
        assert_eq!(small.texts, vec!["Do you want to keep your changes?"]);
        let cancel = target("Button", "Cancel", "2");
        let why = risk(Doing::Click, &scene("Editor", true, &small, cancel));
        assert!(why.is_some_and(|w| w.contains("button")));
        // A large one is not read for text or buttons, only told apart
        // as a file dialog.
        let mut many: Vec<(&str, &str)> = vec![("Button", "Delete"); SMALL_DIALOG];
        many.push(("Edit", "File name:"));
        let large = said_from(&many);
        assert!(large.buttons.is_empty() && large.texts.is_empty());
        assert!(large.file_dialog);
        let plain = said_from(&vec![("Button", "Delete"); SMALL_DIALOG]);
        assert_eq!(
            risk(Doing::Click, &scene("Options", true, &plain, cancel)),
            None
        );
        // Its title and the element aimed at are judged all the same.
        assert!(risk(Doing::Click, &scene("Reset options", true, &plain, cancel)).is_some());
        let apply = target("Button", "Apply", "");
        assert!(risk(Doing::Click, &scene("Options", true, &plain, apply)).is_some());
    }

    #[test]
    fn a_dialog_that_could_not_be_read_is_not_taken_for_harmless() {
        let unread = Said {
            unread: true,
            ..Said::default()
        };
        let ok = target("Button", "OK", "1");
        assert!(risk(Doing::Click, &scene("Studio", true, &unread, ok)).is_some());
    }

    #[test]
    fn line_breaks_and_tabs_are_not_typed_as_keys_outside_a_document() {
        // Typed as keys, a line break is Enter and a tab leaves the field.
        let no = typed_refusal("MyVar\n", true, "Edit").unwrap();
        assert!(no.contains("a line break") && no.contains("submit"), "{no}");
        assert!(typed_refusal("a\tb", true, "Custom")
            .unwrap()
            .contains("a tab"));
        assert!(typed_refusal("a\tb\r\nc", true, "Pane")
            .unwrap()
            .contains("line breaks and tabs"));
        // A document keeps them as text, and so does a value that is set.
        assert_eq!(typed_refusal("a\n\tb", true, "Document"), None);
        assert_eq!(typed_refusal("a\n\tb", false, "Edit"), None);
        assert_eq!(typed_refusal("plain text", true, "Edit"), None);
    }

    #[test]
    fn typing_that_stopped_says_how_far_it_got() {
        let said = typed_short(40, 95, "\"Update\" (updater.exe) took the front");
        assert!(said.contains("after 40 of 95 characters"), "{said}");
        assert!(said.contains("updater.exe"), "{said}");
        assert!(said.contains("Enter was not pressed"), "{said}");
    }

    #[test]
    fn reading_clicks_only_into_what_holds_text() {
        assert!(click_to_read("Pane", false, false));
        assert!(click_to_read("Document", false, false));
        assert!(click_to_read("DataGrid", false, false));
        assert!(!click_to_read("Button", true, false));
        assert!(!click_to_read("Button", false, false));
        assert!(!click_to_read("MenuItem", false, false));
        assert!(!click_to_read("Hyperlink", false, false));
        assert!(!click_to_read("CheckBox", false, true));
        // A pane that says it can be invoked is not only a pane.
        assert!(!click_to_read("Pane", true, false));
        assert!(!click_to_read("Custom", false, true));
    }

    #[test]
    fn only_plain_text_on_the_clipboard_can_be_put_back() {
        let f = |id: u32, name: &str| (id, name.to_string());
        assert_eq!(clip_other(&[]), None);
        let text = [f(13, ""), f(16, ""), f(1, ""), f(7, "")];
        assert_eq!(clip_other(&text), None);
        // A password manager's marks go with the text and are kept.
        let secret = [
            f(13, ""),
            f(49500, "ExcludeClipboardContentFromMonitorProcessing"),
            f(49501, "CanIncludeInClipboardHistory"),
            f(49502, "CanUploadToCloudClipboard"),
        ];
        assert_eq!(clip_other(&secret), None);
        assert_eq!(clip_other(&[f(8, ""), f(17, "")]).unwrap(), "a picture");
        assert_eq!(clip_other(&[f(15, "")]).unwrap(), "files");
        let rich = [f(13, ""), f(49400, "HTML Format")];
        assert!(clip_other(&rich).unwrap().contains("HTML Format"));
        assert!(clip_other(&[f(0x0200, "")]).unwrap().contains("format 512"));
    }

    #[test]
    fn the_first_question_is_in_the_agent_s_own_words() {
        assert_eq!(wanted(&json!({ "ref": "e12" })), "element e12");
        assert_eq!(
            wanted(&json!({ "name": "Transfer" })),
            "the element named \"Transfer\""
        );
        assert_eq!(wanted(&json!({})), "what has the keyboard");
    }

    #[test]
    fn a_window_is_looked_at_all_over_for_what_covers_it() {
        let r = RECT {
            left: 100,
            top: 200,
            right: 600,
            bottom: 300,
        };
        let points = probe_points(r);
        assert_eq!(points.len(), 25);
        assert_eq!(points[0], (150, 210));
        assert_eq!(points[24], (550, 290));
        assert!(points
            .iter()
            .all(|(x, y)| (100..600).contains(x) && (200..300).contains(y)));
    }

    #[test]
    fn an_act_is_sent_in_parts_beside_the_sentence() {
        let w = win(5, "Import solution", "AcmeStudio.exe");
        let said = Said {
            texts: vec!["Replace?".into()],
            file_dialog: true,
            ..Said::default()
        };
        let act = act_of(Kind::Press, &w, &said, "", "File name:", "Enter");
        assert_eq!(
            act_json(&act),
            json!({
                "kind": "press",
                "window": "Import solution",
                "control": "",
                "name": "File name:",
                "key": "Enter",
                "texts": ["Replace?"],
                "typed": "",
            })
        );
        let mut sent = Value::Null;
        let mut app = |body: Value| {
            sent = body;
            Ok(json!({ "allowed": true }))
        };
        assert!(allow_act(&mut app, &w, "press Enter", false, &act, None, "", false).is_ok());
        assert_eq!(sent["action"], "operate");
        assert_eq!(sent["act"]["kind"], "press");
    }

    #[test]
    fn allow_needs_the_app_to_say_allowed() {
        let w = win(1, "A", "a.exe");
        let mut yes = |_: Value| Ok(json!({ "allowed": true }));
        assert!(allow(&mut yes, &w, "see", "look", false, None, "").is_ok());
        let mut silent = |_: Value| Ok(json!({}));
        assert!(allow(&mut silent, &w, "see", "look", false, None, "").is_err());
        let mut no = |_: Value| Err("the user said no".to_string());
        assert_eq!(
            allow(&mut no, &w, "see", "look", false, None, ""),
            Err("the user said no".to_string())
        );
    }

    #[test]
    fn the_done_body_says_how_it_went_in_one_line() {
        let w = win(66, "Proj", "AcmeStudio.exe");
        assert_eq!(
            done_body(
                &w,
                "press Enter in \"Proj\"",
                false,
                "the window\nwould not come forward"
            ),
            json!({
                "op": "desktop.done",
                "window": {
                    "hwnd": 66,
                    "title": "Proj",
                    "exe": "AcmeStudio.exe",
                    "path": r"C:\Program Files\AcmeStudio.exe",
                    "pid": 7,
                },
                "what": "press Enter in \"Proj\"",
                "ok": false,
                "outcome": "the window would not come forward",
            })
        );
        let long = "x".repeat(500);
        let cut = done_body(&w, "look", true, &long);
        assert_eq!(cut["outcome"].as_str().unwrap().chars().count(), 160);
    }

    #[test]
    fn a_report_tells_the_app_and_keeps_the_result() {
        let w = win(1, "A", "a.exe");
        let mut told = Vec::new();
        let mut app = |body: Value| {
            told.push(body);
            Err("an old Horadric knows no desktop.done".to_string())
        };
        let content = vec![json!({ "type": "text", "text": "hi" })];
        assert_eq!(
            report(
                &mut app,
                &w,
                "click",
                Ok((content.clone(), "Clicked.".into()))
            ),
            Ok(content)
        );
        assert_eq!(
            report(&mut app, &w, "click", Err("covered".into())),
            Err("covered".to_string())
        );
        assert_eq!(told.len(), 2);
        assert_eq!(told[0]["op"], "desktop.done");
        assert_eq!(told[0]["ok"], true);
        assert_eq!(told[0]["outcome"], "Clicked.");
        assert_eq!(told[1]["ok"], false);
        assert_eq!(told[1]["outcome"], "covered");
    }

    #[test]
    fn a_rectangle_has_a_middle_unless_it_is_empty() {
        assert_eq!(centre(0, 0, 100, 50), Some((50, 25)));
        assert_eq!(centre(-1920, -200, -1820, -100), Some((-1870, -150)));
        assert_eq!(centre(10, 10, 10, 40), None);
        assert_eq!(centre(10, 40, 30, 20), None);
    }

    #[test]
    fn windows_are_picked_by_id_title_then_program() {
        let list = [
            win(10, "Untitled - Notepad", "notepad.exe"),
            win(20, "Notepad", "other.exe"),
            win(30, "Proj", "AcmeStudio.exe"),
        ];
        assert_eq!(pick_window(&list, "30").unwrap().hwnd, 30);
        assert!(pick_window(&list, "31").is_none());
        assert_eq!(pick_window(&list, "notepad").unwrap().hwnd, 20);
        assert_eq!(pick_window(&list, "UNTITLED").unwrap().hwnd, 10);
        assert_eq!(pick_window(&list, "acme").unwrap().hwnd, 30);
        assert!(pick_window(&list, "  ").is_none());
    }

    #[test]
    fn a_click_is_real_unless_the_element_only_expands() {
        assert_eq!(click_way(true, false, true), ClickWay::Real);
        assert_eq!(click_way(true, true, true), ClickWay::Expand);
        assert_eq!(click_way(true, true, false), ClickWay::Expand);
        assert_eq!(click_way(true, false, false), ClickWay::Nowhere);
        // A right or double click is always a real one.
        assert_eq!(click_way(false, true, true), ClickWay::Real);
        assert_eq!(click_way(false, true, false), ClickWay::Nowhere);
    }

    #[test]
    fn a_rectangle_has_a_place_only_with_room() {
        let r = |left, top, right, bottom| RECT {
            left,
            top,
            right,
            bottom,
        };
        assert!(has_place(r(10, 10, 20, 30)));
        assert!(!has_place(r(10, 10, 10, 30)));
        assert!(!has_place(r(0, 0, 0, 0)));
        assert!(!has_place(r(20, 10, 10, 30)));
    }

    #[test]
    fn a_click_point_is_covered_by_any_other_program() {
        assert!(!covered(true, 7, 7));
        assert!(covered(true, 8, 7));
        assert!(covered(false, 7, 7));
    }

    #[test]
    fn an_error_without_a_message_says_its_code() {
        assert_eq!(
            error_reason(0x8000_4005, " Unspecified error "),
            "Unspecified error"
        );
        assert_eq!(
            error_reason(0x8013_1505, ""),
            "UI Automation timed out: the program did not answer (0x80131505)"
        );
        assert_eq!(
            error_reason(0x1234_5678, ""),
            "Windows gave no reason (0x12345678)"
        );
    }

    #[test]
    fn the_window_list_notes_dialogs() {
        let mut d = win(2, "Confirm", "a.exe");
        d.owner = Some(1);
        let open = |_: &Window| Reach::Open;
        let all = |_: &Window| true;
        let t = windows_text(&[win(1, "Main", "a.exe"), d.clone()], open, all);
        assert!(t.contains("- id=1 \"Main\" a.exe pid 7\n"), "{t}");
        assert!(
            t.ends_with("- id=2 \"Confirm\" a.exe pid 7 (dialog of id=1)"),
            "{t}"
        );
        assert!(windows_text(&[], open, all).contains("No windows"));
        let above = |w: &Window| {
            if w.hwnd == 2 {
                Reach::Above
            } else {
                Reach::Open
            }
        };
        let admin = windows_text(&[win(1, "Main", "a.exe"), d], above, all);
        assert!(admin.contains("- id=1 \"Main\" a.exe pid 7\n"), "{admin}");
        assert!(
            admin.contains("(dialog of id=1) (as administrator)\n"),
            "{admin}"
        );
        assert!(!admin.contains("Out of reach means"), "{admin}");
        assert!(admin.ends_with("let the helper run as administrator."));
        let unsure = windows_text(&[win(3, "Service", "?")], |_| Reach::Unsure, all);
        assert!(
            unsure.contains("\"Service\" ? pid 7 (out of reach)\n"),
            "{unsure}"
        );
        assert!(!unsure.contains("(as administrator)"), "{unsure}");
        assert!(unsure.contains("Out of reach means"), "{unsure}");
        let system = windows_text(&[win(4, "Svc", "svc.exe")], |_| Reach::Beyond, all);
        assert!(
            system.ends_with("(above administrator, beyond reach)"),
            "{system}"
        );
        assert!(!system.contains("helper"), "{system}");
    }

    #[test]
    fn the_window_list_cuts_the_titles_of_programs_not_let_into() {
        let mail = win(
            1,
            "Re: the offer we must not lose, from the board - Mail",
            "mail.exe",
        );
        let mut ours = win(
            2,
            "A project with a long name that is ours to see - Studio",
            "s.exe",
        );
        ours.pid = 9;
        let t = windows_text(&[mail, ours], |_| Reach::Open, |w| w.pid == 9);
        assert!(
            t.contains("- id=1 \"Re: the offer we must not lose, from ...\" mail.exe"),
            "{t}"
        );
        assert!(
            t.contains("\"A project with a long name that is ours to see - Studio\""),
            "{t}"
        );
    }

    #[test]
    fn only_a_higher_level_walls_off_and_an_unread_one_is_unsure() {
        use Integrity::*;
        let (medium, high, system) = (Level(0x2000), Level(0x3000), Level(0x4000));
        assert_eq!(reach(medium, high), Reach::Above);
        assert_eq!(reach(high, system), Reach::Beyond);
        assert_eq!(reach(medium, system), Reach::Beyond);
        assert_eq!(reach(system, system), Reach::Open);
        assert_eq!(reach(medium, medium), Reach::Open);
        assert_eq!(reach(high, medium), Reach::Open);
        assert_eq!(reach(medium, Unreadable), Reach::Unsure);
        assert_eq!(reach(medium, Gone), Reach::Open);
        // Not knowing this session's own level walls off nothing.
        assert_eq!(reach(Unreadable, high), Reach::Open);
        assert_eq!(reach(Gone, Unreadable), Reach::Open);
    }

    #[test]
    fn a_wait_says_when_the_helper_failed_it() {
        let n = helper_note("the helper ended");
        assert!(
            n.starts_with("\n(Programs that run as administrator"),
            "{n}"
        );
        assert!(n.contains(": the helper ended."), "{n}");
    }

    #[test]
    fn a_peek_is_read_from_the_helper_s_answer() {
        let p = peeked(&json!({
            "newest": 9, "hit": "\"Done\" appeared", "quiet": false, "lines": ["a", "b"]
        }));
        assert_eq!(
            p,
            Peeked {
                newest: 9,
                hit: Some("\"Done\" appeared".into()),
                quiet: Some(false),
                lines: vec!["a".into(), "b".into()],
                said: String::new(),
                revoked: false,
            }
        );
        let end = peeked(&json!({ "said": "\nBefore the wait:\nx", "revoked": true }));
        assert_eq!(end.said, "\nBefore the wait:\nx");
        assert!(end.revoked);
        assert_eq!(peeked(&json!({})), Peeked::default());
    }

    #[test]
    fn a_watched_program_is_asked_about_again_once_its_yes_is_old() {
        let program = |pid: u32| Window {
            pid,
            ..win(pid as isize, "w", "app.exe")
        };
        let now = Instant::now() + GRANT_HOLDS * 4;
        let mut still = HashMap::new();
        still.insert(1, now - Duration::from_secs(1));
        still.insert(2, now - GRANT_HOLDS);
        let followed = || vec![program(1), program(2), program(3)];
        let pids = |list: Vec<Window>| list.iter().map(|w| w.pid).collect::<Vec<_>>();
        // A fresh yes holds, an old one and one never given do not.
        assert_eq!(pids(to_ask_again(followed(), &still, None, now)), [2, 3]);
        // A named program is asked about alone.
        assert_eq!(pids(to_ask_again(followed(), &still, Some(3), now)), [3]);
        assert!(to_ask_again(followed(), &still, Some(1), now).is_empty());
        // A wait loop inside the hold asks nothing more.
        still.insert(2, now);
        still.insert(3, now);
        assert!(to_ask_again(followed(), &still, None, now).is_empty());
    }

    #[test]
    fn a_wait_with_the_helper_stays_inside_its_limit() {
        let s = Duration::from_secs;
        assert_eq!(loop_limit(s(60), false), s(60));
        // The last look and the reading of the helper's changes may each
        // take the helper's limit, and still the wait ends in time.
        assert_eq!(loop_limit(s(60), true) + PEEK_LIMIT * 2, s(60));
        assert_eq!(loop_limit(s(10), true), s(10) - PEEK_LIMIT * 2);
        // Too short to spare that: half of it, never nothing.
        assert_eq!(loop_limit(s(2), true), s(1));
        // Far inside the helper's own limit for a call that operates.
        assert!(PEEK_LIMIT * 10 < crate::takeover_helper::SILENCE);
    }

    #[test]
    fn a_program_not_watched_is_never_said_to_be_unchanged() {
        let said = not_watched("app.exe", Some("Windows would not hook it".into()));
        assert!(said.starts_with("app.exe is not watched"), "{said}");
        assert!(said.contains("Windows would not hook it"), "{said}");
        assert!(!said.contains("Nothing changed"), "{said}");
        assert!(not_watched("app.exe", None).contains("in time"));
    }

    #[test]
    fn a_wait_with_the_helper_needs_quiet_on_both_sides_and_text_on_either() {
        let quiet = || Some("nothing changed for 500 ms".to_string());
        let calm = Peeked {
            quiet: Some(true),
            ..Peeked::default()
        };
        let busy = Peeked {
            quiet: Some(false),
            ..Peeked::default()
        };
        assert_eq!(joined_verdict(None, quiet(), &calm), quiet());
        assert_eq!(joined_verdict(None, quiet(), &busy), None);
        assert_eq!(joined_verdict(None, None, &calm), None);
        let hit = Peeked {
            hit: Some("\"Done\" appeared: x".into()),
            quiet: Some(false),
            ..Peeked::default()
        };
        assert_eq!(
            joined_verdict(None, None, &hit).as_deref(),
            Some("\"Done\" appeared: x, in a program that runs as administrator")
        );
        // What holds here is said first.
        assert_eq!(
            joined_verdict(Some("here".into()), None, &hit).as_deref(),
            Some("here")
        );
        // No quiet asked of the helper leaves quiet to this side.
        assert_eq!(joined_verdict(None, quiet(), &Peeked::default()), quiet());
    }

    #[test]
    fn names_prefer_whole_then_fit_elements() {
        let strings = |v: &[&str]| -> Vec<String> { v.iter().map(|s| s.to_string()).collect() };
        let names = strings(&["Name:", "Name", "Rename", "OK"]);
        let none = strings(&["", "", "", ""]);
        assert_eq!(pick_name(&names, &none, &[false; 4], "name"), Some(1));
        assert_eq!(
            pick_name(&names, &none, &[false, false, true, false], "name"),
            Some(2)
        );
        assert_eq!(pick_name(&names, &[], &[], "ok"), Some(3));
        assert_eq!(pick_name(&names, &[], &[], "na"), Some(0));
        assert_eq!(pick_name(&names, &[], &[], "zz"), None);
        assert_eq!(pick_name(&names, &[], &[], ""), None);

        // A Danish program: the id File beats the name "Åbn filen igen".
        let names = strings(&["Åbn filen igen", "Fil", "Gem ikke"]);
        let ids = strings(&["ReopenButton", "File", "SecondaryButton"]);
        let apt = [true, true, true];
        assert_eq!(pick_name(&names, &ids, &apt, "File"), Some(1));
        assert_eq!(pick_name(&names, &ids, &apt, "secondary"), Some(2));
        assert_eq!(pick_name(&names, &ids, &apt, "gem"), Some(2));
    }

    #[test]
    fn control_types_have_names() {
        assert_eq!(control_name(50000), "Button");
        assert_eq!(control_name(50004), "Edit");
        assert_eq!(control_name(50020), "Text");
        assert_eq!(control_name(50040), "AppBar");
        assert_eq!(control_name(50041), "Element");
        assert_eq!(control_name(0), "Element");
    }

    #[test]
    fn a_node_line_says_everything_known() {
        let n = Node {
            depth: 2,
            control: "Button",
            name: "Transfer\nto Controller".into(),
            value: None,
            automation_id: "btnTransfer".into(),
            enabled: false,
            rect: [10, 20, 80, 24],
            actions: vec!["invoke"],
            state: vec!["focused"],
            ..Default::default()
        };
        assert_eq!(
            node_line(&n, "e1234567"),
            "    - Button \"Transfer to Controller\" id=btnTransfer disabled focused at 10,20 80x24 (invoke) [ref=e1234567]"
        );
        let e = Node {
            control: "Edit",
            value: Some("42".into()),
            enabled: true,
            actions: vec!["value"],
            ..Default::default()
        };
        assert_eq!(
            node_line(&e, "e0000000"),
            "- Edit value=\"42\" (value) [ref=e0000000]"
        );
    }

    #[test]
    fn a_tree_is_cut_at_the_limit_and_says_so() {
        let n = Node {
            control: "Text",
            name: "x".repeat(50),
            enabled: true,
            ..Default::default()
        };
        let nodes = vec![n; 10];
        let refs: Vec<String> = (0..10).map(|i| format!("e000000{i}")).collect();
        let full = tree_text("Head", &nodes, &refs, false, 100_000);
        assert_eq!(full.lines().count(), 11);
        assert!(full.contains("[ref=e0000009]"));
        let cut = tree_text("Head", &nodes, &refs, true, 200);
        assert!(cut.contains("cut short here at element"), "{cut}");
        assert!(cut.len() < 400);
        assert!(tree_text("Head", &nodes, &refs, true, 100_000).contains("more than 2000"));
        assert!(tree_text("Head", &[], &[], false, 100).contains("shows nothing"));
    }

    #[test]
    fn a_ref_whose_element_turned_into_another_is_refused() {
        let item = ("ListItem", "a.txt");
        assert_eq!(turned_into("e1234567", "Files", item, item), None);
        let why = turned_into("e1234567", "Files", item, ("ListItem", "z.txt")).unwrap();
        assert!(why.contains("was ListItem \"a.txt\""), "{why}");
        assert!(why.contains("is ListItem \"z.txt\" now"), "{why}");
        assert!(turned_into("e1234567", "Files", ("Button", ""), ("Edit", "")).is_some());
    }

    #[test]
    fn a_row_s_cells_are_told_by_the_row_and_a_list_says_its_size() {
        let node = |control: &'static str, name: &str| Node {
            control,
            name: name.into(),
            enabled: true,
            ..Default::default()
        };
        let list = Node {
            view: Some(10.0),
            ..node("List", "Items")
        };
        let row = |name: &str| Node {
            list: Some(0),
            actions: vec!["select"],
            ..node("ListItem", name)
        };
        // A read-only cell, a box to tick in the row, and a field focused
        // for a rename.
        let cell = Node {
            cell: true,
            ..node("Edit", "Size")
        };
        let tick = Node {
            cell: true,
            actions: vec!["toggle"],
            ..node("CheckBox", "Done")
        };
        let rename = Node {
            cell: true,
            state: vec!["focused"],
            ..node("Edit", "Name")
        };
        let nodes = vec![list, row("a.txt"), cell, tick, row("b.txt"), rename];
        let refs: Vec<String> = (0..6).map(|i| format!("e000000{i}")).collect();
        let items = items_of(&nodes, &refs);
        let named: Vec<&str> = items.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(named, ["a.txt", "Done", "b.txt", "Name"]);
        assert_eq!(items[0].list, "e0000000");
        // Two rows in view, a tenth of the list: twenty rows in all.
        assert_eq!(items[0].list_rows, Some(20));
        assert!(items[1].list.is_empty());
    }

    #[test]
    fn a_list_s_size_is_its_grid_s_else_worked_out_from_the_view() {
        let list = |rows: Option<u32>, view: Option<f64>| Node {
            control: "List",
            rows,
            view,
            ..Default::default()
        };
        assert_eq!(
            list_rows(Some(&list(Some(500), Some(5.0))), 25, 25),
            Some(500)
        );
        assert_eq!(list_rows(Some(&list(None, Some(5.0))), 25, 25), Some(500));
        // A view of all of it, or none said: as many as were read.
        assert_eq!(list_rows(Some(&list(None, Some(100.0))), 25, 25), Some(25));
        assert_eq!(list_rows(Some(&list(None, None)), 40, 25), Some(40));
        // Never fewer than were read, whatever the list says.
        assert_eq!(list_rows(Some(&list(Some(3), None)), 40, 25), Some(40));
        assert_eq!(list_rows(None, 0, 0), None);
    }

    #[test]
    fn a_lean_read_keeps_only_what_is_acted_on() {
        let text = Node {
            control: "Text",
            name: "Hello".into(),
            enabled: true,
            ..Default::default()
        };
        let button = Node {
            depth: 3,
            control: "Button",
            name: "Reply".into(),
            enabled: true,
            rect: [1, 2, 3, 4],
            actions: vec!["invoke"],
            state: vec!["focused"],
            ..Default::default()
        };
        let hidden = Node {
            state: vec!["offscreen"],
            ..button.clone()
        };
        let refs: Vec<String> = ["e0000000", "e1111111", "e2222222"]
            .map(String::from)
            .to_vec();
        let lean = lean_text(
            "Head.",
            &[text, button.clone(), hidden],
            &refs,
            false,
            10_000,
        );
        assert_eq!(
            lean,
            "Head. Only what can be acted on is listed.\nfocus: Button \"Reply\" [e1111111]"
        );
        let item = item_of(&button, "e1111111");
        assert!(item.focused);
        assert!(item.state.is_empty());
        assert!(lean_text("Head.", &[], &[], false, 100).contains("nothing here"));
    }

    #[test]
    fn the_windows_key_is_never_pressed() {
        assert!(press_refusal(&parse_key("Win+R").unwrap()).is_some());
        assert!(press_refusal(&parse_key("Control+Meta+D").unwrap()).is_some());
        assert!(press_refusal(&parse_key("Control+S").unwrap()).is_none());
        assert!(press_refusal(&parse_key("Enter").unwrap()).is_none());
    }

    #[test]
    fn keys_that_commit_or_destroy_are_risky() {
        let k = |s| parse_key(s).unwrap();
        // In a window that is no dialog, with the keyboard in a field.
        let plain = |s| key_risk(&k(s), false, false, "Edit").is_some();
        assert!(plain("Delete"));
        assert!(plain("Shift+Del"));
        assert!(plain("Control+S"));
        assert!(plain("Control+Shift+s"));
        assert!(plain("Alt+F4"));
        assert!(!plain("Enter"));
        assert!(!plain("s"));
        assert!(!plain("F4"));
        assert!(!plain("Space"));
        // Alt and a letter only opens a menu there.
        assert!(!plain("Alt+f"));
        // In a dialog, with the keyboard in a field.
        let field = |s| key_risk(&k(s), true, false, "Edit").is_some();
        assert!(field("Enter"));
        assert!(!field("F5"));
        assert!(!field("Escape"));
        assert!(!field("y"));
        assert!(!field("Shift+y"));
        assert!(!field("Space"));
        // The key's own name is among the texts judged too.
        assert!(looks_risky(&["", "Delete"]));
    }

    #[test]
    fn keys_that_press_a_button_nobody_named_are_risky() {
        let k = |s| parse_key(s).unwrap();
        let on = |s, focus| key_risk(&k(s), true, false, focus).is_some();
        // Space presses the button that has the keyboard, as Enter
        // presses the default one.
        assert!(on("Space", "Button"));
        assert!(on("Space", "SplitButton"));
        assert!(!on("Space", "Edit"));
        assert!(!on("Space", "CheckBox"));
        assert!(!on("Control+Space", "Button"));
        // A button's access key: Alt with its letter from anywhere in the
        // dialog, the letter alone when the keyboard is not in a field.
        assert!(on("Alt+y", "Edit"));
        assert!(on("Alt+1", "Edit"));
        assert!(on("y", "Button"));
        assert!(on("Shift+y", "CheckBox"));
        assert!(on("y", ""));
        assert!(on("ø", "Button"));
        assert!(!on("y", "Edit"));
        assert!(!on("y", "ComboBox"));
        // In a list a letter searches.
        assert!(!on("y", "ListItem"));
        assert!(!on("Control+y", "Button"));
        assert!(!on("Control+Alt+y", "Edit"));
        // A file dialog's buttons are pressed by theirs as any other's.
        assert!(key_risk(&k("Alt+s"), true, true, "Edit").is_some());
        // Outside a dialog a button's access key is Alt with it, which
        // opens a menu or presses what the window's own name speaks for.
        assert!(key_risk(&k("y"), false, false, "Button").is_none());
        // In an open menu a letter picks an item, dialog or not.
        assert!(key_risk(&k("t"), false, false, "MenuItem").is_some());
        assert!(key_risk(&k("t"), false, false, "Menu").is_some());
        assert!(key_risk(&k("Down"), false, false, "MenuItem").is_none());
        // Through the whole decision, with why.
        let said = Said::default();
        let chord = k("Space");
        let space = Doing::Press {
            chord: &chord,
            key: "Space",
        };
        let ok = target("Button", "OK", "1");
        let why = risk(space, &scene("Studio", true, &said, ok)).unwrap();
        assert!(why.contains("Space presses the button"), "{why}");
        assert_eq!(risk(space, &scene("Studio", false, &said, ok)), None);
        // Outside a dialog the button's own name still speaks.
        let del = target("Button", "Delete rung", "");
        assert!(risk(space, &scene("Studio", false, &said, del)).is_some());
    }

    #[test]
    fn a_chord_lets_go_in_reverse() {
        let s = chord_strokes(&[VK_CONTROL, VK_SHIFT], 0x53);
        let order: Vec<(u16, bool)> = s
            .iter()
            .map(|s| match *s {
                Stroke::Vk { vk, up } => (vk, up),
                Stroke::Unit { .. } => unreachable!(),
            })
            .collect();
        assert_eq!(
            order,
            [
                (VK_CONTROL, false),
                (VK_SHIFT, false),
                (0x53, false),
                (0x53, true),
                (VK_SHIFT, true),
                (VK_CONTROL, true)
            ]
        );
    }

    #[test]
    fn a_soft_line_break_is_shift_and_enter() {
        let line = chord_strokes(&[VK_SHIFT], VK_RETURN);
        assert_eq!(strokes_of("\n", true), line);
        assert_eq!(strokes_of("\n", false), chord_strokes(&[], VK_RETURN));
        assert_eq!(strokes_of("\t", true), chord_strokes(&[], VK_TAB));
    }

    #[test]
    fn what_is_plain_memory_on_the_clipboard_is_kept() {
        for (id, name) in [
            (CF_UNICODETEXT, ""),
            (CF_HDROP, ""),
            (CF_DIB, ""),
            (0xC123, "HTML Format"),
        ] {
            assert!(clip_keeps(id, name), "{id}");
        }
        for (id, name) in [(CF_BITMAP, ""), (0x82, ""), (0xC001, "DataObject")] {
            assert!(!clip_keeps(id, name), "{id}");
        }
    }

    #[test]
    fn text_is_typed_as_characters_with_enter_for_lines() {
        let s = text_strokes("aé\r\n😀\t");
        assert_eq!(
            s[0],
            Stroke::Unit {
                unit: 'a' as u16,
                up: false
            }
        );
        assert_eq!(
            s[1],
            Stroke::Unit {
                unit: 'a' as u16,
                up: true
            }
        );
        assert_eq!(
            s[2],
            Stroke::Unit {
                unit: 0xE9,
                up: false
            }
        );
        assert_eq!(
            s[4],
            Stroke::Vk {
                vk: VK_RETURN,
                up: false
            }
        );
        assert_eq!(
            s[6],
            Stroke::Unit {
                unit: 0xD83D,
                up: false
            }
        );
        assert_eq!(
            s[8],
            Stroke::Unit {
                unit: 0xDE00,
                up: false
            }
        );
        assert_eq!(
            s[10],
            Stroke::Vk {
                vk: VK_TAB,
                up: false
            }
        );
        assert_eq!(s.len(), 12);
    }

    #[test]
    fn a_crop_is_cut_to_the_picture() {
        assert_eq!(clip([10, 10, 20, 20], 100, 100), Some([10, 10, 20, 20]));
        assert_eq!(clip([-5, 90, 20, 20], 100, 100), Some([0, 90, 15, 10]));
        assert_eq!(clip([200, 0, 20, 20], 100, 100), None);
    }

    #[test]
    fn screen_points_map_onto_the_virtual_desktop() {
        // Windows turns the number back into a pixel by scaling down and
        // dropping the fraction: each point must come back as itself,
        // which aiming at a pixel's edge did not always do.
        let back = |a: i32, extent: i32| (i64::from(a) * i64::from(extent) / 65536) as i32;
        let desk = [0, 0, 1920, 1080];
        for (x, y) in [
            (0, 0),
            (1, 1),
            (959, 539),
            (960, 540),
            (1919, 1079),
            (777, 333),
        ] {
            let (ax, ay) = absolute(x, y, desk);
            assert_eq!((back(ax, 1920), back(ay, 1080)), (x, y));
        }
        // A monitor left of the primary one starts below zero.
        let wide = [-1920, 0, 3840, 1080];
        let (ax, ay) = absolute(-1920, 0, wide);
        assert_eq!((back(ax, 3840), back(ay, 1080)), (0, 0));
        let (ax, _) = absolute(5, 0, wide);
        assert_eq!(back(ax, 3840), 1925);
        // Off the desktop it is held to the edge.
        let (ax, ay) = absolute(5000, -10, desk);
        assert_eq!((back(ax, 1920), back(ay, 1080)), (1919, 0));
        assert_eq!(absolute(3, 3, [0, 0, 0, 0]), (0, 0));
    }

    /// Not a check but a run to watch: opens a file in Notepad, reads it,
    /// types, selects all, takes pictures, closes the tab without saving.
    /// `HORADRIC_DESKTOP_OUT=<folder> cargo test -p horadric notepad_by_hand`,
    /// with the ignored and nocapture flags handed on to the test binary,
    /// then look at the pictures in the folder.
    #[test]
    #[ignore]
    fn notepad_by_hand() {
        let out = std::path::PathBuf::from(
            std::env::var("HORADRIC_DESKTOP_OUT")
                .unwrap_or_else(|_| std::env::temp_dir().to_string_lossy().into_owned()),
        );
        let file = out.join("desk-test.txt");
        std::fs::write(&file, "").unwrap();
        let mut notepad = std::process::Command::new("notepad.exe")
            .arg(&file)
            .spawn()
            .unwrap();
        let mut w = None;
        for _ in 0..40 {
            thread::sleep(Duration::from_millis(250));
            w = list_windows()
                .into_iter()
                .find(|w| w.title.contains("desk-test"));
            if w.is_some() {
                break;
            }
        }
        let w = w.expect("Notepad came up");
        thread::sleep(Duration::from_millis(1000));
        let mut d = Takeover::default();
        let mut app = |body: Value| {
            println!("APP <- {body}");
            Ok(json!({ "allowed": true }))
        };
        let settle = Duration::from_millis(400);
        let id = json!(w.hwnd);
        let mut run = |name: &str, args: Value| {
            let r = d.tool(name, &args, &mut app, settle);
            match &r {
                Ok(c) => {
                    for part in c {
                        match part["type"].as_str() {
                            Some("text") => println!("{name}: {}", part["text"].as_str().unwrap()),
                            _ => println!("{name}: an image"),
                        }
                    }
                }
                Err(e) => println!("{name} ERROR: {e}"),
            }
            r
        };
        let snap = |c: &[Value]| c[0]["text"].as_str().unwrap_or("").to_string();
        run("takeover_windows", json!({})).unwrap();
        let tree = snap(&run("takeover_snapshot", json!({ "window": id })).unwrap());
        let doc = tree
            .lines()
            .find(|l| l.contains("- Document") || l.contains("- Edit"))
            .and_then(|l| l.rsplit("[ref=").next())
            .map(|r| r.trim_end_matches(']').to_string());
        let aim = match &doc {
            Some(r) => json!({ "window": id, "ref": r }),
            None => json!({ "window": id, "name": "Text editor" }),
        };
        let mut typing = aim.clone();
        typing["text"] = json!("Hello from Horadric\nA second line, typed for real.");
        run("takeover_type", typing).unwrap();
        run(
            "takeover_press",
            json!({ "window": id, "key": "Control+A" }),
        )
        .unwrap();
        let shot = run("takeover_screenshot", json!({ "window": id })).unwrap();
        let png = horadric_core::release::base64_decode(shot[0]["data"].as_str().unwrap()).unwrap();
        std::fs::write(out.join("desk-window.png"), png).unwrap();
        if let Some(r) = &doc {
            run("takeover_snapshot", json!({ "window": id })).unwrap();
            let shot = run("takeover_screenshot", json!({ "window": id, "ref": r })).unwrap();
            std::fs::write(
                out.join("desk-element.png"),
                horadric_core::release::base64_decode(shot[0]["data"].as_str().unwrap()).unwrap(),
            )
            .unwrap();
        }
        let _ = run("takeover_click", json!({ "window": id, "name": "File" }));
        thread::sleep(Duration::from_millis(500));
        let shot = run("takeover_screenshot", json!({ "window": id })).unwrap();
        std::fs::write(
            out.join("desk-menu.png"),
            horadric_core::release::base64_decode(shot[0]["data"].as_str().unwrap()).unwrap(),
        )
        .unwrap();
        run("takeover_press", json!({ "window": id, "key": "Escape" })).unwrap();
        run("takeover_press", json!({ "window": id, "key": "Escape" })).unwrap();
        run(
            "takeover_press",
            json!({ "window": id, "key": "Control+A" }),
        )
        .unwrap();
        run("takeover_press", json!({ "window": id, "key": "Delete" })).unwrap();
        let _ = run(
            "takeover_press",
            json!({ "window": id, "key": "Control+W" }),
        );
        thread::sleep(Duration::from_millis(800));
        let _ = run("takeover_windows", json!({}));
        let _ = run("takeover_snapshot", json!({ "window": id }));
        let _ = run(
            "takeover_click",
            json!({ "window": id, "name": "SecondaryButton" }),
        );
        thread::sleep(Duration::from_millis(800));
        let _ = run("takeover_press", json!({ "window": id, "key": "Alt+F4" }));
        thread::sleep(Duration::from_millis(1500));
        if list_windows().iter().any(|x| x.hwnd == w.hwnd) {
            println!("Notepad is still open, pid {}", w.pid);
        }
        let _ = notepad.kill();
        let _ = notepad.wait();
        let _ = std::fs::remove_file(&file);
    }

    /// One tool call by hand, for checking a program on screen:
    /// `TOOL=takeover_snapshot ARGS='{"window":"Notepad"}' cargo test -p
    /// horadric one_tool`, with the ignored and nocapture flags handed on to
    /// the test binary. A picture is written to
    /// `HORADRIC_DESKTOP_OUT`, or the temp folder.
    #[test]
    #[ignore]
    fn one_tool() {
        let name = std::env::var("TOOL").unwrap();
        let args: Value =
            serde_json::from_str(&std::env::var("ARGS").unwrap_or("{}".into())).unwrap();
        let mut d = Takeover::default();
        let mut app = |body: Value| {
            println!("APP <- {body}");
            Ok(json!({ "allowed": true }))
        };
        match d.tool(&name, &args, &mut app, Duration::from_millis(400)) {
            Ok(content) => {
                for part in content {
                    if let Some(t) = part["text"].as_str() {
                        println!("{t}");
                    } else {
                        let out = std::env::var("HORADRIC_DESKTOP_OUT")
                            .map(std::path::PathBuf::from)
                            .unwrap_or_else(|_| std::env::temp_dir());
                        let png =
                            horadric_core::release::base64_decode(part["data"].as_str().unwrap())
                                .unwrap();
                        std::fs::write(out.join("one-tool.png"), png).unwrap();
                        println!("picture in {}", out.join("one-tool.png").display());
                    }
                }
            }
            Err(e) => println!("ERROR: {e}"),
        }
    }

    /// A window of our own to operate: a button opens a modal dialog with
    /// a field, Escape closes it.
    const DIALOG_FORM: &str = r#"
Add-Type -AssemblyName System.Windows.Forms
$f = New-Object Windows.Forms.Form
$f.Text = 'Horadric operate test'
$b = New-Object Windows.Forms.Button; $b.Text = 'Settings'; $b.Top = 10
$b.Add_Click({
  $d = New-Object Windows.Forms.Form; $d.Text = 'Settings dialog'
  $t = New-Object Windows.Forms.TextBox; $t.AccessibleName = 'IP address'; $t.Text = '10.0.0.3'; $t.Top = 10
  $x = New-Object Windows.Forms.Button; $x.Text = 'Cancel'; $x.Top = 40
  $x.DialogResult = [Windows.Forms.DialogResult]::Cancel
  $d.Controls.AddRange(@($t, $x)); $d.CancelButton = $x
  [void]$d.ShowDialog($f)
})
$f.Controls.Add($b)
[Windows.Forms.Application]::Run($f)
"#;

    /// Not a check but a run to read: starts the form above, opens its
    /// dialog, types into its field, asks what changed, closes the dialog,
    /// waits for it to be gone and for quiet, and closes the form.
    /// `cargo test -p horadric watch_a_dialog_by_hand`, with the ignored and
    /// nocapture flags handed on to the test binary.
    #[test]
    #[ignore]
    fn watch_a_dialog_by_hand() {
        let script = std::env::temp_dir().join("horadric-operate-form.ps1");
        std::fs::write(&script, DIALOG_FORM).unwrap();
        let mut form = std::process::Command::new("powershell")
            .args(["-NoProfile", "-STA", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(&script)
            .spawn()
            .unwrap();
        let mut w = None;
        for _ in 0..40 {
            thread::sleep(Duration::from_millis(250));
            w = list_windows()
                .into_iter()
                .find(|w| w.title == "Horadric operate test");
            if w.is_some() {
                break;
            }
        }
        let w = w.expect("the form came up");
        let mut d = Takeover::default();
        let mut app = |_: Value| Ok(json!({ "allowed": true }));
        let id = json!(w.hwnd);
        let mut run = |name: &str, args: Value| {
            let r = d.tool(name, &args, &mut app, Duration::from_millis(400));
            match &r {
                Ok(c) => println!("{name}: {}", c[0]["text"].as_str().unwrap_or("(an image)")),
                Err(e) => println!("{name} ERROR: {e}"),
            }
            r.map(|c| c[0]["text"].as_str().unwrap_or_default().to_string())
                .unwrap_or_else(|e| format!("ERROR: {e}"))
        };
        let first = run("takeover_changes", json!({ "window": id }));
        // A real key, not UI Automation's invoke: a WinForms button holds
        // that until its modal dialog closes, and UI Automation then waits
        // on the program for anything else.
        let clicked = run("takeover_press", json!({ "window": id, "key": "Enter" }));
        let waited_for = run(
            "takeover_wait",
            json!({ "appears": "Settings dialog", "timeout_ms": 5000 }),
        );
        let typed = run(
            "takeover_type",
            json!({ "window": "Settings dialog", "name": "IP address", "text": "10.0.0.5" }),
        );
        let changes = run("takeover_changes", json!({ "window": id }));
        let again = run("takeover_changes", json!({ "window": id }));
        let escaped = run(
            "takeover_press",
            json!({ "window": "Settings dialog", "key": "Escape" }),
        );
        let gone = run(
            "takeover_wait",
            json!({ "window": id, "gone": "Settings dialog", "timeout_ms": 5000 }),
        );
        let quiet = run(
            "takeover_wait",
            json!({ "quiet_ms": 800, "timeout_ms": 5000 }),
        );
        let _ = form.kill();
        let _ = form.wait();
        let _ = std::fs::remove_file(&script);
        assert!(first.starts_with("Nothing changed"), "{first}");
        assert!(clicked.contains("dialog shown"), "{clicked}");
        assert!(waited_for.starts_with("Done after"), "{waited_for}");
        assert!(typed.contains("10.0.0.3\" -> \"10.0.0.5"), "{typed}");
        assert!(
            changes.contains("dialog shown \"Settings dialog\""),
            "{changes}"
        );
        assert!(changes.contains("10.0.0.5"), "{changes}");
        assert!(again.starts_with("Nothing changed"), "{again}");
        assert!(escaped.contains("dialog closed"), "{escaped}");
        assert!(gone.starts_with("Done after"), "{gone}");
        assert!(quiet.contains("nothing changed for 800 ms"), "{quiet}");
    }

    /// The same for a window that runs as administrator, reached through
    /// the helper, on a machine that elevates without asking: starts a
    /// small form as administrator that changes by itself, reads it once,
    /// and asks what changed. `cargo build -p horadric` first, for the
    /// helper, then `cargo test -p horadric watch_elevated_by_hand`, with
    /// the ignored and nocapture flags handed on to the test binary.
    #[test]
    #[ignore]
    fn watch_elevated_by_hand() {
        let script = std::env::temp_dir().join("horadric-watch-elevated.ps1");
        std::fs::write(&script, crate::takeover_watch::tests::FORM).unwrap();
        let start = format!(
            "(Start-Process powershell -Verb RunAs -PassThru -ArgumentList '-NoProfile','-STA',\
             '-ExecutionPolicy','Bypass','-File','{}').Id",
            script.display()
        );
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &start])
            .output()
            .unwrap();
        let pid: u32 = String::from_utf8_lossy(&out.stdout).trim().parse().unwrap();
        let mut w = None;
        for _ in 0..40 {
            thread::sleep(Duration::from_millis(100));
            w = list_windows().into_iter().find(|w| w.pid == pid);
            if w.is_some() {
                break;
            }
        }
        let w = w.expect("the form came up");
        let mut d = Takeover::default();
        let mut app = |_: Value| Ok(json!({ "allowed": true }));
        let id = json!(w.hwnd);
        let mut run = |name: &str, args: Value| {
            let r = d.tool(name, &args, &mut app, Duration::from_millis(400));
            match &r {
                Ok(c) => println!("{name}: {}", c[0]["text"].as_str().unwrap_or("(an image)")),
                Err(e) => println!("{name} ERROR: {e}"),
            }
            r
        };
        let _ = run("takeover_snapshot", json!({ "window": id }));
        let waited = run(
            "takeover_wait",
            json!({ "window": id, "text": "Watch dialog", "timeout_ms": 8000 }),
        );
        thread::sleep(Duration::from_millis(2500));
        let changes = run("takeover_changes", json!({ "window": id }));
        let all = run("takeover_changes", json!({}));
        thread::sleep(Duration::from_secs(3));
        let _ = std::fs::remove_file(&script);
        let text =
            |r: Result<Vec<Value>, String>| r.unwrap()[0]["text"].as_str().unwrap().to_string();
        let waited = text(waited);
        assert!(waited.starts_with("Done after"), "{waited}");
        assert!(
            waited.contains("CheckBox \"Online\" now checked"),
            "{waited}"
        );
        let changes = text(changes);
        assert!(changes.contains("dialog closed"), "{changes}");
        assert!(text(all).contains("run as administrator"));
    }

    #[test]
    fn short_keeps_one_line_and_cuts() {
        assert_eq!(short("a\n b", 10), "a b");
        assert_eq!(short("abcdefghij", 6), "abc...");
    }
}
