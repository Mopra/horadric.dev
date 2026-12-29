//! How a quest's model follows how its runs went: one tier up when it
//! struggled and starts over, and a line per run that says how it ended,
//! so Warriv picks the next quest's model from what happened rather than
//! a guess.
//!
//! ```text
//! - [ ] Wire the new API in
//!   Warriv: Model: haiku
//!   Outcome: haiku, 14m, blocked, 820k tokens
//!   Escalated: sonnet, from haiku: blocked
//! ```
//!
//! A run is one stretch of a session on a quest: from the quest being
//! taken (or going on after a block) to it being blocked on the human,
//! sent back from review, landing, or done where nothing lands. Its
//! `Outcome:` line names the model its session was launched with, which
//! the chronicle keeps ([`crate::chronicle::Happened::Launched`]), not
//! what the notes say by then.
//!
//! A quest is escalated only where a fresh session starts on it, never
//! under a session that keeps going, so the rule is predictable: a quest
//! whose last run struggled (blocked or sent back) is escalated when it is
//! put back to open, and the fix-up quest filed for one that landed red or
//! was sent back after its session ended starts one tier above it. An
//! `Escalated:` line names that model. It stands where a `Warriv: Model:`
//! line would, below a human's `Model:` line, which always wins: see
//! [`crate::tasks::model_of`]. A quest is escalated once at most, and
//! never past opus. Any notes line that starts with `Escalated:` and a
//! model's name counts, a human's included.
//!
//! The lines travel with the quest into the done file, and [`summary`]
//! reads the `Outcome:` lines back for Warriv.

use crate::tasks::{self, Mark, Task, MODELS};
use crate::Phase;

/// The word that starts an escalation's notes line.
pub const ESCALATED: &str = "Escalated:";

/// The word that starts a run's notes line.
pub const OUTCOME: &str = "Outcome:";

/// At most this many runs, the newest, go into Warriv's summary, so it
/// tells how quests go lately and stays the same size however long the
/// project has run.
pub const RECENT: usize = 100;

/// What a run is called when its session was started on no model of its
/// own, so on the agent's default.
pub const DEFAULT: &str = "default";

/// The model one tier above `model`, None at the top or for a name that
/// is not one of [`MODELS`].
pub fn up(model: &str) -> Option<&'static str> {
    let i = MODELS.iter().position(|m| *m == model)?;
    MODELS.get(i + 1).copied()
}

/// The model an `Escalated: <model>, from <model>: <why>` notes line moves
/// the quest to.
pub fn escalated_line(note: &str) -> Option<&'static str> {
    let rest = strip_word(note, ESCALATED)?;
    let name = rest
        .split(|c: char| c == ',' || c.is_whitespace())
        .find(|w| !w.is_empty())?;
    MODELS.into_iter().find(|m| m.eq_ignore_ascii_case(name))
}

/// `note` past `word`, read in any case, since a human writes these too.
fn strip_word<'a>(note: &'a str, word: &str) -> Option<&'a str> {
    let head = note.get(..word.len())?;
    head.eq_ignore_ascii_case(word)
        .then(|| note[word.len()..].trim())
}

/// Whether the model a quest with `notes` starts on is the one an
/// `Escalated:` line chose: no human line, and no Warriv line after it.
pub fn chosen_by_escalation(notes: &[String]) -> bool {
    if human_holds(notes) {
        return false;
    }
    notes
        .iter()
        .rev()
        .find_map(|n| {
            let warriv = n
                .strip_prefix(crate::warriv::NOTE)
                .and_then(tasks::model_line)
                .map(|_| false);
            warriv.or_else(|| escalated_line(n).map(|_| true))
        })
        .unwrap_or(false)
}

/// The model a command line starts Claude Code on: its `--model`, either
/// as two words or as `--model=<name>`, the last one counting.
pub fn launched_model(args: &[String]) -> Option<&str> {
    let mut out = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--model" {
            out = it.next().map(String::as_str).or(out);
        } else if let Some(m) = a.strip_prefix("--model=") {
            out = Some(m);
        }
    }
    out
}

/// Whether a human's `Model:` line holds the quest on its model. Not one
/// that says local: see [`tasks::model_of`].
fn human_holds(notes: &[String]) -> bool {
    (notes.iter().find_map(|n| tasks::model_line(n))).is_some_and(|m| m != tasks::LOCAL)
}

/// How a run went wrong, in the words its escalation line gives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Struggle {
    /// It stopped on a question for the human.
    Blocked,
    /// A review sent it back.
    SentBack,
    /// It landed, but this check failed on it.
    Red(String),
    /// A local quest never ran: no model server answered.
    NoServer,
    /// A local quest never ran: it would have had no worktree of its own.
    NoTree,
    /// A local quest never ran: its session did not start, for this.
    NoStart(String),
    /// A local quest never ran: its turn on the model server did not
    /// come in [`LOCAL_WAIT`] seconds.
    Waited,
    /// A quest put on the local rung by Warriv never ran there: the rung
    /// is closed to automatic choice, for this.
    Closed(String),
}

impl Struggle {
    fn says(&self) -> String {
        match self {
            Struggle::Blocked => "blocked".to_string(),
            Struggle::SentBack => "sent back by review".to_string(),
            Struggle::Red(check) => format!("checks red on `{check}`"),
            Struggle::NoServer => "no local model server answers".to_string(),
            Struggle::NoTree => "no worktree of its own to run in".to_string(),
            Struggle::NoStart(why) => {
                format!("its local session did not start: {}", tasks::one_line(why))
            }
            Struggle::Waited => format!(
                "waited {} minutes for its turn on the model server",
                LOCAL_WAIT / 60
            ),
            Struggle::Closed(why) => tasks::one_line(why),
        }
    }
}

/// What the runner does with an open quest on the local rung.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalStart {
    /// It starts, on the local model, in a worktree of its own.
    Run,
    /// Another local quest runs on the server, so it waits its turn: one
    /// GPU answers one session at a time, and two would both crawl.
    Wait,
    /// It can not run locally, so it goes one rung up for this.
    Lift(Struggle),
}

