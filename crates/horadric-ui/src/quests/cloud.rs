//! The runner's cloud branch: a quest with the notes line `Runs: cloud`
//! is sent to Claude's cloud instead of getting a session here, and its
//! work is looked for on GitHub as a branch, `claude/<slug>`.
//!
//! A send starts an unattended run under the human's account that cannot
//! be deleted from here, so one quest must never make two. The log is
//! what holds that, not this process's memory, which a restart empties:
//! the quest is written down as `sending` before the cloud is asked, and
//! the cloud is asked only once the file itself reads so. Whatever becomes
//! of the create after that, the quest is no longer open, and nothing
//! sends a quest that is not open. See [`send`] for the order.
//!
//! The other rules are fuses, as the runner's own are:
//! - a quest is sent on the human's click only, in every mode, while
//!   [`SENDS_ALONE`] is off;
//! - one send at a time, of any project, and never within the runner's
//!   start gap of another start in the project;
//! - at most `cloud::MOST` quests of a project are out at once, those
//!   being sent among them;
//! - a quest that was not ready is tried again no sooner than
//!   `cloud::LOOK_GAP`, and one whose send failed at most [`TRIES`] times
//!   in a run;
//! - a quest that is out or being sent is never sent again, however long
//!   it is silent. One still `sending` after `cloud::STUCK` waits for a
//!   person to say whether the cloud has it.
//!
//! What asks git, the network or the cloud runs on a thread, and what it
//! found is heard on the runner's next look, a second later at most.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use horadric_core::cloud::{self, Listed, Run, Sent, Spec, Trigger, Unready, When};
use horadric_core::tasks::{self, Holder, Mark, Mode, Next, Task, Wait};
use horadric_hooks::cloud::{self as helper, Cli};
use horadric_hooks::tasks as file;
use horadric_pty::headless;

use super::runner::{Menu, Merge, Runner};
use super::{unix_now, SessionSpec, Toast};
use crate::board::{self, Board, CloudRow};

const NAME: &str = cloud::PREFIX;

/// Where the human sees every cloud task of the account, the ones a list
/// that is not whole left out among them.
const ROUTINES: &str = "https://claude.ai/code/routines";

/// Whether the runner sends a cloud quest by itself in the modes that run.
/// Off: Claude Code asks for a person's approval before a cloud task is
/// made, and the human has not yet said that Horadric may make one with
/// nobody there. Until they do, a quest is sent on their click only, in
/// every mode. Turning this on is the human's decision, not a tuning.
pub(crate) const SENDS_ALONE: bool = false;

/// How many sends of one quest may come to nothing in a run before only a
/// click sends it: each try costs model turns.
const TRIES: u32 = 3;

const LOOK_GAP: Duration = Duration::from_secs(cloud::LOOK_GAP);

/// How the notes line starts that keeps the cloud session of a quest
/// whose branch came back: its id, then where the human sees it.
const SESSION: &str = "Session:";

/// How the notes line starts that says the human was told a quest is
/// silent. Under `cloud::NOTE`, so the cloud agent is never told it.
const SILENT: &str = "Cloud: silent, told";

/// The cloud environment of each repository, once learnt: finding it
/// costs a whole model turn.
type Envs = Arc<Mutex<HashMap<String, String>>>;

/// The projects a thread is at work for. Each is held by its thread, not
/// by what the thread reports: a thread that ends with no report, by a
/// panic or an early return, would else leave its project marked for the
/// rest of the run.
#[derive(Clone, Default)]
pub(crate) struct Flags(Arc<Mutex<HashSet<String>>>);

impl Flags {
    fn set(&self) -> MutexGuard<'_, HashSet<String>> {
        // A thread that died holding the lock left the set whole.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn has(&self, key: &str) -> bool {
        self.set().contains(key)
    }

    fn any(&self) -> bool {
        !self.set().is_empty()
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

/// A project marked in [`Flags`] for as long as this lives.
pub(crate) struct Raised {
    flags: Flags,
    key: String,
}

impl Drop for Raised {
    fn drop(&mut self) {
        self.flags.set().remove(&self.key);
    }
}

/// What the runner keeps of the cloud between looks. None of it is what
/// keeps a quest from being sent twice: that is in the log.
#[derive(Default)]
pub(crate) struct State {
    /// What the threads found, heard on the next look.
    back: Arc<Mutex<Vec<Back>>>,
    envs: Envs,
    /// The projects with a send on its way.
    sending: Flags,
    /// The quests with a send on its way, so nobody opens or adopts one
    /// whose create may still land. Held by the thread that sends.
    in_flight: Flags,
    /// The triggers whose runs the cloud was asked for in this run of the
    /// app, by project and trigger, with the newest run it gave. Asked
    /// once: a branch that came back and cannot be written down is looked
    /// at again every `cloud::LOOK_GAP`, and each asking is a model turn.
    ran: HashMap<(String, String), Option<Run>>,
    /// The triggers whose quest came back and could not be written down,
    /// so the human is told once and not at every look.
    unlanded: HashSet<(String, String)>,
    /// The projects whose branches a thread is looking at.
    looking: Flags,
    /// The quests last seen stuck, by project and title, so the boards
    /// are read again when one becomes so: only the clock makes it so.
    stuck: HashSet<(String, String)>,
    /// When each project's branches were last looked at.
    looked: HashMap<String, Instant>,
    /// When a send of each project last came to nothing.
    tried: HashMap<String, Instant>,
    /// How many sends of each quest failed, by project and title.
    fails: HashMap<(String, String), u32>,
    /// What each project was last told is in the way, as the quest and
    /// the why, so it is said once while it holds.
    unready: HashMap<String, (String, String)>,
    /// Why each quest was last not sent, by project and title, for its
    /// row: a toast is gone in seconds, and the quest stays open for as
    /// long as the reason holds.
    reasons: HashMap<(String, String), String>,
    /// The quests the cloud is being asked about, so a second click costs
    /// no second turn. Held by the thread that asks, as the projects are.
    asking: Flags,
}

/// One mark for the quest `title` of project `key`. No key and no title
/// holds a line break, so no two quests share a mark.
fn quest_mark(key: &str, title: &str) -> String {
    format!("{key}\n{title}")
}

impl State {
    /// Marks the quest `title` of project `key` as asked about, until what
    /// this gives is dropped. None while a question about it is out.
    fn ask_once(&self, key: &str, title: &str) -> Option<Raised> {
        self.asking.raise(&quest_mark(key, title))
    }

    /// Marks the quest `title` of project `key` as having a send on its
    /// way, until what this gives is dropped.
    fn fly(&self, key: &str, title: &str) -> Option<Raised> {
        self.in_flight.raise(&quest_mark(key, title))
    }

    /// Whether a send of the quest is on its way in this process: its
    /// create may still land, whatever the log's clock says of it.
    pub(crate) fn in_flight(&self, key: &str, title: &str) -> bool {
        self.in_flight.has(&quest_mark(key, title))
    }

    /// The quests of project `key` that were last not sent, each with why.
    pub(crate) fn reasons(&self, key: &str) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = self
            .reasons
            .iter()
            .filter(|((k, _), _)| k == key)
            .map(|((_, title), why)| (title.clone(), why.clone()))
            .collect();
        out.sort();
        out
    }
}

/// What a thread found.
enum Back {
    Send {
        key: String,
        title: String,
        by_hand: bool,
        result: Result<Sent, Trouble>,
    },
    Looked {
        key: String,
        dir: PathBuf,
        /// The heads on GitHub and the quests whose branch is among them
        /// and fetched, or why GitHub could not be asked.
        result: Result<(Vec<String>, Vec<Landed>), String>,
    },
    /// The human asked the cloud about a quest.
    Asked {
        key: String,
        title: String,
        result: Result<Vec<(Run, Option<String>)>, String>,
    },
    /// A quest taken back had its trigger stopped, or not.
    Stopped {
        title: String,
        id: String,
        result: Result<(), String>,
    },
    /// The human said a stuck quest was sent, and the cloud's list was
    /// asked for the trigger: its id, written down, or why not.
    Adopted {
        title: String,
        result: Result<String, String>,
    },
}

/// What the menu of a quest that is out or back offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pick {
    /// The merge the notification offered.
    Merge,
    /// Its session's page, in the project's browser pane.
    Browser,
    /// Its runs and the newest one's log, which costs model turns.
    Ask,
    /// Its session carried on in a terminal here.
    Teleport,
    /// Open again and this machine's, its trigger stopped.
    TakeBack,
    /// A stuck quest did reach the cloud: its trigger is looked for.
    WasSent,
    /// A stuck quest did not: open again, to be sent.
    WasNotSent,
}

/// What a click on a cloud quest's row offers, in the menu's order. A
/// page and a teleport need the session, which is known once the cloud
/// was asked. Nothing is taken back once the work is here: only the merge
/// is left to do. A quest not sent yet has no menu, a click sends it, and
/// one on its way has none either. A stuck one has no trigger to ask or
/// stop, only the question whether it was sent.
pub(crate) fn picks(row: CloudRow, session: Option<&(String, Option<String>)>) -> Vec<Pick> {
    let mut out = Vec::new();
    let landed = match row {
        CloudRow::Stuck(_) => return vec![Pick::WasSent, Pick::WasNotSent],
        CloudRow::Out(_) | CloudRow::Silent(_) => false,
        CloudRow::Landed => true,
        CloudRow::Waiting | CloudRow::Unready | CloudRow::Sending(_) => return out,
    };
    if landed {
        out.push(Pick::Merge);
    }
    if session.is_some_and(|(_, url)| url.is_some()) {
        out.push(Pick::Browser);
    }
    out.push(Pick::Ask);
    if session.is_some() {
        out.push(Pick::Teleport);
    }
    if !landed {
        out.push(Pick::TakeBack);
    }
    out
}

/// The trigger a quest was last sent as, kept in its notes after its
/// branch came back too, so its runs can still be asked for.
pub(crate) fn trigger_of(task: &Task) -> Option<String> {
    task.notes.iter().rev().find_map(|n| {
        let id = n.strip_prefix(cloud::NOTE)?.split_whitespace().next()?;
        id.starts_with("trig_").then(|| id.to_string())
    })
}

/// How many lines of a run's log a dialog shows: its end says how the run
/// went, and a dialog is no pager.
const LOG_LINES: usize = 20;

/// What the human reads after asking the cloud: each run on a line,
/// newest first, then the end of the newest one's log.
pub(crate) fn said(runs: &[(Run, Option<String>)]) -> String {
    if runs.is_empty() {
        return "It has not run yet.".into();
    }
    let mut out: Vec<String> = runs
        .iter()
        .map(|(r, _)| {
            let state = r.worker.as_deref().or(r.status.as_deref()).unwrap_or("?");
            match r.at {
                Some(at) => format!("{state}, started {}", tasks::utc(at)),
                None => state.to_string(),
            }
        })
        .collect();
    if let Some(log) = runs.iter().find_map(|(_, log)| log.as_deref()) {
        let lines: Vec<&str> = log.lines().filter(|l| !l.trim().is_empty()).collect();
        let from = lines.len().saturating_sub(LOG_LINES);
        out.push(String::new());
        out.extend(lines[from..].iter().map(|l| tasks::one_line(l)));
    }
    out.join("\n")
}

