//! The browser pane: a WebView2 per tab, a project's tabs shown on the
//! stage beside its sessions.
//!
//! A browser beside the tiles, in a window of its own, never snapped or
//! followed its project, and one with a profile per project had to be
//! logged into again for every one. So the page lives in a pane, and every
//! project, every session and every Horadric on the machine, dev instances
//! included, share one profile: log in once and it stays. A project that
//! signs in differently on a site gets a profile of its own, with every
//! other site's cookies copied in from the shared one and back (see
//! `resplit` and the cookie copying near the end).
//!
//! A project has one browser pane with tabs in it, as a browser has, so a
//! second page does not mean a second pane in the grid. Every tab is a
//! WebView of its own, and only the chosen one is visible.
//!
//! The pane window is destroyed whenever the stage shows another project,
//! and a destroyed WebView loses its page. So the WebViews belong to this
//! module, not to the pane: the pane lends them a window while it is shown,
//! and the rest of the time they wait, hidden, on the app's window.
//!
//! The browser listens for the DevTools protocol on a port on 127.0.0.1,
//! so the agent in a session can see and drive the page you see. The port
//! is chosen once and kept in the profile folder: WebView2 shares one
//! browser between processes only when they start it with the same
//! arguments.
//!
//! Everything here runs on the UI thread. WebView2 calls back on it, from
//! the message loop, so nothing waits for it and no borrow is held across
//! a call into it: a call can raise an event that comes back here.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use webview2_com::Microsoft::Web::WebView2::Win32::{
    CreateCoreWebView2EnvironmentWithOptions, ICoreWebView2, ICoreWebView2Controller,
    ICoreWebView2Deferral, ICoreWebView2Environment, ICoreWebView2EnvironmentOptions,
    ICoreWebView2NewWindowRequestedEventArgs, ICoreWebView2_15,
    COREWEBVIEW2_FAVICON_IMAGE_FORMAT_PNG, COREWEBVIEW2_KEY_EVENT_KIND,
    COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN, COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN,
    COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC, COREWEBVIEW2_PROCESS_FAILED_KIND,
    COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2Environment10, ICoreWebView2Environment15, ICoreWebView2Profile8,
    ICoreWebView2_13, ICoreWebView2_19, ICoreWebView2_28, ICoreWebView2_3, ICoreWebView2_9,
    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
};
use webview2_com::{
    AcceleratorKeyPressedEventHandler, AddScriptToExecuteOnDocumentCreatedCompletedHandler,
    CallDevToolsProtocolMethodCompletedHandler, ContentLoadingEventHandler,
    CoreWebView2EnvironmentOptions, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, DevToolsProtocolEventReceivedEventHandler,
    DocumentTitleChangedEventHandler, HistoryChangedEventHandler, NavigationCompletedEventHandler,
    NavigationStartingEventHandler, NewWindowRequestedEventHandler, SourceChangedEventHandler,
    WindowCloseRequestedEventHandler, ZoomFactorChangedEventHandler,
};
use webview2_com::{
    FaviconChangedEventHandler, FindStartCompletedHandler, GetFaviconCompletedHandler,
    ProcessFailedEventHandler, TrySuspendCompletedHandler,
};
use windows::core::{BOOL, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, GetKeyState, VIRTUAL_KEY, VK_CONTROL, VK_ESCAPE, VK_F6, VK_MENU, VK_NEXT, VK_PRIOR,
    VK_SHIFT, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetForegroundWindow, GetParent, PostMessageW, GA_ROOT,
};

// Kept reachable here for the callers from before it moved.
use crate::app::{self, Input, WebAsk};
#[allow(unused_imports)]
pub use crate::browse::{
    address, after_close, after_move, cycled, pick_tab, tab_name, Pick, Step, AGENT_PROMPT,
};
use crate::browse::{is_blank, Seen, KEEP_CONSOLE};
use crate::favicon::{self, Favicon};
use crate::keys::FontStep;
use crate::store;
use crate::terminal::WM_STAGE_LAYOUT;
use crate::viewport;
use horadric_core::history::{self, History};
use horadric_core::saved::{Dock, SavedPages, SavedTab, Side};
use horadric_core::vault::split;
use windows::core::Interface;

/// Posted to the pane showing a project's page when its title or address
/// changed, so the header is drawn again.
pub const WM_WEB_CHANGED: u32 = windows::Win32::UI::WindowsAndMessaging::WM_USER + 5;

/// Posted to the pane showing a project's page to put the keyboard in its
/// address field, for Ctrl+L.
pub const WM_WEB_EDIT: u32 = windows::Win32::UI::WindowsAndMessaging::WM_USER + 6;

/// One tab: a page with a history of its own.
struct Tab {
    /// Names it to WebView2's callbacks, which outlive its place in the
    /// list.
    id: u64,
    /// None until WebView2 has made it, a moment after it was asked for.
    controller: Option<ICoreWebView2Controller>,
    webview: Option<ICoreWebView2>,
    /// The zoom factor it was last given, so a zoom the user made with
    /// Ctrl and the wheel in a fitted page is not undone by every resize.
    zoom: f64,
    /// The zoom factor Horadric itself last set, so the change it causes
    /// is not taken for the user's zoom of the site.
    own: Option<f64>,
    /// The zoom factor the page has now, whoever gave it, for the address
    /// bar to show.
    factor: f64,
    /// The address to open once it is made.
    pending: Option<String>,
    /// A page that opened this tab as a new window, waiting to be handed
    /// it, so the popup keeps its opener as an OAuth login needs.
    opener: Option<Opener>,
    /// Wants the keyboard once it is made.
    focus: bool,
    title: String,
    url: String,
    /// Its site's picture, where it has one.
    icon: Option<Rc<Favicon>>,
    back: bool,
    forward: bool,
    /// Agents waiting for the page to be made, given None if it never is.
    waiting: Vec<Box<dyn FnOnce(Option<ICoreWebView2>)>>,
    /// Agents waiting for the page to finish loading, told whether it did.
    loading: Vec<Box<dyn FnOnce(bool)>>,
    /// The navigation under way, by WebView2's id for it, for the bar to
    /// show a page loading and offer to stop it. By id, since a navigation
    /// cut short by the next one is told as ended after that one began.
    busy: Option<u64>,
    /// When its renderer last died and the page was loaded again, so a
    /// page that kills its renderer every time is not loaded for ever.
    crashed: Option<Instant>,
    /// Which document it shows, counted from its first: an agent's refs
    /// are of one document and mean something else in the next.
    doc: u64,
    /// The navigation whose document `doc` last counted, since WebView2
    /// tells of one document twice (see [`another_document`]).
    counted: Option<u64>,
    /// How many snapshots agents took of it, since each numbers the
    /// page's refs anew.
    snap: u64,
    /// Agents' DevTools calls still unanswered. A hidden page draws
    /// nothing, and a screenshot or a click waits for it to draw, so a
    /// page off the stage is shown on the app's hidden window meanwhile.
    driven: u32,
    /// The DevTools calls sent to it and not yet answered, so they can be
    /// failed when it goes: WebView2 need not answer a call whose page or
    /// process is gone, and its agent would wait out its whole call.
    calls: Vec<Answer>,
    /// The session whose agent works in this tab, so its calls stay here
    /// when the user shows another tab.
    driver: Option<String>,
    /// When its agent last called on it, so a popup it opens is known
    /// for the agent's and not the user's.
    called: Option<Instant>,
    /// The tab that opened it as a popup, given its agent back when it
    /// closes.
    from: Option<u64>,
}

/// Who waits for a DevTools call's answer. Taken out by whichever comes
/// first, the answer, the refusal to send it or the end of its tab, so it
/// is told once and never twice.
type Answer = Rc<Cell<Option<Box<dyn FnOnce(Result<String, String>)>>>>;

/// Tells whoever still waits on `calls` that no answer comes, and `why`.
fn fail(calls: Vec<Answer>, why: &str) {
    for call in calls {
        if let Some(done) = call.take() {
            done(Err(why.to_string()));
        }
    }
}

/// Whether a new document told of during navigation `nav` is one more,
/// given the navigation last `counted`, which it then becomes. WebView2
/// tells of a document twice, as SourceChanged and then ContentLoading,
/// and of some only once (one out of the back and forward cache has no
/// content to load; a reload changes no source), so both are heard and
/// the first to come counts. The second must not count again: an agent's
/// snapshot can land between the two, and its refs, which are of the new
/// document already, would be refused for a navigation that never was.
/// One that cannot say which navigation it is of always counts, since a
/// count too many only costs a snapshot and one too few lets a ref name
/// something on another page.
fn another_document(counted: &mut Option<u64>, nav: Option<u64>) -> bool {
    if nav.is_some() && *counted == nav {
        return false;
    }
    *counted = nav;
    true
}

/// How soon after an agent's call a popup from its tab is the agent's.
const POPUP_AFTER_CALL: Duration = Duration::from_secs(3);

/// How soon after an agent's call a page asking "Leave site?" is asking
/// the agent, who has no way to answer it.
const LEAVE_AFTER_CALL: Duration = Duration::from_secs(5);

/// A renderer that dies again this soon after its page was loaded again
/// would die the next time too.
const CRASH_LOOP: Duration = Duration::from_secs(10);

/// A browser process that dies a third time within this long of being
/// started again twice would die the next time too.
const REBUILD_SPAN: Duration = Duration::from_secs(60);
const REBUILDS: usize = 2;

/// The size a page that was never on the stage lays out at while an agent
/// drives it, in CSS pixels: a laptop's.
const PARKED: (i32, i32) = (1280, 800);

impl Tab {
    fn new(pending: Option<String>) -> Tab {
        let id = NEXT_TAB.with(|n| n.replace(n.get() + 1));
        Tab {
            id,
            controller: None,
            webview: None,
            zoom: 1.0,
            own: None,
            factor: 1.0,
            pending,
            opener: None,
            focus: false,
            title: String::new(),
            url: String::new(),
            icon: None,
            back: false,
            forward: false,
            waiting: Vec::new(),
            loading: Vec::new(),
            busy: None,
            crashed: None,
            doc: 0,
            counted: None,
            snap: 0,
            driven: 0,
            calls: Vec::new(),
            driver: None,
            called: None,
            from: None,
        }
    }
}

/// A project's browser: its tabs and the one shown.
struct Web {
    tabs: Vec<Tab>,
    active: usize,
    /// The pane it is shown in, or None while it waits on the app window.
    pane: Option<HWND>,
    /// Where the page goes in the pane, in the pane's pixels.
    bounds: RECT,
    /// The zoom factor the pane wants for the page.
    zoom: f64,
    /// The largest size its pane shows unscaled, in CSS pixels.
    room: Option<(u32, u32)>,
    /// The WebView2 profile its tabs open in, None for the shared one.
    /// Asked for once: a popup must open in its opener's profile, so an
    /// identity changed while it is open applies when it is next opened.
    profile: Option<String>,
    /// For a profile split off per site: the sites kept out of what is
    /// copied in from the shared profile. None copies nothing.
    split: Option<Vec<String>>,
    sync: Sync,
    /// A copy asked for while another ran: the sites to clear and to split
    /// off when it runs, and who waits on it.
    queued: Option<Queued>,
}

/// A copy in waiting: sites given back (all their cookies go), sites just
/// split off (the shared copies of theirs go), and what runs after.
#[derive(Default)]
struct Queued {
    clear: Vec<String>,
    split_now: Vec<String>,
    after: Vec<Box<dyn FnOnce()>>,
}

/// Where a split browser stands in copying cookies with the shared one.
enum Sync {
    /// Nothing copied yet: its first tab waits for it.
    Before,
    /// Copying; these tabs are made once it is done, so their first page
    /// already has the inherited logins.
    Copying(Vec<u64>),
    Done,
}

/// None while it is not known whose browser the project gets: in the
/// shared one its pages would open on another's logins.
fn new_web(key: &str) -> Option<Web> {
    let profile = crate::town::profile_for(key)
        .inspect_err(|e| eprintln!("horadric: no browser opened: {e}"))
        .ok()?;
    Some(Web {
        tabs: Vec::new(),
        active: 0,
        pane: None,
        bounds: RECT::default(),
        zoom: 1.0,
        room: None,
        split: profile.as_ref().and_then(|_| crate::town::split_for(key)),
        profile,
        sync: Sync::Before,
        queued: None,
    })
}

/// The project's browser, made when it has none.
fn web_of<'a>(webs: &'a mut HashMap<String, Web>, key: &str) -> Option<&'a mut Web> {
    if !webs.contains_key(key) {
        webs.insert(key.to_string(), new_web(key)?);
    }
    webs.get_mut(key)
}

impl Web {
    fn tab(&self) -> Option<&Tab> {
        self.tabs.get(self.active)
    }

    fn tab_mut(&mut self) -> Option<&mut Tab> {
        self.tabs.get_mut(self.active)
    }

    fn by_id(&mut self, id: u64) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }
}

enum Env {
    None,
    /// Asked for; these tabs wait on it.
    Starting(Vec<(String, u64)>),
    Ready(ICoreWebView2Environment),
}

thread_local! {
    static ENV: RefCell<Env> = const { RefCell::new(Env::None) };
    static WEBS: RefCell<HashMap<String, Web>> = RefCell::new(HashMap::new());
    static NEXT_TAB: Cell<u64> = const { Cell::new(1) };
    /// Each project's page size in CSS pixels, where it has one. Kept
    /// apart from the pages, since a size outlives a page closed.
    static SIZES: RefCell<HashMap<String, (u32, u32)>> = RefCell::new(HashMap::new());
    /// Where each project's browser pane stands beside the stage's grid,
    /// where it is not in it.
    static DOCKS: RefCell<HashMap<String, Dock>> = RefCell::new(HashMap::new());
    /// The projects whose browser stands in a window of its own, not on
    /// the stage. See [`crate::web_window`].
    static POPPED: RefCell<std::collections::HashSet<String>> =
        RefCell::new(std::collections::HashSet::new());
    /// The app's hidden window, where a page not on the stage waits.
    static PARK: Cell<isize> = const { Cell::new(0) };
    /// The pages the user went to, read from its file when first needed.
    static HISTORY: RefCell<Option<History>> = const { RefCell::new(None) };
    /// When the browser process was last started again after it died.
    static REBUILT: RefCell<Vec<Instant>> = const { RefCell::new(Vec::new()) };
}