/// How many quests may run on one model server at a time.
pub const LOCAL_AT_ONCE: usize = 1;

/// How long an open local quest waits for its turn on the server, in
/// seconds, before it goes to haiku instead: the quest ahead of it may
/// take hours, and a quest is never left waiting on a server.
pub const LOCAL_WAIT: u64 = 10 * 60;

/// How long after its turn ended, in seconds, a local quest's session
/// still counts as using its server: the runner asks one that stopped
/// without a report to go on, and the next turn follows at once.
pub const BETWEEN_TURNS: u64 = 60;

/// Whether a local quest's session uses its model server now, so the
/// next local quest waits. `phase` is None for a session that is gone,
/// `starting` says the runner started it a moment ago and its model may
/// still be loading, `quiet` is how many seconds its phase has stood.
/// Only work in hand counts: a session that stopped, a paused tile and
/// one brought back paused after a restart use no GPU, and counting them
/// held every other local quest back for as long as they sat there.
pub fn uses_server(phase: Option<&Phase>, starting: bool, quiet: u64) -> bool {
    match phase {
        Some(Phase::Working) => true,
        Some(Phase::Idle | Phase::Paused) => starting,
        Some(Phase::Done) => quiet < BETWEEN_TURNS,
        Some(Phase::Waiting(_) | Phase::Ended) | None => false,
    }
}

/// What becomes of an open local quest: `server_up` whether a model
/// server with a model to run answers, `repository` whether its project
/// can give it a worktree, `running` how many quests run on that server
/// now. A local model runs unwatched with prompts bypassed, so never in
/// the checkout the human and other sessions work in, and a quest is
/// lifted rather than left waiting on a server that may never come.
pub fn local_start(server_up: bool, repository: bool, running: usize) -> LocalStart {
    if !server_up {
        LocalStart::Lift(Struggle::NoServer)
    } else if !repository {
        LocalStart::Lift(Struggle::NoTree)
    } else if running >= LOCAL_AT_ONCE {
        LocalStart::Wait
    } else {
        LocalStart::Run
    }
}

/// Whether the quest's local rung was written as a plain `Model: local`
/// line, the human's way, and not chosen by Warriv. Such a quest runs
/// locally whatever the record says and whether or not local models are
/// left to automation.
pub fn asked_local(notes: &[String]) -> bool {
    notes.iter().find_map(|n| tasks::model_line(n)) == Some(tasks::LOCAL)
}

/// How many of the project's newest runs, on any model, the local ones
/// are judged among. The window moves with the runs on Claude too, so bad
/// local runs fall out of it and a closed rung opens again by itself.
pub const JUDGED_AMONG: usize = 20;

/// The fewest local runs worth judging a model by.
pub const JUDGED_LEAST: usize = 5;

/// The titles of the runs that went wrong Warriv is told of, at most.
const TROUBLES_TOLD: usize = 5;

/// The recent runs on `ran`, a local model as [`crate::backend::label`]
/// writes it, each with its quest's title. Another model's runs say
/// nothing of this one, so picking another starts a clean record. A
/// conflict is left out: it is the log's timing and not the model's work.
fn recent_local<'a>(quests: &'a [Task], ran: &str) -> Vec<(&'a str, Run)> {
    let runs: Vec<(&str, Run)> = quests
        .iter()
        .flat_map(|t| {
            t.notes
                .iter()
                .filter_map(|n| Some((t.title.as_str(), Run::read(n)?)))
        })
        .filter(|(_, r)| counted(rung(&r.model)))
        .collect();
    let from = runs.len().saturating_sub(JUDGED_AMONG);
    runs.into_iter()
        .skip(from)
        .filter(|(_, r)| r.model.eq_ignore_ascii_case(ran) && r.ending != Ending::Conflict)
        .collect()
}

/// Why the local rung is closed to automatic choice: of at least
/// [`JUDGED_LEAST`] recent runs on `ran`, under half did what they were
/// for. None while it stays open. `quests` as [`summary`] takes them.
pub fn doing_badly(quests: &[Task], ran: &str) -> Option<String> {
    let runs = recent_local(quests, ran);
    let good = runs.iter().filter(|(_, r)| r.ending.good()).count();
    (runs.len() >= JUDGED_LEAST && good * 2 < runs.len()).then(|| {
        format!(
            "only {good} of the last {} runs on {ran} went well",
            runs.len()
        )
    })
}

/// What Warriv is told of the recent runs on `ran` that went wrong, by
/// title, so it sees which kind of work keeps failing there. The counts
/// are [`summary`]'s to tell.
pub fn local_troubles(quests: &[Task], ran: &str) -> Option<String> {
    let bad: Vec<String> = recent_local(quests, ran)
        .iter()
        .rev()
        .filter(|(_, r)| !r.ending.good())
        .take(TROUBLES_TOLD)
        .map(|(title, r)| format!("\"{}\" ({})", tasks::one_line(title), r.ending.word()))
        .collect();
    (!bad.is_empty()).then(|| {
        format!(
            "Its runs that went wrong lately: {}. Keep work of those kinds on Claude.",
            bad.join(", ")
        )
    })
}

/// A model's size in billions of parameters, from a detail such as
/// "9.7B, no tools". None where the server does not say.
pub fn billions(detail: &str) -> Option<f64> {
    let size = detail.split(',').next()?.trim();
    let scale = match size.chars().last()?.to_ascii_uppercase() {
        'B' => 1.0,
        'M' => 0.001,
        _ => return None,
    };
    let number = size[..size.len() - 1].trim().parse::<f64>().ok()?;
    Some(number * scale)
}

