//! The Settings window: every setting of the app in one place, sections
//! down the left and the rows of the one picked on the right. Each row
//! says in a line under its name what it does, so a themed name never
//! stands alone (docs/plan/tray-and-settings.md).
//!
//! A window of its own that closes, not a tile in the columns: settings
//! are visited, not watched. Drawn like the usage window, its lists drop
//! the same list. There is no Save button. A row changes the setting the
//! moment it is clicked or picked, as the tray's lines used to, so the
//! window and the app never disagree. The app owns the values and hands
//! them in again after every change.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::atomic::{AtomicIsize, Ordering};

use crate::backup::config::To;
use horadric_core::saved::Discord;
use horadric_core::{Defaults, Setting};
use windows::core::{w, Result, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    DWM_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, InvalidateRect, MonitorFromPoint, ScreenToClient, ValidateRect, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    VIRTUAL_KEY, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_INSERT,
    VK_LEFT, VK_LWIN, VK_MENU, VK_RETURN, VK_RIGHT, VK_RWIN, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos,
    GetForegroundWindow, GetWindowLongPtrW, GetWindowRect, IsIconic, LoadCursorW, PostMessageW,
    RegisterClassW, SendMessageW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos,
    SetWindowsHookExW, ShowWindow, UnhookWindowsHookEx, CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW,
    GWLP_USERDATA, HHOOK, HICON, HTCAPTION, HTCLIENT, ICON_BIG, ICON_SMALL, IDC_ARROW,
    KBDLLHOOKSTRUCT, MINMAXINFO, SWP_NOACTIVATE, SWP_NOZORDER, SW_RESTORE, SW_SHOW, WH_KEYBOARD_LL,
    WM_ACTIVATE, WM_APP, WM_CAPTURECHANGED, WM_CHAR, WM_CLOSE, WM_DPICHANGED, WM_ERASEBKGND,
    WM_GETMINMAXINFO, WM_KEYDOWN, WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_NCCALCSIZE, WM_NCCREATE, WM_NCDESTROY, WM_NCHITTEST, WM_PAINT, WM_SETICON,
    WM_SIZE, WM_SYSCHAR, WM_SYSKEYDOWN, WM_SYSKEYUP, WNDCLASSW, WS_EX_APPWINDOW, WS_MINIMIZEBOX,
    WS_POPUP, WS_SYSMENU, WS_THICKFRAME,
};

use crate::app::{self, Input};
use crate::backdrop;
use crate::hotkey::{self, Action, Mods, Press};
use crate::layout::{self, RowKind, RowShape, SettingsHit, SettingsLayout};
use crate::render::{self, FieldLook, SettingsLook, SettingsScene, Target};
use crate::theme::Theme;
use crate::vault::settings::{self as vault, After, Row as VaultRow};
use crate::window::Shared;

pub(crate) const CLASS: PCWSTR = w!("HoradricSettings");
/// The windows crate files this under `Win32_UI_Controls`.
const WM_MOUSELEAVE: u32 = 0x02A3;

/// The window's sections, in the order they stand down the left.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Section {
    #[default]
    General,
    Appearance,
    Sessions,
    Projects,
    /// The towns, each with its own login and browser if it asks.
    Towns,
    /// Whose git and logins a project's sessions get.
    Identities,
    /// The secrets and web logins a project's sessions use, never read.
    Secrets,
    Keys,
    Dictation,
    /// The helper on the human's own screen, and its voice.
    Hireling,
    Memory,
    Backup,
    About,
}

impl Section {
    /// Most used first, About last, as Windows' own Settings has it.
    pub const ALL: [Section; 13] = [
        Section::General,
        Section::Appearance,
        Section::Sessions,
        Section::Projects,
        Section::Towns,
        Section::Identities,
        Section::Secrets,
        Section::Keys,
        Section::Dictation,
        Section::Hireling,
        Section::Memory,
        Section::Backup,
        Section::About,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Section::General => "General",
            Section::Appearance => "Appearance",
            Section::Sessions => "Sessions",
            Section::Projects => "Projects",
            Section::Towns => "Towns",
            Section::Identities => "Identities",
            Section::Secrets => "Secrets",
            Section::Keys => "Keys",
            Section::Dictation => "Dictation",
            Section::Hireling => "Hireling",
            Section::Memory => "Memory",
            Section::Backup => "Backup",
            Section::About => "About",
        }
    }
}

/// One setting the window shows, which is what a click on its row or a
/// pick from its list changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Theme,
    Font,
    Screen,
    /// A row of the Towns section, which takes its clicks itself.
    Town(crate::town_settings::Row),
    /// Whether anything moves.
    Animations,
    Notify,
    Sounds,
    /// What Ctrl+Space dictation listens to.
    Microphone,
    /// The Whisper model dictation listens with.
    DictationModel,
    /// The language a multilingual model hears.
    DictationLanguage,
    /// Parakeet or Whisper for English.
    DictationEngine,
    /// Whether dictation is written as English whatever is spoken.
    TranslateDictation,
    /// Opens the words dictation should know.
    DictationWords,
    /// Whether Haiku tidies what was dictated.
    TidyDictation,
    /// Whether the companion follows the work in other programs.
    Companion,
    /// The model the Hireling's talker runs on.
    HirelingTalker,
    /// The model of the doer it hands hard tasks to.
    HirelingDoer,
    /// Whether the Hireling speaks its answers.
    Voice,
    /// What makes the voice: Phonon or Windows.
    VoiceEngine,
    /// Which of Phonon's or Windows' voices it speaks with.
    VoiceName,
    /// How fast it speaks.
    VoiceSpeed,
    /// Whether the Hireling works in programs that run as administrator.
    HirelingElevated,
    /// Whether the Hireling's actions land at once, with no glide.
    HirelingInstant,
    /// Whether fog drifts round the Hireling's cube.
    HirelingFog,
    /// Whether the Hireling's cube is the flat one, not the real stone.
    HirelingSimpleCube,
    /// Whether the Hireling is the band at the screen's edge, not the cube.
    HirelingEdge,
    /// How long the Hireling waits before it answers.
    HirelingPause,
    /// Push to talk or the open microphone.
    HirelingTalkMode,
    /// A talk key, 0 or 1: a click waits for the key or button pressed.
    HirelingTalkKey(usize),
    /// A default for the sessions Horadric starts, the same value the
    /// usage window's rows show.
    Default(Setting),
    /// Whether Horadric picks a local model for small work by itself, the
    /// same choice as the usage window's row.
    LocalModels,
    /// Whether a usage limit switches to the account with the most left.
    SwitchAccounts,
    /// Whether new Claude sessions open in a terminal, not a chat.
    TerminalSessions,
    Autostart,
    /// "Open in Horadric" on folders in Explorer.
    Explorer,
    /// Look for a newer release now, or install the one found.
    Updates,
    Version,
    Discord,
    /// Whether recall looks in other projects' memory too.
    Recall,
    /// Where the memory is backed up to, from Off to a folder.
    BackupTo,
    /// Signs in or out of the Google account the backup uses.
    BackupAccount,
    /// The folder a backup to a folder goes in.
    BackupFolder,
    BackupPassphrase,
    BackupLast,
    BackupNow,
    BackupRestore,
    /// Whether recall's answers are written in the Horadrim's tongue.
    Horadrim,
    /// Whether a click on a stone asks before it casts.
    Ask,
    /// Brings back every built in stone put away.
    Hidden,
    /// The tongue's sigils in the project shown, only said.
    Lexicon,
    /// Which project the rows below it are about.
    Project,
    Colour,
    WorkMode,
    Hosts,
    AddHost,
    Drive,
    ShipsPublic,
    /// Whether files its sessions write open in the Forge by themselves.
    Forge,
    /// A global shortcut: a click listens for its new chord.
    Key(Action),
    /// What the Keys section has to say: how to set one, or why the last
    /// try did not take.
    KeysNote,
    /// A row of the Vault's: a project's identity, its secrets and web
    /// logins, and the identities. The window takes its clicks itself.
    Vault(crate::vault::settings::Row),
}

impl Field {
    /// The line under the row's name saying what it does, "" for rows
    /// whose name says it all.
    pub fn help(self) -> &'static str {
        match self {
            Field::Theme => "The colours of the tiles, the terminal and every window",
            Field::Font => "The typeface terminals and a Folio's code are drawn in",
            Field::Screen => "The monitor the tiles stand on",
            Field::Town(row) => crate::town_settings::help(row),
            Field::Animations => "Runes, breathing lights and moving tiles",
            Field::Notify => "A Windows notification when a session needs you",
            Field::Sounds => "A soft sound when a turn finishes or work lands",
            Field::Microphone => "What dictation listens to",
            Field::DictationModel => "Larger ones hear better and take longer",
            Field::DictationLanguage => "What you speak, for a model that hears any language",
            Field::DictationEngine => "Parakeet hears English best and quickest; Danish stays on Whisper",
            Field::TranslateDictation => "Speak any language, get English typed; uses the small any-language model",
            Field::DictationWords => "Names it mishears, and what you meant",
            Field::TidyDictation => "Haiku drops the ums and carries out \"scratch that\"",
            Field::Companion => {
                "Follows what you work on in other programs, kept on this PC for seven days"
            }
            Field::Default(Setting::Model) => "The model new sessions start on",
            Field::Default(Setting::Effort) => "How long new sessions think before they answer",
            Field::LocalModels => "Auto gives small jobs and simple quests to the model on this PC when that fits",
            Field::Default(Setting::Permissions) => "What new sessions may do without asking",
            Field::Default(Setting::Workflow) => "The model of the agents a workflow starts",
            Field::HirelingTalker => "Answers you and does the quick things; from its next start",
            Field::HirelingDoer => "Takes the tasks of many steps; from the next task",
            Field::Voice => "Says its answers aloud; the orb has the same switch",
            Field::VoiceEngine => "Phonon sounds natural and speaks English; Danish is Windows'",
            Field::VoiceName => "Phonon's voices, or Windows' own when Windows speaks",
            Field::VoiceSpeed => "How fast it speaks",
            Field::HirelingElevated => {
                "Through Horadric's helper, whose own watch stops it; Windows' own question stays yours"
            }
            Field::HirelingInstant => {
                "Clicks land at once, with no glide; your touch, Esc twice and the chord stop it"
            }
            Field::HirelingFog => "Soft fog round the cube; still while muted or saving battery",
            Field::HirelingSimpleCube => {
                "The flat cube in place of the carved stone; it is also used while saving battery"
            }
            Field::HirelingEdge => {
                "A black band along the top of the screen in place of the cube; it takes no clicks"
            }
            Field::HirelingPause => "With the open mic: how long a pause it takes for done",
            Field::HirelingTalkMode => "Hold a key to talk, or it hears every sentence while the cube is up",
            Field::HirelingTalkKey(_) => {
                "Held, it hears you; games do not see it. Not in programs run as administrator"
            }
            Field::SwitchAccounts => "At a usage limit, go on with the account most left",
            Field::TerminalSessions => "The Claude CLI in place of a chat window",
            Field::Autostart => "Open Horadric when you sign in to Windows",
            Field::Explorer => "Adds it to a folder's right-click menu",
            Field::Updates => "Horadric also looks by itself now and then",
            Field::Discord => "What your Discord status shows of your work",
            Field::Recall => "Memory looks in your other projects' notes too",
            Field::BackupTo => "Encrypted copies of the memory, kept off this PC",
            Field::BackupAccount => "The Google Drive the backup goes to",
            Field::BackupFolder => "The folder the backup goes to",
            Field::BackupPassphrase => "Without it the backup cannot be read",
            Field::BackupRestore => "Puts back the memory from the last backup",
            Field::Horadrim => "Short sigils for long names in recall, fewer tokens",
            Field::Ask => "Runetome: a click on a stone asks before it runs",
            Field::Hidden => "Runetome's own stones you put away",
            Field::Project => "Which project the settings below are for",
            Field::Colour => "Its tiles' colour",
            Field::WorkMode => "A branch and worktree per session, or all on main",
            Field::Hosts => "Machines its sessions can run on",
            Field::AddHost => "Another machine to reach over ssh",
            Field::Drive => "Warriv works its quest log while you are away",
            Field::ShipsPublic => "Warriv may also cut a public release",
            Field::Forge => "Pages, documents and pictures a session writes open beside it",
            Field::Key(Action::Next) => "Jumps to the session waiting longest",
            Field::Key(Action::Listen) => "What happened while you were away",
            Field::Key(Action::Stop) => "Stops Warriv in every project at once",
            Field::Key(Action::Account) => "The accounts to switch to",
            Field::Key(Action::Dictate) => "Talk into a session or chat, tap or hold",
            Field::Key(Action::DictateAnywhere) => "Talk into the program you are in, tap or hold",
            Field::Key(Action::Toggle) => "Puts the terminal and tiles away, or brings them back",
            Field::Key(Action::CompanionTakeOver) => {
                "Say what to do with what you are working on, tap or hold"
            }
            Field::Key(Action::CompanionType) => "Types its answer where your cursor is",
            Field::Key(Action::CompanionPause) => "Stops it watching, or lets it watch again",
            Field::Key(Action::Hireling) => {
                "Puts the helper on your screen up; again to type to it, once more away"
            }
            Field::Key(Action::HirelingMute) => "Mutes the helper or lets it hear again, as a click on its cube does",
            Field::Key(Action::HirelingHush) => {
                "Cuts what it is saying; when it says nothing, stops what it is doing"
            }
            Field::Vault(row) => crate::vault::settings::help(row),
            _ => "",
        }
    }

    /// A row of the Backup section that asks something before it acts.
    pub fn asks_backup(self) -> bool {
        matches!(
            self,
            Field::BackupFolder | Field::BackupPassphrase | Field::BackupRestore
        )
    }
}

