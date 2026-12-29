//! The cluster window: a frameless, rounded Win32 window that never takes
//! focus. It stacks like any other window: a click brings it forward and an
//! editor can cover it.
//!
//! The rules that make it feel like part of Windows rather than an app:
//! `WS_EX_NOACTIVATE` so clicking it does not steal focus from the editor,
//! `WS_EX_TOOLWINDOW` so it stays out of alt-tab and the taskbar, DWM
//! rounded corners so it matches Windows 11, and every move or resize done
//! with `SWP_NOACTIVATE`. Dragging is handled by hand for the same reason:
//! the system move loop would activate the window.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use horadric_core::rounds;
use horadric_core::tasks::{Mark, Mode};
use horadric_core::{format_age, Defaults, Registry, Session, Usage};
use windows::core::{w, Result, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DwmSetWindowAttribute, DWMWA_CLOAKED, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND, DWM_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Gdi::{
    InvalidateRect, MonitorFromRect, ScreenToClient, ValidateRect, MONITOR_DEFAULTTONULL,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    VK_CONTROL,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, GetWindow, GetWindowLongPtrW,
    GetWindowLongW, GetWindowRect, IsIconic, IsWindowVisible, KillTimer, LoadCursorW, PostMessageW,
    RegisterClassW, SetCursor, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, GWL_EXSTYLE, GW_HWNDPREV, HWND_NOTOPMOST,
    HWND_TOPMOST, IDC_ARROW, IDC_HAND, MA_NOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SW_HIDE, SW_SHOWNOACTIVATE, WM_APP, WM_CAPTURECHANGED, WM_DPICHANGED,
    WM_ERASEBKGND, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_NCCREATE, WM_NCDESTROY, WM_PAINT, WM_RBUTTONUP, WM_SHOWWINDOW, WM_SIZE, WM_TIMER,
    WM_WINDOWPOSCHANGED, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
    WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::anim::{self, TileIn};
use crate::app::{self, Input};
use crate::appear;
use crate::backdrop;
use crate::board::{self, Board, RowState};
use crate::files::{Change, Expansion, Row, Tree};
use crate::glyphs::Font;
use crate::layout::{self, ClusterLayout, Hit, Metrics};
use crate::motion;
pub use crate::project::{folder_key, project_key, project_name};
use crate::render::{
    FilesScene, Flight, Gpu, Scene, Target, TaskRow, TasksScene, Titled, TomeScene, TomeStone,
    TRACE_BARS,
};
use crate::theme;
use crate::tip;
use crate::town;
use crate::watch::{self, Slot, Watcher};
use crate::web::{self, TabTile};

pub(crate) const CLASS: PCWSTR = w!("HoradricCluster");
const DRAG_THRESHOLD: i32 = 4;
/// The watcher left a fresh file tree in the slot.
const WM_CLUSTER_FILES: u32 = WM_APP + 20;
/// A finished task's row has folded away: the tasks tile lays out again.
const WM_CLUSTER_REFIT: u32 = WM_APP + 21;
/// The windows crate files this under `Win32_UI_Controls`, a large feature
/// to turn on for one number.
const WM_MOUSELEAVE: u32 = 0x02A3;
/// Rows the files tile scrolls per notch of the wheel.
const WHEEL_ROWS: i32 = 3;
/// Asks for the next frame while something moves.
const ANIM_TIMER: usize = 7;

/// What the windows share with the app: GPU objects, the terminal font,
/// the session store, the order of each project's sessions, which are on
/// the stage and which have a browser open, the account's usage and the
/// defaults for new sessions.
pub struct Shared {
    pub gpu: Gpu,
    pub font: Font,
    pub metrics: Metrics,
    pub registry: Arc<Mutex<Registry>>,
    /// Each project's sessions in the order its tiles and the stage's grid
    /// both show them, by project key. Paused ones keep their place.
    pub orders: RefCell<HashMap<String, Vec<String>>>,
    pub staged: RefCell<HashSet<String>>,
    /// Sessions whose panes are kept off the stage while they run on, so
    /// the grid holds only the ones you are looking at.
    pub parked: RefCell<HashSet<String>>,
    /// The session whose pane has the keyboard, or last had it.
    pub active: RefCell<Option<String>>,
    pub browsing: RefCell<HashSet<String>>,
    /// Claude's limits, written by the feeder thread as status lines
    /// arrive. They go with the account, see `accounts`.
    pub usage: Arc<Mutex<Option<Usage>>>,
    /// The account in use, as the usage window names it.
    pub account: RefCell<Option<String>>,
    /// What the sessions Horadric starts get.
    pub defaults: RefCell<Defaults>,
    /// Each project's task list as last read, by project key.
    pub boards: RefCell<HashMap<String, Board>>,
    /// Each project's Runetome as last read, by project key, the empty
    /// stone last.
    pub tomes: RefCell<HashMap<String, Vec<TomeStone>>>,
    /// The quests Warriv has, by project key: blocked or tangled ones it
    /// settles before the human hears of them. None with Warriv off.
    pub warriv: RefCell<HashMap<String, BTreeSet<String>>>,
    /// The projects where Warriv, a reviewer or an errand is at work, by
    /// key: their quests tile breathes in Warriv's gold.
    pub astir: RefCell<HashSet<String>>,
    /// What the quests tile says of Warriv, by project key, and its ink.
    /// None while it sleeps with wakes left and does not drive.
    pub warriv_line: RefCell<HashMap<String, (String, board::Ink)>>,
}

impl Shared {
    /// What the sessions Horadric starts get, now.
    pub fn defaults(&self) -> Defaults {
        self.defaults.borrow().clone()
    }

    /// The limits as last heard.
    pub fn usage_now(&self) -> Option<Usage> {
        self.usage.lock().ok()?.clone()
    }
}

/// One project cluster on screen.
pub struct Cluster {
    pub hwnd: HWND,
    /// Project key: sessions whose project key matches are shown here.
    pub key: String,
    pub name: String,
    pub collapsed: bool,
    /// The project folder, as a session spelled it.
    dir: Option<PathBuf>,
    files: RefCell<Files>,
    tasks: RefCell<Tasks>,
    tome: RefCell<Tome>,
    /// The quests, the Runetome and the files hidden together by the
    /// divider under the New chat row.
    lower_hidden: Cell<bool>,
    /// A bot's earlier finished rounds shown as tiles, not as one row.
    rounds_open: Cell<bool>,
    watcher: Option<Watcher>,
    shared: Rc<Shared>,
    target: RefCell<Option<Target>>,
    drag: RefCell<Option<Drag>>,
    lift: RefCell<Option<Lift>>,
    layout: RefCell<ClusterLayout>,
    /// What the cursor is over, for the buttons to light up.
    hot: Cell<Hit>,
    /// What the left button went down on, until it comes up or a drag
    /// starts.
    pressed: Cell<Option<Hit>>,
    /// A WM_MOUSELEAVE has been asked for and not yet sent.
    tracking: Cell<bool>,
    /// Where each tile has got to on its way somewhere.
    tiles: RefCell<anim::Tiles>,
    /// How lit each bay button is, fading with the cursor.
    glow: RefCell<anim::Glow>,
    /// Task rows done a moment ago, struck through and folding away.
    finishing: RefCell<anim::Finishing>,
    /// A finished row has folded away since the last layout.
    refit_due: Cell<bool>,
    /// Lights flying from a task's row to the session that took it.
    handoffs: RefCell<anim::Handoffs>,
    /// Tiles whose sessions have gone, fading out where they were.
    leaving: RefCell<anim::Leaving<(layout::Rect, Rc<Session>)>>,
    /// The frame interval the animation timer runs at, if it runs.
    frames: Cell<Option<Duration>>,
    /// Frames were wanted but nobody could see them, so the timer was
    /// stopped. The second's tick or the window being moved or shown
    /// looks again.
    asleep: Cell<bool>,
    /// Something besides the moving light changed, so the kept layer of
    /// what holds still has to be drawn again.
    dirty: Cell<bool>,
    /// What the kept layer was last drawn from, so an event for another
    /// project, or one that changed nothing here, draws nothing.
    drawn: RefCell<Option<Still>>,
    /// The tiles' clock readings at the last tick, so the tick redraws only
    /// when an age or a trace has moved.
    clock: RefCell<Vec<Clock>>,
}

/// What the kept layer shows, besides the clock and the cursor.
#[derive(PartialEq)]
struct Still {
    layout: ClusterLayout,
    sessions: Vec<Rc<Session>>,
    rounds: Option<rounds::Row>,
    pages: Vec<TabTile>,
    items: Option<Vec<Item>>,
    stones: Option<Vec<TomeStone>>,
    board: Option<(String, String)>,
    /// Each session on the stage or not, then the browser.
    staged: Vec<bool>,
    parked: Vec<bool>,
    active: Option<String>,
    astir: bool,
}

/// What a tile shows that moves with time alone: its age, and its trace
/// of the last minutes, the trace's slide rounded to a quarter bar.
#[derive(PartialEq)]
struct Clock {
    age: String,
    trace: Vec<u8>,
    slide: u8,
}

impl Clock {
    fn of(s: &Session, now: SystemTime) -> Clock {
        let (bars, scrolled) = s.trace(now, TRACE_BARS);
        let busy = bars.iter().any(|&b| b > 0.0);
        Clock {
            age: format_age(now.duration_since(s.since).unwrap_or_default()),
            trace: bars.iter().map(|b| (b * 32.0) as u8).collect(),
            slide: if busy { (scrolled * 4.0) as u8 } else { 0 },
        }
    }
}

/// A list under a project's sessions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum List {
    Files,
    Quests,
    Stones,
    All,
}

/// The files tile. It only shows once git has answered with a tree.
#[derive(Default)]
struct Files {
    slot: Slot,
    tree: Option<Tree>,
    view: Expansion,
    /// Every row, open folders expanded, rebuilt when the tree or the view
    /// changes rather than on every paint.
    rows: Vec<Row>,
    /// Rows above the top of the tile.
    scroll: usize,
    /// Folded by a click on its header.
    collapsed: bool,
    /// How tall its column lets it be below its header, in DIPs. None when
    /// the column had no room for it, which folds it too.
    room: Option<f32>,
    /// When a click last opened it, by [`OPENED`]. The oldest folds first
    /// when a column runs out of room.
    opened: u64,
}

/// Counts clicks that open a files tile, so the one opened last is the
/// last its column folds.
static OPENED: AtomicU64 = AtomicU64::new(1);

impl Files {
    fn rebuild(&mut self) {
        self.rows = self
            .tree
            .as_ref()
            .map(|t| t.rows(&self.view))
            .unwrap_or_default();
    }

    /// How tall the layout should make the tile below its header, none for
    /// no tile.
    fn wanted(&self) -> Option<f32> {
        self.tree.as_ref().map(|_| {
            if self.collapsed {
                0.0
            } else {
                self.room.unwrap_or(0.0)
            }
        })
    }

    /// Showing only its header, by a click or for want of room.
    fn folded(&self) -> bool {
        self.collapsed || self.room.is_none()
    }
}

/// The tasks tile. Every project with a folder has one, empty or not.
#[derive(Default)]
struct Tasks {
    collapsed: bool,
    /// Rows above the top of the tile.
    scroll: usize,
}

/// The Runetome. Every project with a folder has one.
#[derive(Default)]
struct Tome {
    collapsed: bool,
    /// A stone pressed, and once past the drag threshold carried.
    carry: Option<Carry>,
}

/// A stone held down: which, where the button went down on the screen,
/// where the cursor is in the window, in DIPs, and the place in the tome
/// it takes while it is carried over the tome.
struct Carry {
    i: usize,
    start: POINT,
    at: (f32, f32),
    moved: bool,
    to: Option<usize>,
}

/// A row of the tasks tile as the cluster reads it: which item, and how.
#[derive(Clone, PartialEq)]
struct Item {
    line: usize,
    title: String,
    state: RowState,
    /// What the row says in place of its state's word.
    note: Option<String>,
    /// Done a moment ago and on its way out of the tile, this far.
    finish: Option<f32>,
    /// The session that has it.
    holder: Option<String>,
    /// What hovering a blocked row says beside the title: what the human
    /// would do, else why it is blocked.
    why: Option<String>,
}

struct Drag {
    start_cursor: POINT,
    start_window: POINT,
    moved: bool,
}

/// A tile pressed, and once past the drag threshold carried, to a new
/// place among the others.
struct Lift {
    id: String,
    /// Where the button went down and the tile's top then, in DIPs.
    start_y: f32,
    start_top: f32,
    /// Its top now, following the cursor.
    top: f32,
    /// The place it takes if let go now.
    slot: usize,
    moved: bool,
}

pub fn register_class() -> Result<()> {
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        };
        // Zero means failure. Registering twice is the only realistic cause
        // and is harmless, so no error is surfaced.
        RegisterClassW(&wc);
        Ok(())
    }
}