/// Asks the cloud for the runs of trigger `id` and the log of the newest.
/// On a thread: two model turns at most.
fn ask(dir: &Path, id: &str) -> Result<Vec<(Run, Option<String>)>, String> {
    let exe = headless::claude_exe().ok_or("Claude Code is not installed")?;
    let cli = Cli {
        exe: &exe,
        unset: headless::ENV_REMOVE,
    };
    let ((runs, _), _) = helper::runs(cli, dir, id).map_err(|f| f.why)?;
    let mut out: Vec<(Run, Option<String>)> = runs.into_iter().map(|r| (r, None)).collect();
    if let Some((run, log)) = out.first_mut() {
        // A run with no log yet is still worth its line.
        *log = helper::run_log(cli, dir, &run.id)
            .ok()
            .map(|(said, _)| said);
    }
    Ok(out)
}

/// Stops trigger `id` from firing. On a thread: a model turn.
fn stop(dir: &Path, id: &str) -> Result<(), String> {
    let exe = headless::claude_exe().ok_or("Claude Code is not installed")?;
    let cli = Cli {
        exe: &exe,
        unset: headless::ENV_REMOVE,
    };
    helper::disable(cli, dir, id).map(|_| ()).map_err(|f| f.why)
}

/// A sent quest whose branch came back.
pub(crate) struct Landed {
    title: String,
    sent: Sent,
    /// Its newest run, when the cloud was asked and said.
    run: Option<Run>,
    /// Whether the cloud was asked for its runs by this look, whatever
    /// came of it: the turn is spent.
    asked: bool,
}

/// Why a send came to nothing, or to less than a quest written down as
/// sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Trouble {
    /// Nothing to say: the log changed, or the project's quests are out.
    Wait,
    /// Something the human can mend is in the way. Nothing was asked of
    /// the cloud, and the quest is open as it was.
    Unready(String),
    /// The quest could not be written down as being sent, so the cloud
    /// was not asked.
    Unwritten(String),
    /// The cloud was asked and certainly made nothing. The quest is open
    /// again.
    Failed(String),
    /// The cloud was asked and may have made the run: its answer was lost
    /// or does not read. The quest stays as being sent.
    Lost(String),
    /// The cloud made the run as this trigger, and the log could not be
    /// marked with it. The quest stays as being sent.
    Unmarked { id: String, why: String },
    /// The cloud made the run as this trigger for a quest that is neither
    /// being sent nor open any more, so the trigger was turned off again,
    /// or could not be, with why.
    Orphan { id: String, off: Result<(), String> },
}

impl Trouble {
    /// Whether the quest is left written down as being sent, so that
    /// nothing sends it again before a person has looked.
    pub(crate) fn left_sending(&self) -> bool {
        matches!(self, Trouble::Lost(_) | Trouble::Unmarked { .. })
    }
}

/// Why the runner does not send now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Hold {
    /// Another send is on its way.
    Busy,
    /// `cloud::MOST` quests of the project are out.
    Full,
    /// The last try came to nothing less than `cloud::LOOK_GAP` ago.
    Early,
    /// Its sends failed [`TRIES`] times in this run.
    GaveUp,
}

/// What a send is weighed on.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Gate {
    /// A send is on its way, of any project.
    pub sending: bool,
    /// How many quests of the project are out.
    pub out: usize,
    /// How long ago a send of the project last came to nothing.
    pub tried: Option<Duration>,
    /// How many sends of this quest failed in this run.
    pub fails: u32,
}

/// Whether a quest may be sent now. A click passes the two fuses that
/// only pace the runner: the human asked, and waits for an answer.
pub(crate) fn may_send(g: &Gate, by_hand: bool) -> Result<(), Hold> {
    if g.sending {
        return Err(Hold::Busy);
    }
    if g.out >= cloud::MOST {
        return Err(Hold::Full);
    }
    if by_hand {
        return Ok(());
    }
    if g.fails >= TRIES {
        return Err(Hold::GaveUp);
    }
    if g.tried.is_some_and(|ago| ago < LOOK_GAP) {
        return Err(Hold::Early);
    }
    Ok(())
}

/// Whether the runner would send quests by itself in `mode`, were it
/// allowed to: where it starts sessions by itself, but not under Warriv,
/// who does not send.
fn sends_in(mode: Mode) -> bool {
    matches!(mode, Mode::Review | Mode::Auto)
}

/// Whether the runner sends quests by itself in `mode`: in none while
/// [`SENDS_ALONE`] is off.
pub(crate) fn sends(mode: Mode) -> bool {
    SENDS_ALONE && sends_in(mode)
}

/// Whether a quest is out in the cloud now.
pub(crate) fn is_out(task: &Task) -> bool {
    cloud::sent_of(task).is_some()
}

/// Whether a quest is the cloud's, whatever state it is in, so no session
/// here may be started on it.
pub(crate) fn runs_there(task: &Task) -> bool {
    cloud::marked(task)
}

/// Whether the quest on `line` of the log in `dir` is the cloud's, read
/// now rather than from the last look.
pub(crate) fn marked_at(dir: &Path, line: usize, title: &str) -> bool {
    tasks::parse(&file::read(dir))
        .iter()
        .any(|t| t.line == line && t.title == title && cloud::marked(t))
}

/// A quest seen as one that waits on something outside, which the runner
/// passes by and the quests after it wait for.
pub(crate) fn passed_by(mut t: Task) -> Task {
    t.mark = Mark::Blocked;
    t.wait = Some(Wait::Outside("cloud".into()));
    t
}

/// The list as the runner sees it when it looks for a session to start:
/// an open quest of the cloud's waits on the cloud already, so it is
/// never the next to start and never holds up the quests behind it. Line
/// for line the list it was given.
pub(crate) fn local(list: &[Task]) -> Vec<Task> {
    list.iter()
        .cloned()
        .map(|t| if cloud::wanted(&t) { passed_by(t) } else { t })
        .collect()
}

/// The quest the runner sends next, by index: the first open one of the
/// cloud's the list's order lets through. The order is the runner's own
/// (`tasks::next`), so a paused session or an `After:` line holds a send
/// as it holds a start. A quest for a session here does not, and neither
/// do the sessions in hand: the cloud takes no place among them.
pub(crate) fn to_send(list: &[Task], mode: Mode, holder: impl Fn(&str) -> Holder) -> Option<usize> {
    if !sends(mode) {
        return None;
    }
    next_in(list, mode, holder)
}

/// The quest [`to_send`] would pick in a mode that sends. Only an open
/// quest is ever picked: one being sent is blocked on the cloud, as one
/// that is out is.
fn next_in(list: &[Task], mode: Mode, holder: impl Fn(&str) -> Holder) -> Option<usize> {
    if !sends_in(mode) {
        return None;
    }
    let view: Vec<Task> = list
        .iter()
        .cloned()
        .map(|t| match t.mark == Mark::Open && !cloud::marked(&t) {
            true => passed_by(t),
            false => t,
        })
        .collect();
    match tasks::next(&view, mode, usize::MAX, holder, |_| false) {
        Next::Start(i) => Some(i),
        _ => None,
    }
}

/// Whether a project's branches are looked at now: only while quests of
/// its are out, one look at a time, `cloud::LOOK_GAP` apart. The first
/// look of a run is at once, since the machine may have been off all
/// night.
pub(crate) fn look_due(out: usize, looking: bool, last: Option<Duration>) -> bool {
    out > 0 && !looking && last.is_none_or(|ago| ago >= LOOK_GAP)
}

/// The notes line that says the human was told at `now`.
fn silent_note(now: u64) -> String {
    format!("{SILENT} {}", tasks::utc(now))
}

/// Whether the human is told that a sent quest is silent: out for
/// `cloud::QUIET` with no branch, and not told since it was sent. The
/// telling is kept in the log, so a restart does not say it again.
pub(crate) fn quiet_due(task: &Task, sent: &Sent, now: u64) -> bool {
    let told = task.notes.iter().any(|n| {
        n.strip_prefix(SILENT)
            .and_then(|at| tasks::parse_utc(at.trim()))
            .is_some_and(|at| at >= sent.at)
    });
    now.saturating_sub(sent.at) >= cloud::QUIET && !told
}

/// The notes line that keeps a run's session.
fn session_note(run: &Run) -> String {
    match &run.url {
        Some(url) => format!("{SESSION} {} {url}", run.id),
        None => format!("{SESSION} {}", run.id),
    }
}

/// The cloud session of a quest whose branch came back, as its id and
/// where the human sees it: what the quest's menu teleports to and opens.
/// None when the cloud was not asked, or did not say.
pub(crate) fn session_of(task: &Task) -> Option<(String, Option<String>)> {
    task.notes.iter().rev().find_map(|n| {
        let mut words = n.strip_prefix(SESSION)?.split_whitespace();
        let id = words.next()?.to_string();
        Some((id, words.next().map(str::to_string)))
    })
}

/// The log with the sent quest on `line` handed to the human, its branch
/// having come back: blocked on them since `now`, asked to review the
/// branch, with the run's session under its notes. Nothing lands by
/// itself, whatever the mode. None when the line holds something else
/// now, or a quest that is not out.
pub(crate) fn landed_text(
    text: &str,
    line: usize,
    title: &str,
    sent: &Sent,
    run: Option<&Run>,
    now: u64,
) -> Option<String> {
    // Core's own check that the quest is out, and its wait let go of.
    let back = cloud::landed_line(text, line, title, Mark::Review)?;
    let ask = format!("Review {}", sent.branch);
    let needs = tasks::blocked_line(
        Mark::Blocked,
        title,
        None,
        None,
        None,
        Some(now),
        Some(&ask),
    );
    let out = tasks::replace_line(&back, line, &needs)?;
    Some(match run {
        Some(run) => tasks::insert_note(&out, tasks::end_of(&out, line), &session_note(run)),
        None => out,
    })
}

/// The cloud environment for `repo`: the one learnt earlier in this run,
/// else one learnt from the account's triggers, which costs a turn.
fn environment(cli: Cli, dir: &Path, repo: &str, envs: &Envs) -> Result<String, Trouble> {
    if let Some(known) = envs.lock().ok().and_then(|e| e.get(repo).cloned()) {
        return Ok(known);
    }
    let (triggers, _) = helper::list(cli, dir).map_err(|f| Trouble::Failed(f.why))?;
    let found = helper::environment(&triggers, repo).ok_or_else(|| {
        Trouble::Failed(
            "No cloud environment is known: the account has no cloud task to learn one from. \
             Make one at https://claude.ai/code/routines."
                .into(),
        )
    })?;
    if let Ok(mut e) = envs.lock() {
        e.insert(repo.to_string(), found.clone());
    }
    Ok(found)
}

/// Why a quest is not written down as being sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refused {
    /// No open quest of that title is marked for the cloud: the log
    /// changed, or the quest is out or being sent already.
    Gone,
    /// `cloud::MOST` quests of the project are out or being sent.
    Full,
    /// Another quest's work comes back on the branch.
    Branch,
}

