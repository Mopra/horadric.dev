//! The line that says what a button does, under the cursor once it rests
//! on one.
//!
//! Drawn like the rest of the app rather than as a Windows tooltip, on a
//! small plate below the cursor. One shows at a time for the whole thread,
//! so every window just says what is under the cursor and this decides
//! when the plate comes and goes, as Windows does it: after a rest the
//! first time, at once while moving from one button to the next, never
//! again on a button just clicked until the cursor leaves it. The plate
//! lets the mouse through and never takes the focus.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::rc::Rc;
use std::time::Instant;

use windows::core::{w, Result, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::DirectWrite::IDWriteTextLayout;
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUNDSMALL,
    DWM_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, ValidateRect, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, GetWindowLongPtrW, KillTimer,
    RegisterClassW, SetTimer, SetWindowLongPtrW, ShowWindow, CREATESTRUCTW, GWLP_USERDATA,
    HTTRANSPARENT, MA_NOACTIVATE, SW_SHOWNOACTIVATE, WM_ERASEBKGND, WM_MOUSEACTIVATE, WM_NCCREATE,
    WM_NCDESTROY, WM_NCHITTEST, WM_PAINT, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use horadric_core::saved::Side;

use crate::backdrop;
use crate::glyphs::{BarHit, TabHit};
use crate::layout::{CaptionHit, Hit, StartHit, UsageHit};
use crate::render::{self, Target};
use crate::window::Shared;

const CLASS: PCWSTR = w!("HoradricTip");

/// How long the cursor rests on a button before its line shows, in
/// milliseconds. Windows waits half a second.
pub const DELAY: u64 = 500;
/// How soon after one line goes another shows at once, so running the
/// cursor along a row of buttons reads each without waiting again.
pub const RESHOW: u64 = 400;
/// The widest a line gets before it wraps, in DIPs.
const MAX_W: f32 = 300.0;
/// Between the text and the plate's edges, in DIPs.
const PAD_X: f32 = 9.0;
const PAD_Y: f32 = 6.0;
/// How far below the cursor's point the plate's top sits, clear of the
/// arrow, in DIPs.
const BELOW: f32 = 22.0;

/// What the plate should do next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Do {
    Nothing,
    /// Go, if it shows, and stop waiting.
    Hide,
    /// Wait this many milliseconds, then ask again with [`Tips::due`].
    Wait(u64),
    /// Show the line now, in place of any other.
    Show(Line),
}

/// A line to show: most are fixed, a rune stone's is made from its steps.
pub type Line = Cow<'static, str>;

/// When the line shows, apart from drawing it. Times are milliseconds
/// on any one clock.
#[derive(Debug, Default)]
pub struct Tips {
    /// The window the cursor is over, what is under it, and what that
    /// says.
    owner: isize,
    item: u64,
    text: Option<Line>,
    showing: bool,
    /// Clicked: nothing shows until the cursor is on something else.
    quiet: bool,
    /// When a line last went, for [`RESHOW`].
    gone_at: Option<u64>,
}

impl Tips {
    /// The cursor moved over `owner`, and is on something that says
    /// `text`, named by its words alone.
    #[cfg(test)]
    pub fn over(&mut self, owner: isize, text: Option<Line>, now: u64) -> Do {
        let item = text.as_deref().map_or(0, hash);
        self.over_item(owner, item, text, now)
    }

    /// The cursor moved over `owner`, and is on `item`, which says `text`.
    /// An item whose line changes while the cursor stays on it (a tile's
    /// name found cut, its hirelings' list) is the same item: a line
    /// showing shows the new words, and one put away by a click stays
    /// away.
    pub fn over_item(&mut self, owner: isize, item: u64, text: Option<Line>, now: u64) -> Do {
        // The item counts too: rows can share their words, and a tip
        // clicked away on one must come back on the next.
        if owner == self.owner && item == self.item && text == self.text {
            return Do::Nothing;
        }
        if owner == self.owner && item == self.item && self.text.is_some() {
            if let Some(t) = text.clone() {
                self.text = text;
                return if self.showing && !self.quiet {
                    Do::Show(t)
                } else {
                    Do::Nothing
                };
            }
        }
        self.owner = owner;
        self.item = item;
        self.text = text.clone();
        self.quiet = false;
        let Some(text) = text else {
            return self.hide(now);
        };
        let recent = self.gone_at.is_some_and(|t| now.saturating_sub(t) < RESHOW);
        if self.showing || recent {
            self.showing = true;
            Do::Show(text)
        } else {
            Do::Wait(DELAY)
        }
    }

