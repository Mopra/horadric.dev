//! The tome's side of cloud stones: a stone with `"every"` and `"cloud":
//! true` is a schedule Claude's cloud runs, so it fires while this machine
//! is off. Arming one makes its trigger, disarming switches it off, and
//! the tome shows what the cloud last said of it.
//!
//! Every call to the cloud is a model turn on the human's subscription,
//! and a create starts unattended runs, so the fuses are these:
//! - nothing here calls the cloud on a timer: only the human's yes, their
//!   pick from a menu, a stone that was disarmed, and a tome that opens;
//! - one call in flight a stone, one a trigger, one list at a time, and no
//!   call is tried again by itself;
//! - no call while a usage limit is at 90 % or more;
//! - a stone is armed only once the cloud answered with a trigger's id;
//! - a trigger that could not be switched off is kept in a file and tried
//!   again when a tome next opens, and the human is told it may still
//!   fire.
//!
//! What calls the cloud runs on a thread, and what it found is heard on
//! the errands' next tick, a second later at most.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use horadric_core::cloud::{self, Facts, Spec, Trigger, When};
use horadric_core::runeword::{self, Armed, Stone};
use horadric_hooks::cloud::{self as helper, Cli};
use horadric_pty::headless;
use serde::{Deserialize, Serialize};

use super::cast_key;
use crate::app::{unix_now, App};
use crate::quests::Runner as _;
use crate::store;
use crate::toast::Kind;
use crate::window::project_name;

/// Where what must outlive the app is kept, beside its state.
const FILE: &str = "cloud-stones.json";

/// Where a file that did not read is put aside, so what it held of
/// schedules still to be switched off can be looked up by hand.
const BAD: &str = "cloud-stones.bad.json";

/// What the one list on its way is marked as.
const LIST: &str = "list";

/// How old the cloud's list may be before a tome that opens asks again.
const FRESH: u64 = 10 * 60;

/// Why nothing is asked of the cloud now.
const HOLD: &str = "A usage limit of the account is at 90 % or more, and every call to the \
                    cloud is a model turn.";

/// Where the human switches a schedule off by hand.
const WEB: &str = "claude.ai/code/routines";

const DAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

// The pure part.

/// A moment near `now` in the fewest words, in the local time `offset`
/// seconds ahead of UTC, as an errand cast here reads: "at 14:05" today,
/// "tomorrow at 14:05", "Sunday at 12:00" within the week, else the date.
fn moment(at: u64, now: u64, offset: i64) -> String {
    let local = at as i64 + offset;
    let (day, today) = (
        local.div_euclid(86_400),
        (now as i64 + offset).div_euclid(86_400),
    );
    let secs = local.rem_euclid(86_400);
    let time = format!("{:02}:{:02}", secs / 3600, secs % 3600 / 60);
    match day - today {
        0 => format!("at {time}"),
        -1 => format!("yesterday at {time}"),
        1 => format!("tomorrow at {time}"),
        2..=6 => {
            // 1 January 1970 was a Thursday.
            let name = DAYS[(day + 3).rem_euclid(7) as usize];
            format!("{name} at {time}")
        }
        _ => {
            let date = horadric_core::tasks::utc(day.max(0) as u64 * 86_400);
            format!("on {} at {time}", &date[..10])
        }
    }
}

/// The times of day a cron line in UTC fires at by the local clock, which
/// is `offset` seconds ahead of UTC now. None for a line that is not one
/// `cloud::cron` writes, which is then shown as it is.
pub(super) fn cron_here(line: &str, offset: i64) -> Option<String> {
    let fields: Vec<&str> = line.split_whitespace().collect();
    let [minute, hour, _, _, _] = fields.as_slice() else {
        return None;
    };
    let minute = minute.parse::<i64>().ok().filter(|m| (0..60).contains(m))?;
    let ahead = offset.div_euclid(60);
    let at = |hour: i64| {
        let local = (hour * 60 + minute + ahead).rem_euclid(1440);
        format!("{:02}:{:02}", local / 60, local % 60)
    };
    if *hour == "*" {
        // A zone half an hour off moves the minute too.
        return Some(format!(
            "every hour at {:02} past",
            (minute + ahead).rem_euclid(60)
        ));
    }
    if let Some(step) = hour.strip_prefix("*/") {
        let step = step.parse::<usize>().ok().filter(|s| (1..24).contains(s))?;
        let mut times: Vec<String> = (0..24).step_by(step).map(at).collect();
        times.sort();
        return Some(times.join(", "));
    }
    let hour = hour.parse::<i64>().ok().filter(|h| (0..24).contains(h))?;
    Some(at(hour))
}

/// What the human reads before arming a cloud stone: where it runs, under
/// whose account, on which copy of the work, when by this machine's
/// clock, and every step. `on` names the project.
pub(super) fn arm_text(stone: &Stone, on: &str, cron: &str, offset: i64) -> String {
    let when = stone
        .errand
        .as_ref()
        .map(|e| runeword::describe(e.every))
        .unwrap_or_default();
    let clock = match cron_here(cron, offset) {
        Some(here) => format!(
            "The cloud keeps the time in UTC, as the cron line \"{cron}\". By this PC's clock \
             today that is {here}, and it moves an hour when the clocks change."
        ),
        None => format!("The cloud keeps the time in UTC, as the cron line \"{cron}\"."),
    };
    format!(
        "Runs {when} in Claude's cloud, under your Claude account, whether this PC is on or \
         not. It works on GitHub's copy of the repository, so it sees only what is pushed, \
         and it gets none of your account's connectors.\n\n{clock}\n\n{}\n\nArming makes the \
         schedule now, which takes a moment. If its steps or its schedule change, or the \
         stone is removed, it is disarmed and its cloud schedule switched off.",
        runeword::ask_text(stone, on, false)
    )
}

/// The repository a schedule would run on, or why none can be made: the
/// cloud reads only GitHub, and the calls need a Claude Code that has
/// them. Unpushed commits do not hold a schedule as they hold a quest,
/// since it runs later and again.
pub(super) fn ready(facts: &Facts) -> Result<String, String> {
    if facts.cli.is_none_or(|v| v < cloud::CLI_LEAST) {
        let (a, b, c) = cloud::CLI_LEAST;
        return Err(format!(
            "A cloud schedule needs Claude Code {a}.{b}.{c} or newer."
        ));
    }
    facts
        .repo
        .clone()
        .ok_or_else(|| cloud::Unready::NoGitHub.why())
}

/// The armed stones to drop after the cloud was listed: those whose
/// trigger is switched off, ended or gone. One armed since the list was
/// asked for is kept, since the list may be older than its trigger, and
/// one missing from a list that is not `whole` is kept too: it may be on
/// a page that was not read.
pub(super) fn lost(
    armed: &BTreeMap<String, Armed>,
    triggers: &[Trigger],
    whole: bool,
    began: u64,
) -> Vec<String> {
    Armed::reconcile(armed, triggers)
        .lost
        .into_iter()
        .filter(|key| {
            let Some(a) = armed.get(key) else {
                return false;
            };
            let listed = triggers.iter().any(|t| Some(&t.id) == a.trigger.as_ref());
            a.last < began && (whole || listed)
        })
        .collect()
}

/// Whether a trigger still to be switched off is asked for again, now
/// that the cloud was listed: not when the cloud says it is off already,
/// or it is gone from a list that is `whole`.
pub(super) fn still_owed(id: &str, triggers: &[Trigger], whole: bool) -> bool {
    match triggers.iter().find(|t| t.id == id) {
        Some(t) => t.enabled && t.ended.is_none(),
        None => !whole,
    }
}

