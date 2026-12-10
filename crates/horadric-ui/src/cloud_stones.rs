//! The tome's side of cloud stones: a stone with `"every"` and `"cloud":
//! true` is a schedule Claude's cloud runs, so it fires while this machine
//! is off. Arming one makes its trigger, disarming switches it off, and
//! the tome shows what the cloud last said of it.
//!
//! Every call to the cloud is a model turn on the human's subscription,
//! and a create starts unattended runs, so the fuses are these:
//! - nothing here calls the cloud on a timer: only the human's yes, their
//!   pick from a menu, a stone that was disarmed, a tome that opens, and
//!   the app's start for what is still to be switched off;
//! - one call in flight a stone, one a trigger, one list at a time;
//! - no call that spends while a usage limit is at 90 % or more. A switch
//!   off is never held back: it is what stops the spending;
//! - that a stone's schedule is asked for is written to a file before the
//!   cloud is asked, and while that stands the stone is not armed again,
//!   so a lost answer or a restart never makes a second schedule;
//! - a stone is armed only once the cloud answered with a trigger's id, or
//!   a list shows the one schedule of this repository under its name;
//! - a trigger to be switched off is written to the file first, shows in
//!   the tome as still on until the cloud says it is off, and is tried
//!   once more when a tome opens and when the app starts;
//! - a schedule is this project's by its repository as well as its name:
//!   every project of the account names its schedules the same way;
//! - a stone is taken for gone only when its file reads whole without it
//!   for a minute. A stash, a checkout or a save caught in the middle
//!   switches nothing off;
//! - what only the human can know is taken on their word, asked once and
//!   with no call: that they switched a schedule off themselves, or that
//!   a stone was not armed;
//! - closing a project switches nothing off by itself. The human is asked
//!   before the close, with what keeps running named, and leaving it
//!   running is the answer Enter gives. Every tome's header lists it
//!   until they choose.
//!
//! What calls the cloud runs on a thread, and what it found is heard on
//! the errands' next tick, a second later at most.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use horadric_core::cloud::{self, Facts, Listed, Spec, Trigger, When};
use horadric_core::runeword::{self, Armed, Source, Stone};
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

/// How long, in seconds, a stone must have read as gone or as changed
/// before its schedule is switched off.
const SETTLE: u64 = 60;

/// How long, in seconds, after a create was asked for its trigger may
/// still appear: the list and the create it takes at most, each stopped
/// at the helper's limit, and a minute for the cloud.
const ANSWERED: u64 = 2 * helper::LONGEST.as_secs() + 60;

/// Why nothing that spends is asked of the cloud now.
const HOLD: &str = "A usage limit of the account is at 90 % or more, and every call to the \
                    cloud is a model turn.";

/// Where the human switches a schedule off by hand.
pub(super) const WEB: &str = "claude.ai/code/routines";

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
         stone is removed, and that stays so for a minute, it is disarmed and its cloud \
         schedule switched off.",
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

/// Whether a trigger is still owed its switch off, now that the cloud was
/// listed: not when the cloud says it is off already, or it is gone from a
/// list that is `whole`. One missing from a list that is not whole stays
/// owed, and only the answer to its own switch off settles it.
pub(super) fn still_owed(id: &str, triggers: &[Trigger], whole: bool) -> bool {
    match triggers.iter().find(|t| t.id == id) {
        Some(t) => t.enabled && t.ended.is_none(),
        None => !whole,
    }
}

/// The schedules of the project whose repository is `repo` that fire with
/// no armed stone to show them, as id and name. Not those already being
/// switched off (`leaving`), and not one named as a stone that is being
/// armed or may be (`claimed`), which shows on its stone. A schedule of
/// another repository is never one, whatever it is named.
pub(super) fn strays(
    armed: &BTreeMap<String, Armed>,
    triggers: &[Trigger],
    repo: &str,
    leaving: &[String],
    claimed: &[String],
) -> Vec<(String, String)> {
    Armed::unclaimed(armed, triggers, repo)
        .into_iter()
        .filter(|id| !leaving.contains(id))
        .filter_map(|id| {
            let name = triggers.iter().find(|t| t.id == id)?.name.clone();
            (!claimed.contains(&name)).then_some((id, name))
        })
        .collect()
}

/// The schedules named `name` that fire for the project whose repository
/// is `repo`, but for those being switched off.
pub(super) fn named<'a>(
    name: &str,
    triggers: &'a [Trigger],
    repo: &str,
    leaving: &[String],
) -> Vec<&'a Trigger> {
    triggers
        .iter()
        .filter(|t| Armed::schedule(t, repo) && t.name == name && !leaving.contains(&t.id))
        .collect()
}

/// Whether a schedule found in the cloud can be taken as a stone's own
/// rather than made again: it holds the clock the stone has now, and its
/// steps where the cloud said them. One whose steps are not known, read
/// back from the file after a restart, is offered with that said.
pub(super) fn adoptable(t: &Trigger, cron: &str, prompt: &str) -> bool {
    t.when == Some(When::Cron(cron.to_string())) && t.prompt.as_deref().is_none_or(|p| p == prompt)
}

/// How a file of stones read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(in crate::app) enum File {
    /// Not there: stashed, on another branch, or between an editor's
    /// delete and its rename.
    #[default]
    Missing,
    /// There, and not JSON: caught half written, or mistyped.
    Broken,
    Whole,
}

impl File {
    /// From the one read that gave `text`.
    pub(in crate::app) fn of(exists: bool, text: &str) -> File {
        match exists {
            false => File::Missing,
            true if serde_json::from_str::<serde_json::Value>(text).is_ok() => File::Whole,
            true => File::Broken,
        }
    }
}

/// How the two files of stones read, in the one read the stones came
/// from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(in crate::app) struct Files {
    /// The project's `.horadric/config.json`.
    pub project: File,
    /// The file every project shares.
    pub global: File,
}

/// What one read of the files says of an armed cloud stone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sight {
    /// It is there, with the steps and the clock it was armed with.
    Fine,
    /// It is not among the stones, and the files cannot be believed on
    /// that.
    Hidden,
    /// Its file read whole and does not hold it.
    Gone,
    /// It is there with other steps or another clock.
    Changed,
}

/// What a read says of an armed cloud stone. `fits` is None when no stone
/// of its label was read, else whether the stone fits what was armed.
/// `source` is the file it was last seen in, None when it was not seen in
/// this run. A stone counts as gone only when the file it lived in is
/// there and reads whole, and the other is not half written, since a
/// stone can move between them. A file that is missing or does not read
/// says nothing: a stash, a checkout or a save in the middle is not the
/// human taking the stone away.
pub(super) fn sight(fits: Option<bool>, source: Option<Source>, files: Files) -> Sight {
    let (own, other) = match source {
        Some(Source::Global) => (files.global, files.project),
        _ => (files.project, files.global),
    };
    match fits {
        Some(true) => Sight::Fine,
        Some(false) => Sight::Changed,
        None if own == File::Whole && other != File::Broken => Sight::Gone,
        None => Sight::Hidden,
    }
}

/// An armed cloud stone that reads as gone or changed, and since when.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Doubt {
    /// [`Sight::Gone`] or [`Sight::Changed`].
    why: Sight,
    since: u64,
    /// How many reads in a row said so.
    reads: u32,
}

/// Weighs one more read of an armed cloud stone: the doubt to keep, and
/// whether the stone is disarmed now. It is only once it has read as gone,
/// or as changed, for [`SETTLE`] seconds without a break and on two reads
/// at least. Any read between that says it is fine, or that cannot be
/// believed, starts the count again, and so does gone turning to changed.
pub(super) fn weigh(doubt: Option<Doubt>, sight: Sight, now: u64) -> (Option<Doubt>, bool) {
    if !matches!(sight, Sight::Gone | Sight::Changed) {
        return (None, false);
    }
    let doubt = match doubt.filter(|d| d.why == sight && d.since <= now) {
        Some(d) => Doubt {
            reads: d.reads.saturating_add(1),
            ..d
        },
        None => Doubt {
            why: sight,
            since: now,
            reads: 1,
        },
    };
    let settled = doubt.reads >= 2 && now - doubt.since >= SETTLE;
    (Some(doubt), settled)
}

/// A stone the cloud was asked to make a schedule for, written down
/// before the asking and struck only once it is known what came of it. A
/// create starts unattended runs, cannot be deleted from here, and its
/// answer can be lost, so while this stands the stone is never armed
/// again: one stone never makes more than one schedule, whatever fails.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Record {
    /// The stone, by project key and label.
    ck: String,
    /// What its schedule is named.
    name: String,
    /// The project folder the calls are made from.
    #[serde(default)]
    dir: String,
    /// When the cloud was asked.
    at: u64,
    /// The steps and the clock it was being armed with, as `Armed` keeps
    /// them.
    steps: u64,
    /// The human chose to switch off whatever it made.
    #[serde(default)]
    off: bool,
}

impl Record {
    fn key(&self) -> &str {
        self.ck.split_once('\n').map_or("", |(key, _)| key)
    }

    fn label(&self) -> &str {
        self.ck.split_once('\n').map_or(self.ck.as_str(), |(_, l)| l)
    }
}

/// What a list of the cloud's decides of a [`Record`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Settle {
    /// Nothing can be decided: the record stays.
    Stay,
    /// Its schedule is this trigger: the stone is armed with it.
    Adopt(String),
    /// The cloud made none: the stone can be armed again.
    Clear,
    /// Several schedules have its name, and which is its own is the
    /// human's to say.
    Several,
    /// These are switched off, as the human chose, and the record is
    /// struck when the flag says so.
    Off(Vec<String>, bool),
}