/// The log with the quest `title` written down as being sent at `now`,
/// and that quest as it stood. The quest is the one open and marked for
/// the cloud, never just the first of that title, and one being sent or
/// out is never it. The count of those out and the branches held are
/// read from the same text, so under the log's lock two senders cannot
/// both pass.
pub(crate) fn claimed_text(
    text: &str,
    title: &str,
    branch: &str,
    now: u64,
) -> Result<(String, Task), Refused> {
    let line = cloud::line_of(text, title, cloud::wanted).ok_or(Refused::Gone)?;
    let log = tasks::parse(text);
    if cloud::out(&log) >= cloud::MOST {
        return Err(Refused::Full);
    }
    if cloud::claimed(&log).iter().any(|b| b == branch) {
        return Err(Refused::Branch);
    }
    let new = cloud::sending_line(text, line, title, branch, now).ok_or(Refused::Gone)?;
    let task = log
        .into_iter()
        .find(|t| t.line == line)
        .ok_or(Refused::Gone)?;
    Ok((new, task))
}

/// What became of a create, as far as the log is concerned.
pub(crate) enum End<'a> {
    /// The cloud made the trigger.
    Made(&'a Sent),
    /// It is certain that the cloud made none.
    Unmade,
    /// The cloud was asked and nothing certain came back.
    Lost,
}

/// The log after a create for the quest `title`, which is written down as
/// being sent: out as the trigger that was made, open again where none
/// was, and left as it is where nobody knows. None for no change.
///
/// A trigger that was made is written down even when the quest is no
/// longer being sent but open again, opened while the create was on its
/// way: left open, the next click would send it a second time. None then
/// only when the log holds no such quest at all, and [`send`] turns the
/// trigger off.
pub(crate) fn settled(text: &str, title: &str, end: &End) -> Option<String> {
    match end {
        End::Made(sent) => cloud::made_line(text, title, sent),
        End::Unmade => {
            let line = cloud::line_of(text, title, cloud::sending)?;
            cloud::unsent(text, line, title)
        }
        End::Lost => None,
    }
}