/// What a row does when clicked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    /// Drops a list to pick from.
    List,
    /// Turns on or off, and shows which it is.
    Switch(bool),
    /// Does something once.
    Button,
    /// Only says, a click does nothing.
    Fixed,
    /// A line of help across the row, no label.
    Note,
    /// What is wrong, said across the row in the colour of an error.
    Error,
    /// A group's heading, open or folded: a click folds or unfolds it.
    Fold(bool),
    /// An item a click opens under itself, open or not.
    Item(bool),
    /// A field typed into in place. A secret's is drawn as dots unless
    /// shown, with a key at its end to show it.
    Input { secret: bool, shown: bool },
    /// Buttons side by side, named by the line's parts, after its words.
    Buttons,
    /// The parts as one picker, the one at this place picked.
    Segments(usize),
    /// A line of words, the value under the label, with one button at its
    /// end.
    Removable,
}

/// A row as the window shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub field: Field,
    pub label: Cow<'static, str>,
    pub value: String,
    pub control: Control,
    /// What it does, under its name.
    pub help: &'static str,
    /// The buttons of a row that has several, by name.
    pub parts: Vec<String>,
    /// Inside the item opened above it: set in, on a shade.
    pub nested: bool,
}

impl Line {
    /// How tall its row stands: a note is one line, a row with help two.
    pub fn height(&self) -> f32 {
        match self.control {
            Control::Note => 30.0,
            Control::Error => 26.0,
            Control::Fold(_) => 36.0,
            Control::Item(_) => 38.0,
            Control::Input { .. } => 44.0,
            Control::Buttons | Control::Segments(_) => 42.0,
            Control::Removable => 46.0,
            _ if self.help.is_empty() => 38.0,
            _ => 52.0,
        }
    }

    /// How many places the keyboard can stop at in it: none in a row that
    /// only says, one a button, and in a field the field and its show key.
    pub fn stops(&self) -> usize {
        match self.control {
            Control::Fixed | Control::Note | Control::Error => 0,
            Control::Input { secret, .. } => 1 + usize::from(secret),
            Control::Buttons | Control::Segments(_) | Control::Removable => self.parts.len(),
            _ => 1,
        }
    }

    /// Clicked in parts, not as a whole.
    pub fn in_parts(&self) -> bool {
        matches!(
            self.control,
            Control::Input { .. } | Control::Buttons | Control::Segments(_) | Control::Removable
        )
    }

    /// Its shape, for the layout.
    pub fn shape(&self) -> RowShape {
        let n = self.parts.len();
        let kind = match self.control {
            Control::Input { secret, .. } => RowKind::Field { eye: secret },
            Control::Buttons => RowKind::Buttons {
                n,
                text: !self.label.is_empty() || !self.value.is_empty(),
                joined: false,
            },
            Control::Segments(_) => RowKind::Buttons {
                n,
                text: true,
                joined: true,
            },
            Control::Removable => RowKind::Trailing,
            _ => RowKind::Plain,
        };
        RowShape {
            h: self.height(),
            kind,
            indent: self.nested,
        }
    }
}

/// A place the keyboard can be: a row, by what it is about, and which of
/// its parts. By field, not by place, so it stays on its row when rows
/// above it come and go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stop {
    pub field: Field,
    pub part: usize,
}

/// Every stop of `rows` in order, with the row it is on.
fn stops(rows: &[Line]) -> Vec<(usize, Stop)> {
    rows.iter()
        .enumerate()
        .flat_map(|(i, l)| {
            (0..l.stops()).map(move |part| {
                (
                    i,
                    Stop {
                        field: l.field,
                        part,
                    },
                )
            })
        })
        .collect()
}

/// The row `stop` is on among `rows`, None when it is gone.
fn stop_row(rows: &[Line], stop: Stop) -> Option<usize> {
    stops(rows)
        .into_iter()
        .find(|(_, s)| *s == stop)
        .map(|(i, _)| i)
}

/// The settings as the app has them now, which is all the window shows.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Values {
    pub theme: Theme,
    pub font: String,
    /// The screens' names in the order offered, and the one the tiles
    /// stand on.
    pub screens: Vec<String>,
    pub screen: Option<usize>,
    pub notify: bool,
    pub sounds: bool,
    /// The microphone dictation listens to, by name.
    pub microphone: String,
    /// The model dictation listens with, by its label.
    pub dictation_model: String,
    /// The language it hears, by name.
    pub dictation_language: String,
    /// The engine for English, by its label.
    pub dictation_engine: String,
    /// Dictation is written as English whatever is spoken.
    pub translate: bool,
    /// Haiku tidies what was dictated before it is typed.
    pub tidy: bool,
    /// The companion follows the work in other programs.
    pub companion: bool,
    /// The towns, as their rows show them.
    pub towns: Vec<crate::town_settings::View>,
    pub animations: bool,
    /// What the sessions Horadric starts get.
    pub defaults: Defaults,
    /// Whose model new sessions start on: Claude's default above, or a
    /// local one in its place.
    pub starts_on: crate::model_list::StartsOn,
    /// What the "Local models" row says, None where it has no place.
    pub local_models: Option<String>,
    /// Claude Code switches account by itself when one runs out.
    pub switch_accounts: bool,
    /// New Claude sessions open in a terminal, not as a Folio, a chat.
    pub terminal_sessions: bool,
    /// None where the switch is not offered, a dev instance.
    pub autostart: Option<bool>,
    /// The same for "Open in Horadric" in Explorer.
    pub explorer: Option<bool>,
    pub discord: Discord,
    pub recall_across: bool,
    pub backup: Backup,
    pub scroll: Scroll,
    /// A newer release a check found.
    pub update: Option<String>,
    pub checking: bool,
    pub version: String,
    pub ask: bool,
    /// How many built in stones are put away.
    pub hidden: usize,
    /// The global shortcuts in [`Action::ALL`]'s order.
    pub keys: [Key; hotkey::COUNT],
    /// The shortcut whose new chord the window waits for.
    pub listening: Option<Action>,
    /// Why the last chord pressed did not take, until the next try.
    pub keys_note: Option<String>,
    /// Every project's name, in the order offered.
    pub projects: Vec<String>,
    /// The one picked, None when there are none.
    pub project: Option<Project>,
    pub hireling: Hireling,
}

/// What the Hireling section shows.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Hireling {
    /// The talker's and the doer's models, by their labels.
    pub talker: String,
    pub doer: String,
    pub voice: bool,
    /// What makes the voice, the voice it speaks with, and how fast, by
    /// their labels.
    pub engine: String,
    pub voice_name: String,
    pub speed: String,
    pub elevated: bool,
    pub instant: bool,
    /// Fog round the cube.
    pub fog: bool,
    /// The flat cube in place of the real stone.
    pub simple: bool,
    /// The band at the screen's edge in place of the cube.
    pub edge: bool,
    /// How long it waits before it answers, by its label.
    pub pause: String,
    /// Push to talk or open mic, by its label.
    pub talk_mode: String,
    /// The two talk keys' names, None for a slot with none.
    pub talk_keys: [Option<String>; 2],
    /// The talk key slot waiting for a key, if one is.
    pub capturing: Option<usize>,
    /// Why the last key pressed for a slot was not taken, and the slot.
    pub talk_note: Option<(usize, String)>,
}

/// What the Backup section shows of the memory's backup.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Backup {
    pub to: To,
    /// The signed in Google account's email.
    pub account: Option<String>,
    pub folder: Option<String>,
    /// A passphrase is kept in Credential Manager.
    pub passphrase: bool,
    /// How the last backup went, worded: when, how much, or what failed.
    pub last: String,
    pub failed: bool,
    /// What is being done now, which holds the buttons back.
    pub busy: Option<String>,
}

/// What the Scroll section reads of the tongue.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Scroll {
    /// The tongue is turned off.
    pub off: bool,
    /// The project whose Lexicon this is, "" when none is picked.
    pub project: String,
    /// Sigils in use, and the most used few: sigil, name, uses.
    pub sigils: usize,
    pub top: Vec<(String, String, u64)>,
    /// Tokens saved this week in this project.
    pub saved: i64,
}

/// `n` with a comma between thousands.
fn thousands(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0 {
        out.insert(0, '-');
    }
    out
}

/// The settings of the project the Projects section shows.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Project {
    /// Its place in [`Values::projects`].
    pub index: usize,
    /// Its folder key, which the Vault's rows read its identity and
    /// secrets by.
    pub key: String,
    pub colour: String,
    /// Whether each session gets a worktree of its own, None outside a
    /// repository, where there is no choice.
    pub branches: Option<bool>,
    pub hosts: Vec<String>,
    /// Whether it has a quest log, without which Warriv has nothing to
    /// drive.
    pub log: bool,
    /// Whether Warriv drives it, and if so whether it ships public.
    pub drive: Option<bool>,
    /// Shipping held until a fix lands.
    pub held: bool,
    /// Whether files its sessions write open in the Forge by themselves.
    pub forge: bool,
}

/// The rows the Projects section has with a project picked, which the
/// window is sized for even before there is one.
const PROJECT_ROWS: usize = 8;

/// The project's hosts in a row's room: a few by name, the rest counted.
fn hosts_line(hosts: &[String]) -> String {
    match hosts {
        [] => "None".into(),
        [a] => a.clone(),
        [a, b] => format!("{a}, {b}"),
        [a, b, rest @ ..] => format!("{a}, {b} and {} more", rest.len()),
    }
}

/// A global shortcut as the app has it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Key {
    /// Its chord's name, "Ctrl+Alt+Space".
    pub chord: String,
    /// Registered. False when another program holds the chord.
    pub live: bool,
}

/// The Keys section's note, given the shortcuts in `v`.
fn keys_note(v: &Values) -> String {
    if let Some(note) = &v.keys_note {
        return note.clone();
    }
    if v.listening.is_some() {
        return "Esc keeps it, Backspace puts back the default".to_string();
    }
    match v.keys.iter().find(|k| !k.live) {
        Some(k) => format!("{} is taken by another program", k.chord),
        None => "Click a shortcut, then press its new keys".to_string(),
    }
}

