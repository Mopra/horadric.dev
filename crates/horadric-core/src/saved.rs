//! What Horadric keeps on disk so it can pick up where it left off: the
//! sessions it owned, which column each project stands in, the recent
//! projects.
//!
//! No process survives a restart, but a conversation does: Claude Code can
//! resume one by id. A saved session comes back as a paused tile, and
//! clicking it runs `claude --resume <id>` in the same folder.

use std::collections::{BTreeMap, HashMap};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::agent::Agent;
use crate::backend::Backend;
use crate::rarity::Loot;
use crate::runeword::{Armed, OnProject, Runeword};
use crate::session::{Phase, Session};
use crate::title::Title;
use crate::towns::SavedTown;
use crate::usage::{Defaults, Usage};
use crate::warriv::{Drive, Heard};
use crate::worktree::Worktree;

/// Bumped when a change would make an older file mean something else.
pub const VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedState {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub sessions: Vec<SavedSession>,
    /// What the stash held when there was one. Read only to give each
    /// session its tile back, paused, and never written again.
    #[serde(default, skip_serializing)]
    pub stash: Vec<SavedSession>,
    #[serde(default)]
    pub clusters: Vec<SavedCluster>,
    /// How the tiles were folded in recent projects whose cluster is not
    /// up, so a project opened again comes back as it was left. Apart
    /// from `clusters`, since a cluster saved there stays up.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folds: Vec<SavedCluster>,
    /// The columns the tiles stand in, left to right, each a list of keys
    /// top to bottom: project keys, and the usage window's own. An order,
    /// never pixels, so it fits whatever screen comes next.
    #[serde(default)]
    pub columns: Vec<Vec<String>>,
    /// Newest first.
    #[serde(default)]
    pub recent: Vec<String>,
    /// Projects closed from their menu, kept down even with unfinished
    /// tasks until a session starts in them again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub closed: Vec<String>,
    /// Brothers' tiles hidden here, by tile id, oldest first. Their
    /// sessions run on there and are still listed, so only this keeps
    /// them off screen.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub far_hidden: Vec<String>,
    /// The sessions the human closed, newest first, for "Reopen closed
    /// session". See [`crate::reopen`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reopen: Vec<crate::reopen::Closed>,
    /// Start with Windows is switched on once, the first time Horadric runs.
    /// After that it is the user's call, so this remembers it was offered.
    #[serde(default)]
    pub autostart_offered: bool,
    /// The same for "Open in Horadric" in Explorer.
    #[serde(default)]
    pub explorer_offered: bool,
    /// The shared terminal window as left, top, right, bottom in physical
    /// pixels, as it was last left.
    #[serde(default)]
    pub stage: Option<[i32; 4]>,
    /// The session with the focus on the stage when the state was written,
    /// if it was open. Its project is the one the stage showed.
    #[serde(default)]
    pub on_stage: Option<String>,
    /// The order of each project's sessions on the stage, by project key.
    #[serde(default)]
    pub grids: BTreeMap<String, Vec<String>>,
    /// The size each project's browser pane lays its page out at, in CSS
    /// pixels, when it is not fitted to the pane.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub page_sizes: BTreeMap<String, [u32; 2]>,
    /// Where each project's browser pane stands beside the stage's grid,
    /// where it is not in it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub page_docks: BTreeMap<String, Dock>,
    /// The browsers popped out of the stage into windows of their own,
    /// by project key, each window as left, top, right, bottom in physical
    /// pixels.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub page_windows: BTreeMap<String, [i32; 4]>,
    /// Where each project's Arcane Sanctuary stands beside the stage's
    /// grid, where it is not in it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sky_docks: BTreeMap<String, Dock>,
    /// Each project's browser tabs as left, so a reload or a crash opens
    /// them again. Only the address: WebView2 has no way to give a page
    /// back its history.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pages: BTreeMap<String, SavedPages>,
    /// Each project's colour, by project key, as its place in the list of
    /// project colours.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub accents: BTreeMap<String, usize>,
    /// Model, effort and permission mode for the sessions Horadric starts.
    #[serde(default)]
    pub defaults: Defaults,
    /// The usage limits as last heard, so the usage window is not empty
    /// until the first reply after a restart.
    #[serde(default)]
    pub usage: Option<Usage>,
    /// Where the usage window was.
    #[serde(default)]
    pub usage_window: Option<SavedPanel>,
    /// The terminal's font size in DIPs, once changed from the default.
    #[serde(default)]
    pub font_size: Option<f32>,
    /// The terminal's font family, once one is picked from the tray.
    #[serde(default)]
    pub font_family: Option<String>,
    /// The theme picked from the tray, by its key. None is the first.
    #[serde(default)]
    pub theme: Option<String>,
    /// No notification when a session starts waiting on you.
    #[serde(default)]
    pub quiet: bool,
    /// Loot sounds when a turn finishes and when work lands, off until
    /// turned on from the tray.
    #[serde(default)]
    pub sounds: bool,
    /// The endpoint id of the microphone dictation listens to, picked in
    /// Settings. None is Windows' default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub microphone: Option<String>,
    /// Dictation is tidied by Haiku before it is typed, from Settings.
    #[serde(default)]
    pub dictation_tidy: bool,
    /// The companion follows the human's work in other programs, from
    /// Settings. Off until turned on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub companion: bool,
    /// The companion is on but paused. Kept, so a restart or a reload
    /// does not start it watching what the human paused it for.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub companion_paused: bool,
    /// The Whisper model dictation listens with, by its folder under
    /// `models`. None is the small English one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dictation_model: Option<String>,
    /// The language a multilingual model hears, Whisper's two letters.
    /// None is English.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dictation_language: Option<String>,
    /// Dictation is written as English whatever language is spoken, by
    /// Whisper's translate task.
    #[serde(default)]
    pub dictation_translate: bool,
    /// The model the human had before translating switched them to the
    /// small any-language one, put back when it is turned off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dictation_model_before_translate: Option<String>,
    /// The engine dictation hears English with, by `ears::Engine`'s name.
    /// None is automatic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dictation_engine: Option<String>,
    /// The Hireling's voice: on or off, which voice and how fast.
    #[serde(
        default,
        skip_serializing_if = "crate::speak_split::VoiceSetting::is_default"
    )]
    pub voice: crate::speak_split::VoiceSetting,
    /// Tristram's tile was hidden, from before there were several towns.
    /// Read once into [`SavedState::towns`] and never written again.
    #[serde(default, skip_serializing)]
    pub town_hidden: bool,
    /// The towns, Tristram first. Empty in a file from before towns; read
    /// it through [`SavedState::towns`].
    #[serde(default, rename = "towns", skip_serializing_if = "Vec::is_empty")]
    pub town_list: Vec<SavedTown>,
    /// The usage limits as last heard of each town's own Claude login, by
    /// the folder of its home. The machine's login is [`SavedState::usage`].
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub home_usage: BTreeMap<String, Usage>,
    /// Nothing moves inside Horadric: no ring round a working pane, no
    /// letters burning in, no gliding. Windows turning animations off does
    /// the same without this.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub still: bool,
    /// When a usage limit stops a session, switch to the account with the
    /// most left and go on. Off until turned on in the Settings window.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub switch_accounts: bool,
    /// New Claude sessions open in a terminal, not as a Folio, a chat.
    /// Off, so chats, until turned on in the Settings window. Its name is
    /// new: `chat_sessions` was the opposite switch, saved only when on,
    /// so a file can not tell whether it was turned off or never touched,
    /// and it is read no more.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub terminal_sessions: bool,
    /// What the human's Discord profile shows, off until chosen in the
    /// tray. Kept per instance, so a dev one stays off on its own.
    #[serde(default, skip_serializing_if = "Discord::is_off")]
    pub discord: Discord,
    /// Recall may answer from other projects' memory, on until turned off
    /// in Settings. It started off and was saved only when on, so a file
    /// without it is from then and reads as on: that is the one time
    /// everyone is moved over. Now it is always written, so a later off
    /// is in the file and stays off.
    #[serde(default = "yes")]
    pub recall_across: bool,
    /// The run of work the Discord presence counts from, so a reload
    /// carries on the clock on the profile instead of starting at zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<SavedRun>,
    /// The device name of the screen the columns stand on, when it is not
    /// the primary one.
    #[serde(default)]
    pub screen: Option<String>,
    /// Written by a Horadric that was still running. Only Quit writes it
    /// false, so a start that finds it true follows a crash, a kill or a
    /// logoff, and the sessions that were running start again.
    #[serde(default)]
    pub live: bool,
    /// Written while a start after a crash is young. A start that finds
    /// it true follows a crash soon after resuming, maybe caused by one of
    /// the sessions resumed, so it resumes nothing.
    #[serde(default)]
    pub recovering: bool,
    /// The newest release a notification told of, so each release is told
    /// of once, not at every start and every daily check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_told: Option<String>,
    /// Runewords cast on a project rather than a session, so a command
    /// that runs through a reload is still followed after it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runewords: Vec<OnProject>,
    /// The steps each project stone had when last cast, as
    /// `runeword::fingerprint`, by project key and label joined with a
    /// newline. A stone whose steps are not these is marked on the tome.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub stones_cast: BTreeMap<String, u64>,
    /// "Do not ask again" ticked when a click cast a stone: a click then
    /// casts without asking first.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cast_without_asking: bool,
    /// How long the ghost takes to reach a desktop click, in milliseconds,
    /// once the Thinking plate's slider moved it from the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop_glide_ms: Option<u32>,
    /// Whether the Hireling acts with no glide (docs/plan/skydive.md, step
    /// 5). None is on, the default since 2026-12-15, so a state file that
    /// never said is on too; only turning it off in Settings writes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hireling_instant: Option<bool>,
    /// How long the Hireling waits before it answers, from Settings.
    /// Normal, the default, is not written.
    #[serde(default, skip_serializing_if = "crate::hireling_hush::Pace::is_normal")]
    pub hireling_pause: crate::hireling_hush::Pace,
    /// How the Hireling hears: push to talk, the default since
    /// 2026-12-20 and not written, or the open microphone.
    #[serde(default, skip_serializing_if = "crate::talk_key::Mode::is_push")]
    pub hireling_talk_mode: crate::talk_key::Mode,
    /// The talk key and the second talk key by name ("Mouse 5"), as
    /// `talk_key::to_save` writes them: None the default, "" none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hireling_talk_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hireling_talk_key2: Option<String>,
    /// Whether the human chose the talk keys (`talk_key::chosen_before`):
    /// until then none is watched and the cube asks at its first start.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hireling_talk_key_chosen: bool,
    /// Whether sessions may take over programs on the human's own desktop,
    /// from the tray menu's Takeover. Asking, the default, is not written.
    #[serde(
        default,
        skip_serializing_if = "crate::takeover_programs::Mode::is_ask"
    )]
    pub takeover: crate::takeover_programs::Mode,
    /// Whether the Hireling works in programs that run as administrator,
    /// through the elevated helper and its own hooks
    /// (`hireling_stops::ELEVATED_SETTING`). Off, the default, until the
    /// human has tried those (docs/hireling-testing.md); the engine reads
    /// it from this file too.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hireling_elevated: bool,
    /// The Hireling's talker's model, once set from the default
    /// ([`crate::hireling_models::TALKER_MODEL`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hireling_talker_model: Option<String>,
    /// The Hireling's doer's model, once set from the default
    /// ([`crate::hireling_models::DOER_MODEL`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hireling_doer_model: Option<String>,
    /// The goals the Hireling works on and those that ended lately, so a
    /// reload goes on with them ([`crate::hireling_goals`]).
    #[serde(default, skip_serializing_if = "no_goals")]
    pub hireling_goals: crate::hireling_goals::Goals,
    /// The goals that ended and the human was not told of yet, the oldest
    /// first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hireling_goals_untold: Vec<crate::hireling_goals::Goal>,
    /// The human had the Hireling stopped, so its goals stay held after a
    /// reload until they speak again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hireling_goals_paused: bool,
    /// The goals' sessions whose turn that stop cut, still to be told to go
    /// on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hireling_goals_cut: Vec<String>,
    /// A stop still holds the running goals, also once the human spoke
    /// again: what they said was not acted on yet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hireling_goals_stopped: bool,
    /// Messages the Hireling holds for sessions that show a prompt.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hireling_held: Vec<crate::hireling_reach::Held>,
    /// Whether the Hireling's cube floats in fog (orb/float.rs). None is
    /// on, the default, so a state file that never said is on too; only
    /// turning it off in Settings writes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hireling_fog: Option<bool>,
    /// The simple cube: the flat one in place of the real stone, from
    /// Settings. Off, the default, is not written.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hireling_simple_cube: bool,
    /// Which face the Hireling shows, from Settings or the cube's menu.
    /// The cube, the default, is not written.
    #[serde(default, skip_serializing_if = "crate::edge::Face::is_cube")]
    pub hireling_face: crate::edge::Face,
    /// The built in stones the human put away, by label, which the tome
    /// leaves out until they are shown again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stones_hidden: Vec<String>,
    /// The order each project's stones were dragged to, by project key,
    /// as labels. A stone it does not name shows after the ones it does.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub stones_order: BTreeMap<String, Vec<String>>,
    /// The errands the human armed, by project key and label joined with
    /// a newline, as `stones_cast` is: the steps armed and the clock's
    /// last cast.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub errands: BTreeMap<String, Armed>,
    /// The projects Warriv drives, by project key, so the reload a ship
    /// causes keeps driving.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub drives: BTreeMap<String, Drive>,
    /// The events each project's Warriv already heard, by project key, so
    /// a reload wakes it only for new ones.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub warriv_heard: BTreeMap<String, Heard>,
    /// The projects whose drive the stop key stopped, by project key: their
    /// runner starts no quest until the human picks a mode or drives again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stopped: Vec<String>,
    /// The global shortcuts set in the Settings window, by what they do
    /// ("next", "listen", "stop"), each as its name ("Ctrl+Alt+Space").
    /// One not here has its default.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub hotkeys: BTreeMap<String, String>,
}

