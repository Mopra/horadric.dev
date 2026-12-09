//! The runner's cloud branch: a quest with the notes line `Runs: cloud`
//! is sent to Claude's cloud instead of getting a session here, and its
//! work is looked for on GitHub as a branch, `claude/<slug>`.
//!
//! Sending costs a model turn and makes something that cannot be deleted
//! from here, so every rule below is a fuse, as the runner's own are:
//! - only review and auto mode send by themselves, manual sends on the
//!   human's click, and Warriv's mode sends nothing yet;
//! - one send at a time, of any project, and never within the runner's
//!   start gap of another start in the project;
//! - at most `cloud::MOST` quests of a project are out at once;
//! - a quest that was not ready is tried again no sooner than
//!   `cloud::LOOK_GAP`, and one whose send failed at most [`TRIES`] times
//!   in a run;
//! - a quest that is out is never sent again, however long it is silent.
//!
//! What asks git, the network or the cloud runs on a thread, and what it
//! found is heard on the runner's next look, a second later at most.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use horadric_core::cloud::{self, Run, Sent, Spec, Unready, When};
use horadric_core::tasks::{self, Holder, Mark, Mode, Next, Task, Wait};
use horadric_hooks::cloud::{self as helper, Cli};
use horadric_hooks::tasks as file;
use horadric_pty::headless;

use super::runner::{Menu, Merge, Runner};
use super::{unix_now, SessionSpec, Toast};
use crate::board::{self, Board, CloudRow};

/// What every trigger of Horadric's is named by, as `horadric cloud send`
/// names them, so the human can tell them apart in the web list.
const NAME: &str = "horadric: ";

/// How far ahead a quest sent now is set to fire: the cloud refuses a
/// time that has passed by the time the call arrives.
const AHEAD: u64 = 120;

/// How many sends of one quest may fail in a run before only a click
/// sends it: each try is a model turn, and one whose answer was lost may
/// have made a trigger all the same.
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

/// What the runner keeps of the cloud between looks.
#[derive(Default)]
pub(crate) struct State {
    /// What the threads found, heard on the next look.
    back: Arc<Mutex<Vec<Back>>>,
    envs: Envs,
    /// The projects with a send on its way.
    sending: HashSet<String>,
    /// The projects whose branches a thread is looking at.
    looking: HashSet<String>,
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
    /// The quests whose runs the cloud is being asked for, by project and
    /// title, so a second click costs no second turn.
    asking: HashSet<(String, String)>,
}

impl State {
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
}