/// What the list asked for at `began` decides of a record. `flying` says
/// its create is still on its way, whose own answer is then waited for.
/// `repo` is the project's repository, None when it is not known, and
/// then nothing is decided: by the name alone another project's schedule
/// would be taken. `taken` are the triggers a stone holds or that are
/// being switched off. A list that is not `whole` can find the schedule
/// and never prove there is none, and neither can one asked for before
/// the create could have ended.
pub(super) fn settle(
    record: &Record,
    flying: bool,
    listed: (&[Trigger], bool, u64),
    repo: Option<&str>,
    taken: &[String],
) -> Settle {
    let (triggers, whole, began) = listed;
    let Some(repo) = repo.filter(|_| !flying) else {
        return Settle::Stay;
    };
    let found: Vec<String> = named(&record.name, triggers, repo, taken)
        .into_iter()
        .map(|t| t.id.clone())
        .collect();
    let none = whole && began >= record.at.saturating_add(ANSWERED);
    if record.off {
        // One create makes one schedule at most, so one found is all.
        let done = !found.is_empty() || none;
        return Settle::Off(found, done);
    }
    match found.as_slice() {
        [one] => Settle::Adopt(one.clone()),
        [] if none => Settle::Clear,
        [] => Settle::Stay,
        _ => Settle::Several,
    }
}

/// Whether a record still waits for a list that could decide it: none was
/// made since its create could have ended. One a late enough list left
/// standing asks for no list by itself again, or every tome that opens
/// would cost a model turn for as long as the account's list is not whole.
pub(super) fn unweighed(at: u64, as_of: Option<u64>) -> bool {
    as_of.is_none_or(|listed| listed < at.saturating_add(ANSWERED))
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
    /// A create may have made a trigger nothing here knows of, and no
    /// list has weighed it yet.
    pub unsure: bool,
    /// The human asked for it.
    pub by_hand: bool,
}

/// Whether the cloud is asked for its list now. One at a time. The human
/// is always answered; a tome that opens asks only when it has an armed
/// cloud stone and the last list is older than [`FRESH`], or a create is
/// left unsettled that only a list can settle. A trigger owed its switch
/// off is no cause: its id is known, and it is asked for by that.
pub(super) fn look_due(l: &Look) -> bool {
    if l.listing {
        return false;
    }
    l.by_hand || l.unsure || (l.relevant && l.age.is_none_or(|age| age >= FRESH))
}

/// What the human's own word does to a note kept here of the cloud.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Word {
    /// The note is struck, and the cloud is asked nothing.
    Forget,
    /// The call the note is about is still on its way, and its own answer
    /// is waited for.
    Wait,
    /// There is no such note any more.
    Nothing,
}

/// What the human's word does: "I switched it off myself" of a trigger
/// owed its switch off, "It was not armed" of a stone whose create was
/// never answered. `held` says the note still stands, `flying` that the
/// switch off, or the create, is on its way right now. Nothing is
/// forgotten then: a create that lands after its record was struck would
/// leave a schedule no stone knows of, and a click would make a second.
pub(super) fn word(held: bool, flying: bool) -> Word {
    match (held, flying) {
        (false, _) => Word::Nothing,
        (true, true) => Word::Wait,
        (true, false) => Word::Forget,
    }
}

/// What a project that closes leaves behind in the cloud, by the labels
/// of its stones.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct Left {
    /// Armed: their schedules keep firing.
    armed: Vec<String>,
    /// Maybe armed: the answer to arming them was lost.
    unsure: Vec<String>,
    /// Disarmed, and their schedules not switched off yet.
    owed: Vec<String>,
}

/// What the project with this key leaves behind in the cloud when it
/// closes.
pub(super) fn left(
    key: &str,
    armed: &BTreeMap<String, Armed>,
    records: &[Record],
    offs: &[Off],
) -> Left {
    let here = format!("{key}\n");
    let held = armed.iter().filter(|(_, a)| a.trigger.is_some());
    Left {
        armed: held
            .filter_map(|(ck, _)| ck.strip_prefix(&here).map(str::to_string))
            .collect(),
        unsure: (records.iter().filter(|r| r.key() == key))
            .map(|r| r.label().to_string())
            .collect(),
        owed: (offs.iter().filter(|o| o.key == key))
            .map(|o| o.name.clone())
            .collect(),
    }
}

/// What the human is asked before a project that leaves something in the
/// cloud is closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::app) struct Closing {
    pub title: String,
    pub text: String,
    /// Leave running, switch off, cancel. The first is the one Enter
    /// presses: a schedule is switched off only when the human picks it.
    pub buttons: [String; 3],
}

impl Left {
    /// What the human is asked before the project closes. `ending` is the
    /// question about its running sessions, None when none runs, so both
    /// are one dialog and one answer. None when it leaves nothing in the
    /// cloud.
    pub(super) fn asked(&self, project: &str, ending: Option<&str>) -> Option<Closing> {
        let count = self.armed.len() + self.unsure.len() + self.owed.len();
        let (lead, them) = match count {
            0 => return None,
            1 => (
                format!("A cloud schedule of {project} keeps running"),
                "it",
            ),
            n => (
                format!("{n} cloud schedules of {project} keep running"),
                "them",
            ),
        };
        let mut said: Vec<String> = ending.iter().map(|q| q.to_string()).collect();
        said.push(format!(
            "{lead} in Claude's cloud after the project is closed, under your Claude account, \
             whether this PC is on or not."
        ));
        let mut which = Vec::new();
        if !self.armed.is_empty() {
            which.push(format!("Armed: {}.", self.armed.join(", ")));
        }
        if !self.unsure.is_empty() {
            which.push(format!("Maybe armed: {}.", self.unsure.join(", ")));
        }
        if !self.owed.is_empty() {
            which.push(format!(
                "Disarmed and still on: {}.",
                self.owed.join(", ")
            ));
        }
        said.push(which.join("\n"));
        let mut choice = format!(
            "Left running, what is here stays in every Runetome's header and at {WEB}, and the \
             project shows it when it is opened again. Switched off, each schedule shows as \
             still on until the cloud says it is off, and is tried again if that fails."
        );
        if !self.unsure.is_empty() {
            choice.push_str(
                " For one that is maybe armed, the cloud is asked what was made, and that is \
                 switched off.",
            );
        }
        said.push(choice);
        let verb = match ending {
            Some(_) => "End",
            None => "Close",
        };
        Some(Closing {
            title: format!("Close {project}"),
            text: said.join("\n\n"),
            buttons: [
                format!("{verb}, leave {them} running"),
                format!("{verb} and switch {them} off"),
                "Cancel".to_string(),
            ],
        })
    }
}

/// The armed cloud stones no tome shows, since their project has no tile:
/// closed, or gone with its last session. `shown` are the keys of the
/// projects that have one.
pub(super) fn unseen(armed: &BTreeMap<String, Armed>, shown: &[String]) -> Vec<String> {
    let held = armed.iter().filter(|(_, a)| a.trigger.is_some());
    held.filter(|(ck, _)| {
        (ck.split_once('\n')).is_some_and(|(key, _)| !shown.iter().any(|s| s == key))
    })
    .map(|(ck, _)| ck.clone())
    .collect()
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

/// Why a cloud stone is neither plainly armed nor plainly not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Odd {
    /// Its schedule is being made.
    Arming,
    /// The answer to making its schedule was lost: it may be armed.
    Unsure,
    /// It was armed, and its steps or its clock are no longer those: it
    /// is disarmed once that has settled.
    Changed,
    /// It was disarmed, and its schedule is not switched off yet.
    Leaving,
}

impl Odd {
    /// What its menu offers the human to say of it on their own word, for
    /// the two states the cloud may never settle: a list too long to be
    /// read whole proves neither a schedule gone nor one never made.
    pub(super) fn own_word(self) -> Option<&'static str> {
        match self {
            Odd::Unsure => Some("It was not armed..."),
            Odd::Leaving => Some("I switched it off myself..."),
            Odd::Arming | Odd::Changed => None,
        }
    }

    /// Why it cannot be armed now.
    pub(super) fn why(self) -> &'static str {
        match self {
            Odd::Arming => "It is being armed already, which takes a moment.",
            Odd::Unsure => {
                "It may be armed in the cloud already: the answer to arming it was lost. Its \
                 menu asks the cloud, or switches off what was made."
            }
            Odd::Changed => {
                "Its steps or its schedule changed. The schedule it was armed with is switched \
                 off within a minute, and then it can be armed again."
            }
            Odd::Leaving => {
                "The schedule it was armed with is still on in the cloud. Its menu tries again \
                 to switch it off, and then it can be armed again."
            }
        }
    }
}

/// How a cloud stone shows in the tome.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct Face {
    /// Not armed: a click arms it.
    pub marked: bool,
    /// What stands under it while it is not plainly armed or not.
    pub progress: Option<String>,
    /// Its ring: from its last run, or when it was armed, to its next.
    pub span: Option<(u64, u64)>,
    /// What hovering it adds.
    pub lines: Vec<String>,
}