    /// The cursor left `owner`. Said by a window it has already moved on
    /// from, it is too late and means nothing.
    pub fn away(&mut self, owner: isize, now: u64) -> Do {
        if owner != self.owner {
            return Do::Nothing;
        }
        self.text = None;
        self.quiet = false;
        self.hide(now)
    }

    /// A button went down on `owner`. What it does is being done, so the
    /// line goes, and stays gone while the cursor stays.
    pub fn press(&mut self, owner: isize) -> Do {
        if owner != self.owner {
            return Do::Nothing;
        }
        self.quiet = true;
        // Not a moment for the next button to show at once either.
        self.gone_at = None;
        self.showing = false;
        Do::Hide
    }

    /// The wait asked for is over.
    pub fn due(&mut self) -> Do {
        match &self.text {
            Some(t) if !self.showing && !self.quiet => {
                self.showing = true;
                Do::Show(t.clone())
            }
            _ => Do::Nothing,
        }
    }

    fn hide(&mut self, now: u64) -> Do {
        if std::mem::take(&mut self.showing) {
            self.gone_at = Some(now);
        }
        Do::Hide
    }
}

/// Where a plate `size` goes for the cursor at `cursor`, `below` pixels
/// under it: its left edge on the cursor, kept inside the work area
/// `work` (left, top, right, bottom), and above the cursor when there is
/// no room under it. All in screen pixels.
pub fn place(cursor: (i32, i32), size: (i32, i32), work: [i32; 4], below: i32) -> (i32, i32) {
    let [wl, wt, wr, wb] = work;
    let x = cursor.0.min(wr - size.0).max(wl);
    let under = cursor.1 + below;
    let y = if under + size.1 <= wb {
        under
    } else {
        cursor.1 - size.1 - below / 4
    };
    (x, y.max(wt))
}

/// What a part of a cluster does.
pub fn cluster(hit: Hit) -> Option<&'static str> {
    Some(match hit {
        Hit::New => "Open another folder as a project",
        Hit::Header => "Fold or unfold this project. Drag to move it, right click for its menu",
        Hit::Tile(_) => "Show this session on the stage. Right click for more",
        Hit::Lamp(_) => "Park this session off the stage, or bring it back. It keeps running",
        Hit::Browser(_) => "Show this session's browser (Ctrl+Shift+B on the stage)",
        Hit::Code(_) => "Open this session's worktree in VS Code",
        Hit::Page(_) => "Show this tab on the stage",
        Hit::Band(_) => "Show this session on the stage",
        Hit::Folio => "Start a Claude session in this project as a chat. Right click the header for the CLI or a terminal",
        Hit::Web => "Open this project's browser on the stage (Ctrl+Shift+B)",
        Hit::Forge => "Open this project's Forge, its files to read and make (Ctrl+Shift+O)",
        Hit::Rounds => "Show the earlier finished rounds as tiles, or fold them into this row again",
        Hit::Fold => "Hide or show the quests, the Runetome and the files",
        Hit::FilesHeader => "Fold or unfold the changed files",
        Hit::File(_) => "Open on the stage, or with Ctrl in your editor. A folder opens or closes",
        Hit::TasksHeader => "Fold or unfold the quest log. Right click to pick how quests run",
        Hit::TasksMode => "Pick how the quests run",
        Hit::TasksAdd => "Add a quest",
        Hit::Task(_) => QUEST,
        Hit::TasksGive => "Ask an agent to suggest quests for this project. You pick which go in the log",
        Hit::TaskApprove(_) => "Mark this quest completed",
        Hit::TomeHeader => "Fold or unfold the Runetome. Right click for more",
        Hit::Stone(_) => "Cast this stone, drag it onto a session, or drag it within the tome to move it. Right click for more",
        Hit::Nothing => return None,
    })
}

/// What a click on a quest's row does.
const QUEST: &str =
    "Read this quest before taking it on, or show the session doing it. Right click for more";

/// What hovering a quest says: its whole title first when the row cut it
/// short (`title` is None when the row shows all of it), then for a
/// blocked one what the human would do or why, which the row has no room
/// for, then apart from it what a click does.
pub fn quest(title: Option<&str>, why: Option<&str>) -> String {
    let head = [title, why]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    headed(Some(&head), QUEST)
}

/// `head` set apart above `rest`, or `rest` alone when there is no head.
pub fn headed(head: Option<&str>, rest: &str) -> String {
    match head.map(str::trim).filter(|h| !h.is_empty()) {
        Some(h) => format!("{h}\n\n{rest}"),
        None => rest.to_string(),
    }
}

/// Whether text `full` DIPs wide was cut short in `room` DIPs. Half a DIP
/// of slack, so a title that only just fits is not told twice.
pub fn cut(full: f32, room: f32) -> bool {
    full > room + 0.5
}