/// The rows of `section`, given the settings in `v`.
pub fn lines(section: Section, v: &Values) -> Vec<Line> {
    let line = |field: Field, label: &'static str, value: &str, control| Line {
        field,
        label: label.into(),
        value: value.to_string(),
        control,
        help: field.help(),
        parts: Vec::new(),
        nested: false,
    };
    let switch = |on: bool| (if on { "On" } else { "Off" }, Control::Switch(on));
    match section {
        Section::Appearance => {
            let screen = v.screen.and_then(|i| v.screens.get(i));
            let (name, control) = match (screen, v.screens.len()) {
                (Some(s), n) if n > 1 => (s.as_str(), Control::List),
                (Some(s), _) => (s.as_str(), Control::Fixed),
                (None, _) => ("Primary", Control::Fixed),
            };
            let (moves, m) = switch(v.animations);
            vec![
                line(Field::Theme, "Theme", v.theme.label(), Control::List),
                line(Field::Font, "Code font", &v.font, Control::List),
                line(Field::Screen, "Tiles on screen", name, control),
                line(Field::Animations, "Animations", moves, m),
            ]
        }
        Section::General => {
            let shown = |field, label, on: Option<bool>| match on {
                Some(on) => {
                    let (word, c) = switch(on);
                    line(field, label, word, c)
                }
                None => line(field, label, "Not in a dev instance", Control::Fixed),
            };
            let (notify, n) = switch(v.notify);
            let (sounds, s) = switch(v.sounds);
            let (companion, c) = switch(v.companion);
            vec![
                shown(Field::Autostart, "Start with Windows", v.autostart),
                shown(Field::Explorer, "Open in Horadric in Explorer", v.explorer),
                line(Field::Notify, "Notify when a session waits", notify, n),
                line(Field::Sounds, "Loot sounds", sounds, s),
                line(
                    Field::Discord,
                    "Show on Discord",
                    v.discord.label(),
                    Control::List,
                ),
                line(Field::Companion, "Companion", companion, c),
            ]
        }
        Section::Dictation => {
            let (tidy, t) = switch(v.tidy);
            let (translate, tr) = switch(v.translate);
            vec![
                line(
                    Field::Microphone,
                    "Microphone",
                    &v.microphone,
                    Control::List,
                ),
                line(
                    Field::DictationEngine,
                    "Engine",
                    &v.dictation_engine,
                    Control::List,
                ),
                line(
                    Field::DictationModel,
                    "Model",
                    &v.dictation_model,
                    Control::List,
                ),
                line(
                    Field::DictationLanguage,
                    "Language",
                    &v.dictation_language,
                    Control::List,
                ),
                line(
                    Field::TranslateDictation,
                    "Translate to English",
                    translate,
                    tr,
                ),
                line(
                    Field::DictationWords,
                    "Words it should know",
                    "Edit",
                    Control::Button,
                ),
                line(Field::TidyDictation, "Tidy with Haiku", tidy, t),
            ]
        }
        Section::Sessions => {
            let mut rows: Vec<Line> = Setting::ALL
                .iter()
                .chain([&Setting::Workflow])
                .map(|s| {
                    let value = v.starts_on.value(*s, s.name_of(v.defaults.get(*s)));
                    line(Field::Default(*s), s.label(), &value, Control::List)
                })
                .collect();
            if let Some(value) = &v.local_models {
                let after = Field::Default(Setting::Effort);
                let at = rows.iter().position(|l| l.field == after);
                rows.insert(
                    at.map_or(0, |i| i + 1),
                    line(Field::LocalModels, "Local models", value, Control::List),
                );
            }
            let (word, c) = switch(v.switch_accounts);
            rows.push(line(
                Field::SwitchAccounts,
                "Switch account when one runs out",
                word,
                c,
            ));
            let (word, c) = switch(v.terminal_sessions);
            rows.push(line(
                Field::TerminalSessions,
                "New Claude sessions open in a terminal",
                word,
                c,
            ));
            rows
        }
        Section::Keys => {
            let mut rows: Vec<Line> = Action::ALL
                .iter()
                .map(|a| {
                    let k = &v.keys[a.index()];
                    let value = if v.listening == Some(*a) {
                        "Press the keys\u{2026}".to_string()
                    } else if k.live {
                        k.chord.clone()
                    } else {
                        format!("{}, taken", k.chord)
                    };
                    line(Field::Key(*a), a.label(), &value, Control::Button)
                })
                .collect();
            rows.push(line(Field::KeysNote, "", &keys_note(v), Control::Note));
            rows
        }
        Section::Backup => backup_lines(&v.backup),
        Section::Hireling => {
            let h = &v.hireling;
            let (voice, vc) = switch(h.voice);
            let (elevated, ec) = switch(h.elevated);
            let (instant, ic) = switch(h.instant);
            let (fog, fc) = switch(h.fog);
            let (simple, sc) = switch(h.simple);
            let (edge, dc) = switch(h.edge);
            let talk_key = |slot: usize, label: &'static str| {
                let capturing = h.capturing == Some(slot);
                let value = match (&h.talk_note, &h.talk_keys[slot]) {
                    // Held so far, while it is held.
                    (Some((s, held)), _) if capturing && *s == slot => held.clone(),
                    _ if capturing => "Hold a key, a button or a combo\u{2026}".to_string(),
                    (Some((s, note)), _) if *s == slot => note.clone(),
                    (_, Some(name)) => name.clone(),
                    (_, None) => "None".to_string(),
                };
                let l = line(Field::HirelingTalkKey(slot), label, &value, Control::Button);
                match capturing {
                    true => Line {
                        help: "Let go to take it. Esc keeps it, Backspace clears it",
                        ..l
                    },
                    false => l,
                }
            };
            vec![
                line(
                    Field::HirelingTalkMode,
                    "Talk with",
                    &h.talk_mode,
                    Control::List,
                ),
                talk_key(0, "Talk key 1"),
                talk_key(1, "Talk key 2"),
                line(
                    Field::HirelingTalker,
                    "Talker's model",
                    &h.talker,
                    Control::List,
                ),
                line(Field::HirelingDoer, "Doer's model", &h.doer, Control::List),
                line(Field::Voice, "Voice", voice, vc),
                line(Field::VoiceEngine, "Engine", &h.engine, Control::List),
                line(
                    Field::VoiceName,
                    "Speaks with",
                    &h.voice_name,
                    Control::List,
                ),
                line(Field::VoiceSpeed, "Speed", &h.speed, Control::List),
                line(
                    Field::HirelingElevated,
                    "Work in programs running as administrator",
                    elevated,
                    ec,
                ),
                line(Field::HirelingFog, "Fog round the cube", fog, fc),
                line(Field::HirelingSimpleCube, "Simple cube", simple, sc),
                line(Field::HirelingEdge, "At the screen's edge", edge, dc),
                line(Field::HirelingInstant, "Instant actions", instant, ic),
                line(
                    Field::HirelingPause,
                    "Wait before answering",
                    &h.pause,
                    Control::List,
                ),
            ]
        }
        Section::Memory => {
            let sc = &v.scroll;
            let (across, a) = switch(v.recall_across);
            let (tongue, t) = switch(!sc.off);
            let (ask, k) = switch(v.ask);
            let lexicon = match (sc.project.as_str(), sc.sigils) {
                ("", _) => "No project".to_string(),
                (p, 0) => format!("{p}, no sigils yet"),
                (p, n) => format!("{p}, {n} sigils"),
            };
            let hidden = match v.hidden {
                0 => line(Field::Hidden, "Stones put away", "None", Control::Fixed),
                n => line(
                    Field::Hidden,
                    "Stones put away",
                    &format!("{n}, bring back"),
                    Control::Button,
                ),
            };
            vec![
                line(Field::Recall, "Recall across projects", across, a),
                line(Field::Horadrim, "The tongue", tongue, t),
                Line {
                    help: "The sigils the tongue has bound in this project",
                    ..line(Field::Lexicon, "Lexicon", &lexicon, Control::Fixed)
                },
                Line {
                    help: "Tokens the tongue kept out of turns",
                    ..line(
                        Field::Version,
                        "Saved this week",
                        &format!("{} tokens", thousands(sc.saved)),
                        Control::Fixed,
                    )
                },
                line(Field::Ask, "Ask before a click casts", ask, k),
                hidden,
            ]
        }
        Section::About => {
            let updates = match (&v.update, v.checking) {
                (Some(version), _) => format!("Update to {version}"),
                (None, true) => "Checking\u{2026}".to_string(),
                (None, false) => "Check now".to_string(),
            };
            let control = if v.checking && v.update.is_none() {
                Control::Fixed
            } else {
                Control::Button
            };
            vec![
                line(Field::Version, "Version", &v.version, Control::Fixed),
                line(Field::Updates, "Updates", &updates, control),
            ]
        }
        Section::Projects => {
            let Some(p) = &v.project else {
                return vec![line(
                    Field::Project,
                    "Project",
                    "None opened yet",
                    Control::Fixed,
                )];
            };
            let name = v.projects.get(p.index).map_or("", String::as_str);
            let mode = match p.branches {
                Some(on) => {
                    let word = if on { "Branch per session" } else { "Trunk" };
                    line(Field::WorkMode, "Work mode", word, Control::List)
                }
                None => line(
                    Field::WorkMode,
                    "Work mode",
                    "Not a git repository",
                    Control::Fixed,
                ),
            };
            let drive = match (p.drive, p.log) {
                (Some(_), _) if p.held => line(
                    Field::Drive,
                    "Warriv drives",
                    "On, shipping held",
                    Control::Switch(true),
                ),
                (None, false) => line(
                    Field::Drive,
                    "Warriv drives",
                    "Needs a quest log",
                    Control::Fixed,
                ),
                (on, _) => {
                    let (word, c) = switch(on.is_some());
                    line(Field::Drive, "Warriv drives", word, c)
                }
            };
            let public = match p.drive {
                Some(on) => {
                    let (word, c) = switch(on);
                    line(Field::ShipsPublic, "And ships public", word, c)
                }
                None => line(
                    Field::ShipsPublic,
                    "And ships public",
                    "Only while Warriv drives",
                    Control::Fixed,
                ),
            };
            vec![
                line(Field::Project, "Project", name, Control::List),
                line(Field::Colour, "Colour", &p.colour, Control::List),
                mode,
                line(
                    Field::Hosts,
                    "SSH hosts",
                    &hosts_line(&p.hosts),
                    Control::Fixed,
                ),
                line(
                    Field::AddHost,
                    "Add an SSH host",
                    "Add\u{2026}",
                    Control::Button,
                ),
                drive,
                public,
                {
                    let (word, c) = switch(p.forge);
                    line(Field::Forge, "Show files it writes", word, c)
                },
            ]
            .into_iter()
            .chain(crate::vault::settings::project_lines(&p.key))
            .collect()
        }
        Section::Identities => crate::vault::settings::identity_lines(),
        Section::Secrets => {
            let Some(p) = &v.project else {
                return vec![line(
                    Field::Project,
                    "Project",
                    "None opened yet",
                    Control::Fixed,
                )];
            };
            let name = v.projects.get(p.index).map_or("", String::as_str);
            let mut rows = vec![Line {
                help: "Whose secrets and web logins show below",
                ..line(Field::Project, "Project", name, Control::List)
            }];
            rows.extend(crate::vault::settings::secrets_lines(&p.key));
            rows
        }
        Section::Towns => crate::town_settings::lines(&v.towns),
    }
}

/// The Backup section's rows. The ones about a target show only when
/// there is one, and the buttons rest while a job runs.
fn backup_lines(b: &Backup) -> Vec<Line> {
    let line = |field: Field, label: &'static str, value: &str, control| Line {
        field,
        label: label.into(),
        value: value.to_string(),
        control,
        help: field.help(),
        parts: Vec::new(),
        nested: false,
    };
    let mut rows = vec![line(
        Field::BackupTo,
        "Back up to",
        b.to.label(),
        Control::List,
    )];
    if b.to == To::Off {
        return rows;
    }
    let idle = if b.busy.is_some() {
        Control::Fixed
    } else {
        Control::Button
    };
    match b.to {
        To::Drive => {
            let account = match (&b.busy, &b.account) {
                (Some(what), _) => what.clone(),
                (None, Some(email)) => format!("{email}, sign out"),
                (None, None) => "Sign in with Google".to_string(),
            };
            rows.push(line(Field::BackupAccount, "Google account", &account, idle));
        }
        _ => {
            let folder = b.folder.as_deref().unwrap_or("Pick a folder\u{2026}");
            rows.push(line(Field::BackupFolder, "Folder", folder, idle));
        }
    }
    let passphrase = if b.passphrase {
        "Kept in Windows, change"
    } else {
        "Not set, choose one"
    };
    rows.push(line(
        Field::BackupPassphrase,
        "Passphrase",
        passphrase,
        idle,
    ));
    let last = if b.last.is_empty() { "Never" } else { &b.last };
    rows.push(line(Field::BackupLast, "Last backup", last, Control::Fixed));
    let now = b.busy.as_deref().unwrap_or("Start");
    rows.push(line(Field::BackupNow, "Back up now", now, idle));
    rows.push(line(
        Field::BackupRestore,
        "Restore",
        "Restore\u{2026}",
        idle,
    ));
    rows
}