/// Runs `f` on the history, saving it when `f` says it changed it.
fn with_history<T>(f: impl FnOnce(&mut History) -> (T, bool)) -> T {
    HISTORY.with(|h| {
        let mut h = h.borrow_mut();
        let h = h.get_or_insert_with(store::load_history);
        let (out, changed) = f(h);
        if changed {
            store::save_history(h);
        }
        out
    })
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// What the address field suggests for `typed`: the title and address of
/// each page, best first, or the latest sites with nothing typed.
pub fn suggestions(typed: &str, max: usize) -> Vec<(String, String)> {
    with_history(|h| {
        let found = h
            .suggest(typed, now(), max)
            .into_iter()
            .map(|p| (p.title.clone(), p.url.clone()))
            .collect();
        (found, false)
    })
}

/// What finishes `typed` as an address gone to before, after what was
/// typed.
pub fn completion(typed: &str) -> Option<String> {
    with_history(|h| (h.complete(typed, now()), false))
}

/// Takes a page out of the history, as Shift+Delete on a suggestion does.
pub fn forget(url: &str) {
    with_history(|h| ((), h.forget(url)));
}

/// The zoom the user gave the site at `url`, where they gave one.
fn site_zoom(url: &str) -> Option<f64> {
    with_history(|h| (h.zoom(url), false))
}

/// The tab `id` went to a page, or the page it shows has a title now. A
/// tab an agent works in is not the user's history.
fn visited(key: &str, id: u64, title_only: bool) {
    let Some((url, title, driven)) = read_tab(key, Some(id), |t| {
        (t.url.clone(), t.title.clone(), t.driver.is_some())
    }) else {
        return;
    };
    if driven {
        return;
    }
    with_history(|h| {
        let changed = if title_only {
            h.retitle(&url, &title)
        } else {
            h.visit(&url, &title, now()) | h.opened(key, &url)
        };
        ((), changed)
    });
}

/// The title and address of each page the project's browser went to
/// lately, the latest first, for a new tab to list.
pub fn recent(key: &str, max: usize) -> Vec<(String, String)> {
    with_history(|h| {
        let found = h
            .recent(key, max)
            .into_iter()
            .map(|p| (p.title, p.url))
            .collect();
        (found, false)
    })
}

/// Whether the pane shows the project's start page: the shown tab has no
/// page and no agent works in it. Its WebView stays hidden meanwhile and
/// the pane draws the page itself.
pub fn shows_start(key: &str) -> bool {
    read_tab(key, None, starts).unwrap_or(false)
}

fn starts(t: &Tab) -> bool {
    t.driver.is_none() && t.opener.is_none() && is_blank(&t.url, t.pending.as_deref())
}

/// Whether each of the project's tabs is loading, in the strip's order,
/// for the strip's loading runes. The pane is told to draw again (as for
/// a title) whenever one of them changes.
pub fn loadings(key: &str) -> Vec<bool> {
    WEBS.with(|w| {
        w.borrow()
            .get(key)
            .map(|web| web.tabs.iter().map(loads).collect())
            .unwrap_or_default()
    })
}

/// Whether the shown tab has a load that stopping would end, for the
/// bar's reload button to turn into a stop button: a tab still
/// being made is loading too, but has no page yet to tell so, and a stop
/// offered there would take the click or the key and do nothing.
pub fn can_stop(key: &str) -> bool {
    read_tab(key, None, stoppable).unwrap_or(false)
}

fn stoppable(t: &Tab) -> bool {
    t.busy.is_some() && t.webview.is_some()
}

/// Stops the shown page loading, as Escape or the stop button does.
pub fn stop(key: &str) {
    go(key, Step::Stop);
}

/// A tab still being made with somewhere to go is loading too: its page
/// is on its way, WebView2 has only not said so yet.
fn loads(t: &Tab) -> bool {
    t.busy.is_some() || (t.webview.is_none() && !is_blank("", t.pending.as_deref()))
}

/// Sets which navigation the tab `id` is in, None when it ended, and has
/// the bar drawn again when that starts or ends its loading.
fn set_busy(key: &str, id: u64, set: impl FnOnce(&mut Option<u64>)) {
    let flipped = WEBS.with(|w| {
        let mut w = w.borrow_mut();
        let tab = w.get_mut(key)?.by_id(id)?;
        let was = loads(tab);
        set(&mut tab.busy);
        Some(loads(tab) != was)
    });
    if flipped == Some(true) {
        changed(key, Some(id), |_| {});
    }
}

/// Where a page not on the stage waits: the app's hidden window.
pub fn init(park: HWND) {
    PARK.with(|p| p.set(park.0 as isize));
}

fn park_hwnd() -> HWND {
    HWND(PARK.with(Cell::get) as *mut _)
}

/// The one profile every Horadric shares, dev instances too, so a login
/// survives sessions, projects and rebuilds alike.
fn profile() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|a| PathBuf::from(a).join(r"Horadric\web"))
}

/// What WebView2 answers when the shared browser already runs with other
/// arguments: HRESULT_FROM_WIN32(ERROR_INVALID_STATE). Horadric starts it
/// with none, so another program holds the profile with its own, perhaps
/// a DevTools port that would let it drive every tab. The pane does not
/// start on it; an older Horadric's port is never joined either.
fn other_arguments(e: &windows::core::Error) -> bool {
    e.code().0 as u32 == 0x8007_139F
}

const HELD: &str = "another program runs the browser profile with arguments of its own, \
                    which may open it to remote control; close it and open the browser again";

/// Whether WebView2 is told, outside the app, to start its browser with
/// more arguments: the variables it reads from the environment (which a
/// Horadric started from an agent's terminal would inherit), and the
/// policy for this program in the registry. Either could open a DevTools
/// port on the profile, so the variables are dropped and a policy stops
/// the browser from starting.
fn outside_arguments() -> Option<String> {
    for (name, _) in std::env::vars_os() {
        if name
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("WEBVIEW2_")
        {
            std::env::remove_var(&name);
        }
    }
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        RegGetValueW, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_ANY,
    };
    let key =
        HSTRING::from(r"Software\Policies\Microsoft\Edge\WebView2\AdditionalBrowserArguments");
    let exe = std::env::current_exe()
        .ok()
        .and_then(|p| Some(p.file_name()?.to_string_lossy().into_owned()))
        .unwrap_or_default();
    for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        for value in ["*", exe.as_str()] {
            let mut size = 0u32;
            let found = unsafe {
                RegGetValueW(
                    hive,
                    &key,
                    &HSTRING::from(value),
                    RRF_RT_ANY,
                    None,
                    None,
                    Some(&mut size),
                )
            } == ERROR_SUCCESS;
            if found && !value.is_empty() {
                return Some(format!(
                    "a WebView2 policy in the registry adds browser arguments for {value} \
                     (Software\\Policies\\Microsoft\\Edge\\WebView2\\AdditionalBrowserArguments); \
                     remove it and open the browser again"
                ));
            }
        }
    }
    None
}

/// Opens the project's browser, at `url` when given. A browser it has
/// already takes its shown tab there instead.
pub fn open(key: &str, url: Option<&str>) {
    let known = WEBS.with(|w| {
        let mut w = w.borrow_mut();
        if let Some(web) = w.get_mut(key) {
            let tab = web.tab_mut()?;
            if tab.webview.is_none() {
                if let Some(u) = url {
                    tab.pending = Some(u.to_string());
                }
            }
            return Some(tab.webview.clone());
        }
        None
    });
    match known {
        Some(Some(view)) => {
            if let Some(u) = url {
                navigate_view(&view, u);
            }
        }
        Some(None) => retiled(key),
        None => {
            add_tab(key, Tab::new(url.map(str::to_string)), true);
        }
    }
}

/// Opens `url` in a new tab of the project's browser, shown at once, or
/// opens the browser at it when the project has none.
pub fn open_tab(key: &str, url: Option<&str>) {
    add_tab(key, Tab::new(url.map(str::to_string)), true);
}

/// Opens `url` in a new tab for the Forge, shown when `front`, without the
/// keyboard: a file opened as a session writes it must not take the keys
/// from the session. Its id, for the Forge to know the tab by.
pub fn open_file_tab(key: &str, url: &str, front: bool) -> u64 {
    let tab = Tab::new(Some(url.to_string()));
    let id = tab.id;
    add_tab(key, tab, front);
    id
}

/// Shows the tab `id` without giving it the keyboard.
pub fn select_quiet(key: &str, id: u64) {
    let found = WEBS.with(|w| {
        let mut w = w.borrow_mut();
        let web = w.get_mut(key)?;
        web.active = web.tabs.iter().position(|t| t.id == id)?;
        Some(())
    });
    if found.is_some() {
        show(key);
    }
}

/// Loads the tab `id`'s page again from disk, past the cache, since a file
/// the Forge shows changed under it and so may its stylesheet or images.
pub fn reload_fresh(key: &str, id: u64) {
    with_view(key, id, |view| {
        let Some(view) = view else { return };
        rouse(&view);
        let done = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(())));
        unsafe {
            let _ = view.CallDevToolsProtocolMethod(
                &HSTRING::from("Page.reload"),
                &HSTRING::from(r#"{"ignoreCache":true}"#),
                &done,
            );
        }
    });
}

/// Puts `tab` after the browser's others, shown when `front` or when it is
/// the only one, making the browser when the project has none, then asks
/// WebView2 for its page.
fn add_tab(key: &str, tab: Tab, front: bool) {
    let id = tab.id;
    let added = WEBS.with(|w| {
        let mut w = w.borrow_mut();
        let web = web_of(&mut w, key)?;
        web.tabs.push(tab);
        if front || web.tabs.len() == 1 {
            web.active = web.tabs.len() - 1;
        }
        Some(())
    });
    if added.is_none() {
        return;
    }
    show(key);
    make(key, id);
}

/// The tab `session`'s agent works in, opening one for it when `make` and
/// it has none to take (see [`pick_tab`]). A tab whose session is not
/// `live` any more is free.
pub fn agent_tab(key: &str, session: &str, live: impl Fn(&str) -> bool, make: bool) -> Option<u64> {
    let picked = WEBS.with(|w| {
        let mut w = w.borrow_mut();
        let Some(web) = w.get_mut(key) else {
            return if make { Err(()) } else { Ok(None) };
        };
        let drivers: Vec<Option<&str>> = web
            .tabs
            .iter()
            .map(|t| t.driver.as_deref().filter(|d| live(d)))
            .collect();
        let shown_blank = web
            .tabs
            .get(web.active)
            .is_some_and(|t| is_blank(&t.url, t.pending.as_deref()));
        // The pane draws a blank tab's page itself and its address field
        // takes the keys, so the pane having the keyboard is the user
        // typing there.
        let typing = web.pane.is_some_and(|p| unsafe { GetFocus() } == p);
        match pick_tab(&drivers, web.active, shown_blank, typing, session, make) {
            Pick::At(i) => Ok(Some((web.tabs[i].id, false))),
            Pick::Claim(i) => {
                web.tabs[i].driver = Some(session.to_string());
                Ok(Some((web.tabs[i].id, true)))
            }
            Pick::New => Err(()),
            Pick::Nothing => Ok(None),
        }
    });
    match picked {
        Ok(Some((id, claimed))) => {
            // A blank tab an agent takes is its page, not the start page.
            if claimed {
                show(key);
            }
            Some(id)
        }
        Ok(None) => None,
        Err(()) => {
            let mut tab = Tab::new(None);
            tab.driver = Some(session.to_string());
            let id = tab.id;
            add_tab(key, tab, false);
            Some(id)
        }
    }
}

/// Takes the tab `id` to `url`, or has it open there once it is made.
pub fn navigate(key: &str, id: u64, url: &str) {
    let view = WEBS.with(|w| {
        let mut w = w.borrow_mut();
        let tab = w.get_mut(key)?.by_id(id)?;
        if tab.webview.is_none() {
            tab.pending = Some(url.to_string());
        }
        tab.called = Some(Instant::now());
        tab.webview.clone()
    });
    match view {
        Some(v) => navigate_view(&v, url),
        None => retiled(key),
    }
}

/// Closes the tab `id`, and the browser with it when it is the last.
pub fn close_tab(key: &str, id: u64) -> bool {
    let at = WEBS.with(|w| w.borrow().get(key)?.tabs.iter().position(|t| t.id == id));
    if let Some(at) = at {
        tab(key, TabStep::Close(Some(at)));
    }
    at.is_some()
}

/// Which document the tab `id` shows now, for an agent's refs to be held
/// to (see `browse::same_page`). With `snapshot` it is being taken a
/// snapshot of, which is counted first.
pub fn seen(key: &str, id: u64, snapshot: bool) -> Option<Seen> {
    WEBS.with(|w| {
        let mut w = w.borrow_mut();
        let tab = w.get_mut(key)?.by_id(id)?;
        if snapshot {
            tab.snap += 1;
        }
        Some(Seen {
            tab: id,
            doc: tab.doc,
            snap: tab.snap,
        })
    })
}

/// Whether `session`'s agent works in the tab `id`, rather than being
/// lent it while it is shown.
pub fn drives(key: &str, id: u64, session: &str) -> bool {
    read_tab(key, Some(id), |t| t.driver.as_deref() == Some(session)).unwrap_or(false)
}

/// The ids of the project's tabs, in the strip's order: a place in the
/// strip is another tab's as soon as one closes or moves, an id never.
pub fn tab_ids(key: &str) -> Vec<u64> {
    WEBS.with(|w| {
        w.borrow()
            .get(key)
            .map(|web| web.tabs.iter().map(|t| t.id).collect())
            .unwrap_or_default()
    })
}

/// Where the tab `id` is among its browser's, how many there are, and
/// whether it is the one shown.
pub fn place_of(key: &str, id: u64) -> Option<(usize, usize, bool)> {
    WEBS.with(|w| {
        let w = w.borrow();
        let web = w.get(key)?;
        let at = web.tabs.iter().position(|t| t.id == id)?;
        Some((at, web.tabs.len(), at == web.active))
    })
}

fn navigate_view(view: &ICoreWebView2, url: &str) {
    rouse(view);
    if let Err(e) = unsafe { view.Navigate(&HSTRING::from(url)) } {
        eprintln!("horadric: cannot open {url}: {e}");
    }
}

/// Closes the project's browser for good, every tab of it.
pub fn close(key: &str) {
    let gone = WEBS.with(|w| w.borrow_mut().remove(key));
    let profile = gone.as_ref().and_then(|w| w.profile.clone());
    for tab in gone.map(|w| w.tabs).unwrap_or_default() {
        end(tab);
    }
    if let Some(profile) = profile {
        drop_helper(&profile);
    }
    retiled(key);
}

/// Ends every page and lets go of WebView2, as the app quits.
pub fn shutdown() {
    let webs = WEBS.with(|w| std::mem::take(&mut *w.borrow_mut()));
    for tab in webs.into_values().flat_map(|w| w.tabs) {
        end(tab);
    }
    let helpers = HELPERS.with(|h| std::mem::take(&mut *h.borrow_mut()));
    for helper in helpers.into_values() {
        if let Helper::Ready(c) = helper {
            shut(c);
        }
    }
    // The message loop that would have closed them has ended.
    close_shut();
    ENV.with(|e| *e.borrow_mut() = Env::None);
}

/// Tells the town's cluster its tabs changed, since each is a tile there.
/// Project clusters show no tabs, so they hear nothing.
fn retiled(key: &str) {
    if crate::town::is(key) {
        app::push(Input::Pages(key.to_string()));
    }
}

/// A tab closed: its WebView goes, a page still waiting to hand it a popup
/// is told there is none, and so is every agent waiting on it.
fn end(tab: Tab) {
    if let Some((args, deferral)) = tab.opener {
        unsafe {
            let _ = args.SetHandled(true);
            let _ = deferral.Complete();
        }
    }
    if let Some(c) = tab.controller {
        shut(c);
    }
    CONTEXTS.with(|c| c.borrow_mut().remove(&tab.id));
    fail(tab.calls, "the tab closed before the call was answered");
    settle(tab.waiting, tab.loading);
}

thread_local! {
    /// WebViews let go of and not closed yet, see [`shut`].
    static SHUT: RefCell<Vec<ICoreWebView2Controller>> = const { RefCell::new(Vec::new()) };
}