/// Horadric's schedules that fire with no armed stone to show them, as
/// id and name. Not those already being switched off (`leaving`), and not
/// one named as a stone being armed now (`arming`), whose trigger the
/// cloud may list before its create has answered.
pub(super) fn strays(
    armed: &BTreeMap<String, Armed>,
    triggers: &[Trigger],
    leaving: &[String],
    arming: &[String],
) -> Vec<(String, String)> {
    Armed::reconcile(armed, triggers)
        .unclaimed
        .into_iter()
        .filter(|id| !leaving.contains(id))
        .filter_map(|id| {
            let name = triggers.iter().find(|t| t.id == id)?.name.clone();
            (!arming.contains(&name)).then_some((id, name))
        })
        .collect()
}

/// The armed cloud stones of the project `key` whose stone is no longer
/// among `labels`, by the key they are armed under. The caller has made
/// sure the files the labels were read from read whole.
pub(super) fn gone(armed: &BTreeMap<String, Armed>, key: &str, labels: &[String]) -> Vec<String> {
    armed
        .iter()
        .filter(|(_, a)| a.trigger.is_some())
        .filter_map(|(ck, _)| Some((ck, ck.split_once('\n')?)))
        .filter(|(_, (project, label))| *project == key && !labels.iter().any(|l| l == label))
        .map(|(ck, _)| ck.clone())
        .collect()
}

/// Whether a file of stones can be believed when a stone is missing from
/// it: it is not there at all, or it reads as JSON. One caught half
/// written reads as neither, and must not switch a schedule off.
pub(super) fn trusted(exists: bool, text: &str) -> bool {
    !exists || serde_json::from_str::<serde_json::Value>(text).is_ok()
}

/// What a tome that opens, or the human, has to go on when the cloud's
/// list is weighed.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Look {
    /// The project has an armed cloud stone, so there is something to
    /// set against the cloud's list.
    pub relevant: bool,
    /// A list is on its way.
    pub listing: bool,
    /// How old the last list is, None when there is none.
    pub age: Option<u64>,
    /// A create may have made a trigger nothing here knows of.
    pub unsure: bool,
    /// A trigger is still to be switched off.
    pub owed: bool,
    /// The human asked for it.
    pub by_hand: bool,
}

/// Whether the cloud is asked for its list now. One at a time. The human
/// is always answered; a tome that opens asks only when it has an armed
/// cloud stone and the last list is older than [`FRESH`], or something is
/// left unsettled that only a list can settle.
pub(super) fn look_due(l: &Look) -> bool {
    if l.listing {
        return false;
    }
    l.by_hand || l.owed || l.unsure || (l.relevant && l.age.is_none_or(|age| age >= FRESH))
}

/// What a left click on a stone does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Click {
    /// It is being cast: offers to stop it.
    Stop,
    /// An errand not armed for its steps: asks to arm it.
    Arm,
    /// An armed cloud stone: its menu, where running it now is a pick.
    Menu,
    /// Cast on this PC.
    Cast,
}

/// What a left click on a stone does. `unarmed` says it is an errand not
/// armed for the steps it has now. A cloud stone is never cast by a click:
/// its work is the cloud's, and a click that ran it here would do on this
/// PC what the human armed for there. Nor does a click run it there, since
/// that is a model turn nobody asked for by name.
pub(super) fn click(casting: bool, cloud: bool, unarmed: bool) -> Click {
    match (casting, unarmed, cloud) {
        (true, ..) => Click::Stop,
        (_, true, _) => Click::Arm,
        (_, _, true) => Click::Menu,
        _ => Click::Cast,
    }
}

/// How a cloud stone shows in the tome.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct Face {
    /// Not armed: a click arms it.
    pub marked: bool,
    /// What stands under it while it is being armed.
    pub progress: Option<String>,
    /// Its ring: from its last run, or when it was armed, to its next.
    pub span: Option<(u64, u64)>,
    /// What hovering it adds.
    pub lines: Vec<String>,
}

/// How a cloud stone shows: being armed, not armed, or armed with what
/// the cloud last said of its trigger, in the local time `offset` seconds
/// ahead of UTC. `look` is the cloud's list and when it was made, None
/// when the cloud was never asked. Nothing is guessed from the clock
/// here: a time the cloud did not say is not shown.
pub(super) fn face(
    arming: bool,
    armed: Option<&Armed>,
    look: Option<(&[Trigger], u64)>,
    now: u64,
    offset: i64,
) -> Face {
    if arming {
        return Face {
            progress: Some("Arming".into()),
            lines: vec!["Being armed in Claude's cloud".into()],
            ..Face::default()
        };
    }
    let Some((armed, id)) = armed.and_then(|a| Some((a, a.trigger.as_deref()?))) else {
        return Face {
            marked: true,
            ..Face::default()
        };
    };
    let Some((triggers, as_of)) = look else {
        return Face {
            lines: vec![
                "Armed in Claude's cloud".into(),
                "Its times show once the cloud was asked".into(),
            ],
            ..Face::default()
        };
    };
    let said = format!("As the cloud said {}", moment(as_of, now, offset));
    let Some(t) = triggers.iter().find(|t| t.id == id) else {
        return Face {
            lines: vec![
                "Armed in Claude's cloud".into(),
                "Its times were not in the cloud's answer".into(),
                said,
            ],
            ..Face::default()
        };
    };
    let last = match t.last_fired {
        Some(at) => format!("Last ran in the cloud {}", moment(at, now, offset)),
        None => "Has not run in the cloud yet".into(),
    };
    let next = match t.next_run {
        Some(at) => format!("Next {}", moment(at, now, offset)),
        None => "Next run not known".into(),
    };
    Face {
        span: t
            .next_run
            .map(|next| (t.last_fired.unwrap_or(armed.last).min(next), next)),
        lines: vec![last, next, said],
        ..Face::default()
    }
}

// What is kept.

/// A trigger still to be switched off.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Off {
    id: String,
    /// The project folder the call is made from.
    dir: String,
    /// What the human knows it by: its stone's label, or its own name.
    name: String,
}

/// A trigger as the file keeps it: what the tome shows and what a new
/// schedule learns its environment from, and never its prompt.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Seen {
    id: String,
    name: String,
    #[serde(default)]
    cron: Option<String>,
    live: bool,
    #[serde(default)]
    last_fired: Option<u64>,
    #[serde(default)]
    next_run: Option<u64>,
    #[serde(default)]
    repo: Option<String>,
    #[serde(default)]
    environment: Option<String>,
}

impl Seen {
    fn of(t: &Trigger) -> Seen {
        Seen {
            id: t.id.clone(),
            name: t.name.clone(),
            cron: match &t.when {
                Some(When::Cron(line)) => Some(line.clone()),
                _ => None,
            },
            live: t.enabled && t.ended.is_none(),
            last_fired: t.last_fired,
            next_run: t.next_run,
            repo: t.repo.clone(),
            environment: t.environment.clone(),
        }
    }

    fn trigger(self) -> Trigger {
        Trigger {
            id: self.id,
            name: self.name,
            when: self.cron.map(When::Cron),
            enabled: self.live,
            ended: None,
            last_fired: self.last_fired,
            next_run: self.next_run,
            created: None,
            repo: self.repo,
            model: None,
            prompt: None,
            environment: self.environment,
        }
    }
}

/// The file's shape.
#[derive(Default, Serialize, Deserialize)]
struct Kept {
    #[serde(default)]
    off: Vec<Off>,
    #[serde(default)]
    unsure: u32,
    #[serde(default)]
    at: Option<u64>,
    #[serde(default)]
    whole: bool,
    #[serde(default)]
    triggers: Vec<Seen>,
}