/// How a cloud stone shows: being armed, maybe armed, still on, not
/// armed, or armed with what the cloud last said of its trigger, in the
/// local time `offset` seconds ahead of UTC. `look` is the cloud's list
/// and when it was made, None when the cloud was never asked. Nothing is
/// guessed from the clock here: a time the cloud did not say is not shown.
pub(super) fn face(
    odd: Option<Odd>,
    armed: Option<&Armed>,
    look: Option<(&[Trigger], u64)>,
    now: u64,
    offset: i64,
) -> Face {
    let said = |progress: &str, lines: &[&str]| Face {
        progress: Some(progress.into()),
        lines: lines.iter().map(|l| l.to_string()).collect(),
        ..Face::default()
    };
    match odd {
        Some(Odd::Arming) => return said("Arming", &["Being armed in Claude's cloud"]),
        Some(Odd::Unsure) => {
            return said(
                "Unsure",
                &[
                    "May be armed in the cloud: the answer to arming it was lost",
                    "A click asks the cloud, or switches off what was made",
                ],
            )
        }
        Some(Odd::Leaving) => {
            return said(
                "Still on",
                &[
                    "Still on in the cloud: its schedule is not switched off yet",
                    "Tried again when the Runetome next opens, or from its menu",
                ],
            )
        }
        Some(Odd::Changed) => {
            return said(
                "Changed",
                &[
                    "Its steps or its schedule changed",
                    "Disarmed, and switched off in the cloud, within a minute",
                ],
            )
        }
        None => {}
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
    /// The project it was a stone of, whose tome shows it on that stone.
    #[serde(default)]
    key: String,
    /// The human was told that it could not be switched off, so the tries
    /// that follow by themselves fail in silence: the tome shows it.
    #[serde(default)]
    told: bool,
}

impl Off {
    /// Whether it is what the stone of this label left behind.
    fn of(&self, key: &str, label: &str) -> bool {
        self.key == key
            && (self.name == label || self.name.strip_prefix(Armed::NAMED) == Some(label))
    }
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
    /// The stones a create was asked for and not yet settled.
    #[serde(default)]
    arming: Vec<Record>,
    /// As files before the records had it: how many creates may have made
    /// a trigger nothing knows of. Above none, the cloud is listed once.
    #[serde(default)]
    unsure: u32,
    #[serde(default)]
    at: Option<u64>,
    #[serde(default)]
    whole: bool,
    #[serde(default)]
    triggers: Vec<Seen>,
    /// The repository of each project, by its key, as last read.
    #[serde(default)]
    repos: BTreeMap<String, String>,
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
    /// The stones a create was asked for and not yet settled.
    records: Vec<Record>,
    /// A file from before the records says a create may have made a
    /// trigger nothing knows of: the cloud is listed once.
    relook: bool,
    /// The triggers still to be switched off.
    off: Vec<Off>,
    /// The repository of each project, by its key, read when the cloud is
    /// listed: git is not asked on the thread that draws.
    repos: HashMap<String, String>,
    /// The armed cloud stones that read as gone or changed, by project key
    /// and label.
    doubts: HashMap<String, Doubt>,
    /// The file each armed cloud stone was last seen in, by project key
    /// and label.
    sources: HashMap<String, Source>,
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
            records: kept.arming,
            relook: kept.unsure > 0,
            off: kept.off,
            repos: kept.repos.into_iter().collect(),
            bad,
            ..State::default()
        }
    }

    /// Writes the file. An error is why what was to be kept is not.
    fn keep(&self) -> Result<(), String> {
        let kept = Kept {
            off: self.off.clone(),
            arming: self.records.clone(),
            unsure: u32::from(self.relook),
            at: self.as_of,
            whole: self.whole,
            triggers: self.triggers.iter().map(Seen::of).collect(),
            repos: self.repos.clone().into_iter().collect(),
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

    /// The triggers owed a switch off or being switched off, by id.
    fn leaving(&self) -> Vec<String> {
        let owed = self.off.iter().map(|o| o.id.clone());
        owed.chain(self.disabling.all()).collect()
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
        /// The repository of each project, by its key, where it has one.
        repos: Vec<(String, String)>,
        result: Result<Listed, String>,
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

/// Asks the cloud for the triggers of the account, in one call, and
/// whether they are all of them. A model turn.
fn list(dir: &Path) -> Result<Listed, String> {
    let exe = installed()?;
    let (listed, _) = helper::list_all(cli(&exe), dir).map_err(|f| f.why)?;
    Ok(listed)
}

/// The repository on GitHub of the project in `dir`, as its git config
/// names it. Asks git, so not on the thread that draws.
fn repo_of(dir: &Path) -> Option<String> {
    cloud::repo_url(&horadric_core::handoff::remote_urls(dir))
}

/// Makes the schedule `name` for the project in `dir`. `known` is the
/// cloud's list as last seen, which its environment is learnt from; with
/// none there the cloud is listed first. Two model turns at most. Nothing
/// is made when a schedule of this name already fires for the repository:
/// a second would run beside it.
fn make(
    dir: &Path,
    name: &str,
    cron: &str,
    prompt: &str,
    known: &[Trigger],
    leaving: &[String],
) -> Result<Trigger, NotMade> {
    let before = |why: String| NotMade { why, unmade: true };
    let exe = headless::claude_exe();
    let repo = ready(&helper::facts(exe.as_deref(), dir)).map_err(before)?;
    let exe = exe.ok_or_else(|| before("Claude Code is not installed.".into()))?;
    let there = |triggers: &[Trigger]| match named(name, triggers, &repo, leaving).is_empty() {
        true => Ok(()),
        false => Err(before(format!(
            "A schedule named \"{name}\" already runs in the cloud for this repository. Ask \
             the cloud again from the Runetome's header menu, then adopt it with a click on \
             the stone or switch it off there."
        ))),
    };
    there(known)?;
    let environment = match helper::environment(known, &repo) {
        Some(found) => found,
        None => {
            let (listed, _) = helper::list_all(cli(&exe), dir).map_err(|f| before(f.why))?;
            there(&listed.triggers)?;
            helper::environment(&listed.triggers, &repo).ok_or_else(|| {
                before(format!(
                    "No cloud environment is known: the account has no cloud task to learn \
                     one from. Make one at {WEB}."
                ))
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

/// What is asked before a cloud stone is armed.
pub(super) enum Ask {
    /// Whether to make its schedule.
    Arm { title: String, text: String },
    /// Whether to take the schedule that already runs under its name as
    /// its own, the trigger with this id.
    Adopt {
        title: String,
        text: String,
        id: String,
    },
}

impl App {
    /// Whether a usage limit holds the calls to the cloud that spend, as
    /// it holds the runner. Switching a schedule off is never held: it is
    /// what stops the spending.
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

    /// The project's folder as the file keeps it, empty when it has none.
    fn cloud_folder(&self, key: &str) -> String {
        self.project_dir(key)
            .map_or_else(String::new, |d| d.to_string_lossy().into_owned())
    }

    /// Why the cloud stone is neither plainly armed nor plainly not, None
    /// when it is one of the two.
    pub(super) fn cloud_odd(&self, key: &str, stone: &Stone) -> Option<Odd> {
        let ck = cast_key(key, &stone.label);
        let state = &self.tome.cloud;
        if state.arming.has(&ck) {
            return Some(Odd::Arming);
        }
        if state.records.iter().any(|r| r.ck == ck) {
            return Some(Odd::Unsure);
        }
        if self.armed(key, stone).is_some() {
            return None;
        }
        // Still held under a trigger, and not for the steps it has now.
        if (self.tome.errands.get(&ck)).is_some_and(|a| a.trigger.is_some()) {
            return Some(Odd::Changed);
        }
        (state.off.iter())
            .any(|o| o.of(key, &stone.label))
            .then_some(Odd::Leaving)
    }

    /// The schedules that already fire under this stone's name for the
    /// project's repository, by the cloud's last list. None where the
    /// repository is not known yet.
    fn cloud_named(&self, key: &str, label: &str) -> Vec<Trigger> {
        let state = &self.tome.cloud;
        let Some(repo) = state.repos.get(key) else {
            return Vec::new();
        };
        let name = format!("{}{label}", Armed::NAMED);
        named(&name, &state.triggers, repo, &state.leaving())
            .into_iter()
            .cloned()
            .collect()
    }

    /// What is asked before a cloud stone is armed, or why it cannot be
    /// armed at all. Where a schedule of its name already runs for this
    /// repository, none is made beside it: it is offered to be taken as
    /// the stone's own.
    pub(super) fn cloud_question(&self, key: &str, stone: &Stone) -> Result<Ask, String> {
        if let Some(odd) = self.cloud_odd(key, stone) {
            return Err(odd.why().into());
        }
        let offset = crate::questlog::utc_offset(unix_now());
        let (cron, prompt) = cloud::schedulable(stone, offset)?;
        let label = &stone.label;
        match self.cloud_named(key, label).as_slice() {
            [] => {}
            [t] if adoptable(t, &cron, &prompt) => {
                let steps = match t.prompt {
                    Some(_) => "It has this stone's schedule and steps.",
                    None => {
                        "It has this stone's schedule. Its steps are not known here: if they \
                         may be older ones, switch it off from the Runetome's header menu and \
                         arm the stone afresh."
                    }
                };
                return Ok(Ask::Adopt {
                    title: format!("Take the cloud schedule of {label} as this stone's?"),
                    text: format!(
                        "A schedule named \"{}\" already runs in Claude's cloud for this \
                         repository, so no second one is made. {steps}\n\nAnother Horadric on \
                         this account, such as a dev build, may have made it and may still \
                         hold it. Taken here, this stone runs, disarms and switches it off.",
                        t.name
                    ),
                    id: t.id.clone(),
                });
            }
            _ => {
                return Err(format!(
                    "A schedule named \"{}{label}\" already runs in the cloud for this \
                     repository, with another schedule or other steps. Switch it off from \
                     the Runetome's header menu first.",
                    Armed::NAMED
                ))
            }
        }
        let on = format!("GitHub's copy of {}", project_name(key));
        Ok(Ask::Arm {
            title: format!("Run {label} in Claude's cloud?"),
            text: arm_text(stone, &on, &cron, offset),
        })
    }

    /// The cloud stone of this label the project has, when it can be
    /// armed: it parses and nothing of it is unsettled.
    fn cloud_armable(&self, key: &str, label: &str) -> Result<Stone, Option<String>> {
        let stone = (self.stones_of(key).into_iter())
            .find(|s| s.label == label && s.cloud())
            .ok_or(None)?;
        if self.armed(key, &stone).is_some() {
            return Err(None);
        }
        match self.cloud_odd(key, &stone) {
            Some(odd) => Err(Some(odd.why().to_string())),
            None => Ok(stone),
        }
    }

    /// Arms a cloud stone after the human's yes: makes its schedule on a
    /// thread, and arms it once the cloud answered with a trigger. That
    /// the cloud is asked is written to the file first, and while that
    /// stands the stone cannot be armed again, in this run or the next.
    pub(super) fn arm_cloud(&mut self, key: &str, label: &str) {
        let ck = cast_key(key, label);
        let title = format!("{label} is not armed");
        let stone = match self.cloud_armable(key, label) {
            Ok(stone) => stone,
            Err(None) => return,
            Err(Some(why)) => return self.toasts.show(Kind::Failed, &title, &why),
        };
        let offset = crate::questlog::utc_offset(unix_now());
        let (cron, prompt) = match cloud::schedulable(&stone, offset) {
            Ok(found) => found,
            Err(why) => return self.toasts.show(Kind::Failed, &title, &why),
        };
        if !self.cloud_named(key, label).is_empty() {
            let why = "A schedule of its name already runs in the cloud for this repository. \
                       A click on the stone offers to take it as the stone's own.";
            return self.toasts.show(Kind::Failed, &title, why);
        }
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
        state.records.push(Record {
            ck: ck.clone(),
            name: name.clone(),
            dir: dir.to_string_lossy().into_owned(),
            at: unix_now(),
            steps: Armed::cloud(&stone, 0, "").steps,
            off: false,
        });
        // Not written down, not asked: a create whose answer the app does
        // not live to hear would else be made a second time.
        if let Err(why) = state.keep() {
            state.records.retain(|r| r.ck != ck);
            let why = format!("{why} The cloud was not asked.");
            return self.toasts.show(Kind::Failed, &title, &why);
        }
        let known = state.triggers.clone();
        let leaving = state.leaving();
        let back = Arc::clone(&state.back);
        std::thread::spawn(move || {
            let result = make(&dir, &name, &cron, &prompt, &known, &leaving);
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

    /// Takes the schedule that already runs under the stone's name as the
    /// stone's own, after the human's yes. No call to the cloud.
    pub(super) fn cloud_adopt(&mut self, key: &str, label: &str, id: &str) {
        let Ok(stone) = self.cloud_armable(key, label) else {
            return;
        };
        // As it was asked: still there, and still this stone's clock.
        let offset = crate::questlog::utc_offset(unix_now());
        let fits = cloud::schedulable(&stone, offset).is_ok_and(|(cron, prompt)| {
            (self.cloud_named(key, label).iter()).any(|t| t.id == id && adoptable(t, &cron, &prompt))
        });
        if !fits {
            return;
        }
        let ck = cast_key(key, label);
        (self.tome.errands).insert(ck, Armed::cloud(&stone, unix_now(), id));
        self.toasts.show(
            Kind::Done,
            &format!("{label} is armed in the cloud"),
            &format!(
                "{}: it holds the schedule that already ran under its name.",
                project_name(key)
            ),
        );
        self.save();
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
                Some(Off {
                    id,
                    dir: self.cloud_folder(key),
                    name: label.to_string(),
                    key: key.to_string(),
                    told: false,
                })
            })
            .collect();
        self.cloud_off(offs);
    }

    /// Switches these triggers off. Each is written to the file first and
    /// struck only once the cloud says it is off, so one that fails, or
    /// that the app does not live to hear of, is still known, shows in
    /// the tome as still on, and is tried again. No usage limit holds a
    /// switch off back: a schedule left on spends at every run, the call
    /// that stops it once.
    fn cloud_off(&mut self, offs: Vec<Off>) {
        if offs.is_empty() {
            return;
        }
        let state = &mut self.tome.cloud;
        let ids: Vec<String> = offs.iter().map(|o| o.id.clone()).collect();
        for off in offs {
            if !state.off.iter().any(|o| o.id == off.id) {
                state.off.push(off);
            }
        }
        if let Err(why) = state.keep() {
            self.toasts.show(
                Kind::Failed,
                "A cloud schedule being switched off is not written down",
                &format!(
                    "{why} If Horadric closes before the cloud has answered, look at {WEB} \
                     that it is off."
                ),
            );
        }
        self.cloud_try_off(&ids);
    }

    /// Asks the cloud once to switch each of these owed triggers off, on
    /// a thread each, but for one already being asked for.
    fn cloud_try_off(&mut self, ids: &[String]) {
        let owed: Vec<Off> = (self.tome.cloud.off.iter())
            .filter(|o| ids.contains(&o.id))
            .cloned()
            .collect();
        for off in owed {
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
        self.redraw_tiles();
    }

    /// Tries every owed switch off once more: when a tome opens and when
    /// the app starts, never from a timer. The id is known, so no list is
    /// needed first.
    fn cloud_retry(&mut self) {
        let ids: Vec<String> = self.tome.cloud.off.iter().map(|o| o.id.clone()).collect();
        if !ids.is_empty() {
            self.cloud_try_off(&ids);
        }
    }

    /// Tries one owed switch off again, the human's pick from a menu, who
    /// is told how it went.
    pub(super) fn cloud_retry_one(&mut self, id: &str) {
        for o in self.tome.cloud.off.iter_mut().filter(|o| o.id == id) {
            o.told = false;
        }
        self.cloud_try_off(&[id.to_string()]);
    }

    /// The owed switch off the stone of this label left behind, by its
    /// trigger's id.
    pub(super) fn cloud_owed_of(&self, key: &str, label: &str) -> Option<String> {
        let mut owed = self.tome.cloud.off.iter();
        owed.find(|o| o.of(key, label)).map(|o| o.id.clone())
    }

    /// The triggers still on in the cloud that are owed a switch off, as
    /// id and name, for the tome's menu.
    pub(super) fn cloud_owed(&self) -> Vec<(String, String)> {
        let owed = self.tome.cloud.off.iter();
        owed.map(|o| (o.id.clone(), o.name.clone())).collect()
    }

    /// The human says they switched this owed trigger off themselves,
    /// confirmed in its menu: it is owed nothing more, and the cloud is
    /// not asked. This is the one way out when the trigger was deleted on
    /// the web and the account's list is too long to show that.
    pub(super) fn cloud_owed_forget(&mut self, id: &str) {
        let state = &mut self.tome.cloud;
        let Some(name) = (state.off.iter().find(|o| o.id == id)).map(|o| o.name.clone()) else {
            return;
        };
        if word(true, state.disabling.has(id)) == Word::Wait {
            return self.toasts.show(
                Kind::Info,
                &format!("{name} is being switched off right now"),
                "The cloud's answer comes in a moment and says how it went.",
            );
        }
        state.off.retain(|o| o.id != id);
        match state.keep() {
            Ok(()) => self.toasts.show(
                Kind::Done,
                &format!("{name}: taken as switched off"),
                "On your word. Horadric tries no more to switch it off, and the cloud was not \
                 asked.",
            ),
            Err(why) => self.toasts.show(
                Kind::Failed,
                &format!("{name}: not written down as switched off"),
                &format!("{why} It may read as still on when Horadric next starts."),
            ),
        }
        self.redraw_tiles();
    }

    /// The human says this stone was not armed, confirmed in its menu:
    /// the record of its create is struck with no call to the cloud, and
    /// the stone can be armed again.
    pub(super) fn cloud_unsure_forget(&mut self, key: &str, label: &str) {
        let ck = cast_key(key, label);
        let state = &mut self.tome.cloud;
        let held = state.records.iter().any(|r| r.ck == ck);
        match word(held, state.arming.has(&ck)) {
            Word::Nothing => return,
            Word::Wait => {
                return self.toasts.show(
                    Kind::Info,
                    &format!("{label} is being armed right now"),
                    "The cloud's answer comes in a moment and says how it went.",
                )
            }
            Word::Forget => {}
        }
        state.records.retain(|r| r.ck != ck);
        match state.keep() {
            Ok(()) => self.toasts.show(
                Kind::Done,
                &format!("{label}: taken as not armed"),
                "On your word, and the cloud was not asked. A click on the stone arms it.",
            ),
            Err(why) => self.toasts.show(
                Kind::Failed,
                &format!("{label}: not written down as not armed"),
                &format!("{why} It may read as unsure when Horadric next starts."),
            ),
        }
        self.redraw_tiles();
    }

    /// What to ask before the project with this key is closed, None when
    /// it leaves nothing in the cloud. Closing a project here is not
    /// wanting its schedules gone, so nothing is switched off unless the
    /// human picks that, and what is armed, owed and unsure is kept
    /// either way.
    pub(in crate::app) fn cloud_close_question(
        &self,
        key: &str,
        ending: Option<&str>,
    ) -> Option<Closing> {
        let state = &self.tome.cloud;
        left(key, &self.tome.errands, &state.records, &state.off)
            .asked(&project_name(key), ending)
    }

    /// Switches off what the project with this key leaves in the cloud,
    /// the human's pick as they close it. Each goes the way it would from
    /// its own menu: an armed stone is disarmed and its schedule owed
    /// until the cloud says it is off, an owed one is tried again, and
    /// for a maybe armed one the cloud is listed to find what was made.
    /// Nothing is forgotten here, so the header lists what is still on.
    pub(in crate::app) fn cloud_close_off(&mut self, key: &str) {
        let here = format!("{key}\n");
        let before = self.cloud_before();
        (self.tome.errands).retain(|ck, a| a.trigger.is_none() || !ck.starts_with(&here));
        self.cloud_disarmed(before);
        let state = &mut self.tome.cloud;
        let mut owed = Vec::new();
        for o in state.off.iter_mut().filter(|o| o.key == key) {
            // Asked for by the human, who is told how it went.
            o.told = false;
            owed.push(o.id.clone());
        }
        let unsure: Vec<String> = (state.records.iter())
            .filter(|r| r.key() == key)
            .map(|r| r.label().to_string())
            .collect();
        self.cloud_try_off(&owed);
        for label in unsure {
            self.cloud_unsure_off(key, &label);
        }
        self.save();
        self.redraw_tiles();
    }

    /// The armed cloud stones of projects with no tile, so no tome shows
    /// them, as project key with label and what the human reads.
    pub(super) fn cloud_unseen(&self) -> Vec<(String, String)> {
        let shown: Vec<String> = self.clusters.iter().map(|c| c.key.clone()).collect();
        unseen(&self.tome.errands, &shown)
            .into_iter()
            .filter_map(|ck| {
                let (key, label) = ck.split_once('\n')?;
                let name = format!("{}: {label}", project_name(key));
                Some((ck, name))
            })
            .collect()
    }

    /// Disarms a cloud stone of a project with no tile and switches its
    /// schedule off, owed and tried again as any disarm: the human's pick
    /// from a tome's header menu, confirmed there.
    pub(super) fn cloud_unseen_off(&mut self, ck: &str) {
        if !self.cloud_unseen().iter().any(|(k, _)| k == ck) {
            return;
        }
        let before = self.cloud_before();
        self.tome.errands.remove(ck);
        self.cloud_disarmed(before);
        self.save();
        self.redraw_tiles();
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
        self.cloud_ask(key, by_hand, false);
    }

    /// The human chose to switch off whatever a create with a lost answer
    /// made: written down, and the cloud is listed to find it.
    pub(super) fn cloud_unsure_off(&mut self, key: &str, label: &str) {
        let ck = cast_key(key, label);
        let state = &mut self.tome.cloud;
        let Some(record) = state.records.iter_mut().find(|r| r.ck == ck) else {
            return;
        };
        record.off = true;
        let _ = state.keep();
        self.cloud_ask(key, true, true);
    }

    /// Asks the cloud for its list. `off` says the list is to find a
    /// schedule the human wants switched off, which no usage limit holds
    /// back.
    fn cloud_ask(&mut self, key: &str, by_hand: bool, off: bool) {
        let state = &self.tome.cloud;
        let now = unix_now();
        let here = format!("{key}\n");
        let flying = state.arming.all();
        let look = Look {
            relevant: (self.tome.errands.iter())
                .any(|(ck, a)| a.trigger.is_some() && ck.starts_with(&here)),
            listing: state.listing.has(LIST),
            age: state.as_of.map(|at| now.saturating_sub(at)),
            unsure: state.relook
                || (state.records.iter())
                    .any(|r| !flying.contains(&r.ck) && unweighed(r.at, state.as_of)),
            by_hand,
        };
        if !look_due(&look) {
            return;
        }
        if !off && self.cloud_hold() {
            if by_hand {
                self.toasts
                    .show(Kind::Failed, "The cloud was not asked", HOLD);
            }
            return;
        }
        let Some(dir) = self.project_dir(key) else {
            return;
        };
        // Every project whose schedules the list is weighed for.
        let mut keys: Vec<String> = self.clusters.iter().map(|c| c.key.clone()).collect();
        keys.extend(state.records.iter().map(|r| r.key().to_string()));
        keys.sort();
        keys.dedup();
        let projects: Vec<(String, PathBuf)> = keys
            .into_iter()
            .filter_map(|k| {
                let dir = self.project_dir(&k)?;
                Some((k, dir))
            })
            .collect();
        let Some(raised) = state.listing.raise(LIST) else {
            return;
        };
        let back = Arc::clone(&state.back);
        std::thread::spawn(move || {
            let repos = projects
                .into_iter()
                .filter_map(|(k, d)| Some((k, repo_of(&d)?)))
                .collect();
            let result = list(&dir);
            drop(raised);
            let found = Back::Listed {
                began: now,
                by_hand,
                repos,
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
    /// all the tick does: a call follows only a tome that opened, and the
    /// app's start.
    pub(super) fn cloud_tick(&mut self) {
        let first = !std::mem::replace(&mut self.tome.cloud.started, true);
        if first {
            // Closed between saving a stone as armed and striking its
            // record: it is armed, and the record says nothing more.
            let errands = &self.tome.errands;
            let armed = |ck: &str| errands.get(ck).is_some_and(|a| a.trigger.is_some());
            self.tome.cloud.records.retain(|r| !armed(&r.ck));
        }
        if first && self.tome.cloud.bad {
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
        let mut opened = Vec::new();
        for (key, is_open) in open {
            let was = self.tome.cloud.open.insert(key.clone(), is_open);
            if is_open && was != Some(true) {
                opened.push(key);
            }
        }
        // One try an owed trigger for the start and for each tome that
        // opens: one already asked for in this tick is not asked twice.
        if first || !opened.is_empty() {
            self.cloud_retry();
        }
        for key in opened {
            self.cloud_look(&key, false);
        }
    }

    /// Weighs one read of the project's stones against its armed cloud
    /// stones, and disarms those that have read as gone or as changed for
    /// [`SETTLE`] seconds, so their triggers are switched off. `files`
    /// says how the files read in the read `stones` came from. True when
    /// a stone was disarmed or what one shows changed.
    pub(super) fn cloud_watch(&mut self, key: &str, stones: &[Stone], files: Files, now: u64) -> bool {
        let here = format!("{key}\n");
        let held: Vec<String> = (self.tome.errands.iter())
            .filter(|(ck, a)| a.trigger.is_some() && ck.starts_with(&here))
            .map(|(ck, _)| ck.clone())
            .collect();
        let state = &mut self.tome.cloud;
        let ours = |ck: &String| !ck.starts_with(&here) || held.contains(ck);
        state.doubts.retain(|ck, _| ours(ck));
        state.sources.retain(|ck, _| ours(ck));
        let mut changed = false;
        for ck in held {
            let label = &ck[here.len()..];
            let stone = stones.iter().find(|s| s.label == label);
            let fits = stone.map(|s| self.tome.errands.get(&ck).is_some_and(|a| a.fits(s)));
            let state = &mut self.tome.cloud;
            if let Some(s) = stone {
                state.sources.insert(ck.clone(), s.source);
            }
            let seen = sight(fits, state.sources.get(&ck).copied(), files);
            let was = state.doubts.remove(&ck);
            let (doubt, disarm) = weigh(was, seen, now);
            changed |= was.map(|d| d.why) != doubt.map(|d| d.why);
            if !disarm {
                state.doubts.extend(doubt.map(|d| (ck.clone(), d)));
                continue;
            }
            state.sources.remove(&ck);
            self.tome.errands.remove(&ck);
            let why = match seen {
                Sight::Changed => "its steps or its schedule changed",
                _ => "its stone is no longer in the file it was written in",
            };
            self.toasts.show(
                Kind::Waiting,
                &format!("{label} is disarmed"),
                &format!(
                    "{}: {why}, and stayed so for a minute. Its cloud schedule is being \
                     switched off.",
                    project_name(key)
                ),
            );
            changed = true;
        }
        changed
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
                Back::Off { off, result } => self.cloud_switched(off, result),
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
                    repos,
                    result,
                } => {
                    self.tome.cloud.repos.extend(repos);
                    match result {
                        Ok(listed) => self.cloud_listed(began, by_hand, listed),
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

    /// The cloud answered a switch off. Only its yes strikes the trigger
    /// from those owed: after a no it stays, shows as still on, and is
    /// tried again when a tome opens.
    fn cloud_switched(&mut self, off: Off, result: Result<(), String>) {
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
                        "It fires no more. It stays listed at {WEB}, the one place it can be \
                         deleted."
                    ),
                );
            }
            Err(why) => {
                let owed = state.off.iter_mut().find(|o| o.id == off.id);
                let told = owed.is_some_and(|o| std::mem::replace(&mut o.told, true));
                if !told {
                    self.toasts.show(
                        Kind::Failed,
                        &format!("{} is still on in the cloud", off.name),
                        &format!(
                            "Its schedule could not be switched off: {why} Switch it off at \
                             {}. Horadric tries again when the Runetome next opens, and the \
                             tome shows it until it is off.",
                            cloud::link(&off.id)
                        ),
                    );
                }
            }
        }
        let _ = self.tome.cloud.keep();
        self.redraw_tiles();
    }

    /// The cloud answered a create: the stone is armed with the trigger
    /// it made, or nothing is armed and the human reads why. The record
    /// of the asking is struck only when the answer is certain: a yes, or
    /// a no that says nothing was made.
    fn cloud_armed(&mut self, ck: &str, stone: Stone, result: Result<Trigger, NotMade>) {
        let (key, label) = ck.split_once('\n').unwrap_or(("", ck));
        let strike = |state: &mut State| state.records.retain(|r| r.ck != ck);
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
                // The stone is saved as armed before its record is
                // struck: closed between the two, the next run finds both
                // and the stone armed wins.
                self.save();
                let state = &mut self.tome.cloud;
                strike(state);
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
            }
            Err(e) => {
                let more = if e.unmade {
                    let state = &mut self.tome.cloud;
                    strike(state);
                    let _ = state.keep();
                    " No schedule was made."
                } else {
                    " The cloud may have made the schedule all the same, so the stone reads \
                     as maybe armed and is not armed again. Its menu asks the cloud, or \
                     switches off what was made."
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
    /// armed, triggers the list shows as off are owed nothing more, each
    /// create left unsettled is decided where the list can decide it, and
    /// the human is told once of schedules that fire with no stone.
    fn cloud_listed(&mut self, began: u64, by_hand: bool, listed: Listed) {
        let Listed { triggers, whole } = listed;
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
        state.off.retain(|o| still_owed(&o.id, &triggers, whole));
        state.relook = false;
        let flying = state.arming.all();
        let mut taken = state.leaving();
        taken.extend(self.tome.errands.values().filter_map(|a| a.trigger.clone()));
        let mut offs = Vec::new();
        let mut adopted = false;
        for record in std::mem::take(&mut state.records) {
            // A stone armed all the same, by a run that closed between
            // saving it and striking its record, needs no record.
            if (self.tome.errands.get(&record.ck)).is_some_and(|a| a.trigger.is_some()) {
                continue;
            }
            let repo = state.repos.get(record.key()).map(String::as_str);
            let flies = flying.contains(&record.ck);
            let found = settle(&record, flies, (&triggers, whole, began), repo, &taken);
            let (label, project) = (record.label().to_string(), project_name(record.key()));
            match found {
                Settle::Stay => state.records.push(record),
                Settle::Several => {
                    if by_hand {
                        self.toasts.show(
                            Kind::Waiting,
                            &format!("{label} has several cloud schedules"),
                            &format!(
                                "{project}: more than one schedule of its name runs for this \
                                 repository. \"Switch off in the cloud\" in the stone's menu \
                                 switches them all off, and then it can be armed afresh."
                            ),
                        );
                    }
                    state.records.push(record);
                }
                Settle::Clear => self.toasts.show(
                    Kind::Info,
                    &format!("{label} was not armed"),
                    &format!(
                        "{project}: the cloud has no schedule of it. A click on the stone \
                         arms it."
                    ),
                ),
                Settle::Adopt(id) => {
                    let armed = Armed::adopted(record.steps, unix_now(), &id);
                    taken.push(id);
                    self.tome.errands.insert(record.ck.clone(), armed);
                    adopted = true;
                    self.toasts.show(
                        Kind::Done,
                        &format!("{label} is armed in the cloud"),
                        &format!(
                            "{project}: the cloud made its schedule after all, and the \
                             stone holds it now."
                        ),
                    );
                }
                Settle::Off(ids, done) => {
                    if ids.is_empty() {
                        let why = match done {
                            true => "The cloud has no schedule of it, so there is nothing to \
                                     switch off. A click on the stone arms it."
                                .to_string(),
                            false => format!(
                                "No schedule of it was in the cloud's answer, which was not \
                                 all of the cloud's list or came too soon. Look at {WEB}, or \
                                 ask again in a few minutes."
                            ),
                        };
                        let title = format!("{label}: nothing was switched off");
                        self.toasts.show(Kind::Waiting, &title, &why);
                    }
                    taken.extend(ids.iter().cloned());
                    offs.extend(ids.into_iter().map(|id| Off {
                        id,
                        dir: record.dir.clone(),
                        name: label.clone(),
                        key: record.key().to_string(),
                        told: false,
                    }));
                    if !done {
                        state.records.push(record);
                    }
                }
            }
        }
        state.triggers = triggers;
        state.as_of = Some(began);
        state.whole = whole;
        if adopted || !dropped.is_empty() {
            // Before the file loses the records of the stones adopted.
            self.save();
        }
        let _ = self.tome.cloud.keep();
        self.cloud_off(offs);
        let keys: Vec<String> = self.clusters.iter().map(|c| c.key.clone()).collect();
        let mut strays: Vec<(String, String)> = Vec::new();
        for key in keys {
            for stray in self.cloud_strays(&key) {
                if !strays.contains(&stray) {
                    strays.push(stray);
                }
            }
        }
        let ids: Vec<String> = strays.iter().map(|(id, _)| id.clone()).collect();
        if !ids.is_empty() && ids != self.tome.cloud.told {
            let names: Vec<&str> = strays.iter().map(|(_, name)| name.as_str()).collect();
            self.toasts.show(
                Kind::Waiting,
                "Cloud schedules run with no stone here",
                &format!(
                    "{}. Another Horadric on this account may own them. If none does, right \
                     click the Runetome's header to switch them off.",
                    names.join(", ")
                ),
            );
        }
        self.tome.cloud.told = ids;
        self.redraw_tiles();
    }

    /// The schedules of this project's repository that fire with no armed
    /// stone here, as id and name, from the cloud's last list. None while
    /// the repository is not known: by the name alone another project's
    /// schedule would be shown, and switched off from here.
    pub(super) fn cloud_strays(&self, key: &str) -> Vec<(String, String)> {
        let state = &self.tome.cloud;
        let Some(repo) = state.repos.get(key) else {
            return Vec::new();
        };
        // A stone being armed, or maybe armed, shows its own schedule,
        // while it is there to show it.
        let stones = self.stones_of(key);
        let records = state.records.iter().filter(|r| r.key() == key);
        let claimed: Vec<String> = records
            .filter(|r| stones.iter().any(|s| s.label == r.label()))
            .map(|r| r.name.clone())
            .collect();
        strays(
            &self.tome.errands,
            &state.triggers,
            repo,
            &state.leaving(),
            &claimed,
        )
    }

    /// Switches a stray schedule off, the human's pick from the tome's
    /// menu in the project with this key, confirmed there.
    pub(super) fn cloud_stray_off(&mut self, key: &str, id: &str) {
        let Some((id, name)) = self.cloud_strays(key).into_iter().find(|(i, _)| i == id) else {
            return;
        };
        self.cloud_off(vec![Off {
            id,
            dir: self.cloud_folder(key),
            name,
            key: key.to_string(),
            told: false,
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
            self.cloud_odd(key, stone),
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

    const WIDGETS: &str = "https://github.com/acme/widgets";
    const GADGETS: &str = "https://github.com/acme/gadgets";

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
            repo: Some(WIDGETS.into()),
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
        assert!(text.contains("stays so for a minute, it is disarmed"));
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
        assert!(fresh(|l| l.unsure = true));
    }

    #[test]
    fn a_cloud_stone_shows_what_the_cloud_said_and_guesses_nothing() {
        let now = MONDAY + 10 * HOUR;
        let held = armed(&[("p\nDaily", Some("trig_1"), now - 2 * HOUR)]);
        let a = held.get("p\nDaily");
        // Being armed, whatever else is known.
        let arming = face(Some(Odd::Arming), None, None, now, 0);
        assert_eq!(arming.progress.as_deref(), Some("Arming"));
        assert!(!arming.marked);
        assert_eq!(arming.span, None);
        // Not armed, and armed for here with no trigger: a click arms it.
        assert!(face(None, None, None, now, 0).marked);
        let here = armed(&[("p\nDaily", None, now)]);
        assert!(face(None, here.get("p\nDaily"), None, now, 0).marked);
        // Armed, the cloud never asked: no times, and no ring to fill.
        let unasked = face(None, a, None, now, 0);
        assert!(!unasked.marked);
        assert_eq!(unasked.span, None);
        assert_eq!(unasked.lines[0], "Armed in Claude's cloud");
        // Armed, and the cloud said when it ran and runs next.
        let mut t = trigger("trig_1", "horadric: Daily", true);
        t.next_run = Some(MONDAY + 32 * HOUR);
        let listed = [t.clone()];
        let look = Some((&listed[..], now - HOUR));
        let fresh = face(None, a, look, now, 3600);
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
        let ran = face(None, a, Some((&listed[..], now - HOUR)), now, 3600);
        assert_eq!(ran.lines[0], "Last ran in the cloud at 09:00");
        assert_eq!(ran.span, Some((MONDAY + 8 * HOUR, MONDAY + 32 * HOUR)));
        // Armed, and its trigger was not in the answer.
        let other = [trigger("trig_9", "horadric: Other", true)];
        let missing = face(None, a, Some((&other[..], now)), now, 0);
        assert!(!missing.marked);
        assert_eq!(missing.span, None);
        assert_eq!(missing.lines[1], "Its times were not in the cloud's answer");
        // Neither armed nor not: each says which, whatever else is known,
        // and none is marked as one a click arms.
        for (odd, under, line) in [
            (Odd::Unsure, "Unsure", "May be armed in the cloud"),
            (Odd::Leaving, "Still on", "Still on in the cloud"),
            (Odd::Changed, "Changed", "Its steps or its schedule changed"),
        ] {
            for held in [None, a] {
                let f = face(Some(odd), held, look, now, 0);
                assert_eq!(f.progress.as_deref(), Some(under));
                assert!(f.lines[0].starts_with(line), "{:?}", f.lines);
                assert!(!f.marked && f.span.is_none());
            }
            assert!(!odd.why().is_empty());
        }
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
                key: "p".into(),
                told: false,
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

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn strays_are_this_repositorys_live_schedules_that_no_stone_holds() {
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
        let all = strays(&held, &listed, WIDGETS, &[], &[]);
        let ids: Vec<&str> = all.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["trig_2", "trig_6", "trig_7"]);
        assert_eq!(all[0].1, "horadric: Stray");
        // One being switched off, and one whose stone is being armed or
        // may be armed, which shows it.
        let fewer = strays(
            &held,
            &listed,
            WIDGETS,
            &names(&["trig_6"]),
            &names(&["horadric: Weekly"]),
        );
        assert_eq!(
            fewer,
            [("trig_2".to_string(), "horadric: Stray".to_string())]
        );
    }

    #[test]
    fn two_projects_with_a_stone_of_one_name_never_take_each_others_schedule() {
        // Widgets and gadgets each have a stone named Daily, and the
        // account's one list holds both schedules under the one name.
        let mut theirs = trigger("trig_2", "horadric: Daily", true);
        theirs.repo = Some(GADGETS.into());
        let mut nowhere = trigger("trig_3", "horadric: Daily", true);
        nowhere.repo = None;
        let listed = [trigger("trig_1", "horadric: Daily", true), theirs, nowhere];
        let none = BTreeMap::new();
        let ids = |repo: &str| -> Vec<String> {
            let found = strays(&none, &listed, repo, &[], &[]);
            found.into_iter().map(|(id, _)| id).collect()
        };
        // Neither tome lists the other's as a stray to switch off, and
        // one that names no repository is shown in neither.
        assert_eq!(ids(WIDGETS), ["trig_1"]);
        assert_eq!(ids("git@github.com:Acme/Gadgets.git"), ["trig_2"]);
        assert!(ids("https://github.com/acme/other").is_empty());
        // Arming refuses for the one that is this repository's only.
        let found = |repo: &str| -> Vec<&str> {
            let all = named("horadric: Daily", &listed, repo, &[]);
            all.into_iter().map(|t| t.id.as_str()).collect()
        };
        assert_eq!(found(WIDGETS), ["trig_1"]);
        assert_eq!(found(GADGETS), ["trig_2"]);
        assert!(named("horadric: Daily", &listed, WIDGETS, &names(&["trig_1"])).is_empty());
        assert!(named("horadric: Weekly", &listed, WIDGETS, &[]).is_empty());
        // A lost create of widgets' stone adopts widgets' own, and with
        // only gadgets' in the list it adopts nothing.
        let rec = record("p\nDaily", 1000);
        let late = 1000 + ANSWERED;
        assert_eq!(
            settle(&rec, false, (&listed, true, late), Some(WIDGETS), &[]),
            Settle::Adopt("trig_1".into())
        );
        assert_eq!(
            settle(&rec, false, (&listed[1..], true, late), Some(WIDGETS), &[]),
            Settle::Clear
        );
        // And "Switch off" there never reaches gadgets' schedule.
        let off = Record { off: true, ..rec };
        assert_eq!(
            settle(&off, false, (&listed, true, late), Some(WIDGETS), &[]),
            Settle::Off(names(&["trig_1"]), true)
        );
        assert_eq!(
            settle(&off, false, (&listed[1..], true, late), Some(WIDGETS), &[]),
            Settle::Off(Vec::new(), true)
        );
    }

    #[test]
    fn a_schedule_found_is_adopted_only_with_the_stones_clock_and_steps() {
        let mut t = trigger("trig_1", "horadric: Daily", true);
        // Its steps not known, as after a restart: offered, with that said.
        assert!(adoptable(&t, "0 8 * * *", "Check the dependencies"));
        assert!(!adoptable(&t, "0 9 * * *", "Check the dependencies"));
        t.prompt = Some("Check the dependencies".into());
        assert!(adoptable(&t, "0 8 * * *", "Check the dependencies"));
        assert!(!adoptable(&t, "0 8 * * *", "Check the licences"));
        t.when = Some(When::Once(MONDAY));
        assert!(!adoptable(&t, "0 8 * * *", "Check the dependencies"));
    }

    #[test]
    fn a_file_reads_as_missing_broken_or_whole() {
        assert_eq!(File::of(false, ""), File::Missing);
        assert_eq!(File::of(false, "{}"), File::Missing);
        assert_eq!(File::of(true, "{\"runewords\": []}"), File::Whole);
        // Caught between an editor's truncate and its write, or half way.
        assert_eq!(File::of(true, ""), File::Broken);
        assert_eq!(File::of(true, "{\"runewords\": ["), File::Broken);
    }

    #[test]
    fn a_stone_is_gone_only_when_its_file_reads_whole_without_it() {
        let files = |project, global| Files { project, global };
        let (missing, broken, whole) = (File::Missing, File::Broken, File::Whole);
        // There: fine, or changed, however the files read.
        for f in [files(missing, missing), files(whole, broken)] {
            assert_eq!(sight(Some(true), Some(Source::Project), f), Sight::Fine);
            assert_eq!(sight(Some(false), Some(Source::Project), f), Sight::Changed);
        }
        // Not there. A project stone, or one not seen in this run:
        for source in [Some(Source::Project), None] {
            let gone = |f| sight(None, source, f);
            assert_eq!(gone(files(whole, whole)), Sight::Gone);
            assert_eq!(gone(files(whole, missing)), Sight::Gone);
            // A stash, a checkout of a branch without the config, an
            // editor that deletes and then renames.
            assert_eq!(gone(files(missing, whole)), Sight::Hidden);
            assert_eq!(gone(files(missing, missing)), Sight::Hidden);
            // Half written, or moved to a file that is.
            assert_eq!(gone(files(broken, whole)), Sight::Hidden);
            assert_eq!(gone(files(whole, broken)), Sight::Hidden);
        }
        // One of the file every project shares is judged by that file.
        let gone = |f| sight(None, Some(Source::Global), f);
        assert_eq!(gone(files(missing, whole)), Sight::Gone);
        assert_eq!(gone(files(whole, whole)), Sight::Gone);
        assert_eq!(gone(files(whole, missing)), Sight::Hidden);
        assert_eq!(gone(files(whole, broken)), Sight::Hidden);
        assert_eq!(gone(files(broken, whole)), Sight::Hidden);
    }

    #[test]
    fn a_stone_is_disarmed_only_after_a_minute_of_reads_that_agree() {
        /// The reads in turn, as when and what: whether the last disarms.
        fn after(reads: &[(u64, Sight)]) -> bool {
            let mut doubt = None;
            let mut disarm = false;
            for (now, sight) in reads {
                assert!(!disarm, "disarmed before the last read");
                (doubt, disarm) = weigh(doubt, *sight, *now);
            }
            disarm
        }
        use Sight::{Changed, Fine, Gone, Hidden};
        // One read never does, however long ago the last one was.
        assert!(!after(&[(1000, Gone)]));
        assert!(!after(&[(1000, Fine), (5000, Gone)]));
        // Two do, a minute apart, and not a second sooner.
        assert!(!after(&[(1000, Gone), (1000 + SETTLE - 1, Gone)]));
        assert!(after(&[(1000, Gone), (1000 + SETTLE, Gone)]));
        assert!(after(&[(1000, Changed), (1001, Changed), (1000 + SETTLE, Changed)]));
        // A `git stash` and its pop, a checkout and back: within the
        // minute the stone is there again and nothing is switched off.
        assert!(!after(&[(1000, Gone), (1030, Fine), (1000 + SETTLE, Fine)]));
        // Back for one read, the count starts again from the next.
        assert!(!after(&[(1000, Gone), (1030, Fine), (1031, Gone), (1061, Gone)]));
        assert!(after(&[(1000, Gone), (1030, Fine), (1031, Gone), (1091, Gone)]));
        // A read that cannot be believed breaks the run as well.
        assert!(!after(&[(1000, Gone), (1030, Hidden), (1061, Gone), (1062, Gone)]));
        // Missing or half written never disarms, for however long.
        assert!(!after(&[(1000, Hidden), (2000, Hidden), (9000, Hidden)]));
        // Gone and changed are not one run.
        assert!(!after(&[(1000, Gone), (1059, Changed), (1061, Changed)]));
        assert!(after(&[(1000, Gone), (1059, Changed), (1119, Changed)]));
        // A clock set back counts from anew rather than from the future.
        assert!(!after(&[(1000, Gone), (900, Gone)]));
        assert_eq!(weigh(None, Fine, 1000), (None, false));
    }

    fn record(ck: &str, at: u64) -> Record {
        Record {
            ck: ck.into(),
            name: format!("horadric: {}", ck.split_once('\n').unwrap().1),
            dir: String::new(),
            at,
            steps: 7,
            off: false,
        }
    }

    #[test]
    fn a_create_whose_answer_was_lost_is_settled_by_a_list_that_can_tell() {
        let rec = record("p\nDaily", 1000);
        assert_eq!((rec.key(), rec.label()), ("p", "Daily"));
        let late = 1000 + ANSWERED;
        let mine = [
            trigger("trig_1", "horadric: Daily", true),
            trigger("trig_9", "horadric: Weekly", true),
        ];
        let others = [trigger("trig_9", "horadric: Weekly", true)];
        let repo = Some(WIDGETS);
        let ask = |triggers: &[Trigger], whole, began| {
            settle(&rec, false, (triggers, whole, began), repo, &[])
        };
        // The cloud made it: adopted, from a whole list or a part of one.
        assert_eq!(ask(&mine, true, late), Settle::Adopt("trig_1".into()));
        assert_eq!(ask(&mine, false, 1001), Settle::Adopt("trig_1".into()));
        // A whole list without it, asked once the create must have ended.
        assert_eq!(ask(&others, true, late), Settle::Clear);
        // A list that is not whole proves nothing gone, nor does one
        // asked while the create could still land.
        assert_eq!(ask(&others, false, late), Settle::Stay);
        assert_eq!(ask(&others, true, late - 1), Settle::Stay);
        // Its create still on its way: its own answer is waited for.
        assert_eq!(
            settle(&rec, true, (&mine, true, late), repo, &[]),
            Settle::Stay
        );
        // The repository not known: the name alone decides nothing.
        assert_eq!(
            settle(&rec, false, (&mine, true, late), None, &[]),
            Settle::Stay
        );
        // One that fires no more, a quest of the name, and one a stone
        // holds or that is being switched off, are not its schedule.
        let mut once = trigger("trig_2", "horadric: Daily", true);
        once.when = Some(When::Once(MONDAY));
        let dead = [trigger("trig_1", "horadric: Daily", false), once];
        assert_eq!(ask(&dead, true, late), Settle::Clear);
        assert_eq!(
            settle(&rec, false, (&mine, true, late), repo, &names(&["trig_1"])),
            Settle::Clear
        );
        // Two of the name: the human's to say.
        let two = [
            trigger("trig_1", "horadric: Daily", true),
            trigger("trig_2", "horadric: Daily", true),
        ];
        assert_eq!(ask(&two, true, late), Settle::Several);
        // "Switch off": every one found is switched off. The record is
        // struck once one was found, or a list that can tell has none.
        let off = Record {
            off: true,
            ..rec.clone()
        };
        let ask = |triggers: &[Trigger], whole, began| {
            settle(&off, false, (triggers, whole, began), repo, &[])
        };
        assert_eq!(
            ask(&two, false, 1001),
            Settle::Off(names(&["trig_1", "trig_2"]), true)
        );
        assert_eq!(ask(&others, true, late), Settle::Off(Vec::new(), true));
        assert_eq!(ask(&others, false, late), Settle::Off(Vec::new(), false));
        assert_eq!(ask(&others, true, 1001), Settle::Off(Vec::new(), false));
    }

    #[test]
    fn the_humans_word_forgets_a_note_only_when_no_call_is_on_its_way() {
        assert_eq!(word(true, false), Word::Forget);
        // The switch off, or the create, answers for itself in a moment.
        assert_eq!(word(true, true), Word::Wait);
        // Settled meanwhile, by the cloud's answer or a list.
        assert_eq!(word(false, false), Word::Nothing);
        assert_eq!(word(false, true), Word::Nothing);
        // Offered only where the cloud may never settle it, and each asks
        // first, as the dots say.
        assert_eq!(Odd::Leaving.own_word(), Some("I switched it off myself..."));
        assert_eq!(Odd::Unsure.own_word(), Some("It was not armed..."));
        assert_eq!(Odd::Arming.own_word(), None);
        assert_eq!(Odd::Changed.own_word(), None);
    }

    #[test]
    fn a_project_that_closes_says_what_it_leaves_in_the_cloud() {
        let held = armed(&[
            ("p\nDaily", Some("trig_1"), 100),
            ("p\nWeekly", Some("trig_2"), 100),
            // Armed for this PC: nothing of the cloud's.
            ("p\nHere", None, 100),
            ("q\nNightly", Some("trig_3"), 100),
        ]);
        let records = [record("p\nMonthly", 1000), record("q\nHourly", 1000)];
        let off = |key: &str, name: &str| Off {
            id: format!("trig_{name}"),
            dir: String::new(),
            name: name.into(),
            key: key.into(),
            told: false,
        };
        let offs = [off("p", "Old"), off("q", "Older")];
        let p = left("p", &held, &records, &offs);
        assert_eq!(p.armed, ["Daily", "Weekly"]);
        assert_eq!(p.unsure, ["Monthly"]);
        assert_eq!(p.owed, ["Old"]);
        let end = "End all 2 running sessions in widgets?";
        let asked = p.asked("widgets", Some(end)).unwrap();
        assert_eq!(asked.title, "Close widgets");
        assert!(
            asked.text.starts_with(
                "End all 2 running sessions in widgets?\n\n4 cloud schedules of widgets keep \
                 running in Claude's cloud after the project is closed"
            ),
            "{}",
            asked.text
        );
        assert!(
            asked.text.contains(
                "\n\nArmed: Daily, Weekly.\nMaybe armed: Monthly.\nDisarmed and still on: Old.\n\n"
            ),
            "{}",
            asked.text
        );
        assert!(asked.text.contains(WEB) && asked.text.contains("maybe armed, the cloud is asked"));
        // Leaving them running comes first, where Enter lands.
        assert_eq!(
            asked.buttons,
            [
                "End, leave them running",
                "End and switch them off",
                "Cancel"
            ]
        );
        // One schedule and no session to end: said of one, and nothing
        // of a maybe armed stone it does not have.
        let asked = left("q", &held, &[], &[]).asked("gadgets", None).unwrap();
        assert!(
            asked.text.starts_with(
                "A cloud schedule of gadgets keeps running in Claude's cloud after the project \
                 is closed"
            ),
            "{}",
            asked.text
        );
        assert!(asked.text.contains("\n\nArmed: Nightly.\n\n"), "{}", asked.text);
        assert!(!asked.text.contains("maybe armed"), "{}", asked.text);
        assert_eq!(
            asked.buttons,
            [
                "Close, leave it running",
                "Close and switch it off",
                "Cancel"
            ]
        );
        // Only an owed switch off or only an arming record asks too.
        assert!(left("q", &BTreeMap::new(), &[], &offs).asked("gadgets", None).is_some());
        assert!(left("q", &BTreeMap::new(), &records, &[]).asked("gadgets", None).is_some());
        // A project with nothing there closes without the question, and a
        // key that another's begins with is not taken for it.
        assert_eq!(left("r", &held, &records, &offs), Left::default());
        assert_eq!(Left::default().asked("other", Some(end)), None);
        let long = armed(&[("pp\nDaily", Some("trig_1"), 100)]);
        assert_eq!(left("p", &long, &[], &[]), Left::default());
    }

    #[test]
    fn an_armed_cloud_stone_is_unseen_when_its_project_has_no_tile() {
        let held = armed(&[
            ("p\nDaily", Some("trig_1"), 100),
            ("q\nNightly", Some("trig_2"), 100),
            ("q\nHere", None, 100),
        ]);
        assert!(unseen(&held, &names(&["p", "q"])).is_empty());
        assert_eq!(unseen(&held, &names(&["p"])), ["q\nNightly"]);
        assert_eq!(unseen(&held, &[]), ["p\nDaily", "q\nNightly"]);
    }

    #[test]
    fn a_record_asks_for_a_list_only_until_one_could_have_decided_it() {
        // Never listed, or listed before the create could have ended.
        assert!(unweighed(1000, None));
        assert!(unweighed(1000, Some(999)));
        assert!(unweighed(1000, Some(1000 + ANSWERED - 1)));
        // Left standing by a late enough list, as by one that was not
        // whole: no tome that opens asks again for it.
        assert!(!unweighed(1000, Some(1000 + ANSWERED)));
        // The create's own two calls fit in the wait.
        assert!(ANSWERED > 2 * helper::LONGEST.as_secs());
    }

    #[test]
    fn what_is_owed_and_what_is_being_armed_outlive_the_app() {
        let dir = folder("records");
        let kept = Kept {
            off: vec![Off {
                id: "trig_01EXAMPLE".into(),
                dir: String::new(),
                name: "Daily".into(),
                key: "p".into(),
                told: true,
            }],
            arming: vec![record("p\nWeekly", 1000)],
            repos: [("p".to_string(), WIDGETS.to_string())].into(),
            ..Kept::default()
        };
        write(&dir, &kept).unwrap();
        let (back, bad) = read(&dir);
        assert!(!bad);
        assert_eq!(back.off, kept.off);
        assert_eq!(back.arming, kept.arming);
        assert_eq!(back.repos, kept.repos);
        // What a stone left behind shows on that stone, in its project.
        assert!(back.off[0].of("p", "Daily"));
        assert!(!back.off[0].of("q", "Daily") && !back.off[0].of("p", "Weekly"));
        let stray = Off {
            name: "horadric: Daily".into(),
            ..back.off[0].clone()
        };
        assert!(stray.of("p", "Daily"));
        // A file from before the records reads, and has the cloud listed.
        let old: Kept =
            serde_json::from_str(r#"{"off":[{"id":"trig_1","dir":"","name":"Daily"}],"unsure":2}"#)
                .unwrap();
        assert!(old.arming.is_empty() && old.unsure > 0);
        assert_eq!((old.off[0].key.as_str(), old.off[0].told), ("", false));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