/// Lets go of a WebView, closed once the message loop gets to it: many
/// closes start inside a callback of the page's own, and WebView2 goes on
/// using the page when that returns, so closing it there crashes the app.
/// Parked until then, since the pane it is in may be destroyed first.
fn shut(c: ICoreWebView2Controller) {
    unsafe {
        let _ = c.SetIsVisible(false);
        let _ = c.SetParentWindow(park_hwnd());
    }
    SHUT.with(|s| s.borrow_mut().push(c));
    app::wake();
}

/// Closes what [`shut`] let go of. Only for the message loop, never from
/// a WebView2 callback.
pub fn close_shut() {
    // Taken first: closing may pump messages and come back here.
    let gone = SHUT.with(|s| std::mem::take(&mut *s.borrow_mut()));
    for c in gone {
        let _ = unsafe { c.Close() };
    }
}

thread_local! {
    /// Each tab's main worlds, frame id to the unique id of the context its
    /// document's own scripts run in, while Runtime reports to the app: a
    /// script pinned to one runs in that document or not at all, never in
    /// a page that came back from the back and forward cache meanwhile.
    static CONTEXTS: RefCell<HashMap<u64, HashMap<String, String>>> = RefCell::new(HashMap::new());
}

/// Has Runtime tell the app of the tab's contexts from now on, for
/// `context_of`. Only a tab a login was filled in asks: bot checks look
/// for Runtime being on, and only such a tab needs scripts pinned.
pub fn track_contexts(key: &str, id: u64, done: impl FnOnce() + 'static) {
    devtools(key, id, "Runtime.enable", "{}", move |_| done());
}

/// The main world of frame `frame` of tab `id`, as last reported.
pub fn context_of(id: u64, frame: &str) -> Option<String> {
    CONTEXTS.with(|c| c.borrow().get(&id)?.get(frame).cloned())
}

/// Keeps `CONTEXTS` up to date from one Runtime event: a context made, one
/// destroyed, or all cleared. An event it does not know clears the tab's,
/// so a script finds no context rather than a stale one.
fn context_event(id: u64, json: &str) {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else {
        return;
    };
    CONTEXTS.with(|c| {
        let mut c = c.borrow_mut();
        let frames = c.entry(id).or_default();
        if let Some(ctx) = v.get("context") {
            let aux = &ctx["auxData"];
            if let (true, Some(f), Some(u)) = (
                aux["isDefault"] == true,
                aux["frameId"].as_str(),
                ctx["uniqueId"].as_str(),
            ) {
                frames.insert(f.to_string(), u.to_string());
            }
        } else if let Some(u) = v["executionContextUniqueId"].as_str() {
            frames.retain(|_, x| x != u);
        } else {
            frames.clear();
        }
    });
}

/// Tells the agents still waiting on a page that went that it is gone.
fn settle(
    waiting: Vec<Box<dyn FnOnce(Option<ICoreWebView2>)>>,
    loading: Vec<Box<dyn FnOnce(bool)>>,
) {
    for f in waiting {
        f(None);
    }
    for f in loading {
        f(false);
    }
}

/// Whether the project has a page, open or still being made.
pub fn is_open(key: &str) -> bool {
    WEBS.with(|w| w.borrow().contains_key(key))
}

/// Whether the project's browser stands in a window of its own.
pub fn is_popped(key: &str) -> bool {
    POPPED.with(|p| p.borrow().contains(key))
}

/// Takes the project's browser off the stage into a window of its own,
/// or back. Only the app, which makes and ends the window, says so.
pub fn set_popped(key: &str, on: bool) {
    POPPED.with(|p| {
        let mut p = p.borrow_mut();
        if on {
            p.insert(key.to_string());
        } else {
            p.remove(key);
        }
    });
}

/// Where the pane showing the project's page is on screen, in physical
/// pixels, while one does.
pub fn pane_rect(key: &str) -> Option<RECT> {
    let pane = WEBS.with(|w| w.borrow().get(key).and_then(|w| w.pane))?;
    let mut r = RECT::default();
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(pane, &mut r) }.ok()?;
    Some(r)
}

/// Whether a pane on the stage shows the project's page.
pub fn is_shown(key: &str) -> bool {
    WEBS.with(|w| w.borrow().get(key).is_some_and(|w| w.pane.is_some()))
}

/// Runs `f` with the tab `id`'s page once it is made, at once when it is.
/// None when the tab is gone, or it could not be made.
pub fn with_view(key: &str, id: u64, f: impl FnOnce(Option<ICoreWebView2>) + 'static) {
    let f: Box<dyn FnOnce(Option<ICoreWebView2>)> = Box::new(f);
    let now = WEBS.with(|w| {
        let mut w = w.borrow_mut();
        let Some(tab) = w.get_mut(key).and_then(|w| w.by_id(id)) else {
            return Some((f, None));
        };
        match tab.webview.clone() {
            Some(view) => Some((f, Some(view))),
            None => {
                tab.waiting.push(f);
                None
            }
        }
    });
    if let Some((f, view)) = now {
        f(view);
    }
}

/// Runs `f` once the tab `id`'s next navigation ends, saying whether it
/// loaded. False at once when the tab is gone.
pub fn after_load(key: &str, id: u64, f: impl FnOnce(bool) + 'static) {
    let f: Box<dyn FnOnce(bool)> = Box::new(f);
    let gone = WEBS.with(
        |w| match w.borrow_mut().get_mut(key).and_then(|w| w.by_id(id)) {
            Some(tab) => {
                tab.loading.push(f);
                None
            }
            None => Some(f),
        },
    );
    if let Some(f) = gone {
        f(false);
    }
}

/// Sends the tab `id`'s page a DevTools protocol call, `params` a JSON
/// object, and gives `done` the JSON it answered or why it did not.
pub fn devtools(
    key: &str,
    tab: u64,
    method: &str,
    params: &str,
    done: impl FnOnce(Result<String, String>) + 'static,
) {
    let (method, params, owned) = (method.to_string(), params.to_string(), key.to_string());
    with_view(key, tab, move |view| {
        let Some(view) = view else {
            return done(Err("the browser is not open".into()));
        };
        let id = wake(&owned, &view);
        let key = owned.clone();
        let done = move |r| {
            if let Some(id) = id {
                rest(&owned, id);
            }
            done(r);
        };
        let once: Answer = Rc::new(Cell::new(Some(Box::new(done))));
        // Kept with its tab until it is answered, for `end` to fail.
        WEBS.with(|w| {
            if let Some(t) = w.borrow_mut().get_mut(&key).and_then(|w| w.by_id(tab)) {
                t.calls.retain(|call| {
                    let waiting = call.take();
                    let open = waiting.is_some();
                    call.set(waiting);
                    open
                });
                t.calls.push(Rc::clone(&once));
            }
        });
        let answer = Rc::clone(&once);
        let handler =
            CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |result, json| {
                if let Some(done) = answer.take() {
                    done(
                        result
                            .map(|()| json.clone())
                            .map_err(|e| devtools_error(&json, &e)),
                    );
                }
                Ok(())
            }));
        let sent = unsafe {
            view.CallDevToolsProtocolMethod(
                &HSTRING::from(method.as_str()),
                &HSTRING::from(params.as_str()),
                &handler,
            )
        };
        if let Err(e) = sent {
            if let Some(done) = once.take() {
                done(Err(format!("cannot call {method}: {e}")));
            }
        }
    });
}

/// An agent's call is about to go to the tab showing `view`: a page off
/// the stage draws, at the size it had there or a laptop's, until the
/// calls are answered. Says which tab, for `rest`.
fn wake(key: &str, view: &ICoreWebView2) -> Option<u64> {
    let (id, parked) = WEBS.with(|w| {
        let mut w = w.borrow_mut();
        let web = w.get_mut(key)?;
        let (pane, bounds, active) = (web.pane, web.bounds, web.active);
        let at = web
            .tabs
            .iter()
            .position(|t| t.webview.as_ref() == Some(view))?;
        let tab = &mut web.tabs[at];
        tab.driven += 1;
        tab.called = Some(Instant::now());
        // A tab behind the shown one is off the stage too.
        let parked = match pane {
            Some(_) if at == active => None,
            _ => tab.controller.clone().map(|c| (c, bounds)),
        };
        Some((tab.id, parked))
    })?;
    rouse(view);
    if let Some((c, bounds)) = parked {
        unsafe {
            let bounds = if bounds.right > bounds.left {
                bounds
            } else {
                let scale = GetDpiForWindow(park_hwnd()).max(96) as f64 / 96.0;
                let (w, h) = PARKED;
                let size = |v: i32| (v as f64 * scale).round() as i32;
                RECT {
                    left: 0,
                    top: 0,
                    right: size(w),
                    bottom: size(h),
                }
            };
            let _ = c.SetParentWindow(park_hwnd());
            let _ = c.SetBounds(bounds);
            let _ = c.NotifyParentWindowPositionChanged();
            let _ = c.SetIsVisible(true);
        }
    }
    Some(id)
}

/// An agent's call was answered: with none left, a page off the stage
/// stops drawing again.
fn rest(key: &str, id: u64) {
    let idle = WEBS.with(|w| {
        let mut w = w.borrow_mut();
        let web = w.get_mut(key)?;
        let at = web.tabs.iter().position(|t| t.id == id)?;
        let off_stage = web.pane.is_none() || at != web.active;
        let tab = &mut web.tabs[at];
        tab.driven = tab.driven.saturating_sub(1);
        (tab.driven == 0 && off_stage).then(|| tab.controller.clone())?
    });
    if let Some(c) = idle {
        let _ = unsafe { c.SetIsVisible(false) };
        sleep(&c);
    }
}

/// A page off the stage sleeps: its scripts and timers stop and Chromium
/// gives back the memory it can. Every tab of every project stays open,
/// so without this a dozen pages nobody sees hold a renderer each at full
/// size. Only a hidden page can be suspended; one playing sound refuses.
fn sleep(c: &ICoreWebView2Controller) {
    let Ok(view) = (unsafe { c.CoreWebView2() }) else {
        return;
    };
    unsafe {
        if let Ok(v) = view.cast::<ICoreWebView2_19>() {
            let _ = v.SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW);
        }
        if let Ok(v) = view.cast::<ICoreWebView2_3>() {
            let done = TrySuspendCompletedHandler::create(Box::new(|_, _| Ok(())));
            let _ = v.TrySuspend(&done);
        }
    }
}

/// Wakes a page `sleep` put down. Showing it would too, but an agent's
/// call or a navigation can come to a page that stays hidden.
fn rouse(view: &ICoreWebView2) {
    unsafe {
        if let Ok(v) = view.cast::<ICoreWebView2_3>() {
            let _ = v.Resume();
        }
        if let Ok(v) = view.cast::<ICoreWebView2_19>() {
            let _ = v.SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL);
        }
    }
}

/// What a failed DevTools call says: the protocol's own message when it
/// sent one, else the COM error.
fn devtools_error(json: &str, e: &windows::core::Error) -> String {
    serde_json::from_str::<serde_json::Value>(json)
        .ok()
        .and_then(|v| v.get("message")?.as_str().map(str::to_string))
        .unwrap_or_else(|| e.message())
}

/// What can be done with a browser's tabs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabStep {
    /// A new tab, its address asked for.
    New,
    /// Close the tab at this place, or the one shown.
    Close(Option<usize>),
    Select(usize),
    Next,
    Previous,
    /// The tab at the first place dragged to the second. A tab is known by
    /// its id everywhere else, agents' tabs too, so only the strip's order
    /// changes.
    Move(usize, usize),
}

/// Changes the project's tabs. Closing its last tab closes the browser.
pub fn tab(key: &str, step: TabStep) {
    if step == TabStep::New {
        open_tab(key, None);
        edit(key);
        return;
    }
    let closed = WEBS.with(|w| {
        let mut w = w.borrow_mut();
        let web = w.get_mut(key)?;
        let len = web.tabs.len();
        match step {
            TabStep::New => None,
            TabStep::Move(from, to) => {
                if from < len && to < len {
                    let tab = web.tabs.remove(from);
                    web.tabs.insert(to, tab);
                    web.active = after_move(web.active, from, to);
                }
                None
            }
            TabStep::Select(i) => {
                web.active = i.min(len.saturating_sub(1));
                None
            }
            TabStep::Next => {
                web.active = cycled(web.active, len, true);
                None
            }
            TabStep::Previous => {
                web.active = cycled(web.active, len, false);
                None
            }
            TabStep::Close(at) => {
                let at = at.unwrap_or(web.active);
                if at >= len {
                    return None;
                }
                if len == 1 {
                    return Some(None);
                }
                web.active = after_close(web.active, at, len);
                let gone = web.tabs.remove(at);
                // A popup done hands its agent back to the page that opened it.
                if let (Some(d), Some(from)) = (&gone.driver, gone.from) {
                    if let Some(t) = web.by_id(from).filter(|t| t.driver.is_none()) {
                        t.driver = Some(d.clone());
                    }
                }
                Some(Some(gone))
            }
        }
    });
    match closed {
        // The last one: the pane goes with it.
        Some(None) => {
            app::push(Input::CloseWeb(key.to_string()));
            return;
        }
        Some(Some(tab)) => end(tab),
        None => {}
    }
    show(key);
    // A tab with no page shows the start page, whose field takes the keys.
    if !(shows_start(key) && edit(key)) {
        focus(key);
    }
}

/// The titles of the project's tabs, or their addresses where a page has
/// none yet, and which one is shown.
pub fn tabs(key: &str) -> Option<(Vec<String>, usize)> {
    WEBS.with(|w| {
        let w = w.borrow();
        let web = w.get(key)?;
        let names = web
            .tabs
            .iter()
            .map(|t| tab_name(&t.title, &t.url))
            .collect();
        Some((names, web.active))
    })
}

/// A tab as its tile in the town's cluster shows it.
#[derive(Clone)]
pub struct TabTile {
    pub name: String,
    /// Its address without the scheme.
    pub address: String,
    pub icon: Option<Rc<Favicon>>,
    /// The session whose agent works in it.
    pub driver: Option<String>,
    /// The one its pane shows.
    pub shown: bool,
}

impl PartialEq for TabTile {
    fn eq(&self, other: &Self) -> bool {
        let same_icon = match (&self.icon, &other.icon) {
            (Some(a), Some(b)) => Rc::ptr_eq(a, b),
            (a, b) => a.is_none() && b.is_none(),
        };
        same_icon
            && (&self.name, &self.address, &self.driver, self.shown)
                == (&other.name, &other.address, &other.driver, other.shown)
    }
}

/// The project's tabs as tiles, in the strip's order.
pub fn tiles(key: &str) -> Vec<TabTile> {
    WEBS.with(|w| {
        let w = w.borrow();
        let Some(web) = w.get(key) else {
            return Vec::new();
        };
        web.tabs
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let url = match (t.url.is_empty(), &t.pending) {
                    (true, Some(p)) => p.as_str(),
                    _ => t.url.as_str(),
                };
                TabTile {
                    name: tab_name(&t.title, url),
                    address: history::bare(url).trim_end_matches('/').to_string(),
                    icon: t.icon.clone(),
                    driver: t.driver.clone(),
                    shown: i == web.active,
                }
            })
            .collect()
    })
}

/// The picture of each of the project's tabs' sites, where it has one.
pub fn icons(key: &str) -> Vec<Option<Rc<Favicon>>> {
    WEBS.with(|w| {
        w.borrow()
            .get(key)
            .map(|web| web.tabs.iter().map(|t| t.icon.clone()).collect())
            .unwrap_or_default()
    })
}