/// What threads are at work on. Each mark is held by its thread, not by
/// what the thread reports: a thread that ends with no report, by a panic
/// or an early return, would else leave its stone marked as being armed
/// for the rest of the run.
#[derive(Clone, Default)]
struct Flags(Arc<Mutex<HashSet<String>>>);

impl Flags {
    fn set(&self) -> MutexGuard<'_, HashSet<String>> {
        // A thread that died holding the lock left the set whole.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn has(&self, key: &str) -> bool {
        self.set().contains(key)
    }

    fn all(&self) -> Vec<String> {
        self.set().iter().cloned().collect()
    }

    /// Marks `key` until what this gives is dropped. None when it is
    /// marked already.
    fn raise(&self, key: &str) -> Option<Raised> {
        self.set().insert(key.to_string()).then(|| Raised {
            flags: self.clone(),
            key: key.to_string(),
        })
    }
}

/// A mark in [`Flags`] for as long as this lives.
struct Raised {
    flags: Flags,
    key: String,
}

impl Drop for Raised {
    fn drop(&mut self) {
        self.flags.set().remove(&self.key);
    }
}

/// What the tome keeps of the cloud.
#[derive(Default)]
pub(in crate::app) struct State {
    /// What the threads found, heard on the next tick.
    back: Arc<Mutex<Vec<Back>>>,
    /// The stones being armed, by project key and label.
    arming: Flags,
    /// The stones a run now is on its way for, by project key and label.
    running: Flags,
    /// The triggers being switched off, by id.
    disabling: Flags,
    /// The one list on its way, as [`LIST`].
    listing: Flags,
    /// The file did not read when the app started and was put aside, which
    /// the human is told once.
    bad: bool,
    /// The first tick has been.
    started: bool,
    /// The cloud's triggers as last listed, and when.
    triggers: Vec<Trigger>,
    as_of: Option<u64>,
    /// Whether that list was all of them.
    whole: bool,
    /// How many creates may have made a trigger nothing here knows of:
    /// counted before each is asked for, so a create the app did not
    /// live to hear of still has the cloud listed when a tome next opens.
    unsure: u32,
    /// The triggers still to be switched off.
    off: Vec<Off>,
    /// Which tomes were last seen open, by project key.
    open: HashMap<String, bool>,
    /// The strays the human was last told of, so they are told once.
    told: Vec<String>,
}

impl State {
    /// What the last run of the app left in the file.
    pub(in crate::app) fn load() -> State {
        let (kept, bad) = store::dir().map(|d| read(&d)).unwrap_or_default();
        State {
            triggers: kept.triggers.into_iter().map(Seen::trigger).collect(),
            as_of: kept.at,
            whole: kept.whole,
            unsure: kept.unsure,
            off: kept.off,
            bad,
            ..State::default()
        }
    }

    /// Writes the file. An error is why what was to be kept is not.
    fn keep(&self) -> Result<(), String> {
        let kept = Kept {
            off: self.off.clone(),
            unsure: self.unsure,
            at: self.as_of,
            whole: self.whole,
            triggers: self.triggers.iter().map(Seen::of).collect(),
        };
        let dir = store::dir().ok_or("Horadric has no folder for its state.")?;
        write(&dir, &kept).map_err(|e| {
            eprintln!("horadric: cannot write {FILE}: {e}");
            format!("{FILE} could not be written: {e}.")
        })
    }

    /// The cloud's list and when it was made, None when it was never
    /// asked.
    fn look(&self) -> Option<(&[Trigger], u64)> {
        self.as_of.map(|at| (self.triggers.as_slice(), at))
    }
}

/// The file in `dir` as it was left, and whether it was there but did not
/// read. One that did not is moved aside rather than read as empty and
/// written over: it may name schedules still to be switched off.
fn read(dir: &Path) -> (Kept, bool) {
    let path = dir.join(FILE);
    let Ok(text) = std::fs::read_to_string(&path) else {
        // Not there is a first run.
        return (Kept::default(), path.exists());
    };
    match serde_json::from_str(text.trim_start_matches('\u{feff}')) {
        Ok(kept) => (kept, false),
        Err(e) => {
            eprintln!("horadric: {FILE} does not read: {e}");
            let aside = dir.join(BAD);
            if std::fs::rename(&path, &aside).is_err() {
                let _ = std::fs::write(&aside, &text);
            }
            (Kept::default(), true)
        }
    }
}

/// Writes the file in `dir` beside itself and moves it in place, so a
/// crash in the middle leaves the old file whole and never half of one.
fn write(dir: &Path, kept: &Kept) -> std::io::Result<()> {
    let text = serde_json::to_string_pretty(kept).map_err(std::io::Error::other)?;
    let temp = dir.join(format!("{FILE}.tmp"));
    std::fs::write(&temp, text)?;
    std::fs::rename(&temp, dir.join(FILE))
}

// The threads.

/// What a thread found.
enum Back {
    Armed {
        ck: String,
        /// The stone as it was when the human said yes.
        stone: Box<Stone>,
        result: Result<Trigger, NotMade>,
    },
    Off {
        off: Off,
        result: Result<(), String>,
    },
    Ran {
        ck: String,
        result: Result<(), String>,
    },
    Listed {
        began: u64,
        by_hand: bool,
        /// The triggers, and whether they are all of them.
        result: Result<(Vec<Trigger>, bool), String>,
    },
}

/// Why a schedule was not made.
struct NotMade {
    why: String,
    /// It is certain that no trigger of it is left to fire.
    unmade: bool,
}

/// Leaves what a thread found for the next tick.
fn push(back: &Mutex<Vec<Back>>, found: Back) {
    // A thread that died holding the lock left the list whole.
    back.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(found);
}

fn installed() -> Result<PathBuf, String> {
    headless::claude_exe().ok_or_else(|| "Claude Code is not installed.".to_string())
}

fn cli(exe: &Path) -> Cli<'_> {
    Cli {
        exe,
        unset: headless::ENV_REMOVE,
    }
}

/// Whether a list's answer says it holds every trigger. Only its own
/// word counts: an answer that does not say is not taken for all.
fn whole(stream: &str) -> bool {
    cloud::tool_result(stream).is_ok_and(|v| v["has_more"].as_bool() == Some(false))
}

/// Asks the cloud for every trigger of the account. A model turn.
fn list(dir: &Path) -> Result<(Vec<Trigger>, bool), String> {
    let exe = installed()?;
    let (triggers, reply) = helper::list(cli(&exe), dir).map_err(|f| f.why)?;
    Ok((triggers, whole(&reply.stream)))
}

/// Makes the schedule `name` for the project in `dir`. `known` is the
/// cloud's list as last seen, which its environment is learnt from; with
/// none there the cloud is listed first. Two model turns at most.
fn make(
    dir: &Path,
    name: &str,
    cron: &str,
    prompt: &str,
    known: &[Trigger],
) -> Result<Trigger, NotMade> {
    let before = |why: String| NotMade { why, unmade: true };
    let exe = headless::claude_exe();
    let repo = ready(&helper::facts(exe.as_deref(), dir)).map_err(before)?;
    let exe = exe.ok_or_else(|| before("Claude Code is not installed.".into()))?;
    let environment = match helper::environment(known, &repo) {
        Some(found) => found,
        None => {
            let (triggers, _) = helper::list(cli(&exe), dir).map_err(|f| before(f.why))?;
            helper::environment(&triggers, &repo).ok_or_else(|| {
                before(
                    "No cloud environment is known: the account has no cloud task to learn \
                     one from. Make one at https://claude.ai/code/routines."
                        .into(),
                )
            })?
        }
    };
    let spec = Spec {
        name: name.to_string(),
        when: When::Cron(cron.to_string()),
        prompt: prompt.to_string(),
        repo,
        environment,
        model: helper::model(None).to_string(),
    };
    match helper::create(cli(&exe), dir, &spec) {
        Ok((trigger, _)) => Ok(trigger),
        Err(f) => Err(NotMade {
            unmade: f.unmade,
            why: f.why,
        }),
    }
}

