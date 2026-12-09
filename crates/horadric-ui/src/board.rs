//! What a project's tasks tile shows: its list as last read from disk, and
//! how each item reads on a row, given how the session holding it is doing.

use horadric_core::cloud;
use horadric_core::registry::Registry;
use horadric_core::tasks::{self, Mark, Mode, Ready, Task, Wait, Waits};
use horadric_core::Phase;

use crate::theme::{self, Color};

/// A project's task list and mode, as the app last read them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Board {
    pub mode: Mode,
    pub tasks: Vec<Task>,
    /// How many items the runner may hold at once, each in a worktree of
    /// its own. One outside a repository.
    pub parallel: usize,
    /// The project is a repository's main tree, so an item can get a
    /// worktree of its own, to run beside others.
    pub own_trees: bool,
    /// Warriv is on: what needs judgment wakes it before the human.
    pub orchestrator: bool,
    /// The aims at the top of the log not reached yet, in order.
    pub aims: Vec<String>,
    /// The commands blocked quests wait on that this machine has not
    /// approved, so they never run. They came with the log.
    pub unapproved: Vec<String>,
    /// The quests the cloud did not take when last tried, by title, each
    /// with why. Kept in memory by the runner, not read from the log.
    pub unsent: Vec<(String, String)>,
}

impl Board {
    /// The items the tile has a row for, by index: every one not done yet.
    /// An item with no title yet is still being written.
    pub fn shown(&self) -> Vec<usize> {
        self.tasks
            .iter()
            .enumerate()
            .filter(|(_, t)| t.mark != Mark::Done && !t.title.trim().is_empty())
            .map(|(i, _)| i)
            .collect()
    }

    /// The rows of the tile, by index, in the order they show: blocked
    /// quests first as [`tasks::by_need`] orders them, those that need the
    /// human at the top and each kind oldest first, then the rest in list
    /// order. A row stands for its task by line and title, never by its
    /// place, so the order is free to differ from the log's.
    pub fn rows(&self) -> Vec<usize> {
        let shown = self.shown();
        let mut out: Vec<usize> = tasks::by_need(&self.tasks)
            .into_iter()
            .filter(|i| shown.contains(i))
            .collect();
        out.extend(
            shown
                .into_iter()
                .filter(|&i| self.tasks[i].waits().is_none()),
        );
        out
    }

    /// What the header says about the whole list: how many are left, the
    /// same count as the rows under it. A bare number, since the header
    /// also holds the mode key and two buttons, and nothing when none are
    /// left, which the empty tile already says.
    pub fn summary(&self) -> String {
        match self.shown().len() {
            0 => String::new(),
            n => n.to_string(),
        }
    }

    /// What a blocked quest's row says on hover, as [`why`] does, except
    /// that a wait on a command this machine has not approved says so
    /// first: nothing else would tell the human why it never ends.
    pub fn why(&self, task: &Task) -> Option<String> {
        if let Some(why) = self.unsent_why(task) {
            return Some(format!("Not sent to the cloud: {why}"));
        }
        if let Some(sent) = cloud::sent_of(task) {
            if sent.id == cloud::SENDING {
                return Some(format!(
                    "Written down as being sent to the cloud {}, and no answer since. If none \
                     comes, a click asks whether it was sent.",
                    tasks::utc(sent.at)
                ));
            }
            return Some(format!(
                "Sent to the cloud {}. Its work comes back on {}.",
                tasks::utc(sent.at),
                sent.branch
            ));
        }
        match &task.wait {
            Some(Wait::Cmd(c)) if task.mark == Mark::Blocked && self.unapproved.contains(c) => {
                Some(format!(
                    "Waits on a command not approved on this machine: {c}"
                ))
            }
            _ => why(task).map(str::to_string),
        }
    }

    /// Why the cloud did not take `task` when last tried, while it still
    /// waits to be sent.
    fn unsent_why(&self, task: &Task) -> Option<&str> {
        let why = self.unsent.iter().find(|(t, _)| *t == task.title);
        why.filter(|_| cloud::wanted(task)).map(|(_, w)| w.as_str())
    }