/// The session whose agent works in each of the project's tabs.
pub fn drivers(key: &str) -> Vec<Option<String>> {
    WEBS.with(|w| {
        w.borrow()
            .get(key)
            .map(|web| web.tabs.iter().map(|t| t.driver.clone()).collect())
            .unwrap_or_default()
    })
}

/// The size the project's page lays out at, in CSS pixels, or None when
/// it fills its pane.
pub fn size(key: &str) -> Option<(u32, u32)> {
    SIZES.with(|s| s.borrow().get(key).copied())
}

/// Gives the project's page a size, or fits it to its pane with None. The
/// pane showing it places it again.
pub fn set_size(key: &str, size: Option<(u32, u32)>) {
    let old = SIZES.with(|s| {
        let mut s = s.borrow_mut();
        match size {
            Some(v) => s.insert(key.to_string(), v),
            None => s.remove(key),
        }
    });
    if old != size {
        changed(key, None, |_| {});
    }
}

/// Every project's page size, to save.
pub fn sizes() -> std::collections::BTreeMap<String, [u32; 2]> {
    SIZES.with(|s| {
        s.borrow()
            .iter()
            .map(|(k, &(w, h))| (k.clone(), [w, h]))
            .collect()
    })
}

/// The sizes saved last time.
pub fn set_sizes(saved: &std::collections::BTreeMap<String, [u32; 2]>) {
    SIZES.with(|s| {
        *s.borrow_mut() = saved
            .iter()
            .map(|(k, &[w, h])| (k.clone(), (w, h)))
            .collect()
    });
}

/// Where the project's browser pane stands beside the stage's grid, or
/// None while it takes a place in it.
pub fn dock(key: &str) -> Option<Dock> {
    DOCKS.with(|d| d.borrow().get(key).copied())
}

/// Stands the project's browser pane beside the grid, or puts it back in
/// it with None. The stage showing it lays out again.
pub fn set_dock(key: &str, dock: Option<Dock>) {
    let old = DOCKS.with(|d| {
        let mut d = d.borrow_mut();
        match dock {
            Some(v) => d.insert(key.to_string(), v),
            None => d.remove(key),
        }
    });
    if old == dock {
        return;
    }
    let pane = WEBS.with(|w| w.borrow().get(key).and_then(|w| w.pane));
    if let Some(p) = pane {
        unsafe {
            if let Ok(stage) = GetParent(p) {
                let _ = PostMessageW(Some(stage), WM_STAGE_LAYOUT, WPARAM(0), LPARAM(0));
            }
        }
        // The header's place buttons light the side it is on.
        let _ = unsafe { PostMessageW(Some(p), WM_WEB_CHANGED, WPARAM(0), LPARAM(0)) };
    }
}

/// Moves the browser pane to `side`, keeping its size along the same
/// axis, or back into the grid when it is there already.
pub fn toggle_dock(key: &str, side: Side) {
    set_dock(key, viewport::toggled(dock(key), side));
}

/// Every project's dock, to save.
pub fn docks() -> std::collections::BTreeMap<String, Dock> {
    DOCKS.with(|d| d.borrow().iter().map(|(k, &v)| (k.clone(), v)).collect())
}

/// The docks saved last time.
pub fn set_docks(saved: &std::collections::BTreeMap<String, Dock>) {
    DOCKS.with(|d| *d.borrow_mut() = saved.iter().map(|(k, &v)| (k.clone(), v)).collect());
}

/// Every project's tabs, to save. A tab still being made has no address
/// of its own yet, so the one it waits to open stands for it.
pub fn pages() -> std::collections::BTreeMap<String, SavedPages> {
    WEBS.with(|w| {
        w.borrow()
            .iter()
            .filter_map(|(k, web)| Some((k.clone(), saved_of(web)?)))
            .collect()
    })
}

/// Moves the project's open browser to the profile its identity now
/// says, when that is another: its tabs close and open again at their
/// addresses, in the pane they were in. A page's own state (a form half
/// filled) is lost, which is the price of not being on the wrong account.
pub fn reprofile(key: &str) {
    let Ok(now) = crate::town::profile_for(key) else {
        return;
    };
    let left = WEBS.with(|w| {
        let mut w = w.borrow_mut();
        let web = w.get_mut(key).filter(|web| web.profile != now)?;
        web.split = now.as_ref().and_then(|_| crate::town::split_for(key));
        Some(std::mem::replace(&mut web.profile, now))
    });
    let Some(left) = left else { return };
    let Some(saved) = retab(key) else { return };
    if let Some(left) = left {
        drop_helper(&left);
    }
    reopen(key, saved);
}

/// Ends every tab of the project's browser, which stays, and says what to
/// open again in it. Its cookie copying starts over with the new tabs.
fn retab(key: &str) -> Option<Option<SavedPages>> {
    let (tabs, saved) = WEBS.with(|w| {
        let mut w = w.borrow_mut();
        let web = w.get_mut(key)?;
        web.sync = Sync::Before;
        web.queued = None;
        let saved = saved_of(web);
        web.active = 0;
        Some((std::mem::take(&mut web.tabs), saved))
    })?;
    for tab in tabs {
        end(tab);
    }
    Some(saved)
}

/// Opens what [`retab`] took. Tabs that were all blank leave nothing to
/// open, and a browser with no tab at all is a pane with nothing in it
/// that no key closes, so it gets one blank tab.
fn reopen(key: &str, saved: Option<SavedPages>) {
    match saved {
        Some(saved) => restore(key, &saved),
        None => add_tab(key, Tab::new(None), true),
    }
}

/// The browser process went, and every page and the environment with it:
/// each project's tabs are made again at their addresses in a new one, in
/// the panes they were in. `ENV` was let go when the first page said so.
/// A browser that keeps dying is not started for ever: its pages close,
/// as when it cannot start at all (`env_failed`), so the agents waiting on
/// them hear at once and the next page opened tries again.
pub fn rebuild() {
    // The cookie helpers were pages of that browser too.
    let helpers = HELPERS.with(|h| std::mem::take(&mut *h.borrow_mut()));
    for helper in helpers.into_values() {
        match helper {
            Helper::Making(waiting) => waiting.into_iter().for_each(|f| f(None)),
            Helper::Ready(c) => shut(c),
        }
    }
    let again = REBUILT.with(|r| may_rebuild(&mut r.borrow_mut(), Instant::now()));
    let keys: Vec<String> = WEBS.with(|w| w.borrow().keys().cloned().collect());
    if !again {
        eprintln!("horadric: the browser process keeps dying, its pages are closed");
        for key in keys {
            app::push(Input::CloseWeb(key));
        }
        return;
    }
    for key in keys {
        if let Some(saved) = retab(&key) {
            reopen(&key, saved);
        }
    }
}

/// Whether a browser process that died at `now` is started again, given
/// when it `recent`ly was: not a third time within [`REBUILD_SPAN`]. A
/// start it allows is noted.
fn may_rebuild(recent: &mut Vec<Instant>, now: Instant) -> bool {
    recent.retain(|at| now.duration_since(*at) < REBUILD_SPAN);
    if recent.len() >= REBUILDS {
        return false;
    }
    recent.push(now);
    true
}

/// The tab `id`'s renderer died, which leaves its page blank: it is loaded
/// again, once. A page that kills it again right away stays as it is, for
/// the user to load, and whoever waits on it hears it did not load.
pub fn reload_crashed(key: &str, id: u64) {
    let state = WEBS.with(|w| {
        let mut w = w.borrow_mut();
        let tab = w.get_mut(key)?.by_id(id)?;
        let again = tab.crashed.is_none_or(|at| at.elapsed() > CRASH_LOOP);
        tab.crashed = Some(Instant::now());
        let view = again.then(|| tab.webview.clone()).flatten();
        Some((view, std::mem::take(&mut tab.calls)))
    });
    // What the dead renderer was asked, it never answers.
    let view = state.map(|(view, calls)| {
        fail(
            calls,
            "the page's process died before the call was answered",
        );
        view
    });
    match view {
        Some(Some(view)) => {
            let _ = unsafe { view.Reload() };
        }
        Some(None) => {
            // What it showed is gone, and with it what refs named.
            set_busy(key, id, |busy| *busy = None);
            WEBS.with(|w| {
                if let Some(tab) = w.borrow_mut().get_mut(key).and_then(|w| w.by_id(id)) {
                    tab.doc += 1;
                }
            });
            loaded(key, id, false);
        }
        None => {}
    }
}

fn saved_of(web: &Web) -> Option<SavedPages> {
    let tabs = web
        .tabs
        .iter()
        .map(|t| SavedTab {
            url: if t.url.is_empty() {
                t.pending.clone().unwrap_or_default()
            } else {
                t.url.clone()
            },
            title: t.title.clone(),
            driver: t.driver.clone(),
        })
        .collect();
    SavedPages::of(tabs, web.active)
}

/// Opens the project's tabs as they were saved, the shown one shown, each
/// at its address. Off the stage until a pane attaches it. In a browser
/// that has tabs already they come after those, and none is shown.
pub fn restore(key: &str, saved: &SavedPages) {
    let ids: Vec<u64> = WEBS.with(|w| {
        let mut w = w.borrow_mut();
        let Some(web) = web_of(&mut w, key) else {
            return Vec::new();
        };
        let start = web.tabs.len();
        for t in &saved.tabs {
            let mut tab = Tab::new(Some(t.url.clone()));
            tab.title = t.title.clone();
            tab.url = t.url.clone();
            tab.icon = favicon::of(&t.url);
            tab.driver = t.driver.clone();
            web.tabs.push(tab);
        }
        if start == 0 {
            web.active = saved.active.min(saved.tabs.len().saturating_sub(1));
        }
        web.tabs[start..].iter().map(|t| t.id).collect()
    });
    // Before they are made, so a file's tab is served its folder again.
    for (id, t) in ids.iter().zip(&saved.tabs) {
        crate::forge::restored(key, *id, &t.url);
    }
    show(key);
    for id in ids {
        make(key, id);
    }
}

/// The pane showing the page has room for this size unscaled.
pub fn set_room(key: &str, room: (u32, u32)) {
    WEBS.with(|w| {
        if let Some(web) = w.borrow_mut().get_mut(key) {
            web.room = Some(room);
        }
    });
}

/// The largest size the page's pane shows unscaled, once one has.
pub fn room(key: &str) -> Option<(u32, u32)> {
    WEBS.with(|w| w.borrow().get(key).and_then(|w| w.room))
}

/// The pane `hwnd` shows the project's browser now, its page at `bounds`
/// and `zoom`.
pub fn attach(key: &str, hwnd: HWND, bounds: RECT, zoom: f64) {
    if LENT.with(|l| {
        l.borrow_mut()
            .get_mut(key)
            .map(|lent| *lent = (Some(hwnd), bounds, zoom))
            .is_some()
    }) {
        return;
    }
    let known = WEBS.with(|w| {
        let mut w = w.borrow_mut();
        let web = w.get_mut(key)?;
        web.pane = Some(hwnd);
        // Kept before the page is made too: it takes them when it is.
        web.bounds = bounds;
        web.zoom = zoom;
        Some(())
    });
    if known.is_some() {
        show(key);
        // Logins made elsewhere while it was off the stage.
        refresh(key);
    }
}

/// The pane changed size, or the page did.
pub fn set_bounds(key: &str, bounds: RECT, zoom: f64) {
    if LENT.with(|l| {
        l.borrow_mut()
            .get_mut(key)
            .map(|lent| (lent.1, lent.2) = (bounds, zoom))
            .is_some()
    }) {
        return;
    }
    let placed = WEBS.with(|w| {
        let mut w = w.borrow_mut();
        let web = w.get_mut(key)?;
        web.bounds = bounds;
        web.zoom = zoom;
        web.pane?;
        let tab = web.tabs.get_mut(web.active)?;
        let zoom = place(tab, zoom, size(key).is_none());
        Some((tab.controller.clone()?, zoom))
    });
    if let Some((c, zoom)) = placed {
        apply(&c, bounds, zoom, size(key).is_none());
    }
}

/// The pane moved without changing size, or the stage it is on moved:
/// WebView2 draws where it last knew the window was until told, which
/// left a page offset and cropped, with white around it, after a project
/// switch moved its pane.
pub fn moved(key: &str) {
    let shown = WEBS.with(|w| {
        let w = w.borrow();
        let web = w.get(key)?;
        web.pane?;
        web.tabs.get(web.active)?.controller.clone()
    });
    if let Some(c) = shown {
        let _ = unsafe { c.NotifyParentWindowPositionChanged() };
    }
}

/// Puts every tab of the project's browser in its pane, only the chosen
/// one visible and at the pane's bounds, or all of them hidden on the app
/// window while no pane shows it. The header is drawn again, since the
/// tabs or the one shown changed.
fn show(key: &str) {
    struct Placed {
        controller: ICoreWebView2Controller,
        shown: bool,
        driven: bool,
        /// Shown, but with no page: the pane draws the start page over
        /// where it is, so it stays out of sight until it has one.
        start: bool,
        zoom: Option<f64>,
    }
    let state = WEBS.with(|w| {
        let mut w = w.borrow_mut();
        let web = w.get_mut(key)?;
        let (active, want) = (web.active, web.zoom);
        let pane = web.pane;
        let fitted = size(key).is_none();
        let placed: Vec<Placed> = web
            .tabs
            .iter_mut()
            .enumerate()
            .filter_map(|(i, t)| {
                let shown = pane.is_some() && i == active;
                let zoom = if shown { place(t, want, fitted) } else { None };
                Some(Placed {
                    controller: t.controller.clone()?,
                    shown,
                    driven: t.driven > 0,
                    start: starts(t),
                    zoom,
                })
            })
            .collect();
        Some((pane, web.bounds, placed))
    });
    let Some((pane, bounds, placed)) = state else {
        return;
    };
    let fitted = size(key).is_none();
    // Hidden first, so two pages are never seen over each other.
    for p in placed.iter().filter(|p| !p.shown) {
        unsafe {
            // An agent's call in flight still needs a page off the stage
            // drawn, on the app window, not over the shown one.
            if p.driven {
                let _ = p.controller.SetParentWindow(park_hwnd());
            } else {
                let _ = p.controller.SetIsVisible(false);
                let _ = p.controller.SetParentWindow(pane.unwrap_or_else(park_hwnd));
                sleep(&p.controller);
            }
        }
    }
    for p in placed.iter().filter(|p| p.shown) {
        unsafe {
            let _ = p.controller.SetParentWindow(pane.unwrap_or_else(park_hwnd));
        }
        apply(&p.controller, bounds, p.zoom, fitted);
        if let Ok(view) = unsafe { p.controller.CoreWebView2() } {
            rouse(&view);
        }
        unsafe {
            let _ = p.controller.SetIsVisible(!p.start);
        }
    }
    if let Some(p) = pane {
        let _ = unsafe { PostMessageW(Some(p), WM_WEB_CHANGED, WPARAM(0), LPARAM(0)) };
    }
    retiled(key);
}

/// Says the zoom to give the tab when the pane wants another than it gave
/// last. A fitted page takes the zoom the user gave its site instead.
fn place(tab: &mut Tab, zoom: f64, fitted: bool) -> Option<f64> {
    let changed = (tab.zoom - zoom).abs() > 1e-6;
    tab.zoom = zoom;
    if !changed {
        return None;
    }
    let zoom = match fitted {
        true => site_zoom(&tab.url).unwrap_or(zoom),
        false => zoom,
    };
    tab.own = Some(zoom);
    Some(zoom)
}