/// Stops trigger `id` from firing. A model turn.
fn switch_off(dir: &Path, id: &str) -> Result<(), String> {
    let exe = installed()?;
    helper::disable(cli(&exe), dir, id)
        .map(|_| ())
        .map_err(|f| f.why)
}

/// Fires trigger `id` now. A model turn.
fn run(dir: &Path, id: &str) -> Result<(), String> {
    let exe = installed()?;
    helper::run(cli(&exe), dir, id)
        .map(|_| ())
        .map_err(|f| f.why)
}

// The app's part.

impl App {
    /// Whether a usage limit holds every call to the cloud now, as it
    /// holds the runner.
    fn cloud_hold(&self) -> bool {
        self.too_full(unix_now()).is_some()
    }

    /// Where a call that belongs to no project that is still here is made
    /// from: any project's folder, since the triggers are the account's.
    fn cloud_dir(&self, wanted: &str) -> PathBuf {
        Some(PathBuf::from(wanted))
            .filter(|d| !wanted.is_empty() && d.is_dir())
            .or_else(|| self.clusters.iter().find_map(|c| self.project_dir(&c.key)))
            .unwrap_or_else(std::env::temp_dir)
    }

    /// What is asked before a cloud stone is armed, as title and text, or
    /// why it cannot be armed at all.
    pub(super) fn cloud_question(
        &self,
        key: &str,
        stone: &Stone,
    ) -> Result<(String, String), String> {
        if self.cloud_arming(key, &stone.label) {
            return Err("It is being armed already, which takes a moment.".into());
        }
        let offset = crate::questlog::utc_offset(unix_now());
        let (cron, _) = cloud::schedulable(stone, offset)?;
        let on = format!("GitHub's copy of {}", project_name(key));
        Ok((
            format!("Run {} in Claude's cloud?", stone.label),
            arm_text(stone, &on, &cron, offset),
        ))
    }

    /// Whether the stone of this label is being armed now.
    pub(super) fn cloud_arming(&self, key: &str, label: &str) -> bool {
        self.tome.cloud.arming.has(&cast_key(key, label))
    }

    /// Arms a cloud stone after the human's yes: makes its schedule on a
    /// thread, and arms it once the cloud answered with a trigger. Until
    /// then it shows as being armed and cannot be armed again.
    pub(super) fn arm_cloud(&mut self, key: &str, label: &str) {
        let ck = cast_key(key, label);
        if self.tome.cloud.arming.has(&ck) {
            return;
        }
        let Some(stone) = self
            .stones_of(key)
            .into_iter()
            .find(|s| s.label == label && s.cloud())
        else {
            return;
        };
        if self.armed(key, &stone).is_some() {
            return;
        }
        let title = format!("{label} is not armed");
        let offset = crate::questlog::utc_offset(unix_now());
        let (cron, prompt) = match cloud::schedulable(&stone, offset) {
            Ok(found) => found,
            Err(why) => return self.toasts.show(Kind::Failed, &title, &why),
        };
        if self.cloud_hold() {
            return self.toasts.show(Kind::Failed, &title, HOLD);
        }
        let Some(dir) = self.project_dir(key) else {
            return self
                .toasts
                .show(Kind::Failed, &title, "The project has no folder.");
        };
        let name = format!("{}{label}", Armed::NAMED);
        let state = &mut self.tome.cloud;
        let Some(raised) = state.arming.raise(&ck) else {
            return;
        };
        let known = state.triggers.clone();
        let back = Arc::clone(&state.back);
        // Written down before the cloud is asked: a create whose answer
        // the app does not live to hear may still have made a schedule.
        state.unsure += 1;
        let _ = state.keep();
        std::thread::spawn(move || {
            let result = make(&dir, &name, &cron, &prompt, &known);
            // Let go of before the report, so the tick that hears it
            // paints the stone as it then is.
            drop(raised);
            let stone = Box::new(stone);
            push(&back, Back::Armed { ck, stone, result });
        });
        self.toasts.show(
            Kind::Info,
            &format!("Arming {label} in the cloud"),
            "This takes a moment.",
        );
        self.redraw_tiles();
    }

    /// The armed errands as they are now, to set against what they are
    /// after a change. None when none has a trigger, so nothing is copied
    /// each second for a tome without cloud stones.
    pub(super) fn cloud_before(&self) -> Option<BTreeMap<String, Armed>> {
        let errands = &self.tome.errands;
        errands
            .values()
            .any(|a| a.trigger.is_some())
            .then(|| errands.clone())
    }

    /// Switches off the trigger of every stone that held one in `before`
    /// and holds it no longer: disarmed by hand, by a change to its steps
    /// or its clock, or because its stone is gone.
    pub(super) fn cloud_disarmed(&mut self, before: Option<BTreeMap<String, Armed>>) {
        let Some(before) = before else {
            return;
        };
        let offs: Vec<Off> = Armed::disarmed(&before, &self.tome.errands)
            .into_iter()
            .filter_map(|id| {
                let (ck, _) = before
                    .iter()
                    .find(|(_, a)| a.trigger.as_ref() == Some(&id))?;
                let (key, label) = ck.split_once('\n')?;
                let dir = self.project_dir(key);
                Some(Off {
                    id,
                    dir: dir.map_or_else(String::new, |d| d.to_string_lossy().into_owned()),
                    name: label.to_string(),
                })
            })
            .collect();
        self.cloud_off(offs);
    }

    /// Switches these triggers off, each on a thread. Each is written
    /// down first and struck only once the cloud says it is off, so one
    /// that fails, or that a usage limit holds, is tried again when a
    /// tome next opens.
    fn cloud_off(&mut self, offs: Vec<Off>) {
        if offs.is_empty() {
            return;
        }
        let hold = self.cloud_hold();
        for off in offs {
            let state = &mut self.tome.cloud;
            if !state.off.iter().any(|o| o.id == off.id) {
                state.off.push(off.clone());
            }
            if hold {
                self.toasts.show(
                    Kind::Failed,
                    &format!("{} may still run in the cloud", off.name),
                    &format!(
                        "{HOLD} Its schedule is not switched off yet. Switch it off at {}, or \
                         open the Runetome again once the limit has reset.",
                        cloud::link(&off.id)
                    ),
                );
                continue;
            }
            let Some(raised) = self.tome.cloud.disabling.raise(&off.id) else {
                continue;
            };
            let dir = self.cloud_dir(&off.dir);
            let back = Arc::clone(&self.tome.cloud.back);
            std::thread::spawn(move || {
                let result = switch_off(&dir, &off.id);
                drop(raised);
                push(&back, Back::Off { off, result });
            });
        }
        let _ = self.tome.cloud.keep();
    }