/// Whether no goal was ever given, so the state file says nothing of them.
fn no_goals(goals: &crate::hireling_goals::Goals) -> bool {
    *goals == Default::default()
}

/// A fresh state is what an empty file reads as, so a switch that starts
/// on is said once, in its serde default, and the two can not drift.
impl Default for SavedState {
    fn default() -> Self {
        serde_json::from_str("{}").expect("every field of the state has a default")
    }
}

fn yes() -> bool {
    true
}

/// The "Show on Discord" setting: whether Rich Presence is on, and whether
/// it may name the project. A Discord profile is public to the human's
/// friends and servers, so it starts off and names stay hidden until
/// allowed. The presence and the wiring read this one type.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Discord {
    #[default]
    Off,
    /// The counts and the state, never a project name.
    Unnamed,
    /// The project on the stage, or the busiest, as well.
    Named,
}

impl Discord {
    /// The choices in the Settings window's list, in order.
    pub const ALL: [Discord; 3] = [Discord::Off, Discord::Unnamed, Discord::Named];

    pub fn is_off(&self) -> bool {
        *self == Discord::Off
    }

    /// Whether the presence may say which project.
    pub fn names(self) -> bool {
        self == Discord::Named
    }

    /// Its line in the "Show on Discord" list.
    pub fn label(self) -> &'static str {
        match self {
            Discord::Off => "Off",
            Discord::Unnamed => "Without project names",
            Discord::Named => "With project names",
        }
    }
}