/// Bounds, then zoom, so the page lays out once at its size. A sized page
/// keeps its zoom: Ctrl and the wheel would change the size it lays out
/// at. Bounds the same as before are no news to WebView2, so a page moved
/// to another parent or place is told its window moved as well.
fn apply(c: &ICoreWebView2Controller, bounds: RECT, zoom: Option<f64>, fitted: bool) {
    unsafe {
        let _ = c.SetBounds(bounds);
        let _ = c.NotifyParentWindowPositionChanged();
        if let Some(z) = zoom {
            let _ = c.SetZoomFactor(z);
        }
        if let Ok(settings) = c.CoreWebView2().and_then(|v| v.Settings()) {
            let _ = settings.SetIsZoomControlEnabled(fitted);
        }
    }
}

/// The pane `hwnd` is going: the tabs wait on the app window, hidden,
/// until a pane shows them again. Only when they are still that pane's,
/// since a new pane may have taken them first.
pub fn detach(key: &str, hwnd: HWND) {
    // A lent page stays where it was lent; only the pane to give it back
    // to is gone.
    if LENT.with(|l| {
        l.borrow_mut()
            .get_mut(key)
            .map(|lent| {
                if lent.0 == Some(hwnd) {
                    lent.0 = None;
                }
            })
            .is_some()
    }) {
        return;
    }
    let controllers = WEBS.with(|w| {
        let mut w = w.borrow_mut();
        let web = w.get_mut(key)?;
        if web.pane != Some(hwnd) {
            return None;
        }
        web.pane = None;
        Some(
            web.tabs
                .iter()
                .filter_map(|t| Some((t.controller.clone()?, t.driven > 0)))
                .collect::<Vec<_>>(),
        )
    });
    for (c, driven) in controllers.unwrap_or_default() {
        unsafe {
            // An agent's call in flight still needs it drawn.
            if !driven {
                let _ = c.SetIsVisible(false);
            }
            let _ = c.SetParentWindow(park_hwnd());
        }
        if !driven {
            sleep(&c);
        }
    }
}

/// The pane, bounds and zoom a lent page goes back to, by project.
type Lent = (Option<HWND>, RECT, f64);

thread_local! {
    static LENT: RefCell<HashMap<String, Lent>> = RefCell::new(HashMap::new());
}

/// Lends the project's pages to a window that is not a pane, the Forge's
/// present window, at `bounds` in it. Until [`give_back`], the pane they
/// were in (or one made meanwhile) only keeps where it wants them, so a
/// stage layout cannot pull the page out of the window it was lent to.
pub fn lend(key: &str, hwnd: HWND, bounds: RECT) -> bool {
    if LENT.with(|l| l.borrow().contains_key(key)) {
        return false;
    }
    let had = WEBS.with(|w| {
        let mut w = w.borrow_mut();
        let web = w.get_mut(key)?;
        let had = (web.pane, web.bounds, web.zoom);
        web.pane = Some(hwnd);
        web.bounds = bounds;
        Some(had)
    });
    let Some(had) = had else { return false };
    LENT.with(|l| l.borrow_mut().insert(key.to_string(), had));
    show(key);
    true
}

/// Ends a [`lend`]: the pages go back to the pane that wants them, or wait
/// hidden when it went meanwhile.
pub fn give_back(key: &str) {
    let Some((pane, bounds, zoom)) = LENT.with(|l| l.borrow_mut().remove(key)) else {
        return;
    };
    let pane = pane.filter(|p| {
        unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(*p)) }.as_bool()
    });
    WEBS.with(|w| {
        if let Some(web) = w.borrow_mut().get_mut(key) {
            web.pane = pane;
            web.bounds = bounds;
            web.zoom = zoom;
        }
    });
    show(key);
}

/// Gives the shown page the keyboard, now or once it is made.
pub fn focus(key: &str) {
    let controller = WEBS.with(|w| {
        let mut w = w.borrow_mut();
        let tab = w.get_mut(key)?.tab_mut()?;
        tab.focus = tab.controller.is_none();
        tab.controller.clone()
    });
    if let Some(c) = controller {
        let _ = unsafe { c.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC) };
    }
}

/// Reads the tab `id`, or the shown one with None.
fn read_tab<T>(key: &str, id: Option<u64>, f: impl FnOnce(&Tab) -> T) -> Option<T> {
    WEBS.with(|w| {
        let w = w.borrow();
        let web = w.get(key)?;
        let tab = match id {
            Some(id) => web.tabs.iter().find(|t| t.id == id),
            None => web.tab(),
        }?;
        Some(f(tab))
    })
}

/// Forgets that tab `id` was just called on, for calls made for the human
/// rather than an agent: a page asking "Leave site?" in the next moments
/// is the human's to answer, and a popup is not an agent's.
pub fn forget_call(key: &str, id: u64) {
    WEBS.with(|w| {
        if let Some(tab) = w.borrow_mut().get_mut(key).and_then(|w| w.by_id(id)) {
            tab.called = None;
        }
    });
}

/// Whether the tab `id` was opened by a page, or opened one still open:
/// either page may reach into the other's document, so a login is not
/// filled there.
pub fn tied_to_popup(key: &str, id: u64) -> bool {
    WEBS.with(|w| {
        w.borrow().get(key).is_some_and(|web| {
            web.tabs
                .iter()
                .any(|t| (t.id == id && t.from.is_some()) || t.from == Some(id))
        })
    })
}

/// Every made tab of every project, by project key and id.
pub fn all_tabs() -> Vec<(String, u64)> {
    WEBS.with(|w| {
        w.borrow()
            .iter()
            .flat_map(|(k, web)| {
                web.tabs
                    .iter()
                    .filter(|t| t.webview.is_some())
                    .map(move |t| (k.clone(), t.id))
            })
            .collect()
    })
}

/// The id of the tab the pane shows.
pub fn shown_tab(key: &str) -> Option<u64> {
    read_tab(key, None, |t| t.id)
}

/// The shown page's title and address, for the pane's header.
pub fn label(key: &str) -> Option<(String, String)> {
    label_of(key, None)
}

/// The title and address of the tab `id`, or of the shown one.
pub fn label_of(key: &str, id: Option<u64>) -> Option<(String, String)> {
    read_tab(key, id, |t| (t.title.clone(), t.url.clone()))
}

/// The zoom the user gave the shown page, as a whole percent, where it is
/// not 100. A sized page's is not theirs: its frame's label says it.
pub fn zoom_percent(key: &str) -> Option<u32> {
    if size(key).is_some() {
        return None;
    }
    read_tab(key, None, |t| percent(t.factor)).flatten()
}

/// `factor` as a whole percent, None at 100.
fn percent(factor: f64) -> Option<u32> {
    let p = (factor * 100.0).round() as u32;
    (p != 100).then_some(p)
}

/// The zoom factors a step goes through, the ones Chromium has for its
/// own keys, so a zoom from the address field lands where one from the
/// page would.
const ZOOM_STEPS: [f64; 17] = [
    0.25,
    1.0 / 3.0,
    0.5,
    2.0 / 3.0,
    0.75,
    0.8,
    0.9,
    1.0,
    1.1,
    1.25,
    1.5,
    1.75,
    2.0,
    2.5,
    3.0,
    4.0,
    5.0,
];

/// The zoom factor a step from `now` gives. It stays at either end.
fn zoom_step(now: f64, step: FontStep) -> f64 {
    let mut steps = ZOOM_STEPS.iter().copied();
    let next = match step {
        FontStep::Bigger => steps.find(|z| *z > now + 1e-3),
        FontStep::Smaller => steps.rev().find(|z| *z < now - 1e-3),
        FontStep::Reset => Some(1.0),
    };
    next.unwrap_or(now)
}

/// Zooms the shown page a step in or out, or back to 100, for the zoom
/// keys while the address field has the keyboard. It is set as the user's
/// own, not Horadric's, so `zooms` hears it and keeps it for the site as
/// it does a zoom made in the page. A sized page keeps its zoom, as it
/// does from the page's own keys.
pub fn zoom(key: &str, step: FontStep) {
    if size(key).is_some() {
        return;
    }
    let Some(c) = read_tab(key, None, |t| t.controller.clone()).flatten() else {
        return;
    };
    let mut now = 1.0;
    unsafe {
        if c.ZoomFactor(&mut now).is_ok() {
            let _ = c.SetZoomFactor(zoom_step(now, step));
        }
    }
}

/// Whether the shown page has somewhere to go back and forward to.
pub fn history(key: &str) -> (bool, bool) {
    history_of(key, None)
}

/// Whether the tab `id`, or the shown one, can go back and forward.
pub fn history_of(key: &str, id: Option<u64>) -> (bool, bool) {
    read_tab(key, id, |t| (t.back, t.forward)).unwrap_or((false, false))
}

/// Puts the keyboard in the address field of the pane showing the page.
/// False when no pane shows it, so the caller asks another way.
pub fn edit(key: &str) -> bool {
    // A page still being made must not take the keyboard from the field
    // when it arrives.
    let pane = WEBS.with(|w| {
        let mut w = w.borrow_mut();
        let web = w.get_mut(key)?;
        if let Some(tab) = web.tab_mut() {
            tab.focus = false;
        }
        web.pane
    });
    pane.is_some_and(|p| {
        unsafe { PostMessageW(Some(p), WM_WEB_EDIT, WPARAM(0), LPARAM(0)) }.is_ok()
    })
}

/// Back, forward, reload or stop, from the header's buttons or the keys.
pub fn go(key: &str, step: Step) {
    go_in(key, None, step);
}

/// Back, forward, reload or stop in the tab `id`, its agent's, or the shown
/// one.
pub fn go_in(key: &str, id: Option<u64>, step: Step) {
    let Some(view) = read_tab(key, id, |t| t.webview.clone()).flatten() else {
        return;
    };
    if let Some(id) = id {
        WEBS.with(|w| {
            if let Some(t) = w.borrow_mut().get_mut(key).and_then(|web| web.by_id(id)) {
                t.called = Some(Instant::now());
            }
        });
    }
    let _ = unsafe {
        match step {
            Step::Back => view.GoBack(),
            Step::Forward => view.GoForward(),
            Step::Reload => view.Reload(),
            Step::Stop => view.Stop(),
        }
    };
}

/// Opens the list of downloads over the shown page, the one a download
/// shows by itself when it starts.
pub fn downloads(key: &str) {
    let view = read_tab(key, None, |t| t.webview.clone()).flatten();
    if let Some(v) = view.and_then(|v| v.cast::<ICoreWebView2_9>().ok()) {
        let _ = unsafe { v.OpenDefaultDownloadDialog() };
    }
}

/// Finds `term` in the shown page with WebView2's own find bar, which
/// counts the matches and steps through them, as Ctrl+F in the page does.
pub fn find(key: &str, term: &str) {
    let env = ENV.with(|e| match &*e.borrow() {
        Env::Ready(env) => env.cast::<ICoreWebView2Environment15>().ok(),
        _ => None,
    });
    let view = read_tab(key, None, |t| t.webview.clone()).flatten();
    let (Some(env), Some(view)) = (env, view.and_then(|v| v.cast::<ICoreWebView2_28>().ok()))
    else {
        return;
    };
    unsafe {
        let Ok(options) = env.CreateFindOptions() else {
            return;
        };
        let _ = options.SetFindTerm(&HSTRING::from(term));
        let _ = options.SetSuppressDefaultFindDialog(false);
        let _ = options.SetShouldHighlightAllMatches(true);
        let done = FindStartCompletedHandler::create(Box::new(|_| Ok(())));
        if let Ok(f) = view.Find() {
            let _ = f.Start(&options, &done);
        }
    }
    focus(key);
}

/// Makes the tab's WebView, making the shared environment first when it
/// is not there yet.
fn make(key: &str, id: u64) {
    let env = ENV.with(|e| {
        let mut e = e.borrow_mut();
        match &mut *e {
            Env::Ready(env) => Some(env.clone()),
            Env::Starting(waiting) => {
                waiting.push((key.to_string(), id));
                None
            }
            Env::None => {
                *e = Env::Starting(vec![(key.to_string(), id)]);
                drop(e);
                start_env();
                None
            }
        }
    });
    if let Some(env) = env {
        make_controller(&env, key, id);
    }
}

/// The browser could not start. The tabs waiting on it go, so their panes
/// close and their agents hear at once rather than wait out their call,
/// and the next page opened tries again: what stopped it (another program
/// holding the profile, a policy) may be gone by then.
fn env_failed(why: &str) {
    eprintln!("horadric: cannot start the browser: {why}");
    let waiting = ENV.with(|e| {
        let mut e = e.borrow_mut();
        match std::mem::replace(&mut *e, Env::None) {
            Env::Starting(waiting) => waiting,
            ready => {
                *e = ready;
                Vec::new()
            }
        }
    });
    for (key, id) in waiting {
        lost(&key, id);
    }
}

fn start_env() {
    let Some(folder) = profile() else {
        return env_failed("no LOCALAPPDATA");
    };
    if let Some(why) = outside_arguments() {
        return env_failed(&why);
    }
    // No additional arguments, ever: a DevTools port would let any local
    // program drive the tabs, a filled login's among them.
    let options = CoreWebView2EnvironmentOptions::default();
    let options: ICoreWebView2EnvironmentOptions = options.into();
    let handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(|result, env| {
        let env = match (result, env) {
            (Ok(()), Some(env)) => env,
            (Err(e), _) if other_arguments(&e) => {
                env_failed(HELD);
                return Ok(());
            }
            (r, _) => {
                env_failed(&format!("{r:?}"));
                return Ok(());
            }
        };
        let waiting =
            ENV.with(
                |e| match std::mem::replace(&mut *e.borrow_mut(), Env::Ready(env.clone())) {
                    Env::Starting(waiting) => waiting,
                    _ => Vec::new(),
                },
            );
        for (key, id) in waiting {
            make_controller(&env, &key, id);
        }
        Ok(())
    }));
    let started = unsafe {
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            &HSTRING::from(folder.as_os_str()),
            &options,
            &handler,
        )
    };
    match started {
        Err(e) if other_arguments(&e) => env_failed(HELD),
        Err(e) => env_failed(&e.to_string()),
        Ok(()) => {}
    }
}

fn make_controller(env: &ICoreWebView2Environment, key: &str, id: u64) {
    if !synced(env, key, id) {
        return;
    }
    // Made in the pane when one is waiting for it, so it shows at once.
    let parent = WEBS
        .with(|w| w.borrow().get(key).and_then(|w| w.pane))
        .unwrap_or_else(park_hwnd);
    let owned = key.to_string();
    let handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
        move |result, controller| {
            match (result, controller) {
                (Ok(()), Some(c)) => ready(&owned, id, c),
                (Err(e), _) if other_arguments(&e) => {
                    eprintln!("horadric: cannot open the browser pane: {HELD}");
                    lost(&owned, id);
                }
                (r, _) => {
                    eprintln!("horadric: cannot open the browser pane: {r:?}");
                    lost(&owned, id);
                }
            }
            Ok(())
        },
    ));
    // A town or identity with a browser of its own gets a profile in the
    // one user data folder, so one environment serves them all and no
    // login of one is seen by another. Named profiles need a newer
    // runtime; without one it opens in the shared profile rather than not
    // at all, and says so.
    let profile = WEBS.with(|w| w.borrow().get(key).and_then(|w| w.profile.clone()));
    let made = match profile {
        Some(name) => unsafe { with_profile(env, &name, parent, &handler) }.or_else(|e| {
            eprintln!("horadric: no browser profile {name}, the shared one is used: {e}");
            unsafe { env.CreateCoreWebView2Controller(parent, &handler) }
        }),
        None => unsafe { env.CreateCoreWebView2Controller(parent, &handler) },
    };
    if let Err(e) = made {
        eprintln!("horadric: cannot open the browser pane: {e}");
        lost(key, id);
    }
}