    /// How a quest of the cloud's reads on this board, see [`cloud_row`].
    pub fn cloud_row(&self, task: &Task, now: u64) -> Option<CloudRow> {
        cloud_row(task, self.unsent_why(task).is_some(), now)
    }

    /// What the right end of a row says, as [`row_note`] does, except
    /// that a quest the cloud did not take says so: the board knows it,
    /// the log does not.
    pub fn row_note(
        &self,
        task: &Task,
        ready: &Ready,
        state: RowState,
        now: u64,
    ) -> Option<String> {
        match self.cloud_row(task, now) {
            Some(CloudRow::Unready) => Some("not ready".into()),
            _ => row_note(task, ready, state, now),
        }
    }

    /// What the mode key in the header says: the mode, and how many items
    /// run at once where the runner acts on it.
    pub fn mode_key(&self) -> String {
        if self.parallel > 1 && self.mode.runs() {
            format!("{} \u{d7}{}", self.mode.label(), self.parallel)
        } else {
            self.mode.label().into()
        }
    }
}

/// What the right end of `task`'s row says when its state's word is not
/// enough: the quest it waits for, or what a blocked item waits on.
/// `ready` is what [`horadric_core::tasks::readiness`] made of it.
pub fn note(task: &Task, ready: &Ready, now: u64) -> Option<String> {
    if matches!(task.mark, Mark::Open | Mark::Blocked) {
        if let Some(label) = ready.label() {
            return Some(label);
        }
    }
    task.wait
        .as_ref()
        .filter(|_| task.mark == Mark::Blocked)
        .map(|w| w.label(now))
}

/// How a quest marked to run in the cloud stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudRow {
    /// Open, and sent when the runner or a click gets to it.
    Waiting,
    /// Open, and the last try to send it came to nothing.
    Unready,
    /// Written down as being sent since then, the cloud's answer not yet.
    Sending(u64),
    /// Being sent since then, for [`cloud::STUCK`] or longer: the answer
    /// was lost, and a person says whether the cloud has it.
    Stuck(u64),
    /// Out since then, in Unix seconds.
    Out(u64),
    /// Out since then, for [`cloud::QUIET`] or longer, with no branch.
    Silent(u64),
    /// Its branch came back and waits for the human to review and merge.
    Landed,
}

/// How the runner asks for a review of a branch that came back, before
/// the branch's name.
const REVIEW: &str = "Review ";

/// The branch of a quest back from the cloud and not merged yet: marked
/// for the cloud, waiting on the human with nobody holding it, and asked
/// to review the very branch its notes say it was sent for.
pub fn landed_branch(task: &Task) -> Option<String> {
    let waits = task.mark == Mark::Blocked && task.wait.is_none() && task.holder.is_none();
    if !waits || !cloud::marked(task) {
        return None;
    }
    let branch = task.ask.as_deref()?.strip_prefix(REVIEW)?.trim();
    cloud::claimed(std::slice::from_ref(task))
        .into_iter()
        .find(|b| b == branch)
}

/// How `task` stands with the cloud, none for a quest that is not the
/// cloud's or is done. `unsent` says the last try to send it failed.
pub fn cloud_row(task: &Task, unsent: bool, now: u64) -> Option<CloudRow> {
    if cloud::wanted(task) {
        return Some(match unsent {
            true => CloudRow::Unready,
            false => CloudRow::Waiting,
        });
    }
    if let Some(sent) = cloud::sent_of(task) {
        // Before the silence: one being sent has no run to be silent.
        if sent.id == cloud::SENDING {
            return Some(match cloud::stuck(task, now) {
                true => CloudRow::Stuck(sent.at),
                false => CloudRow::Sending(sent.at),
            });
        }
        return Some(match now.saturating_sub(sent.at) >= cloud::QUIET {
            true => CloudRow::Silent(sent.at),
            false => CloudRow::Out(sent.at),
        });
    }
    landed_branch(task).map(|_| CloudRow::Landed)
}

/// What a click on a quest on its way to the cloud is told, as a toast's
/// title and text. It has no menu until it is stuck, and a click that does
/// nothing reads as a row that is broken.
pub fn sending_said(title: &str) -> (String, String) {
    (
        format!("Being sent to the cloud: {}", tasks::one_line(title)),
        format!(
            "Nothing to do yet. If no answer comes within {} minutes its row reads \"stuck\",              and a click then offers \"It was sent\" and \"It was not sent\".",
            cloud::STUCK / 60
        ),
    )
}