/// The side of the stage a browser or Sanctuary pane stands on, beside
/// the grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Left,
    Top,
    Right,
}

/// A pane beside the grid: its side, and its width, or its height
/// on top, in DIPs. None shares the stage half and half with the grid,
/// until the seam is dragged.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(from = "SavedDock")]
pub struct Dock {
    pub side: Side,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<f32>,
}

/// A dock as written, or as the first build that had one wrote it: only
/// a width, always on the right.
#[derive(Deserialize)]
#[serde(untagged)]
enum SavedDock {
    Placed {
        side: Side,
        #[serde(default)]
        size: Option<f32>,
    },
    Right(f32),
}

impl From<SavedDock> for Dock {
    fn from(d: SavedDock) -> Dock {
        match d {
            SavedDock::Placed { side, size } => Dock { side, size },
            SavedDock::Right(size) => Dock {
                side: Side::Right,
                size: Some(size),
            },
        }
    }
}

/// Whether a start brings back the sessions that were running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Carry {
    /// After Quit, or the first start: every session waits for a click.
    Paused,
    /// `app --reload`, handed over by the build before.
    Reload,
    /// The last Horadric ended without Quit.
    Crash,
    /// It ended without Quit twice in a row, the second time soon after
    /// resuming. Resuming again could be a loop.
    CrashLoop,
}

impl Carry {
    pub fn resumes(self) -> bool {
        matches!(self, Carry::Reload | Carry::Crash)
    }
}

impl SavedState {
    pub fn carry(&self, reload: bool) -> Carry {
        match (reload, self.live, self.recovering) {
            (true, _, _) => Carry::Reload,
            (false, true, false) => Carry::Crash,
            (false, true, true) => Carry::CrashLoop,
            (false, false, _) => Carry::Paused,
        }
    }

    /// The sessions to start again, once each.
    pub fn running_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = Vec::new();
        for s in self.sessions.iter().filter(|s| s.running) {
            if !ids.contains(&s.id) {
                ids.push(s.id.clone());
            }
        }
        ids
    }

    /// The towns, Tristram first, a file from before towns read as
    /// Tristram alone with its old hidden flag.
    pub fn towns(&self) -> Vec<SavedTown> {
        crate::towns::migrate(self.town_list.clone(), self.town_hidden)
    }

    /// Every project's tiles as last left, by key: the open clusters over
    /// the closed ones.
    pub fn places(&self) -> HashMap<String, SavedCluster> {
        (self.folds.iter().chain(&self.clusters))
            .map(|c| (c.key.clone(), c.clone()))
            .collect()
    }

    pub fn to_json(&self) -> String {
        let mut s = self.clone();
        s.version = VERSION;
        serde_json::to_string_pretty(&s).unwrap_or_default()
    }

    /// [`SavedState::read`] without saying whether anything was lost.
    pub fn from_json(bytes: &[u8]) -> SavedState {
        Self::read(bytes).0
    }

    /// The state, and whether the file was not read whole and should be
    /// set aside before the next save overwrites it. One bad value drops
    /// that value alone: a session written by hand with a typo must not
    /// take every other session with it. A file that is not JSON at all,
    /// or from a newer Horadric, reads as empty rather than half
    /// understood.
    pub fn read(bytes: &[u8]) -> (SavedState, bool) {
        let (mut s, damaged) = Self::read_raw(bytes);
        for stashed in std::mem::take(&mut s.stash) {
            if !s.sessions.iter().any(|t| t.id == stashed.id) {
                s.sessions.push(stashed);
            }
        }
        (s, damaged)
    }

    fn read_raw(bytes: &[u8]) -> (SavedState, bool) {
        if let Ok(s) = serde_json::from_slice::<SavedState>(bytes) {
            return if s.version <= VERSION {
                (s, false)
            } else {
                (SavedState::default(), true)
            };
        }
        let Ok(Value::Object(fields)) = serde_json::from_slice::<Value>(bytes) else {
            return (SavedState::default(), true);
        };
        let kept: Map<String, Value> = fields
            .into_iter()
            .filter_map(|(key, value)| salvage(&key, value).map(|v| (key, v)))
            .collect();
        match serde_json::from_value::<SavedState>(Value::Object(kept)) {
            Ok(s) if s.version <= VERSION => (s, true),
            _ => (SavedState::default(), true),
        }
    }
}