/// Makes a controller in the WebView2 profile called `name`, which
/// WebView2 makes inside the user data folder the first time.
unsafe fn with_profile(
    env: &ICoreWebView2Environment,
    name: &str,
    parent: HWND,
    handler: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2CreateCoreWebView2ControllerCompletedHandler,
) -> windows::core::Result<()> {
    let env10: ICoreWebView2Environment10 = env.cast()?;
    let options = unsafe { env10.CreateCoreWebView2ControllerOptions() }?;
    unsafe {
        options.SetProfileName(&HSTRING::from(name))?;
        env10.CreateCoreWebView2ControllerWithOptions(parent, &options, handler)
    }
}

/// A tab WebView2 could not make goes, and the browser with it when it
/// was the only one. Whoever waits on it hears so.
fn lost(key: &str, id: u64) {
    let at = WEBS.with(|w| {
        let w = w.borrow();
        w.get(key)?.tabs.iter().position(|t| t.id == id)
    });
    if let Some(at) = at {
        tab(key, TabStep::Close(Some(at)));
    }
}

/// WebView2 made the tab's WebView: put it where its pane is, if one is,
/// open what was asked for, and hear its title and address change.
fn ready(key: &str, id: u64, controller: ICoreWebView2Controller) {
    let Ok(view) = (unsafe { controller.CoreWebView2() }) else {
        shut(controller);
        lost(key, id);
        return;
    };
    let state = WEBS.with(|w| {
        let mut w = w.borrow_mut();
        // Closed while it was being made.
        let web = w.get_mut(key)?;
        let shown = web.tab().is_some_and(|t| t.id == id);
        let pane = web.pane;
        let tab = web.by_id(id)?;
        tab.controller = Some(controller.clone());
        tab.webview = Some(view.clone());
        Some((
            pane,
            shown,
            tab.pending.take(),
            tab.opener.take(),
            std::mem::take(&mut tab.focus),
        ))
    });
    let Some((pane, shown, pending, opener, focus)) = state else {
        shut(controller);
        return;
    };
    unsafe {
        let _ = controller.SetIsVisible(false);
    }
    listen(key, id, &view);
    keys(key, id, &controller);
    zooms(key, id, &controller);
    // Its folder, its scripts and its messages, before the first page.
    crate::forge::ready(key, id, &view);
    // The console is kept from the first page on, so it goes in before it.
    let first = Rc::new(Cell::new(Some((view.clone(), opener, pending))));
    let start = Rc::clone(&first);
    let added =
        AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(move |_, _| {
            if let Some((view, opener, pending)) = start.take() {
                begin(&view, opener, pending);
            }
            Ok(())
        }));
    let script = HSTRING::from(KEEP_CONSOLE);
    if unsafe { view.AddScriptToExecuteOnDocumentCreated(&script, &added) }.is_err() {
        if let Some((view, opener, pending)) = first.take() {
            begin(&view, opener, pending);
        }
    }
    show(key);
    // Only while the stage is still in front: what opened meanwhile, the
    // prompt for an address, keeps the keyboard.
    let front = pane.is_some_and(|p| unsafe { GetAncestor(p, GA_ROOT) == GetForegroundWindow() });
    if shown && focus && front {
        let _ = unsafe { controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC) };
    }
    let waiting = WEBS.with(|w| {
        w.borrow_mut()
            .get_mut(key)
            .and_then(|w| w.by_id(id))
            .map(|t| std::mem::take(&mut t.waiting))
            .unwrap_or_default()
    });
    for f in waiting {
        f(Some(view.clone()));
    }
}

/// A popup's opener waiting to be handed its new window.
type Opener = (
    ICoreWebView2NewWindowRequestedEventArgs,
    ICoreWebView2Deferral,
);

/// A new tab's first page: the page that asked for a new window gets this
/// one, and loads its address in it itself, else the address asked for.
fn begin(view: &ICoreWebView2, opener: Option<Opener>, pending: Option<String>) {
    match opener {
        Some((args, deferral)) => unsafe {
            let _ = args.SetNewWindow(view);
            let _ = deferral.Complete();
        },
        None => navigate_view(view, pending.as_deref().unwrap_or("about:blank")),
    }
}

fn listen(key: &str, id: u64, view: &ICoreWebView2) {
    let owned = key.to_string();
    let title = DocumentTitleChangedEventHandler::create(Box::new(move |view, _| {
        if let Some(v) = view {
            let t = read(|p| unsafe { v.DocumentTitle(p) });
            changed(&owned, Some(id), |w| w.title = t);
            visited(&owned, id, true);
        }
        Ok(())
    }));
    let owned = key.to_string();
    let source = SourceChangedEventHandler::create(Box::new(move |view, args| {
        // A move within the page, a fragment or a pushed state, has no
        // load to wait for.
        let mut new = BOOL(1);
        if let Some(a) = args {
            let _ = unsafe { a.IsNewDocument(&mut new) };
        }
        if new.as_bool() {
            // Another document, for the refs an agent holds: counted
            // here as well as in ContentLoading, which not every new
            // document raises. Before anything else is told of it.
            WEBS.with(|w| {
                if let Some(tab) = w.borrow_mut().get_mut(&owned).and_then(|w| w.by_id(id)) {
                    if another_document(&mut tab.counted, tab.busy) {
                        tab.doc += 1;
                    }
                }
            });
        }
        if let Some(v) = view {
            let u = read(|p| unsafe { v.Source(p) });
            let was = read_tab(&owned, Some(id), starts);
            // The picture kept for the site shows until the page sends its own.
            changed(&owned, Some(id), |w| {
                if history::host(&w.url) != history::host(&u) {
                    w.icon = favicon::of(&u);
                }
                w.url = u;
            });
            // Off the start page, or back on it: the page shows, or hides.
            if read_tab(&owned, Some(id), starts) != was {
                show(&owned);
            }
        }
        if new.as_bool() {
            site_zoom_for(&owned, id);
        } else {
            visited(&owned, id, false);
            loaded(&owned, id, true);
        }
        Ok(())
    }));
    // Another document from here on, a reload's too, which changes no
    // address: the refs an agent holds are of the one before.
    let owned = key.to_string();
    let content = ContentLoadingEventHandler::create(Box::new(move |_, args| {
        let mut n = 0u64;
        let nav = args.and_then(|a| unsafe { a.NavigationId(&mut n) }.ok().map(|()| n));
        WEBS.with(|w| {
            if let Some(tab) = w.borrow_mut().get_mut(&owned).and_then(|w| w.by_id(id)) {
                // Only the page's own navigation, the one under way: were
                // a frame's content ever told of here, every advert that
                // loads would cost the agent its refs.
                if (nav.is_none() || tab.busy == nav) && another_document(&mut tab.counted, nav) {
                    tab.doc += 1;
                }
            }
        });
        Ok(())
    }));
    let owned = key.to_string();
    let starting = NavigationStartingEventHandler::create(Box::new(move |_, args| {
        let mut nav = 0u64;
        if let Some(a) = args {
            let _ = unsafe { a.NavigationId(&mut nav) };
        }
        set_busy(&owned, id, |busy| *busy = Some(nav));
        Ok(())
    }));
    let owned = key.to_string();
    let done = NavigationCompletedEventHandler::create(Box::new(move |_, args| {
        let mut ok = BOOL(0);
        let mut nav = None;
        if let Some(a) = args {
            let _ = unsafe { a.IsSuccess(&mut ok) };
            let mut n = 0u64;
            nav = unsafe { a.NavigationId(&mut n) }.ok().map(|()| n);
        }
        // One that could not say which it was ends whatever is under way,
        // so the bar never spins for good.
        set_busy(&owned, id, |busy| {
            if nav.is_none() || *busy == nav {
                *busy = None;
            }
        });
        if ok.as_bool() {
            visited(&owned, id, false);
        }
        loaded(&owned, id, ok.as_bool());
        Ok(())
    }));
    let owned = key.to_string();
    let history = HistoryChangedEventHandler::create(Box::new(move |view, _| {
        if let Some(v) = view {
            let (mut back, mut forward) = (BOOL(0), BOOL(0));
            unsafe {
                let _ = v.CanGoBack(&mut back);
                let _ = v.CanGoForward(&mut forward);
            }
            changed(&owned, Some(id), |w| {
                w.back = back.as_bool();
                w.forward = forward.as_bool();
            });
        }
        Ok(())
    }));
    // A link to a new window, or a popup, opens in a tab of its own
    // rather than a window of WebView2's beside the stage.
    let owned = key.to_string();
    let popup = NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        // A popup its agent just clicked open is where the agent goes on,
        // and it comes up where its opener is: in front, or behind.
        let found = WEBS.with(|w| {
            let mut w = w.borrow_mut();
            let web = w.get_mut(&owned)?;
            let front = web.tab().is_some_and(|t| t.id == id);
            let opener = web.by_id(id)?;
            let agents = opener
                .called
                .is_some_and(|at| at.elapsed() < POPUP_AFTER_CALL);
            let driver = if agents { opener.driver.take() } else { None };
            Some((front, driver))
        });
        // A tab in the `shut` queue still runs its page: a popup of its
        // would come up over what the user went on to.
        let Some((front, driver)) = found else {
            return unsafe { args.SetHandled(true) };
        };
        let deferral = unsafe { args.GetDeferral()? };
        let mut tab = Tab::new(None);
        tab.opener = Some((args, deferral));
        tab.from = Some(id);
        tab.driver = driver;
        add_tab(&owned, tab, front);
        Ok(())
    }));
    // A page closing itself, a login popup done, closes its tab. Named by
    // its id, not its place: by the time the queue gets to it another tab
    // may have closed or moved, and the place would be some other page's.
    let owned = key.to_string();
    let closing = WindowCloseRequestedEventHandler::create(Box::new(move |_, _| {
        app::push(Input::WebClose(owned.clone(), id));
        Ok(())
    }));
    // A page with unsaved changes asks before it is left, and nothing an
    // agent can call answers that dialog: its click or navigation would
    // hang there. The agent meant to leave, so it does. The user's own
    // leaving still asks them.
    let owned = key.to_string();
    let dialog = DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |view, args| {
        let (Some(view), Some(args)) = (view, args) else {
            return Ok(());
        };
        let agents = WEBS.with(|w| {
            let mut w = w.borrow_mut();
            let tab = w.get_mut(&owned)?.by_id(id)?;
            tab.called.map(|at| at.elapsed() < LEAVE_AFTER_CALL)
        });
        let json = read(|p| unsafe { args.ParameterObjectAsJson(p) });
        if agents == Some(true) && asks_to_leave(&json) {
            let answered =
                CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(())));
            unsafe {
                view.CallDevToolsProtocolMethod(
                    &HSTRING::from("Page.handleJavaScriptDialog"),
                    &HSTRING::from(r#"{"accept":true}"#),
                    &answered,
                )?;
            }
        }
        Ok(())
    }));
    // A dead renderer leaves a blank page, and a dead browser process
    // every page of every project. Both are mended from the app's queue,
    // not from inside the dying page's own call.
    let owned = key.to_string();
    let failed = ProcessFailedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
        unsafe { args.ProcessFailedKind(&mut kind)? };
        if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED {
            app::push(Input::WebCrashed(Some((owned.clone(), id))));
        } else if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED {
            // Every page says so: the first lets the environment go, which
            // is how the rest know it was heard.
            let first = ENV.with(|e| {
                let mut e = e.borrow_mut();
                let ready = matches!(*e, Env::Ready(_));
                if ready {
                    *e = Env::None;
                }
                ready
            });
            if first {
                eprintln!("horadric: the browser process went, opening its pages again");
                app::push(Input::WebCrashed(None));
            }
        }
        Ok(())
    }));
    let owned = key.to_string();
    let icon = FaviconChangedEventHandler::create(Box::new(move |view, _| {
        if let Some(v) = view.and_then(|v| v.cast::<ICoreWebView2_15>().ok()) {
            fetch_icon(&owned, id, &v);
        }
        Ok(())
    }));
    let mut token = Default::default();
    unsafe {
        if let Ok(v) = view.cast::<ICoreWebView2_15>() {
            let _ = v.add_FaviconChanged(&icon, &mut token);
        }
        let _ = view.add_DocumentTitleChanged(&title, &mut token);
        let _ = view.add_SourceChanged(&source, &mut token);
        let _ = view.add_HistoryChanged(&history, &mut token);
        let _ = view.add_NavigationStarting(&starting, &mut token);
        let _ = view.add_ContentLoading(&content, &mut token);
        let _ = view.add_NavigationCompleted(&done, &mut token);
        let _ = view.add_NewWindowRequested(&popup, &mut token);
        let _ = view.add_WindowCloseRequested(&closing, &mut token);
        let _ = view.add_ProcessFailed(&failed, &mut token);
        let opening = HSTRING::from("Page.javascriptDialogOpening");
        if let Ok(r) = view.GetDevToolsProtocolEventReceiver(&opening) {
            let _ = r.add_DevToolsProtocolEventReceived(&dialog, &mut token);
        }
        for event in [
            "Runtime.executionContextCreated",
            "Runtime.executionContextDestroyed",
            "Runtime.executionContextsCleared",
        ] {
            let context =
                DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_, args| {
                    if let Some(args) = args {
                        context_event(id, &read(|p| args.ParameterObjectAsJson(p)));
                    }
                    Ok(())
                }));
            if let Ok(r) = view.GetDevToolsProtocolEventReceiver(&HSTRING::from(event)) {
                let _ = r.add_DevToolsProtocolEventReceived(&context, &mut token);
            }
        }
        let enabled = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(())));
        let _ = view.CallDevToolsProtocolMethod(
            &HSTRING::from("Page.enable"),
            &HSTRING::from("{}"),
            &enabled,
        );
    }
}

/// Whether a page's dialog, as DevTools tells of it opening, is the one
/// asking to leave a page with unsaved changes.
fn asks_to_leave(json: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(json).is_ok_and(|v| v["type"] == "beforeunload")
}

/// A zoom the user gave a fitted page, with Ctrl and the wheel or the
/// keys, is kept for its site. One Horadric set is not.
fn zooms(key: &str, id: u64, controller: &ICoreWebView2Controller) {
    let owned = key.to_string();
    let handler = ZoomFactorChangedEventHandler::create(Box::new(move |c, _| {
        let Some(c) = c else { return Ok(()) };
        let mut zoom = 1.0;
        unsafe { c.ZoomFactor(&mut zoom)? };
        changed(&owned, Some(id), |t| t.factor = zoom);
        if size(&owned).is_some() {
            return Ok(());
        }
        let url = WEBS.with(|w| {
            let mut w = w.borrow_mut();
            let tab = w.get_mut(&owned)?.by_id(id)?;
            let ours = tab.own.take().is_some_and(|o| (o - zoom).abs() < 1e-3);
            (!ours).then(|| tab.url.clone())
        });
        if let Some(url) = url {
            with_history(|h| ((), h.set_zoom(&url, zoom)));
        }
        Ok(())
    }));
    let mut token = Default::default();
    let _ = unsafe { controller.add_ZoomFactorChanged(&handler, &mut token) };
}