/// What the right end of a cloud quest's row says, none where the row
/// reads as any other quest's does: one that waits for another quest
/// says that first, since it is not sent before.
fn cloud_note(task: &Task, ready: &Ready, now: u64) -> Option<String> {
    match cloud_row(task, false, now)? {
        CloudRow::Waiting if *ready == Ready::Yes => Some("to the cloud".into()),
        CloudRow::Waiting | CloudRow::Unready => None,
        CloudRow::Sending(_) => Some("sending".into()),
        CloudRow::Stuck(at) => Some(format!("stuck {}", tasks::age(at, now))),
        CloudRow::Out(at) => Some(format!("in the cloud {}", tasks::age(at, now))),
        CloudRow::Silent(at) => Some(format!("silent {}", tasks::age(at, now))),
        CloudRow::Landed => Some(match task.since {
            Some(since) => format!("review {}", tasks::age(since, now)),
            None => "review".into(),
        }),
    }
}

/// What the right end of a row says, given how it reads: [`note`], and
/// for a blocked quest that says since when, how long it has waited, so a
/// question left standing for days shows it.
pub fn row_note(task: &Task, ready: &Ready, state: RowState, now: u64) -> Option<String> {
    if let Some(said) = cloud_note(task, ready, now) {
        return Some(said);
    }
    let base = note(task, ready, now);
    let age = task
        .since
        .filter(|_| task.mark == Mark::Blocked)
        .map(|s| tasks::age(s, now));
    match (base, age) {
        (Some(b), Some(a)) => Some(format!("{b}, {a}")),
        (None, Some(a)) if state.label().is_empty() => Some(a),
        (None, Some(a)) => Some(format!("{} {a}", state.label())),
        (b, None) => b,
    }
}

/// What a blocked quest's row says on hover beside its title: what the
/// human would do when it waits on them, else why it is blocked.
pub fn why(task: &Task) -> Option<&str> {
    if task.mark != Mark::Blocked {
        return None;
    }
    let ask = task
        .ask
        .as_deref()
        .filter(|_| task.waits() == Some(Waits::Human));
    ask.or(task.reason.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// How a row reads once what the quest waits for in the log is known: an
/// open or blocked one that waits for another quest reads `After`, one
/// that names a quest nobody can finish reads `Tangled`.
pub fn gated(state: RowState, ready: &Ready) -> RowState {
    match (state, ready) {
        (RowState::Open | RowState::Waits, Ready::Yes) => state,
        (RowState::Open | RowState::Waits, r) if r.tangled() => RowState::Tangled,
        (RowState::Open | RowState::Waits, _) => RowState::After,
        _ => state,
    }
}

/// The ink of the quests tile's Warriv line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ink {
    /// Asleep or resting.
    Quiet,
    /// Awake, in the working colour.
    Working,
    /// Warriv drives the project, in gold whatever it is about.
    Drives,
}

/// How a row reads when Warriv has its quest: one that would be blocked
/// or tangled needs nobody but Warriv yet, so it is not red.
pub fn with_warriv(state: RowState, has: bool) -> RowState {
    match state {
        RowState::Blocked | RowState::Tangled if has => RowState::Warriv,
        _ => state,
    }
}

/// How an item reads on its row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowState {
    Open,
    /// Its session is at it.
    Working,
    /// Its session stopped without saying the item is done: it asks
    /// something, or waits on a permission.
    Asks,
    /// Its session is paused, after a restart or a crash.
    Paused,
    /// Its session no longer exists. A click starts the item again.
    Gone,
    Review,
    /// Its agent can not go on without the human.
    Blocked,
    /// Blocked on something the runner checks, and goes on by itself once
    /// that holds.
    Waits,
    /// Waits for another quest in the log to be done, and starts, or goes
    /// on, by itself then.
    After,
    /// Names a quest that is not there, several that are, or itself by a
    /// chain: no quest finishing frees it, so it needs the human.
    Tangled,
    /// Blocked or tangled, and Warriv is at it before the human hears.
    Warriv,
    /// Sent to the cloud, which is at it or silent.
    Cloud,
    /// Back from the cloud as a branch the human reviews and merges.
    Landed,
    /// Left as being sent to the cloud with no answer: only the human can
    /// say whether the cloud has it.
    Stuck,
}