/// The most of a path a line shows. Past it the middle goes, since the
/// drive and the folder itself are what tell two projects apart.
const PATH_MAX: usize = 180;

/// Where a project is, for the line on its title: its folder on this PC,
/// spelled as Windows spells it, or for one on a brother (`brother` is the
/// brother's name and the project's) where it is, since this PC never
/// learns the folder there. None when nothing is known.
pub fn whereabouts(dir: Option<&str>, brother: Option<(&str, &str)>) -> Option<String> {
    if let Some((name, project)) = brother {
        return Some(format!("{project} on {name}, a linked PC"));
    }
    let dir = dir?.trim().trim_end_matches(['/', '\\']);
    (!dir.is_empty()).then(|| middle(&dir.replace('/', "\\"), PATH_MAX))
}

/// `s` at most `max` characters, its middle given up for an ellipsis.
fn middle(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        return s.to_string();
    }
    let keep = max.saturating_sub(1);
    let front = keep / 2;
    let back = keep - front;
    let head: String = s.chars().take(front).collect();
    let tail: String = s.chars().skip(n - back).collect();
    format!("{head}\u{2026}{tail}")
}

/// What a part of the start window does.
pub fn start(hit: StartHit) -> Option<&'static str> {
    Some(match hit {
        StartHit::Open => "Pick a folder to open as a project",
        StartHit::Recent(_) => "Open this project again",
        StartHit::Nothing => return None,
    })
}

/// What a part of the usage window does, `row` naming the setting row and
/// `locked` saying whether the padlock is closed.
pub fn usage(hit: UsageHit, row: Option<Row>, locked: bool) -> Option<&'static str> {
    Some(match (hit, row) {
        (UsageHit::Lock, _) if locked => "Unpin, so this scrolls with the tiles and drags",
        (UsageHit::Lock, _) => "Pin this to the top while the tiles below it scroll",
        (UsageHit::Limits, _) => "Fold or unfold the limits",
        (UsageHit::Setting(_), Some(Row::Model)) => "Pick the model new sessions start with",
        (UsageHit::Setting(_), Some(Row::Effort)) => "Pick how hard new sessions think",
        (UsageHit::Setting(_), Some(Row::LocalModels)) => {
            "Auto: Horadric gives small jobs and simple quests to the model on this PC when that \
             fits, and keeps the rest on Claude"
        }
        (UsageHit::Setting(_), Some(Row::Permissions)) => {
            "Pick what new sessions may do without asking"
        }
        (UsageHit::Setting(_), Some(Row::Account)) => "Switch to another account",
        (UsageHit::Setting(_), Some(Row::Version)) => "Read the release notes",
        (UsageHit::Search, _) => "Find any conversation in any project, and carry it on",
        (UsageHit::Setting(_), None) | (UsageHit::Nothing, _) => return None,
    })
}

/// A row of the usage window, as far as its line goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    Model,
    Effort,
    LocalModels,
    Permissions,
    Account,
    Version,
}

/// What a key of the stage's caption does, `zoomed` while the stage fills
/// the screen.
pub fn caption(hit: CaptionHit, zoomed: bool) -> Option<&'static str> {
    Some(match hit {
        CaptionHit::Min => "Minimize",
        CaptionHit::Max if zoomed => "Restore down",
        CaptionHit::Max => "Maximize",
        CaptionHit::Close => "Close the stage. The sessions keep running",
        // Its line depends on the portal, see `portal_key::Look::tip`.
        CaptionHit::Portal | CaptionHit::Bar => return None,
    })
}

/// A key of a pane's header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Zoom,
    Close,
}

/// What a pane shows, as far as what its cross does goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shows {
    Agent,
    Shell,
    File,
    Browser,
    Sanctuary,
}

/// What a key of a pane's header does, `zoomed` while the pane fills the
/// stage.
pub fn pane(key: Key, shows: Shows, zoomed: bool) -> &'static str {
    match (key, shows) {
        (Key::Zoom, _) if zoomed => "Put this pane back beside the others (Ctrl+Shift+Enter)",
        (Key::Zoom, _) => "Fill the stage with this pane (Ctrl+Shift+Enter). Ctrl+Alt and an arrow moves to the next pane",
        (Key::Close, Shows::Agent) => "End this session for good",
        (Key::Close, Shows::Shell) => "Close this terminal",
        (Key::Close, Shows::File) => "Close this file (Esc)",
        (Key::Close, Shows::Browser) => "Close the browser",
        (Key::Close, Shows::Sanctuary) => "Close the Arcane Sanctuary",
    }
}