    /// Runs an armed cloud stone now, beside its clock: the human's pick
    /// from its menu.
    pub(super) fn cloud_run(&mut self, key: &str, label: &str) {
        let ck = cast_key(key, label);
        let trigger = self.tome.errands.get(&ck).and_then(|a| a.trigger.clone());
        let (Some(id), Some(dir)) = (trigger, self.project_dir(key)) else {
            return;
        };
        if self.cloud_hold() {
            let title = format!("{label} was not started");
            return self.toasts.show(Kind::Failed, &title, HOLD);
        }
        let Some(raised) = self.tome.cloud.running.raise(&ck) else {
            return;
        };
        let back = Arc::clone(&self.tome.cloud.back);
        std::thread::spawn(move || {
            let result = run(&dir, &id);
            drop(raised);
            push(&back, Back::Ran { ck, result });
        });
        self.toasts.show(
            Kind::Info,
            &format!("Starting {label} in the cloud"),
            "This takes a moment.",
        );
    }

    /// Whether the project with this key has anything of the cloud's in
    /// its tome: a cloud stone, armed or not.
    pub(super) fn cloud_relevant(&self, key: &str) -> bool {
        self.stones_of(key).iter().any(Stone::cloud)
    }

    /// Asks the cloud for its list when a tome opens, or with `by_hand`
    /// because the human asked. Never from a timer.
    pub(super) fn cloud_look(&mut self, key: &str, by_hand: bool) {
        let state = &self.tome.cloud;
        let now = unix_now();
        let here = format!("{key}
");
        let look = Look {
            relevant: (self.tome.errands.iter())
                .any(|(ck, a)| a.trigger.is_some() && ck.starts_with(&here)),
            listing: state.listing.has(LIST),
            age: state.as_of.map(|at| now.saturating_sub(at)),
            unsure: state.unsure > 0,
            owed: !state.off.is_empty(),
            by_hand,
        };
        if !look_due(&look) {
            return;
        }
        if self.cloud_hold() {
            if by_hand {
                self.toasts
                    .show(Kind::Failed, "The cloud was not asked", HOLD);
            }
            return;
        }
        let Some(dir) = self.project_dir(key) else {
            return;
        };
        let Some(raised) = state.listing.raise(LIST) else {
            return;
        };
        let back = Arc::clone(&state.back);
        std::thread::spawn(move || {
            let result = list(&dir);
            drop(raised);
            let found = Back::Listed {
                began: now,
                by_hand,
                result,
            };
            push(&back, found);
        });
        if by_hand {
            self.toasts.show(
                Kind::Info,
                "Asking the cloud for its schedules",
                "This takes a moment.",
            );
        }
    }

    /// Once a second, from the errands' tick: hears what the threads
    /// found, and sees which tomes opened since the last look. Seeing is
    /// all the tick does: a call follows only a tome that opened.
    pub(super) fn cloud_tick(&mut self) {
        if !std::mem::replace(&mut self.tome.cloud.started, true) && self.tome.cloud.bad {
            self.toasts.show(
                Kind::Failed,
                "What Horadric kept of the cloud did not read",
                &format!(
                    "Schedules that were still to be switched off may be forgotten, and may \
                     still run. Look at {WEB} and switch off what should not run. The file \
                     is kept as {BAD}."
                ),
            );
        }
        self.cloud_heard();
        let open: Vec<(String, bool)> = self
            .clusters
            .iter()
            .map(|c| (c.key.clone(), !c.tome_collapsed()))
            .collect();
        for (key, is_open) in open {
            let was = self.tome.cloud.open.insert(key.clone(), is_open);
            if is_open && was != Some(true) {
                self.cloud_look(&key, false);
            }
        }
    }

    /// Drops the armed cloud stones of the project `key` whose stone is
    /// no longer among `stones`, so their triggers are switched off. Not
    /// while the project's folder is away or a file of stones reads half
    /// written: a stone that is only out of sight keeps its schedule.
    /// True when one was dropped.
    pub(super) fn cloud_gone(&mut self, key: &str, stones: &[Stone]) -> bool {
        let labels: Vec<String> = stones.iter().map(|s| s.label.clone()).collect();
        let dropped = gone(&self.tome.errands, key, &labels);
        if dropped.is_empty() {
            return false;
        }
        let Some(dir) = self.project_dir(key).filter(|d| d.is_dir()) else {
            return false;
        };
        let files = [
            Some(horadric_hooks::tasks::config_file(&dir)),
            horadric_hooks::tasks::runewords_file(),
        ];
        let whole = files
            .iter()
            .flatten()
            .all(|f| trusted(f.exists(), &self.tome.text(f)));
        if !whole {
            return false;
        }
        for ck in &dropped {
            self.tome.errands.remove(ck);
        }
        true
    }

    /// Hears what the threads found since the last tick.
    fn cloud_heard(&mut self) {
        let back = {
            let mut heard = (self.tome.cloud.back.lock()).unwrap_or_else(PoisonError::into_inner);
            std::mem::take(&mut *heard)
        };
        for b in back {
            match b {
                Back::Armed { ck, stone, result } => self.cloud_armed(&ck, *stone, result),
                Back::Off { off, result } => {
                    let state = &mut self.tome.cloud;
                    match result {
                        Ok(()) => {
                            state.off.retain(|o| o.id != off.id);
                            if let Some(t) = state.triggers.iter_mut().find(|t| t.id == off.id) {
                                t.enabled = false;
                            }
                            self.toasts.show(
                                Kind::Done,
                                &format!("{}: its cloud schedule is off", off.name),
                                &format!(
                                    "It fires no more. It stays listed at {WEB}, the one place \
                                     it can be deleted."
                                ),
                            );
                        }
                        Err(why) => self.toasts.show(
                            Kind::Failed,
                            &format!("{} may still run in the cloud", off.name),
                            &format!(
                                "Its schedule could not be switched off: {why} Switch it off \
                                 at {}. Horadric tries again when the Runetome next opens.",
                                cloud::link(&off.id)
                            ),
                        ),
                    }
                    let _ = self.tome.cloud.keep();
                    self.redraw_tiles();
                }
                Back::Ran { ck, result } => {
                    let label = ck.split_once('\n').map_or(ck.as_str(), |(_, l)| l);
                    match result {
                        Ok(()) => self.toasts.show(
                            Kind::Done,
                            &format!("{label} runs in the cloud now"),
                            &format!("Its runs are listed at {WEB}."),
                        ),
                        Err(why) => self.toasts.show(
                            Kind::Failed,
                            &format!("{label} was not started in the cloud"),
                            &why,
                        ),
                    }
                }
                Back::Listed {
                    began,
                    by_hand,
                    result,
                } => {
                    match result {
                        Ok((triggers, whole)) => self.cloud_listed(began, triggers, whole),
                        // A tome that opened asked, not the human, so it
                        // fails in silence and asks again when one opens.
                        Err(why) if !by_hand => {
                            eprintln!("horadric: the cloud's schedules could not be read: {why}")
                        }
                        Err(why) => self.toasts.show(
                            Kind::Failed,
                            "The cloud's schedules could not be read",
                            &why,
                        ),
                    }
                }
            }
        }
    }

    /// The cloud answered a create: the stone is armed with the trigger
    /// it made, or nothing is armed and the human reads why.
    fn cloud_armed(&mut self, ck: &str, stone: Stone, result: Result<Trigger, NotMade>) {
        let (key, label) = ck.split_once('\n').unwrap_or(("", ck));
        match result {
            Ok(trigger) => {
                let now = unix_now();
                let offset = crate::questlog::utc_offset(now);
                // A stale arming under this key gives its trigger up.
                let before = self.cloud_before();
                self.tome
                    .errands
                    .insert(ck.to_string(), Armed::cloud(&stone, now, &trigger.id));
                self.cloud_disarmed(before);
                let next = match trigger.next_run {
                    Some(at) => format!("Its first run is {}.", moment(at, now, offset)),
                    None => "Its times show when the Runetome next opens.".into(),
                };
                let state = &mut self.tome.cloud;
                state.unsure = state.unsure.saturating_sub(1);
                state.triggers.retain(|t| t.id != trigger.id);
                state.triggers.push(trigger);
                let _ = state.keep();
                self.toasts.show(
                    Kind::Done,
                    &format!("{label} is armed in the cloud"),
                    &format!(
                        "{}: it runs whether this PC is on or not. {next}",
                        project_name(key)
                    ),
                );
                self.save();
            }
            Err(e) => {
                let more = if e.unmade {
                    let state = &mut self.tome.cloud;
                    state.unsure = state.unsure.saturating_sub(1);
                    let _ = state.keep();
                    " No schedule was made."
                } else {
                    " If the cloud made the schedule all the same, it is listed in the \
                     Runetome's header menu once the tome was opened again, to be switched \
                     off there."
                };
                self.toasts.show(
                    Kind::Failed,
                    &format!("{label} is not armed"),
                    &format!("{}{more}", e.why),
                );
            }
        }
        self.redraw_tiles();
    }

    /// The cloud's list came: stones whose trigger is lost are no longer
    /// armed, triggers still owed a switch off are asked for again, and
    /// the human is told once of schedules that fire with no stone.
    fn cloud_listed(&mut self, began: u64, triggers: Vec<Trigger>, whole: bool) {
        let dropped = lost(&self.tome.errands, &triggers, whole, began);
        for ck in &dropped {
            self.tome.errands.remove(ck);
            let (key, label) = ck.split_once('\n').unwrap_or(("", ck));
            self.toasts.show(
                Kind::Waiting,
                &format!("{label} is no longer armed"),
                &format!(
                    "{}: its cloud schedule was switched off or removed on the web. A click \
                     on the stone arms it again.",
                    project_name(key)
                ),
            );
        }
        let state = &mut self.tome.cloud;
        let owed: Vec<Off> = std::mem::take(&mut state.off)
            .into_iter()
            .filter(|o| still_owed(&o.id, &triggers, whole))
            .collect();
        state.off = owed.clone();
        state.triggers = triggers;
        state.as_of = Some(began);
        state.whole = whole;
        // A create still on its way may yet be lost.
        state.unsure = state.arming.all().len() as u32;
        self.cloud_off(owed);
        let strays = self.cloud_strays();
        let ids: Vec<String> = strays.iter().map(|(id, _)| id.clone()).collect();
        if !ids.is_empty() && ids != self.tome.cloud.told {
            let names: Vec<&str> = strays.iter().map(|(_, name)| name.as_str()).collect();
            self.toasts.show(
                Kind::Waiting,
                "Cloud schedules run with no stone",
                &format!(
                    "{}. Right click the Runetome's header to switch them off.",
                    names.join(", ")
                ),
            );
        }
        self.tome.cloud.told = ids;
        let _ = self.tome.cloud.keep();
        if !dropped.is_empty() {
            self.save();
        }
        self.redraw_tiles();
    }

    /// Horadric's schedules that fire with no armed stone, as id and
    /// name, from the cloud's last list.
    pub(super) fn cloud_strays(&self) -> Vec<(String, String)> {
        let state = &self.tome.cloud;
        let leaving: Vec<String> = state
            .off
            .iter()
            .map(|o| o.id.clone())
            .chain(state.disabling.all())
            .collect();
        let arming: Vec<String> = state
            .arming
            .all()
            .iter()
            .filter_map(|ck| ck.split_once('\n'))
            .map(|(_, label)| format!("{}{label}", Armed::NAMED))
            .collect();
        strays(&self.tome.errands, &state.triggers, &leaving, &arming)
    }

    /// Switches a stray schedule off, the human's pick from the tome's
    /// menu in the project with this key.
    pub(super) fn cloud_stray_off(&mut self, key: &str, id: &str) {
        let Some((id, name)) = self.cloud_strays().into_iter().find(|(i, _)| i == id) else {
            return;
        };
        let dir = self.project_dir(key);
        self.cloud_off(vec![Off {
            id,
            dir: dir.map_or_else(String::new, |d| d.to_string_lossy().into_owned()),
            name,
        }]);
    }

    /// When the cloud's list the tome shows was made, in words, None when
    /// the cloud was never asked.
    pub(super) fn cloud_as_of(&self) -> Option<String> {
        let now = unix_now();
        let offset = crate::questlog::utc_offset(now);
        Some(moment(self.tome.cloud.as_of?, now, offset))
    }

    /// How a cloud stone shows in the tome, None for any other stone.
    pub(super) fn cloud_face(
        &self,
        key: &str,
        stone: &Stone,
        now: u64,
        offset: i64,
    ) -> Option<Face> {
        if !stone.cloud() {
            return None;
        }
        Some(face(
            self.cloud_arming(key, &stone.label),
            self.armed(key, stone),
            self.tome.cloud.look(),
            now,
            offset,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horadric_core::runeword::{Errand, Every, Rune, Source, FOR_DEFAULT};

    /// 2026-10-05 00:00 UTC, a Monday.
    const MONDAY: u64 = 1_791_158_400;
    const HOUR: u64 = 3600;

    fn armed(list: &[(&str, Option<&str>, u64)]) -> BTreeMap<String, Armed> {
        list.iter()
            .map(|(key, trigger, last)| {
                let mut a: Armed =
                    serde_json::from_str(&format!(r#"{{"steps":7,"last":{last}}}"#)).unwrap();
                a.trigger = trigger.map(str::to_string);
                (key.to_string(), a)
            })
            .collect()
    }

    fn trigger(id: &str, name: &str, live: bool) -> Trigger {
        Trigger {
            id: id.into(),
            name: name.into(),
            when: Some(When::Cron("0 8 * * *".into())),
            enabled: live,
            ended: None,
            last_fired: None,
            next_run: None,
            created: None,
            repo: None,
            model: None,
            prompt: None,
            environment: None,
        }
    }

    fn stone() -> Stone {
        Stone {
            label: "Security check".into(),
            steps: Ok(vec![Rune::Say("Check the dependencies".into())]),
            source: Source::Project,
            about: String::new(),
            errand: Some(Errand {
                every: Every::Day(540),
                most: FOR_DEFAULT,
                bypass: false,
                cloud: true,
            }),
        }
    }

    #[test]
    fn a_click_never_casts_a_cloud_stone_here() {
        // Any other stone: armed by a click when it is an errand, else cast.
        assert_eq!(click(false, false, false), Click::Cast);
        assert_eq!(click(false, false, true), Click::Arm);
        // A cloud stone: asked to arm, and armed, its menu.
        assert_eq!(click(false, true, true), Click::Arm);
        assert_eq!(click(false, true, false), Click::Menu);
        // One being cast offers only to stop it, whose ever it is.
        for cloud in [false, true] {
            for unarmed in [false, true] {
                assert_eq!(click(true, cloud, unarmed), Click::Stop);
                assert_ne!(click(false, true, unarmed), Click::Cast);
            }
        }
    }

    #[test]
    fn a_cron_line_reads_in_the_local_clock() {
        // An hour ahead of UTC, as in a Danish winter.
        assert_eq!(cron_here("0 8 * * *", 3600).as_deref(), Some("09:00"));
        assert_eq!(cron_here("30 7 * * 1-5", 7200).as_deref(), Some("09:30"));
        // Behind UTC the same moment is the evening before.
        assert_eq!(cron_here("0 2 * * 0", -5 * 3600).as_deref(), Some("21:00"));
        // Half an hour off moves the minute, of an hourly one too.
        assert_eq!(cron_here("0 8 * * *", 19_800).as_deref(), Some("13:30"));
        assert_eq!(
            cron_here("0 * * * *", 19_800).as_deref(),
            Some("every hour at 30 past")
        );
        assert_eq!(
            cron_here("0 * * * *", 3600).as_deref(),
            Some("every hour at 00 past")
        );
        assert_eq!(
            cron_here("0 */6 * * *", 3600).as_deref(),
            Some("01:00, 07:00, 13:00, 19:00")
        );
        // Every line the core writes for a clock reads.
        for every in [
            Every::Span(3600),
            Every::Span(4 * 3600),
            Every::Span(24 * 3600),
            Every::Day(540),
            Every::Weekday(510),
            Every::Week(6, 30),
        ] {
            let line = cloud::cron(every, 3600).unwrap();
            assert!(cron_here(&line, 3600).is_some(), "{line}");
        }
        assert_eq!(
            cron_here(&cloud::cron(Every::Day(540), 3600).unwrap(), 3600).as_deref(),
            Some("09:00")
        );
        for odd in ["", "0 8 * *", "x 8 * * *", "0 1,2 * * *", "0 */0 * * *"] {
            assert_eq!(cron_here(odd, 0), None, "{odd}");
        }
    }

    #[test]
    fn arming_says_where_it_runs_and_when_by_the_local_clock() {
        let text = arm_text(&stone(), "GitHub's copy of widgets", "0 8 * * *", 3600);
        assert!(
            text.starts_with(
                "Runs every day at 09:00 in Claude's cloud, under your Claude account, \
                 whether this PC is on or not."
            ),
            "{text}"
        );
        assert!(text.contains("GitHub's copy of the repository"));
        assert!(text.contains("none of your account's connectors"));
        assert!(text.contains("\"0 8 * * *\". By this PC's clock today that is 09:00"));
        assert!(text.contains("On GitHub's copy of widgets:\n1. say"));
        assert!(text.contains("its cloud schedule switched off"));
        let odd = arm_text(&stone(), "x", "0 1,2 * * *", 3600);
        assert!(odd.contains("as the cron line \"0 1,2 * * *\".\n"));
    }

    #[test]
    fn a_schedule_needs_github_and_a_new_enough_cli() {
        let facts = Facts {
            cli: Some(cloud::CLI_LEAST),
            repo: Some("https://github.com/acme/widgets".into()),
            // Neither holds a schedule, which runs later and again.
            unpushed: 3,
            out: cloud::MOST,
        };
        assert_eq!(
            ready(&facts).as_deref(),
            Ok("https://github.com/acme/widgets")
        );
        let old = Facts {
            cli: Some((2, 1, 0)),
            ..facts.clone()
        };
        assert!(ready(&old).unwrap_err().contains("Claude Code"));
        let none = Facts {
            cli: None,
            ..facts.clone()
        };
        assert!(ready(&none).is_err());
        let local = Facts { repo: None, ..facts };
        assert!(ready(&local).unwrap_err().contains("GitHub"));
    }

    #[test]
    fn a_stone_is_lost_only_when_the_cloud_surely_says_so() {
        let held = armed(&[
            ("p\nFine", Some("trig_1"), 100),
            ("p\nOff", Some("trig_2"), 100),
            ("p\nGone", Some("trig_3"), 100),
            ("p\nHere", None, 100),
            // Armed while the list was on its way.
            ("p\nNew", Some("trig_4"), 500),
        ]);
        let listed = [
            trigger("trig_1", "horadric: Fine", true),
            trigger("trig_2", "horadric: Off", false),
        ];
        assert_eq!(lost(&held, &listed, true, 500), ["p\nGone", "p\nOff"]);
        // A list that is not all of them proves no trigger gone.
        assert_eq!(lost(&held, &listed, false, 500), ["p\nOff"]);
        // Later, the new one is as old as the rest.
        assert_eq!(
            lost(&held, &listed, true, 501),
            ["p\nGone", "p\nNew", "p\nOff"]
        );
        assert!(lost(&held, &listed, true, 100).is_empty());
        let mut ended = trigger("trig_1", "horadric: Fine", true);
        ended.ended = Some("expired".into());
        assert_eq!(lost(&held, &[ended], false, 500), ["p\nFine"]);
    }

    #[test]
    fn a_trigger_owed_a_switch_off_is_asked_for_again_until_it_is_off() {
        let listed = [
            trigger("trig_1", "horadric: On", true),
            trigger("trig_2", "horadric: Off", false),
        ];
        assert!(still_owed("trig_1", &listed, true));
        assert!(!still_owed("trig_2", &listed, true));
        // Deleted on the web, or on a page that was not read.
        assert!(!still_owed("trig_3", &listed, true));
        assert!(still_owed("trig_3", &listed, false));
    }

    #[test]
    fn strays_are_our_live_schedules_that_no_stone_holds() {
        let held = armed(&[("p\nDaily", Some("trig_1"), 100)]);
        let mut quest = trigger("trig_5", "horadric: Fix the login redirect", true);
        quest.when = Some(When::Once(MONDAY));
        let listed = [
            trigger("trig_1", "horadric: Daily", true),
            trigger("trig_2", "horadric: Stray", true),
            trigger("trig_3", "horadric: Old", false),
            trigger("trig_4", "Widgets build check", true),
            quest,
            trigger("trig_6", "horadric: Leaving", true),
            trigger("trig_7", "horadric: Weekly", true),
        ];
        let all = strays(&held, &listed, &[], &[]);
        let ids: Vec<&str> = all.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["trig_2", "trig_6", "trig_7"]);
        assert_eq!(all[0].1, "horadric: Stray");
        // One being switched off, and one whose stone is being armed now.
        let fewer = strays(
            &held,
            &listed,
            &["trig_6".to_string()],
            &["horadric: Weekly".to_string()],
        );
        assert_eq!(fewer, [("trig_2".to_string(), "horadric: Stray".to_string())]);
    }

    #[test]
    fn a_stone_gone_from_its_project_gives_its_arming_up() {
        let held = armed(&[
            ("p\nDaily", Some("trig_1"), 100),
            ("p\nWeekly", Some("trig_2"), 100),
            ("p\nHere", None, 100),
            ("q\nDaily", Some("trig_3"), 100),
        ]);
        let labels = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(gone(&held, "p", &labels(&["Daily", "Weekly"])).is_empty());
        assert_eq!(gone(&held, "p", &labels(&["Daily"])), ["p\nWeekly"]);
        // One cast here has nothing in the cloud, and stays as it was.
        assert_eq!(gone(&held, "p", &[]), ["p\nDaily", "p\nWeekly"]);
        assert_eq!(gone(&held, "q", &labels(&["Other"])), ["q\nDaily"]);
        assert!(gone(&held, "r", &[]).is_empty());
    }

    #[test]
    fn a_half_written_file_is_not_believed() {
        assert!(trusted(false, ""));
        assert!(trusted(true, "{\"runewords\": []}"));
        assert!(!trusted(true, ""));
        assert!(!trusted(true, "{\"runewords\": ["));
    }

    #[test]
    fn the_cloud_is_listed_when_a_tome_opens_and_has_cause() {
        let tome = Look {
            relevant: true,
            ..Look::default()
        };
        assert!(look_due(&tome));
        let with = |change: fn(&mut Look)| {
            let mut l = tome;
            change(&mut l);
            look_due(&l)
        };
        assert!(!with(|l| l.age = Some(FRESH - 1)));
        assert!(with(|l| l.age = Some(FRESH)));
        assert!(!with(|l| l.relevant = false));
        // One at a time, whoever asks.
        assert!(!with(|l| l.listing = true));
        assert!(!with(|l| {
            l.listing = true;
            l.by_hand = true;
        }));
        // The human, and what only a list settles, do not wait for age.
        let fresh = |change: fn(&mut Look)| {
            let mut l = Look {
                age: Some(1),
                ..Look::default()
            };
            change(&mut l);
            look_due(&l)
        };
        assert!(!fresh(|_| {}));
        assert!(fresh(|l| l.by_hand = true));
        assert!(fresh(|l| l.owed = true));
        assert!(fresh(|l| l.unsure = true));
    }

    #[test]
    fn a_cloud_stone_shows_what_the_cloud_said_and_guesses_nothing() {
        let now = MONDAY + 10 * HOUR;
        let held = armed(&[("p\nDaily", Some("trig_1"), now - 2 * HOUR)]);
        let a = held.get("p\nDaily");
        // Being armed, whatever else is known.
        let arming = face(true, None, None, now, 0);
        assert_eq!(arming.progress.as_deref(), Some("Arming"));
        assert!(!arming.marked);
        assert_eq!(arming.span, None);
        // Not armed, and armed for here with no trigger: a click arms it.
        assert!(face(false, None, None, now, 0).marked);
        let here = armed(&[("p\nDaily", None, now)]);
        assert!(face(false, here.get("p\nDaily"), None, now, 0).marked);
        // Armed, the cloud never asked: no times, and no ring to fill.
        let unasked = face(false, a, None, now, 0);
        assert!(!unasked.marked);
        assert_eq!(unasked.span, None);
        assert_eq!(unasked.lines[0], "Armed in Claude's cloud");
        // Armed, and the cloud said when it ran and runs next.
        let mut t = trigger("trig_1", "horadric: Daily", true);
        t.next_run = Some(MONDAY + 32 * HOUR);
        let listed = [t.clone()];
        let look = Some((&listed[..], now - HOUR));
        let fresh = face(false, a, look, now, 3600);
        assert_eq!(
            fresh.lines,
            [
                "Has not run in the cloud yet",
                "Next tomorrow at 09:00",
                "As the cloud said at 10:00"
            ]
        );
        // Not run yet, its ring fills from when it was armed.
        assert_eq!(fresh.span, Some((now - 2 * HOUR, MONDAY + 32 * HOUR)));
        t.last_fired = Some(MONDAY + 8 * HOUR);
        let listed = [t];
        let ran = face(false, a, Some((&listed[..], now - HOUR)), now, 3600);
        assert_eq!(ran.lines[0], "Last ran in the cloud at 09:00");
        assert_eq!(ran.span, Some((MONDAY + 8 * HOUR, MONDAY + 32 * HOUR)));
        // Armed, and its trigger was not in the answer.
        let other = [trigger("trig_9", "horadric: Other", true)];
        let missing = face(false, a, Some((&other[..], now)), now, 0);
        assert!(!missing.marked);
        assert_eq!(missing.span, None);
        assert_eq!(missing.lines[1], "Its times were not in the cloud's answer");
    }

    #[test]
    fn a_moment_reads_in_the_local_day() {
        let now = MONDAY + 10 * HOUR;
        assert_eq!(moment(now + HOUR, now, 0), "at 11:00");
        assert_eq!(moment(now + 13 * HOUR, now, 7200), "tomorrow at 01:00");
        assert_eq!(moment(now - 24 * HOUR, now, 0), "yesterday at 10:00");
        assert_eq!(
            moment(MONDAY + 6 * 24 * HOUR + 12 * HOUR, now, 0),
            "Sunday at 12:00"
        );
        assert_eq!(
            moment(MONDAY + 9 * 24 * HOUR, now, 0),
            "on 2026-10-14 at 00:00"
        );
    }

    #[test]
    fn a_mark_is_let_go_of_however_its_thread_ends() {
        let state = State::default();
        for flags in [
            &state.arming,
            &state.listing,
            &state.disabling,
            &state.running,
        ] {
            let raised = flags.raise("a").unwrap();
            assert!(flags.has("a") && !flags.has("b"));
            // One call in flight a stone, a trigger, a list.
            assert!(flags.raise("a").is_none());
            let dies = std::thread::spawn(move || {
                let _raised = raised;
                panic!("as a thread might");
            });
            assert!(dies.join().is_err());
            assert!(!flags.has("a") && flags.all().is_empty());
            // An early return lets go as well.
            let early = |flags: &Flags| {
                let _raised = flags.raise("a")?;
                None::<()>
            };
            assert_eq!(early(flags), None);
            assert!(flags.raise("a").is_some());
        }
        // A thread that died while it reported loses no other's report.
        let back = Arc::new(Mutex::new(Vec::new()));
        let held = Arc::clone(&back);
        let dies = std::thread::spawn(move || {
            let _lock = held.lock().unwrap();
            panic!("as a thread might");
        });
        assert!(dies.join().is_err());
        let found = Back::Ran {
            ck: "p\nDaily".into(),
            result: Ok(()),
        };
        push(&back, found);
        assert_eq!(back.lock().unwrap_or_else(PoisonError::into_inner).len(), 1);
    }

    /// An empty folder of this test's own.
    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "horadric-cloud-stones-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_file_is_replaced_whole_and_a_bad_one_is_put_aside() {
        let dir = folder("file");
        // No file is a first run, not a bad one.
        let (first, bad) = read(&dir);
        assert!(first.off.is_empty() && !bad);
        let kept = Kept {
            off: vec![Off {
                id: "trig_01EXAMPLE".into(),
                dir: String::new(),
                name: "Daily".into(),
            }],
            ..Kept::default()
        };
        write(&dir, &kept).unwrap();
        write(&dir, &kept).unwrap();
        assert!(!dir.join(format!("{FILE}.tmp")).exists());
        let (back, bad) = read(&dir);
        assert_eq!(back.off, kept.off);
        assert!(!bad);
        // Half a file: put aside as it was, told, and not read as empty
        // only to be written over.
        let half = &std::fs::read_to_string(dir.join(FILE)).unwrap()[..40];
        std::fs::write(dir.join(FILE), half).unwrap();
        let (empty, bad) = read(&dir);
        assert!(empty.off.is_empty() && bad);
        assert!(!dir.join(FILE).exists());
        assert_eq!(std::fs::read_to_string(dir.join(BAD)).unwrap(), half);
        // The next run starts clean and is not told again.
        assert!(!read(&dir).1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_kept_trigger_comes_back_as_it_was_seen() {
        let mut t = trigger("trig_1", "horadric: Daily", true);
        t.next_run = Some(MONDAY);
        t.repo = Some("https://github.com/acme/widgets".into());
        t.environment = Some("env_01EXAMPLE".into());
        t.prompt = Some("Check the dependencies".into());
        let text = serde_json::to_string(&Seen::of(&t)).unwrap();
        // What the cloud is told stays out of the file.
        assert!(!text.contains("dependencies"));
        let back = serde_json::from_str::<Seen>(&text).unwrap().trigger();
        assert_eq!(
            back,
            Trigger {
                prompt: None,
                ..t.clone()
            }
        );
        // One that ended is not live, however it is switched.
        t.ended = Some("expired".into());
        assert!(!Seen::of(&t).trigger().enabled);
        let kept: Kept = serde_json::from_str("{}").unwrap();
        assert!(kept.off.is_empty() && kept.at.is_none() && !kept.whole);
    }
}