/// The rows of `section` a search looks through: the Secrets section's
/// are every item kept by its name, whatever is folded or filtered, and
/// not its fields and buttons.
fn searched(section: Section, v: &Values) -> Vec<Line> {
    match (section, &v.project) {
        (Section::Secrets, Some(p)) => crate::vault::settings::secret_items(&p.key),
        (Section::Secrets, None) => Vec::new(),
        _ => lines(section, v),
    }
}

/// Every row, in any section, whose name, help or section has `query` in
/// it, case aside. Notes and rows with no name are not settings to find,
/// nor are a form's fields and buttons.
pub fn search(query: &str, v: &Values) -> Vec<Line> {
    let q = query.trim().to_lowercase();
    let has = |text: &str| text.to_lowercase().contains(&q);
    Section::ALL
        .iter()
        .flat_map(|s| searched(*s, v).into_iter().map(move |l| (*s, l)))
        .filter(|(s, l)| {
            !matches!(l.control, Control::Note | Control::Error)
                && !l.in_parts()
                && !l.label.is_empty()
                && (has(&l.label) || has(l.help) || has(s.label()))
        })
        .map(|(_, l)| l)
        .collect()
}

/// The heading over search results.
fn found(query: &str, n: usize) -> String {
    match n {
        0 => format!("Nothing matches \u{201c}{}\u{201d}", query.trim()),
        _ => format!("Settings matching \u{201c}{}\u{201d}", query.trim()),
    }
}

/// How tall the rows of `section` stand together.
fn height(section: Section, v: &Values) -> f32 {
    lines(section, v).iter().map(Line::height).sum()
}

/// How tall the tallest section's rows stand, which sets the window's
/// height. Not the Secrets section's, which grows with what is kept and
/// opened and scrolls instead.
fn tallest(v: &Values) -> f32 {
    let project = PROJECT_ROWS as f32 * Line::height(&lines(Section::Projects, v)[0]);
    Section::ALL
        .iter()
        .filter(|s| **s != Section::Secrets)
        .map(|s| height(*s, v))
        .fold(project, f32::max)
}

/// The open window, 0 for none, for the Vault's rows to say they changed
/// from any thread.
static WINDOW: AtomicIsize = AtomicIsize::new(0);
/// Sent to the window when the Vault's rows should be read again.
const WM_VAULT_CHANGED: u32 = WM_APP + 0x56;