/// The line that moves `task` from `from` one tier up after `why`: None
/// when a human chose its model, `from` is the default model (which is
/// not known here) or opus already. `from` may be a local run's
/// `local:<model>`.
fn step(task: &Task, from: &str, why: &Struggle) -> Option<String> {
    if human_holds(&task.notes) {
        return None;
    }
    let from = MODELS.into_iter().find(|m| *m == rung(from))?;
    Some(format!(
        "{ESCALATED} {}, from {from}: {}",
        up(from)?,
        why.says()
    ))
}

/// The line that moves `task` one tier above the model it starts on,
/// after `why`, for its next fresh start. Once per quest, so a quest that
/// keeps struggling never climbs on its own and its notes say it once.
/// The step off the local rung is not that once: it only brings the quest
/// to where Claude's ladder starts.
pub fn escalation(task: &Task, why: &Struggle) -> Option<String> {
    let off_local = Some(MODELS[1]);
    let climbed = |n: &String| escalated_line(n).is_some_and(|m| Some(m) != off_local);
    if task.notes.iter().any(climbed) {
        return None;
    }
    step(task, task.model()?, why)
}

/// `text` with the local quest `title` on `line` lifted one rung for
/// `why`, before any run: None when it is not on the local rung, or not
/// in the list. By its line, as the runner takes it, since two quests
/// may share a title and the first of them is not always the one meant.
/// A list that changed since has it on another line, and then the title
/// finds it where only one quest of that title is on the local rung.
pub fn lift_local(text: &str, line: usize, title: &str, why: &Struggle) -> Option<String> {
    let local = |t: &&Task| t.title == title && t.model() == Some(tasks::LOCAL);
    let all = tasks::parse(text);
    let task = all
        .iter()
        .filter(local)
        .find(|t| t.line == line)
        .or_else(|| {
            let mut named = all.iter().filter(local);
            named.next().filter(|_| named.next().is_none())
        })?;
    let note = step(task, tasks::LOCAL, why)?;
    Some(tasks::insert_note(
        text,
        tasks::end_of(text, task.line),
        &note,
    ))
}

/// The line that starts a fix-up quest for `task`, whose run on `ran`
/// ended after `why`, one tier above that run. The fix-up is a quest of
/// its own, so `task` having been escalated already does not stop it.
pub fn carried(task: &Task, ran: &str, why: &Struggle) -> Option<String> {
    step(task, ran, why)
}

/// How a run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    /// It landed and the project's checks passed on it.
    Green,
    /// It landed in a project with no checks.
    Landed,
    /// It was finished where nothing lands: the human approved it.
    Done,
    /// A check failed when it landed.
    Red,
    /// It did not rebase onto `main`.
    Conflict,
    Blocked,
    SentBack,
}

impl Ending {
    const ALL: [Ending; 7] = [
        Ending::Green,
        Ending::Landed,
        Ending::Done,
        Ending::Red,
        Ending::Conflict,
        Ending::Blocked,
        Ending::SentBack,
    ];

    pub fn word(self) -> &'static str {
        match self {
            Ending::Green => "green",
            Ending::Landed => "landed",
            Ending::Done => "done",
            Ending::Red => "red",
            Ending::Conflict => "conflict",
            Ending::Blocked => "blocked",
            Ending::SentBack => "sent back",
        }
    }

    /// Whether the run did what it was for. A conflict is the log's
    /// timing, not the model's work, but it did not land either.
    pub fn good(self) -> bool {
        matches!(self, Ending::Green | Ending::Landed | Ending::Done)
    }

    /// What it says of the model, when it says that the quest struggled.
    /// A red landing is answered by its fix-up quest, not here.
    fn struggle(self) -> Option<Struggle> {
        match self {
            Ending::Blocked => Some(Struggle::Blocked),
            Ending::SentBack => Some(Struggle::SentBack),
            _ => None,
        }
    }
}

/// One run of a quest, as its `Outcome:` line says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    /// What its session was launched on: one of [`MODELS`], a full model
    /// id, `local:<model>` as [`crate::backend::label`] writes it, or
    /// [`DEFAULT`].
    pub model: String,
    /// Whether that model was the one an escalation chose.
    pub escalated: bool,
    /// From its start to its end.
    pub minutes: Option<u64>,
    pub ending: Ending,
    /// What this run alone spent, when Horadric heard it.
    pub tokens: Option<u64>,
}

impl Run {
    /// Its notes line: `Outcome: sonnet escalated, 42m, green, 4.9M tokens`.
    pub fn line(&self) -> String {
        let mut out = format!("{OUTCOME} {}", self.model);
        if self.escalated {
            out.push_str(" escalated");
        }
        if let Some(m) = self.minutes {
            out.push_str(&format!(", {m}m"));
        }
        out.push_str(&format!(", {}", self.ending.word()));
        if let Some(t) = self.tokens {
            out.push_str(&format!(", {} tokens", count(t)));
        }
        out
    }

    /// The run an `Outcome:` notes line says. A line without a known
    /// ending is not one.
    pub fn read(note: &str) -> Option<Run> {
        let rest = strip_word(note, OUTCOME)?;
        let mut fields = rest.split(',').map(str::trim);
        let mut head = fields.next()?.split_whitespace();
        let model = head.next()?.to_ascii_lowercase();
        let escalated = head
            .next()
            .is_some_and(|w| w.eq_ignore_ascii_case("escalated"));
        let (mut minutes, mut ending, mut tokens) = (None, None, None);
        for f in fields {
            if let Some(n) = f.strip_suffix('m').and_then(|n| n.parse().ok()) {
                minutes = Some(n);
            } else if let Some(n) = f.strip_suffix("tokens").and_then(|n| uncount(n.trim())) {
                tokens = Some(n);
            } else if let Some(e) = Ending::ALL.into_iter().find(|e| e.word() == f) {
                ending = Some(e);
            }
        }
        Some(Run {
            model,
            escalated,
            minutes,
            ending: ending?,
            tokens,
        })
    }
}

/// A token count in a few characters: `830k`, `4.9M`.
fn count(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{}k", n / 1_000)
    } else {
        n.to_string()
    }
}