impl Cluster {
    /// Creates the window hidden at `(x, y)` in physical pixels, then shows it
    /// without activating it.
    pub fn create(
        shared: Rc<Shared>,
        key: String,
        name: String,
        dir: Option<PathBuf>,
        x: i32,
        y: i32,
    ) -> Result<Box<Self>> {
        let n = shared
            .registry
            .lock()
            .map(|r| r.all().filter(|s| project_key(s) == key).count())
            .unwrap_or(0);
        let initial = layout::cluster(&shared.metrics, n, 0, false, None, None, None);

        let mut cluster = Box::new(Cluster {
            hwnd: HWND::default(),
            key,
            name,
            collapsed: false,
            dir,
            files: RefCell::new(Files::default()),
            tasks: RefCell::new(Tasks::default()),
            tome: RefCell::new(Tome::default()),
            lower_hidden: Cell::new(false),
            rounds_open: Cell::new(false),
            watcher: None,
            shared,
            target: RefCell::new(None),
            drag: RefCell::new(None),
            lift: RefCell::new(None),
            layout: RefCell::new(initial),
            hot: Cell::new(Hit::Nothing),
            pressed: Cell::new(None),
            tracking: Cell::new(false),
            tiles: RefCell::new(anim::Tiles::default()),
            glow: RefCell::new(anim::Glow::default()),
            leaving: RefCell::new(anim::Leaving::default()),
            finishing: RefCell::new(anim::Finishing::default()),
            handoffs: RefCell::new(anim::Handoffs::default()),
            refit_due: Cell::new(false),
            frames: Cell::new(None),
            asleep: Cell::new(false),
            dirty: Cell::new(true),
            drawn: RefCell::new(None),
            clock: RefCell::new(Vec::new()),
        });

        unsafe {
            let instance = GetModuleHandleW(None)?;
            // Size is corrected for DPI right after creation, once the
            // window knows which monitor it is on.
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                CLASS,
                w!("Horadric"),
                WS_POPUP,
                x,
                y,
                10,
                10,
                None,
                None,
                Some(instance.into()),
                Some(&*cluster as *const Cluster as *const c_void),
            )?;
            cluster.hwnd = hwnd;
            // The town is not a repository, so it has no files tile.
            if let Some(dir) = cluster.dir.clone().filter(|_| !town::is(&cluster.key)) {
                let slot = cluster.files.borrow().slot.clone();
                cluster.watcher = watch::start(dir, hwnd, WM_CLUSTER_FILES, slot);
            }

            let pref: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &pref as *const _ as *const c_void,
                std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
            );
            // No 1px system border: the clay has its own edge.
            backdrop::border(hwnd, None);