/// The tab `id` went to a new page: a fitted page takes the zoom the user
/// gave that site, or the pane's where they gave it none.
fn site_zoom_for(key: &str, id: u64) {
    if size(key).is_some() {
        return;
    }
    let found = WEBS.with(|w| {
        let mut w = w.borrow_mut();
        let tab = w.get_mut(key)?.by_id(id)?;
        Some((tab.controller.clone()?, tab.url.clone(), tab.zoom))
    });
    let Some((c, url, base)) = found else {
        return;
    };
    let want = site_zoom(&url).unwrap_or(base);
    let mut now = 1.0;
    let _ = unsafe { c.ZoomFactor(&mut now) };
    if (now - want).abs() < 1e-3 {
        return;
    }
    WEBS.with(|w| {
        if let Some(t) = w.borrow_mut().get_mut(key).and_then(|w| w.by_id(id)) {
            t.own = Some(want);
        }
    });
    let _ = unsafe { c.SetZoomFactor(want) };
}

/// Asks the page for its picture, and shows it on its tab once it comes.
/// A page with none leaves the tab without one.
fn fetch_icon(key: &str, id: u64, view: &ICoreWebView2_15) {
    let uri = read(|p| unsafe { view.FaviconUri(p) });
    if uri.is_empty() {
        changed(key, Some(id), |t| t.icon = None);
        return;
    }
    let owned = key.to_string();
    let handler = GetFaviconCompletedHandler::create(Box::new(move |result, stream| {
        let png = match (result, stream) {
            (Ok(()), Some(s)) => read_stream(&s),
            _ => return Ok(()),
        };
        let url = read_tab(&owned, Some(id), |t| t.url.clone()).unwrap_or_default();
        if let Some(icon) = favicon::keep(&url, &png) {
            changed(&owned, Some(id), |t| t.icon = Some(icon));
        }
        Ok(())
    }));
    unsafe {
        let _ = view.GetFavicon(COREWEBVIEW2_FAVICON_IMAGE_FORMAT_PNG, &handler);
    }
}

/// Everything in a stream WebView2 handed over.
fn read_stream(s: &windows::Win32::System::Com::IStream) -> Vec<u8> {
    let mut all = Vec::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        let mut got = 0u32;
        let hr = unsafe { s.Read(buf.as_mut_ptr().cast(), buf.len() as u32, Some(&mut got)) };
        if hr.is_err() || got == 0 {
            break;
        }
        all.extend_from_slice(&buf[..got as usize]);
        // A picture is small; anything this big is not one.
        if all.len() > 4 << 20 {
            return Vec::new();
        }
    }
    all
}

/// The tab's navigation ended: whoever waits on it hears whether it loaded.
fn loaded(key: &str, id: u64, ok: bool) {
    let waiting = WEBS.with(|w| {
        w.borrow_mut()
            .get_mut(key)
            .and_then(|w| w.by_id(id))
            .map(|t| std::mem::take(&mut t.loading))
            .unwrap_or_default()
    });
    for f in waiting {
        f(ok);
    }
}

/// The page has the keyboard, so the stage's own keys are caught before
/// it sees them: Ctrl+L, Alt+D and F6 for the address and the tab keys, as
/// in a browser, Ctrl+Shift+T for a terminal, as in any pane, and
/// Ctrl+Shift+O for the Forge. Esc stops the tab's page when it is loading,
/// and is the page's own key all the same.
fn keys(key: &str, id: u64, controller: &ICoreWebView2Controller) {
    let owned = key.to_string();
    let handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
        let mut vk = 0u32;
        unsafe {
            args.KeyEventKind(&mut kind)?;
            args.VirtualKey(&mut vk)?;
        }
        // A key with Alt comes as a system key. Only Alt+D is taken of
        // those, so the rest stay the page's and the window's.
        let system = kind == COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN && vk == b'D' as u32;
        if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN && !system {
            return Ok(());
        }
        let down = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) } < 0;
        let (ctrl, shift, alt) = (down(VK_CONTROL), down(VK_SHIFT), down(VK_MENU));
        let plain = !ctrl && !shift && !alt;
        if plain && vk == VK_ESCAPE.0 as u32 {
            // Esc belongs to the page, which closes its own dialogs and
            // menus with it, so it is never marked handled: a page that
            // loads for ever (a stream, a long poll) would lose the key
            // for good. The tab that got the key, which is not always the
            // one shown: an agent's page can hold the keyboard too.
            let loading = read_tab(&owned, Some(id), |t| {
                stoppable(t).then(|| t.webview.clone()).flatten()
            });
            if let Some(view) = loading.flatten() {
                let _ = unsafe { view.Stop() };
            }
            return Ok(());
        }
        let input = match (vk as u8, ctrl, shift, alt) {
            (b'L', true, false, false) => Input::WebAsk(owned.clone(), WebAsk::Address),
            (b'D', false, false, true) => Input::WebAsk(owned.clone(), WebAsk::Address),
            _ if plain && vk == VK_F6.0 as u32 => Input::WebAsk(owned.clone(), WebAsk::Address),
            (b'T', true, true, false) => Input::Shell(None),
            (b'J', true, false, false) => Input::WebAsk(owned.clone(), WebAsk::Downloads),
            (b'P', true, true, false) => Input::WebAsk(owned.clone(), WebAsk::Pin),
            (b'O', true, true, false) => Input::Forge {
                key: Some(owned.clone()),
                file: None,
                replace: None,
            },
            _ => match tab_key(VIRTUAL_KEY(vk as u16), ctrl, shift, alt) {
                Some(step) => Input::WebTab(owned.clone(), step),
                None => return Ok(()),
            },
        };
        unsafe { args.SetHandled(true)? };
        app::push(input);
        Ok(())
    }));
    let mut token = Default::default();
    let _ = unsafe { controller.add_AcceleratorKeyPressed(&handler, &mut token) };
}

/// The keys a browser has for its tabs: Ctrl+T, Ctrl+W, Ctrl+Tab and
/// Ctrl+Shift+Tab, Ctrl+PgDn and Ctrl+PgUp, and Ctrl+1 to Ctrl+8 for a
/// tab by place and Ctrl+9 for the last.
pub fn tab_key(vk: VIRTUAL_KEY, ctrl: bool, shift: bool, alt: bool) -> Option<TabStep> {
    if !ctrl || alt {
        return None;
    }
    let step = match (vk, shift) {
        (VK_TAB, false) | (VK_NEXT, false) => TabStep::Next,
        (VK_TAB, true) | (VK_PRIOR, false) => TabStep::Previous,
        (VIRTUAL_KEY(k), false) if k == b'T' as u16 => TabStep::New,
        (VIRTUAL_KEY(k), false) if k == b'W' as u16 => TabStep::Close(None),
        (VIRTUAL_KEY(k), false) if (b'1' as u16..=b'8' as u16).contains(&k) => {
            TabStep::Select((k - b'1' as u16) as usize)
        }
        (VIRTUAL_KEY(k), false) if k == b'9' as u16 => TabStep::Select(usize::MAX),
        _ => return None,
    };
    Some(step)
}

/// A string WebView2 hands out, which the caller frees.
fn read(get: impl FnOnce(*mut PWSTR) -> windows::core::Result<()>) -> String {
    let mut p = PWSTR::null();
    if get(&mut p).is_err() || p.is_null() {
        return String::new();
    }
    let s = unsafe { p.to_string() }.unwrap_or_default();
    unsafe { CoTaskMemFree(Some(p.0 as *const _)) };
    s
}

/// Has the pane showing the project's browser draw its bar again, for
/// state kept outside the browser (the Forge's pin mode).
pub fn redraw(key: &str) {
    changed(key, None, |_| {});
}

/// Changes the tab `id`, or nothing but the browser with None, and has
/// the pane showing it draw it again.
fn changed(key: &str, id: Option<u64>, set: impl FnOnce(&mut Tab)) {
    let pane = WEBS.with(|w| {
        let mut w = w.borrow_mut();
        let web = w.get_mut(key)?;
        if let Some(tab) = id.and_then(|id| web.by_id(id)) {
            set(tab);
        }
        web.pane
    });
    if let Some(p) = pane {
        let _ = unsafe { PostMessageW(Some(p), WM_WEB_CHANGED, WPARAM(0), LPARAM(0)) };
    }
    retiled(key);
}

// A browser split off per site copies the shared profile's cookies for
// every site it has not split in, when it opens and whenever it comes on
// the stage, so a login made in the shared browser is seen everywhere that
// did not split that site. One way only: Horadric never writes the shared
// profile (see horadric_core::vault::split).

/// A hidden WebView in one profile, to read and write its cookies
/// through: a split browser's own tabs may not be made yet, and the
/// shared profile may have no tab open at all.
enum Helper {
    Making(Vec<Box<dyn FnOnce(Option<ICoreWebView2>)>>),
    Ready(ICoreWebView2Controller),
}

thread_local! {
    /// By profile name, "" for the shared one.
    static HELPERS: RefCell<HashMap<String, Helper>> = RefCell::new(HashMap::new());
    /// Which cookies were last copied into each split profile, by profile:
    /// those the shared one has since dropped are dropped there too, and
    /// none the group set itself. Per profile, since a group's projects
    /// share one. Lost with the app, so the first copy after a start
    /// follows no logout.
    static COPIED: RefCell<HashMap<String, std::collections::HashSet<String>>> =
        RefCell::new(HashMap::new());
}

fn ready_env() -> Option<ICoreWebView2Environment> {
    ENV.with(|e| match &*e.borrow() {
        Env::Ready(env) => Some(env.clone()),
        _ => None,
    })
}

/// Whether this WebView2 runtime can make a browser profile of its own,
/// None while the browser has not started. Without it a split browser
/// would open in the shared profile and sign it out of the split site.
pub fn named_profiles() -> Option<bool> {
    ready_env().map(|env| env.cast::<ICoreWebView2Environment10>().is_ok())
}

/// Gives `f` the helper WebView of `profile`, making it the first time.
fn helper(
    env: &ICoreWebView2Environment,
    profile: &str,
    f: impl FnOnce(Option<ICoreWebView2>) + 'static,
) {
    let mut f: Option<Box<dyn FnOnce(Option<ICoreWebView2>)>> = Some(Box::new(f));
    let (ready, start) = HELPERS.with(|h| {
        let mut h = h.borrow_mut();
        match h.get_mut(profile) {
            Some(Helper::Ready(c)) => (Some(c.clone()), false),
            Some(Helper::Making(waiting)) => {
                waiting.extend(f.take());
                (None, false)
            }
            None => {
                let waiting = f.take().into_iter().collect();
                h.insert(profile.to_string(), Helper::Making(waiting));
                (None, true)
            }
        }
    });
    if let Some(c) = ready {
        if let Some(f) = f {
            f(unsafe { c.CoreWebView2() }.ok());
        }
        return;
    }
    if !start {
        return;
    }
    let name = profile.to_string();
    let handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
        move |result, controller| {
            let made = result.ok().and(controller);
            if let Some(c) = &made {
                let _ = unsafe { c.SetIsVisible(false) };
            }
            let waiting = HELPERS.with(|h| {
                let mut h = h.borrow_mut();
                let waiting = match h.remove(&name) {
                    Some(Helper::Making(w)) => w,
                    _ => Vec::new(),
                };
                if let Some(c) = &made {
                    h.insert(name.clone(), Helper::Ready(c.clone()));
                }
                waiting
            });
            let view = made.and_then(|c| unsafe { c.CoreWebView2() }.ok());
            for f in waiting {
                f(view.clone());
            }
            Ok(())
        },
    ));
    // Never the shared profile in place of a named one: that is the
    // profile a split must not write.
    let asked = unsafe {
        if profile.is_empty() {
            env.CreateCoreWebView2Controller(park_hwnd(), &handler)
        } else {
            with_profile(env, profile, park_hwnd(), &handler)
        }
    };
    if let Err(e) = asked {
        eprintln!("horadric: cannot reach the cookies of browser profile {profile:?}: {e}");
        let waiting = HELPERS.with(|h| match h.borrow_mut().remove(profile) {
            Some(Helper::Making(w)) => w,
            _ => Vec::new(),
        });
        for f in waiting {
            f(None);
        }
    }
}

/// Closes a split profile's helper once no browser uses that profile.
fn drop_helper(profile: &str) {
    let used = WEBS.with(|w| {
        w.borrow()
            .values()
            .any(|web| web.profile.as_deref() == Some(profile))
    });
    if used || profile.is_empty() {
        return;
    }
    let gone = HELPERS.with(|h| {
        let mut h = h.borrow_mut();
        match h.get(profile) {
            Some(Helper::Ready(_)) => h.remove(profile),
            _ => None,
        }
    });
    if let Some(Helper::Ready(c)) = gone {
        shut(c);
    }
}

/// Deletes the WebView2 profile `profile` with its cookies and storage,
/// as its identity is deleted: a group made later with the same slug must
/// not start signed in as this one. Its open browsers move off it first.
pub fn delete_profile(profile: &str) {
    let users: Vec<String> = WEBS.with(|w| {
        w.borrow()
            .iter()
            .filter(|(_, web)| web.profile.as_deref() == Some(profile))
            .map(|(k, _)| k.clone())
            .collect()
    });
    for key in users {
        reprofile(&key);
    }
    COPIED.with(|c| c.borrow_mut().remove(profile));
    let Some(env) = ready_env() else {
        eprintln!("horadric: browser profile {profile} is kept, the browser is not running");
        return;
    };
    let name = profile.to_string();
    helper(&env, profile, move |view| {
        let deleted = match view {
            Some(v) => unsafe {
                v.cast::<ICoreWebView2_13>()
                    .and_then(|v| v.Profile())
                    .and_then(|p| p.cast::<ICoreWebView2Profile8>())
                    .and_then(|p| p.Delete())
            },
            None => Err(windows::Win32::Foundation::E_FAIL.into()),
        };
        if let Err(e) = deleted {
            eprintln!("horadric: cannot delete browser profile {name}: {e}");
        }
        // Deleting closes its WebViews, but this may be the helper's own
        // creation callback, which must not drop the last hold on it.
        let gone = HELPERS.with(|h| h.borrow_mut().remove(&name));
        if let Some(Helper::Ready(c)) = gone {
            shut(c);
        }
    });
}

/// A DevTools call on a helper, which no agent drives and nothing wakes.
fn cdp(
    view: &ICoreWebView2,
    method: &str,
    params: &str,
    done: impl FnOnce(Result<String, String>) + 'static,
) {
    let once = Rc::new(Cell::new(Some(done)));
    let answer = Rc::clone(&once);
    let handler =
        CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |result, json| {
            if let Some(done) = answer.take() {
                done(
                    result
                        .map(|()| json.clone())
                        .map_err(|e| devtools_error(&json, &e)),
                );
            }
            Ok(())
        }));
    let sent = unsafe {
        view.CallDevToolsProtocolMethod(&HSTRING::from(method), &HSTRING::from(params), &handler)
    };
    if let Err(e) = sent {
        if let Some(done) = once.take() {
            done(Err(e.to_string()));
        }
    }
}