/// A count as [`count`] writes it, back to a number.
fn uncount(s: &str) -> Option<u64> {
    let (num, times) = match s.chars().last()? {
        'M' | 'm' => (&s[..s.len() - 1], 1_000_000.0),
        'k' | 'K' => (&s[..s.len() - 1], 1_000.0),
        _ => (s, 1.0),
    };
    let n: f64 = num.trim().parse().ok()?;
    (n >= 0.0).then(|| (n * times).round() as u64)
}

/// `text` with `note` put under the quest `title`, after its notes. None
/// when the quest is not in the list.
fn add_note(text: &str, title: &str, note: &str) -> Option<String> {
    let task = tasks::parse(text).into_iter().find(|t| t.title == title)?;
    Some(tasks::insert_note(
        text,
        tasks::end_of(text, task.line),
        note,
    ))
}

/// `text` with the quest `title`'s `run` written under it. None when the
/// quest is not in the list.
pub fn record(text: &str, title: &str, run: &Run) -> Option<String> {
    add_note(text, title, &run.line())
}

/// `text` with the quest `title`, put back to start over, escalated when
/// its last run struggled. Only [`changes`] says when: straight from the
/// block or the send back that ended that run, so the last `Outcome:`
/// line is that run's. None when nothing is to be written.
pub fn starts_over(text: &str, title: &str) -> Option<String> {
    let task = tasks::parse(text).into_iter().find(|t| t.title == title)?;
    let last = task.notes.iter().rev().find_map(|n| Run::read(n))?;
    let line = escalation(&task, &last.ending.struggle()?)?;
    add_note(text, title, &line)
}

/// What a change of a quest's mark means for its runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// A run its session was on ended so.
    Ended(Ending),
    /// It was put back, so a fresh session starts on it next.
    StartsOver,
}

/// The changes to runs between two reads of a list, by title, in the
/// order they are to be written. Only a quest a session held counts: one
/// that was working, or in review for a send back, with a holder. A block
/// on something the runner can check, or on another quest, only waits.
/// Done counts where `lands` is false, since no landing will say it.
pub fn changes(old: &[Task], new: &[Task], lands: bool) -> Vec<(String, Change)> {
    let mut out = Vec::new();
    for t in new {
        let Some(before) = old.iter().find(|o| o.title == t.title) else {
            continue;
        };
        if t.mark == before.mark || before.holder.is_none() {
            continue;
        }
        let plain = |t: &Task| t.wait.is_none() && t.after().is_empty();
        let title = || t.title.clone();
        match (before.mark, t.mark) {
            (Mark::Working, Mark::Blocked) if plain(t) => {
                out.push((title(), Change::Ended(Ending::Blocked)))
            }
            (Mark::Review, Mark::Working) => out.push((title(), Change::Ended(Ending::SentBack))),
            (Mark::Review, Mark::Open) => {
                out.push((title(), Change::Ended(Ending::SentBack)));
                out.push((title(), Change::StartsOver));
            }
            // Put back while still on the block that ended its last run.
            // Put back from working, it worked since any struggle, so a
            // session that died after a block answered in place does not
            // escalate for that old block.
            (Mark::Blocked, Mark::Open) if plain(before) => out.push((title(), Change::StartsOver)),
            (Mark::Working | Mark::Review, Mark::Done) if !lands => {
                out.push((title(), Change::Ended(Ending::Done)))
            }
            _ => {}
        }
    }
    out
}

/// What Warriv is told of how quests went lately, by the model they ran
/// on: how many runs, how many did what they were for, the median time
/// and tokens. `quests` oldest first, the done file's then the log's.
/// None before any run was written. The local runs are told of only where
/// `local` says the rung is open: a row for it reads as a rung to pick.
pub fn summary(quests: &[Task], local: bool) -> Option<String> {
    let runs: Vec<Run> = quests
        .iter()
        .flat_map(|t| t.notes.iter().filter_map(|n| Run::read(n)))
        .filter(|r| counted(rung(&r.model)))
        .filter(|r| local || rung(&r.model) != tasks::LOCAL)
        .collect();
    let runs = &runs[runs.len().saturating_sub(RECENT)..];
    if runs.is_empty() {
        return None;
    }
    let mut out = format!(
        "How the last {} quest runs went, by the model they ran on (good: landed green, \
         or approved where nothing lands):\n",
        runs.len()
    );
    for model in summed(runs) {
        let these: Vec<&Run> = runs.iter().filter(|r| rung(&r.model) == model).collect();
        let good = these.iter().filter(|r| r.ending.good()).count();
        out.push_str(&format!(
            "- {model}: {} runs, {}% good",
            these.len(),
            good * 100 / these.len()
        ));
        if let Some(m) = median(these.iter().filter_map(|r| r.minutes)) {
            out.push_str(&format!(", median {m}m"));
        }
        if let Some(t) = median(these.iter().filter_map(|r| r.tokens)) {
            out.push_str(&format!(", median {} tokens", count(t)));
        }
        out.push('\n');
    }
    let escalated = runs.iter().filter(|r| r.escalated).count();
    if escalated > 0 {
        out.push_str(&format!("{escalated} of them ran after an escalation.\n"));
    }
    Some(out)
}

/// The name a run is counted under: its model's, with every local model
/// as one, since which of them the server had loaded says little about
/// how the quest was sized.
fn rung(model: &str) -> &str {
    match model.strip_prefix(tasks::LOCAL) {
        Some(rest) if rest.is_empty() || rest.starts_with(':') => tasks::LOCAL,
        _ => model,
    }
}

/// Whether runs under `name` say anything of the quest models: the
/// ladder's rungs, a full id of one of Claude's models, and the default.
/// A run on another agent names no quest model, and a row for it would
/// read as a rung Warriv could pick.
fn counted(name: &str) -> bool {
    MODELS.contains(&name) || name.starts_with("claude-") || name == DEFAULT
}