/// What a click on a cloud quest's row offers, in the menu's order. A
/// page and a teleport need the session, which is known once the cloud
/// was asked. Nothing is taken back once the work is here: only the merge
/// is left to do. A quest not sent yet has no menu, a click sends it.
pub(crate) fn picks(row: CloudRow, session: Option<&(String, Option<String>)>) -> Vec<Pick> {
    let mut out = Vec::new();
    let landed = match row {
        CloudRow::Out(_) | CloudRow::Silent(_) => false,
        CloudRow::Landed => true,
        CloudRow::Waiting | CloudRow::Unready => return out,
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
        *log = helper::run_log(cli, dir, &run.id).ok().map(|(said, _)| said);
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
}

/// Why a send came to nothing.
pub(crate) enum Trouble {
    /// Nothing to say: the log changed, or the project's quests are out.
    Wait,
    /// Something the human can mend is in the way. Nothing was asked of
    /// the cloud.
    Unready(String),
    /// The cloud was asked, and it went wrong.
    Failed(String),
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

/// Whether the runner sends quests by itself in `mode`: where it starts
/// sessions by itself, but not under Warriv, who does not send yet.
pub(crate) fn sends(mode: Mode) -> bool {
    matches!(mode, Mode::Review | Mode::Auto)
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
fn passed_by(mut t: Task) -> Task {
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
/// (`tasks::next`), so a quest waiting on the human, a paused session or
/// an `After:` line holds a send as it holds a start. A quest for a
/// session here does not, and neither do the sessions in hand: the cloud
/// takes no place among them.
pub(crate) fn to_send(
    list: &[Task],
    mode: Mode,
    holder: impl Fn(&str) -> Holder,
) -> Option<usize> {
    if !sends(mode) {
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
    match tasks::next(&view, mode, usize::MAX, false, holder, |_| false) {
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

/// Sends the open quest `title` of the log in `dir`, as `horadric cloud
/// send` does. On a thread: it runs git, asks GitHub and waits for a
/// headless `claude` twice at most.
fn send(dir: &Path, title: &str, envs: &Envs) -> Result<Sent, Trouble> {
    let exe = headless::claude_exe();
    // Read now: the look that chose the quest is seconds old.
    let log = tasks::parse(&file::read(dir));
    let task = log
        .iter()
        .find(|t| t.title == title && cloud::wanted(t))
        .ok_or(Trouble::Wait)?;
    let facts = helper::facts(exe.as_deref(), dir);
    match cloud::ready(&facts) {
        Ok(()) => {}
        Err(Unready::Full) => return Err(Trouble::Wait),
        Err(why) => return Err(Trouble::Unready(why.why())),
    }
    let (Some(exe), Some(repo)) = (exe, facts.repo) else {
        return Err(Trouble::Wait);
    };
    let branch = cloud::branch(&task.title);
    if cloud::claimed(&log).contains(&branch) {
        return Err(Trouble::Unready(format!(
            "Another quest's work already comes back on {branch}. Give this one a title that \
             shortens to other words."
        )));
    }
    // A branch that is there already would read as this quest's work.
    let heads = helper::heads(dir)
        .map_err(|e| Trouble::Unready(format!("GitHub could not be asked for its branches: {e}")))?;
    let known = Sent {
        id: String::new(),
        at: 0,
        branch: branch.clone(),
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
    let now = unix_now();
    let spec = Spec {
        name: format!("{NAME}{}", task.title),
        when: When::Once(now + AHEAD),
        prompt: cloud::prompt(task, &branch),
        environment: environment(cli, dir, &repo, envs)?,
        repo,
        model: helper::model(task.model()).to_string(),
    };
    let (trigger, _) = helper::create(cli, dir, &spec).map_err(|f| Trouble::Failed(f.why))?;
    Ok(Sent {
        id: trigger.id,
        at: now,
        branch,
    })
}

/// Looks on GitHub for the branches of the quests `out` of the log in
/// `dir`, and fetches those that came. With `ask`, the cloud is asked
/// once for the runs of each that came, for its session. On a thread.
fn look(dir: &Path, out: Vec<(String, Sent)>, ask: bool) -> Result<(Vec<String>, Vec<Landed>), String> {
    let heads = helper::heads(dir)?;
    let exe = headless::claude_exe().filter(|_| ask);
    let mut landed = Vec::new();
    for (title, sent) in out {
        if !cloud::landed(&sent, &heads) {
            continue;
        }
        // Left out and looked for again next time: a review of a branch
        // that is not here would have nothing to merge.
        if let Err(e) = helper::fetch(dir, &sent.branch) {
            eprintln!("horadric: cannot fetch {}: {e}", sent.branch);
            continue;
        }
        let run = exe.as_ref().and_then(|exe| {
            let cli = Cli {
                exe,
                unset: headless::ENV_REMOVE,
            };
            let ((runs, _), _) = helper::runs(cli, dir, &sent.id).ok()?;
            runs.into_iter().next()
        });
        landed.push(Landed { title, sent, run });
    }
    Ok((heads, landed))
}

pub(crate) trait Cloud: Runner {
    /// Sends the next quest of the cloud's in the list, when the mode
    /// sends by itself and no fuse holds it. True when a send is on its
    /// way, which the caller counts as the project's start of the moment.
    fn cloud_next(&mut self, key: &str, b: &Board) -> bool {
        let Some(i) = to_send(&b.tasks, b.mode, |id| self.holder(id)) else {
            return false;
        };
        self.cloud_send(key, &b.tasks[i].title, cloud::out(&b.tasks), false)
    }

    /// The human's click on an open quest of the cloud's: sent now, in
    /// any mode.
    fn cloud_clicked(&mut self, key: &str, task: &Task) {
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
            sending: !state.sending.is_empty(),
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
        self.tasks_mut().cloud.sending.insert(id.0.clone());
        let (key, title) = id;
        std::thread::spawn(move || {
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
                    self.tasks_mut().cloud.sending.remove(&key);
                    match result {
                        Ok(sent) => self.cloud_sent(&key, &title, sent),
                        Err(trouble) => self.cloud_not_sent(&key, &title, by_hand, trouble),
                    }
                }
                Back::Looked { key, dir, result } => {
                    self.tasks_mut().cloud.looking.remove(&key);
                    match result {
                        Ok((heads, landed)) => {
                            for l in landed {
                                self.cloud_landed(&key, &dir, l);
                            }
                            self.cloud_quiet(&key, &heads);
                        }
                        Err(e) => eprintln!("horadric: cannot look for cloud branches: {e}"),
                    }
                }
                Back::Asked { key, title, result } => {
                    self.tasks_mut()
                        .cloud
                        .asking
                        .remove(&(key.clone(), title.clone()));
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
            }
        }
    }

    /// The cloud took a quest: its line in the log says so from now on,
    /// which is what keeps it from being sent again.
    fn cloud_sent(&mut self, key: &str, title: &str, sent: Sent) {
        let mut written = false;
        self.change_list(key, |text| {
            // The log may have moved while the cloud was asked.
            let line = tasks::parse(text)
                .into_iter()
                .find(|t| t.title == title && t.mark == Mark::Open)?
                .line;
            let new = cloud::send_line(text, line, title, &sent)?;
            written = true;
            Some(new)
        });
        let id = (key.to_string(), title.to_string());
        if !written {
            // Never again by itself: the trigger is made, and a second
            // send would make a second.
            self.tasks_mut().cloud.fails.insert(id, TRIES);
            self.toast(
                Toast::Failed,
                &format!("Sent, but not marked: {title}"),
                &format!(
                    "The cloud took the quest as {}, but it is no longer open in the log. \
                     Stop it with: horadric cloud stop {}",
                    sent.id, sent.id
                ),
            );
            return;
        }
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

    /// A send came to nothing: the quest stays open, and the human hears
    /// why once.
    fn cloud_not_sent(&mut self, key: &str, title: &str, by_hand: bool, trouble: Trouble) {
        self.tasks_mut()
            .cloud
            .tried
            .insert(key.to_string(), Instant::now());
        let id = (key.to_string(), title.to_string());
        let reason = match &trouble {
            Trouble::Wait => None,
            Trouble::Unready(why) | Trouble::Failed(why) => Some(why.clone()),
        };
        let reasons = &mut self.tasks_mut().cloud.reasons;
        let changed = match reason {
            Some(why) => reasons.insert(id, why.clone()) != Some(why),
            None => reasons.remove(&id).is_some(),
        };
        if changed {
            // The rows draw from the boards, which carry the reasons.
            self.refresh_boards(true);
        }
        match trouble {
            Trouble::Wait => {}
            Trouble::Unready(why) => {
                let said = (title.to_string(), why);
                if self.tasks().cloud.unready.get(key) == Some(&said) {
                    return;
                }
                if by_hand || !self.quiet() {
                    self.toast(
                        Toast::Waiting,
                        &format!("Not sent to the cloud: {title}"),
                        &said.1,
                    );
                    self.tasks_mut().cloud.unready.insert(key.to_string(), said);
                }
            }
            Trouble::Failed(why) => {
                let fails = self
                    .tasks_mut()
                    .cloud
                    .fails
                    .entry((key.to_string(), title.to_string()))
                    .or_insert(0);
                *fails += 1;
                let more = match *fails >= TRIES {
                    true => " It is not tried again by itself. A click on the quest sends it.",
                    false => "",
                };
                self.toast(
                    Toast::Failed,
                    &format!("Not sent to the cloud: {title}"),
                    &format!("{why}{more}"),
                );
            }
        }
    }

    /// Looks at the branches of every project with quests out, each on a
    /// thread, `cloud::LOOK_GAP` apart. With `ask`, a branch that came
    /// costs one question to the cloud, for its session: not while a
    /// usage limit holds the runner.
    fn cloud_look(&mut self, boards: &[(String, Board)], ask: bool) {
        for (key, b) in boards {
            let out: Vec<(String, Sent)> = b
                .tasks
                .iter()
                .filter_map(|t| Some((t.title.clone(), cloud::sent_of(t)?)))
                .collect();
            let state = &self.tasks().cloud;
            let last = state.looked.get(key).map(Instant::elapsed);
            if !look_due(out.len(), state.looking.contains(key), last) {
                continue;
            }
            let Some(dir) = self.project_dir(key) else {
                continue;
            };
            let back = Arc::clone(&state.back);
            let state = &mut self.tasks_mut().cloud;
            state.looked.insert(key.clone(), Instant::now());
            state.looking.insert(key.clone());
            let key = key.clone();
            std::thread::spawn(move || {
                let result = look(&dir, out, ask);
                if let Ok(mut b) = back.lock() {
                    b.push(Back::Looked { key, dir, result });
                }
            });
        }
    }

    /// A sent quest's branch is on GitHub and fetched: the quest waits on
    /// the human, and a click on the notification offers the merge.
    fn cloud_landed(&mut self, key: &str, dir: &Path, l: Landed) {
        let now = unix_now();
        let mut written = false;
        self.change_list(key, |text| {
            let line = tasks::parse(text)
                .into_iter()
                .find(|t| t.title == l.title && cloud::sent_of(t).as_ref() == Some(&l.sent))?
                .line;
            let new = landed_text(text, line, &l.title, &l.sent, l.run.as_ref(), now)?;
            written = true;
            Some(new)
        });
        if !written {
            return;
        }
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
        let asking = (key.to_string(), task.title.clone());
        if !self.tasks_mut().cloud.asking.insert(asking.clone()) {
            return;
        }
        self.toast(
            Toast::Info,
            &format!("Asking the cloud: {}", tasks::one_line(&task.title)),
            "This takes a moment.",
        );
        let back = Arc::clone(&self.tasks().cloud.back);
        let (key, title) = asking;
        std::thread::spawn(move || {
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

    #[test]
    fn only_review_and_auto_send_by_themselves() {
        let list = tasks::parse(LOG);
        assert_eq!(to_send(&list, Mode::Auto, live), Some(1));
        assert_eq!(to_send(&list, Mode::Review, live), Some(1));
        assert_eq!(to_send(&list, Mode::Manual, live), None);
        assert_eq!(to_send(&list, Mode::Warriv, live), None);
    }

    #[test]
    fn the_first_ready_quest_of_the_clouds_is_sent_whatever_is_in_hand() {
        // A session at work here takes no place the cloud needs.
        let working = tasks::take(LOG, 0, "Tidy the footer", "tidy-1").unwrap();
        assert_eq!(to_send(&tasks::parse(&working), Mode::Review, live), Some(1));
        // One that is out is never the next, and what waits for it waits.
        let out = tasks::parse(&out_log());
        assert_eq!(to_send(&out, Mode::Auto, live), None);
        // No open quest of the cloud's, nothing to send.
        let plain = tasks::parse("- [ ] Tidy the footer\n");
        assert_eq!(to_send(&plain, Mode::Auto, live), None);
    }

    #[test]
    fn what_holds_a_start_holds_a_send() {
        let asked = format!("- [!] Pick a colour @pick-1: which one\n{LOG}");
        assert_eq!(to_send(&tasks::parse(&asked), Mode::Auto, live), None);
        let working = tasks::take(LOG, 0, "Tidy the footer", "tidy-1").unwrap();
        let list = tasks::parse(&working);
        assert_eq!(to_send(&list, Mode::Auto, |_| Holder::Paused), None);
        assert_eq!(to_send(&list, Mode::Auto, |_| Holder::Gone), None);
    }

    #[test]
    fn no_session_here_starts_on_a_quest_of_the_clouds() {
        let next = |text: &str, mode| {
            let list = local(&tasks::parse(text));
            // As the runner asks: what waits outside is never over.
            let met = |t: &Task| t.wait.as_ref().and_then(|w| w.met(0)).unwrap_or(true);
            tasks::next(&list, mode, 4, false, live, met)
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
        let full = Some(("cse_1".to_string(), Some("https://example.com/s".to_string())));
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
        assert_eq!(picks(CloudRow::Landed, none.as_ref()), [Pick::Merge, Pick::Ask]);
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
        assert_eq!(to_send(&list, Mode::Auto, live), None);
        // Not twice, not a quest that is not out, and no run, no note.
        assert_eq!(landed_text(&back, 1, title, &sent(), None, now), None);
        assert_eq!(landed_text(LOG, 1, title, &sent(), None, now), None);
        let bare = landed_text(&out_log(), 1, title, &sent(), None, now).unwrap();
        assert_eq!(session_of(&tasks::parse(&bare)[1]), None);
    }
}