/// What a key of the browser's bar does, `docked` naming the side of the
/// stage the browser stands on. The address field says so itself.
pub fn bar(hit: BarHit, docked: Option<Side>) -> Option<&'static str> {
    Some(match hit {
        BarHit::Back => "Back (Alt+Left)",
        BarHit::Forward => "Forward (Alt+Right)",
        BarHit::Reload => "Reload (F5)",
        BarHit::Size => "Pick the size the page is laid out at",
        BarHit::Place(side) if docked == Some(side) => "Put the browser back in the grid",
        BarHit::Place(Side::Left) => "Stand the browser on the left of the stage",
        BarHit::Place(Side::Top) => "Stand the browser along the top of the stage",
        BarHit::Place(Side::Right) => "Stand the browser on the right of the stage",
        BarHit::Pop => "Pop the browser out into a window of its own",
        BarHit::Field => return None,
    })
}

/// What the reload button says while the page loads and it is a cross.
pub const STOP_LOADING: &str = "Stop loading this page (Esc)";

/// What a button of the address bar does while the browser stands in a
/// window of its own: the pop and place buttons take it back to the stage.
pub fn popped_bar(hit: BarHit) -> Option<&'static str> {
    Some(match hit {
        BarHit::Pop => "Put the browser back on the stage",
        BarHit::Place(Side::Left) => "Put the browser back on the stage, on its left",
        BarHit::Place(Side::Top) => "Put the browser back on the stage, along its top",
        BarHit::Place(Side::Right) => "Put the browser back on the stage, on its right",
        _ => return bar(hit, None),
    })
}

/// What a place button of the sanctuary's header does, `docked` naming
/// the side of the stage it stands on.
pub fn sky_place(side: Side, docked: Option<Side>) -> &'static str {
    match side {
        _ if docked == Some(side) => "Put the Arcane Sanctuary back in the grid",
        Side::Left => "Stand the Arcane Sanctuary on the left of the stage",
        Side::Top => "Stand the Arcane Sanctuary along the top of the stage",
        Side::Right => "Stand the Arcane Sanctuary on the right of the stage",
    }
}

/// What hovering a tab says: its page's name in whole, since its key cuts
/// it short or shows none of it, and the site it is on (`address` is the
/// page's without its scheme), then apart from them what a click does.
pub fn tab_named(name: &str, address: &str) -> String {
    let name = name.trim();
    let site = address.split(['/', '?', '#']).next().unwrap_or_default();
    // A page with no title is named by its address, which says the site.
    let site = Some(site).filter(|s| !name.contains(s));
    let head: Vec<&str> = [Some(name), site]
        .into_iter()
        .flatten()
        .filter(|l| !l.is_empty())
        .collect();
    headed(Some(&head.join("\n")), tab(TabHit::Tab(0)))
}

/// What a part of the browser's tab strip does.
pub fn tab(hit: TabHit) -> &'static str {
    match hit {
        TabHit::Tab(_) => "Show this tab. A middle click closes it. Ctrl+Tab steps through the tabs, Ctrl+1 to 9 jumps to one",
        TabHit::Close(_) => "Close this tab (Ctrl+W)",
        TabHit::New => "Open a new tab (Ctrl+T)",
        TabHit::Forge => "The Forge: this project's files, to open one or start one (Ctrl+Shift+O)",
    }
}

thread_local! {
    static TIPS: RefCell<Tips> = RefCell::new(Tips::default());
    static PLATE: RefCell<Option<Box<Plate>>> = const { RefCell::new(None) };
    static SHARED: RefCell<Option<Rc<Shared>>> = const { RefCell::new(None) };
    static TIMER: Cell<usize> = const { Cell::new(0) };
    static EPOCH: Instant = Instant::now();
}

fn now() -> u64 {
    EPOCH.with(|e| e.elapsed().as_millis() as u64)
}

/// The cursor moved over `owner` and is on what `text` describes, or on
/// nothing that has a line.
pub fn over(shared: &Rc<Shared>, owner: HWND, text: Option<&'static str>) {
    over_line(shared, owner, text.map(Cow::Borrowed));
}

/// As [`over`], for a line made while the app runs.
pub fn over_line(shared: &Rc<Shared>, owner: HWND, text: Option<Line>) {
    let item = text.as_deref().map_or(0, hash);
    over_item(shared, owner, item, text);
}

/// As [`over_line`], naming what is under the cursor by `item`, so its
/// line can change without counting as a move onto something else.
pub fn over_item(shared: &Rc<Shared>, owner: HWND, item: u64, text: Option<Line>) {
    SHARED.with(|s| {
        if s.borrow().is_none() {
            *s.borrow_mut() = Some(Rc::clone(shared));
        }
    });
    let next = TIPS.with(|t| {
        t.borrow_mut()
            .over_item(owner.0 as isize, item, text, now())
    });
    act(next);
}