/// The names `runs` are counted under: the ladder's from the cheapest up,
/// then Claude's full model ids in the order first met, then the default.
fn summed(runs: &[Run]) -> Vec<&str> {
    let ran = |name: &str| runs.iter().any(|r| rung(&r.model) == name);
    let mut names: Vec<&str> = MODELS.into_iter().filter(|m| ran(m)).collect();
    for r in runs {
        let name = rung(&r.model);
        if name.starts_with("claude-") && !names.contains(&name) {
            names.push(name);
        }
    }
    if ran(DEFAULT) {
        names.push(DEFAULT);
    }
    names
}

/// The middle value, the lower of the two middles for an even count.
fn median(values: impl Iterator<Item = u64>) -> Option<u64> {
    let mut v: Vec<u64> = values.collect();
    v.sort_unstable();
    v.get(v.len().checked_sub(1)? / 2).copied()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::parse;

    fn quest(notes: &str) -> Task {
        parse(&format!("- [/] Q @q-1\n{notes}")).remove(0)
    }

    fn notes(s: &str) -> Vec<String> {
        s.lines().map(str::to_string).collect()
    }

    fn run(model: &str, ending: Ending) -> Run {
        Run {
            model: model.into(),
            escalated: false,
            minutes: None,
            ending,
            tokens: None,
        }
    }

    #[test]
    fn a_model_steps_one_tier_up_and_stops_at_opus() {
        assert_eq!(up("local"), Some("haiku"));
        assert_eq!(up("local:qwen3:14b"), None);
        assert_eq!(up("haiku"), Some("sonnet"));
        assert_eq!(up("sonnet"), Some("opus"));
        assert_eq!(up("opus"), None);
        assert_eq!(up("gpt"), None);
    }

    #[test]
    fn a_local_quest_runs_waits_its_turn_or_is_lifted() {
        assert_eq!(local_start(true, true, 0), LocalStart::Run);
        assert_eq!(local_start(true, true, 1), LocalStart::Wait);
        assert_eq!(local_start(true, true, 3), LocalStart::Wait);
        // Nothing to wait for: it goes to Claude's cheapest instead.
        assert_eq!(
            local_start(false, true, 1),
            LocalStart::Lift(Struggle::NoServer)
        );
        // Never in the checkout others work in.
        assert_eq!(
            local_start(true, false, 0),
            LocalStart::Lift(Struggle::NoTree)
        );
    }

    #[test]
    fn a_local_quest_is_lifted_to_haiku_and_still_climbs_once_from_there() {
        let log = "- [ ] Q\n  Warriv: Model: local\n- [ ] Other\n  Model: haiku\n";
        let lifted = lift_local(log, 0, "Q", &Struggle::NoServer).unwrap();
        assert!(lifted.contains("  Escalated: haiku, from local: no local model server answers\n"));
        let q = parse(&lifted).remove(0);
        assert_eq!(q.model(), Some("haiku"));
        assert!(chosen_by_escalation(&q.notes));
        // Lifted once: it is no local quest any more.
        assert_eq!(lift_local(&lifted, 0, "Q", &Struggle::NoServer), None);
        assert_eq!(lift_local(log, 2, "Other", &Struggle::NoServer), None);
        assert_eq!(lift_local(log, 0, "Missing", &Struggle::NoServer), None);
        // The lift is not the quest's one escalation.
        assert_eq!(
            escalation(&q, &Struggle::Blocked).as_deref(),
            Some("Escalated: sonnet, from haiku: blocked")
        );
        let twice = quest(
            "  Warriv: Model: local\n  Escalated: haiku, from local: blocked\n  \
             Escalated: sonnet, from haiku: blocked\n",
        );
        assert_eq!(escalation(&twice, &Struggle::Blocked), None);
        let why = Struggle::NoStart("The server\nrefused".into());
        let line = lift_local(log, 0, "Q", &why).unwrap();
        assert!(line.contains("from local: its local session did not start: The server refused\n"));
    }

    #[test]
    fn a_lift_finds_the_quest_the_runner_took_among_quests_of_one_title() {
        let log = "- [ ] Q\n  Model: haiku\n- [ ] Q\n  Model: local\n- [ ] Q\n  Model: local\n";
        let why = Struggle::Waited;
        let says = "  Escalated: haiku, from local: waited 10 minutes for its turn on the \
                    model server\n";
        let lifted = lift_local(log, 4, "Q", &why).unwrap();
        assert_eq!(lifted, format!("{log}{says}"));
        let lifted = lift_local(log, 2, "Q", &why).unwrap();
        assert!(lifted.starts_with(&format!(
            "- [ ] Q\n  Model: haiku\n- [ ] Q\n  Model: local\n{says}"
        )));
        // The first of that title is not on the local rung, and was the
        // one a search by title found: nothing was written.
        assert_eq!(lift_local(log, 0, "Q", &why), None);
        // The list moved under the runner: one local quest of the title
        // is still the one, two are not told apart.
        let moved = "- [ ] New\n- [ ] Q\n  Model: haiku\n- [ ] Q\n  Model: local\n";
        assert!(lift_local(moved, 2, "Q", &why).unwrap().ends_with(says));
        assert_eq!(lift_local(log, 9, "Q", &why), None);
    }

    #[test]
    fn only_work_in_hand_uses_the_model_server() {
        use crate::session::WaitReason;
        assert!(uses_server(Some(&Phase::Working), false, 9_000));
        // Its model loads, or its first prompt is on its way.
        assert!(uses_server(Some(&Phase::Paused), true, 5));
        assert!(uses_server(Some(&Phase::Idle), true, 5));
        // Between two turns of one run.
        assert!(uses_server(Some(&Phase::Done), false, 10));
        // A session that stopped, a paused tile, one back from a restart.
        assert!(!uses_server(Some(&Phase::Done), false, BETWEEN_TURNS));
        assert!(!uses_server(Some(&Phase::Paused), false, 5));
        assert!(!uses_server(Some(&Phase::Idle), false, 5));
        assert!(!uses_server(
            Some(&Phase::Waiting(WaitReason::Input)),
            true,
            5
        ));
        assert!(!uses_server(Some(&Phase::Ended), true, 0));
        assert!(!uses_server(None, true, 0));
    }

    #[test]
    fn a_struggling_local_run_escalates_as_any_rung_does_a_humans_too() {
        let warrivs = quest("  Warriv: Model: local\n");
        assert_eq!(
            escalation(&warrivs, &Struggle::Blocked).as_deref(),
            Some("Escalated: haiku, from local: blocked")
        );
        // A human's local line does not hold the quest on a model that
        // could not do it.
        let humans = quest("  Model: local\n");
        assert_eq!(
            escalation(&humans, &Struggle::SentBack).as_deref(),
            Some("Escalated: haiku, from local: sent back by review")
        );
        assert_eq!(
            escalation(&quest("  Model: haiku\n"), &Struggle::Blocked),
            None
        );
        // The fix-up of a run that says which local model it was.
        assert_eq!(
            carried(
                &warrivs,
                "local:qwen3:14b",
                &Struggle::Red("cargo test".into())
            )
            .as_deref(),
            Some("Escalated: haiku, from local: checks red on `cargo test`")
        );
        let log = "- [ ] Q @q-1\n  Warriv: Model: local\n  Outcome: local:qwen3:14b, 9m, blocked\n";
        let over = starts_over(log, "Q").unwrap();
        assert!(over.contains("  Escalated: haiku, from local: blocked\n"));
    }

    #[test]
    fn an_escalated_line_names_the_model_it_moves_to() {
        assert_eq!(
            escalated_line("Escalated: sonnet, from haiku: blocked"),
            Some("sonnet")
        );
        assert_eq!(escalated_line("escalated:  OPUS"), Some("opus"));
        // A human's line in the same words counts too.
        assert_eq!(escalated_line("Escalated: opus please"), Some("opus"));
        assert_eq!(escalated_line("Escalated: gpt, from haiku"), None);
        assert_eq!(escalated_line("Escalated"), None);
        assert_eq!(escalated_line("Model: opus"), None);
    }

    #[test]
    fn an_escalation_stands_where_warrivs_line_does_and_the_human_still_wins() {
        let t = quest("  Warriv: Model: haiku\n  Escalated: sonnet, from haiku: blocked\n");
        assert_eq!(t.model(), Some("sonnet"));
        let t = quest(
            "  Warriv: Model: haiku\n  Escalated: sonnet, from haiku: blocked\n  \
             Warriv: Model: opus\n",
        );
        assert_eq!(t.model(), Some("opus"));
        let t = quest("  Model: haiku\n  Escalated: sonnet, from haiku: blocked\n");
        assert_eq!(t.model(), Some("haiku"));
    }

    #[test]
    fn the_escalation_chose_the_model_only_while_nothing_overrules_it() {
        assert!(chosen_by_escalation(&notes(
            "Warriv: Model: haiku\nEscalated: sonnet, from haiku: blocked"
        )));
        assert!(!chosen_by_escalation(&notes("Warriv: Model: haiku")));
        assert!(!chosen_by_escalation(&notes(
            "Escalated: sonnet, from haiku: blocked\nWarriv: Model: opus"
        )));
        assert!(!chosen_by_escalation(&notes(
            "Model: haiku\nEscalated: sonnet, from haiku: blocked"
        )));
    }

    #[test]
    fn the_launched_model_is_the_last_model_flag() {
        let args = |s: &str| s.split(' ').map(str::to_string).collect::<Vec<_>>();
        assert_eq!(
            launched_model(&args("--resume x --model haiku")),
            Some("haiku")
        );
        assert_eq!(
            launched_model(&args("--model haiku --model=opus")),
            Some("opus")
        );
        assert_eq!(launched_model(&args("--resume x")), None);
        assert_eq!(launched_model(&args("--model")), None);
    }

    #[test]
    fn a_quest_escalates_once_never_past_opus_nor_over_a_human() {
        let blocked = Struggle::Blocked;
        assert_eq!(
            escalation(&quest("  Warriv: Model: haiku\n"), &blocked).as_deref(),
            Some("Escalated: sonnet, from haiku: blocked")
        );
        assert_eq!(
            escalation(&quest("  Warriv: Model: sonnet\n"), &Struggle::SentBack).as_deref(),
            Some("Escalated: opus, from sonnet: sent back by review")
        );
        assert_eq!(
            escalation(&quest("  Warriv: Model: opus\n"), &blocked),
            None
        );
        assert_eq!(escalation(&quest("  Model: haiku\n"), &blocked), None);
        assert_eq!(escalation(&quest(""), &blocked), None);
        let once = quest("  Warriv: Model: haiku\n  Escalated: sonnet, from haiku: blocked\n");
        assert_eq!(escalation(&once, &blocked), None);
        // A fix-up is a quest of its own, so it may climb from the run's
        // model, whatever the notes say by now.
        let red = Struggle::Red("cargo test".into());
        assert_eq!(
            carried(&once, "sonnet", &red).as_deref(),
            Some("Escalated: opus, from sonnet: checks red on `cargo test`")
        );
        assert_eq!(
            carried(&once, "haiku", &red).as_deref(),
            Some("Escalated: sonnet, from haiku: checks red on `cargo test`")
        );
        assert_eq!(carried(&once, DEFAULT, &red), None);
        assert_eq!(carried(&quest("  Model: haiku\n"), "haiku", &red), None);
    }

    #[test]
    fn an_outcome_line_round_trips() {
        let r = Run {
            model: "sonnet".into(),
            escalated: true,
            minutes: Some(42),
            ending: Ending::Green,
            tokens: Some(4_930_000),
        };
        assert_eq!(
            r.line(),
            "Outcome: sonnet escalated, 42m, green, 4.9M tokens"
        );
        let back = Run::read(&r.line()).unwrap();
        assert_eq!(back.tokens, Some(4_900_000));
        assert_eq!(back.minutes, Some(42));
        assert!(back.escalated);
        let bare = Run {
            tokens: Some(830_400),
            ..run(DEFAULT, Ending::SentBack)
        };
        assert_eq!(bare.line(), "Outcome: default, sent back, 830k tokens");
        assert_eq!(Run::read(&bare.line()).unwrap().tokens, Some(830_000));
        assert_eq!(
            run("haiku", Ending::Blocked).line(),
            "Outcome: haiku, blocked"
        );
        assert_eq!(Run::read("Outcome: haiku, 5m"), None);
        assert_eq!(Run::read("Outcomes: haiku, green"), None);
    }

    #[test]
    fn a_run_is_written_under_its_quest_and_escalates_nothing_there() {
        let text = "- [!] Q @q-1: which key?\n  Warriv: Model: haiku\n- [ ] Next\n";
        let out = record(text, "Q", &run("haiku", Ending::Blocked)).unwrap();
        assert_eq!(
            out,
            "- [!] Q @q-1: which key?\n  Warriv: Model: haiku\n  \
             Outcome: haiku, blocked\n- [ ] Next\n"
        );
        assert_eq!(record(text, "Gone", &run("haiku", Ending::Green)), None);
    }

    #[test]
    fn a_quest_put_back_after_a_struggle_starts_over_one_tier_up_once() {
        let text = "- [ ] Q\n  Warriv: Model: haiku\n  Outcome: haiku, blocked\n- [ ] Next\n";
        let up = starts_over(text, "Q").unwrap();
        assert_eq!(
            up,
            "- [ ] Q\n  Warriv: Model: haiku\n  Outcome: haiku, blocked\n  \
             Escalated: sonnet, from haiku: blocked\n- [ ] Next\n"
        );
        // Put back again after another struggle: said once only.
        let again = record(&up, "Q", &run("sonnet", Ending::SentBack)).unwrap();
        assert_eq!(starts_over(&again, "Q"), None);
        // A run that went well, or none at all, is no reason.
        let fine = "- [ ] Q\n  Warriv: Model: haiku\n  Outcome: haiku, conflict\n";
        assert_eq!(starts_over(fine, "Q"), None);
        assert_eq!(starts_over("- [ ] Q\n  Warriv: Model: haiku\n", "Q"), None);
    }

    #[test]
    fn only_a_held_run_ends_and_waits_do_not() {
        let old = parse(
            "- [/] A @a-1\n- [/] B @b-1\n- [/] C @c-1\n- [?] D @d-1\n- [/] E @e-1\n\
             - [?] F @f-1\n- [ ] G\n- [ ] H\n- [!] I @i-1: why\n- [?] J @j-1\n- [!] K @k-1: why\n\
             - [/] L @l-1\n- [!] M @m-1: later {on file: out.txt}\n",
        );
        // L's session died while it worked and M only waited: neither
        // starts over for a struggle.
        let new = parse(
            "- [!] A @a-1: which key?\n- [!] B @b-1: later {on file: out.txt}\n\
             - [!] C @c-1: needs it\n  After: A\n- [/] D @d-1\n- [x] E @e-1\n- [x] F @f-1\n\
             - [!] G: no run\n- [x] H\n- [ ] I\n- [ ] J\n- [!] K @k-1: handed on\n\
             - [ ] L\n- [ ] M\n",
        );
        let sb = Change::Ended(Ending::SentBack);
        let held = |lands| changes(&old, &new, lands);
        let s = |t: &str, c| (t.to_string(), c);
        assert_eq!(
            held(true),
            [
                s("A", Change::Ended(Ending::Blocked)),
                s("D", sb),
                s("I", Change::StartsOver),
                s("J", sb),
                s("J", Change::StartsOver),
            ]
        );
        assert_eq!(
            held(false),
            [
                s("A", Change::Ended(Ending::Blocked)),
                s("D", sb),
                s("E", Change::Ended(Ending::Done)),
                s("F", Change::Ended(Ending::Done)),
                s("I", Change::StartsOver),
                s("J", sb),
                s("J", Change::StartsOver),
            ]
        );
    }

    #[test]
    fn the_summary_counts_the_recent_runs_by_model() {
        assert_eq!(summary(&parse("- [x] Q\n  Model: haiku\n"), true), None);
        let log = parse(
            "- [x] A\n  Outcome: haiku, 10m, blocked, 1.0M tokens\n  \
             Outcome: sonnet escalated, 30m, green, 3.0M tokens\n\
             - [x] B\n  Outcome: haiku, 6m, green, 500k tokens\n\
             - [x] C\n  Outcome: opus, 40m, red\n  Outcome: default, done\n",
        );
        assert_eq!(
            summary(&log, true).unwrap(),
            "How the last 5 quest runs went, by the model they ran on (good: landed green, \
             or approved where nothing lands):\n\
             - haiku: 2 runs, 50% good, median 6m, median 500k tokens\n\
             - sonnet: 1 runs, 100% good, median 30m, median 3.0M tokens\n\
             - opus: 1 runs, 0% good, median 40m\n\
             - default: 1 runs, 100% good\n\
             1 of them ran after an escalation.\n"
        );
    }

    #[test]
    fn the_summary_leaves_out_runs_that_name_no_quest_model() {
        let log = parse(
            "- [x] A\n  Outcome: other, 40m, green\n  Outcome: codex, 12m, blocked\n  \
             Outcome: localai-7b, 3m, green\n",
        );
        assert_eq!(summary(&log, true), None);
        let log = parse("- [x] A\n  Outcome: other, 40m, green\n  Outcome: haiku, 5m, green\n");
        assert_eq!(
            summary(&log, true).unwrap(),
            "How the last 1 quest runs went, by the model they ran on (good: landed green, \
             or approved where nothing lands):\n\
             - haiku: 1 runs, 100% good, median 5m\n"
        );
    }

    #[test]
    fn the_summary_counts_local_runs_as_one_and_claudes_full_ids_by_name() {
        let log = parse(
            "- [x] A\n  Outcome: claude-opus-5-5, 40m, green\n  \
             Outcome: local:qwen3:14b, 12m, blocked\n\
             - [x] B\n  Outcome: local:qwen/qwen3-coder-30b escalated, 20m, green\n  \
             Outcome: local, 8m, green\n  Outcome: default, done\n  \
             Outcome: haiku, 5m, green\n  Outcome: claude-opus-5-5, 60m, red\n",
        );
        assert_eq!(
            summary(&log, true).unwrap(),
            "How the last 7 quest runs went, by the model they ran on (good: landed green, \
             or approved where nothing lands):\n\
             - local: 3 runs, 66% good, median 12m\n\
             - haiku: 1 runs, 100% good, median 5m\n\
             - claude-opus-5-5: 2 runs, 50% good, median 40m\n\
             - default: 1 runs, 100% good\n\
             1 of them ran after an escalation.\n"
        );
        // A model that only starts with the word is its own.
        assert_eq!(rung("localai-7b"), "localai-7b");
    }

    #[test]
    fn a_closed_rung_leaves_no_trace_of_local_runs_in_the_summary() {
        let log = parse("- [x] A\n  Outcome: local:m, 9m, green\n  Outcome: haiku, 5m, green\n");
        assert!(summary(&log, true).unwrap().contains("- local: 1 runs"));
        let closed = summary(&log, false).unwrap();
        assert!(!closed.contains("local"), "{closed}");
        assert!(closed.contains("last 1 quest runs"), "{closed}");
        assert_eq!(
            summary(&parse("- [x] A\n  Outcome: local:m, green\n"), false),
            None
        );
    }

    /// A log with one quest a run, each ending on `model` as said.
    fn ran(runs: &[(&str, &str)]) -> String {
        (runs.iter().enumerate())
            .map(|(i, (model, end))| format!("- [x] Q{i}\n  Outcome: {model}, {end}\n"))
            .collect()
    }

    #[test]
    fn five_recent_local_runs_with_under_half_good_close_the_rung() {
        let m = "local:gemma4:8b";
        let judged = |runs: &[(&str, &str)]| doing_badly(&parse(&ran(runs)), m);
        let (good, bad) = ((m, "green"), (m, "blocked"));
        assert_eq!(judged(&[bad; 4]), None);
        assert_eq!(
            judged(&[good, good, bad, bad, bad]).as_deref(),
            Some("only 2 of the last 5 runs on local:gemma4:8b went well")
        );
        assert_eq!(judged(&[good, good, good, bad, bad, bad]), None);
        // A conflict says nothing of the model.
        assert_eq!(judged(&[bad, bad, bad, bad, (m, "conflict")]), None);
        // Neither do Claude's runs, nor another local model's.
        assert_eq!(judged(&[("haiku", "blocked"); 6]), None);
        assert_eq!(judged(&[("local:other", "blocked"); 6]), None);
    }

    #[test]
    fn a_closed_rung_opens_again_as_other_runs_push_the_bad_ones_out() {
        let m = "local:gemma4:8b";
        let mut runs = vec![(m, "blocked"); 5];
        runs.extend(vec![("sonnet", "green"); JUDGED_AMONG - 5]);
        assert!(doing_badly(&parse(&ran(&runs)), m).is_some());
        runs.push(("sonnet", "green"));
        assert_eq!(doing_badly(&parse(&ran(&runs)), m), None);
    }

    #[test]
    fn warriv_is_told_which_local_runs_went_wrong_the_newest_first() {
        let m = "local:gemma4:8b";
        let log = parse(&ran(&[
            (m, "blocked"),
            (m, "green"),
            ("haiku", "red"),
            (m, "red"),
        ]));
        assert_eq!(
            local_troubles(&log, m).as_deref(),
            Some(
                "Its runs that went wrong lately: \"Q3\" (red), \"Q0\" (blocked). Keep work \
                 of those kinds on Claude."
            )
        );
        assert_eq!(local_troubles(&parse(&ran(&[(m, "green")])), m), None);
        let many = local_troubles(&parse(&ran(&[(m, "red"); 9])), m).unwrap();
        assert_eq!(many.matches("(red)").count(), TROUBLES_TOLD);
    }

    #[test]
    fn a_plain_local_line_is_the_humans_and_warrivs_is_not() {
        assert!(asked_local(&notes("Model: local")));
        assert!(asked_local(&notes("Warriv: Model: haiku\nModel: Local")));
        assert!(!asked_local(&notes("Warriv: Model: local")));
        assert!(!asked_local(&notes("Model: haiku\nWarriv: Model: local")));
        // The lift says why the rung was closed.
        let why = Struggle::Closed("only 1 of the last 5 runs on local:m went well".into());
        let lifted = lift_local("- [ ] Q\n  Warriv: Model: local\n", 0, "Q", &why).unwrap();
        assert!(lifted.contains("Escalated: haiku, from local: only 1 of the last 5 runs"));
    }

    #[test]
    fn a_models_size_is_read_from_its_detail() {
        assert_eq!(billions("9.7B, no tools"), Some(9.7));
        assert_eq!(billions("500M"), Some(0.5));
        assert_eq!(billions("vision"), None);
        assert_eq!(billions(""), None);
    }

    #[test]
    fn a_local_quest_that_struggles_moves_to_haiku() {
        let q = quest("  Outcome: local:qwen3:14b, 9m, blocked\n");
        assert_eq!(
            step(&q, "local", &Struggle::Blocked).as_deref(),
            Some("Escalated: haiku, from local: blocked")
        );
    }

    #[test]
    fn the_summary_keeps_to_the_newest_runs() {
        let mut text = String::from("- [x] Old\n  Outcome: opus, red\n");
        for _ in 0..RECENT {
            text.push_str("- [x] New\n  Outcome: haiku, green\n");
        }
        let s = summary(&parse(&text), true).unwrap();
        assert!(s.contains(&format!("- haiku: {RECENT} runs, 100% good")));
        assert!(!s.contains("opus"));
    }
}