/// How `task` reads now, from its holder's phase among the sessions in
/// `r`.
pub fn state_in(task: &Task, r: &Registry) -> RowState {
    let holder = task.holder.as_deref().and_then(|h| r.get(h));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    stuck_at(row_state(task, holder.map(|s| &s.phase)), task, now)
}

/// How a row reads once the clock is known: a quest of the cloud's that
/// has been sending for too long is stuck, which no line of the log says.
pub fn stuck_at(state: RowState, task: &Task, now: u64) -> RowState {
    match state == RowState::Cloud && cloud::stuck(task, now) {
        true => RowState::Stuck,
        false => state,
    }
}

/// How `task` reads, given the phase of the session that holds it, none
/// when that session is gone.
pub fn row_state(task: &Task, holder: Option<&Phase>) -> RowState {
    // Before the mark: both are blocked lines, and neither is blocked.
    if cloud::sent_of(task).is_some() {
        return RowState::Cloud;
    }
    if landed_branch(task).is_some() {
        return RowState::Landed;
    }
    match task.mark {
        Mark::Open | Mark::Done => RowState::Open,
        Mark::Review => RowState::Review,
        Mark::Blocked if task.wait.is_some() => RowState::Waits,
        Mark::Blocked => RowState::Blocked,
        Mark::Working => match holder {
            None | Some(Phase::Ended) => RowState::Gone,
            Some(Phase::Paused) => RowState::Paused,
            Some(Phase::Working | Phase::Idle) => RowState::Working,
            Some(Phase::Waiting(_) | Phase::Done) => RowState::Asks,
        },
    }
}