/// Has the open window read the Vault's rows again, from any thread.
pub(crate) fn vault_changed() {
    let h = WINDOW.load(Ordering::Relaxed);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(
                Some(HWND(h as *mut c_void)),
                WM_VAULT_CHANGED,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

thread_local! {
    /// The size the window was last left at, in DIPs, which it opens at
    /// again.
    static LAST_SIZE: Cell<Option<(f32, f32)>> = const { Cell::new(None) };
}

/// How far one notch of the wheel scrolls the rows, in DIPs.
const WHEEL_STEP: f32 = 60.0;
/// The band at the window's edge that sizes it, in DIPs.
const EDGE: f32 = 6.0;

/// The stop the keyboard moves to from `at`, `step` stops on, skipping
/// rows that only say: round at either end, and from none the first or
/// the last. None when no row does anything.
fn focus_step(rows: &[Line], at: Option<Stop>, step: isize) -> Option<Stop> {
    let live = stops(rows);
    let n = live.len() as isize;
    if n == 0 {
        return None;
    }
    let next = match at.and_then(|a| live.iter().position(|(_, s)| *s == a)) {
        Some(p) => (p as isize + step).rem_euclid(n),
        None if step < 0 => n - 1,
        None => 0,
    };
    Some(live[next as usize].1)
}

/// The section `step` places after `at`, round at either end, for the
/// arrow keys.
fn step(at: Section, step: isize) -> Section {
    let n = Section::ALL.len() as isize;
    let i = Section::ALL.iter().position(|s| *s == at).unwrap_or(0) as isize;
    Section::ALL[(i + step).rem_euclid(n) as usize]
}

thread_local! {
    /// The keyboard hook while the window listens for a chord, and the
    /// window it listens for.
    static HOOK: Cell<Option<(HHOOK, HWND)>> = const { Cell::new(None) };
}

/// Hooks the keyboard while `hwnd` listens for a chord, and unhooks it
/// after. A hook, not the window's own key messages: a chord another
/// program registered never reaches the window, and that is exactly the
/// one to say is taken.
fn hook(hwnd: HWND, on: bool) {
    match (HOOK.with(Cell::get), on) {
        (None, true) => {
            let made = unsafe {
                SetWindowsHookExW(
                    WH_KEYBOARD_LL,
                    Some(keyboard),
                    GetModuleHandleW(None).ok().map(Into::into),
                    0,
                )
            };
            match made {
                Ok(h) => HOOK.with(|c| c.set(Some((h, hwnd)))),
                Err(e) => eprintln!("horadric: no keyboard hook to set a shortcut: {e}"),
            }
        }
        (Some((h, _)), false) => {
            unsafe {
                let _ = UnhookWindowsHookEx(h);
            }
            HOOK.with(|c| c.set(None));
        }
        _ => {}
    }
}

/// Takes a key pressed while the window listens and has the focus, before
/// any hotkey can. Modifiers go on, so the keys held stay known.
unsafe extern "system" fn keyboard(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let down = matches!(wparam.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
    let ours = HOOK
        .with(Cell::get)
        .is_some_and(|(_, hwnd)| GetForegroundWindow() == hwnd);
    if code >= 0 && down && ours {
        let key = (*(lparam.0 as *const KBDLLHOOKSTRUCT)).vkCode as u16;
        match hotkey::press(key, held()) {
            Press::Wait => {}
            p => {
                app::push(Input::SettingsPress(p));
                return LRESULT(1);
            }
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

/// The modifiers held now. Asked of the keyboard, not the message queue:
/// a hook runs before the queue knows of the key.
fn held() -> Mods {
    let down = |vk: VIRTUAL_KEY| unsafe { GetAsyncKeyState(i32::from(vk.0)) } < 0;
    Mods {
        ctrl: down(VK_CONTROL),
        alt: down(VK_MENU),
        shift: down(VK_SHIFT),
        win: down(VK_LWIN) || down(VK_RWIN),
    }
}

/// Brings the window back to the front, for a second "Settings..." while
/// it is open. Given its handle rather than the window, so the app need
/// not be borrowed while it takes the focus.
pub fn bring_back(hwnd: HWND) {
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = SetForegroundWindow(hwnd);
    }
}

pub fn register_class() -> Result<()> {
    unsafe {
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: GetModuleHandleW(None)?.into(),
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        };
        RegisterClassW(&wc);
        Ok(())
    }
}

pub struct SettingsWindow {
    pub hwnd: HWND,
    shared: Rc<Shared>,
    target: RefCell<Option<Target>>,
    layout: RefCell<SettingsLayout>,
    values: RefCell<Values>,
    section: Cell<Section>,
    hot: Cell<SettingsHit>,
    pressed: Cell<Option<SettingsHit>>,
    tracking: Cell<bool>,
    /// The row whose list is dropped down, set by the app.
    open: Cell<Option<Field>>,
    /// Where the keyboard is, ringed, or with a caret in a field. None
    /// while the mouse is used.
    focus: Cell<Option<Stop>>,
    /// The first half of a character typed as a UTF-16 pair.
    high: Cell<Option<u16>>,
    /// The field a press began in, whose selection the mouse drags.
    dragging: Cell<Option<VaultRow>>,
    /// How far each field's text is scrolled to keep its caret in view.
    scrolls: RefCell<Vec<(VaultRow, f32)>>,
    /// A secret shown in clear, laid out once per change and kept while it
    /// is shown, so its value is not copied out at every paint.
    clear: RefCell<
        Vec<(
            VaultRow,
            u64,
            windows::Win32::Graphics::DirectWrite::IDWriteTextLayout,
        )>,
    >,
    /// The input method is turned off while a secret field has the
    /// keyboard: a composition window would show what is typed.
    ime_off: Cell<bool>,
    /// The window's size in DIPs, as the user left it.
    size: Cell<(f32, f32)>,
    /// How far the rows are scrolled down, in DIPs.
    scroll: Cell<f32>,
    /// What is typed in the search field. While it holds anything, the
    /// rows are the settings it finds, from every section.
    query: RefCell<String>,
    /// The search field has the keyboard: a caret shows in it.
    typing: Cell<bool>,
}

impl SettingsWindow {
    /// Opens the window in the middle of the screen the cursor is on,
    /// showing `section` of the settings in `values`, and gives it the
    /// keyboard.
    pub fn create(
        shared: Rc<Shared>,
        values: Values,
        section: Section,
        icon: HICON,
    ) -> Result<Box<Self>> {
        crate::vault::settings::set_shared(Rc::clone(&shared));
        crate::town_settings::set_shared(Rc::clone(&shared));
        let natural = layout::settings_size(&shared.metrics, Section::ALL.len(), tallest(&values));
        let mut cursor = POINT::default();
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let (mut dpi, mut dy) = (96u32, 96u32);
        unsafe {
            let _ = GetCursorPos(&mut cursor);
            let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
            let _ = GetMonitorInfoW(monitor, &mut info);
            let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dy);
        }
        // Born on the right screen and at its size: a window that moves
        // after it is made has been seen not to paint.
        let work = info.rcWork;
        let s = dpi.max(96) as f32 / 96.0;
        // As it was left, or as tall as its tallest section, but never
        // taller than the screen: what does not fit scrolls.
        let (mw, mh) = layout::settings_min(&shared.metrics, Section::ALL.len());
        let room = (work.bottom - work.top) as f32 / s - 40.0;
        let (sw, sh) = LAST_SIZE.with(Cell::get).unwrap_or(natural);
        let size = (sw.max(mw), sh.min(room).max(mh.min(room)));
        let l = layout::settings_shaped(
            &shared.metrics,
            Section::ALL.len(),
            &lines(section, &values)
                .iter()
                .map(Line::shape)
                .collect::<Vec<_>>(),
            size,
            0.0,
        );
        let (w, h) = ((size.0 * s).round() as i32, (size.1 * s).round() as i32);
        let x = work.left + (work.right - work.left - w) / 2;
        let y = work.top + (work.bottom - work.top - h) / 2;
        let mut win = Box::new(SettingsWindow {
            hwnd: HWND::default(),
            shared,
            target: RefCell::new(None),
            layout: RefCell::new(l),
            values: RefCell::new(values),
            section: Cell::new(section),
            hot: Cell::new(SettingsHit::Nothing),
            pressed: Cell::new(None),
            tracking: Cell::new(false),
            open: Cell::new(None),
            focus: Cell::new(None),
            high: Cell::new(None),
            dragging: Cell::new(None),
            scrolls: RefCell::new(Vec::new()),
            clear: RefCell::new(Vec::new()),
            ime_off: Cell::new(false),
            size: Cell::new(size),
            scroll: Cell::new(0.0),
            query: RefCell::new(String::new()),
            typing: Cell::new(false),
        });
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_APPWINDOW,
                CLASS,
                w!("Horadric settings"),
                WS_POPUP | WS_THICKFRAME | WS_SYSMENU | WS_MINIMIZEBOX,
                x,
                y,
                w,
                h,
                None,
                None,
                Some(GetModuleHandleW(None)?.into()),
                Some(&*win as *const SettingsWindow as *const c_void),
            )?;
            win.hwnd = hwnd;
            WINDOW.store(hwnd.0 as isize, Ordering::Relaxed);
            let pref: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &pref as *const _ as *const c_void,
                std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
            );
            backdrop::border(hwnd, None);
            for size in [ICON_BIG, ICON_SMALL] {
                SendMessageW(
                    hwnd,
                    WM_SETICON,
                    Some(WPARAM(size as usize)),
                    Some(LPARAM(icon.0 as isize)),
                );
            }
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
        }
        Ok(win)
    }

    pub fn destroy(&self) {
        LAST_SIZE.with(|c| c.set(Some(self.size.get())));
        let _ = WINDOW.compare_exchange(
            self.hwnd.0 as isize,
            0,
            Ordering::Relaxed,
            Ordering::Relaxed,
        );
        hook(self.hwnd, false);
        // A draft goes with the window, its fields zeroed: the human
        // closed it, and a value typed must not outlive what it was typed
        // into.
        vault::closed();
        self.clear.borrow_mut().clear();
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }

    /// Lights the row whose list is dropped down, None once it closes.
    pub fn set_open(&self, field: Option<Field>) {
        if self.open.replace(field) != field {
            self.invalidate();
        }
    }

    /// Takes the settings as they are now and draws them.
    pub fn set_values(&self, values: Values) {
        if *self.values.borrow() == values {
            return;
        }
        hook(self.hwnd, values.listening.is_some());
        *self.values.borrow_mut() = values;
        crate::vault::settings::stale();
        self.relayout();
    }

    pub fn dpi(&self) -> u32 {
        unsafe { GetDpiForWindow(self.hwnd) }.max(96)
    }

    fn scale(&self) -> f32 {
        self.dpi() as f32 / 96.0
    }

    fn invalidate(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    /// The rows shown: the section's, or while searching what it finds.
    fn lines(&self) -> Vec<Line> {
        let q = self.query.borrow();
        if q.trim().is_empty() {
            lines(self.section.get(), &self.values.borrow())
        } else {
            search(&q, &self.values.borrow())
        }
    }

    fn searching(&self) -> bool {
        !self.query.borrow().trim().is_empty()
    }

    /// Lays out again for the section shown. The window keeps its size,
    /// which is the tallest section's.
    fn relayout(&self) {
        let rows = self.lines();
        let shapes: Vec<RowShape> = rows.iter().map(Line::shape).collect();
        let l = layout::settings_shaped(
            &self.shared.metrics,
            Section::ALL.len(),
            &shapes,
            self.size.get(),
            self.scroll.get(),
        );
        self.scroll.set(self.scroll.get().clamp(0.0, l.overflow));
        // A row that stopped doing anything, a button gone quiet while
        // it works or a form saved, keeps no ring.
        if self
            .focus
            .get()
            .is_some_and(|s| stop_row(&rows, s).is_none())
        {
            self.focus.set(None);
        }
        *self.layout.borrow_mut() = l;
        self.sync_ime();
        self.refresh_hover();
        self.invalidate();
    }

    /// Shows `section`, for the project menu's "Project settings...".
    pub fn show(&self, section: Section) {
        self.pick_section(section);
    }

    fn pick_section(&self, section: Section) {
        self.focus.set(None);
        self.typing.set(false);
        if self.searching() {
            self.query.borrow_mut().clear();
            self.section.set(section);
            self.scroll.set(0.0);
            self.relayout();
            return;
        }
        if self.section.replace(section) != section {
            self.scroll.set(0.0);
            // Leaving the keys stops listening for one.
            if self.listening() {
                app::push(Input::SettingsPress(Press::Keep));
            }
            self.relayout();
        }
    }

    fn listening(&self) -> bool {
        self.values.borrow().listening.is_some()
    }

    /// The field the keyboard types in, None when it is on no field.
    fn input(&self) -> Option<VaultRow> {
        match self.focus.get() {
            Some(Stop {
                field: Field::Vault(row @ (VaultRow::Input(_) | VaultRow::Filter)),
                part: 0,
            }) => Some(row),
            _ => None,
        }
    }

    /// The text of the field on row `i`, laid out as drawn, with where it
    /// stands.
    fn field_text(
        &self,
        row: VaultRow,
        rect: layout::Rect,
        secret: bool,
    ) -> Option<(
        windows::Win32::Graphics::DirectWrite::IDWriteTextLayout,
        vault::InputLook,
        layout::Rect,
    )> {
        let laid = self
            .clear
            .borrow()
            .iter()
            .find(|(r, _, _)| *r == row)
            .map(|(_, rev, _)| *rev);
        let mut look = vault::input_look(row, laid)?;
        let inner = layout::settings_field_inner(&rect, secret);
        let mut clear = self.clear.borrow_mut();
        if !look.clear {
            clear.retain(|(r, _, _)| *r != row);
            let text = render::field_layout(&self.shared.gpu, &look.text, &inner, false).ok()?;
            return Some((text, look, inner));
        }
        if let Some((_, _, text)) = clear
            .iter()
            .find(|(r, rev, _)| *r == row && *rev == look.rev)
        {
            return Some((text.clone(), look, inner));
        }
        let text = render::field_layout(&self.shared.gpu, &look.text, &inner, false).ok();
        crate::field::zero(&mut look.text);
        let text = text?;
        clear.retain(|(r, _, _)| *r != row);
        clear.push((row, look.rev, text.clone()));
        Some((text, look, inner))
    }

    /// Turns the input method off while a secret field has the keyboard,
    /// and back on after.
    fn sync_ime(&self) {
        let rows = self.lines();
        let secret = self.input().is_some_and(|r| {
            stop_row(
                &rows,
                Stop {
                    field: Field::Vault(r),
                    part: 0,
                },
            )
            .is_some_and(|i| matches!(rows[i].control, Control::Input { secret: true, .. }))
        });
        if self.ime_off.replace(secret) == secret {
            return;
        }
        use windows::Win32::UI::Input::Ime::{ImmAssociateContextEx, HIMC, IACE_DEFAULT};
        let flags = if secret { 0 } else { IACE_DEFAULT };
        unsafe {
            let _ = ImmAssociateContextEx(self.hwnd, HIMC::default(), flags);
        }
    }

    fn field_scroll(&self, row: VaultRow) -> f32 {
        self.scrolls
            .borrow()
            .iter()
            .find(|(r, _)| *r == row)
            .map_or(0.0, |(_, x)| *x)
    }

    fn paint(&self) {
        let l = self.layout.borrow();
        let s = self.scale();
        let (w, h) = ((l.size.0 * s).round() as u32, (l.size.1 * s).round() as u32);
        let mut slot = self.target.borrow_mut();
        if slot.is_none() {
            match Target::new(&self.shared.gpu, self.hwnd, w, h, self.dpi()) {
                Ok(t) => *slot = Some(t),
                Err(e) => {
                    eprintln!("horadric: render target for the Settings window: {e}");
                    return;
                }
            }
        }
        let open = self.open.get();
        let lines = self.lines();
        let focus = self
            .focus
            .get()
            .and_then(|s| stop_row(&lines, s).map(|i| (i, s.part)));
        let typing_in = self.input();
        // Each field's text laid out, kept alive while the frame draws.
        let mut texts = Vec::new();
        for (i, line) in lines.iter().enumerate() {
            let (Field::Vault(row), Control::Input { secret, .. }) = (line.field, line.control)
            else {
                continue;
            };
            let Some(rect) = l.parts.get(i).and_then(|p| p.first()) else {
                continue;
            };
            if let Some((text, look, inner)) = self.field_text(row, *rect, secret) {
                texts.push((i, row, *rect, text, look, inner));
            }
        }
        // What is no longer drawn keeps no layout of a clear value.
        self.clear
            .borrow_mut()
            .retain(|(r, _, _)| texts.iter().any(|t| t.1 == *r));
        let rows_controls: Vec<Control> = lines.iter().map(|l| l.control).collect();
        let mut fields = Vec::new();
        for (i, row, rect, text, look, inner) in &texts {
            let caret = render::caret_at(text, look.caret);
            let (w, _) = render::text_size(text);
            let sx = crate::field::follow(self.field_scroll(*row), caret.x, 2.0, inner.w, w + 2.0);
            {
                let mut scrolls = self.scrolls.borrow_mut();
                scrolls.retain(|(r, _)| r != row);
                scrolls.push((*row, sx));
            }
            let (a, b) = (look.caret.min(look.anchor), look.caret.max(look.anchor));
            let focused = typing_in == Some(*row);
            fields.push((
                *i,
                FieldLook {
                    rect: *rect,
                    text,
                    placeholder: look.empty.then_some(look.placeholder),
                    multiline: false,
                    scroll: (sx, 0.0),
                    selection: if focused || a != b {
                        render::range_rects(text, a, b - a)
                    } else {
                        Vec::new()
                    },
                    caret: focused.then_some(caret),
                    focused,
                    keep_right: layout::settings_key_room(matches!(
                        rows_controls.get(*i),
                        Some(Control::Input { secret: true, .. })
                    )),
                },
            ));
        }
        let rows: Vec<SettingsLook> = lines
            .into_iter()
            .map(|line| SettingsLook {
                open: open == Some(line.field),
                label: line.label.into_owned(),
                value: line.value,
                control: line.control,
                help: line.help,
                parts: line.parts,
                nested: line.nested,
            })
            .collect();
        let query = self.query.borrow().clone();
        let (section, heading) = if self.searching() {
            (None, found(&query, rows.len()))
        } else {
            let at = Section::ALL.iter().position(|x| *x == self.section.get());
            (at, self.section.get().label().to_string())
        };
        let scene = SettingsScene {
            layout: &l,
            sections: &Section::ALL.map(Section::label),
            section,
            heading: &heading,
            search: &query,
            typing: self.typing.get(),
            rows: &rows,
            fields,
            focus,
            hot: self.hot.get(),
            pressed: self.pressed.get(),
        };
        let result = slot
            .as_ref()
            .map(|t| t.draw_settings(&self.shared.gpu, &self.shared.metrics, &scene));
        if let Some(Err(_)) = result {
            *slot = None;
        }
    }

    fn hit_at(&self, x: i32, y: i32) -> SettingsHit {
        let s = self.scale();
        layout::settings_hit(&self.layout.borrow(), x as f32 / s, y as f32 / s)
    }

    /// A mouse message's point in DIPs.
    fn point(&self, lparam: LPARAM) -> (f32, f32) {
        let s = self.scale();
        let x = (lparam.0 & 0xffff) as i16 as f32 / s;
        let y = ((lparam.0 >> 16) & 0xffff) as i16 as f32 / s;
        (x, y)
    }

    fn hit(&self, lparam: LPARAM) -> SettingsHit {
        let x = (lparam.0 & 0xffff) as i16 as i32;
        let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
        self.hit_at(x, y)
    }

    fn hover(&self, hot: SettingsHit) {
        if self.hot.replace(hot) != hot {
            self.invalidate();
        }
    }

    fn press(&self, pressed: Option<SettingsHit>) {
        if self.pressed.replace(pressed) != pressed {
            self.invalidate();
        }
    }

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

    fn refresh_hover(&self) {
        if !self.tracking.get() {
            return;
        }
        let mut p = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut p);
            let _ = ScreenToClient(self.hwnd, &mut p);
        }
        self.hover(self.hit_at(p.x, p.y));
    }

    /// Scrolls the rows by `dy` DIPs, down for more.
    fn scroll_by(&self, dy: f32) {
        let overflow = self.layout.borrow().overflow;
        let to = (self.scroll.get() + dy).clamp(0.0, overflow);
        if to != self.scroll.get() {
            self.scroll.set(to);
            self.relayout();
        }
    }

    /// Rings stop `to` and scrolls its row into the box if it is out of
    /// it. A field it lands on has its text selected, so typing replaces
    /// it.
    fn focus_on(&self, to: Option<Stop>) {
        self.focus.set(to);
        self.typing.set(false);
        // Half a character typed into one field never joins the next.
        self.high.set(None);
        if let Some(row) = self.input() {
            vault::input_edit(row, crate::field::Field::select_all);
        }
        let at = to.and_then(|s| stop_row(&self.lines(), s));
        let l = self.layout.borrow();
        let dy = match at.and_then(|i| l.rows.get(i)) {
            Some(r) if r.rect.y < l.group.y => r.rect.y - l.group.y - 4.0,
            Some(r) if r.rect.bottom() > l.group.bottom() => {
                r.rect.bottom() - l.group.bottom() + 4.0
            }
            _ => 0.0,
        };
        drop(l);
        self.scroll_by(dy);
        self.sync_ime();
        self.invalidate();
    }

    /// The keyboard to the row of the Vault's `row`, when there is one,
    /// after a click or a key in the Secrets section.
    fn after(&self, after: After) {
        self.relayout();
        let (row, part) = match after {
            After::Focus(row) => (row, 0),
            After::FocusPart(row, part) => (row, part),
            After::Nothing => return,
        };
        let stop = Stop {
            field: Field::Vault(row),
            part,
        };
        if stop_row(&self.lines(), stop).is_some() {
            self.focus_on(Some(stop));
        }
    }

    /// A UTF-16 unit typed into the field `row`. A pair is put together
    /// first; control characters came as key downs and are dropped.
    fn type_into(&self, row: VaultRow, unit: u16) {
        let s = match unit {
            0xD800..=0xDBFF => {
                self.high.set(Some(unit));
                return;
            }
            0xDC00..=0xDFFF => match self.high.take() {
                Some(h) => String::from_utf16_lossy(&[h, unit]),
                None => return,
            },
            u if u < 0x20 || u == 0x7F => return,
            u => String::from_utf16_lossy(&[u]),
        };
        let mut s = s;
        vault::input_typed(row, &s);
        crate::field::zero(&mut s);
        self.relayout();
    }

    /// A key down while the keyboard is in the field `row`. False for a
    /// key the field leaves to the window: Tab, the arrows up and down,
    /// Ctrl+F.
    fn field_key(&self, row: VaultRow, vk: u16) -> bool {
        let m = held();
        let (ctrl, shift) = (m.ctrl, m.shift);
        let edit = |f: &dyn Fn(&mut crate::field::Field)| vault::input_edit(row, f);
        let copy = |cut: bool| {
            if let Some(s) = vault::input_copy(row, cut) {
                crate::clipboard::set_text(&s);
            }
        };
        let paste = || {
            if let Some(mut s) = crate::clipboard::get_text() {
                vault::input_paste(row, &s);
                // It may be a secret: no copy of it lingers here.
                crate::field::zero(&mut s);
            }
        };
        match VIRTUAL_KEY(vk) {
            VK_ESCAPE => {
                if vault::escape(row) {
                    self.relayout();
                } else {
                    self.focus.set(None);
                    self.invalidate();
                }
                return true;
            }
            VK_RETURN => {
                let after = vault::enter(row);
                self.after(after);
                return true;
            }
            VK_TAB | VK_UP | VK_DOWN => return false,
            VK_SPACE => return true,
            VK_LEFT => edit(&|f| f.left(ctrl, shift)),
            VK_RIGHT => edit(&|f| f.right(ctrl, shift)),
            VK_HOME => edit(&|f| f.home(true, shift)),
            VK_END => edit(&|f| f.end(true, shift)),
            VK_BACK => edit(&|f| f.backspace(ctrl)),
            VK_DELETE if shift => copy(true),
            VK_DELETE => edit(&|f| f.delete(ctrl)),
            VK_INSERT if shift => paste(),
            VK_INSERT if ctrl => copy(false),
            _ if !ctrl => return false,
            k => match char::from_u32(u32::from(k.0)) {
                Some('A') => edit(&crate::field::Field::select_all),
                Some(c @ ('C' | 'X')) => copy(c == 'X'),
                Some('V') => paste(),
                Some('Z') => edit(&|f| {
                    f.undo();
                }),
                Some('Y') => edit(&|f| {
                    f.redo();
                }),
                _ => return false,
            },
        }
        self.relayout();
        true
    }

    /// The caret of the field on row `i` to the point (`x`, `y`) in DIPs.
    fn field_point(&self, i: usize, row: VaultRow, x: f32, y: f32, extend: bool) {
        let lines = self.lines();
        let Some(Control::Input { secret, .. }) = lines.get(i).map(|l| l.control) else {
            return;
        };
        let rect = self
            .layout
            .borrow()
            .parts
            .get(i)
            .and_then(|p| p.first().copied());
        let Some(rect) = rect else {
            return;
        };
        let Some((text, _, inner)) = self.field_text(row, rect, secret) else {
            return;
        };
        let at = render::offset_at(&text, x - inner.x + self.field_scroll(row), y - inner.y);
        vault::input_caret(row, at, extend);
        self.invalidate();
    }

    /// Takes a character typed while the window has the keyboard, into
    /// the search field.
    fn type_char(&self, c: char) {
        {
            let mut q = self.query.borrow_mut();
            match c {
                '\u{8}' => {
                    q.pop();
                }
                c if c.is_control() => return,
                // Space works a ringed row instead.
                ' ' if self.focus.get().is_some() => return,
                c => q.push(c),
            }
        }
        self.focus.set(None);
        self.typing.set(true);
        self.scroll.set(0.0);
        self.relayout();
    }

    fn click(&self, hit: SettingsHit) {
        match hit {
            SettingsHit::Close => app::push(Input::SettingsClosed),
            SettingsHit::Search => {
                self.focus.set(None);
                self.typing.set(true);
                self.invalidate();
            }
            SettingsHit::Section(i) => {
                if let Some(s) = Section::ALL.get(i) {
                    self.pick_section(*s);
                }
            }
            SettingsHit::Part(i, j) => {
                let Some(line) = self.lines().into_iter().nth(i) else {
                    return;
                };
                if let Field::Vault(row) = line.field {
                    let after = vault::secrets_click(row, Some(j));
                    self.after(after);
                }
            }
            SettingsHit::Row(i) => {
                let Some(line) = self.lines().into_iter().nth(i) else {
                    return;
                };
                if matches!(
                    line.control,
                    Control::Fixed | Control::Note | Control::Error
                ) || line.in_parts()
                {
                    return;
                }
                if line.field == Field::Vault(VaultRow::Summary) {
                    self.pick_section(Section::Secrets);
                    return;
                }
                if let Field::Vault(
                    row @ (VaultRow::Secret(_) | VaultRow::Login(_) | VaultRow::Missing(_)),
                ) = line.field
                {
                    // Found by a search: shown where it lives.
                    if self.searching() {
                        let after = vault::reveal(row);
                        self.pick_section(Section::Secrets);
                        self.after(after);
                        return;
                    }
                    let after = vault::secrets_click(row, None);
                    self.after(after);
                    return;
                }
                if let Field::Vault(VaultRow::Group(g)) = line.field {
                    let after = vault::secrets_click(VaultRow::Group(g), None);
                    self.after(after);
                    return;
                }
                if let Field::Vault(row) = line.field {
                    crate::vault::settings::click(row);
                    return;
                }
                if let Field::Town(row) = line.field {
                    crate::town_settings::click(row);
                    return;
                }
                if let Some(row) = self.row_on_screen(i) {
                    app::push(Input::SettingsClick(line.field, row));
                }
            }
            SettingsHit::Title | SettingsHit::Nothing => {}
        }
    }

    /// Row `i` in screen pixels, for its list to drop from.
    fn row_on_screen(&self, i: usize) -> Option<RECT> {
        let r = self.layout.borrow().rows.get(i)?.rect;
        let mut w = RECT::default();
        unsafe {
            let _ = GetWindowRect(self.hwnd, &mut w);
        }
        let s = self.scale();
        let px = |v: f32| (v * s).round() as i32;
        Some(RECT {
            left: w.left + px(r.x),
            top: w.top + px(r.y),
            right: w.left + px(r.right()),
            bottom: w.top + px(r.bottom()),
        })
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
            WM_VAULT_CHANGED => {
                crate::vault::settings::stale();
                self.relayout();
                Some(LRESULT(0))
            }
            // Back from a console a tool was logged in from, or anything
            // else that may have changed the Vault: read it again.
            WM_ACTIVATE if wparam.0 & 0xFFFF != 0 => {
                crate::vault::settings::stale();
                self.relayout();
                None
            }
            // The sizing frame stays, for its edges, but the client is the
            // whole window: the plate draws its own edge.
            WM_NCCALCSIZE if wparam.0 != 0 => Some(LRESULT(0)),
            WM_GETMINMAXINFO => {
                let info = unsafe { &mut *(lparam.0 as *mut MINMAXINFO) };
                let s = self.scale();
                let (w, h) = layout::settings_min(&self.shared.metrics, Section::ALL.len());
                info.ptMinTrackSize = POINT {
                    x: (w * s).round() as i32,
                    y: (h * s).round() as i32,
                };
                Some(LRESULT(0))
            }
            WM_MOUSEWHEEL => {
                let notches = ((wparam.0 >> 16) & 0xffff) as i16 as f32 / 120.0;
                self.scroll_by(-notches * WHEEL_STEP);
                Some(LRESULT(0))
            }
            WM_CHAR if !self.listening() => {
                if let Some(row) = self.input() {
                    self.type_into(row, wparam.0 as u16);
                } else if let Some(c) = char::from_u32(wparam.0 as u32) {
                    self.type_char(c);
                }
                Some(LRESULT(0))
            }
            // The title bar moves the window the way a caption does, snap
            // and all, with nothing of ours to get wrong. Its edges size it.
            WM_NCHITTEST => {
                let mut p = POINT {
                    x: (lparam.0 & 0xffff) as i16 as i32,
                    y: ((lparam.0 >> 16) & 0xffff) as i16 as i32,
                };
                unsafe {
                    let _ = ScreenToClient(self.hwnd, &mut p);
                }
                let s = self.scale();
                let (w, h) = self.size.get();
                let (x, y) = (p.x as f32 / s, p.y as f32 / s);
                if let Some(e) = crate::questlog::edge(x, y, w, h, EDGE) {
                    return Some(LRESULT(crate::questlog::ht(e) as isize));
                }
                let at = if self.hit_at(p.x, p.y) == SettingsHit::Title {
                    HTCAPTION
                } else {
                    HTCLIENT
                };
                Some(LRESULT(at as isize))
            }
            WM_CLOSE => {
                app::push(Input::SettingsClosed);
                Some(LRESULT(0))
            }
            WM_SIZE => {
                let w = (lparam.0 & 0xffff) as u32;
                let h = ((lparam.0 >> 16) & 0xffff) as u32;
                if let Some(t) = self.target.borrow().as_ref() {
                    let _ = t.resize(w, h);
                }
                let s = self.scale();
                // Not while it is being made: its DPI is not known yet.
                if w > 0 && h > 0 && !self.hwnd.is_invalid() {
                    self.size.set((w as f32 / s, h as f32 / s));
                    self.relayout();
                }
                Some(LRESULT(0))
            }
            WM_DPICHANGED => {
                let dpi = (wparam.0 & 0xffff) as u32;
                if let Some(t) = self.target.borrow().as_ref() {
                    t.set_dpi(dpi);
                }
                let r = unsafe { *(lparam.0 as *const RECT) };
                unsafe {
                    let _ = SetWindowPos(
                        self.hwnd,
                        None,
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_NOACTIVATE | SWP_NOZORDER,
                    );
                }
                Some(LRESULT(0))
            }
            // The hook has the keys while listening. What it lets through
            // is a modifier, eaten here so Alt does not open the window's
            // menu.
            WM_KEYDOWN | WM_SYSKEYDOWN | WM_SYSKEYUP | WM_SYSCHAR if self.listening() => {
                Some(LRESULT(0))
            }
            WM_KILLFOCUS if self.listening() => {
                app::push(Input::SettingsPress(Press::Keep));
                None
            }
            // Tab walks the rows that do something, Space or Enter works
            // the one ringed. The arrows walk the rows once one is ringed,
            // the sections until then, and Left goes back to them.
            WM_KEYDOWN => {
                if let Some(row) = self.input() {
                    if self.field_key(row, wparam.0 as u16) {
                        return Some(LRESULT(0));
                    }
                }
                let focus = self.focus.get();
                let to = |step: isize| self.focus_on(focus_step(&self.lines(), focus, step));
                let in_form = matches!(
                    focus,
                    Some(Stop {
                        field: Field::Vault(r),
                        ..
                    }) if vault::escape_cancels(r)
                );
                match wparam.0 as u16 {
                    // Esc empties the search first, then closes.
                    k if k == VK_ESCAPE.0 && self.searching() => {
                        self.query.borrow_mut().clear();
                        self.typing.set(false);
                        self.focus.set(None);
                        self.relayout();
                    }
                    // On a form's buttons, Esc cancels the form.
                    k if k == VK_ESCAPE.0 && in_form => {
                        if let Some(Stop {
                            field: Field::Vault(r),
                            ..
                        }) = focus
                        {
                            vault::escape(r);
                        }
                        self.relayout();
                    }
                    // A draft open elsewhere is never closed by Esc: the
                    // keyboard goes back to it instead.
                    k if k == VK_ESCAPE.0 && vault::draft().is_some() => {
                        if self.section.get() != Section::Secrets {
                            self.pick_section(Section::Secrets);
                        }
                        if let Some(row) = vault::draft() {
                            self.after(After::Focus(row));
                        }
                    }
                    k if k == VK_ESCAPE.0 => app::push(Input::SettingsClosed),
                    k if k == u16::from(b'F') && held().ctrl => self.click(SettingsHit::Search),
                    k if k == VK_TAB.0 => to(if held().shift { -1 } else { 1 }),
                    k if focus.is_some() && k == VK_UP.0 => to(-1),
                    k if focus.is_some() && k == VK_DOWN.0 => to(1),
                    k if k == VK_LEFT.0 && focus.is_some() => {
                        self.focus.set(None);
                        self.invalidate();
                    }
                    // Searching, the arrows walk what it found.
                    k if self.searching() && k == VK_UP.0 => to(-1),
                    k if self.searching() && k == VK_DOWN.0 => to(1),
                    k if k == VK_UP.0 => self.pick_section(step(self.section.get(), -1)),
                    k if k == VK_DOWN.0 => self.pick_section(step(self.section.get(), 1)),
                    // Held down, a key repeats: one flip per press.
                    k if k == VK_SPACE.0 || k == VK_RETURN.0 => {
                        let repeat = lparam.0 & (1 << 30) != 0;
                        let rows = self.lines();
                        if let (Some(stop), false) = (focus, repeat) {
                            if let Some(i) = stop_row(&rows, stop) {
                                if rows[i].in_parts() {
                                    self.click(SettingsHit::Part(i, stop.part));
                                } else {
                                    self.click(SettingsHit::Row(i));
                                }
                            }
                        }
                    }
                    _ => {}
                }
                Some(LRESULT(0))
            }
            WM_LBUTTONDOWN => {
                if self.focus.take().is_some() | self.typing.replace(false) {
                    self.sync_ime();
                    self.invalidate();
                }
                unsafe {
                    SetCapture(self.hwnd);
                }
                let hit = self.hit(lparam);
                // A press in a field puts the caret there at once, as an
                // edit box does, and a drag from it selects.
                if let SettingsHit::Part(i, 0) = hit {
                    let line = self.lines().into_iter().nth(i);
                    if let Some((Field::Vault(row), Control::Input { .. })) =
                        line.map(|l| (l.field, l.control))
                    {
                        self.focus.set(Some(Stop {
                            field: Field::Vault(row),
                            part: 0,
                        }));
                        self.high.set(None);
                        self.sync_ime();
                        let (x, y) = self.point(lparam);
                        self.field_point(i, row, x, y, held().shift);
                        self.dragging.set(Some(row));
                        return Some(LRESULT(0));
                    }
                }
                self.press(Some(hit));
                Some(LRESULT(0))
            }
            WM_MOUSEMOVE => {
                self.track();
                if let Some(row) = self.dragging.get() {
                    let at = stop_row(
                        &self.lines(),
                        Stop {
                            field: Field::Vault(row),
                            part: 0,
                        },
                    );
                    if let Some(i) = at {
                        let (x, y) = self.point(lparam);
                        self.field_point(i, row, x, y, true);
                    }
                    return Some(LRESULT(0));
                }
                self.hover(self.hit(lparam));
                Some(LRESULT(0))
            }
            WM_LBUTTONUP => {
                if self.dragging.take().is_some() {
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                    return Some(LRESULT(0));
                }
                // Before letting go: releasing capture sends
                // WM_CAPTURECHANGED at once, and that clears the press.
                let pressed = self.pressed.get();
                unsafe {
                    let _ = ReleaseCapture();
                }
                self.press(None);
                let hit = self.hit(lparam);
                // Only where the press began, as a button does.
                if pressed == Some(hit) {
                    self.click(hit);
                }
                Some(LRESULT(0))
            }
            WM_MOUSELEAVE => {
                self.tracking.set(false);
                self.hover(SettingsHit::Nothing);
                Some(LRESULT(0))
            }
            WM_CAPTURECHANGED => {
                self.press(None);
                self.dragging.set(None);
                None
            }
            _ => None,
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lparam.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const SettingsWindow;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    if msg == WM_NCDESTROY {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    // The Box lives in the app for as long as the window exists, and the app
    // destroys the window before dropping the Box.
    let win = &*ptr;
    match win.handle(msg, wparam, lparam) {
        Some(r) => r,
        None => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn values() -> Values {
        Values {
            theme: Theme::default(),
            font: "Cascadia Mono".into(),
            screens: vec!["Screen 1".into(), "Screen 2".into()],
            screen: Some(1),
            notify: true,
            sounds: false,
            microphone: "Windows default".into(),
            dictation_model: "Small, English".into(),
            dictation_language: "English".into(),
            dictation_engine: "Automatic".into(),
            translate: false,
            tidy: false,
            companion: false,
            towns: Vec::new(),
            animations: true,
            defaults: Defaults {
                effort: Some("xhigh".into()),
                ..Default::default()
            },
            starts_on: Default::default(),
            local_models: None,
            switch_accounts: false,
            terminal_sessions: false,
            autostart: Some(true),
            explorer: Some(false),
            discord: Discord::Unnamed,
            recall_across: false,
            backup: Backup::default(),
            scroll: Scroll::default(),
            update: None,
            checking: false,
            version: "0.9.0".into(),
            ask: true,
            hidden: 0,
            keys: Action::ALL.map(|a| Key {
                chord: a.default_chord(false).name(),
                live: true,
            }),
            listening: None,
            keys_note: None,
            hireling: Hireling::default(),
            projects: vec!["app".into(), "site".into()],
            project: Some(Project {
                index: 1,
                key: String::new(),
                colour: "Violet".into(),
                branches: Some(false),
                hosts: vec!["pi".into()],
                log: true,
                drive: None,
                held: false,
                forge: true,
            }),
        }
    }

    fn fields(section: Section, v: &Values) -> Vec<Field> {
        lines(section, v).iter().map(|l| l.field).collect()
    }

    #[test]
    fn the_backup_section_shows_only_what_its_target_needs() {
        let mut v = values();
        assert_eq!(fields(Section::Backup, &v), [Field::BackupTo]);
        v.backup.to = To::Drive;
        assert_eq!(
            fields(Section::Backup, &v),
            [
                Field::BackupTo,
                Field::BackupAccount,
                Field::BackupPassphrase,
                Field::BackupLast,
                Field::BackupNow,
                Field::BackupRestore,
            ]
        );
        assert_eq!(lines(Section::Backup, &v)[1].value, "Sign in with Google");
        v.backup.account = Some("me@example.com".into());
        assert_eq!(
            lines(Section::Backup, &v)[1].value,
            "me@example.com, sign out"
        );
        v.backup.to = To::Folder;
        assert_eq!(fields(Section::Backup, &v)[1], Field::BackupFolder);
    }

    #[test]
    fn a_running_job_holds_the_backup_buttons() {
        let mut v = values();
        v.backup.to = To::Folder;
        v.backup.busy = Some("Backing up".into());
        let rows = lines(Section::Backup, &v);
        let button = |f| rows.iter().find(|l| l.field == f).unwrap().control;
        assert_eq!(button(Field::BackupNow), Control::Fixed);
        assert_eq!(button(Field::BackupRestore), Control::Fixed);
        assert_eq!(button(Field::BackupTo), Control::List);
    }

    #[test]
    fn each_section_has_its_rows() {
        let v = values();
        assert_eq!(
            fields(Section::Appearance, &v),
            [Field::Theme, Field::Font, Field::Screen, Field::Animations]
        );
        assert_eq!(
            fields(Section::General, &v),
            [
                Field::Autostart,
                Field::Explorer,
                Field::Notify,
                Field::Sounds,
                Field::Discord,
                Field::Companion
            ]
        );
        assert_eq!(
            fields(Section::Dictation, &v),
            [
                Field::Microphone,
                Field::DictationEngine,
                Field::DictationModel,
                Field::DictationLanguage,
                Field::TranslateDictation,
                Field::DictationWords,
                Field::TidyDictation
            ]
        );
        assert_eq!(fields(Section::About, &v), [Field::Version, Field::Updates]);
        assert_eq!(
            fields(Section::Hireling, &v),
            [
                Field::HirelingTalkMode,
                Field::HirelingTalkKey(0),
                Field::HirelingTalkKey(1),
                Field::HirelingTalker,
                Field::HirelingDoer,
                Field::Voice,
                Field::VoiceEngine,
                Field::VoiceName,
                Field::VoiceSpeed,
                Field::HirelingElevated,
                Field::HirelingFog,
                Field::HirelingSimpleCube,
                Field::HirelingEdge,
                Field::HirelingInstant,
                Field::HirelingPause
            ]
        );
        assert_eq!(
            fields(Section::Sessions, &v),
            [
                Field::Default(Setting::Model),
                Field::Default(Setting::Effort),
                Field::Default(Setting::Permissions),
                Field::Default(Setting::Workflow),
                Field::SwitchAccounts,
                Field::TerminalSessions,
            ]
        );
        assert_eq!(
            fields(Section::Memory, &v),
            [
                Field::Recall,
                Field::Horadrim,
                Field::Lexicon,
                Field::Version,
                Field::Ask,
                Field::Hidden
            ]
        );
        assert_eq!(
            fields(Section::Keys, &v),
            [
                Field::Key(Action::Next),
                Field::Key(Action::Listen),
                Field::Key(Action::Stop),
                Field::Key(Action::Account),
                Field::Key(Action::Dictate),
                Field::Key(Action::DictateAnywhere),
                Field::Key(Action::Toggle),
                Field::Key(Action::CompanionTakeOver),
                Field::Key(Action::CompanionType),
                Field::Key(Action::CompanionPause),
                Field::Key(Action::Hireling),
                Field::Key(Action::HirelingMute),
                Field::Key(Action::HirelingHush),
                Field::KeysNote
            ]
        );
        assert_eq!(
            fields(Section::Projects, &v),
            [
                Field::Project,
                Field::Colour,
                Field::WorkMode,
                Field::Hosts,
                Field::AddHost,
                Field::Drive,
                Field::ShipsPublic,
                Field::Forge
            ]
        );
        // The shortcuts and the Hireling's, the tallest sections since its
        // cube's Simple cube row (2026-12-15).
        let keys = height(Section::Keys, &v);
        assert_eq!(tallest(&v), keys.max(height(Section::Hireling, &v)));
    }

    #[test]
    fn every_row_that_does_something_says_what() {
        let v = values();
        for section in Section::ALL {
            for l in lines(section, &v) {
                let quiet = matches!(
                    l.field,
                    Field::Version | Field::BackupLast | Field::BackupNow | Field::KeysNote
                ) || matches!(l.control, Control::Note | Control::Fixed);
                assert!(quiet || !l.help.is_empty(), "{} has no help", l.label);
            }
        }
    }

    #[test]
    fn the_memory_section_reads_the_lexicon_and_the_tongue() {
        let mut v = values();
        v.scroll = Scroll {
            off: false,
            project: "app".into(),
            sigils: 3,
            top: vec![("\u{a7}lore".into(), "horadric-memory".into(), 12)],
            saved: 12_345,
        };
        let rows = lines(Section::Memory, &v);
        assert_eq!(rows[2].value, "app, 3 sigils");
        assert_eq!(rows[3].value, "12,345 tokens");
        assert_eq!(rows[1].control, Control::Switch(true));
        v.scroll.off = true;
        assert_eq!(lines(Section::Memory, &v)[1].value, "Off");
    }

    #[test]
    fn thousands_are_set_apart() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1_000), "1,000");
        assert_eq!(thousands(-1_234_567), "-1,234,567");
    }

    #[test]
    fn a_project_shows_its_own_settings() {
        let v = values();
        let rows = lines(Section::Projects, &v);
        let shown: Vec<&str> = rows.iter().map(|l| l.value.as_str()).collect();
        assert_eq!(shown[..4], ["site", "Violet", "Trunk", "pi"]);
        assert_eq!(rows[5].control, Control::Switch(false));
        assert_eq!(rows[6].control, Control::Fixed);
    }

    #[test]
    fn warriv_drives_only_a_project_with_a_quest_log() {
        let mut v = values();
        let p = v.project.as_mut().unwrap();
        p.log = false;
        assert_eq!(lines(Section::Projects, &v)[5].control, Control::Fixed);
        let p = v.project.as_mut().unwrap();
        p.drive = Some(true);
        p.held = true;
        let rows = lines(Section::Projects, &v);
        assert_eq!(rows[5].value, "On, shipping held");
        assert_eq!(rows[6].control, Control::Switch(true));
    }

    #[test]
    fn no_project_and_no_repository_are_said_not_offered() {
        let mut v = values();
        v.project.as_mut().unwrap().branches = None;
        assert_eq!(lines(Section::Projects, &v)[2].control, Control::Fixed);
        v.project = None;
        let rows = lines(Section::Projects, &v);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].control, Control::Fixed);
        // Room for a project's settings even before there is one.
        assert!(tallest(&v) >= height(Section::Projects, &values()));
    }

    #[test]
    fn many_hosts_are_counted() {
        let h = |n: usize| (0..n).map(|i| format!("h{i}")).collect::<Vec<_>>();
        assert_eq!(hosts_line(&h(0)), "None");
        assert_eq!(hosts_line(&h(2)), "h0, h1");
        assert_eq!(hosts_line(&h(5)), "h0, h1 and 3 more");
    }

    #[test]
    fn a_row_says_what_its_setting_is_now() {
        let v = values();
        let look = lines(Section::Appearance, &v);
        assert_eq!(look[0].value, Theme::default().label());
        assert_eq!(look[1].value, "Cascadia Mono");
        assert_eq!(look[2].value, "Screen 2");
        let n = lines(Section::General, &v);
        assert_eq!(n[2].control, Control::Switch(true));
        assert_eq!(n[2].value, "On");
        assert_eq!(n[3].control, Control::Switch(false));
        assert_eq!(n[4].value, "Without project names");
    }

    #[test]
    fn the_sessions_rows_show_the_defaults() {
        let v = values();
        let rows = lines(Section::Sessions, &v);
        let values: Vec<&str> = rows.iter().map(|l| l.value.as_str()).collect();
        assert_eq!(
            values,
            ["Default", "Extra high", "Default", "Default", "Off", "Off"]
        );
        assert_eq!(rows[4].control, Control::Switch(false));
        assert_eq!(rows[5].field, Field::TerminalSessions);
    }

    #[test]
    fn one_screen_is_said_not_offered() {
        let mut v = values();
        assert_eq!(lines(Section::Appearance, &v)[2].control, Control::List);
        v.screens.truncate(1);
        v.screen = Some(0);
        let row = &lines(Section::Appearance, &v)[2];
        assert_eq!(
            (row.value.as_str(), row.control),
            ("Screen 1", Control::Fixed)
        );
    }

    #[test]
    fn the_updates_row_checks_then_offers_what_it_found() {
        let mut v = values();
        let row = |v: &Values| {
            lines(Section::About, v)
                .into_iter()
                .find(|l| l.field == Field::Updates)
                .unwrap()
        };
        assert_eq!(row(&v).value, "Check now");
        assert_eq!(row(&v).control, Control::Button);
        v.checking = true;
        assert_eq!(row(&v).control, Control::Fixed);
        v.update = Some("1.0.0".into());
        assert_eq!(row(&v).value, "Update to 1.0.0");
        assert_eq!(row(&v).control, Control::Button);
    }

    #[test]
    fn a_dev_instance_offers_neither_startup_switch() {
        let mut v = values();
        v.autostart = None;
        v.explorer = None;
        let startup = lines(Section::General, &v);
        assert_eq!(startup[0].control, Control::Fixed);
        assert_eq!(startup[1].control, Control::Fixed);
    }

    #[test]
    fn the_keys_show_their_chords_and_listen_for_one() {
        // The note comes after every shortcut's row.
        const NOTE: usize = hotkey::COUNT;
        let mut v = values();
        let keys = lines(Section::Keys, &v);
        assert_eq!(keys[0].value, "Ctrl+Alt+Space");
        assert_eq!(keys[2].value, "Ctrl+Alt+W");
        assert_eq!(keys[4].value, "Ctrl+Space");
        assert_eq!(keys[0].control, Control::Button);
        assert_eq!(keys[NOTE].control, Control::Note);
        assert_eq!(
            keys[NOTE].value,
            "Click a shortcut, then press its new keys"
        );
        v.listening = Some(Action::Listen);
        let keys = lines(Section::Keys, &v);
        assert_eq!(keys[1].value, "Press the keys\u{2026}");
        assert_eq!(keys[0].value, "Ctrl+Alt+Space");
        assert!(keys[NOTE].value.starts_with("Esc keeps it"));
        v.keys_note = Some("Hold Ctrl, Alt or Win with the key".into());
        assert_eq!(
            lines(Section::Keys, &v)[NOTE].value,
            "Hold Ctrl, Alt or Win with the key"
        );
    }

    #[test]
    fn put_away_stones_are_brought_back_only_when_there_are_some() {
        let mut v = values();
        let row = |v: &Values| lines(Section::Memory, v)[5].clone();
        assert_eq!(
            (row(&v).value.as_str(), row(&v).control),
            ("None", Control::Fixed)
        );
        v.hidden = 2;
        assert_eq!(
            (row(&v).value.as_str(), row(&v).control),
            ("2, bring back", Control::Button)
        );
        assert_eq!(lines(Section::Memory, &v)[4].control, Control::Switch(true));
    }

    #[test]
    fn a_key_another_program_holds_says_so() {
        let mut v = values();
        v.keys[1].live = false;
        let keys = lines(Section::Keys, &v);
        assert_eq!(keys[1].value, "Ctrl+Alt+Home, taken");
        assert_eq!(
            keys[hotkey::COUNT].value,
            "Ctrl+Alt+Home is taken by another program"
        );
    }

    #[test]
    fn a_search_finds_rows_by_name_help_and_section_from_every_section() {
        let v = values();
        let found = |q: &str| search(q, &v).iter().map(|l| l.field).collect::<Vec<_>>();
        // By name, whatever the case.
        assert_eq!(found("THEME"), [Field::Theme]);
        // By what the help says: adding a town is about work in no project.
        assert!(found("no project").contains(&Field::Town(crate::town_settings::Row::Add)));
        // By section: every Backup row.
        assert_eq!(found("backup"), fields(Section::Backup, &v));
        // A note is no setting to find.
        assert!(!found("click a shortcut").contains(&Field::KeysNote));
        assert!(found("zzz").is_empty());
        assert_eq!(found("  theme "), [Field::Theme]);
    }

    #[test]
    fn tab_walks_only_the_rows_that_do_something() {
        let v = values();
        let at = |rows: &[Line], i: usize| {
            Some(Stop {
                field: rows[i].field,
                part: 0,
            })
        };
        let rows = lines(Section::About, &v);
        // Version only says; Updates is the one row to land on.
        assert_eq!(focus_step(&rows, None, 1), at(&rows, 1));
        assert_eq!(focus_step(&rows, at(&rows, 1), 1), at(&rows, 1));
        let rows = lines(Section::Projects, &v);
        // The Forge's switch comes last.
        assert_eq!(focus_step(&rows, None, -1), at(&rows, 7));
        // SSH hosts only says, so Tab steps over it.
        assert_eq!(focus_step(&rows, at(&rows, 2), 1), at(&rows, 4));
        // "And ships public" only says while Warriv does not drive.
        assert_eq!(focus_step(&rows, at(&rows, 5), 1), at(&rows, 7));
        assert_eq!(focus_step(&rows, at(&rows, 7), 1), at(&rows, 0));
        assert_eq!(focus_step(&[], None, 1), None);
    }

    fn vault_line(row: VaultRow, control: Control, parts: &[&str]) -> Line {
        Line {
            field: Field::Vault(row),
            label: "".into(),
            value: String::new(),
            control,
            help: "",
            parts: parts.iter().map(|p| p.to_string()).collect(),
            nested: false,
        }
    }

    #[test]
    fn tab_stops_at_each_field_key_and_button_of_a_form() {
        use crate::vault::secrets::Slot;
        let rows = vec![
            vault_line(VaultRow::FormTitle, Control::Note, &[]),
            vault_line(
                VaultRow::Input(Slot::Name),
                Control::Input {
                    secret: false,
                    shown: false,
                },
                &[],
            ),
            vault_line(
                VaultRow::Input(Slot::Value),
                Control::Input {
                    secret: true,
                    shown: false,
                },
                &[],
            ),
            vault_line(VaultRow::Wrong(Slot::Value), Control::Error, &[]),
            vault_line(VaultRow::FormButtons, Control::Buttons, &["Save", "Cancel"]),
        ];
        let walked: Vec<(usize, usize)> = stops(&rows).iter().map(|(i, s)| (*i, s.part)).collect();
        // The name, the value and its show key, Save and Cancel.
        assert_eq!(walked, [(1, 0), (2, 0), (2, 1), (4, 0), (4, 1)]);
        let cancel = Stop {
            field: Field::Vault(VaultRow::FormButtons),
            part: 1,
        };
        assert_eq!(
            focus_step(&rows, Some(cancel), 1).map(|s| s.field),
            Some(Field::Vault(VaultRow::Input(Slot::Name)))
        );
        // A stop stays on its row when rows above it come and go.
        assert_eq!(stop_row(&rows[2..], cancel), Some(2));
        assert_eq!(stop_row(&rows[..3], cancel), None);
        assert!(rows[4].in_parts() && !rows[0].in_parts());
        assert_eq!(rows[2].shape().kind, RowKind::Field { eye: true });
        assert_eq!(
            rows[4].shape().kind,
            RowKind::Buttons {
                n: 2,
                text: false,
                joined: false
            }
        );
    }

    #[test]
    fn the_secrets_section_picks_its_project_and_is_never_the_tallest() {
        let mut v = values();
        let rows = lines(Section::Secrets, &v);
        assert_eq!(rows[0].field, Field::Project);
        assert_eq!(rows[0].value, "site");
        assert_eq!(rows[0].control, Control::List);
        assert!(!tallest(&v).is_nan());
        // Which section is tallest moves as sections grow; what matters is
        // that it is one of the others, never the Secrets section.
        let others: Vec<f32> = Section::ALL
            .iter()
            .filter(|s| **s != Section::Secrets)
            .map(|s| height(*s, &v))
            .collect();
        assert!(others.iter().all(|h| *h <= tallest(&v)));
        assert!(others.contains(&tallest(&v)));
        v.project = None;
        assert_eq!(lines(Section::Secrets, &v)[0].control, Control::Fixed);
        // It stands after the identities, and the arrows reach it.
        assert_eq!(step(Section::Identities, 1), Section::Secrets);
        assert_eq!(step(Section::Secrets, 1), Section::Keys);
    }

    #[test]
    fn a_search_finds_no_form_field_or_button() {
        let v = values();
        let found = search("secret", &v);
        assert!(found.iter().all(|l| !l.in_parts()));
        // The Secrets section's picker is the Projects section's row, found
        // once, there.
        assert!(found.iter().all(|l| l.field != Field::Project));
    }

    #[test]
    fn the_arrow_keys_go_round_the_sections() {
        assert_eq!(step(Section::General, 1), Section::Appearance);
        assert_eq!(step(Section::Sessions, 1), Section::Projects);
        assert_eq!(step(Section::General, -1), Section::About);
        assert_eq!(step(Section::About, 1), Section::General);
    }
}