/// The part of one field of the state that reads: all of it, or the items
/// of a list or the entries of a map that read on their own.
fn salvage(key: &str, value: Value) -> Option<Value> {
    let reads = |v: &Value| {
        serde_json::from_value::<SavedState>(Value::Object(Map::from_iter([(
            key.to_string(),
            v.clone(),
        )])))
        .is_ok()
    };
    if reads(&value) {
        return Some(value);
    }
    let value = match value {
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .filter(|i| reads(&Value::Array(vec![i.clone()])))
                .collect(),
        ),
        Value::Object(entries) => Value::Object(
            entries
                .into_iter()
                .filter(|(k, v)| reads(&Value::Object(Map::from_iter([(k.clone(), v.clone())]))))
                .collect(),
        ),
        _ => return None,
    };
    reads(&value).then_some(value)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedSession {
    /// Horadric's id, kept so the tile is the same tile after a restart.
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub title: Option<Title>,
    /// Named in Horadric, see [`Session::renamed`].
    #[serde(default)]
    pub renamed: bool,
    pub cwd: String,
    /// The agent it runs, Claude for a file from before there was a choice.
    /// A session another agent ran does not read, and is dropped on its
    /// own, since its conversation is not Claude's to resume.
    #[serde(default)]
    pub agent: Agent,
    /// What the session was started with, `--model` and friends.
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub claude_session_id: Option<String>,
    #[serde(default)]
    pub prompted: bool,
    #[serde(default)]
    pub last_line: String,
    /// Its process was running when the state was written. A reload resumes
    /// exactly these; an ordinary start leaves every session paused.
    #[serde(default)]
    pub running: bool,
    /// A plain shell. It has no conversation, so it starts afresh.
    #[serde(default)]
    pub shell: bool,
    /// The host of an SSH terminal. It reconnects rather than resumes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh: Option<String>,
    /// The session's own git worktree, which a resume goes back into.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<Worktree>,
    /// What it changed, tested and landed, see [`Session::loot`].
    #[serde(default, skip_serializing_if = "is_default")]
    pub loot: Loot,
    /// The runeword it was given, see [`Session::runeword`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runeword: Option<Runeword>,
    /// A Folio chat, not a terminal: it resumes as a chat whatever new
    /// sessions open as.
    #[serde(default, skip_serializing_if = "is_false")]
    pub chat: bool,
    /// When the session was first seen, in seconds since 1970, so "started"
    /// on the Thinking plate and in refusals stays when it really began
    /// across a restart or a reload. None in a file from before it was kept,
    /// and for a session that moved here, which starts afresh.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created: Option<u64>,
    /// The prompts its terminal showed, for a reload to know of them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prompts: Vec<crate::prompts::Prompt>,
    /// It was at rest and showed none, as [`crate::prompts::at_rest`] asks.
    #[serde(default, skip_serializing_if = "is_false")]
    pub rested: bool,
    /// What answers it. Kept with the session and never worked out again
    /// from its arguments or the settings of the day: a conversation held
    /// on a local model for privacy must not resume on Anthropic because
    /// a default changed. Claude writes nothing, so a file from before
    /// there was a choice and one written now read the same.
    #[serde(default, skip_serializing_if = "Backend::is_claude")]
    pub backend: Backend,
    /// The model it last ran on, see [`Session::last_model`]. None in a
    /// file from before it was kept, and until the agent has named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_model: Option<String>,
}

fn is_default(loot: &Loot) -> bool {
    *loot == Loot::default()
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl SavedSession {
    pub fn from_session(s: &Session, args: Vec<String>, running: bool) -> Self {
        SavedSession {
            id: s.id.clone(),
            name: s.name.clone(),
            title: s.title.clone(),
            renamed: s.renamed,
            cwd: s.cwd.clone(),
            agent: Agent::Claude,
            args,
            claude_session_id: s.claude_session_id.clone(),
            prompted: s.prompted,
            last_line: s.last_line.clone(),
            running,
            shell: s.shell,
            ssh: s.ssh.clone(),
            worktree: s.worktree.clone(),
            loot: s.loot.clone(),
            runeword: s.runeword.clone(),
            chat: false,
            created: s
                .created
                .duration_since(SystemTime::UNIX_EPOCH)
                .ok()
                .map(|d| d.as_secs()),
            prompts: s.prompts.open(),
            rested: !s.unsure && matches!(s.phase, Phase::Idle | Phase::Done),
            backend: s.backend.clone(),
            last_model: s.last_model.clone(),
        }
    }

    /// The same session, answered by `backend`.
    pub fn on(self, backend: Backend) -> Self {
        SavedSession { backend, ..self }
    }

    /// The session as a paused tile.
    pub fn to_session(&self, now: SystemTime) -> Session {
        let mut s = Session::new(&self.id, &self.name, &self.cwd);
        s.title = self.title.clone();
        s.renamed = self.renamed;
        s.claude_session_id = self.claude_session_id.clone();
        s.prompted = self.prompted;
        s.last_line = self.last_line.clone();
        s.shell = self.shell;
        s.ssh = self.ssh.clone();
        s.worktree = self.worktree.clone();
        s.loot = self.loot.clone();
        s.runeword = self.runeword.clone();
        s.backend = self.backend.clone();
        s.last_model = self.last_model.clone();
        s.phase = Phase::Paused;
        s.since = now;
        s.created = self.created.map_or(now, |secs| {
            SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(secs)
        });
        s
    }

    /// Arguments for the agent to carry on: the original ones with its
    /// resume in front when there is a conversation to resume, and without
    /// any earlier resume or continue, which would fight it.
    pub fn launch_args(&self) -> Vec<String> {
        let id = self.claude_session_id.as_deref().filter(|_| self.prompted);
        self.agent.carry_on(id, &self.args)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedCluster {
    /// The project key the cluster shows. Where it stands is in
    /// `columns`: the `pinned`, `x`, `y` and `files_height` an older file
    /// has are read and ignored.
    pub key: String,
    #[serde(default)]
    pub collapsed: bool,
    /// The files tile folded down to its header.
    #[serde(default)]
    pub files_collapsed: bool,
    /// The tasks tile folded down to its header.
    #[serde(default)]
    pub tasks_collapsed: bool,
    /// The Runetome folded down to its header.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tome_collapsed: bool,
    /// The quests, the Runetome and the files hidden together, the cluster
    /// ending at its New chat row. Shown unless a click hid them, so a file
    /// from before reads as it looked.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lower_hidden: bool,
    /// A bot's earlier finished rounds shown as tiles rather than folded
    /// into one row, see `rounds::fold`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rounds_open: bool,
}

impl SavedCluster {
    /// A project never seen before: the cluster open, its files, quests
    /// and Runetome folded, so a new tile is small until asked for more.
    /// A file without `tome_collapsed` still reads it open, since that is
    /// how an open tome was written.
    pub fn fresh(key: &str) -> SavedCluster {
        SavedCluster {
            key: key.to_string(),
            collapsed: false,
            files_collapsed: true,
            tasks_collapsed: true,
            tome_collapsed: true,
            lower_hidden: false,
            rounds_open: false,
        }
    }
}

/// The folds to keep for projects whose cluster is not up: those in
/// `places` not among `clusters`, still wanted by `keep`, and not left as
/// a fresh one would be, by key so the file does not churn.
pub fn folds_kept<'a>(
    clusters: &[SavedCluster],
    places: impl IntoIterator<Item = &'a SavedCluster>,
    keep: impl Fn(&str) -> bool,
) -> Vec<SavedCluster> {
    let mut kept: Vec<SavedCluster> = places
        .into_iter()
        .filter(|p| !clusters.iter().any(|c| c.key == p.key))
        .filter(|p| keep(&p.key) && **p != SavedCluster::fresh(&p.key))
        .cloned()
        .collect();
    kept.sort_by(|a, b| a.key.cmp(&b.key));
    kept.dedup_by(|a, b| a.key == b.key);
    kept
}

/// A window that is not a project's: whether it was folded, and whether
/// it was locked, pinned to the top of its column.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SavedPanel {
    #[serde(default)]
    pub collapsed: bool,
    #[serde(default)]
    pub locked: bool,
}

/// A run of work as kept on disk, in unix seconds. See
/// `presence::Run`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedRun {
    pub start: u64,
    pub last_work: u64,
}