impl RowState {
    /// What the right end of the row says. Nothing for an open item.
    pub fn label(self) -> &'static str {
        match self {
            RowState::Open => "",
            RowState::Working => "working",
            RowState::Asks => "asks you",
            RowState::Paused => "paused",
            RowState::Gone => "session gone",
            RowState::Review => "review",
            RowState::Blocked => "blocked",
            RowState::Waits => "waits",
            RowState::After => "after",
            RowState::Tangled => "tangled",
            RowState::Warriv => "Warriv",
            RowState::Cloud => "in the cloud",
            RowState::Landed => "review",
            RowState::Stuck => "stuck",
        }
    }

    /// The glyph at the row's left, in Segoe Fluent Icons.
    pub fn icon(self) -> char {
        match self {
            RowState::Open => '\u{E739}',
            RowState::Working => '\u{E768}',
            RowState::Asks => '\u{E9CE}',
            RowState::Paused => '\u{E769}',
            RowState::Gone => '\u{E711}',
            RowState::Review => '\u{E73E}',
            RowState::Blocked => '\u{E7BA}',
            RowState::Waits | RowState::After => '\u{E823}',
            RowState::Tangled | RowState::Stuck => '\u{E7BA}',
            RowState::Warriv => '\u{E99A}',
            RowState::Cloud => theme::BACKGROUND_ICON,
            RowState::Landed => '\u{E73E}',
        }
    }

    /// The colour of the glyph and the label: the same colours a session's
    /// lamp burns in, so a row and its session's tile agree.
    pub fn color(self) -> Color {
        match self {
            RowState::Open | RowState::After => theme::text_dim(),
            RowState::Working | RowState::Warriv | RowState::Cloud => theme::working(),
            RowState::Asks | RowState::Review | RowState::Landed => theme::waiting(),
            RowState::Blocked | RowState::Tangled | RowState::Stuck => theme::error(),
            RowState::Paused | RowState::Gone | RowState::Waits => theme::idle(),
        }
    }

    /// The row waits on the human, so it lights up.
    pub fn needs_you(self) -> bool {
        matches!(
            self,
            RowState::Asks
                | RowState::Review
                | RowState::Blocked
                | RowState::Gone
                | RowState::Tangled
                | RowState::Landed
                | RowState::Stuck
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horadric_core::tasks::parse;
    use horadric_core::WaitReason;

    fn board(text: &str) -> Board {
        Board {
            mode: Mode::Manual,
            tasks: parse(text),
            parallel: 1,
            own_trees: false,
            orchestrator: false,
            aims: Vec::new(),
            unapproved: Vec::new(),
            unsent: Vec::new(),
        }
    }

    const CLOUD: &str = "- [ ] Fix the login\n\
        \x20 Runs: cloud\n\
        - [ ] Write the notes\n\
        \x20 Runs: cloud\n\
        \x20 After: Fix the login\n\
        - [ ] Tidy the footer\n";

    fn sent() -> cloud::Sent {
        cloud::Sent {
            id: "trig_01EXAMPLE".into(),
            at: tasks::parse_utc("2026-12-09T10:00Z").unwrap(),
            branch: "claude/fix-the-login".into(),
        }
    }

    fn out() -> String {
        cloud::send_line(CLOUD, 0, "Fix the login", &sent()).unwrap()
    }

    /// As the runner writes a quest whose branch came back.
    fn landed() -> String {
        let line = "- [!] Fix the login {you: Review claude/fix-the-login} \
                    {since: 2026-12-09T11:00Z}";
        tasks::replace_line(&out(), 0, line).unwrap()
    }

    #[test]
    fn a_cloud_quest_reads_as_where_it_stands() {
        let at = sent().at;
        let row = |text: &str, i: usize, now| cloud_row(&parse(text)[i], false, now);
        assert_eq!(row(CLOUD, 0, at), Some(CloudRow::Waiting));
        assert_eq!(cloud_row(&parse(CLOUD)[0], true, at), Some(CloudRow::Unready));
        assert_eq!(row(CLOUD, 2, at), None);
        assert_eq!(row(&out(), 0, at + 60), Some(CloudRow::Out(at)));
        let quiet = at + cloud::QUIET;
        assert_eq!(row(&out(), 0, quiet - 1), Some(CloudRow::Out(at)));
        assert_eq!(row(&out(), 0, quiet), Some(CloudRow::Silent(at)));
        assert_eq!(row(&landed(), 0, quiet), Some(CloudRow::Landed));
        // Merged and done, or taken back, it is no cloud row any more.
        assert_eq!(row(&landed().replace("[!]", "[x]"), 0, at), None);
        let back = cloud::take_back(&out(), 0, "Fix the login").unwrap();
        assert_eq!(row(&back, 0, at), None);
        // A failed try says nothing of a quest that is out by now.
        assert_eq!(cloud_row(&parse(&out())[0], true, at), Some(CloudRow::Out(at)));
    }

    #[test]
    fn a_quest_left_as_being_sent_reads_stuck_and_needs_the_human() {
        let at = sent().at;
        let text = cloud::sending_line(CLOUD, 0, "Fix the login", &sent().branch, at).unwrap();
        let list = parse(&text);
        let t = &list[0];
        let late = at + cloud::STUCK;
        assert_eq!(cloud_row(t, false, at + 60), Some(CloudRow::Sending(at)));
        assert_eq!(cloud_row(t, false, late), Some(CloudRow::Stuck(at)));
        // However long, it is never silent: it has no run to hear from.
        assert_eq!(cloud_row(t, false, at + cloud::QUIET), Some(CloudRow::Stuck(at)));
        let state = row_state(t, None);
        assert_eq!(state, RowState::Cloud);
        assert_eq!(stuck_at(state, t, late - 1), RowState::Cloud);
        assert_eq!(stuck_at(state, t, late), RowState::Stuck);
        assert_eq!(
            row_note(t, &Ready::Yes, RowState::Cloud, at + 60).as_deref(),
            Some("sending")
        );
        // A click before it is stuck is told what the row will offer.
        let (title, said) = sending_said("Fix the login");
        assert_eq!(title, "Being sent to the cloud: Fix the login");
        assert!(said.contains("within 10 minutes") && said.contains("\"stuck\""));
        assert!(said.contains("\"It was sent\"") && said.contains("\"It was not sent\""));
        assert_eq!(
            row_note(t, &Ready::Yes, RowState::Stuck, at + 3600).as_deref(),
            Some("stuck 1h")
        );
        assert!(RowState::Stuck.needs_you());
        assert_eq!(RowState::Stuck.label(), "stuck");
        assert_eq!(RowState::Stuck.color(), RowState::Blocked.color());
        // One that is out is never stuck, and neither is any other row.
        let out = parse(&out());
        assert_eq!(stuck_at(RowState::Cloud, &out[0], at + cloud::QUIET), RowState::Cloud);
        assert_eq!(stuck_at(RowState::Open, t, late), RowState::Open);
        assert!(board(&text).why(t).unwrap().starts_with("Written down as being sent"));
    }

    #[test]
    fn only_the_asked_review_of_its_own_branch_reads_as_landed() {
        let branch = |text: &str| landed_branch(&parse(text)[0]);
        assert_eq!(branch(&landed()).as_deref(), Some("claude/fix-the-login"));
        assert_eq!(branch(&out()), None);
        assert_eq!(branch(CLOUD), None);
        // Another branch, another ask, or a session holding it: not it.
        assert_eq!(branch(&landed().replace("Review claude/fix", "Review claude/mix")), None);
        assert_eq!(branch(&landed().replace("{you: Review", "{you: Merge")), None);
        assert_eq!(branch("- [!] A @a-1: why {you: Review claude/a}\n  Runs: cloud\n"), None);
    }

    #[test]
    fn a_cloud_row_says_where_it_is_and_since_when() {
        let at = sent().at;
        let said = |text: &str, i: usize, now| {
            let list = parse(text);
            let ready = tasks::readiness(&list);
            let state = gated(row_state(&list[i], None), &ready[i]);
            (state, row_note(&list[i], &ready[i], state, now))
        };
        assert_eq!(said(CLOUD, 0, at), (RowState::Open, Some("to the cloud".into())));
        // What waits for another quest says that, as any quest does.
        assert_eq!(said(CLOUD, 1, at), (RowState::After, Some("after Fix the login".into())));
        assert_eq!(said(CLOUD, 2, at), (RowState::Open, None));
        assert_eq!(
            said(&out(), 0, at + 2 * 3600),
            (RowState::Cloud, Some("in the cloud 2h".into()))
        );
        assert_eq!(
            said(&out(), 0, at + 7 * 3600),
            (RowState::Cloud, Some("silent 7h".into()))
        );
        assert_eq!(
            said(&landed(), 0, at + 3 * 3600),
            (RowState::Landed, Some("review 2h".into()))
        );
        assert!(RowState::Landed.needs_you() && !RowState::Cloud.needs_you());
        // No approve button: approving would skip the merge.
        assert_ne!(RowState::Landed, RowState::Review);
        assert_eq!(RowState::Cloud.color(), RowState::Working.color());
        assert_eq!(RowState::Landed.color(), RowState::Review.color());
    }

    #[test]
    fn a_quest_the_cloud_did_not_take_says_why_until_it_is_sent() {
        let mut b = board(CLOUD);
        b.unsent = vec![("Fix the login".into(), "Push first.".into())];
        let ready = tasks::readiness(&b.tasks);
        let t = &b.tasks[0];
        assert_eq!(
            b.row_note(t, &ready[0], RowState::Open, 0).as_deref(),
            Some("not ready")
        );
        assert_eq!(b.why(t).as_deref(), Some("Not sent to the cloud: Push first."));
        assert_eq!(b.row_note(&b.tasks[2], &ready[2], RowState::Open, 0), None);
        assert_eq!(b.why(&b.tasks[2]), None);
        // Sent since, the old reason is not said of it.
        let mut b = board(&out());
        b.unsent = vec![("Fix the login".into(), "Push first.".into())];
        let at = sent().at;
        assert_eq!(
            b.row_note(&b.tasks[0], &Ready::Yes, RowState::Cloud, at + 3600).as_deref(),
            Some("in the cloud 1h")
        );
        assert_eq!(
            b.why(&b.tasks[0]).as_deref(),
            Some("Sent to the cloud 2026-12-09T10:00Z. Its work comes back on claude/fix-the-login.")
        );
    }

    #[test]
    fn done_and_unnamed_items_get_no_row() {
        let b = board("- [x] A\n- [ ]\n- [/] B @b-1\n- [ ] C\n");
        assert_eq!(b.shown(), [2, 3]);
        assert_eq!(b.summary(), "2");
        assert_eq!(board("- [x] A\n").summary(), "");
        assert_eq!(board("- [ ] A\n- [ ] B\n").summary(), "2");
        assert_eq!(board("").summary(), "");
    }

    #[test]
    fn blocked_rows_come_first_those_that_need_you_at_the_top_oldest_first() {
        let b = board(concat!(
            "- [ ] Open
",
            "- [!] Late @a-1: why {since: 2026-10-20T00:00Z}
",
            "- [/] Doing @b-1
",
            "- [!] Timed @c-1: later {until: 2027-01-01T00:00Z}
",
            "- [x] Done
",
            "- [!] Early @d-1: why {since: 2026-10-01T00:00Z}
",
            "- [?] Look @e-1
",
        ));
        assert_eq!(b.rows(), [5, 1, 3, 0, 2, 6]);
        // The same rows as the header counts, only in another order.
        let mut sorted = b.rows();
        sorted.sort();
        assert_eq!(sorted, b.shown());
        assert_eq!(
            board(
                "- [ ] A
- [ ] B
"
            )
            .rows(),
            [0, 1]
        );
    }

    #[test]
    fn a_blocked_row_says_how_long_it_has_waited() {
        let t = &parse(
            "- [!] A @a-1: why {since: 2026-10-01T00:00Z}
",
        )[0];
        let since = t.since.unwrap();
        let now = since + 3 * 86_400 + 5;
        let blocked = RowState::Blocked;
        assert_eq!(
            row_note(t, &Ready::Yes, blocked, now).as_deref(),
            Some("blocked 3d")
        );
        assert_eq!(
            row_note(t, &Ready::Yes, RowState::Warriv, now).as_deref(),
            Some("Warriv 3d")
        );
        let t = &parse(
            "- [!] A @a-1: why {on outside: a reply} {since: 2026-10-01T00:00Z}
",
        )[0];
        assert_eq!(
            row_note(t, &Ready::Yes, RowState::Waits, since + 7200).as_deref(),
            Some("on a reply, 2h")
        );
        // A line from before blocked lines had a time reads as it did.
        let t = &parse(
            "- [!] A @a-1: why
",
        )[0];
        assert_eq!(row_note(t, &Ready::Yes, blocked, now), None);
        let t = &parse(
            "- [ ] A
",
        )[0];
        assert_eq!(row_note(t, &Ready::Yes, RowState::Open, now), None);
    }

    #[test]
    fn a_blocked_row_tells_what_you_would_do_else_why() {
        let t = parse(concat!(
            "- [!] A @a-1: a long why {you: Pick a name}
",
            "- [!] B @b-1: just why
",
            "- [!] C @c-1: later {you: Not this} {until: 2027-01-01T00:00Z}
",
            "- [/] D @d-1
",
        ));
        assert_eq!(why(&t[0]), Some("Pick a name"));
        assert_eq!(why(&t[1]), Some("just why"));
        assert_eq!(why(&t[2]), Some("later"));
        assert_eq!(why(&t[3]), None);
    }

    #[test]
    fn the_mode_key_says_how_many_run_at_once_when_the_runner_runs() {
        let mut b = board("- [ ] A\n");
        b.parallel = 3;
        assert_eq!(b.mode_key(), "Manual");
        b.mode = Mode::Auto;
        assert_eq!(b.mode_key(), "Auto \u{d7}3");
        b.parallel = 1;
        assert_eq!(b.mode_key(), "Auto");
    }

    #[test]
    fn an_item_in_hand_reads_as_its_session_is_doing() {
        let t = &parse("- [/] A @a-1\n")[0];
        assert_eq!(row_state(t, Some(&Phase::Working)), RowState::Working);
        assert_eq!(row_state(t, Some(&Phase::Idle)), RowState::Working);
        assert_eq!(row_state(t, Some(&Phase::Done)), RowState::Asks);
        let permission = Phase::Waiting(WaitReason::Permission);
        assert_eq!(row_state(t, Some(&permission)), RowState::Asks);
        assert_eq!(row_state(t, Some(&Phase::Paused)), RowState::Paused);
        assert_eq!(row_state(t, Some(&Phase::Ended)), RowState::Gone);
        assert_eq!(row_state(t, None), RowState::Gone);
    }

    #[test]
    fn a_blocked_item_that_waits_on_a_check_says_on_what_and_does_not_call_you() {
        let t = &parse("- [!] A @a-1: later {on quest: Build it}\n")[0];
        assert_eq!(row_state(t, Some(&Phase::Done)), RowState::Waits);
        assert!(!RowState::Waits.needs_you());
        let ready = horadric_core::tasks::readiness(std::slice::from_ref(t));
        assert_eq!(note(t, &ready[0], 0).as_deref(), Some("no quest Build it"));
        assert_eq!(note(t, &Ready::Yes, 0).as_deref(), Some("after Build it"));
        let t = &parse("- [!] A @a-1: why\n")[0];
        assert_eq!(row_state(t, None), RowState::Blocked);
        assert_eq!(note(t, &Ready::Yes, 0), None);
    }

    #[test]
    fn a_quest_that_waits_for_another_reads_after_it_dim_and_calls_nobody() {
        let t = parse(
            "- [ ] A\n- [ ] B\n  After: A\n- [!] C @c-1: needs A {after}\n  After: A\n- [ ] D\n  After: Typo\n",
        );
        let r = horadric_core::tasks::readiness(&t);
        let rows: Vec<RowState> = (0..4)
            .map(|i| gated(row_state(&t[i], None), &r[i]))
            .collect();
        assert_eq!(
            rows,
            [
                RowState::Open,
                RowState::After,
                RowState::After,
                RowState::Tangled
            ]
        );
        assert_eq!(note(&t[1], &r[1], 0).as_deref(), Some("after A"));
        assert_eq!(note(&t[2], &r[2], 0).as_deref(), Some("after A"));
        assert_eq!(note(&t[3], &r[3], 0).as_deref(), Some("no quest Typo"));
        assert!(!RowState::After.needs_you() && RowState::Tangled.needs_you());
        assert_eq!(RowState::After.color(), RowState::Open.color());
        // Work in hand reads as it is doing, whatever its After: lines say.
        assert_eq!(
            gated(RowState::Working, &Ready::After("A".into())),
            RowState::Working
        );
    }

    #[test]
    fn review_and_blocked_read_the_same_whatever_the_session_does() {
        let t = parse("- [?] A @a-1\n- [!] B @b-1: why\n- [ ] C\n");
        assert_eq!(row_state(&t[0], None), RowState::Review);
        assert_eq!(row_state(&t[1], Some(&Phase::Working)), RowState::Blocked);
        assert_eq!(row_state(&t[2], None), RowState::Open);
        assert!(RowState::Review.needs_you() && !RowState::Working.needs_you());
        assert_eq!(RowState::Open.label(), "");
    }

    #[test]
    fn a_quest_warriv_has_is_not_red_until_it_hands_it_on() {
        for s in [RowState::Blocked, RowState::Tangled] {
            assert_eq!(with_warriv(s, true), RowState::Warriv);
            assert_eq!(with_warriv(s, false), s);
        }
        // What Warriv can not settle anyway reads as it did.
        for s in [
            RowState::Asks,
            RowState::Waits,
            RowState::After,
            RowState::Review,
        ] {
            assert_eq!(with_warriv(s, true), s);
        }
        assert!(!RowState::Warriv.needs_you());
        assert_ne!(RowState::Warriv.color(), RowState::Blocked.color());
    }

    #[test]
    fn with_no_sessions_every_held_item_is_gone() {
        let r = Registry::default();
        // B's holder is a batch of tombs, from before they were removed.
        let t = parse("- [/] A @a-1\n- [/] B @b-1.x3\n");
        assert_eq!(state_in(&t[0], &r), RowState::Gone);
        assert_eq!(state_in(&t[1], &r), RowState::Gone);
    }
}