/// The cursor left `owner`.
pub fn away(owner: HWND) {
    act(TIPS.with(|t| t.borrow_mut().away(owner.0 as isize, now())));
}

/// A mouse button went down on `owner`.
pub fn press(owner: HWND) {
    act(TIPS.with(|t| t.borrow_mut().press(owner.0 as isize)));
}

/// A name for anything hashable, to tell items apart by.
pub fn hash(of: impl std::hash::Hash) -> u64 {
    use std::hash::Hasher;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    of.hash(&mut h);
    h.finish()
}

fn act(next: Do) {
    match next {
        Do::Nothing => {}
        Do::Hide => {
            stop_timer();
            close();
        }
        Do::Wait(ms) => {
            stop_timer();
            close();
            let id = unsafe { SetTimer(None, 0, ms as u32, Some(fire)) };
            TIMER.with(|t| t.set(id));
        }
        Do::Show(text) => {
            stop_timer();
            close();
            show(text);
        }
    }
}

fn stop_timer() {
    let id = TIMER.with(|t| t.replace(0));
    if id != 0 {
        unsafe {
            let _ = KillTimer(None, id);
        }
    }
}

unsafe extern "system" fn fire(_: HWND, _: u32, _: usize, _: u32) {
    stop_timer();
    act(TIPS.with(|t| t.borrow_mut().due()));
}

fn close() {
    if let Some(p) = PLATE.with(|p| p.borrow_mut().take()) {
        unsafe {
            let _ = DestroyWindow(p.hwnd.get());
        }
    }
}

/// Closes the line and lets go of what it draws with, as the app quits.
pub fn release() {
    close();
    SHARED.with(|s| s.borrow_mut().take());
}

fn show(text: Line) {
    let Some(shared) = SHARED.with(|s| s.borrow().clone()) else {
        return;
    };
    match Plate::open(shared, &text) {
        Ok(p) => PLATE.with(|slot| *slot.borrow_mut() = Some(p)),
        Err(e) => eprintln!("horadric: cannot show the line \"{text}\": {e}"),
    }
}

fn register_class() {
    thread_local!(static DONE: Cell<bool> = const { Cell::new(false) });
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else {
            return;
        };
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: module.into(),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassW(&wc);
    }
}

struct Plate {
    hwnd: Cell<HWND>,
    shared: Rc<Shared>,
    target: RefCell<Option<Target>>,
    text: IDWriteTextLayout,
    /// In DIPs.
    size: (f32, f32),
    scale: f32,
}

impl Plate {
    fn open(shared: Rc<Shared>, text: &str) -> Result<Box<Self>> {
        register_class();
        let mut cursor = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut cursor);
        }
        let monitor = unsafe { MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST) };
        let (mut dx, mut dy) = (96u32, 96u32);
        unsafe {
            let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        }
        let s = dx.max(96) as f32 / 96.0;
        let layout = render::wrapped(&shared.gpu, &shared.gpu.small, text, MAX_W)?;
        let (tw, th) = render::text_size(&layout);
        let size = (tw.ceil() + 2.0 * PAD_X, th.ceil() + 2.0 * PAD_Y);
        let px = ((size.0 * s).round() as i32, (size.1 * s).round() as i32);
        let (x, y) = place(
            (cursor.x, cursor.y),
            px,
            work_area(monitor),
            (BELOW * s).round() as i32,
        );
        let plate = Box::new(Plate {
            hwnd: Cell::new(HWND::default()),
            shared,
            target: RefCell::new(None),
            text: layout,
            size,
            scale: s,
        });
        unsafe {
            // Born where it shows and at its size: a window that starts
            // elsewhere and moves has been seen not to paint.
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
                CLASS,
                w!(""),
                WS_POPUP,
                x,
                y,
                px.0,
                px.1,
                None,
                None,
                Some(GetModuleHandleW(None)?.into()),
                Some(&*plate as *const Plate as *const c_void),
            )?;
            plate.hwnd.set(hwnd);
            let pref: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUNDSMALL;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &pref as *const _ as *const c_void,
                std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
            );
            backdrop::border(hwnd, None);
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        Ok(plate)
    }

    fn paint(&self) {
        let mut slot = self.target.borrow_mut();
        if slot.is_none() {
            let s = self.scale;
            let (w, h) = (
                (self.size.0 * s).round() as u32,
                (self.size.1 * s).round() as u32,
            );
            match Target::new(
                &self.shared.gpu,
                self.hwnd.get(),
                w,
                h,
                (s * 96.0).round() as u32,
            ) {
                Ok(t) => *slot = Some(t),
                Err(e) => {
                    eprintln!("horadric: render target for a line: {e}");
                    return;
                }
            }
        }
        let failed = slot
            .as_ref()
            .map(|t| t.draw_tip(&self.shared.metrics, &self.text, self.size, (PAD_X, PAD_Y)))
            .is_some_and(|r| r.is_err());
        if failed {
            *slot = None;
        }
    }

    fn handle(&self, msg: u32) -> Option<LRESULT> {
        match msg {
            WM_PAINT => {
                self.paint();
                unsafe {
                    let _ = ValidateRect(Some(self.hwnd.get()), None);
                }
                Some(LRESULT(0))
            }
            WM_ERASEBKGND => Some(LRESULT(1)),
            // The cursor goes through it to whatever is under it.
            WM_NCHITTEST => Some(LRESULT(HTTRANSPARENT as isize)),
            WM_MOUSEACTIVATE => Some(LRESULT(MA_NOACTIVATE as isize)),
            _ => None,
        }
    }
}