/// A project's browser tabs, left to right, and the one shown.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedPages {
    pub tabs: Vec<SavedTab>,
    #[serde(default)]
    pub active: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedTab {
    pub url: String,
    /// Names the tab until its page loads and says its own.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    /// The session whose agent works in it, which keeps it over a reload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver: Option<String>,
}

impl SavedPages {
    /// The tabs worth opening again, from each tab's address and title.
    /// A tab still blank has nothing to open, so it is left out and the
    /// shown one keeps its place among the rest. None when none is left.
    pub fn of(tabs: Vec<SavedTab>, active: usize) -> Option<SavedPages> {
        let blank = |t: &SavedTab| t.url.is_empty() || t.url == "about:blank";
        let before = tabs.iter().take(active).filter(|t| blank(t)).count();
        let tabs: Vec<SavedTab> = tabs.into_iter().filter(|t| !blank(t)).collect();
        if tabs.is_empty() {
            return None;
        }
        let active = active.saturating_sub(before).min(tabs.len() - 1);
        Some(SavedPages { tabs, active })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(url: &str) -> SavedTab {
        SavedTab {
            url: url.to_string(),
            title: String::new(),
            driver: None,
        }
    }

    #[test]
    fn blank_tabs_are_not_kept_and_the_shown_one_keeps_its_place() {
        let urls = |p: &SavedPages| p.tabs.iter().map(|t| t.url.clone()).collect::<Vec<_>>();
        let p = SavedPages::of(
            vec![
                tab("about:blank"),
                tab("https://a/"),
                tab(""),
                tab("https://b/"),
            ],
            3,
        )
        .unwrap();
        assert_eq!(urls(&p), ["https://a/", "https://b/"]);
        assert_eq!(p.active, 1);
        // A blank tab shown: its neighbour before it is.
        let p = SavedPages::of(vec![tab("https://a/"), tab("")], 1).unwrap();
        assert_eq!(p.active, 0);
        assert_eq!(SavedPages::of(vec![tab("about:blank")], 0), None);
        assert_eq!(SavedPages::of(Vec::new(), 0), None);
    }

    #[test]
    fn a_dock_reads_its_side_and_an_old_bare_width_as_the_right() {
        let d: Dock = serde_json::from_str(r#"{"side":"top","size":300.0}"#).unwrap();
        assert_eq!(
            d,
            Dock {
                side: Side::Top,
                size: Some(300.0)
            }
        );
        let old: Dock = serde_json::from_str("640.0").unwrap();
        assert_eq!(
            old,
            Dock {
                side: Side::Right,
                size: Some(640.0)
            }
        );
        let half = Dock {
            side: Side::Left,
            size: None,
        };
        for d in [d, half] {
            let written = serde_json::to_string(&d).unwrap();
            assert_eq!(serde_json::from_str::<Dock>(&written).unwrap(), d);
        }
    }

    #[test]
    fn a_stash_from_before_comes_back_as_tiles() {
        let tile = saved(&[], true);
        let stashed = SavedSession {
            id: "old-1".into(),
            running: false,
            ..saved(&[], true)
        };
        let old = serde_json::json!({
            "sessions": [tile],
            "stash": [stashed, tile],
        });
        let (s, damaged) = SavedState::read(old.to_string().as_bytes());
        assert!(!damaged);
        let ids: Vec<&str> = s.sessions.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["fix-1", "old-1"]);
        assert!(!serde_json::to_string(&s).unwrap().contains("stash"));
    }

    fn saved(args: &[&str], prompted: bool) -> SavedSession {
        SavedSession {
            id: "fix-1".into(),
            name: "fix".into(),
            title: Some(Title {
                text: "Fix the login".into(),
                custom: false,
            }),
            renamed: true,
            cwd: "C:/app".into(),
            agent: Agent::Claude,
            args: args.iter().map(|s| s.to_string()).collect(),
            claude_session_id: Some("abc".into()),
            prompted,
            last_line: String::new(),
            running: true,
            shell: false,
            ssh: None,
            worktree: None,
            loot: Loot::default(),
            runeword: None,
            chat: false,
            created: None,
            prompts: Vec::new(),
            rested: false,
            backend: Backend::Claude,
            last_model: None,
        }
    }

    #[test]
    fn the_last_model_is_kept_and_an_older_file_reads_without_one() {
        let none = saved(&[], true);
        let written = serde_json::to_string(&none).unwrap();
        assert!(!written.contains("last_model"));
        let read: SavedSession = serde_json::from_str(&written).unwrap();
        assert_eq!(read.last_model, None);
        let kept = SavedSession {
            last_model: Some("claude-opus-5-5[1m]".into()),
            ..none
        };
        let read: SavedSession =
            serde_json::from_str(&serde_json::to_string(&kept).unwrap()).unwrap();
        // Through a paused tile and back, as a pause and a save take it.
        let tile = read.to_session(SystemTime::now());
        assert_eq!(tile.last_model.as_deref(), Some("claude-opus-5-5[1m]"));
        let again = SavedSession::from_session(&tile, Vec::new(), false);
        assert_eq!(again.last_model, kept.last_model);
    }

    #[test]
    fn a_session_from_before_backends_is_claudes_and_claude_writes_no_mark() {
        let claude = saved(&["--model", "opus"], true);
        let written = serde_json::to_string(&claude).unwrap();
        assert!(!written.contains("backend"), "{written}");
        let read: SavedSession = serde_json::from_str(&written).unwrap();
        assert_eq!(read.backend, Backend::Claude);
        assert_eq!(read, claude);
        // A file from before there was a choice, as it was written then.
        let old = r#"{"id":"fix-1","name":"fix","cwd":"C:/app","args":["--model","opus"],
            "claude_session_id":"abc","prompted":true,"running":true}"#;
        let read: SavedSession = serde_json::from_str(old).unwrap();
        assert_eq!(read.backend, Backend::Claude);
    }