/// Whether an id the cloud gave can stand in a line of the log as one
/// word.
fn plain(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Writes the quest down as being sent, before the cloud is asked, and
/// gives the quest as it stood. Believed only when the file itself says
/// so afterwards: an error here means the cloud must not be asked.
fn claim(dir: &Path, title: &str, branch: &str) -> Result<Task, Trouble> {
    let now = unix_now();
    let mut found = None;
    let wrote = file::update(dir, |text| match claimed_text(text, title, branch, now) {
        Ok((new, task)) => {
            found = Some(Ok(task));
            Some(new)
        }
        Err(refused) => {
            found = Some(Err(refused));
            None
        }
    });
    let wrote = wrote.map_err(|e| {
        Trouble::Unwritten(format!(
            "The quest log could not be written, so nothing was sent. {}: {e}",
            file::file(dir).display()
        ))
    })?;
    let task = match found {
        Some(Ok(task)) => task,
        Some(Err(Refused::Gone | Refused::Full)) => return Err(Trouble::Wait),
        Some(Err(Refused::Branch)) => {
            return Err(Trouble::Unready(format!(
                "Another quest's work already comes back on {branch}. Give this one a title that \
                 shortens to other words."
            )))
        }
        None => return Err(Trouble::Wait),
    };
    let there = cloud::line_of(&file::read(dir), title, cloud::sending).is_some();
    if !wrote || !there {
        return Err(Trouble::Unwritten(format!(
            "The quest log does not show the quest as being sent after it was written, so \
             nothing was sent. Look at {}",
            file::file(dir).display()
        )));
    }
    Ok(task)
}

/// What a refusal becomes when the quest it left could not be opened
/// again: nothing was sent, but the quest stays as being sent, which is
/// safe and needs a person.
fn not_put_back(title: &str, trouble: Trouble) -> Trouble {
    let why = match trouble {
        Trouble::Unready(why) | Trouble::Failed(why) => why,
        _ => String::new(),
    };
    Trouble::Failed(format!(
        "{why} Nothing was sent, but the quest log could not be put back. Do it with: \
         horadric cloud unsend \"{title}\""
    ))
}

/// Asks the cloud for the trigger of a quest that is written down as
/// being sent. Every error but [`Trouble::Lost`] says that nothing was
/// made.
fn create_for(dir: &Path, task: &Task, branch: &str, envs: &Envs) -> Result<Trigger, Trouble> {
    let exe = headless::claude_exe();
    let mut facts = helper::facts(exe.as_deref(), dir);
    // This quest is among those out since it was written down.
    facts.out = facts.out.saturating_sub(1);
    match cloud::ready(&facts) {
        Ok(()) => {}
        Err(Unready::Full) => return Err(Trouble::Wait),
        Err(why) => return Err(Trouble::Unready(why.why())),
    }
    let (Some(exe), Some(repo)) = (exe, facts.repo) else {
        return Err(Trouble::Wait);
    };
    // A branch that is there already would read as this quest's work.
    let heads = helper::heads(dir).map_err(|e| {
        Trouble::Unready(format!("GitHub could not be asked for its branches: {e}"))
    })?;
    let known = Sent {
        id: String::new(),
        at: 0,
        branch: branch.to_string(),
    };
    if cloud::landed(&known, &heads) {
        return Err(Trouble::Unready(format!(
            "{branch} is on GitHub already. Delete it there, or give the quest another title."
        )));
    }
    let cli = Cli {
        exe: &exe,
        unset: headless::ENV_REMOVE,
    };
    let spec = Spec {
        name: format!("{NAME}{}", task.title),
        // The helper sets the time itself, right before it asks: one
        // taken here has passed once the environment was asked for.
        when: When::Once(unix_now() + helper::AHEAD),
        prompt: cloud::prompt(task, branch),
        environment: environment(cli, dir, &repo, envs)?,
        repo,
        // The local rung names no model of Claude's, and the cloud has
        // no model server: such a quest runs there on the default.
        model: helper::model(task.claude_model()).to_string(),
    };
    match helper::create_soon(cli, dir, &spec) {
        Ok(((trigger, _), _)) => Ok(trigger),
        Err(f) if f.unmade => Err(Trouble::Failed(f.why)),
        Err(f) => Err(Trouble::Lost(f.why)),
    }
}

/// Sends the open quest `title` of the log in `dir`, as `horadric cloud
/// send` does and in its order:
/// 1. the quest is written down as being sent, and the file read back;
/// 2. what must hold is checked, and on a refusal the quest opened again;
/// 3. the cloud is asked, once;
/// 4. the log is marked with the trigger, or the quest opened again when
///    it is certain that none was made, or left as it is.
///
/// Nothing after step 1 can lead to a second create: the quest is not
/// open, and this is never called for one that is not. A thread that dies
/// or an app that is closed after step 1 leaves the quest as being sent.
///
/// On a thread: it runs git, asks GitHub and waits for a headless `claude`
/// twice at most.
fn send(dir: &Path, title: &str, envs: &Envs) -> Result<Sent, Trouble> {
    let branch = cloud::branch(title);
    let task = claim(dir, title, &branch)?;
    let made = create_for(dir, &task, &branch, envs).map(|trigger| Sent {
        id: trigger.id,
        at: unix_now(),
        branch,
    });
    let end = match &made {
        Ok(sent) if plain(&sent.id) => End::Made(sent),
        // A run under an id the log cannot keep is a run all the same.
        Ok(_) | Err(Trouble::Lost(_)) => End::Lost,
        Err(_) => End::Unmade,
    };
    let wrote = file::update(dir, |text| settled(text, title, &end));
    let sent = match made {
        Ok(sent) => sent,
        Err(lost @ Trouble::Lost(_)) => return Err(lost),
        Err(unmade) if matches!(wrote, Ok(true)) => return Err(unmade),
        Err(unmade) => return Err(not_put_back(title, unmade)),
    };
    let why = match wrote {
        Ok(true) => return Ok(sent),
        Ok(false) if !plain(&sent.id) => "its id is not one the quest log can keep.".to_string(),
        // The log holds the quest neither as being sent nor open: it was
        // taken back or removed while the create was on its way. Nothing
        // would ever look for this run's branch, so it is stopped: the
        // one trigger this create's own answer named, and no other.
        Ok(false) => {
            // Unless it is out as this very trigger already: `horadric
            // cloud adopt` found it in the cloud's list a moment sooner.
            let adopted = tasks::parse(&file::read(dir))
                .iter()
                .filter(|t| t.title == title)
                .filter_map(cloud::sent_of)
                .any(|s| s.id == sent.id);
            if adopted {
                return Ok(sent);
            }
            let off = stop(dir, &sent.id);
            return Err(Trouble::Orphan { id: sent.id, off });
        }
        Err(e) => format!("the quest log could not be written: {e}."),
    };
    Err(Trouble::Unmarked { id: sent.id, why })
}

/// The trigger a stuck quest was sent as, among those the cloud listed:
/// the one that is this project's own, of the quest's name, a one off,
/// and from the half hour after the quest was written down at `sending`.
/// By the name alone, a quest of one project could adopt, and then turn
/// off, a schedule of the same title in another. The error says what was
/// found and what the human does then. It says that nothing was sent only
/// of a list that is whole: a trigger on a page that was not read is
/// there all the same.
pub(crate) fn adoptable(
    listed: &Listed,
    title: &str,
    repo: &str,
    sending: u64,
) -> Result<String, String> {
    let name = format!("{NAME}{title}");
    let by_hand = format!("horadric cloud adopt \"{title}\" <trig id>");
    let none = match cloud::adoptable(listed, title, repo, sending) {
        Ok(one) if plain(&one.id) => return Ok(one.id.clone()),
        Ok(one) => {
            return Err(format!(
                "The cloud task named \"{name}\" has an id the quest log cannot keep: {}",
                one.id
            ))
        }
        Err(none) => none,
    };
    if !none.several.is_empty() {
        return Err(format!(
            "{} cloud tasks of this project are named \"{name}\" and were made when the quest \
             was sent: {}. Say which one: {by_hand}",
            none.several.len(),
            none.several.join(", ")
        ));
    }
    let near: String = none
        .near
        .iter()
        .map(|(id, why)| format!(" {id} has the name, but {why}."))
        .collect();
    Err(match none.whole {
        true => format!(
            "No cloud task of this project is named \"{name}\" and was made when the quest was \
             sent.{near} If it was not sent, pick \"It was not sent\". If it is another one: \
             {by_hand}"
        ),
        false => format!(
            "The cloud has more tasks than it listed, and none of those listed is this \
             quest's.{near} The list is too long to be sure whether it was sent: look at \
             {ROUTINES}, then {by_hand}"
        ),
    })
}

/// The log with the quest `title`, left as being sent, out as trigger
/// `id`: when it was sent and its branch stay as they were written down.
pub(crate) fn adopted_text(text: &str, title: &str, id: &str) -> Option<String> {
    let line = cloud::line_of(text, title, cloud::sending)?;
    let task = tasks::parse(text).into_iter().find(|t| t.line == line)?;
    let was = cloud::sent_of(&task)?;
    let sent = Sent {
        id: id.to_string(),
        ..was
    };
    cloud::send_line(text, line, title, &sent)
}

/// Looks in the cloud's list for the trigger of the stuck quest `title`
/// and writes it down. On a thread: one model turn, and only a read.
fn adopt(dir: &Path, title: &str) -> Result<String, String> {
    let exe = headless::claude_exe().ok_or("Claude Code is not installed")?;
    let cli = Cli {
        exe: &exe,
        unset: headless::ENV_REMOVE,
    };
    let repo = helper::repo(dir).ok_or_else(|| Unready::NoGitHub.why())?;
    let sending = tasks::parse(&file::read(dir))
        .iter()
        .filter(|t| t.title == title && cloud::sending(t))
        .find_map(cloud::sent_of)
        .ok_or("The quest is no longer left as being sent.")?
        .at;
    let (listed, _) = helper::list_all(cli, dir).map_err(|f| f.why)?;
    let id = adoptable(&listed, title, &repo, sending)?;
    match file::update(dir, |text| adopted_text(text, title, &id)) {
        Ok(true) => Ok(id),
        Ok(false) => Err(format!(
            "{id} has its name, but the quest is no longer left as being sent."
        )),
        Err(e) => Err(format!(
            "{id} has its name, but the quest log could not be written: {e}. Then: horadric \
             cloud adopt \"{title}\" {id}"
        )),
    }
}

/// Whether the cloud is asked for the runs of a quest whose branch came:
/// when asking is allowed now, the quest has a trigger to ask about, and
/// it was not `asked` before in this run of the app. One still written
/// down as being sent has no trigger, and its branch has just said that
/// the cloud took it.
pub(crate) fn runs_due(ask: bool, sent: &Sent, asked: bool) -> bool {
    ask && !asked && sent.id != cloud::SENDING
}

/// Whether the quest `title` is still out as `sent` in the log: after its
/// branch came and it was to be handed to the human, this says the write
/// did not take.
pub(crate) fn still_out(text: &str, title: &str, sent: &Sent) -> bool {
    tasks::parse(text)
        .iter()
        .any(|t| t.title == title && cloud::sent_of(t).as_ref() == Some(sent))
}

/// Looks on GitHub for the branches of the quests `out` of the log in
/// `dir`, and fetches those that came. The cloud is asked once for the
/// runs of each that came and is marked so, for its session. On a thread.
fn look(dir: &Path, out: Vec<(String, Sent, bool)>) -> Result<(Vec<String>, Vec<Landed>), String> {
    let heads = helper::heads(dir)?;
    let exe = headless::claude_exe();
    let mut landed = Vec::new();
    for (title, sent, ask) in out {
        if !cloud::landed(&sent, &heads) {
            continue;
        }
        // Left out and looked for again next time: a review of a branch
        // that is not here would have nothing to merge.
        if let Err(e) = helper::fetch(dir, &sent.branch) {
            eprintln!("horadric: cannot fetch {}: {e}", sent.branch);
            continue;
        }
        let known = exe.as_ref().filter(|_| ask);
        let asked = known.is_some();
        let run = known.and_then(|exe| {
            let cli = Cli {
                exe,
                unset: headless::ENV_REMOVE,
            };
            let ((runs, _), _) = helper::runs(cli, dir, &sent.id).ok()?;
            runs.into_iter().next()
        });
        landed.push(Landed {
            title,
            sent,
            run,
            asked,
        });
    }
    Ok((heads, landed))
}

pub(crate) trait Cloud: Runner {
    /// Sends the next quest of the cloud's in the list, when the mode
    /// sends by itself and no fuse holds it, which is in no mode while
    /// [`SENDS_ALONE`] is off. True when a send is on its way, which the
    /// caller counts as the project's start of the moment.
    fn cloud_next(&mut self, key: &str, b: &Board) -> bool {
        let Some(i) = to_send(&b.tasks, b.mode, |id| self.holder(id)) else {
            return false;
        };
        self.cloud_send(key, &b.tasks[i].title, cloud::out(&b.tasks), false)
    }

    /// The human's click on an open quest of the cloud's: sent now, in
    /// any mode.
    fn cloud_clicked(&mut self, key: &str, task: &Task) {
        // One being sent or out is not open, and no click sends it again.
        if !cloud::wanted(task) {
            return;
        }
        let out = self
            .boards()
            .borrow()
            .get(key)
            .map_or(0, |b| cloud::out(&b.tasks));
        // Whatever is in the way is said again: the click asked.
        self.tasks_mut().cloud.unready.remove(key);
        if self.cloud_send(key, &task.title, out, true) {
            self.toast(
                Toast::Info,
                &format!("Sending to the cloud: {}", task.title),
                "This takes a moment.",
            );
        }
    }

    /// Starts the thread that sends `title`, unless a fuse holds it. True
    /// when it started.
    fn cloud_send(&mut self, key: &str, title: &str, out: usize, by_hand: bool) -> bool {
        let Some(dir) = self.project_dir(key) else {
            return false;
        };
        let id = (key.to_string(), title.to_string());
        let state = &self.tasks().cloud;
        let gate = Gate {
            sending: state.sending.any(),
            out,
            tried: state.tried.get(key).map(Instant::elapsed),
            fails: state.fails.get(&id).copied().unwrap_or(0),
        };
        if let Err(hold) = may_send(&gate, by_hand) {
            if by_hand {
                let why = match hold {
                    Hold::Full => Unready::Full.why(),
                    _ => "Another quest is on its way to the cloud. Try again in a moment.".into(),
                };
                self.toast(Toast::Info, &format!("Not sent yet: {title}"), &why);
            }
            return false;
        }
        let back = Arc::clone(&state.back);
        let envs = Arc::clone(&state.envs);
        let Some(raised) = state.sending.raise(key) else {
            return false;
        };
        let Some(flying) = state.fly(key, title) else {
            return false;
        };
        let (key, title) = id;
        std::thread::spawn(move || {
            // Let go of when the thread ends, however it ends, and after
            // what it found was handed over.
            let _raised = (raised, flying);
            let result = send(&dir, &title, &envs);
            if let Ok(mut b) = back.lock() {
                b.push(Back::Send {
                    key,
                    title,
                    by_hand,
                    result,
                });
            }
        });
        true
    }

    /// Hears what the threads found since the last look.
    fn cloud_heard(&mut self) {
        let back = self
            .tasks()
            .cloud
            .back
            .lock()
            .map(|mut b| std::mem::take(&mut *b))
            .unwrap_or_default();
        for b in back {
            match b {
                Back::Send {
                    key,
                    title,
                    by_hand,
                    result,
                } => {
                    // The thread wrote the log itself, whatever it found.
                    self.refresh_boards(true);
                    match result {
                        Ok(sent) => self.cloud_sent(&key, &title, sent),
                        Err(trouble) => self.cloud_not_sent(&key, &title, by_hand, trouble),
                    }
                }
                Back::Looked { key, dir, result } => match result {
                    Ok((heads, landed)) => {
                        for l in landed {
                            self.cloud_landed(&key, &dir, l);
                        }
                        self.cloud_quiet(&key, &heads);
                    }
                    Err(e) => eprintln!("horadric: cannot look for cloud branches: {e}"),
                },
                Back::Asked { key, title, result } => {
                    self.cloud_answered(&key, &title, result);
                }
                Back::Stopped { title, id, result } => match result {
                    Ok(()) => self.toast(
                        Toast::Done,
                        &format!("Taken back: {title}"),
                        "Its cloud task is off and fires no more.",
                    ),
                    Err(why) => self.toast(
                        Toast::Failed,
                        &format!("Taken back, but not stopped: {title}"),
                        &format!("{why} Stop it at {}", cloud::link(&id)),
                    ),
                },
                Back::Adopted { title, result } => {
                    self.refresh_boards(true);
                    let short = tasks::one_line(&title);
                    match result {
                        Ok(id) => self.toast(
                            Toast::Done,
                            &format!("Out in the cloud: {short}"),
                            &format!("Found as {id}. Its work comes back as a branch."),
                        ),
                        Err(why) => {
                            self.toast(Toast::Failed, &format!("Not settled: {short}"), &why)
                        }
                    }
                }
            }
        }
    }

    /// The cloud took a quest, and the thread that asked wrote its line in
    /// the log: what is kept in memory of earlier tries is let go of.
    fn cloud_sent(&mut self, key: &str, title: &str, sent: Sent) {
        let id = (key.to_string(), title.to_string());
        let state = &mut self.tasks_mut().cloud;
        state.reasons.remove(&id);
        state.fails.remove(&id);
        state.tried.remove(key);
        state.unready.remove(key);
        if !self.quiet() {
            self.toast(
                Toast::Done,
                &format!("Sent to the cloud: {title}"),
                &format!("Its work comes back on {}.", sent.branch),
            );
        }
    }

    /// A send came to nothing, or to a quest left as being sent: the
    /// human hears the real cause, once.
    fn cloud_not_sent(&mut self, key: &str, title: &str, by_hand: bool, trouble: Trouble) {
        self.tasks_mut()
            .cloud
            .tried
            .insert(key.to_string(), Instant::now());
        let id = (key.to_string(), title.to_string());
        if trouble.left_sending() || matches!(trouble, Trouble::Unwritten(_)) {
            // Not again by itself in this run. For a quest left as being
            // sent the log holds that too. For one that could not be
            // written down only this does: it is still open, and a log
            // that cannot be written would be tried every few seconds.
            self.tasks_mut().cloud.fails.insert(id.clone(), TRIES);
        }
        // Only an open quest has a reason on its row.
        let reason = match &trouble {
            Trouble::Unready(why) | Trouble::Unwritten(why) | Trouble::Failed(why) => {
                Some(why.clone())
            }
            Trouble::Wait
            | Trouble::Lost(_)
            | Trouble::Unmarked { .. }
            | Trouble::Orphan { .. } => None,
        };
        let reasons = &mut self.tasks_mut().cloud.reasons;
        let changed = match reason {
            Some(why) => reasons.insert(id.clone(), why.clone()) != Some(why),
            None => reasons.remove(&id).is_some(),
        };
        if changed {
            // The rows draw from the boards, which carry the reasons.
            self.refresh_boards(true);
        }
        let not_sent = format!("Not sent to the cloud: {title}");
        match trouble {
            Trouble::Wait => {}
            Trouble::Unready(why) => {
                let said = (title.to_string(), why);
                if self.tasks().cloud.unready.get(key) == Some(&said) {
                    return;
                }
                if by_hand || !self.quiet() {
                    self.toast(Toast::Waiting, &not_sent, &said.1);
                    self.tasks_mut().cloud.unready.insert(key.to_string(), said);
                }
            }
            Trouble::Unwritten(why) => self.toast(Toast::Failed, &not_sent, &why),
            Trouble::Failed(why) => {
                let fails = self.tasks_mut().cloud.fails.entry(id).or_insert(0);
                *fails += 1;
                let more = match SENDS_ALONE && *fails >= TRIES {
                    true => " It is not tried again by itself. A click on the quest sends it.",
                    false => "",
                };
                self.toast(Toast::Failed, &not_sent, &format!("{why}{more}"));
            }
            Trouble::Lost(why) => self.toast(
                Toast::Failed,
                &format!("May be in the cloud: {title}"),
                &format!(
                    "{why} The cloud may have taken it all the same, so it stays as being sent \
                     and is not sent again. Look at https://claude.ai/code/routines, then say \
                     which: horadric cloud adopt \"{title}\" <trig id>, or horadric cloud unsend \
                     \"{title}\". In {} minutes its row asks the same.",
                    cloud::STUCK / 60
                ),
            ),
            Trouble::Unmarked { id, why } => self.toast(
                Toast::Failed,
                &format!("Sent, but not written down: {title}"),
                &format!(
                    "The cloud made the run as {id}, but {why} The quest stays as being sent \
                     and is not sent again. Adopt the run with: horadric cloud adopt \"{title}\" \
                     {id}"
                ),
            ),
            Trouble::Orphan { id, off: Ok(()) } => self.toast(
                Toast::Failed,
                &format!("Sent, then stopped: {title}"),
                &format!(
                    "The cloud made the run as {id}, but the quest was taken back or removed \
                     meanwhile, so that cloud task was turned off and fires no more."
                ),
            ),
            Trouble::Orphan { id, off: Err(why) } => self.toast(
                Toast::Failed,
                &format!("Sent, and not stopped: {title}"),
                &format!(
                    "The cloud made the run as {id}, but the quest was taken back or removed \
                     meanwhile, and that cloud task could not be turned off: {why} Stop it at {}",
                    cloud::link(&id)
                ),
            ),
        }
    }

    /// Looks at the branches of every project with quests out, each on a
    /// thread, `cloud::LOOK_GAP` apart. With `ask`, a branch that came
    /// costs one question to the cloud, for its session: not while a
    /// usage limit holds the runner.
    fn cloud_look(&mut self, boards: &[(String, Board)], ask: bool) {
        self.cloud_stuck(boards);
        for (key, b) in boards {
            let state = &self.tasks().cloud;
            let out: Vec<(String, Sent, bool)> = b
                .tasks
                .iter()
                .filter_map(|t| Some((t.title.clone(), cloud::sent_of(t)?)))
                .map(|(title, sent)| {
                    let asked = state.ran.contains_key(&(key.clone(), sent.id.clone()));
                    let due = runs_due(ask, &sent, asked);
                    (title, sent, due)
                })
                .collect();
            let last = state.looked.get(key).map(Instant::elapsed);
            if !look_due(out.len(), state.looking.has(key), last) {
                continue;
            }
            let Some(dir) = self.project_dir(key) else {
                continue;
            };
            let back = Arc::clone(&state.back);
            let Some(raised) = state.looking.raise(key) else {
                continue;
            };
            let state = &mut self.tasks_mut().cloud;
            state.looked.insert(key.clone(), Instant::now());
            let key = key.clone();
            std::thread::spawn(move || {
                // Let go of when the thread ends, however it ends.
                let _raised = raised;
                let result = look(&dir, out);
                if let Ok(mut b) = back.lock() {
                    b.push(Back::Looked { key, dir, result });
                }
            });
        }
    }

    /// Reads the boards again when the quests that are stuck are not the
    /// ones last seen so. Nothing in the log changes when a quest becomes
    /// stuck, only the clock moves, and its row and its tile must say it.
    fn cloud_stuck(&mut self, boards: &[(String, Board)]) {
        let now = unix_now();
        let stuck: HashSet<(String, String)> = boards
            .iter()
            .flat_map(|(key, b)| {
                let stuck = b.tasks.iter().filter(move |t| cloud::stuck(t, now));
                stuck.map(move |t| (key.clone(), t.title.clone()))
            })
            .collect();
        if stuck == self.tasks().cloud.stuck {
            return;
        }
        self.tasks_mut().cloud.stuck = stuck;
        self.refresh_boards(true);
    }

    /// Whether a send of the quest is still on its way here, and says so
    /// when it is. Its create may yet land, however long ago the quest
    /// was written down: opened now, the quest would be sent a second
    /// time, and adopted now, the send would find it gone.
    fn cloud_in_flight(&mut self, key: &str, title: &str) -> bool {
        let flying = self.tasks().cloud.in_flight(key, title);
        if flying {
            self.toast(
                Toast::Info,
                &format!("Still being sent: {}", tasks::one_line(title)),
                "Its send has not ended yet. Say which once it has.",
            );
        }
        flying
    }

    /// The human says a stuck quest did reach the cloud: the cloud's list
    /// is asked once for this project's one off of its name from when it
    /// was sent, and the quest is out as that one when exactly one fits.
    fn cloud_was_sent(&mut self, key: &str, task: &Task) {
        let Some(dir) = self.project_dir(key) else {
            return;
        };
        // Not while its send may still be at work.
        if !cloud::stuck(task, unix_now()) {
            return;
        }
        if self.cloud_in_flight(key, &task.title) {
            return;
        }
        let Some(raised) = self.tasks().cloud.ask_once(key, &task.title) else {
            return;
        };
        self.toast(
            Toast::Info,
            &format!("Asking the cloud: {}", tasks::one_line(&task.title)),
            "Looking for its cloud task. This takes a moment.",
        );
        let back = Arc::clone(&self.tasks().cloud.back);
        let title = task.title.clone();
        std::thread::spawn(move || {
            // Let go of when the thread ends, however it ends, and after
            // what it found was handed over.
            let _raised = raised;
            let result = adopt(&dir, &title);
            if let Ok(mut b) = back.lock() {
                b.push(Back::Adopted { title, result });
            }
        });
    }

    /// The human says a stuck quest did not reach the cloud: it is open
    /// again, and a click sends it.
    fn cloud_was_not_sent(&mut self, key: &str, task: &Task) {
        if !cloud::stuck(task, unix_now()) {
            return;
        }
        if self.cloud_in_flight(key, &task.title) {
            return;
        }
        let title = &task.title;
        let mut written = false;
        self.change_list(key, |text| {
            let new = settled(text, title, &End::Unmade)?;
            written = true;
            Some(new)
        });
        // Read now: the change above says what it meant to write, not
        // that the file took it.
        let open = self
            .project_dir(key)
            .is_some_and(|dir| cloud::line_of(&file::read(&dir), title, cloud::wanted).is_some());
        let short = tasks::one_line(title);
        match written && open {
            true => self.toast(
                Toast::Done,
                &format!("Open again: {short}"),
                "A click on the quest sends it to the cloud.",
            ),
            false => self.toast(
                Toast::Failed,
                &format!("Not opened: {short}"),
                "The quest log could not be written, or the quest is no longer left as \
                 being sent.",
            ),
        }
    }

    /// A sent quest's branch is on GitHub and fetched: the quest waits on
    /// the human, and a click on the notification offers the merge.
    fn cloud_landed(&mut self, key: &str, dir: &Path, l: Landed) {
        let now = unix_now();
        let id = (key.to_string(), l.sent.id.clone());
        // What the cloud said of its runs is kept, so a write that fails
        // here is tried again at the next look without asking again.
        let run = match l.asked {
            true => {
                let state = &mut self.tasks_mut().cloud;
                state.ran.insert(id.clone(), l.run.clone());
                l.run
            }
            false => self.tasks().cloud.ran.get(&id).cloned().flatten(),
        };
        let mut written = false;
        self.change_list(key, |text| {
            let line = tasks::parse(text)
                .into_iter()
                .find(|t| t.title == l.title && cloud::sent_of(t).as_ref() == Some(&l.sent))?
                .line;
            let new = landed_text(text, line, &l.title, &l.sent, run.as_ref(), now)?;
            written = true;
            Some(new)
        });
        if !written {
            return;
        }
        // Read now: the change above says what it meant to write, not
        // that the file took it.
        if still_out(&file::read(dir), &l.title, &l.sent) {
            if self.tasks_mut().cloud.unlanded.insert(id) {
                self.toast(
                    Toast::Failed,
                    &format!("Back, but not written down: {}", tasks::one_line(&l.title)),
                    &format!(
                        "origin/{} is fetched, but the quest log could not be written. It is \
                         tried again every {} minutes, and this is not said again.",
                        l.sent.branch,
                        cloud::LOOK_GAP / 60
                    ),
                );
            }
            return;
        }
        self.tasks_mut().cloud.unlanded.remove(&id);
        // The fetch left it as a remote branch, which is what merges.
        let branch = format!("origin/{}", l.sent.branch);
        if !self.quiet() {
            let into = crate::worktree::checked_out(dir).unwrap_or_else(|| "main".into());
            self.toast_click(
                Toast::Waiting,
                &format!("Back from the cloud: {}", tasks::one_line(&l.title)),
                &format!("Click to merge {branch} into {into}."),
            );
        }
        self.tasks_mut().ship_for = None;
        self.tasks_mut().merge_for = Some(Merge {
            main: dir.to_path_buf(),
            branch,
            title: l.title,
        });
    }

    /// Tells the human, once, of each quest that has been out for
    /// `cloud::QUIET` and has no branch among `heads`. Nothing is sent
    /// again: the run may still be at it, or may have pushed elsewhere.
    fn cloud_quiet(&mut self, key: &str, heads: &[String]) {
        // Kept for when they listen, since it is said only once.
        if self.quiet() {
            return;
        }
        let now = unix_now();
        let silent: Vec<(String, Sent)> = self
            .boards()
            .borrow()
            .get(key)
            .map(|b| {
                b.tasks
                    .iter()
                    .filter_map(|t| Some((t, cloud::sent_of(t)?)))
                    // One left as being sent reads as stuck, and has no
                    // trigger whose runs could be shown.
                    .filter(|(_, sent)| sent.id != cloud::SENDING)
                    .filter(|(t, sent)| !cloud::landed(sent, heads) && quiet_due(t, sent, now))
                    .map(|(t, sent)| (t.title.clone(), sent))
                    .collect()
            })
            .unwrap_or_default();
        for (title, sent) in silent {
            self.toast(
                Toast::Waiting,
                &format!("No word from the cloud: {title}"),
                &format!(
                    "Sent {} hours ago, and {} is not on GitHub. Its runs: {}",
                    now.saturating_sub(sent.at) / 3600,
                    sent.branch,
                    cloud::link(&sent.id)
                ),
            );
            self.change_list(key, |text| {
                let line = tasks::parse(text)
                    .into_iter()
                    .find(|t| t.title == title && cloud::sent_of(t).as_ref() == Some(&sent))?
                    .line;
                let end = tasks::end_of(text, line);
                Some(tasks::insert_note(text, end, &silent_note(now)))
            });
        }
    }

    /// The human asked what the cloud says of a quest: its runs and the
    /// newest one's log, once per click and never by itself.
    fn cloud_ask(&mut self, key: &str, task: &Task) {
        let (Some(dir), Some(id)) = (self.project_dir(key), trigger_of(task)) else {
            return;
        };
        let Some(raised) = self.tasks().cloud.ask_once(key, &task.title) else {
            return;
        };
        self.toast(
            Toast::Info,
            &format!("Asking the cloud: {}", tasks::one_line(&task.title)),
            "This takes a moment.",
        );
        let back = Arc::clone(&self.tasks().cloud.back);
        let (key, title) = (key.to_string(), task.title.clone());
        std::thread::spawn(move || {
            // Let go of when the thread ends, however it ends, and after
            // what it found was handed over.
            let _raised = raised;
            let result = ask(&dir, &id);
            if let Ok(mut b) = back.lock() {
                b.push(Back::Asked { key, title, result });
            }
        });
    }

    /// The cloud answered: the human reads it, and the newest run's
    /// session is kept with the quest, for its page and a teleport.
    fn cloud_answered(
        &mut self,
        key: &str,
        title: &str,
        result: Result<Vec<(Run, Option<String>)>, String>,
    ) {
        let runs = match result {
            Ok(runs) => runs,
            Err(why) => {
                let what = format!("The cloud did not answer: {}", tasks::one_line(title));
                return self.toast(Toast::Failed, &what, &why);
            }
        };
        if let Some((run, _)) = runs.first() {
            let note = session_note(run);
            self.change_list(key, |text| {
                let t = tasks::parse(text)
                    .into_iter()
                    .find(|t| t.title == title && cloud::marked(t))?;
                if t.notes.contains(&note) {
                    return None;
                }
                Some(tasks::insert_note(text, tasks::end_of(text, t.line), &note))
            });
        }
        self.ask(Menu::Said(tasks::one_line(title), said(&runs)));
    }

    /// Takes a quest that is out back: open again and this machine's in
    /// the log at once, and its trigger stopped, which costs a turn.
    fn cloud_take_back(&mut self, key: &str, task: &Task) {
        let (Some(dir), Some(sent)) = (self.project_dir(key), cloud::sent_of(task)) else {
            return;
        };
        // One left as being sent has no trigger to stop, and the cloud
        // may have it: the human says which first.
        if sent.id == cloud::SENDING {
            return;
        }
        let mut written = false;
        self.change_list(key, |text| {
            let new = cloud::take_back(text, task.line, &task.title)?;
            written = true;
            Some(new)
        });
        if !written {
            return;
        }
        let back = Arc::clone(&self.tasks().cloud.back);
        let title = task.title.clone();
        std::thread::spawn(move || {
            let result = stop(&dir, &sent.id);
            if let Ok(mut b) = back.lock() {
                b.push(Back::Stopped {
                    title,
                    id: sent.id,
                    result,
                });
            }
        });
    }

    /// Asks whether to merge the branch of a quest back from the cloud,
    /// as a click on its notification does.
    fn cloud_review(&mut self, key: &str, task: &Task) {
        let (Some(main), Some(branch)) = (self.project_dir(key), board::landed_branch(task)) else {
            return;
        };
        self.ask(Menu::Merge(Merge {
            main,
            // The fetch left it as a remote branch, which is what merges.
            branch: format!("origin/{branch}"),
            title: task.title.clone(),
        }));
    }

    /// Carries a quest's cloud session on in a terminal here.
    fn cloud_teleport(&mut self, key: &str, task: &Task) {
        let (Some(dir), Some((id, _))) = (self.project_dir(key), session_of(task)) else {
            return;
        };
        let spec = SessionSpec {
            name: Some(tasks::one_line(&task.title)),
            args: vec!["--teleport".into(), id],
            show: true,
            ..SessionSpec::new(dir, false)
        };
        if let Err(e) = self.start_session(spec) {
            self.toast(Toast::Failed, "Not teleported", &e);
        }
    }

    /// A branch was merged by hand: the quest whose work came back on it
    /// is done, as a quest worked here is before its branch is offered.
    fn cloud_merged(&mut self, main: &Path, branch: &str, title: &str) {
        let key = crate::project::folder_key(&main.to_string_lossy());
        let branch = branch.strip_prefix("origin/").unwrap_or(branch);
        self.change_list(&key, |text| merged_text(text, title, branch));
    }
}

/// The log with the quest `title`, back from the cloud on `branch`, marked
/// done now that the branch is merged. None for any other quest: a quest
/// worked here was done before its merge.
pub(crate) fn merged_text(text: &str, title: &str, branch: &str) -> Option<String> {
    let line = tasks::parse(text)
        .into_iter()
        .find(|t| t.title == title && board::landed_branch(t).as_deref() == Some(branch))?
        .line;
    tasks::set_mark(text, line, title, Mark::Done)
}

impl<T: Runner> Cloud for T {}

#[cfg(test)]
mod tests {
    use super::*;

    const LOG: &str = "- [ ] Tidy the footer\n\
        - [ ] Fix the login redirect\n\
        \x20 Runs: cloud\n\
        - [ ] Write the release notes\n\
        \x20 Runs: cloud\n\
        \x20 After: Fix the login redirect\n";

    fn live(_: &str) -> Holder {
        Holder::Live
    }

    fn sent() -> Sent {
        Sent {
            id: "trig_01EXAMPLE".into(),
            at: tasks::parse_utc("2026-12-09T19:17Z").unwrap(),
            branch: "claude/fix-the-login-redirect".into(),
        }
    }

    fn out_log() -> String {
        cloud::send_line(LOG, 1, "Fix the login redirect", &sent()).unwrap()
    }

    const TITLE: &str = "Fix the login redirect";
    const BRANCH: &str = "claude/fix-the-login-redirect";

    /// The log with the quest written down as being sent, as a send
    /// leaves it before the cloud is asked.
    fn sending_log() -> String {
        claimed_text(LOG, TITLE, BRANCH, sent().at).unwrap().0
    }

    #[test]
    fn nothing_is_sent_by_itself_while_sending_alone_is_off() {
        let list = tasks::parse(LOG);
        for mode in [Mode::Manual, Mode::Review, Mode::Auto, Mode::Warriv] {
            assert!(!sends(mode));
            assert_eq!(to_send(&list, mode, live), None);
        }
        // The quest is passed by all the same: no session here starts on
        // it, in the modes that start sessions.
        let view = local(&list);
        let met = |t: &Task| t.wait.as_ref().and_then(|w| w.met(0)).unwrap_or(true);
        assert_eq!(tasks::next(&view, Mode::Auto, 4, live, met), Next::Start(0));
        let done = LOG.replace("- [ ] Tidy", "- [x] Tidy");
        let view = local(&tasks::parse(&done));
        assert_eq!(tasks::next(&view, Mode::Auto, 4, live, met), Next::Wait);
        assert_eq!(tasks::next(&view, Mode::Review, 4, live, met), Next::Wait);
    }

    #[test]
    fn were_it_allowed_only_review_and_auto_would_send() {
        let list = tasks::parse(LOG);
        assert_eq!(next_in(&list, Mode::Auto, live), Some(1));
        assert_eq!(next_in(&list, Mode::Review, live), Some(1));
        assert_eq!(next_in(&list, Mode::Manual, live), None);
        assert_eq!(next_in(&list, Mode::Warriv, live), None);
    }

    #[test]
    fn the_first_ready_quest_of_the_clouds_is_sent_whatever_is_in_hand() {
        // A session at work here takes no place the cloud needs.
        let working = tasks::take(LOG, 0, "Tidy the footer", "tidy-1").unwrap();
        assert_eq!(
            next_in(&tasks::parse(&working), Mode::Review, live),
            Some(1)
        );
        // One that is out is never the next, and what waits for it waits.
        let out = tasks::parse(&out_log());
        assert_eq!(next_in(&out, Mode::Auto, live), None);
        // No open quest of the cloud's, nothing to send.
        let plain = tasks::parse("- [ ] Tidy the footer\n");
        assert_eq!(next_in(&plain, Mode::Auto, live), None);
    }

    #[test]
    fn what_holds_a_start_holds_a_send() {
        // A question to the human holds neither: the runner passes it.
        let asked = format!("- [!] Pick a colour @pick-1: which one\n{LOG}");
        assert_eq!(next_in(&tasks::parse(&asked), Mode::Auto, live), Some(2));
        let working = tasks::take(LOG, 0, "Tidy the footer", "tidy-1").unwrap();
        let list = tasks::parse(&working);
        assert_eq!(next_in(&list, Mode::Auto, |_| Holder::Paused), None);
        assert_eq!(next_in(&list, Mode::Auto, |_| Holder::Gone), None);
    }

    #[test]
    fn a_quest_is_written_down_as_sending_before_the_cloud_is_asked() {
        let now = sent().at;
        let (text, task) = claimed_text(LOG, TITLE, BRANCH, now).unwrap();
        // The quest as it stood, for what the cloud is told.
        assert_eq!((task.line, task.mark), (1, Mark::Open));
        let list = tasks::parse(&text);
        assert!(cloud::sending(&list[1]) && !cloud::wanted(&list[1]));
        assert_eq!(cloud::out(&list), 1);
        assert_eq!(cloud::line_of(&text, TITLE, cloud::sending), Some(1));
        assert_eq!(cloud::line_of(&text, TITLE, cloud::wanted), None);
        // It holds its branch, so no other quest is sent for it.
        assert_eq!(
            claimed_text(&text, "Write the release notes", BRANCH, now).unwrap_err(),
            Refused::Branch
        );
    }

    #[test]
    fn a_quest_being_sent_is_never_chosen_again() {
        let text = sending_log();
        let list = tasks::parse(&text);
        // Not by a second send, a second later or a day later.
        for now in [sent().at + 1, sent().at + 86_400] {
            assert_eq!(
                claimed_text(&text, TITLE, BRANCH, now).unwrap_err(),
                Refused::Gone
            );
        }
        // Not by the runner, were it allowed to send, nor does what waits
        // for it go in its place.
        assert_eq!(next_in(&list, Mode::Auto, live), None);
        assert_eq!(next_in(&list, Mode::Review, live), None);
        // Not by a session here.
        assert!(runs_there(&list[1]) && is_out(&list[1]));
        // And neither is one that is out, or one already back.
        assert_eq!(
            claimed_text(&out_log(), TITLE, BRANCH, sent().at).unwrap_err(),
            Refused::Gone
        );
        assert_eq!(
            claimed_text(&landed_log(), TITLE, BRANCH, sent().at).unwrap_err(),
            Refused::Gone
        );
    }

    #[test]
    fn of_two_quests_of_one_name_the_marked_one_is_sent() {
        let twins = format!("- [ ] {TITLE}\n{LOG}");
        let (text, task) = claimed_text(&twins, TITLE, BRANCH, sent().at).unwrap();
        assert_eq!(task.line, 2);
        let list = tasks::parse(&text);
        // The one for a session here is left open and untouched.
        assert_eq!((list[0].mark, list[0].notes.len()), (Mark::Open, 0));
        assert!(cloud::sending(&list[2]));
        // And the answer is written on the one being sent, not the first.
        let made = settled(&text, TITLE, &End::Made(&sent())).unwrap();
        let list = tasks::parse(&made);
        assert_eq!(list[0].mark, Mark::Open);
        assert_eq!(cloud::sent_of(&list[2]), Some(sent()));
        let open = settled(&text, TITLE, &End::Unmade).unwrap();
        assert_eq!(open, twins);
    }

    #[test]
    fn no_more_are_written_down_than_may_be_out() {
        let log: String = ["One", "Two", "Three"]
            .iter()
            .map(|t| format!("- [ ] {t}\n  Runs: cloud\n"))
            .collect();
        let now = sent().at;
        let (one, _) = claimed_text(&log, "One", "claude/one", now).unwrap();
        let (two, _) = claimed_text(&one, "Two", "claude/two", now).unwrap();
        assert_eq!(cloud::MOST, 2);
        // Those being sent count as out, whatever became of their creates.
        assert_eq!(
            claimed_text(&two, "Three", "claude/three", now).unwrap_err(),
            Refused::Full
        );
        assert_eq!(
            claimed_text(&log, "Four", "claude/four", now).unwrap_err(),
            Refused::Gone
        );
    }

    #[test]
    fn each_outcome_of_a_create_leaves_the_log_as_it_must() {
        let text = sending_log();
        let quest = |text: &str| tasks::parse(text).remove(1);
        // Made: out as that trigger, its note in place of the sending one.
        let made = settled(&text, TITLE, &End::Made(&sent())).unwrap();
        assert_eq!(cloud::sent_of(&quest(&made)), Some(sent()));
        assert!(!cloud::sending(&quest(&made)) && !made.contains(cloud::SENDING));
        // Certainly not made: open and wanted as before, nothing left over.
        let open = settled(&text, TITLE, &End::Unmade).unwrap();
        assert_eq!(open, LOG);
        assert!(cloud::wanted(&quest(&open)));
        // Nobody knows: no change, so it stays as being sent.
        assert_eq!(settled(&text, TITLE, &End::Lost), None);
        assert!(cloud::sending(&quest(&text)));
        // A quest that is out or back is touched by none of them, and an
        // open one only by a trigger that was made for it after all.
        for log in [out_log(), landed_log()] {
            assert_eq!(settled(&log, TITLE, &End::Made(&sent())), None);
            assert_eq!(settled(&log, TITLE, &End::Unmade), None);
            assert_eq!(settled(&log, TITLE, &End::Lost), None);
        }
        assert_eq!(settled(LOG, TITLE, &End::Unmade), None);
        assert_eq!(settled(LOG, TITLE, &End::Lost), None);
        // Only a lost answer or an unmarked run leaves a quest as sending.
        assert!(Trouble::Lost(String::new()).left_sending());
        let unmarked = Trouble::Unmarked {
            id: "trig_1".into(),
            why: String::new(),
        };
        assert!(unmarked.left_sending());
        assert!(!Trouble::Failed(String::new()).left_sending());
        assert!(!Trouble::Unwritten(String::new()).left_sending());
        assert!(!Trouble::Unready(String::new()).left_sending());
        assert!(!Trouble::Wait.left_sending());
    }

    const HERE: &str = "https://github.com/acme/widgets";

    /// A one off named for `title` in the repository `repo`, made a
    /// minute after the quest was written down as being sent.
    fn trigger(id: &str, title: &str, repo: &str) -> Trigger {
        Trigger {
            id: id.into(),
            name: format!("{NAME}{title}"),
            when: Some(When::Once(sent().at + 360)),
            enabled: true,
            ended: None,
            last_fired: None,
            next_run: None,
            created: Some(sent().at + 60),
            repo: Some(repo.into()),
            model: None,
            prompt: None,
            environment: None,
        }
    }

    fn whole(triggers: Vec<Trigger>) -> Listed {
        Listed {
            triggers,
            whole: true,
        }
    }

    #[test]
    fn a_stuck_quest_is_adopted_only_by_its_own_projects_one_off() {
        let at = sent().at;
        let other = trigger("trig_9", "Tidy the footer", HERE);
        let mine = trigger("trig_01EXAMPLE", TITLE, HERE);
        // The human's own trigger of the bare title is not Horadric's.
        let bare = Trigger {
            name: TITLE.into(),
            ..trigger("trig_8", TITLE, HERE)
        };
        let all = whole(vec![other.clone(), mine.clone(), bare.clone()]);
        assert_eq!(
            adoptable(&all, TITLE, HERE, at).as_deref(),
            Ok("trig_01EXAMPLE")
        );
        let none = adoptable(&whole(vec![other.clone(), bare]), TITLE, HERE, at).unwrap_err();
        assert!(none.starts_with("No cloud task of this project"));
        assert!(none.contains("It was not sent") && none.contains("horadric cloud adopt"));
        let twice = whole(vec![mine.clone(), trigger("trig_02EXAMPLE", TITLE, HERE)]);
        let several = adoptable(&twice, TITLE, HERE, at).unwrap_err();
        assert!(several.starts_with("2 cloud tasks"));
        assert!(several.contains("trig_01EXAMPLE, trig_02EXAMPLE"));
        assert!(several.contains("horadric cloud adopt"));
        let odd = whole(vec![trigger("trig 1}", TITLE, HERE)]);
        assert!(adoptable(&odd, TITLE, HERE, at).is_err());
    }

    #[test]
    fn a_quest_never_adopts_the_trigger_of_another_project() {
        let at = sent().at;
        // Project gears has an armed schedule and a one off, both named
        // as this project's stuck quest, whose own create never happened.
        let gears = "https://github.com/acme/gears";
        let schedule = Trigger {
            when: Some(When::Cron("0 7 * * *".into())),
            ..trigger("trig_0GEXAMPLE", TITLE, gears)
        };
        let theirs = trigger("trig_0HEXAMPLE", TITLE, gears);
        let all = whole(vec![schedule.clone(), theirs.clone()]);
        let none = adoptable(&all, TITLE, HERE, at).unwrap_err();
        assert!(none.starts_with("No cloud task of this project"));
        assert!(none.contains("trig_0GEXAMPLE has the name, but it clones"));
        assert!(none.contains("it is a schedule"));
        // So nothing of theirs is written down here, to be taken back and
        // turned off later. A schedule of this project is no quest either.
        let own_schedule = Trigger {
            repo: Some(HERE.into()),
            ..schedule
        };
        assert!(adoptable(&whole(vec![own_schedule]), TITLE, HERE, at).is_err());
        // Nor this project's one off of the same title from an earlier
        // send: an hour before the quest was written down.
        let old = Trigger {
            when: Some(When::Once(at - 3300)),
            created: Some(at - 3600),
            ..trigger("trig_0OEXAMPLE", TITLE, HERE)
        };
        let stale = adoptable(&whole(vec![old.clone()]), TITLE, HERE, at).unwrap_err();
        assert!(stale.contains("neither made nor set to run"));
        // With its own among them, that one alone is taken.
        let mine = trigger("trig_01EXAMPLE", TITLE, "git@github.com:acme/widgets.git");
        let mixed = whole(vec![theirs, old, mine]);
        assert_eq!(
            adoptable(&mixed, TITLE, HERE, at).as_deref(),
            Ok("trig_01EXAMPLE")
        );
    }

    #[test]
    fn a_list_that_is_not_whole_never_says_the_quest_was_not_sent() {
        let at = sent().at;
        let part = |triggers: Vec<Trigger>| Listed {
            triggers,
            whole: false,
        };
        let other = trigger("trig_9", "Tidy the footer", HERE);
        let unsure = adoptable(&part(vec![other]), TITLE, HERE, at).unwrap_err();
        assert!(unsure.contains("too long to be sure"));
        assert!(unsure.contains(ROUTINES));
        assert!(!unsure.contains("It was not sent") && !unsure.contains("unsend"));
        assert!(!unsure.starts_with("No cloud task"));
        // What is on the page that was read is still found.
        let mine = trigger("trig_01EXAMPLE", TITLE, HERE);
        assert_eq!(
            adoptable(&part(vec![mine]), TITLE, HERE, at).as_deref(),
            Ok("trig_01EXAMPLE")
        );
    }

    #[test]
    fn a_trigger_made_for_a_quest_opened_again_is_written_on_it() {
        let quest = |text: &str| tasks::parse(text).remove(1);
        // Opened again while its create was on its way: "It was not
        // sent", `horadric cloud unsend`, or a stale copy of the log.
        let opened = settled(&sending_log(), TITLE, &End::Unmade).unwrap();
        assert!(cloud::wanted(&quest(&opened)));
        let made = settled(&opened, TITLE, &End::Made(&sent())).unwrap();
        assert_eq!(made, out_log());
        // Out as that trigger, so no click sends it a second time.
        assert!(!cloud::wanted(&quest(&made)));
        assert_eq!(
            claimed_text(&made, TITLE, BRANCH, sent().at + 60).unwrap_err(),
            Refused::Gone
        );
        // Taken back, out already or back, there is no quest to write it
        // on: no change, and the send turns the trigger off.
        let back = cloud::take_back(&sending_log(), 1, TITLE).unwrap();
        for log in [back, out_log(), landed_log()] {
            assert_eq!(settled(&log, TITLE, &End::Made(&sent())), None);
        }
        // Nothing but a made trigger ever touches an open quest.
        assert_eq!(settled(&opened, TITLE, &End::Unmade), None);
        assert_eq!(settled(&opened, TITLE, &End::Lost), None);
        let orphan = Trouble::Orphan {
            id: "trig_1".into(),
            off: Ok(()),
        };
        assert!(!orphan.left_sending());
    }

    #[test]
    fn a_quest_with_a_send_on_its_way_is_known_until_the_thread_ends() {
        let state = State::default();
        assert!(!state.in_flight("a", TITLE));
        let flying = state.fly("a", TITLE).unwrap();
        assert!(state.in_flight("a", TITLE));
        // Another quest, or the same title in another project, is not.
        assert!(!state.in_flight("a", "Tidy the footer"));
        assert!(!state.in_flight("b", TITLE));
        assert!(state.fly("a", TITLE).is_none());
        let dies = std::thread::spawn(move || {
            let _flying = flying;
            panic!("as a thread might");
        });
        assert!(dies.join().is_err());
        assert!(!state.in_flight("a", TITLE));
    }

    #[test]
    fn the_runs_of_a_quest_are_asked_for_once_in_a_run_of_the_app() {
        assert!(runs_due(true, &sent(), false));
        // Asked before: a landed quest that cannot be written down comes
        // by at every look, and costs no turn again.
        assert!(!runs_due(true, &sent(), true));
        // Not while a usage limit holds the runner, and never for a quest
        // that has no trigger written down.
        assert!(!runs_due(false, &sent(), false));
        let sending = Sent {
            id: cloud::SENDING.into(),
            ..sent()
        };
        assert!(!runs_due(true, &sending, false));
        // The write that hands a quest over is believed by the file only.
        assert!(still_out(&out_log(), TITLE, &sent()));
        assert!(!still_out(&landed_log(), TITLE, &sent()));
        assert!(!still_out(LOG, TITLE, &sent()));
        let other = Sent {
            id: "trig_02EXAMPLE".into(),
            ..sent()
        };
        assert!(!still_out(&out_log(), TITLE, &other));
    }

    #[test]
    fn a_quest_left_as_being_sent_is_out_as_the_trigger_adopted() {
        // Adopted, it is out as that trigger since it was written down.
        let text = sending_log();
        let out = adopted_text(&text, TITLE, "trig_01EXAMPLE").unwrap();
        assert_eq!(cloud::sent_of(&tasks::parse(&out)[1]), Some(sent()));
        assert_eq!(out, out_log());
        // Only a quest left as being sent is.
        assert_eq!(adopted_text(LOG, TITLE, "trig_01EXAMPLE"), None);
        assert_eq!(adopted_text(&out, TITLE, "trig_02EXAMPLE"), None);
    }

    #[test]
    fn a_thread_lets_go_of_its_project_however_it_ends() {
        let flags = Flags::default();
        let raised = flags.raise("a").unwrap();
        assert!(flags.has("a") && flags.any() && !flags.has("b"));
        assert!(flags.raise("a").is_none());
        let dies = std::thread::spawn(move || {
            let _raised = raised;
            panic!("as a thread might");
        });
        assert!(dies.join().is_err());
        assert!(!flags.has("a") && !flags.any());
        // An early return lets go as well.
        let early = |flags: &Flags| {
            let _raised = flags.raise("a")?;
            None::<()>
        };
        assert_eq!(early(&flags), None);
        assert!(!flags.any());
    }

    #[test]
    fn a_question_to_the_cloud_is_let_go_of_however_its_thread_ends() {
        let state = State::default();
        let raised = state.ask_once("a", TITLE).unwrap();
        // A second click on the quest asks nothing, one on another does.
        assert!(state.ask_once("a", TITLE).is_none());
        assert!(state.ask_once("a", "Tidy the footer").is_some());
        assert!(state.ask_once("b", TITLE).is_some());
        let dies = std::thread::spawn(move || {
            let _raised = raised;
            panic!("as a thread might");
        });
        assert!(dies.join().is_err());
        assert!(!state.asking.any());
        // An early return lets go as well, and it can be asked again.
        let early = |state: &State| {
            let _raised = state.ask_once("a", TITLE)?;
            None::<()>
        };
        assert_eq!(early(&state), None);
        assert!(state.ask_once("a", TITLE).is_some());
    }

    #[test]
    fn no_session_here_starts_on_a_quest_of_the_clouds() {
        let next = |text: &str, mode| {
            let list = local(&tasks::parse(text));
            // As the runner asks: what waits outside is never over.
            let met = |t: &Task| t.wait.as_ref().and_then(|w| w.met(0)).unwrap_or(true);
            tasks::next(&list, mode, 4, live, met)
        };
        // The one for here starts, in every mode that runs.
        for mode in [Mode::Review, Mode::Auto, Mode::Warriv] {
            assert_eq!(next(LOG, mode), Next::Start(0));
        }
        // With it in hand the cloud's are passed by, open or out, and the
        // list is not finished while they are.
        let working = tasks::take(LOG, 0, "Tidy the footer", "tidy-1").unwrap();
        assert_eq!(next(&working, Mode::Auto), Next::Wait);
        let done = working.replace("[/]", "[x]");
        assert_eq!(next(&done, Mode::Auto), Next::Wait);
        assert_eq!(next(&done, Mode::Warriv), Next::Wait);
        let out = out_log().replace("- [ ] Tidy", "- [x] Tidy");
        assert_eq!(next(&out, Mode::Auto), Next::Wait);
        // A quest behind one of the cloud's is not held up by it.
        let behind = format!("{LOG}- [ ] Bump the version\n").replace("- [ ] Tidy", "- [x] Tidy");
        assert_eq!(next(&behind, Mode::Auto), Next::Start(3));
        // The view is the list line for line.
        let list = tasks::parse(LOG);
        let view = local(&list);
        assert_eq!(view.len(), list.len());
        assert!(view.iter().zip(&list).all(|(v, t)| v.line == t.line));
        assert!(runs_there(&list[1]) && !runs_there(&list[0]));
    }

    #[test]
    fn a_sent_quest_is_no_orphan_and_never_resumes() {
        let list = tasks::parse(&out_log());
        let quest = &list[1];
        assert_eq!(quest.holder, None);
        // Orphans are started items only, and only a met wait resumes.
        assert_eq!(quest.mark, Mark::Blocked);
        assert_eq!(
            quest.wait.as_ref().and_then(|w| w.met(u64::MAX)),
            Some(false)
        );
        assert!(runs_there(quest));
    }

    #[test]
    fn the_fuses_hold_the_runner_and_a_click_passes_two() {
        let free = Gate {
            sending: false,
            out: cloud::MOST - 1,
            tried: None,
            fails: 0,
        };
        assert_eq!(may_send(&free, false), Ok(()));
        let with = |change: fn(&mut Gate), by_hand| {
            let mut g = free;
            change(&mut g);
            may_send(&g, by_hand)
        };
        assert_eq!(with(|g| g.sending = true, false), Err(Hold::Busy));
        assert_eq!(with(|g| g.sending = true, true), Err(Hold::Busy));
        assert_eq!(with(|g| g.out = cloud::MOST, false), Err(Hold::Full));
        assert_eq!(with(|g| g.out = cloud::MOST, true), Err(Hold::Full));
        let early = |g: &mut Gate| g.tried = Some(LOOK_GAP - Duration::from_secs(1));
        assert_eq!(with(early, false), Err(Hold::Early));
        assert_eq!(with(early, true), Ok(()));
        assert_eq!(with(|g| g.tried = Some(LOOK_GAP), false), Ok(()));
        assert_eq!(with(|g| g.fails = TRIES, false), Err(Hold::GaveUp));
        assert_eq!(with(|g| g.fails = TRIES, true), Ok(()));
        assert_eq!(with(|g| g.fails = TRIES - 1, false), Ok(()));
    }

    #[test]
    fn branches_are_looked_at_only_while_quests_are_out() {
        assert!(look_due(1, false, None));
        assert!(!look_due(0, false, None));
        assert!(!look_due(2, true, None));
        assert!(!look_due(1, false, Some(LOOK_GAP - Duration::from_secs(1))));
        assert!(look_due(1, false, Some(LOOK_GAP)));
    }

    #[test]
    fn a_silent_quest_is_told_of_once() {
        let text = out_log();
        let at = sent().at;
        let quest = |text: &str| tasks::parse(text).remove(1);
        assert!(!quiet_due(&quest(&text), &sent(), at + cloud::QUIET - 1));
        assert!(quiet_due(&quest(&text), &sent(), at + cloud::QUIET));
        let now = at + cloud::QUIET + 60;
        let told = tasks::insert_note(&text, tasks::end_of(&text, 1), &silent_note(now));
        let q = quest(&told);
        assert!(!quiet_due(&q, &sent(), now + 86_400));
        // The note is no part of what was sent, and the quest is still out.
        assert_eq!(cloud::sent_of(&q), Some(sent()));
        assert!(!cloud::prompt(&q, "claude/x").contains("silent"));
        // Sent anew later, an old telling does not count.
        let later = Sent {
            at: now + 3600,
            ..sent()
        };
        assert!(quiet_due(&q, &later, later.at + cloud::QUIET));
    }

    fn landed_log() -> String {
        let run = Run {
            id: "cse_01EXAMPLE".into(),
            status: None,
            worker: Some("idle".into()),
            at: Some(sent().at + 120),
            title: None,
            url: Some("https://claude.ai/code/session_01EXAMPLE".into()),
        };
        let title = "Fix the login redirect";
        landed_text(&out_log(), 1, title, &sent(), Some(&run), sent().at + 3600).unwrap()
    }

    #[test]
    fn the_menu_offers_what_the_quests_state_allows() {
        let none = None;
        let bare = Some(("cse_1".to_string(), None));
        let full = Some((
            "cse_1".to_string(),
            Some("https://example.com/s".to_string()),
        ));
        let out = CloudRow::Out(0);
        assert_eq!(picks(out, none.as_ref()), [Pick::Ask, Pick::TakeBack]);
        assert_eq!(
            picks(out, bare.as_ref()),
            [Pick::Ask, Pick::Teleport, Pick::TakeBack]
        );
        assert_eq!(
            picks(CloudRow::Silent(0), full.as_ref()),
            [Pick::Browser, Pick::Ask, Pick::Teleport, Pick::TakeBack]
        );
        // Stuck, there is no trigger to ask or stop: only the question.
        assert_eq!(
            picks(CloudRow::Stuck(0), full.as_ref()),
            [Pick::WasSent, Pick::WasNotSent]
        );
        assert!(picks(CloudRow::Sending(0), full.as_ref()).is_empty());
        assert_eq!(trigger_of(&tasks::parse(&sending_log())[1]), None);
        assert_eq!(
            picks(CloudRow::Landed, none.as_ref()),
            [Pick::Merge, Pick::Ask]
        );
        assert_eq!(
            picks(CloudRow::Landed, full.as_ref()),
            [Pick::Merge, Pick::Browser, Pick::Ask, Pick::Teleport]
        );
        assert!(picks(CloudRow::Waiting, full.as_ref()).is_empty());
        assert!(picks(CloudRow::Unready, full.as_ref()).is_empty());
    }

    #[test]
    fn a_merged_cloud_quest_is_done_and_no_other_is() {
        let back = landed_log();
        let title = "Fix the login redirect";
        let branch = "claude/fix-the-login-redirect";
        let done = merged_text(&back, title, branch).unwrap();
        assert!(done.contains("- [x] Fix the login redirect\n"));
        let quest = tasks::parse(&done).remove(1);
        assert_eq!(board::cloud_row(&quest, false, 0), None);
        // Its notes stay, so its runs can still be asked for.
        assert_eq!(trigger_of(&quest).as_deref(), Some("trig_01EXAMPLE"));
        // Not another branch, not twice, not one still out, not a local one.
        assert_eq!(merged_text(&back, title, "claude/other"), None);
        assert_eq!(merged_text(&done, title, branch), None);
        assert_eq!(merged_text(&out_log(), title, branch), None);
        assert_eq!(merged_text(LOG, "Tidy the footer", "tidy-the-footer"), None);
    }

    #[test]
    fn the_trigger_is_read_from_a_quest_out_or_back() {
        assert_eq!(
            trigger_of(&tasks::parse(&out_log())[1]).as_deref(),
            Some("trig_01EXAMPLE")
        );
        assert_eq!(
            trigger_of(&tasks::parse(&landed_log())[1]).as_deref(),
            Some("trig_01EXAMPLE")
        );
        assert_eq!(trigger_of(&tasks::parse(LOG)[1]), None);
    }

    #[test]
    fn the_answer_lists_the_runs_then_the_end_of_the_log() {
        assert_eq!(said(&[]), "It has not run yet.");
        let run = Run {
            id: "cse_1".into(),
            status: Some("active".into()),
            worker: Some("idle".into()),
            at: tasks::parse_utc("2026-12-09T19:20Z"),
            title: None,
            url: None,
        };
        let log: String = (1..=30).map(|n| format!("line {n}\n\n")).collect();
        let text = said(&[(run.clone(), Some(log)), (run, None)]);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "idle, started 2026-12-09T19:20Z");
        assert_eq!(lines[1], lines[0]);
        assert_eq!(lines[2], "");
        assert_eq!(lines[3], "line 11");
        assert_eq!(lines.len(), 3 + LOG_LINES);
        assert_eq!(lines.last(), Some(&"line 30"));
    }

    #[test]
    fn a_landed_quest_needs_the_human_and_names_its_branch() {
        let now = sent().at + 3600;
        let run = Run {
            id: "cse_01EXAMPLE".into(),
            status: Some("active".into()),
            worker: Some("idle".into()),
            at: None,
            title: None,
            url: Some("https://claude.ai/code/session_01EXAMPLE".into()),
        };
        let title = "Fix the login redirect";
        let back = landed_text(&out_log(), 1, title, &sent(), Some(&run), now).unwrap();
        assert!(back.contains(
            "- [!] Fix the login redirect {you: Review claude/fix-the-login-redirect} \
             {since: 2026-12-09T20:17Z}\n"
        ));
        let list = tasks::parse(&back);
        let quest = &list[1];
        assert_eq!(quest.waits(), Some(tasks::Waits::Human));
        assert_eq!(quest.holder, None);
        assert_eq!(
            quest.ask.as_deref(),
            Some("Review claude/fix-the-login-redirect")
        );
        assert_eq!(cloud::out(&list), 0);
        assert_eq!(
            session_of(quest),
            Some((
                "cse_01EXAMPLE".to_string(),
                Some("https://claude.ai/code/session_01EXAMPLE".to_string())
            ))
        );
        // Still the cloud's, so no click starts a session on it, and its
        // branch stays claimed.
        assert!(runs_there(quest));
        assert_eq!(cloud::claimed(&list), ["claude/fix-the-login-redirect"]);
        assert_eq!(next_in(&list, Mode::Auto, live), None);
        // Not twice, not a quest that is not out, and no run, no note.
        assert_eq!(landed_text(&back, 1, title, &sent(), None, now), None);
        assert_eq!(landed_text(LOG, 1, title, &sent(), None, now), None);
        let bare = landed_text(&out_log(), 1, title, &sent(), None, now).unwrap();
        assert_eq!(session_of(&tasks::parse(&bare)[1]), None);
    }
}