/// The work area of `monitor`, as left, top, right, bottom.
fn work_area(monitor: windows::Win32::Graphics::Gdi::HMONITOR) -> [i32; 4] {
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            let w = info.rcWork;
            [w.left, w.top, w.right, w.bottom]
        } else {
            [0, 0, 1280, 720]
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lparam.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Plate;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    if msg == WM_NCDESTROY {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    // The Box lives in PLATE until after the window is destroyed.
    let plate = &*ptr;
    match plate.handle(msg) {
        Some(r) => r,
        None => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quest_cut_short_says_its_whole_title_before_what_a_click_does() {
        let title = "Recheck Google index status around 2026-10-15 (python tools/gsc.py inspect each sitemap URL)";
        let padded = format!(" {title} ");
        let tip = quest(Some(&padded), None);
        let lines: Vec<&str> = tip.lines().collect();
        assert_eq!(lines, [title, "", QUEST]);
        let tip = quest(Some(title), Some(" Pick a name "));
        let lines: Vec<&str> = tip.lines().collect();
        assert_eq!(lines, [title, "Pick a name", "", QUEST]);
        assert_eq!(quest(Some(title), Some(" ")), quest(Some(title), None));
    }

    #[test]
    fn a_quest_shown_whole_says_only_what_a_click_does() {
        assert_eq!(quest(None, None), QUEST);
        let tip = quest(None, Some("Pick a name"));
        let lines: Vec<&str> = tip.lines().collect();
        assert_eq!(lines, ["Pick a name", "", QUEST]);
    }

    #[test]
    fn a_head_stands_apart_above_the_rest() {
        assert_eq!(headed(Some(" a "), "b"), "a\n\nb");
        assert_eq!(headed(Some(" "), "b"), "b");
        assert_eq!(headed(None, "b"), "b");
    }

    #[test]
    fn only_text_wider_than_its_room_was_cut() {
        assert!(cut(120.0, 100.0));
        assert!(!cut(100.0, 100.0));
        assert!(!cut(100.4, 100.0));
        assert!(!cut(80.0, 100.0));
    }

    #[test]
    fn a_local_project_is_where_its_folder_is() {
        assert_eq!(
            whereabouts(Some("C:/Code/Horadric/"), None).as_deref(),
            Some(r"C:\Code\Horadric")
        );
        assert_eq!(
            whereabouts(Some(r"C:\Users\Me\OneDrive - Work\horadric.dev"), None).as_deref(),
            Some(r"C:\Users\Me\OneDrive - Work\horadric.dev")
        );
        assert_eq!(whereabouts(Some("  "), None), None);
        assert_eq!(whereabouts(None, None), None);
    }

    #[test]
    fn a_project_on_a_brother_says_which_brother() {
        let line = whereabouts(Some("ignored"), Some(("Workshop", "horadric"))).unwrap();
        assert_eq!(line, "horadric on Workshop, a linked PC");
    }

    #[test]
    fn a_very_long_path_gives_up_its_middle() {
        let long = format!(r"C:\{}\project", "deep\\".repeat(60));
        let line = whereabouts(Some(&long), None).unwrap();
        assert_eq!(line.chars().count(), PATH_MAX);
        assert!(line.starts_with(r"C:\deep"));
        assert!(line.ends_with(r"\project"));
        assert!(line.contains('\u{2026}'));
        let short = r"C:\Code\App";
        assert_eq!(whereabouts(Some(short), None).as_deref(), Some(short));
    }

    #[test]
    fn a_line_waits_for_the_cursor_to_rest_then_shows() {
        let mut t = Tips::default();
        assert_eq!(t.over(1, Some("a".into()), 0), Do::Wait(DELAY));
        assert_eq!(t.over(1, Some("a".into()), 100), Do::Nothing);
        assert_eq!(t.due(), Do::Show("a".into()));
        assert_eq!(t.due(), Do::Nothing);
    }

    #[test]
    fn the_next_button_shows_at_once_while_one_shows() {
        let mut t = Tips::default();
        t.over(1, Some("a".into()), 0);
        t.due();
        assert_eq!(t.over(1, Some("b".into()), 700), Do::Show("b".into()));
    }

    #[test]
    fn a_short_gap_between_buttons_still_shows_at_once() {
        let mut t = Tips::default();
        t.over(1, Some("a".into()), 0);
        t.due();
        assert_eq!(t.over(1, None, 1000), Do::Hide);
        assert_eq!(
            t.over(1, Some("b".into()), 1000 + RESHOW - 1),
            Do::Show("b".into())
        );
    }

    #[test]
    fn after_a_long_gap_it_waits_again() {
        let mut t = Tips::default();
        t.over(1, Some("a".into()), 0);
        t.due();
        t.over(1, None, 1000);
        assert_eq!(t.over(1, Some("b".into()), 1000 + RESHOW), Do::Wait(DELAY));
    }

    #[test]
    fn moving_off_before_the_wait_is_over_shows_nothing() {
        let mut t = Tips::default();
        t.over(1, Some("a".into()), 0);
        assert_eq!(t.over(1, None, 100), Do::Hide);
        assert_eq!(t.due(), Do::Nothing);
        // And it never showed, so the next one waits.
        assert_eq!(t.over(1, Some("b".into()), 150), Do::Wait(DELAY));
    }

    #[test]
    fn a_click_hides_it_until_the_cursor_moves_on() {
        let mut t = Tips::default();
        t.over(1, Some("a".into()), 0);
        t.due();
        assert_eq!(t.press(1), Do::Hide);
        assert_eq!(t.over(1, Some("a".into()), 900), Do::Nothing);
        assert_eq!(t.due(), Do::Nothing);
        assert_eq!(t.over(1, Some("b".into()), 950), Do::Wait(DELAY));
    }

    #[test]
    fn a_line_that_changes_on_the_same_item_stays_away_after_a_click() {
        let mut t = Tips::default();
        t.over_item(1, 7, Some("a".into()), 0);
        t.due();
        assert_eq!(t.press(1), Do::Hide);
        assert_eq!(t.over_item(1, 7, Some("a, cut".into()), 50), Do::Nothing);
        assert_eq!(t.due(), Do::Nothing);
        // Onto something else, it is told again after the wait.
        assert_eq!(t.over_item(1, 8, Some("b".into()), 900), Do::Wait(DELAY));
    }

    #[test]
    fn a_click_away_on_one_row_does_not_hide_the_next_with_the_same_words() {
        let mut t = Tips::default();
        t.over_item(1, 7, Some("a".into()), 0);
        t.due();
        assert_eq!(t.press(1), Do::Hide);
        assert_eq!(t.over_item(1, 8, Some("a".into()), 900), Do::Wait(DELAY));
    }

    #[test]
    fn a_line_showing_takes_the_new_words_of_its_item() {
        let mut t = Tips::default();
        t.over_item(1, 7, Some("a".into()), 0);
        t.due();
        assert_eq!(
            t.over_item(1, 7, Some("a, cut".into()), 50),
            Do::Show("a, cut".into())
        );
        // Still waiting, the wait shows the new words when it is over.
        let mut t = Tips::default();
        t.over_item(1, 7, Some("a".into()), 0);
        assert_eq!(t.over_item(1, 7, Some("a2".into()), 100), Do::Nothing);
        assert_eq!(t.due(), Do::Show("a2".into()));
    }

    #[test]
    fn a_late_leave_from_the_window_left_behind_changes_nothing() {
        let mut t = Tips::default();
        t.over(1, Some("a".into()), 0);
        t.over(2, Some("b".into()), 10);
        assert_eq!(t.away(1, 20), Do::Nothing);
        assert_eq!(t.due(), Do::Show("b".into()));
        assert_eq!(t.press(1), Do::Nothing);
        assert_eq!(t.away(2, 30), Do::Hide);
    }

    #[test]
    fn the_same_line_in_another_window_starts_over() {
        let mut t = Tips::default();
        t.over(1, Some("a".into()), 0);
        assert_eq!(t.over(2, Some("a".into()), 10), Do::Wait(DELAY));
    }

    #[test]
    fn the_plate_sits_under_the_cursor() {
        assert_eq!(
            place((100, 100), (50, 20), [0, 0, 800, 600], 20),
            (100, 120)
        );
    }

    #[test]
    fn the_plate_stays_inside_the_work_area() {
        assert_eq!(
            place((790, 100), (50, 20), [0, 0, 800, 600], 20),
            (750, 120)
        );
        assert_eq!(place((-5, 100), (50, 20), [0, 0, 800, 600], 20), (0, 120));
    }

    #[test]
    fn at_the_bottom_it_goes_above_the_cursor() {
        assert_eq!(
            place((100, 590), (50, 20), [0, 0, 800, 600], 20),
            (100, 565)
        );
    }

    #[test]
    fn every_part_of_a_cluster_that_lights_has_a_line() {
        let all = [
            Hit::New,
            Hit::Header,
            Hit::Tile(0),
            Hit::Lamp(0),
            Hit::Browser(0),
            Hit::Code(0),
            Hit::Folio,
            Hit::Web,
            Hit::Forge,
            Hit::Rounds,
            Hit::Fold,
            Hit::Band(0),
            Hit::FilesHeader,
            Hit::File(0),
            Hit::TasksHeader,
            Hit::TasksMode,
            Hit::TasksAdd,
            Hit::TasksGive,
            Hit::Task(0),
            Hit::TaskApprove(0),
            Hit::TomeHeader,
            Hit::Stone(0),
        ];
        for h in all {
            assert!(cluster(h).is_some(), "{h:?}");
        }
        assert_eq!(cluster(Hit::Nothing), None);
    }

    #[test]
    fn the_maximize_key_says_what_it_will_do() {
        assert_eq!(caption(CaptionHit::Max, false), Some("Maximize"));
        assert_eq!(caption(CaptionHit::Max, true), Some("Restore down"));
        assert_eq!(caption(CaptionHit::Bar, false), None);
    }

    #[test]
    fn the_start_and_usage_windows_have_lines() {
        assert!(start(StartHit::Recent(2)).is_some());
        assert_eq!(start(StartHit::Nothing), None);
        assert!(usage(UsageHit::Setting(0), Some(Row::Account), false).is_some());
        assert_eq!(usage(UsageHit::Setting(0), None, false), None);
        assert!(usage(UsageHit::Limits, None, false).is_some());
        assert_ne!(
            usage(UsageHit::Lock, None, true),
            usage(UsageHit::Lock, None, false)
        );
    }

    #[test]
    fn the_zoom_key_says_which_way_it_goes() {
        assert_ne!(
            pane(Key::Zoom, Shows::Agent, false),
            pane(Key::Zoom, Shows::Agent, true)
        );
    }

    #[test]
    fn the_cross_says_what_it_closes() {
        let all = [
            Shows::Agent,
            Shows::Shell,
            Shows::File,
            Shows::Browser,
            Shows::Sanctuary,
        ];
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                assert_ne!(pane(Key::Close, *a, false), pane(Key::Close, *b, false));
            }
        }
    }

    #[test]
    fn a_place_key_on_the_side_the_browser_is_on_puts_it_back() {
        let back = bar(BarHit::Place(Side::Left), Some(Side::Left));
        assert_eq!(back, Some("Put the browser back in the grid"));
        assert_ne!(bar(BarHit::Place(Side::Left), Some(Side::Right)), back);
        assert_ne!(bar(BarHit::Place(Side::Top), None), back);
        assert_eq!(bar(BarHit::Field, None), None);
    }

    #[test]
    fn a_tab_says_its_name_and_site_before_what_a_click_does() {
        let does = tab(TabHit::Tab(0));
        assert_eq!(
            tab_named(" Pull requests ", "github.com/acme/site/pulls?q=open"),
            format!("Pull requests\ngithub.com\n\n{does}")
        );
        // A page named by its address does not say its site twice.
        assert_eq!(
            tab_named("localhost:3000/login", "localhost:3000/login"),
            format!("localhost:3000/login\n\n{does}")
        );
        // A blank tab says only what a click does.
        assert_eq!(tab_named("", ""), does);
    }

    #[test]
    fn no_line_uses_a_dash() {
        let mut lines: Vec<&str> = Vec::new();
        lines.extend(cluster(Hit::Tile(0)));
        lines.extend(cluster(Hit::File(0)));
        for k in [Key::Zoom, Key::Close] {
            for s in [
                Shows::Agent,
                Shows::Shell,
                Shows::File,
                Shows::Browser,
                Shows::Sanctuary,
            ] {
                lines.push(pane(k, s, false));
                lines.push(pane(k, s, true));
            }
        }
        for h in [BarHit::Back, BarHit::Size, BarHit::Place(Side::Top)] {
            lines.extend(bar(h, None));
        }
        lines.push(STOP_LOADING);
        for h in [TabHit::Tab(0), TabHit::Close(0), TabHit::New, TabHit::Forge] {
            lines.push(tab(h));
        }
        for l in lines {
            assert!(!l.contains('\u{2014}') && !l.contains('\u{2013}') && !l.contains("--"));
        }
    }
}