    #[test]
    fn a_local_session_comes_back_on_its_own_server() {
        let local = Backend::Local {
            server: "http://localhost:11434".into(),
        };
        let kept = saved(&["--model=qwen3:14b"], true).on(local.clone());
        let written = serde_json::to_string(&kept).unwrap();
        let read: SavedSession = serde_json::from_str(&written).unwrap();
        assert_eq!(read.backend, local);
        assert_eq!(read, kept);
        let state = SavedState {
            sessions: vec![kept.clone()],
            ..Default::default()
        };
        let (back, damaged) = SavedState::read(&serde_json::to_vec(&state).unwrap());
        assert!(!damaged);
        assert_eq!(back.sessions[0].backend, local);
        // And through the tile and back, which every save site goes.
        let tile = kept.to_session(SystemTime::now());
        assert_eq!(tile.backend, local);
        let again = SavedSession::from_session(&tile, kept.args.clone(), true);
        assert_eq!(again.backend, local);
        // One that does not read is dropped with the session, never
        // turned into Claude's.
        let broken = written.replace(r#"{"local":{"server":"#, r#"{"lokal":{"server":"#);
        assert!(serde_json::from_str::<SavedSession>(&broken).is_err());
    }

    #[test]
    fn a_session_keeps_when_it_started_across_a_restart() {
        let mut live = Session::new("fix-1", "fix", "C:/app");
        live.created = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000);
        let written =
            serde_json::to_string(&SavedSession::from_session(&live, Vec::new(), true)).unwrap();
        let read: SavedSession = serde_json::from_str(&written).unwrap();
        let later = live.created + std::time::Duration::from_secs(7200);
        assert_eq!(read.to_session(later).created, live.created);
        // A file from before it was kept starts it at the load.
        let old = saved(&[], true);
        assert!(!serde_json::to_string(&old).unwrap().contains("created"));
        assert_eq!(old.to_session(later).created, later);
    }

    #[test]
    fn a_chat_is_kept_as_one_and_a_terminal_writes_no_mark() {
        let terminal = saved(&[], true);
        let written = serde_json::to_string(&terminal).unwrap();
        assert!(!written.contains("chat"));
        let chat = SavedSession {
            chat: true,
            ..terminal
        };
        let read: SavedSession =
            serde_json::from_str(&serde_json::to_string(&chat).unwrap()).unwrap();
        assert!(read.chat);
    }

    #[test]
    fn only_a_start_after_quit_leaves_sessions_paused() {
        let state = |live, recovering| SavedState {
            live,
            recovering,
            ..Default::default()
        };
        assert_eq!(state(false, false).carry(false), Carry::Paused);
        assert_eq!(state(true, false).carry(false), Carry::Crash);
        assert_eq!(state(true, true).carry(false), Carry::CrashLoop);
        assert_eq!(state(false, false).carry(true), Carry::Reload);
        assert_eq!(state(true, true).carry(true), Carry::Reload);
        assert!(!Carry::CrashLoop.resumes());
        assert!(Carry::Crash.resumes());
    }