            cluster.fit();
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        Ok(cluster)
    }

    pub fn destroy(&self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }

    pub fn dpi(&self) -> u32 {
        unsafe { GetDpiForWindow(self.hwnd) }.max(96)
    }

    fn scale(&self) -> f32 {
        self.dpi() as f32 / 96.0
    }

    /// Window size in physical pixels for the current layout.
    pub fn size_px(&self) -> (i32, i32) {
        let l = self.layout.borrow();
        let s = self.scale();
        ((l.size.0 * s).round() as i32, (l.size.1 * s).round() as i32)
    }

    pub fn position(&self) -> (i32, i32) {
        let mut r = RECT::default();
        unsafe {
            let _ = GetWindowRect(self.hwnd, &mut r);
        }
        (r.left, r.top)
    }

    pub fn move_to(&self, x: i32, y: i32) {
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                None,
                x,
                y,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOSIZE,
            );
        }
    }

    /// Shows or hides the window, never activating it: the tiles go away
    /// with the stage and come back with it.
    pub fn set_shown(&self, shown: bool) {
        unsafe {
            let _ = ShowWindow(self.hwnd, if shown { SW_SHOWNOACTIVATE } else { SW_HIDE });
        }
    }

    /// Whether any of it can be seen.
    pub fn in_sight(&self) -> bool {
        !out_of_sight(self.hwnd)
    }

    /// Brings the window above other windows without activating it. The
    /// window never activates, so nothing else would bring it forward.
    /// `HWND_TOP` is not enough: Windows keeps a background process below the
    /// foreground window. Going topmost and straight back is allowed, and
    /// leaves the window first among the normal ones.
    pub fn raise(&self) {
        for after in [HWND_TOPMOST, HWND_NOTOPMOST] {
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(after),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
                );
            }
        }
    }

    pub fn invalidate(&self) {
        self.dirty.set(true);
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    /// The sessions that have a tile, in the order the tiles show them.
    /// What a [`Hit`]'s index counts.
    fn sessions(&self) -> Vec<Session> {
        self.folding().shown
    }

    /// The project's sessions as its tiles show them, a bot's earlier
    /// rounds parted from the rest, and a tile being carried already in
    /// the place it would take. Layout, drawing and clicks all go by this,
    /// so a tile's index means the same to each.
    fn folding(&self) -> rounds::Folding {
        let f = self.folding_at_rest();
        match self.lift.borrow().as_ref().filter(|l| l.moved) {
            Some(l) => f.carried(&l.id, l.slot),
            None => f,
        }
    }

    /// As [`Cluster::folding`], a carried tile still where it was.
    fn folding_at_rest(&self) -> rounds::Folding {
        rounds::fold(
            self.all_sessions(),
            &self.shared.staged.borrow(),
            self.rounds_open.get(),
        )
    }

    /// The top the shown tile `id` has in each place it can be carried to.
    fn carry_tops(&self, id: &str) -> Option<Vec<f32>> {
        let f = self.folding_at_rest();
        let i = f.shown.iter().position(|s| s.id == id)?;
        let rows: Vec<Option<usize>> = (0..f.shown.len()).map(|to| f.row_at(i, to)).collect();
        Some(layout::carry_tops(&self.shared.metrics, &rows))
    }

    /// Every session of the project in its order, folded away or not.
    fn all_sessions(&self) -> Vec<Session> {
        let mut v: Vec<Session> = self
            .shared
            .registry
            .lock()
            .map(|r| {
                r.all()
                    .filter(|s| project_key(s) == self.key)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        if let Some(order) = self.shared.orders.borrow().get(&self.key) {
            v.sort_by_key(|s| layout::rank(order, &s.id));
        }
        v
    }

    /// The browser's tabs, each shown as a tile. Only the town shows them:
    /// a project's browser is its sessions' to test with, and stays a pane.
    fn pages(&self) -> Vec<TabTile> {
        match town::is(&self.key) {
            true => web::tiles(&self.key),
            false => Vec::new(),
        }
    }

    /// How the cluster and its tiles are folded, as saved.
    pub fn place(&self) -> horadric_core::SavedCluster {
        horadric_core::SavedCluster {
            key: self.key.clone(),
            collapsed: self.collapsed,
            files_collapsed: self.files_collapsed(),
            tasks_collapsed: self.tasks_collapsed(),
            tome_collapsed: self.tome_collapsed(),
            lower_hidden: self.lower_hidden(),
            rounds_open: self.rounds_open.get(),
        }
    }

    pub fn set_rounds_open(&self, open: bool) {
        self.rounds_open.set(open);
    }

    pub fn lower_hidden(&self) -> bool {
        self.lower_hidden.get()
    }

    pub fn set_lower_hidden(&self, hidden: bool) {
        self.lower_hidden.set(hidden);
    }

    /// Whether the project has any of the tiles the chevron hides: every
    /// project with a folder has quests and a Runetome, and one in git
    /// has files.
    fn has_lower(&self) -> bool {
        self.dir.is_some() || self.files.borrow().tree.is_some()
    }

    /// Lays the cluster out with the tiles and the row of `folding`, the
    /// quests showing rows for `items` and the files tile `files` tall
    /// below its header, or none of the three while they are hidden.
    fn shape(
        &self,
        folding: &rounds::Folding,
        items: Option<&[Item]>,
        files: Option<f32>,
    ) -> ClusterLayout {
        let hidden = self.lower_hidden.get();
        let tasks = self.task_rows(items).filter(|_| !hidden);
        let tome = self
            .stone_count(self.stones().as_deref())
            .filter(|_| !hidden);
        layout::cluster_folding(
            &self.shared.metrics,
            folding.shown.len(),
            folding.row.map(|r| r.at),
            self.pages().len(),
            self.collapsed,
            self.has_lower(),
            tasks.as_deref().map(|a| (a, self.warriv_line().is_some())),
            tome,
            files.filter(|_| !hidden),
        )
    }

    /// Whether a quest waits on the human: one to approve, one asking,
    /// one blocked or tangled that only a person can free, one back from
    /// the cloud to merge, or one stuck on its way there. Shown on the
    /// chevron while the quests are hidden, so hiding never hides it.
    fn quests_call(items: &[Item]) -> bool {
        items.iter().any(|i| {
            i.finish.is_none()
                && matches!(
                    i.state,
                    RowState::Review
                        | RowState::Asks
                        | RowState::Blocked
                        | RowState::Tangled
                        | RowState::Landed
                        | RowState::Stuck
                )
        })
    }

    pub fn files_collapsed(&self) -> bool {
        self.files.borrow().collapsed
    }

    pub fn set_files_collapsed(&self, collapsed: bool) {
        self.files.borrow_mut().collapsed = collapsed;
    }

    pub fn tasks_collapsed(&self) -> bool {
        self.tasks.borrow().collapsed
    }

    pub fn set_tasks_collapsed(&self, collapsed: bool) {
        self.tasks.borrow_mut().collapsed = collapsed;
    }

    pub fn tome_collapsed(&self) -> bool {
        self.tome.borrow().collapsed
    }

    pub fn set_tome_collapsed(&self, collapsed: bool) {
        self.tome.borrow_mut().collapsed = collapsed;
    }

    /// Folds or opens a list under the sessions, or with [`List::All`] all
    /// of them, as a click on its header does. Whether it was so already,
    /// None when the project has none. The caller lays the tiles out.
    pub fn fold_list(&self, list: List, fold: bool) -> Option<bool> {
        let there = match list {
            List::Files => self.files.borrow().tree.is_some(),
            List::Quests | List::Stones => self.dir.is_some(),
            List::All => self.has_lower(),
        };
        if !there {
            return None;
        }
        let hidden = self.lower_hidden();
        let was = match list {
            List::All => {
                self.set_lower_hidden(fold);
                return Some(hidden == fold);
            }
            List::Quests => {
                let was = self.tasks_collapsed();
                self.set_tasks_collapsed(fold);
                was
            }
            List::Stones => {
                let was = self.tome_collapsed();
                self.set_tome_collapsed(fold);
                was
            }
            List::Files => {
                let mut f = self.files.borrow_mut();
                let was = f.folded();
                f.collapsed = fold;
                if !fold {
                    f.opened = OPENED.fetch_add(1, Ordering::Relaxed);
                }
                was
            }
        };
        // Behind the chevron an open list would not be seen.
        if !fold && hidden {
            self.set_lower_hidden(false);
        }
        Some(was == fold && (fold || !hidden))
    }

    /// The project's stones, none for a project with no folder, which has
    /// no Runetome.
    fn stones(&self) -> Option<Vec<TomeStone>> {
        self.dir.as_ref()?;
        Some(
            self.shared
                .tomes
                .borrow()
                .get(&self.key)
                .cloned()
                .unwrap_or_default(),
        )
    }

    /// How many stones the Runetome lays out, none for no tome. Folded, it
    /// lays out none.
    fn stone_count(&self, stones: Option<&[TomeStone]>) -> Option<usize> {
        let n = stones?.len();
        Some(if self.tome.borrow().collapsed { 0 } else { n })
    }

    /// The session whose tile is at this point on the screen, if this
    /// window is the one there.
    pub fn session_at(&self, at: POINT) -> Option<String> {
        if !crate::app::window_under(at, self.hwnd) {
            return None;
        }
        let mut p = at;
        unsafe {
            let _ = ScreenToClient(self.hwnd, &mut p);
        }
        let s = self.scale();
        match layout::hit(&self.layout.borrow(), p.x as f32 / s, p.y as f32 / s) {
            Hit::Tile(i) | Hit::Lamp(i) | Hit::Browser(i) | Hit::Code(i) | Hit::Band(i) => {
                self.sessions().get(i).map(|s| s.id.clone())
            }
            _ => None,
        }
    }

    /// The project's items that get a row, blocked ones first as the board
    /// orders them, with how each reads. None for a project with no folder, which gets no tile.
    fn items(&self) -> Option<Vec<Item>> {
        self.dir.as_ref()?;
        let boards = self.shared.boards.borrow();
        let Some(b) = boards.get(&self.key) else {
            return Some(Vec::new());
        };
        let registry = self.shared.registry.lock().ok();
        let state = |t: &horadric_core::tasks::Task| match &registry {
            Some(r) => board::state_in(t, r),
            None => board::row_state(t, None),
        };
        let now = crate::app::unix_now();
        let ready = horadric_core::tasks::readiness(&b.tasks);
        let warriv = self.shared.warriv.borrow();
        let with_warriv = |title: &str| warriv.get(&self.key).is_some_and(|w| w.contains(title));
        let mut items: Vec<Item> = b
            .rows()
            .into_iter()
            .map(|i| {
                let t = &b.tasks[i];
                let state =
                    board::with_warriv(board::gated(state(t), &ready[i]), with_warriv(&t.title));
                Item {
                    line: t.line,
                    title: t.title.clone(),
                    state,
                    note: b.row_note(t, &ready[i], state, now),
                    finish: None,
                    holder: t.holder.clone(),
                    why: b.why(t),
                }
            })
            .collect();
        let done = |title: &str| {
            b.tasks
                .iter()
                .find(|t| t.title == title && t.mark == Mark::Done)
        };
        let titles = items.iter().map(|i| i.title.clone()).collect();
        let (going, ended) = self
            .finishing
            .borrow_mut()
            .step(Instant::now(), titles, |t| done(t).is_some());
        if ended {
            self.refit_due.set(true);
        }
        for (at, title, p) in going {
            let line = done(&title).map_or(usize::MAX, |t| t.line);
            let item = Item {
                line,
                title,
                state: RowState::Open,
                note: None,
                finish: Some(p),
                holder: None,
                why: None,
            };
            items.insert(at.min(items.len()), item);
        }
        Some(items)
    }

    /// For each row the tasks tile shows, whether it has an approve button,
    /// none for no tile. Folded, it shows none.
    fn task_rows(&self, items: Option<&[Item]>) -> Option<Vec<bool>> {
        let items = items?;
        let t = self.tasks.borrow();
        if t.collapsed {
            return Some(Vec::new());
        }
        let shown = self.shared.metrics.task_rows;
        Some(
            items
                .iter()
                .skip(t.scroll)
                .take(shown)
                .map(|i| i.state == RowState::Review)
                .collect(),
        )
    }

    /// What the quests tile says of Warriv, and its ink. Driving is told
    /// by the mode key in gold, so the line keeps only what follows
    /// "Warriv drives", and is gone when nothing does.
    fn warriv_line(&self) -> Option<(String, board::Ink)> {
        let (words, ink) = self.shared.warriv_line.borrow().get(&self.key).cloned()?;
        if ink != board::Ink::Drives {
            return Some((words, ink));
        }
        let rest = words.strip_prefix("Warriv drives").unwrap_or(&words);
        let rest = rest.trim_start_matches([',', ' ']);
        let rest = rest.strip_prefix("and ").unwrap_or(rest);
        (!rest.is_empty()).then(|| (rest.to_string(), board::Ink::Quiet))
    }

    /// Whether Warriv drives the project, for the mode key's gold.
    fn drives(&self) -> bool {
        self.shared
            .warriv_line
            .borrow()
            .get(&self.key)
            .is_some_and(|(_, ink)| *ink == board::Ink::Drives)
    }

    /// The item on the `i`th row showing, counted from the top.
    fn item_at(&self, i: usize) -> Option<Item> {
        let scroll = self.tasks.borrow().scroll;
        self.items()?.into_iter().nth(scroll + i)
    }

    /// The window's height in physical pixels with the files tile folded:
    /// what it takes of its column before the files tiles share the rest.
    pub fn fixed_px(&self) -> i32 {
        let folded = self.files.borrow().tree.as_ref().map(|_| 0.0);
        let h = (self.shape(&self.folding(), self.items().as_deref(), folded))
            .size
            .1;
        (h * self.scale()).round() as i32
    }

    /// The fewest physical pixels of a column the window needs to show its
    /// files tile open. Counted before git has answered for a folder in
    /// git, or a project new in a column would land where its files tile
    /// has no room a moment later.
    pub fn need_px(&self) -> i32 {
        let m = &self.shared.metrics;
        let f = self.files.borrow();
        let git = f.tree.is_some() || self.dir.as_deref().is_some_and(crate::project::in_git);
        let body = git.then(|| {
            if f.collapsed {
                0.0
            } else {
                layout::min_files_body(m)
            }
        });
        drop(f);
        let h = (self.shape(&self.folding(), self.items().as_deref(), body))
            .size
            .1;
        (h * self.scale()).round() as i32
    }

    /// Whether the files tile asks its column for room, and when it was
    /// opened, which decides who folds first when there is not enough.
    pub fn files_claim(&self) -> Option<u64> {
        let f = self.files.borrow();
        (f.tree.is_some() && !f.collapsed && !self.collapsed && !self.lower_hidden.get())
            .then_some(f.opened)
    }

    /// Gives the files tile the room its column has for it, in physical
    /// pixels below its header, and fits the window to it. Every arrange
    /// gives every cluster its room, so it draws again only if that
    /// changed anything.
    pub fn set_files_room(&self, px: Option<i32>) {
        let room = px.map(|p| p as f32 / self.scale());
        self.files.borrow_mut().room = room;
        self.update();
    }

    /// Recomputes layout from the registry, resizes the window to fit and
    /// draws it again. True when the size changed, so the clusters need
    /// arranging again.
    pub fn fit(&self) -> bool {
        let changed = self.lay_out();
        self.invalidate();
        changed
    }

    /// As [`Cluster::fit`], for when the registry or the boards changed:
    /// draws again only if that changed what this cluster shows. Every hook
    /// event lands here for every cluster, and a full redraw of each is
    /// the dearest thing the app does.
    pub fn update(&self) -> bool {
        let changed = self.lay_out();
        self.refresh();
        changed
    }

    /// A brother's project's files, as it served them: shown as a local
    /// project's watcher would show them, on the same message, since a
    /// brother's cluster has no watcher of its own.
    pub fn far_tree(&self, tree: Tree) {
        if let Ok(mut s) = self.files.borrow().slot.lock() {
            *s = Some(tree);
        }
        unsafe {
            let _ = PostMessageW(Some(self.hwnd), WM_CLUSTER_FILES, WPARAM(0), LPARAM(0));
        }
    }

    /// Draws again if what it shows changed since it was last drawn.
    pub fn refresh(&self) {
        if self.drawn.borrow().as_ref() != Some(&self.still()) {
            self.invalidate();
        }
    }

    /// Once a second: draws again only if an age or a trace moved.
    pub fn tick(&self) {
        self.wake();
        let now = SystemTime::now();
        let clock: Vec<Clock> = self.sessions().iter().map(|s| Clock::of(s, now)).collect();
        if *self.clock.borrow() != clock {
            *self.clock.borrow_mut() = clock;
            self.invalidate();
        }
    }

    fn still(&self) -> Still {
        let f = self.folding();
        let sessions = f.shown.into_iter().map(Rc::new).collect();
        self.still_of(sessions, f.row, self.items())
    }

    /// What a paint drew from `sessions` and `items` holds still.
    fn still_of(
        &self,
        sessions: Vec<Rc<Session>>,
        rounds: Option<rounds::Row>,
        items: Option<Vec<Item>>,
    ) -> Still {
        let staged = {
            let staged = self.shared.staged.borrow();
            let browser = format!("{}{}", app::WEB, self.key);
            sessions
                .iter()
                .map(|s| staged.contains(&s.id))
                .chain([staged.contains(&browser)])
                .collect()
        };
        let board = self
            .shared
            .boards
            .borrow()
            .get(&self.key)
            .map(|b| (b.summary(), b.mode_key()));
        let parked = self.parked(&sessions);
        Still {
            layout: self.layout.borrow().clone(),
            sessions,
            rounds,
            pages: self.pages(),
            items,
            stones: self.stones(),
            board,
            staged,
            parked,
            active: self.shared.active.borrow().clone(),
            astir: self.shared.astir.borrow().contains(&self.key),
        }
    }

    /// Which of `sessions` are parked off the stage, in the same order.
    fn parked(&self, sessions: &[Rc<Session>]) -> Vec<bool> {
        let parked = self.shared.parked.borrow();
        sessions.iter().map(|s| parked.contains(&s.id)).collect()
    }

    fn lay_out(&self) -> bool {
        let folding = self.folding();
        let m = &self.shared.metrics;
        let items = self.items();
        {
            // Items can go from under the view: done, or taken out of the
            // file.
            let mut t = self.tasks.borrow_mut();
            let total = items.as_ref().map_or(0, Vec::len);
            t.scroll = t.scroll.min(total.saturating_sub(m.task_rows));
        }
        let wanted = self.files.borrow().wanted();
        let mut l = self.shape(&folding, items.as_deref(), wanted);
        let sessions = folding.shown;
        let marked: Vec<bool> = {
            let browsing = self.shared.browsing.borrow();
            sessions.iter().map(|s| browsing.contains(&s.id)).collect()
        };
        let coded: Vec<bool> = sessions.iter().map(|s| s.worktree.is_some()).collect();
        layout::mark(&mut l, m, &marked, &coded);
        {
            // Rows can go away under the view: a folder closed, files
            // committed. Never scroll past the last one.
            let mut f = self.files.borrow_mut();
            let shown = l.files.as_ref().map_or(0, |fl| fl.rows.len());
            f.scroll = f.scroll.min(f.rows.len().saturating_sub(shown));
        }
        *self.layout.borrow_mut() = l;
        // The layout can move a button out from under a cursor that has
        // not moved: the plus below the tiles, once a tile is added.
        if self.tracking.get() {
            self.hover(self.cursor_hit());
        }
        // Compare with the real window, not the previous layout: a window is
        // born 10 by 10 and must grow even when its layout never changes.
        let (w, h) = self.size_px();
        let mut r = RECT::default();
        unsafe {
            let _ = GetWindowRect(self.hwnd, &mut r);
        }
        let changed = (r.right - r.left, r.bottom - r.top) != (w, h);
        if changed {
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    0,
                    0,
                    w,
                    h,
                    SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOMOVE,
                );
            }
        }
        changed
    }

    /// Fits, and has the app arrange the clusters when that changed a size.
    fn refit(&self) {
        if self.fit() {
            app::push(Input::Arrange);
        }
    }

    fn paint(&self) {
        let (w, h) = self.size_px();
        let dpi = self.dpi();
        let mut slot = self.target.borrow_mut();
        if slot.is_none() {
            match Target::new(&self.shared.gpu, self.hwnd, w as u32, h as u32, dpi) {
                Ok(t) => *slot = Some(t),
                Err(e) => {
                    eprintln!("horadric: render target for {}: {e}", self.name);
                    return;
                }
            }
        }
        if std::env::var_os("HORADRIC_DEBUG").is_some() {
            eprintln!("paint {} {}x{} dpi {dpi}", self.name, w, h);
        }
        // Shared, so the tiles leaving and what holds still keep them
        // without a copy each.
        let rounds::Folding {
            shown, folded, row, ..
        } = self.folding();
        let sessions: Vec<Rc<Session>> = shown.into_iter().map(Rc::new).collect();
        let refs: Vec<&Session> = sessions.iter().map(|s| &**s).collect();
        let layout = self.layout.borrow();
        let pages = self.pages();
        let browser = format!("{}{}", app::WEB, self.key);
        let on_stage = {
            let staged = self.shared.staged.borrow();
            refs.iter().any(|s| staged.contains(&s.id)) || staged.contains(&browser)
        };
        let selected = on_stage
            .then(|| {
                let active = self.shared.active.borrow();
                refs.iter().position(|s| active.as_deref() == Some(&s.id))
            })
            .flatten();
        // The shown tab is latched in, as a session with the keyboard is,
        // while its pane has it.
        let page_selected = (on_stage && self.shared.active.borrow().as_deref() == Some(&browser))
            .then(|| pages.iter().position(|p| p.shown))
            .flatten();
        let files = self.files.borrow();
        let items = self.items();
        let tasks_scene = items.as_ref().map(|items| {
            let t = self.tasks.borrow();
            let boards = self.shared.boards.borrow();
            let b = boards.get(&self.key);
            TasksScene {
                rows: items
                    .iter()
                    .skip(t.scroll)
                    .take(layout.tasks.as_ref().map_or(0, |l| l.rows.len()))
                    .map(|i| TaskRow {
                        title: i.title.clone(),
                        state: i.state,
                        note: i.note.clone(),
                        finish: i.finish,
                    })
                    .collect(),
                total: items.len(),
                scroll: t.scroll,
                summary: b.map_or_else(String::new, Board::summary),
                mode: b.map_or_else(|| Mode::default().label().into(), Board::mode_key),
                warriv: self.warriv_line(),
                drives: self.drives(),
                collapsed: t.collapsed,
                astir: self.shared.astir.borrow().contains(&self.key),
            }
        });
        let stones = self.stones();
        // A stone carried over the tome shows in the place it would take,
        // the others closed up around it.
        let carry = self
            .tome
            .borrow()
            .carry
            .as_ref()
            .filter(|c| c.moved)
            .map(|c| (c.i, c.at, c.to));
        let stones = stones.map(|mut v| {
            if let Some((i, _, Some(to))) = carry {
                if i < v.len() && to < v.len() {
                    let s = v.remove(i);
                    v.insert(to, s);
                }
            }
            v
        });
        let tome_scene = stones.as_ref().map(|stones| TomeScene {
            stones,
            collapsed: self.tome.borrow().collapsed,
            carried: carry.map(|(i, at, to)| (to.unwrap_or(i), at)),
        });
        let hot = self.hot.get();
        let pressed = self.pressed.get();
        let lift = self.lift.borrow();
        let carried = lift.as_ref().filter(|l| l.moved);
        let held = carried.and_then(|l| refs.iter().position(|s| s.id == l.id));
        let inputs: Vec<TileIn> = refs
            .iter()
            .zip(&layout.tiles)
            .enumerate()
            .map(|(i, (s, r))| {
                let is_held = held == Some(i);
                TileIn {
                    id: &s.id,
                    phase: &s.phase,
                    y: carried.filter(|_| is_held).map_or(r.y, |l| l.top),
                    hot: is_held
                        || (pressed.is_none() && (hot == Hit::Tile(i) || hot == Hit::Band(i))),
                    held: is_held,
                    icon: theme::tile_icon(s),
                    context: s
                        .status
                        .as_ref()
                        .and_then(|st| st.context)
                        .map(|c| c / 100.0),
                }
            })
            .collect();
        let now = Instant::now();
        let looks = self.tiles.borrow_mut().step(now, &inputs);
        // Only the bays rise and sink; the other buttons are lit or not.
        let bay = matches!(hot, Hit::Folio | Hit::Web | Hit::Forge) && pressed.is_none();
        self.glow.borrow_mut().step(now, bay.then_some(hot));
        let glow = self.glow.borrow();
        let glowing = glow.moving();
        let ambient = backdrop::animations_on();
        let breathing = ambient && tasks_scene.as_ref().is_some_and(|t| t.astir);
        let drawn = sessions
            .iter()
            .zip(&looks)
            .zip(&layout.tiles)
            .map(|((s, l), r)| {
                let at = layout::Rect::new(r.x, l.y, r.w, r.h);
                (s.id.clone(), (at, Rc::clone(s)))
            })
            .collect();
        let ghosts: Vec<(layout::Rect, Session, f32)> = self
            .leaving
            .borrow_mut()
            .step(now, drawn)
            .into_iter()
            .filter(|_| ambient)
            // Folded into the row, a tile has not left.
            .filter(|((_, s), _)| !folded.iter().any(|f| f.id == s.id))
            .map(|((r, s), t)| (r, Session::clone(&s), t))
            .collect();
        // A tile on its way somewhere changes what holds still. An agent's
        // rune stone is drawn afresh each frame over the kept layer, so its
        // turning (`stir`, and `flip` for the glyph it stands in for) only
        // wants frames, not the whole layer drawn again for each of them.
        // The stone's test is `keycube::has_stone`.
        let moving = looks.iter().zip(&inputs).zip(&sessions).any(|((l, t), s)| {
            let stone = !s.shell && s.ssh.is_none();
            let still = anim::Look {
                stir: 0.0,
                flip: if stone { 0.0 } else { l.flip },
                ..*l
            };
            still.moving(t.y)
        });
        let finishing = items
            .as_ref()
            .is_some_and(|items| items.iter().any(|i| i.finish.is_some()));
        // Where each held item's row is, or the tile's header for one
        // scrolled out of view.
        let holders: Vec<(String, (f32, f32))> = match (&items, &layout.tasks) {
            (Some(items), Some(tl)) => {
                let scroll = self.tasks.borrow().scroll;
                items
                    .iter()
                    .enumerate()
                    .filter_map(|(i, it)| {
                        let r = i
                            .checked_sub(scroll)
                            .and_then(|k| tl.rows.get(k))
                            .unwrap_or(&tl.header);
                        let at = (r.x + 16.0, r.y + r.h / 2.0);
                        it.holder.clone().map(|h| (h, at))
                    })
                    .collect()
            }
            _ => Vec::new(),
        };
        let ids: Vec<&str> = refs.iter().map(|s| s.id.as_str()).collect();
        let flights: Vec<Flight> = self
            .handoffs
            .borrow_mut()
            .step(now, &ids, &holders)
            .into_iter()
            .filter(|_| ambient)
            .filter_map(|(id, from, p)| {
                let i = ids.iter().position(|t| *t == id)?;
                let r = layout.tiles.get(i)?;
                let y = looks.get(i).map_or(r.y, |l| l.y);
                Some(Flight {
                    from,
                    to: (r.x + 14.0, y + r.h / 2.0),
                    done: p,
                })
            })
            .collect();
        let finishing = finishing || !flights.is_empty();
        let rebuild =
            self.dirty.replace(false) || moving || glowing || !ghosts.is_empty() || finishing;
        if rebuild {
            *self.drawn.borrow_mut() = Some(self.still_of(sessions.clone(), row, items.clone()));
        }
        let parked = self.parked(&sessions);
        let brother = horadric_core::afar::split_key(&self.key).map(|(b, _)| b);
        let brother_name = brother.map(crate::project::brother_name);
        let scene = Scene {
            layout: &layout,
            name: &self.name,
            town: town::is(&self.key),
            brother: brother.zip(brother_name.as_deref()),
            collapsed: self.collapsed,
            sessions: &refs,
            rounds: row,
            pages: &pages,
            page_selected,
            parked: &parked,
            looks: &looks,
            ghosts: &ghosts,
            flights: &flights,
            held,
            on_stage,
            selected,
            accent: theme::accent(&self.key),
            ambient,
            rebuild,
            now: SystemTime::now(),
            files: files.tree.as_ref().map(|tree| FilesScene {
                tree,
                rows: &files.rows,
                scroll: files.scroll,
                collapsed: files.folded(),
            }),
            tasks: tasks_scene,
            tome: tome_scene,
            lower_hidden: self.lower_hidden.get(),
            quests_call: self.lower_hidden.get() && items.as_deref().is_some_and(Self::quests_call),
            hot: self.hot.get(),
            pressed: self.pressed.get(),
            glow: &glow,
        };
        let result = slot
            .as_ref()
            .map(|t| t.draw(&self.shared.gpu, &self.shared.metrics, &scene));
        // Any EndDraw failure, including D2DERR_RECREATE_TARGET, drops the
        // target. The next paint makes a fresh one.
        if let Some(Err(_)) = result {
            *slot = None;
        }
        let phases: Vec<&horadric_core::Phase> = refs.iter().map(|s| &s.phase).collect();
        let targets: Vec<f32> = inputs.iter().map(|t| t.y).collect();
        let next = anim::Tiles::next_frame(&looks, &phases, &targets, ambient);
        // The quests tile's breath needs frames of its own, and only while
        // it breathes.
        let next = motion::sooner(next, breathing.then_some(motion::FRAME_BREATH));
        let next = motion::sooner(next, (glowing && ambient).then_some(motion::FRAME_FAST));
        let beckoning = ambient
            && (refs.iter().zip(&parked)).any(|(s, &p)| anim::beckons(&s.phase, s.unread(), p));
        let next = motion::sooner(next, beckoning.then_some(motion::FRAME_BREATH));
        // Sparks circle a lamp whose turn is over while its agents work on.
        let now = SystemTime::now();
        let astir = ambient && refs.iter().any(|s| s.agents_alone(now) > 0);
        let next = motion::sooner(next, astir.then_some(motion::FRAME_ORBIT));
        // A paint asked for by anything else picks up where it left off;
        // the next frame finds out again whether anyone sees it.
        self.asleep.set(false);
        self.schedule(if ghosts.is_empty() && !finishing {
            next
        } else {
            Some(motion::FRAME_FAST)
        });
        if self.refit_due.replace(false) {
            unsafe {
                let _ = PostMessageW(Some(self.hwnd), WM_CLUSTER_REFIT, WPARAM(0), LPARAM(0));
            }
        }
    }

    /// Takes up the frames it stopped while nobody could see it.
    fn wake(&self) {
        if self.asleep.get() && !out_of_sight(self.hwnd) {
            self.asleep.set(false);
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    /// Keeps the animation timer at the rate the next frame needs, or stops
    /// it, so a cluster with nothing moving costs nothing.
    fn schedule(&self, every: Option<Duration>) {
        if self.frames.replace(every) == every {
            return;
        }
        // Fast frames beat with the display. The slow ones, a light going
        // round or a breath, are cheaper on a timer and look no different.
        crate::vsync::stop(self.hwnd, ANIM_TIMER);
        unsafe {
            let _ = KillTimer(Some(self.hwnd), ANIM_TIMER);
            match every {
                Some(d) if d <= motion::FRAME_FAST => crate::vsync::start(self.hwnd, ANIM_TIMER),
                Some(d) => {
                    SetTimer(Some(self.hwnd), ANIM_TIMER, d.as_millis() as u32, None);
                }
                None => {}
            }
        }
    }

    fn handle(&self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_PAINT => {
                self.paint();
                unsafe {
                    let _ = ValidateRect(Some(self.hwnd), None);
                }
                Some(LRESULT(0))
            }
            WM_ERASEBKGND => Some(LRESULT(1)),
            // Only the light moved: the kept layer stays. Nobody sees the
            // light of a cluster under another window or behind a locked
            // screen, so its frames stop there rather than ask every frame
            // whether it is seen yet. It moves on within a second of coming
            // back into view.
            WM_TIMER if wparam.0 == ANIM_TIMER => {
                crate::vsync::took(self.hwnd, ANIM_TIMER);
                if out_of_sight(self.hwnd) {
                    self.schedule(None);
                    self.asleep.set(true);
                } else {
                    unsafe {
                        let _ = InvalidateRect(Some(self.hwnd), None, false);
                    }
                }
                Some(LRESULT(0))
            }
            WM_WINDOWPOSCHANGED | WM_SHOWWINDOW => {
                self.wake();
                None
            }
            WM_CLUSTER_REFIT => {
                self.refit();
                Some(LRESULT(0))
            }
            WM_CLUSTER_FILES => {
                let fresh = self
                    .files
                    .borrow()
                    .slot
                    .lock()
                    .ok()
                    .and_then(|mut s| s.take());
                if let Some(tree) = fresh {
                    let mut f = self.files.borrow_mut();
                    f.tree = Some(tree);
                    f.rebuild();
                }
                self.refit();
                // A file shown on the stage may be one that changed.
                app::push(Input::FilesChanged(self.key.clone()));
                Some(LRESULT(0))
            }
            WM_MOUSEWHEEL => {
                // Screen coordinates, unlike every other mouse message.
                let mut p = POINT {
                    x: (lparam.0 & 0xffff) as i16 as i32,
                    y: ((lparam.0 >> 16) & 0xffff) as i16 as i32,
                };
                unsafe {
                    let _ = ScreenToClient(self.hwnd, &mut p);
                }
                let s = self.scale();
                let (x, y) = (p.x as f32 / s, p.y as f32 / s);
                let notches = ((wparam.0 >> 16) & 0xffff) as i16 as i32 / 120;
                let over_tasks = match &self.layout.borrow().tasks {
                    Some(tl) if tl.body().contains(x, y) => Some(tl.rows.len()),
                    _ => None,
                };
                if let Some(shown) = over_tasks {
                    let total = self.items().map_or(0, |i| i.len());
                    let kept = {
                        let mut t = self.tasks.borrow_mut();
                        list_wheel(t.scroll, total, shown, notches)
                            .map(|to| std::mem::replace(&mut t.scroll, to) != to)
                    };
                    if let Some(moved) = kept {
                        if moved {
                            self.fit();
                        }
                        return Some(LRESULT(0));
                    }
                }
                let over_files = match &self.layout.borrow().files {
                    Some(fl) if fl.body().contains(x, y) => Some(fl.rows.len()),
                    _ => None,
                };
                if let Some(shown) = over_files {
                    let mut f = self.files.borrow_mut();
                    let to = list_wheel(f.scroll, f.rows.len(), shown, notches * WHEEL_ROWS);
                    if let Some(to) = to {
                        let moved = std::mem::replace(&mut f.scroll, to) != to;
                        drop(f);
                        if moved {
                            self.invalidate();
                        }
                        return Some(LRESULT(0));
                    }
                }
                // A list that fits whole, or anywhere else, scrolls the
                // column: a short quest list under the cursor used to stop
                // a scroll through the projects dead.
                app::push(Input::Scroll(self.key.clone(), notches));
                Some(LRESULT(0))
            }
            // The style alone does not stop a click from making the cluster
            // the foreground window, seen on Windows 11. Then the terminal
            // it was meant to leave in front is no longer there.
            WM_MOUSEACTIVATE => Some(LRESULT(MA_NOACTIVATE as isize)),
            WM_SIZE => {
                let w = (lparam.0 & 0xffff) as u32;
                let h = ((lparam.0 >> 16) & 0xffff) as u32;
                if let Some(t) = self.target.borrow().as_ref() {
                    let _ = t.resize(w, h);
                }
                self.dirty.set(true);
                Some(LRESULT(0))
            }
            WM_DPICHANGED => {
                let dpi = (wparam.0 & 0xffff) as u32;
                if let Some(t) = self.target.borrow().as_ref() {
                    t.set_dpi(dpi);
                }
                self.dirty.set(true);
                let suggested = unsafe { *(lparam.0 as *const RECT) };
                let (w, h) = self.size_px();
                unsafe {
                    let _ = SetWindowPos(
                        self.hwnd,
                        None,
                        suggested.left,
                        suggested.top,
                        w,
                        h,
                        SWP_NOACTIVATE | SWP_NOZORDER,
                    );
                }
                // On a screen of another scale its column is another
                // height in pixels.
                app::push(Input::Arrange);
                Some(LRESULT(0))
            }
            WM_LBUTTONDOWN => {
                tip::press(self.hwnd);
                self.raise();
                let mut cursor = POINT::default();
                unsafe {
                    let _ = GetCursorPos(&mut cursor);
                    SetCapture(self.hwnd);
                }
                let hit = self.hit(lparam);
                self.press(Some(hit));
                if let Hit::Stone(i) = hit {
                    self.tome.borrow_mut().carry = Some(Carry {
                        i,
                        start: cursor,
                        at: self.client(lparam),
                        moved: false,
                        to: None,
                    });
                    return Some(LRESULT(0));
                }
                if let Hit::Tile(i) | Hit::Lamp(i) | Hit::Band(i) = hit {
                    if self.start_lift(i, lparam) {
                        return Some(LRESULT(0));
                    }
                }
                let (x, y) = self.position();
                *self.drag.borrow_mut() = Some(Drag {
                    start_cursor: cursor,
                    start_window: POINT { x, y },
                    moved: false,
                });
                Some(LRESULT(0))
            }
            WM_MOUSEMOVE => {
                self.track();
                self.hover(self.hit(lparam));
                if self.carry_stone(lparam) {
                    return Some(LRESULT(0));
                }
                if self.lift.borrow().is_some() {
                    self.carry(lparam);
                    return Some(LRESULT(0));
                }
                let mut drag = self.drag.borrow_mut();
                if let Some(d) = drag.as_mut() {
                    let mut cursor = POINT::default();
                    unsafe {
                        let _ = GetCursorPos(&mut cursor);
                    }
                    let dx = cursor.x - d.start_cursor.x;
                    let dy = cursor.y - d.start_cursor.y;
                    if d.moved || dx.abs() > DRAG_THRESHOLD || dy.abs() > DRAG_THRESHOLD {
                        d.moved = true;
                        // A drag that began on a button moves the window
                        // instead, so the button lets go.
                        self.press(None);
                        self.move_to(d.start_window.x + dx, d.start_window.y + dy);
                        app::push(Input::Carry(self.key.clone(), Some((cursor.x, cursor.y))));
                    }
                }
                Some(LRESULT(0))
            }
            WM_LBUTTONUP => {
                // Taken first: letting go of the capture below sends
                // WM_CAPTURECHANGED, which drops a lift or calls off a drag it still finds.
                let lift = self.lift.borrow_mut().take();
                let drag = self.drag.borrow_mut().take();
                let carry = self.tome.borrow_mut().carry.take();
                unsafe {
                    let _ = ReleaseCapture();
                }
                if let Some(c) = carry {
                    self.press(None);
                    if c.moved {
                        match c.to {
                            Some(to) if to != c.i => {
                                app::push(Input::StoneMove(self.key.clone(), c.i, to))
                            }
                            Some(_) => {}
                            None => self.drop_stone(c.i),
                        }
                        self.invalidate();
                    } else {
                        self.click(lparam);
                    }
                    return Some(LRESULT(0));
                }
                if let Some(l) = lift {
                    self.press(None);
                    self.put_down(l, lparam);
                    return Some(LRESULT(0));
                }
                self.press(None);
                match drag {
                    Some(d) if d.moved => {
                        let mut cursor = POINT::default();
                        unsafe {
                            let _ = GetCursorPos(&mut cursor);
                        }
                        app::push(Input::Drop(self.key.clone(), cursor.x, cursor.y));
                    }
                    Some(_) => self.click(lparam),
                    None => {}
                }
                Some(LRESULT(0))
            }
            WM_MOUSELEAVE => {
                self.tracking.set(false);
                self.hover(Hit::Nothing);
                tip::away(self.hwnd);
                Some(LRESULT(0))
            }
            // Capture taken away mid press, by alt tab or a menu: no button
            // up comes, so nothing else would let go of the button.
            WM_CAPTURECHANGED => {
                self.press(None);
                // Lost mid drag: the window goes back to its place.
                if self.drag.borrow_mut().take().is_some_and(|d| d.moved) {
                    app::push(Input::Carry(self.key.clone(), None));
                }
                // The tile goes back where it was.
                if self.lift.borrow_mut().take().is_some_and(|l| l.moved) {
                    self.fit();
                }
                if self.tome.borrow_mut().carry.take().is_some_and(|c| c.moved) {
                    self.invalidate();
                }
                None
            }
            WM_RBUTTONUP => {
                tip::press(self.hwnd);
                let s = self.scale();
                let x = (lparam.0 & 0xffff) as i16 as f32 / s;
                let y = ((lparam.0 >> 16) & 0xffff) as i16 as f32 / s;
                match layout::hit(&self.layout.borrow(), x, y) {
                    Hit::Tile(i) | Hit::Lamp(i) | Hit::Browser(i) | Hit::Code(i) => {
                        if let Some(s) = self.sessions().get(i) {
                            app::push(Input::TileMenu(s.id.clone()));
                        }
                    }
                    Hit::Header | Hit::Folio | Hit::Web | Hit::Forge | Hit::Page(_) => {
                        app::push(Input::ProjectMenu(self.key.clone()))
                    }
                    Hit::Task(i) | Hit::TaskApprove(i) => {
                        if let Some(item) = self.item_at(i) {
                            app::push(Input::TaskMenu(self.key.clone(), item.line, item.title));
                        }
                    }
                    Hit::TasksHeader | Hit::TasksMode | Hit::TasksAdd | Hit::TasksGive => {
                        app::push(Input::TasksMode(self.key.clone()))
                    }
                    Hit::Stone(i) => {
                        if let Some(s) = self.stones().and_then(|s| s.into_iter().nth(i)) {
                            app::push(Input::StoneMenu(self.key.clone(), s.label));
                        }
                    }
                    Hit::TomeHeader => app::push(Input::StoneMenu(self.key.clone(), None)),
                    _ => {}
                }
                Some(LRESULT(0))
            }
            _ => None,
        }
    }

    /// What a mouse message's client coordinates land on.
    fn hit(&self, lparam: LPARAM) -> Hit {
        let s = self.scale();
        let x = (lparam.0 & 0xffff) as i16 as f32 / s;
        let y = ((lparam.0 >> 16) & 0xffff) as i16 as f32 / s;
        self.hit_at(x, y)
    }

    /// What is at `x`, `y` DIPs in. A tile's second line is its hirelings'
    /// only while it counts them, which the layout does not know.
    fn hit_at(&self, x: f32, y: f32) -> Hit {
        let layout = self.layout.borrow();
        let hit = layout::hit(&layout, x, y);
        let Hit::Tile(i) = hit else {
            return hit;
        };
        if !layout::band_slot(&layout, i).is_some_and(|r| r.contains(x, y)) {
            return hit;
        }
        let now = std::time::SystemTime::now();
        let counted = self
            .sessions()
            .get(i)
            .is_some_and(|s| s.band.line(now).is_some());
        if counted {
            Hit::Band(i)
        } else {
            hit
        }
    }

    /// What the cursor is over right now, wherever it is.
    fn cursor_hit(&self) -> Hit {
        let mut p = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut p);
            let _ = ScreenToClient(self.hwnd, &mut p);
        }
        let s = self.scale();
        self.hit_at(p.x as f32 / s, p.y as f32 / s)
    }

    /// Asks for a WM_MOUSELEAVE, which Windows sends once per asking.
    fn track(&self) {
        if self.tracking.replace(true) {
            return;
        }
        let mut t = TRACKMOUSEEVENT {
            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: self.hwnd,
            dwHoverTime: 0,
        };
        unsafe {
            let _ = TrackMouseEvent(&mut t);
        }
    }

    /// Notes what the cursor is over, repainting when a button changes.
    fn hover(&self, hot: Hit) {
        // Nothing to read while a tile or the window is carried.
        let carried = self.drag.borrow().is_some()
            || self.lift.borrow().is_some()
            || self.tome.borrow().carry.as_ref().is_some_and(|c| c.moved);
        let line = match hot {
            _ if carried => None,
            Hit::Stone(i) => self
                .stones()
                .and_then(|s| s.into_iter().nth(i))
                .map(|s| Cow::Owned(s.tip)),
            Hit::Task(i) => self.item_at(i).map(|item| {
                let cut = self.trimmed(&Titled::Quest(item.title.clone()));
                let title = cut.then_some(item.title.as_str());
                Cow::Owned(tip::quest(title, item.why.as_deref()))
            }),
            Hit::Tile(i) | Hit::Band(i) => {
                let now = std::time::SystemTime::now();
                let session = self.sessions().into_iter().nth(i);
                let hirelings = session
                    .as_ref()
                    .map(|s| s.band.list(now))
                    .filter(|l| !l.is_empty());
                // The name is told only on the tile itself: the band under
                // it has a line of its own.
                let name = session
                    .as_ref()
                    .filter(|s| hot == Hit::Tile(i) && self.trimmed(&Titled::Tile(s.id.clone())))
                    .map(|s| s.label().to_string());
                tip::cluster(hot).map(|t| match (&name, &hirelings) {
                    (None, None) => Cow::Borrowed(t),
                    _ => Cow::Owned(tip::headed(
                        name.as_deref(),
                        &tip::headed(hirelings.as_deref(), t),
                    )),
                })
            }
            Hit::Header => tip::cluster(hot).map(|t| {
                let place = crate::project::whereabouts(&self.key, self.dir.as_deref());
                Cow::Owned(tip::headed(place.as_deref(), t))
            }),
            _ => tip::cluster(hot).map(Cow::Borrowed),
        };
        tip::over_item(&self.shared, self.hwnd, tip::hash(hot), line);
        let old = self.hot.replace(hot);
        if old != hot && (old.lights() || hot.lights()) {
            self.invalidate();
        }
    }

    /// Whether the last frame drew `which` cut short.
    fn trimmed(&self, which: &Titled) -> bool {
        self.target
            .borrow()
            .as_ref()
            .is_some_and(|t| t.trimmed(which))
    }

    fn press(&self, pressed: Option<Hit>) {
        if self.pressed.replace(pressed) != pressed {
            self.invalidate();
        }
    }

    /// Picks up the `i`th tile, to be carried to a new place. Only where
    /// there is more than one: a lone tile drags its window instead.
    fn start_lift(&self, i: usize, lparam: LPARAM) -> bool {
        let sessions = self.sessions();
        let top = self.layout.borrow().tiles.get(i).map(|r| r.y);
        let (Some(s), Some(top), true) = (sessions.get(i), top, sessions.len() > 1) else {
            return false;
        };
        *self.lift.borrow_mut() = Some(Lift {
            id: s.id.clone(),
            start_y: self.client_y(lparam),
            start_top: top,
            top,
            slot: i,
            moved: false,
        });
        true
    }

    /// Moves the carried tile with the cursor, and the others out of its
    /// way once it is over another's place.
    fn carry(&self, lparam: LPARAM) {
        let y = self.client_y(lparam);
        let scale = self.scale();
        let Some(tops) = (self.lift.borrow().as_ref()).and_then(|l| self.carry_tops(&l.id)) else {
            return;
        };
        let refit = {
            let mut lift = self.lift.borrow_mut();
            let Some(l) = lift.as_mut() else {
                return;
            };
            let dy = y - l.start_y;
            if !l.moved && (dy * scale).abs() <= DRAG_THRESHOLD as f32 {
                return;
            }
            let (Some(first), Some(last)) = (tops.first(), tops.last()) else {
                return;
            };
            let was = l.moved;
            l.moved = true;
            l.top = (l.start_top + dy).clamp(*first, *last);
            let slot = layout::tile_slot(&tops, l.top);
            let refit = !was || slot != l.slot;
            l.slot = slot;
            refit
        };
        self.press(None);
        // The browser buttons and the hit test follow the new order.
        if refit {
            self.fit();
        } else {
            self.invalidate();
        }
    }

    /// Lets go of a tile: in its new place if it was carried, otherwise it
    /// was a click.
    fn put_down(&self, lift: Lift, lparam: LPARAM) {
        if !lift.moved {
            self.click(lparam);
            return;
        }
        let mut shown: Vec<String> = self.sessions().into_iter().map(|s| s.id).collect();
        if let Some(i) = shown.iter().position(|id| *id == lift.id) {
            let id = shown.remove(i);
            shown.insert(lift.slot.min(shown.len()), id);
        }
        let all: Vec<String> = self.all_sessions().into_iter().map(|s| s.id).collect();
        app::push(Input::Reorder(
            self.key.clone(),
            rounds::weave(&all, &shown),
        ));
    }

    /// Follows the cursor with a stone held down, once it has gone past
    /// the drag threshold. False when no stone is held.
    fn carry_stone(&self, lparam: LPARAM) -> bool {
        let at = self.client(lparam);
        let empty = |i: usize| {
            self.stones()
                .and_then(|s| s.into_iter().nth(i))
                .is_none_or(|s| s.label.is_none())
        };
        let moved = {
            let mut t = self.tome.borrow_mut();
            let Some(c) = t.carry.as_mut() else {
                return false;
            };
            c.at = at;
            if !c.moved {
                let mut cursor = POINT::default();
                unsafe {
                    let _ = GetCursorPos(&mut cursor);
                }
                let far = (cursor.x - c.start.x).abs() > DRAG_THRESHOLD
                    || (cursor.y - c.start.y).abs() > DRAG_THRESHOLD;
                // The empty stone makes stones, it is not one to cast.
                c.moved = far && !empty(c.i);
            }
            if c.moved {
                c.to = (self.layout.borrow().tome.as_ref())
                    .and_then(|t| layout::stone_slot(t, at.0, at.1));
            }
            c.moved
        };
        if moved {
            self.press(None);
            unsafe {
                SetCursor(LoadCursorW(None, IDC_HAND).ok());
            }
            self.invalidate();
        }
        true
    }

    /// A stone let go of after a drag: cast on the tile or pane under the
    /// cursor, which the app finds.
    fn drop_stone(&self, i: usize) {
        let Some(label) = self.stones().and_then(|s| s.into_iter().nth(i)?.label) else {
            return;
        };
        let mut cursor = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut cursor);
        }
        app::push(Input::StoneDrop(self.key.clone(), label, cursor));
    }

    /// A mouse message's client point, in DIPs.
    fn client(&self, lparam: LPARAM) -> (f32, f32) {
        let s = self.scale();
        (
            (lparam.0 & 0xffff) as i16 as f32 / s,
            ((lparam.0 >> 16) & 0xffff) as i16 as f32 / s,
        )
    }

    /// A mouse message's client y, in DIPs.
    fn client_y(&self, lparam: LPARAM) -> f32 {
        ((lparam.0 >> 16) & 0xffff) as i16 as f32 / self.scale()
    }

    fn click(&self, lparam: LPARAM) {
        match self.hit(lparam) {
            Hit::New => app::push(Input::New(self.key.clone())),
            Hit::Folio => app::push(Input::Folio(self.key.clone())),
            Hit::Web => app::push(Input::Web(self.key.clone())),
            Hit::Forge => app::push(Input::Forge {
                key: Some(self.key.clone()),
                file: None,
                replace: None,
            }),
            Hit::Header => app::push(Input::Toggle(self.hwnd.0 as isize)),
            Hit::FilesHeader => {
                {
                    let mut f = self.files.borrow_mut();
                    if f.folded() {
                        // Folded for want of room, a click still opens it
                        // and its column folds another instead.
                        f.collapsed = false;
                        f.opened = OPENED.fetch_add(1, Ordering::Relaxed);
                    } else {
                        f.collapsed = true;
                    }
                }
                app::push(Input::Folded);
            }
            Hit::File(i) => self.file_clicked(i),
            Hit::TasksHeader => {
                let collapsed = !self.tasks_collapsed();
                self.set_tasks_collapsed(collapsed);
                app::push(Input::Folded);
            }
            Hit::TomeHeader => {
                let collapsed = !self.tome_collapsed();
                self.set_tome_collapsed(collapsed);
                app::push(Input::Folded);
            }
            Hit::Rounds => {
                self.rounds_open.set(!self.rounds_open.get());
                app::push(Input::Folded);
            }
            Hit::Fold => {
                self.lower_hidden.set(!self.lower_hidden.get());
                app::push(Input::Folded);
            }
            Hit::Stone(i) => {
                if let Some(s) = self.stones().and_then(|s| s.into_iter().nth(i)) {
                    app::push(Input::Stone(self.key.clone(), s.label));
                }
            }
            Hit::TasksMode => app::push(Input::TasksMode(self.key.clone())),
            Hit::TasksAdd => app::push(Input::TaskAdd(self.key.clone())),
            Hit::TasksGive => app::push(Input::GiveQuests(self.key.clone())),
            Hit::Task(i) => {
                if let Some(item) = self.item_at(i) {
                    app::push(Input::TaskClick(self.key.clone(), item.line, item.title));
                }
            }
            Hit::TaskApprove(i) => {
                if let Some(item) = self.item_at(i) {
                    app::push(Input::TaskApprove(self.key.clone(), item.line, item.title));
                }
            }
            // The hirelings' line is the tile too: a click meant for the
            // session that opened the war table instead was a trap.
            Hit::Tile(i) | Hit::Band(i) => {
                // Tiles are laid out in registry order, the same order
                // `sessions` returns.
                if let Some(s) = self.sessions().get(i) {
                    app::push(Input::Expand(s.id.clone()));
                }
            }
            Hit::Lamp(i) => {
                if let Some(s) = self.sessions().get(i) {
                    app::push(Input::Park(s.id.clone()));
                }
            }
            Hit::Browser(i) => {
                if let Some(s) = self.sessions().get(i) {
                    app::push(Input::Browser(s.id.clone()));
                }
            }
            Hit::Page(i) => app::push(Input::Page(self.key.clone(), i)),
            Hit::Code(i) => {
                if let Some(w) = self.sessions().get(i).and_then(|s| s.worktree.clone()) {
                    watch::open_in_code(Path::new(&w.path));
                }
            }
            Hit::Nothing => {}
        }
    }

    /// A folder opens or closes; a file opens on the stage, or with Ctrl
    /// held in the editor.
    fn file_clicked(&self, i: usize) {
        {
            let mut f = self.files.borrow_mut();
            let f = &mut *f;
            let (Some(tree), Some(row)) = (&f.tree, f.rows.get(f.scroll + i)) else {
                return;
            };
            let node = tree.node(row.node);
            if !node.dir {
                // A deleted file has nothing to open.
                if node.change != Some(Change::Deleted) {
                    // A brother's file is read from it, never from a disk
                    // here, and only to look at.
                    if horadric_core::afar::split_key(&self.key).is_some() {
                        app::push(Input::View(
                            self.key.clone(),
                            PathBuf::new(),
                            node.path.clone(),
                            None,
                        ));
                    } else if let Some(dir) = &self.dir {
                        let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
                        if ctrl {
                            watch::open(dir, &node.path);
                        } else {
                            app::push(Input::View(
                                self.key.clone(),
                                dir.clone(),
                                node.path.clone(),
                                None,
                            ));
                        }
                    }
                }
                return;
            }
            f.view.toggle(node);
            f.rebuild();
        }
        self.refit();
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lparam.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    if msg == WM_TIMER && wparam.0 == appear::TIMER {
        appear::tick(hwnd);
        return LRESULT(0);
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Cluster;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    if msg == WM_NCDESTROY {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    // The Box lives in the app for as long as the window exists, and the app
    // destroys the window before dropping the Box.
    let cluster = &*ptr;
    match cluster.handle(msg, wparam, lparam) {
        Some(r) => r,
        None => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Whether nothing of `hwnd` can be seen: the screen locked or dark,
/// minimised, hidden, on another desktop, off every screen, or under one
/// window that covers it whole, as a maximised one does. A window that may
/// be see-through never counts as covering.
pub(crate) fn out_of_sight(hwnd: HWND) -> bool {
    if crate::unseen::now() {
        return true;
    }
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() || cloaked(hwnd) {
            return true;
        }
        let mut mine = RECT::default();
        if GetWindowRect(hwnd, &mut mine).is_err() {
            return false;
        }
        if MonitorFromRect(&mine, MONITOR_DEFAULTTONULL).is_invalid() {
            return true;
        }
        // Browsers and Electron apps draw without a redirection bitmap,
        // and so do overlays, which are tool windows.
        let overlay = WS_EX_NOREDIRECTIONBITMAP.0 | WS_EX_TOOLWINDOW.0;
        let see_through =
            |ex: u32| ex & (WS_EX_LAYERED | WS_EX_TRANSPARENT).0 != 0 || ex & overlay == overlay;
        let mut above = GetWindow(hwnd, GW_HWNDPREV);
        while let Ok(w) = above {
            // Cheapest first: most windows above are smaller than this
            // one, and the cloak query is a call into DWM.
            let covers = IsWindowVisible(w).as_bool()
                && !IsIconic(w).as_bool()
                && {
                    let mut r = RECT::default();
                    GetWindowRect(w, &mut r).is_ok()
                        && r.left <= mine.left
                        && r.top <= mine.top
                        && r.right >= mine.right
                        && r.bottom >= mine.bottom
                }
                && !see_through(GetWindowLongW(w, GWL_EXSTYLE) as u32)
                && !cloaked(w);
            if covers {
                return true;
            }
            above = GetWindow(w, GW_HWNDPREV);
        }
        false
    }
}

/// A window on another virtual desktop, or hidden by the shell, still says
/// it is visible.
fn cloaked(hwnd: HWND) -> bool {
    let mut cloak = 0u32;
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloak as *mut u32 as *mut c_void,
            std::mem::size_of::<u32>() as u32,
        )
        .is_ok()
            && cloak != 0
    }
}

/// Where a list of `total` rows, `shown` of them at a time and scrolled
/// `scroll` rows down, goes when the wheel turns `rows` (up positive), or
/// `None` when it all fits, so the wheel is left to the column. A long
/// list at its end keeps the wheel and stays: handing it on there slid the
/// column, and the tile with it, out from under the cursor mid gesture.
fn list_wheel(scroll: usize, total: usize, shown: usize, rows: i32) -> Option<usize> {
    let max = total.checked_sub(shown).filter(|&m| m > 0)? as i32;
    Some((scroll as i32 - rows).clamp(0, max) as usize)
}

#[cfg(test)]
mod tests {
    use super::*;
    use horadric_core::session::ACTIVITY_SPAN;

    #[test]
    fn a_list_that_all_fits_leaves_the_wheel_to_the_column() {
        assert_eq!(list_wheel(0, 4, 6, -1), None);
        assert_eq!(list_wheel(0, 4, 6, 1), None);
        assert_eq!(list_wheel(0, 4, 4, -1), None);
    }

    #[test]
    fn a_long_list_scrolls_and_stops_at_its_ends() {
        assert_eq!(list_wheel(0, 10, 4, -1), Some(1));
        assert_eq!(list_wheel(5, 10, 4, -3), Some(6));
        assert_eq!(list_wheel(6, 10, 4, -1), Some(6));
        assert_eq!(list_wheel(0, 10, 4, 1), Some(0));
        assert_eq!(list_wheel(2, 10, 4, 3), Some(0));
    }

    #[test]
    fn an_idle_tile_reads_the_same_until_its_age_moves() {
        let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let mut s = Session::new("t", "t", "C:/repo");
        s.since = t0;
        let at = |secs| Clock::of(&s, t0 + Duration::from_secs(secs));
        assert!(at(300) == at(301));
        assert!(at(300) != at(360));
    }

    #[test]
    fn a_busy_trace_moves_a_quarter_bar_at_a_time() {
        let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let mut s = Session::new("t", "t", "C:/repo");
        s.since = t0;
        s.activity = vec![t0 + Duration::from_secs(290)];
        let bar = ACTIVITY_SPAN.as_secs() / TRACE_BARS as u64;
        let slides: HashSet<u8> = (0..bar)
            .map(|i| Clock::of(&s, t0 + Duration::from_secs(300 + i)).slide)
            .collect();
        assert_eq!(slides.len(), 4);
    }
}