/// Every call of `method` with each of `params`, then `done` with those
/// that went.
fn calls(
    view: &ICoreWebView2,
    method: &str,
    params: Vec<String>,
    done: impl FnOnce(Vec<String>) + 'static,
) {
    if params.is_empty() {
        return done(Vec::new());
    }
    let left = Rc::new(Cell::new(params.len()));
    let went = Rc::new(RefCell::new(Vec::new()));
    let done = Rc::new(Cell::new(Some(done)));
    for p in params {
        let (left, went, done) = (Rc::clone(&left), Rc::clone(&went), Rc::clone(&done));
        let sent = p.clone();
        cdp(view, method, &p, move |r| {
            if r.is_ok() {
                went.borrow_mut().push(sent);
            }
            left.set(left.get() - 1);
            if left.get() == 0 {
                if let Some(done) = done.take() {
                    done(std::mem::take(&mut *went.borrow_mut()));
                }
            }
        });
    }
}

/// Sets `cookies` in the profile of `view`, and says which it took: one
/// cookie the browser will not take fails the whole call, so then each
/// goes alone and only that one is lost.
fn set_all(
    view: &ICoreWebView2,
    cookies: Vec<serde_json::Value>,
    done: impl FnOnce(Vec<serde_json::Value>) + 'static,
) {
    if cookies.is_empty() {
        return done(Vec::new());
    }
    let (each, again) = (cookies.clone(), view.clone());
    cdp(
        view,
        "Network.setCookies",
        &split::set_params(cookies),
        move |r| {
            if r.is_ok() {
                return done(each);
            }
            let one = each
                .iter()
                .map(|c| split::set_params(vec![c.clone()]))
                .collect();
            calls(&again, "Network.setCookies", one, move |went| {
                let took = each
                    .into_iter()
                    .filter(|c| went.contains(&split::set_params(vec![c.clone()])))
                    .collect();
                done(took);
            });
        },
    );
}

fn delete_all(
    view: &ICoreWebView2,
    removals: Vec<serde_json::Value>,
    done: impl FnOnce() + 'static,
) {
    let params = removals.into_iter().map(|r| r.to_string()).collect();
    calls(view, "Network.deleteCookies", params, |_| done());
}

fn all_cookies(view: &ICoreWebView2, done: impl FnOnce(Option<Vec<serde_json::Value>>) + 'static) {
    cdp(view, "Network.getAllCookies", "{}", move |r| match r {
        Ok(answer) => done(Some(split::cookies(&answer))),
        Err(e) => {
            eprintln!("horadric: cannot read the browser's cookies: {e}");
            done(None)
        }
    });
}

/// Whether the tab `id` may be made now. A split browser's first tab
/// waits until the shared cookies are copied in, and starts that.
fn synced(env: &ICoreWebView2Environment, key: &str, id: u64) -> bool {
    let (go, start) = WEBS.with(|w| {
        let mut w = w.borrow_mut();
        let Some(web) = w.get_mut(key).filter(|web| web.split.is_some()) else {
            return (true, false);
        };
        match &mut web.sync {
            Sync::Done => (true, false),
            Sync::Copying(waiting) => {
                waiting.push(id);
                (false, false)
            }
            Sync::Before => {
                web.sync = Sync::Copying(vec![id]);
                (false, true)
            }
        }
    });
    if start {
        copy_in(env, key);
    }
    go
}

/// Copies the shared profile's cookies into the split browser's, with
/// what was queued for it: the cookies of sites given back go, the shared
/// copies of sites just split off go, and those the shared profile no
/// longer has follow it out. The browser is `Copying` meanwhile.
fn copy_in(env: &ICoreWebView2Environment, key: &str) {
    let state = WEBS.with(|w| {
        let mut w = w.borrow_mut();
        let web = w.get_mut(key)?;
        let queued = web.queued.take().unwrap_or_default();
        Some((web.profile.clone()?, web.split.clone()?, queued))
    });
    let owned = key.to_string();
    let Some((profile, kept_out, queued)) = state else {
        return copied(&owned);
    };
    let Queued {
        clear,
        split_now,
        after,
    } = queued;
    let finish = move |owned: &str| {
        copied(owned);
        for f in after {
            f();
        }
    };
    let env2 = env.clone();
    helper(env, "", move |shared| {
        let Some(shared) = shared else {
            return finish(&owned);
        };
        all_cookies(&shared, move |theirs| {
            let Some(theirs) = theirs else {
                return finish(&owned);
            };
            let name = profile.clone();
            helper(&env2, &name, move |own| {
                let Some(own) = own else {
                    return finish(&owned);
                };
                let target = own.clone();
                all_cookies(&own, move |mine| {
                    let mine = mine.unwrap_or_default();
                    let copied_before =
                        COPIED.with(|c| c.borrow().get(&profile).cloned().unwrap_or_default());
                    let mut gone = split::mirror(&mine, &theirs, &copied_before, &kept_out);
                    gone.extend(split::stale_copies(&mine, &theirs, &split_now));
                    gone.extend(split::removals(&mine, &clear));
                    let params = split::inherited(&theirs, &kept_out);
                    let then = target.clone();
                    delete_all(&target, gone, move || {
                        set_all(&then, params, move |took| {
                            // Only those it took: one refused is not
                            // the group's to follow out later.
                            COPIED.with(|c| {
                                c.borrow_mut().insert(profile, split::keys(&took));
                            });
                            finish(&owned);
                        });
                    });
                });
            });
        });
    });
}

/// A copy finished: the browser's tabs waiting on it are made, and a copy
/// queued meanwhile starts.
fn copied(key: &str) {
    let (waiting, again) = WEBS
        .with(|w| {
            let mut w = w.borrow_mut();
            let web = w.get_mut(key)?;
            let waiting = match std::mem::replace(&mut web.sync, Sync::Done) {
                Sync::Copying(waiting) => waiting,
                _ => Vec::new(),
            };
            Some((waiting, web.queued.is_some()))
        })
        .unwrap_or_default();
    if let Some(env) = ready_env() {
        for id in waiting {
            make_controller(&env, key, id);
        }
    }
    if again {
        refresh(key);
    }
}

/// Copies in again, now when the browser is idle, else once the copy
/// running ends; one not yet made takes it in its first copy.
fn refresh(key: &str) {
    queue(key, Queued::default());
}

fn queue(key: &str, more: Queued) {
    let split = WEBS.with(|w| w.borrow().get(key).is_some_and(|web| web.split.is_some()));
    if !split {
        // Nothing is copied, but the pages still load again.
        for f in more.after {
            f();
        }
        return;
    }
    let go = WEBS.with(|w| {
        let mut w = w.borrow_mut();
        let Some(web) = w.get_mut(key) else {
            return false;
        };
        let q = web.queued.get_or_insert_with(Queued::default);
        q.clear.extend(more.clear);
        q.split_now.extend(more.split_now);
        q.after.extend(more.after);
        if !matches!(web.sync, Sync::Done) {
            return false;
        }
        web.sync = Sync::Copying(Vec::new());
        true
    });
    if go {
        match ready_env() {
            Some(env) => copy_in(&env, key),
            None => copied(key),
        }
    }
}

/// Every open browser takes the sites its group splits now: one whose
/// profile changed moves to it, one whose sites changed takes the cookies
/// of the sites given back out and the shared copies of those split off,
/// copies in again and loads those sites' pages again. Queued behind a
/// copy already running, never dropped.
pub fn resplit() {
    let keys: Vec<String> = WEBS.with(|w| w.borrow().keys().cloned().collect());
    for key in keys {
        let Ok(profile) = crate::town::profile_for(&key) else {
            continue;
        };
        let same = WEBS.with(|w| {
            w.borrow()
                .get(&key)
                .is_some_and(|web| web.profile == profile)
        });
        if !same {
            reprofile(&key);
            continue;
        }
        let now = profile.as_ref().and_then(|_| crate::town::split_for(&key));
        let moved = WEBS.with(|w| {
            let mut w = w.borrow_mut();
            let web = w.get_mut(&key).filter(|web| web.split != now)?;
            let old = web.split.clone().unwrap_or_default();
            let new = now.clone().unwrap_or_default();
            let given_back: Vec<String> =
                old.iter().filter(|s| !new.contains(s)).cloned().collect();
            let split_now: Vec<String> = new.iter().filter(|s| !old.contains(s)).cloned().collect();
            web.split = now;
            Some((given_back, split_now))
        });
        let Some((clear, split_now)) = moved else {
            continue;
        };
        let owned = key.clone();
        let sites: Vec<String> = clear.iter().chain(&split_now).cloned().collect();
        queue(
            &key,
            Queued {
                clear,
                split_now,
                after: vec![Box::new(move || reload_sites(&owned, &sites))],
            },
        );
    }
}

/// Takes the cookies of `site` out of the split profile `profile` before
/// [`resplit`], for a group whose browser is not open: given back, all of
/// them, since a login of the group's left there would mix with the
/// shared one copied in; split off, the shared copies only.
pub fn clear_site(profile: &str, site: &str, given_back: bool) {
    let open = WEBS.with(|w| {
        w.borrow()
            .values()
            .any(|web| web.profile.as_deref() == Some(profile))
    });
    let Some(env) = ready_env().filter(|_| !open) else {
        return resplit();
    };
    let sites = vec![site.to_string()];
    let env2 = env.clone();
    let profile = profile.to_string();
    helper(&env, "", move |shared| {
        let after_shared = move |theirs: Vec<serde_json::Value>| {
            let name = profile.clone();
            helper(&env2, &profile, move |own| {
                let Some(own) = own else {
                    drop_helper(&name);
                    return resplit();
                };
                let target = own.clone();
                all_cookies(&own, move |mine| {
                    let mine = mine.unwrap_or_default();
                    let gone = match given_back {
                        true => split::removals(&mine, &sites),
                        false => split::stale_copies(&mine, &theirs, &sites),
                    };
                    delete_all(&target, gone, move || {
                        drop_helper(&name);
                        resplit();
                    });
                });
            });
        };
        match shared {
            Some(shared) => all_cookies(&shared, move |t| after_shared(t.unwrap_or_default())),
            None => after_shared(Vec::new()),
        }
    });
}

/// Loads again every tab of the project's browser on one of `sites`.
fn reload_sites(key: &str, sites: &[String]) {
    let views: Vec<ICoreWebView2> = WEBS.with(|w| {
        w.borrow()
            .get(key)
            .map(|web| {
                web.tabs
                    .iter()
                    .filter(|t| split::site_of(&t.url).is_some_and(|s| sites.contains(&s)))
                    .filter_map(|t| t.webview.clone())
                    .collect()
            })
            .unwrap_or_default()
    });
    for v in views {
        let _ = unsafe { v.Reload() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zoom_shows_as_a_percent_but_not_at_100() {
        assert_eq!(percent(1.0), None);
        assert_eq!(percent(1.0000001), None);
        assert_eq!(percent(1.25), Some(125));
        assert_eq!(percent(0.6667), Some(67));
    }

    #[test]
    fn a_zoom_step_goes_to_the_next_stop_and_stays_at_the_ends() {
        assert_eq!(zoom_step(1.0, FontStep::Bigger), 1.1);
        assert_eq!(zoom_step(1.0, FontStep::Smaller), 0.9);
        assert_eq!(zoom_step(1.1, FontStep::Smaller), 1.0);
        // A zoom between two stops, as the wheel leaves it.
        assert_eq!(zoom_step(1.2, FontStep::Bigger), 1.25);
        assert_eq!(zoom_step(1.2, FontStep::Smaller), 1.1);
        // What WebView2 hands back is not the stop to the last digit.
        assert_eq!(zoom_step(1.2500001, FontStep::Bigger), 1.5);
        assert_eq!(zoom_step(5.0, FontStep::Bigger), 5.0);
        assert_eq!(zoom_step(0.25, FontStep::Smaller), 0.25);
        assert_eq!(zoom_step(2.5, FontStep::Reset), 1.0);
    }

    #[test]
    fn a_browser_that_keeps_dying_is_started_twice_a_minute_and_no_more() {
        let start = Instant::now();
        let at = |secs: u64| start + Duration::from_secs(secs);
        let mut recent = Vec::new();
        assert!(may_rebuild(&mut recent, at(0)));
        assert!(may_rebuild(&mut recent, at(5)));
        assert!(!may_rebuild(&mut recent, at(10)));
        // Refused ones are not counted, so the wait is from the starts.
        assert!(!may_rebuild(&mut recent, at(59)));
        // The first start is a minute old: one more is allowed, not two.
        assert!(may_rebuild(&mut recent, at(61)));
        assert!(!may_rebuild(&mut recent, at(62)));
        // Crashes far apart are each mended.
        let mut recent = Vec::new();
        for n in 0..5 {
            assert!(may_rebuild(&mut recent, at(n * 40)));
        }
    }

    #[test]
    fn a_document_told_of_twice_counts_once() {
        let mut counted = None;
        // A navigation: its source changes, then its content loads.
        assert!(another_document(&mut counted, Some(7)));
        assert!(!another_document(&mut counted, Some(7)));
        // A reload changes no source, and is told of by its content only.
        assert!(another_document(&mut counted, Some(8)));
        // Back to a kept page: a source and no content.
        assert!(another_document(&mut counted, Some(9)));
        assert!(another_document(&mut counted, Some(10)));
        assert!(!another_document(&mut counted, Some(10)));
        // One that names no navigation counts every time.
        assert!(another_document(&mut counted, None));
        assert!(another_document(&mut counted, None));
        assert!(another_document(&mut counted, Some(10)));
    }

    #[test]
    fn only_the_leave_site_dialog_is_answered() {
        assert!(asks_to_leave(
            r#"{"url":"https://x","message":"","type":"beforeunload","hasBrowserHandler":true}"#
        ));
        assert!(!asks_to_leave(r#"{"message":"Sure?","type":"confirm"}"#));
        assert!(!asks_to_leave(r#"{"type":"alert"}"#));
        assert!(!asks_to_leave("not json"));
    }

    #[test]
    fn browser_keys_work_the_tabs() {
        let k = |c: u8| VIRTUAL_KEY(c as u16);
        assert_eq!(tab_key(k(b'T'), true, false, false), Some(TabStep::New));
        assert_eq!(
            tab_key(k(b'W'), true, false, false),
            Some(TabStep::Close(None))
        );
        assert_eq!(tab_key(VK_TAB, true, false, false), Some(TabStep::Next));
        assert_eq!(tab_key(VK_TAB, true, true, false), Some(TabStep::Previous));
        assert_eq!(tab_key(VK_NEXT, true, false, false), Some(TabStep::Next));
        assert_eq!(
            tab_key(VK_PRIOR, true, false, false),
            Some(TabStep::Previous)
        );
        assert_eq!(
            tab_key(k(b'1'), true, false, false),
            Some(TabStep::Select(0))
        );
        assert_eq!(
            tab_key(k(b'9'), true, false, false),
            Some(TabStep::Select(usize::MAX))
        );
        // Ctrl+Shift+T is a terminal, plain T is typing.
        assert_eq!(tab_key(k(b'T'), true, true, false), None);
        assert_eq!(tab_key(k(b'T'), false, false, false), None);
        assert_eq!(tab_key(k(b'W'), true, false, true), None);
    }
}