    #[test]
    fn the_hireling_acts_at_once_unless_told_otherwise_and_an_old_ask_is_dropped() {
        let old = SavedState::from_json(br#"{"version":1,"sessions":[]}"#);
        assert_eq!(old.hireling_instant, None);
        // A choice made while the Hireling could still be told to ask: the
        // file reads as ever, and the choice is gone from the next save.
        let asked = SavedState::from_json(
            br#"{"version":1,"hireling_ask":"always","hireling_pause":"long"}"#,
        );
        assert_eq!(asked.hireling_pause, crate::hireling_hush::Pace::Long);
        assert!(!serde_json::to_string(&asked)
            .unwrap()
            .contains("hireling_ask"));
        let on = SavedState::from_json(br#"{"version":1,"hireling_instant":true}"#);
        assert_eq!(on.hireling_instant, Some(true));
        let set = SavedState {
            hireling_instant: Some(false),
            ..SavedState::default()
        };
        let written = serde_json::to_string(&set).unwrap();
        assert!(written.contains(r#""hireling_instant":false"#));
        let plain = serde_json::to_string(&SavedState::default()).unwrap();
        assert!(!plain.contains("hireling_instant"));
        assert!(!plain.contains("hireling_pause"));
        use crate::hireling_hush::Pace;
        assert_eq!(old.hireling_pause, Pace::Normal);
        let long = SavedState::from_json(br#"{"version":1,"hireling_pause":"long"}"#);
        assert_eq!(long.hireling_pause, Pace::Long);
    }

    #[test]
    fn the_cube_floats_in_fog_unless_turned_off() {
        let old = SavedState::from_json(br#"{"version":1,"sessions":[]}"#);
        assert_eq!(old.hireling_fog, None);
        let off = SavedState {
            hireling_fog: Some(false),
            ..SavedState::default()
        };
        let written = serde_json::to_string(&off).unwrap();
        assert!(written.contains(r#""hireling_fog":false"#));
        assert!(!serde_json::to_string(&SavedState::default())
            .unwrap()
            .contains("hireling_fog"));
    }

    #[test]
    fn a_file_from_before_live_reads_as_after_quit() {
        let state = SavedState::from_json(br#"{"version":1,"sessions":[]}"#);
        assert_eq!(state.carry(false), Carry::Paused);
    }

    #[test]
    fn the_running_sessions_start_once_each() {
        let mut paused = saved(&[], true);
        paused.id = "paused".into();
        paused.running = false;
        let state = SavedState {
            sessions: vec![saved(&[], true), paused, saved(&[], true)],
            ..Default::default()
        };
        assert_eq!(state.running_ids(), vec!["fix-1"]);
    }

    #[test]
    fn resumes_with_the_original_arguments() {
        let s = saved(&["--model", "haiku"], true);
        assert_eq!(s.launch_args(), vec!["--resume", "abc", "--model", "haiku"]);
    }

    #[test]
    fn old_resume_and_continue_flags_are_dropped() {
        let s = saved(
            &["-c", "--resume", "old", "--model", "x", "--session-id=z"],
            true,
        );
        assert_eq!(s.launch_args(), vec!["--resume", "abc", "--model", "x"]);
        // A bare --resume followed by a flag has no value to drop.
        let s = saved(&["--resume", "--verbose"], true);
        assert_eq!(s.launch_args(), vec!["--resume", "abc", "--verbose"]);
    }

    #[test]
    fn a_session_another_agent_ran_is_dropped_and_the_rest_load() {
        let (state, damaged) = SavedState::read(
            br#"{"version":1,"sessions":[
                {"id":"a","name":"a","cwd":"C:/app","agent":"codex"},
                {"id":"b","name":"b","cwd":"C:/app","agent":"claude"}
            ],"agents_off":["grok"],"agent_defaults":{"codex":{}}}"#,
        );
        assert_eq!(state.sessions.len(), 1);
        assert_eq!(state.sessions[0].id, "b");
        // The file is set aside once, with the dropped session in it.
        assert!(damaged);
    }

    #[test]
    fn a_session_saved_before_agents_loads_as_claude() {
        let state = SavedState::from_json(
            br#"{"version":1,"sessions":[{"id":"a","name":"a","cwd":"C:/app"}]}"#,
        );
        assert_eq!(state.sessions[0].agent, Agent::Claude);
    }

    #[test]
    fn nothing_to_resume_before_the_first_prompt() {
        let s = saved(&["--model", "haiku"], false);
        assert_eq!(s.launch_args(), vec!["--model", "haiku"]);
    }

    #[test]
    fn a_closed_project_keeps_its_folds_while_recent_and_not_fresh() {
        let opened = |key: &str| SavedCluster {
            files_collapsed: false,
            ..SavedCluster::fresh(key)
        };
        let live = vec![opened("c:/up")];
        let places = [
            opened("c:/up"),
            opened("c:/b"),
            SavedCluster::fresh("c:/plain"),
            opened("c:/old"),
            opened("c:/a"),
        ];
        let kept = folds_kept(&live, &places, |k| k != "c:/old");
        let keys: Vec<&str> = kept.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(keys, ["c:/a", "c:/b"]);

        let state = SavedState {
            clusters: live,
            folds: kept,
            ..Default::default()
        };
        let back = SavedState::from_json(state.to_json().as_bytes()).places();
        assert!(!back["c:/b"].files_collapsed && back["c:/b"].tome_collapsed);
        assert!(back.contains_key("c:/up") && !back.contains_key("c:/plain"));
    }

    #[test]
    fn hidden_lower_tiles_are_kept_and_an_old_file_shows_them() {
        let old = br#"{"clusters":[{"key":"c:/app","files_collapsed":true}]}"#;
        assert!(!SavedState::from_json(old).clusters[0].lower_hidden);

        let hidden = SavedCluster {
            lower_hidden: true,
            ..SavedCluster::fresh("c:/shut")
        };
        // Closed, a project that hid them is not left as a fresh one is.
        let kept = folds_kept(&[], [&hidden], |_| true);
        let state = SavedState {
            folds: kept,
            ..Default::default()
        };
        let back = SavedState::from_json(state.to_json().as_bytes()).places();
        assert!(back["c:/shut"].lower_hidden);
    }

    #[test]
    fn round_trips_and_comes_back_paused() {
        let state = SavedState {
            sessions: vec![saved(&[], true)],
            clusters: vec![SavedCluster {
                key: "c:/app".into(),
                collapsed: false,
                files_collapsed: true,
                tasks_collapsed: true,
                tome_collapsed: true,
                lower_hidden: false,
                rounds_open: true,
            }],
            columns: vec![vec!["horadric:usage".into()], vec!["c:/app".into()]],
            recent: vec!["C:/app".into()],
            autostart_offered: true,
            explorer_offered: true,
            stage: Some([300, 12, 1300, 712]),
            on_stage: Some("fix-1".into()),
            grids: BTreeMap::from([("c:/app".into(), vec!["fix-1".into()])]),
            defaults: Defaults {
                effort: Some("high".into()),
                ..Default::default()
            },
            usage: Some(Usage {
                at: 7,
                ..Default::default()
            }),
            usage_window: Some(SavedPanel {
                collapsed: true,
                locked: true,
            }),
            font_size: Some(17.0),
            theme: Some("glass".into()),
            quiet: true,
            sounds: true,
            town_list: crate::towns::migrate(Vec::new(), true),
            still: true,
            switch_accounts: true,
            discord: Discord::Named,
            recall_across: true,
            run: Some(SavedRun {
                start: 100,
                last_work: 160,
            }),
            screen: Some(r"\\.\DISPLAY2".into()),
            runewords: vec![OnProject {
                project: "c:/app".into(),
                word: Runeword::new(
                    "Open the site",
                    vec![crate::runeword::Rune::Run {
                        command: "start http://localhost:3000".into(),
                        show: false,
                    }],
                ),
            }],
            ..Default::default()
        };
        let back = SavedState::from_json(state.to_json().as_bytes());
        assert_eq!(back.version, VERSION);
        assert_eq!(back.recall_across, state.recall_across);
        assert_eq!(back.runewords, state.runewords);
        assert_eq!(back.sessions, state.sessions);
        assert_eq!(back.clusters, state.clusters);
        assert_eq!(back.columns, state.columns);
        assert_eq!(back.stage, state.stage);
        assert_eq!(back.on_stage, state.on_stage);
        assert_eq!(back.grids, state.grids);
        assert_eq!(back.defaults, state.defaults);
        assert_eq!(back.usage, state.usage);
        assert_eq!(back.usage_window, state.usage_window);
        assert_eq!(back.font_size, state.font_size);
        assert_eq!(back.theme, state.theme);
        assert!(back.quiet);
        assert!(back.sounds);
        assert!(back.towns()[0].hidden);
        assert_eq!(back.town_list, state.town_list);
        assert!(back.still);
        assert!(back.switch_accounts);
        assert_eq!(back.discord, Discord::Named);
        assert_eq!(back.run, state.run);
        assert_eq!(back.screen, state.screen);
        let tile = back.sessions[0].to_session(SystemTime::now());
        assert_eq!(tile.phase, Phase::Paused);
        assert!(tile.prompted);
        assert_eq!(tile.title, state.sessions[0].title);
        assert!(tile.renamed);
    }

    #[test]
    fn a_bad_session_drops_that_session_alone() {
        let file = br#"{"version": 1, "recent": ["C:/app"], "quiet": true,
            "sessions": [
                {"id": "a", "name": "a", "cwd": "C:/p"},
                {"id": "b", "name": "b", "cwd": "C:/p", "runeword": "not a runeword"},
                {"id": "c", "name": "c", "cwd": "C:/p"}
            ],
            "grids": {"c:/p": ["a", "c"], "c:/q": 7},
            "font_size": "big"}"#;
        let (s, damaged) = SavedState::read(file);
        assert!(damaged);
        let ids: Vec<&str> = s.sessions.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, vec!["a", "c"]);
        assert_eq!(s.recent, vec!["C:/app"]);
        assert!(s.quiet);
        assert_eq!(s.grids.keys().collect::<Vec<_>>(), vec!["c:/p"]);
        assert_eq!(s.font_size, None);
    }

    #[test]
    fn recall_across_starts_on_and_an_off_once_saved_stays_off() {
        assert!(SavedState::default().recall_across);
        let before = SavedState::from_json(br#"{"version": 1, "quiet": true}"#);
        assert!(before.recall_across);
        let off = SavedState {
            recall_across: false,
            ..Default::default()
        };
        assert!(!SavedState::from_json(off.to_json().as_bytes()).recall_across);
    }

    #[test]
    fn discord_starts_off_and_a_value_it_does_not_know_turns_it_off() {
        assert_eq!(SavedState::default().discord, Discord::Off);
        assert!(!SavedState::default().to_json().contains("discord"));
        let unnamed = SavedState::from_json(br#"{"discord": "unnamed"}"#);
        assert_eq!(unnamed.discord, Discord::Unnamed);
        assert!(!unnamed.discord.names());
        let odd = SavedState::from_json(br#"{"discord": "loud", "quiet": true}"#);
        assert_eq!(odd.discord, Discord::Off);
        assert!(odd.quiet);
    }

    #[test]
    fn a_paused_companion_is_kept_and_an_unpaused_one_writes_nothing() {
        assert!(!SavedState::default().to_json().contains("companion"));
        let paused = SavedState {
            companion: true,
            companion_paused: true,
            ..Default::default()
        };
        let back = SavedState::from_json(paused.to_json().as_bytes());
        assert!(back.companion && back.companion_paused);
        // A file from before the pause was kept.
        let old = SavedState::from_json(br#"{"companion": true}"#);
        assert!(old.companion && !old.companion_paused);
    }

    #[test]
    fn discord_lines_are_in_order_and_only_named_names() {
        let labels: Vec<_> = Discord::ALL.iter().map(|d| d.label()).collect();
        assert_eq!(
            labels,
            ["Off", "Without project names", "With project names"]
        );
        assert_eq!(Discord::ALL.map(Discord::names), [false, false, true]);
    }

    #[test]
    fn an_old_hidden_town_comes_back_as_a_hidden_tristram_and_is_not_written_again() {
        let s = SavedState::from_json(br#"{"version":1,"town_hidden":true}"#);
        let towns = s.towns();
        assert_eq!(towns.len(), 1);
        assert!(towns[0].hidden);
        let mut s = s;
        s.town_list = towns;
        let text = s.to_json();
        assert!(!text.contains("town_hidden"));
        let back = SavedState::from_json(text.as_bytes());
        assert!(back.towns()[0].hidden);
    }

    #[test]
    fn a_good_file_is_not_set_aside() {
        let (_, damaged) = SavedState::read(SavedState::default().to_json().as_bytes());
        assert!(!damaged);
    }

    #[test]
    fn unreadable_or_newer_files_read_as_empty() {
        assert!(SavedState::read(b"not json").1);
        assert!(SavedState::read(br#"{"version": 99}"#).1);
        assert!(SavedState::read(br#"{"version": 99, "quiet": "no"}"#).1);
        assert_eq!(SavedState::from_json(b"not json"), SavedState::default());
        assert_eq!(
            SavedState::from_json(br#"{"version": 99, "recent": ["x"]}"#),
            SavedState::default()
        );
        assert!(SavedState::from_json(br#"{"recent": ["x"]}"#).recent.len() == 1);
    }

    #[test]
    fn a_file_with_popped_windows_still_reads() {
        let old = br#"{"version": 1, "sessions": [{"id": "a", "name": "a", "cwd": "C:/p",
            "placement": [0, 0, 800, 600], "popped": true}]}"#;
        let s = SavedState::from_json(old);
        assert_eq!(s.sessions[0].id, "a");
        assert!(s.grids.is_empty());
    }

    #[test]
    fn a_file_with_pinned_clusters_still_reads() {
        let old = br#"{"version": 1,
            "clusters": [{"key": "c:/app", "pinned": true, "x": 10, "y": -20,
                "collapsed": true, "files_collapsed": false, "files_height": 412.0}],
            "usage_window": {"pinned": true, "x": 5, "y": 6, "collapsed": true}}"#;
        let s = SavedState::from_json(old);
        assert_eq!(s.clusters[0].key, "c:/app");
        assert!(s.clusters[0].collapsed);
        assert!(s.usage_window.is_some_and(|u| u.collapsed && !u.locked));
        assert!(s.columns.is_empty());
    }

    #[test]
    fn a_file_from_before_reload_resumes_nothing() {
        let old = br#"{"version": 1, "sessions": [{"id": "a", "name": "a", "cwd": "C:/p"}]}"#;
        let s = SavedState::from_json(old);
        assert!(!s.sessions[0].running);
        assert!(!s.sessions[0].shell);
        assert_eq!(s.on_stage, None);
    }

    #[test]
    fn a_shell_comes_back_a_shell() {
        let mut s = saved(&[], false);
        s.shell = true;
        let back = SavedState::from_json(
            SavedState {
                sessions: vec![s],
                ..Default::default()
            }
            .to_json()
            .as_bytes(),
        );
        assert!(back.sessions[0].shell);
        assert!(back.sessions[0].to_session(SystemTime::now()).shell);
    }

    #[test]
    fn an_ssh_terminal_comes_back_to_its_host() {
        let mut s = saved(&[], false);
        s.shell = true;
        s.ssh = Some("myvps".into());
        let back = SavedState::from_json(
            SavedState {
                sessions: vec![s],
                ..Default::default()
            }
            .to_json()
            .as_bytes(),
        );
        let session = back.sessions[0].to_session(SystemTime::now());
        assert_eq!(session.ssh.as_deref(), Some("myvps"));
        assert_eq!(
            SavedSession::from_session(&session, Vec::new(), false)
                .ssh
                .as_deref(),
            Some("myvps")
        );
    }

    #[test]
    fn a_session_comes_back_to_its_worktree() {
        let mut s = saved(&[], true);
        s.worktree = Some(Worktree {
            path: "C:/app.fix".into(),
            main: "C:/app".into(),
            branch: "fix".into(),
            ports: Some(crate::worktree::Ports {
                first: 4100,
                count: 10,
            }),
        });
        let back = SavedState::from_json(
            SavedState {
                sessions: vec![s.clone()],
                ..Default::default()
            }
            .to_json()
            .as_bytes(),
        );
        let session = back.sessions[0].to_session(SystemTime::now());
        assert_eq!(session.worktree, s.worktree);
        assert_eq!(
            SavedSession::from_session(&session, Vec::new(), false).worktree,
            s.worktree
        );
    }
}
