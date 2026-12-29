//! A single agent session and the state machine that drives it.

use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ask::Ask;
use crate::diff::Diff;
use crate::event::{HookEvent, ModAgent};
use crate::prompts::{Prompt, Prompts};
use crate::rarity::{self, Loot, Rarity};
use crate::runeword::Runeword;
use crate::title::Title;
use crate::usage::{pretty_id, Status};
use crate::worktree::Worktree;

/// Why a session is waiting on the human.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WaitReason {
    /// A tool call needs approval.
    Permission,
    /// Claude asked a question or the prompt has sat idle.
    Input,
    /// An MCP server or the CLI opened a dialog.
    Dialog,
    /// The turn failed and will not continue on its own.
    Error(String),
}

/// The three states a tile shows, plus the bookends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Phase {
    /// Session started, no prompt sent yet.
    Idle,
    /// Claude is doing something.
    Working,
    /// Claude is blocked on the human. This is the one that lights up.
    Waiting(WaitReason),
    /// The turn finished. The human has not looked yet.
    Done,
    /// The CLI exited.
    Ended,
    /// Brought back from disk after Horadric restarted, or left behind by a
    /// crash. No process runs; clicking the tile resumes the conversation.
    Paused,
}

impl Phase {
    /// Short label for a tile or a table cell.
    pub fn label(&self) -> &'static str {
        match self {
            Phase::Idle => "idle",
            Phase::Working => "working",
            Phase::Waiting(WaitReason::Permission) => "permission",
            Phase::Waiting(WaitReason::Input) => "question",
            Phase::Waiting(WaitReason::Dialog) => "dialog",
            Phase::Waiting(WaitReason::Error(_)) => "error",
            Phase::Done => "done",
            Phase::Ended => "ended",
            Phase::Paused => "paused",
        }
    }

    pub fn is_waiting(&self) -> bool {
        matches!(self, Phase::Waiting(_))
    }

    /// Waits on an answer from the human, not on an error to be dealt with.
    pub fn asks(&self) -> bool {
        self.is_waiting() && !matches!(self, Phase::Waiting(WaitReason::Error(_)))
    }

    /// Claude is in the middle of a turn, so stopping it now would cut the
    /// turn short. A session waiting on you is not: it resumes to the same
    /// question.
    pub fn mid_turn(&self) -> bool {
        matches!(self, Phase::Working)
    }
}

/// The `StopFailure` error Claude Code gives when a usage limit refuses a
/// turn.
pub const RATE_LIMIT: &str = "rate_limit";

/// The internal kind for a request refused by Anthropic's real time cyber
/// safeguard. The API gives no clean kind for it, so Horadric assigns this
/// one once [`is_safeguard`] recognises the refusal.
pub const SAFEGUARD: &str = "safeguard";

/// Whether an API refusal is the cyber safeguard. The classifier runs
/// server side and the API returns an `invalid_request`, so the only tell
/// is the `[cyber]` marker the CLI leaves in the human facing message.
pub fn is_safeguard(kind: &str, text: &str) -> bool {
    kind == "invalid_request" && text.contains("[cyber]")
}

/// A safeguard refusal kept for the runner (and a later appeal) to read:
/// the whole error text, and any ids parsed out of it. No dedicated id
/// field is promised, the payload may hold none, so `ids` is best effort.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafeguardRefusal {
    pub text: String,
    pub ids: Vec<String>,
}

impl SafeguardRefusal {
    /// Keeps the whole text and the `req_` / `msg_` ids found in it.
    pub fn from_text(text: &str) -> SafeguardRefusal {
        SafeguardRefusal {
            text: text.to_string(),
            ids: safeguard_ids(text),
        }
    }
}

/// The `req_...` and `msg_...` ids an appeal needs, pulled out of a
/// safeguard refusal's text in the order they appear. Best effort: a
/// refusal that carries none gives an empty list.
pub fn safeguard_ids(text: &str) -> Vec<String> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|w| w.starts_with("req_") || w.starts_with("msg_"))
        .filter(|w| w.len() > 4)
        .map(str::to_string)
        .collect()
}

/// How a turn failed on a session a model server answers. None of
/// Claude's limits, logins or services are in it, so the kinds are its
/// own: its tile never says them, and no account is switched for it.
pub const LOCAL_BUSY: &str = "local_busy";
pub const LOCAL_REFUSED: &str = "local_refused";
pub const LOCAL_DOWN: &str = "local_down";

/// The `StopFailure` kind `kind` is on a session a model server answers.
pub fn local_failure(kind: &str) -> &str {
    match kind {
        RATE_LIMIT | "overloaded" => LOCAL_BUSY,
        "authentication_failed" | "oauth_org_not_allowed" | "account_on_hold" => LOCAL_REFUSED,
        "server_error" | "billing_error" | "cloud_credential_error" => LOCAL_DOWN,
        other => other,
    }
}

/// A `StopFailure` kind in words a tile can say, where the kind tells the
/// human what to do or what to wait for. None for a kind that says no
/// more than "it failed".
pub fn failure_words(kind: &str) -> Option<&'static str> {
    Some(match kind {
        RATE_LIMIT => "rate limit",
        LOCAL_BUSY => "local server busy",
        LOCAL_REFUSED => "local server refused the token",
        LOCAL_DOWN => "local server is not answering",
        SAFEGUARD => "safeguard refused",
        "authentication_failed" => "sign in again",
        "oauth_org_not_allowed" => "organisation not allowed",
        "account_on_hold" => "account on hold",
        "billing_error" => "billing problem",
        "server_error" => "server error",
        "cloud_credential_error" => "cloud credentials refused",
        "model_not_found" => "model not found",
        "max_output_tokens" => "reply too long",
        _ => return None,
    })
}

/// The session's task list, as `TaskCreated` and `TaskCompleted` told of
/// it: enough to say how far it has got.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Tasks {
    open: Vec<String>,
    done: Vec<String>,
}

impl Tasks {
    fn hear(&mut self, event: &HookEvent) {
        let Some(id) = event.task_id.as_deref().filter(|id| !id.is_empty()) else {
            return;
        };
        match event.hook_event_name.as_str() {
            "TaskCreated" => {
                // A new list may count from one again.
                self.done.retain(|t| t != id);
                if !self.open.iter().any(|t| t == id) {
                    self.open.push(id.to_string());
                }
            }
            "TaskCompleted" => {
                self.open.retain(|t| t != id);
                if !self.done.iter().any(|t| t == id) {
                    self.done.push(id.to_string());
                }
            }
            _ => {}
        }
    }

    /// Tasks made and not yet completed.
    pub fn open(&self) -> usize {
        self.open.len()
    }

    pub fn done(&self) -> usize {
        self.done.len()
    }

    /// "2 of 5 tasks", or None without a list.
    pub fn line(&self) -> Option<String> {
        let all = self.open.len() + self.done.len();
        (all > 0).then(|| format!("{} of {all} tasks", self.done.len()))
    }
}

/// One running (or finished) agent session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Session {
    /// Horadric's id. Set by Horadric when it spawns the CLI and carried back in
    /// every hook via the environment.
    pub id: String,
    /// A name a human can recognise at tile size: the one given with
    /// `--name`, or the folder's. What a tile shows is [`Session::label`].
    pub name: String,
    /// What Claude Code calls the conversation, once it has said.
    #[serde(default)]
    pub title: Option<Title>,
    /// The human named it in Horadric, so `name` beats Claude's title until
    /// a `/rename` says otherwise.
    #[serde(default)]
    pub renamed: bool,
    /// Claude's own session id, from the latest hook that carried one. It
    /// changes on `/clear`, and it is what `claude --resume` takes.
    pub claude_session_id: Option<String>,
    /// True once a prompt was sent. Before that Claude has written no
    /// transcript, and there is nothing to resume.
    #[serde(default)]
    pub prompted: bool,
    pub cwd: String,
    /// A plain shell rather than an agent: no hooks, so its phase stays
    /// put, and what the tile says comes from the terminal's title.
    #[serde(default)]
    pub shell: bool,
    /// The host a shell is `ssh` to, which makes it an SSH terminal.
    #[serde(default)]
    pub ssh: Option<String>,
    /// The git worktree of its own the session works in, if it has one.
    #[serde(default)]
    pub worktree: Option<Worktree>,
    /// The short id of a Claude Code background session, which the daemon
    /// runs and a click attaches to. Such a tile is never saved or resumed:
    /// the daemon keeps the session, and a resume would be a second copy.
    #[serde(default)]
    pub background: Option<String>,
    /// What its worktree has changed, as last counted. Counted again after
    /// the agent does something, so it is not saved.
    #[serde(skip)]
    pub diff: Option<Diff>,
    /// What it changed, tested and landed, for the colour of its name.
    #[serde(default)]
    pub loot: Loot,
    /// The runeword it was given, and how far it has got. Saved, so a
    /// restart goes on with it.
    #[serde(default)]
    pub runeword: Option<Runeword>,
    /// What answers it, Claude or a model server. Chosen when it starts
    /// and kept through every save and restart, see
    /// [`crate::saved::SavedSession::backend`].
    #[serde(default, skip_serializing_if = "crate::backend::Backend::is_claude")]
    pub backend: crate::backend::Backend,
    pub phase: Phase,
    /// The turn it finished has not been looked at yet: unidentified, as
    /// Diablo drops an item until you identify it. Set when a turn ends,
    /// cleared by [`Session::identify`] when its pane has the keyboard on
    /// the stage in front, or by the next phase. Like the phase, it is not
    /// saved.
    #[serde(skip)]
    pub unseen: bool,
    /// When the current phase began. The tile's age line counts from here.
    pub since: SystemTime,
    /// The last thing worth showing: a tool name, a question, a final message.
    pub last_line: String,
    /// The whole of the last turn's final message, for Warriv to read what
    /// a session that stopped asks. Heard again at the next stop, so not
    /// saved.
    #[serde(skip)]
    pub last_turn: Option<String>,
    pub created: SystemTime,
    /// What the status line last heard: the model and how full the
    /// context is. Gone with the process, so never saved.
    #[serde(skip)]
    pub status: Option<Status>,
    /// What its latest turns spent, from OpenTelemetry. In memory only.
    #[serde(skip)]
    pub turns: crate::usage::Turns,
    /// The tool the turn is in, from the last tool event, until the turn
    /// ends. Only for the tile's icon, so it is not saved.
    #[serde(skip)]
    pub tool: Option<String>,
    /// The tool a permission prompt asks about, while the session waits
    /// on it. A phase is not saved, so neither is this.
    #[serde(skip)]
    pub waits_on: Option<String>,
    /// What it asks while it waits, for a phone to show and answer. Gone
    /// when the phase moves on.
    #[serde(skip)]
    pub ask: Option<Ask>,
    /// When the agent last did something, newest last, going back at most
    /// [`ACTIVITY_SPAN`]. The tile draws it as a trace of the last minutes.
    #[serde(skip)]
    pub activity: Vec<SystemTime>,
    /// The subagents heard from in this turn, by id, and when each was
    /// last heard. For the sparks round the tile's lamp, so not saved.
    #[serde(skip)]
    pub agents: Vec<(String, SystemTime)>,
    /// The type of each subagent the mod saw start, by id.
    #[serde(skip)]
    pub agent_types: Vec<(String, String)>,
    /// The whole roster as the mod last reported it. Where it is present
    /// it says when a subagent ends, so the quiet guess is only the
    /// fallback. It outlives the turn: a background subagent works on
    /// after the primary's Stop, until its report wakes Claude again.
    #[serde(skip)]
    pub roster: Option<Vec<ModAgent>>,
    /// What its `horadric heavy` last said while waiting for a slot, and
    /// when. See [`Session::queued_line`].
    #[serde(skip)]
    pub heavy: Option<(crate::heavy::Queued, SystemTime)>,
    /// When the session last sent any event, a subagent's included: a
    /// roster that long unheard is not believed, see [`ROSTER_STALE`].
    #[serde(skip)]
    pub heard_at: Option<SystemTime>,
    /// For a headless session, the agents its stream says work in the
    /// background, by id with their type: what the tile goes by where the
    /// mod's roster says nothing.
    #[serde(skip)]
    pub stream_agents: Option<Vec<(String, String)>>,
    /// The background shells its stream says run and that end by
    /// themselves, a build or a test run, by task id.
    #[serde(skip)]
    pub stream_builds: Vec<String>,
    /// Its hirelings, each kept whole, and the main loop's tools this
    /// turn: the retinue and the war table.
    #[serde(skip)]
    pub band: crate::hireling::Band,
    /// When the last prompt went in. Anything typed into the terminal
    /// after it may still sit in the prompt box as a draft.
    #[serde(skip)]
    pub prompted_at: Option<SystemTime>,
    /// The whole of the last prompt, for Warriv to hear the human's
    /// answer to a question it handed on. Gone with the process.
    #[serde(skip)]
    pub last_prompt: Option<String>,
    /// When a hook from the agent itself was last heard. None for a shell,
    /// or an agent that has no hooks, whose phase comes from what the
    /// program says with OSC 7501 instead.
    #[serde(skip)]
    pub hooked: Option<SystemTime>,
    /// What the program last said with OSC 7501, and since when.
    #[serde(skip)]
    pub program: Option<Heard>,
    /// The brother it runs on, for a session of another PC's. Never saved
    /// and never served on: the brother itself serves it.
    #[serde(skip)]
    pub brother: Option<crate::afar::OnBrother>,
    /// When it ended, Unix seconds, for a bot's tile that is a finished
    /// round (`rounds::finished`). The bot tells it again, so not saved.
    #[serde(skip)]
    pub round: Option<u64>,
    /// How far its task list has got. Gone with the process.
    #[serde(skip)]
    pub tasks: Tasks,
    /// The id of the model a switch last left it on, from
    /// `PostModelSwitch`. None until one is heard: the status line names
    /// the model before that.
    #[serde(skip)]
    pub model: Option<String>,
    /// The id of the model the agent last said it runs on, in its status
    /// line, its stream or a switch. Unlike `model` it outlives the
    /// process and is saved, so a resume can tell that the conversation
    /// came back on another.
    #[serde(skip)]
    pub last_model: Option<String>,
    /// What `last_model` was when the conversation was resumed, until the
    /// agent names its model again. See [`Session::await_model`].
    #[serde(skip)]
    pub resumed_from: Option<String>,
    /// The line that says a resume changed the model, until the app has
    /// shown it.
    #[serde(skip)]
    pub model_moved: Option<String>,
    /// Set while Claude Code rewrites its context, which can take a minute
    /// in which no other hook speaks. See [`Session::is_compacting`].
    #[serde(skip)]
    pub compacting: bool,
    /// The last safeguard refusal on the main loop, for the runner to read
    /// and a later appeal to draft. Gone with the process, and cleared
    /// when the next prompt goes. See [`Session::safeguard_refusal`].
    #[serde(skip)]
    pub safeguard: Option<SafeguardRefusal>,
    /// The prompts its terminal shows, which hold the phase at waiting
    /// until each is answered.
    #[serde(skip)]
    pub prompts: Prompts,
    /// What the prompts cover: the phase and the line it goes back to.
    #[serde(skip)]
    pub under: Option<(Phase, String)>,
    /// Horadric attached to its terminal again and no hook has said since
    /// whether it shows a prompt. Nothing may be typed there meanwhile.
    #[serde(skip)]
    pub unsure: bool,
}

/// What a program says about itself in its terminal (OSC 7501), as a tile
/// would show it.
#[derive(Debug, Clone, PartialEq)]
pub struct Heard {
    pub phase: Phase,
    pub line: Option<String>,
    pub since: SystemTime,
    /// What it says it runs beside its turn, for the tile of a session
    /// at rest (`program_status::Records::background`).
    pub background: Option<String>,
}

/// How long the program must say a hooked session's turn is over, with no
/// hook since, before Horadric believes it: a hook went missing, or there
/// is none for it (Claude Code's Esc).
pub const LOST_HOOK: Duration = Duration::from_secs(10);

/// A subagent not heard from this long has finished.
pub const SUBAGENT_QUIET: Duration = Duration::from_secs(30);
/// A roster still listing agents at work while the session has sent
/// nothing for this long is taken as left behind by a mod that died
/// without a SessionEnd. Generous: a subagent fires a hook with every
/// tool, so only one sitting in a long command is this quiet.
pub const ROSTER_STALE: Duration = Duration::from_secs(30 * 60);
/// How far back a session remembers what it did.
pub const ACTIVITY_SPAN: Duration = Duration::from_secs(10 * 60);
/// A busy agent fires a few hooks a second. More than this in the span says
/// nothing more at tile size.
const ACTIVITY_MAX: usize = 512;

impl Session {
    pub fn new(id: impl Into<String>, name: impl Into<String>, cwd: impl Into<String>) -> Self {
        let now = SystemTime::now();
        Session {
            id: id.into(),
            name: name.into(),
            title: None,
            renamed: false,
            claude_session_id: None,
            prompted: false,
            cwd: cwd.into(),
            shell: false,
            ssh: None,
            worktree: None,
            background: None,
            diff: None,
            loot: Loot::default(),
            runeword: None,
            backend: Default::default(),
            phase: Phase::Idle,
            unseen: false,
            since: now,
            last_line: String::new(),
            last_turn: None,
            created: now,
            status: None,
            turns: Default::default(),
            tool: None,
            waits_on: None,
            ask: None,
            activity: Vec::new(),
            agents: Vec::new(),
            agent_types: Vec::new(),
            roster: None,
            heavy: None,
            heard_at: None,
            stream_agents: None,
            stream_builds: Vec::new(),
            band: Default::default(),
            prompted_at: None,
            last_prompt: None,
            hooked: None,
            program: None,
            brother: None,
            round: None,
            tasks: Tasks::default(),
            model: None,
            last_model: None,
            resumed_from: None,
            model_moved: None,
            compacting: false,
            safeguard: None,
            prompts: Prompts::default(),
            under: None,
            unsure: false,
        }
    }

    /// Claude Code is rewriting the session's context. It moves no phase
    /// and no line: a compaction that is interrupted says nothing more, so
    /// anything it changed would stay changed. A working tile says it
    /// instead of its tool.
    pub fn is_compacting(&self) -> bool {
        self.compacting
    }

    /// Whether a command can be typed into the agent now without landing in
    /// the middle of something: it sits at its prompt, its screen is up (its
    /// status line has been heard), and nothing was typed since the last
    /// prompt went in, which could be a draft the command would run into.
    /// `typed` is when a key last went to its terminal.
    pub fn free_for_command(&self, typed: Option<SystemTime>) -> bool {
        let at_prompt = matches!(
            self.phase,
            Phase::Idle | Phase::Done | Phase::Waiting(WaitReason::Input)
        );
        !self.shell && at_prompt && self.status.is_some() && self.no_draft(typed)
    }

    /// Whether the agent can be stopped and resumed, as switching accounts
    /// does, without losing anything: it is not in the middle of a turn,
    /// and nothing was typed since its last prompt went in. A question it
    /// waits on comes back with the resume. A build or an agent a Folio's
    /// stream says runs would end with it, whatever the phase; a dev server
    /// it left running would too, but nothing is lost with that. A terminal
    /// has only its hooks to say which agents are out. One a
    /// usage limit stopped is free whatever was typed or runs: on this
    /// account it can do nothing more.
    pub fn free_to_restart(&self, typed: Option<SystemTime>) -> bool {
        !self.shell
            && (self.limited()
                || !self.phase.mid_turn()
                    && self.no_draft(typed)
                    && !self.stream_at_work()
                    && self.loot.sent.is_empty())
    }

    /// The cyber safeguard refused this session's last main loop turn, for
    /// the runner to treat it as needing a human. None until one hits, and
    /// again once the next prompt goes. The subagent case surfaces on the
    /// Folio instead (`Folio::safeguard_refusal`), since a subagent
    /// StopFailure never reaches this phase machine.
    pub fn safeguard_refusal(&self) -> Option<&SafeguardRefusal> {
        self.safeguard.as_ref()
    }

    /// A usage limit refused its last turn, and nothing went in since.
    pub fn limited(&self) -> bool {
        matches!(&self.phase, Phase::Waiting(WaitReason::Error(e)) if e == RATE_LIMIT)
    }

    /// Nothing typed into its terminal since the last prompt went in.
    fn no_draft(&self, typed: Option<SystemTime>) -> bool {
        match (typed, self.prompted_at) {
            (None, _) => true,
            (Some(t), Some(p)) => t <= p,
            (Some(_), None) => false,
        }
    }

    /// A finished turn nobody has looked at. Its lamp stays lit until then.
    pub fn unread(&self) -> bool {
        self.phase == Phase::Done && self.unseen
    }

    /// The human looked at it. True when that changed anything.
    pub fn identify(&mut self) -> bool {
        std::mem::take(&mut self.unseen)
    }

    /// How it ended so far, in item colours: what it changed, tested and
    /// landed, its worktree's changes counting too.
    pub fn rarity(&self) -> Rarity {
        rarity::rarity(
            &self.loot,
            self.diff.as_ref().is_some_and(|d| !d.is_empty()),
        )
    }

    /// How long the session has been in its current phase.
    pub fn age(&self) -> Duration {
        self.since.elapsed().unwrap_or_default()
    }

    /// What a tile calls the session. The latest name the human gave wins,
    /// in Horadric or with `/rename`. Claude's own title beats the folder
    /// name, which the cluster already shows, but not a name the human gave
    /// with `--name`.
    pub fn label(&self) -> &str {
        match &self.title {
            _ if self.renamed => &self.name,
            Some(t) if t.custom || self.name_is_default() => &t.text,
            _ => &self.name,
        }
    }

    /// The conversation is being resumed: the next model the agent names
    /// is held against the one it last ran on. A resume passes the model
    /// a new session would get, so an old conversation can come back on
    /// another, a costlier one too, and the human is told once.
    pub fn await_model(&mut self) {
        self.resumed_from = self.last_model.clone();
        self.model_moved = None;
    }

    /// The agent named the model it runs on, `picked` when the human
    /// chose it here. Keeps it as the last one, and leaves the line for a
    /// resume that changed it in [`Session::model_moved`].
    pub fn hear_model(&mut self, id: &str, picked: bool) {
        use crate::folio::models::{is_resolved, resumed_line};
        let resolved = is_resolved(&self.backend, id);
        // An alias says nothing of which model answers. The id follows.
        if !(resolved || picked) {
            return;
        }
        if let Some(before) = self.resumed_from.take() {
            self.model_moved = resumed_line(Some(&before), id, picked, &self.backend);
        }
        if resolved && self.last_model.as_deref() != Some(id) {
            self.last_model = Some(id.to_string());
        }
    }

    /// Names the session from Horadric. None, or only blanks, gives the
    /// naming back to Claude's title.
    pub fn rename(&mut self, name: Option<&str>) {
        match name.map(str::trim).filter(|n| !n.is_empty()) {
            Some(n) => {
                self.name = n.to_string();
                self.renamed = true;
            }
            None => self.renamed = false,
        }
    }

    /// Named after its folder, or after its id when adopted. A session in
    /// a worktree of its own is named after the project it was added
    /// from, which the cluster shows just the same.
    fn name_is_default(&self) -> bool {
        let named_after = |path: &str| {
            path.trim_end_matches(['/', '\\'])
                .rsplit(['/', '\\'])
                .next()
                .is_some_and(|f| f.eq_ignore_ascii_case(&self.name))
        };
        self.name == self.id
            || named_after(&self.cwd)
            || self.worktree.as_ref().is_some_and(|w| named_after(&w.main))
    }

    /// Applies a hook event. Returns true when the phase changed.
    pub fn apply(&mut self, event: &HookEvent, now: SystemTime) -> bool {
        // Said again every few seconds by the command, not by the agent, so
        // it must not count as the session being heard from.
        if event.hook_event_name == HookEvent::HEAVY {
            self.heavy = event
                .tool_input
                .clone()
                .and_then(|v| serde_json::from_value::<crate::heavy::Queued>(v).ok())
                .filter(|q| q.waiting)
                .map(|q| (q, now));
            return false;
        }
        // Sent by the exporter on its own clock, so not the session being
        // heard from either, and only ever about the conversation it holds.
        if event.hook_event_name == HookEvent::SPENT {
            let ours = self.claude_session_id.as_deref();
            if event.session_id.is_empty() || ours.is_none_or(|id| id == event.session_id) {
                self.turns.hear(&event.spent);
            }
            return false;
        }
        // Horadric's own events carry no id. A different id is someone
        // else's conversation wearing this tile's tag: Claude Code's
        // background daemon hands the environment of the session that
        // started it to every `claude --bg` after. Only the conversation
        // that follows a `/clear` or `/resume` may take over.
        if !event.session_id.is_empty() {
            if !self.takes_id(event) {
                return false;
            }
            self.claude_session_id = Some(event.session_id.clone());
            self.hooked = Some(now);
        }
        // An event's cwd follows the agent's shell, so a `cd` into a subfolder
        // would move the tile to a cluster of its own. The project is where
        // the session started.
        if self.cwd.is_empty() && !event.cwd.is_empty() {
            self.cwd = event.cwd.clone();
        }
        // Subagents run inside a turn that is already Working. Their events
        // carry no new information about whether the human is needed.
        // A subagent's tools are still the agent at work.
        self.note(event, now);
        self.loot.hear(event);
        let kind = event.is_subagent().then(|| {
            let named = event.agent_type.as_deref().filter(|t| !t.is_empty());
            let id = event.agent_id.as_deref().unwrap_or_default();
            let known = || {
                self.band
                    .hirelings
                    .iter()
                    .find(|h| h.id == id)
                    .map(|h| h.kind.clone())
            };
            named
                .map(str::to_string)
                .or_else(known)
                .unwrap_or_else(|| "agent".into())
        });
        self.prompts.hear(event, kind.as_deref(), now);
        // The line the turn itself has: a prompt's is put over it below.
        if let Some((_, line)) = &mut self.under {
            self.last_line = std::mem::take(line);
        }
        if event.is_subagent() {
            // Its prompt shows in this terminal like any other.
            return self.show_prompt(None, now);
        }
        // The status line says the effort only when it next runs, a hook
        // inside the turn says it now.
        if let (Some(status), Some(level)) = (&mut self.status, event.effort_level()) {
            if status.effort.as_deref() != Some(level) {
                status.effort = Some(level.to_string());
            }
        }

        let next = match event.hook_event_name.as_str() {
            HookEvent::REGISTER => Some(Phase::Idle),
            HookEvent::PAUSE => {
                self.status = None;
                Some(Phase::Paused)
            }
            HookEvent::STATUS => {
                self.status = event.status.clone();
                let id = (self.status.as_ref()).and_then(|s| s.model_id.clone());
                if let Some(id) = id {
                    self.hear_model(&id, false);
                }
                None
            }
            "SessionStart" => match event.source.as_deref() {
                // Compaction happens mid turn. Nothing changed for the human.
                Some("compact") => None,
                Some("clear") => {
                    self.title = None;
                    Some(Phase::Idle)
                }
                _ => Some(Phase::Idle),
            },
            "UserPromptSubmit" => {
                self.prompted = true;
                self.prompted_at = Some(now);
                // A new turn is a fresh start: last turn's refusal is history.
                self.safeguard = None;
                if let Some(p) = &event.user_prompt {
                    self.last_line = first_line(p);
                }
                self.last_prompt = event.user_prompt.clone();
                // A list all done is history once the next thing is asked.
                if self.tasks.open() == 0 {
                    self.tasks = Tasks::default();
                }
                Some(Phase::Working)
            }
            // A tool auto mode refused: no PostToolUse follows, and the
            // turn goes on.
            "PreToolUse" | "PostToolUse" | "PostToolUseFailure" | "PermissionDenied" => {
                if let Some(t) = &event.tool_name {
                    self.last_line = t.clone();
                }
                Some(Phase::Working)
            }
            "PermissionRequest" => {
                // Said once more by a hook after the app: it stands.
                Some(Phase::Waiting(WaitReason::Permission))
            }
            "Notification" => self.apply_notification(event, now),
            "Stop" => {
                if let Some(m) = &event.last_assistant_message {
                    self.last_line = first_line(m);
                    self.last_turn = Some(m.clone());
                }
                // A background shell or agent it started still runs and will
                // wake it: the turn ended, the work did not.
                if self.waiting_on_own_work() {
                    Some(Phase::Working)
                } else {
                    Some(Phase::Done)
                }
            }
            "StopFailure" => {
                let (kind, said) = event.failure();
                // Claude Code puts the API's own error here on a failure.
                let full = said.or(event.last_assistant_message.as_deref());
                // The safeguard refuses mid turn as an `invalid_request`
                // whose only tell is the `[cyber]` marker, which may sit
                // below the first line: name it so the tile and the wait
                // reason say what it was, not "something went wrong".
                let kind = if is_safeguard(&kind, full.unwrap_or_default()) {
                    self.safeguard = Some(SafeguardRefusal::from_text(full.unwrap_or_default()));
                    SAFEGUARD.to_string()
                } else if self.backend.is_local() {
                    local_failure(&kind).to_string()
                } else {
                    kind
                };
                let said = full.map(first_line).filter(|s| !s.is_empty());
                match (failure_words(&kind), said) {
                    (Some(why), Some(said)) => self.last_line = format!("{why}: {said}"),
                    (Some(why), None) => self.last_line = why.to_string(),
                    (None, Some(said)) => self.last_line = said,
                    (None, None) => {}
                }
                Some(Phase::Waiting(WaitReason::Error(kind)))
            }
            "PreCompact" => {
                self.compacting = true;
                None
            }
            "PostModelSwitch" => {
                if let Some(to) = event.to_model.as_deref().filter(|m| !m.is_empty()) {
                    self.model = Some(to.to_string());
                    // A switch is the human's `/model`, never the resume's
                    // doing, so it is not what a resume is told about.
                    self.hear_model(to, true);
                    if let Some(status) = &mut self.status {
                        status.model = Some(match self.backend.is_local() {
                            true => crate::local_llm::shown_name(to),
                            false => pretty_id(to),
                        });
                    }
                }
                None
            }
            "SessionEnd" => match event.reason.as_deref() {
                // `/clear` and `/resume` end one conversation and start the
                // next in the same process. The `SessionStart` that follows
                // never reaches an http hook, so nothing would revive the
                // tile before it is pruned.
                Some("clear" | "resume") => {
                    // The next conversation has a title of its own, or none
                    // yet, and an id this tile has not seen. Saved as none,
                    // so a restart before it speaks does not shut it out.
                    self.title = None;
                    self.claude_session_id = None;
                    Some(Phase::Idle)
                }
                _ => Some(Phase::Ended),
            },
            _ => None,
        };
        if let Some(t) = &event.title {
            // A `/rename` newer than a name given in Horadric wins.
            if t.custom && self.title.as_ref() != Some(t) {
                self.renamed = false;
            }
            self.title = Some(t.clone());
        }

        // Whatever sets a phase says the compaction is over, and so does an
        // interrupt, which sets none: an interrupted or failed `/compact`
        // sends no PostCompact.
        if next.is_some()
            || matches!(
                event.hook_event_name.as_str(),
                "PostCompact" | "SessionStart" | "Interrupt" | "StopCancelled"
            )
        {
            self.compacting = false;
        }
        // Its turn over with nothing left at work, no prompt can be open.
        let over = match event.hook_event_name.as_str() {
            "Stop" | "StopFailure" => !self.waiting_on_own_work(),
            "UserPromptSubmit" | "SessionStart" | "SessionEnd" => !event.session_id.is_empty(),
            _ => false,
        };
        self.unsure &= !over;
        self.show_prompt(next, now)
    }

    /// Takes the phase `next`, or the prompt's while one is open, whose
    /// answer then gives the phase and the line under it back. True when
    /// the phase changed.
    fn show_prompt(&mut self, next: Option<Phase>, now: SystemTime) -> bool {
        let wait = |p: &Phase| {
            matches!(
                p,
                Phase::Waiting(WaitReason::Permission | WaitReason::Dialog)
            )
        };
        let next = match self.prompts.showing() {
            Some(p) => {
                let line = std::mem::replace(&mut self.last_line, p.line.clone());
                let under = match (next, self.under.take()) {
                    (Some(n), _) if !wait(&n) => n,
                    (_, Some((was, _))) => was,
                    // A subagent may ask after the turn it was sent from.
                    _ if matches!(self.phase, Phase::Done | Phase::Idle) && !p.of_main() => {
                        self.phase.clone()
                    }
                    _ => Phase::Working,
                };
                self.under = Some((under, line));
                self.waits_on = p.tool.clone();
                self.ask = Some(p.ask.clone());
                Some(p.phase())
            }
            None => {
                let was = self.under.take().map(|(phase, _)| phase);
                match next {
                    // A request answered already, told late.
                    Some(n) if wait(&n) => was,
                    None => was,
                    next => next,
                }
            }
        };
        let changed = match next {
            Some(phase) if phase != self.phase => {
                self.unseen = phase == Phase::Done;
                self.phase = phase;
                self.since = now;
                true
            }
            _ => false,
        };
        if self.phase != Phase::Waiting(WaitReason::Permission) {
            self.waits_on = None;
        }
        if !self.phase.asks() {
            self.ask = None;
        }
        changed
    }

    /// The prompt it shows was answered from here: its tool runs on, and
    /// the next answer must not find it open. True when the phase changed.
    pub fn prompt_answered(&mut self, now: SystemTime) -> bool {
        self.prompts.answered() && self.uncovered(now)
    }

    /// Keys typed at its terminal by hand, which may answer the prompt.
    pub fn typed(&mut self, bytes: &[u8], now: SystemTime) -> bool {
        self.prompts.typed(bytes) && self.uncovered(now)
    }

    fn uncovered(&mut self, now: SystemTime) -> bool {
        if let Some((_, line)) = &mut self.under {
            self.last_line = std::mem::take(line);
        }
        self.show_prompt(None, now)
    }

    /// The prompt a Folio's card is about, the oldest of its stream: one
    /// before it was answered there.
    pub fn card_asks(&mut self, tool: &str, input: &Value, now: SystemTime) {
        if self.prompts.begin_at(tool, input) {
            self.uncovered(now);
        }
    }

    /// Its transcript says its turn is over, so it shows no prompt.
    pub fn at_rest(&mut self, now: SystemTime) {
        self.unsure = false;
        self.prompts.clear();
        self.show_prompt(None, now);
        if self.phase == Phase::Working {
            self.phase = Phase::Idle;
            self.since = now;
        }
    }

    /// Horadric attached to its terminal again, whose hooks went nowhere
    /// meanwhile. `open` is the prompts it showed when the state was last
    /// written, and `rests` whether a sure sign says it shows none now
    /// ([`crate::prompts::at_rest`]).
    pub fn attached(&mut self, open: Vec<Prompt>, rests: bool, now: SystemTime) {
        self.unsure = !rests;
        if !rests {
            self.prompts.restore(open);
            self.show_prompt(None, now);
        }
    }

    /// The tile's line while its `horadric heavy` waits for a slot, so a
    /// session queued behind another's tests does not look stuck. None
    /// once it got one, and once it has not said so for
    /// [`crate::heavy::QUEUED_STALE`] seconds: a waiter killed while it
    /// waits never says it stopped.
    pub fn queued_line(&self, now: SystemTime) -> Option<String> {
        let (queued, heard) = self.heavy.as_ref()?;
        let quiet = now.duration_since(*heard).unwrap_or_default();
        if quiet.as_secs() >= crate::heavy::QUEUED_STALE || self.phase != Phase::Working {
            return None;
        }
        let unix = now
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        Some(crate::heavy::queued_line(&queued.holders, unix))
    }

    /// Takes what the program says about itself with OSC 7501: its most
    /// urgent record's phase and line, or `None` when it has cleared them
    /// all. Returns true when the phase changed.
    pub fn hear_program(&mut self, said: Option<(Phase, Option<String>)>, now: SystemTime) -> bool {
        let (phase, line) = said.unwrap_or((Phase::Idle, None));
        let same = self
            .program
            .as_ref()
            .is_some_and(|h| h.phase == phase && h.line == line);
        if !same {
            let since = match &self.program {
                Some(h) if h.phase == phase => h.since,
                _ => now,
            };
            let background = self.program.take().and_then(|h| h.background);
            self.program = Some(Heard {
                phase,
                line,
                since,
                background,
            });
        }
        self.weigh_program(now)
    }

    /// Whether what the program said moves the phase. Hooks win: a session
    /// that has them takes the program's word only to end a turn its hooks
    /// still call working, after [`LOST_HOOK`] with no hook since. One
    /// without hooks takes it at once. Returns true when the phase changed.
    pub fn weigh_program(&mut self, now: SystemTime) -> bool {
        let Some(heard) = &self.program else {
            return false;
        };
        if self.background.is_some() || matches!(self.phase, Phase::Ended | Phase::Paused) {
            return false;
        }
        if let Some(hooked) = self.hooked {
            let quiet = now
                .duration_since(heard.since)
                .is_ok_and(|d| d >= LOST_HOOK);
            if self.phase != Phase::Working
                || heard.phase == Phase::Working
                || hooked >= heard.since
                || !quiet
            {
                return false;
            }
        }
        let (phase, line) = (heard.phase.clone(), heard.line.clone());
        if let Some(line) = line {
            self.last_line = line;
        }
        if phase == Phase::Working {
            self.touch(now);
        }
        if phase == self.phase {
            return false;
        }
        if !phase.mid_turn() {
            self.tool = None;
            self.compacting = false;
        }
        self.unseen = phase == Phase::Done;
        self.phase = phase;
        self.since = now;
        true
    }

    /// Takes up the conversation a session Horadric reads the stream of
    /// says it is in, as a `SessionStart` from `/clear` would have. Claude
    /// Code never posts `SessionStart` to an http hook, so without this a
    /// Folio's `/clear` leaves the tile on the old conversation and every
    /// hook of the new one, its hirelings' too, is someone else's. True
    /// when the conversation changed.
    pub fn follow(&mut self, conversation: &str, now: SystemTime) -> bool {
        if conversation.is_empty() || self.claude_session_id.as_deref() == Some(conversation) {
            return false;
        }
        if self.claude_session_id.is_none() {
            self.claude_session_id = Some(conversation.to_string());
            self.prompted = true;
            return true;
        }
        let fresh = HookEvent {
            session_id: conversation.to_string(),
            source: Some("clear".to_string()),
            ..HookEvent::synthetic("SessionStart")
        };
        self.apply(&fresh, now);
        true
    }

    /// Whether the event's conversation is this tile's: the one it knows,
    /// the first it hears of, or the one a `SessionStart` from `/clear` or
    /// `/resume` names. Horadric's own events have none and always are.
    pub fn takes_id(&self, event: &HookEvent) -> bool {
        let fresh = event.hook_event_name == "SessionStart"
            && matches!(event.source.as_deref(), Some("clear" | "resume"));
        event.session_id.is_empty()
            || fresh
            || self
                .claude_session_id
                .as_ref()
                .is_none_or(|own| *own == event.session_id)
    }

    /// Keeps the tool the turn is in and when the agent last did something.
    fn note(&mut self, event: &HookEvent, now: SystemTime) {
        self.heard_at = Some(now);
        self.band.hear(event, now);
        // A teammate's tasks are on the session's one list.
        self.tasks.hear(event);
        match event.hook_event_name.as_str() {
            // A hireling's tool is its own, in the band; the tile's is the
            // main loop's.
            "PreToolUse" | "PostToolUse" | "PostToolUseFailure" | "PermissionRequest"
                if !event.is_subagent() || self.tool.is_none() =>
            {
                if let Some(t) = &event.tool_name {
                    self.tool = Some(t.clone());
                }
            }
            "UserPromptSubmit" | "Stop" | "StopFailure" if !event.is_subagent() => {
                self.tool = None;
                self.agents.clear();
            }
            // The agents die with the process. A new one's mod lists them
            // again within its first poll.
            "SessionStart" | "SessionEnd" | HookEvent::REGISTER | HookEvent::PAUSE
                if !event.is_subagent() =>
            {
                self.tool = None;
                self.agents.clear();
                self.agent_types.clear();
                self.roster = None;
                self.stream_agents = None;
                self.stream_builds.clear();
                self.compacting = false;
                // A `SessionStart` after a compaction is the same
                // conversation going on, its list and its model with it.
                if event.source.as_deref() != Some("compact") {
                    self.tasks = Tasks::default();
                    self.model = None;
                }
            }
            HookEvent::AGENTS => self.roster = event.agents.clone(),
            _ => {}
        }
        if let (HookEvent::SPAWN, Some(id), Some(t)) = (
            event.hook_event_name.as_str(),
            event.agent_id.as_deref(),
            event.agent_type.as_deref(),
        ) {
            self.agent_types.retain(|(a, _)| a != id);
            self.agent_types.push((id.to_string(), t.to_string()));
        }
        if let Some(id) = event.agent_id.as_deref().filter(|id| !id.is_empty()) {
            match self.agents.iter_mut().find(|(a, _)| a == id) {
                Some(a) => a.1 = now,
                None => self.agents.push((id.to_string(), now)),
            }
        }
        if matches!(
            event.hook_event_name.as_str(),
            "UserPromptSubmit" | "PreToolUse" | "PostToolUse" | "PostToolUseFailure"
        ) {
            self.record(now);
        }
    }

    /// A shell printed something. Its tile's trace is its output, since no
    /// hook ever says what it does. At most once a second, or a chatty dev
    /// server would push out everything older.
    pub fn touch(&mut self, now: SystemTime) {
        let recent = self.activity.last().is_some_and(|t| {
            now.duration_since(*t)
                .is_ok_and(|d| d < Duration::from_secs(1))
        });
        if !recent {
            self.record(now);
        }
    }

    fn record(&mut self, now: SystemTime) {
        let oldest = now.checked_sub(ACTIVITY_SPAN).unwrap_or(now);
        self.activity.retain(|t| *t >= oldest);
        if self.activity.len() >= ACTIVITY_MAX {
            self.activity.remove(0);
        }
        self.activity.push(now);
    }

    /// The type of each subagent at work, in the order they started. With
    /// the mod's roster, the ones it says are running; without it (or for
    /// one the roster has not caught up with), those heard from within
    /// [`SUBAGENT_QUIET`], since no hook says a subagent finished. A type
    /// not known is "agent". A headless session's stream says which run in
    /// the background where the roster is silent; the roster wins.
    pub fn subagent_types(&self, now: SystemTime) -> Vec<String> {
        let known = |id: &str| {
            self.agent_types
                .iter()
                .find(|(a, _)| a == id)
                .map_or("agent", |(_, t)| t.as_str())
                .to_string()
        };
        let mut out = Vec::new();
        let fresh = self
            .heard_at
            .is_none_or(|t| now.duration_since(t).is_ok_and(|d| d < ROSTER_STALE) || t > now);
        if let Some(roster) = self.roster.as_ref().filter(|_| fresh) {
            for a in roster
                .iter()
                .filter(|a| matches!(a.status.as_str(), "pending" | "running" | "waiting"))
            {
                out.push(if a.agent_type.is_empty() {
                    known(&a.agent_id)
                } else {
                    a.agent_type.clone()
                });
            }
        }
        let streamed = self
            .stream_agents
            .as_ref()
            .filter(|_| self.roster.is_none());
        for (id, t) in streamed.into_iter().flatten() {
            out.push(if t.is_empty() { known(id) } else { t.clone() });
        }
        for (id, t) in &self.agents {
            let listed = self
                .roster
                .as_ref()
                .is_some_and(|r| r.iter().any(|a| a.agent_id == *id))
                || streamed.is_some_and(|s| s.iter().any(|(a, _)| a == id));
            let quiet = now.duration_since(*t).is_ok_and(|d| d < SUBAGENT_QUIET);
            if !listed && quiet {
                out.push(known(id));
            }
        }
        out
    }

    /// How many subagents are at work, see [`Session::subagent_types`].
    pub fn subagents(&self, now: SystemTime) -> usize {
        self.subagent_types(now).len()
    }

    /// How many subagents work on while the primary does not: its turn
    /// ended (or never began) with agents started in the background. The
    /// tile shows them calmer than a turn at work.
    pub fn agents_alone(&self, now: SystemTime) -> usize {
        match self.phase {
            Phase::Done | Phase::Idle => self.subagents(now),
            _ => 0,
        }
    }

    /// How much the agent did in each of `buckets` equal slices of the last
    /// [`ACTIVITY_SPAN`], oldest first, from 0 for nothing to 1 for the
    /// busiest slice. Square rooted, so one hook still shows beside forty.
    pub fn activity(&self, now: SystemTime, buckets: usize) -> Vec<f32> {
        let mut counts = vec![0u32; buckets];
        if buckets == 0 {
            return Vec::new();
        }
        let span = ACTIVITY_SPAN.as_secs_f32();
        for t in &self.activity {
            let Ok(ago) = now.duration_since(*t) else {
                // A hook stamped a hair after `now` is the newest slice.
                counts[buckets - 1] += 1;
                continue;
            };
            let ago = ago.as_secs_f32();
            if ago >= span {
                continue;
            }
            let i = buckets - 1 - ((ago / span * buckets as f32) as usize).min(buckets - 1);
            counts[i] += 1;
        }
        let max = counts.iter().copied().max().unwrap_or(0).max(1) as f32;
        counts.iter().map(|&c| (c as f32 / max).sqrt()).collect()
    }

    /// Like [`Session::activity`], but in slices that stand still on the
    /// clock rather than on `now`, so the trace scrolls instead of its
    /// bars changing under the eye. Returns the slices, the newest being
    /// the one `now` is in, and how far into it `now` is, 0 to 1.
    pub fn trace(&self, now: SystemTime, buckets: usize) -> (Vec<f32>, f32) {
        if buckets == 0 {
            return (Vec::new(), 0.0);
        }
        let width = ACTIVITY_SPAN.as_secs_f64() / buckets as f64;
        let at = |t: SystemTime| {
            t.duration_since(SystemTime::UNIX_EPOCH)
                .map_or(0.0, |d| d.as_secs_f64() / width)
        };
        let now_at = at(now);
        let newest = now_at.floor();
        let mut counts = vec![0u32; buckets];
        for t in &self.activity {
            let slice = at(*t).floor().min(newest);
            let back = newest - slice;
            if back < buckets as f64 {
                counts[buckets - 1 - back as usize] += 1;
            }
        }
        let max = counts.iter().copied().max().unwrap_or(0).max(1) as f32;
        let bars = counts.iter().map(|&c| (c as f32 / max).sqrt()).collect();
        (bars, (now_at - newest) as f32)
    }

    /// Whether its turn's end is only a wait on work it sent to the
    /// background. A Folio's stream tells its agents and builds from the
    /// rest, so a dev server, which never ends, does not count there. The
    /// hooks can not tell, and count whatever was sent.
    pub fn waiting_on_own_work(&self) -> bool {
        match &self.stream_agents {
            Some(_) => self.stream_at_work() || self.loot.waiting,
            None => self.loot.waiting_on_own_work(),
        }
    }

    /// Whether a Folio's stream says something runs that will end.
    fn stream_at_work(&self) -> bool {
        self.stream_agents.as_ref().is_some_and(|a| !a.is_empty()) || !self.stream_builds.is_empty()
    }

    /// Takes what a Folio's stream says runs in the background: how many
    /// tasks, and the agents among them, each None until the CLI has said,
    /// and which of the shells among them end by themselves.
    /// Hooks only hear them start, and a headless wake for a finished one
    /// posts no prompt to say so.
    pub fn hear_stream(
        &mut self,
        background: Option<usize>,
        agents: Option<Vec<(String, String)>>,
        builds: Vec<String>,
    ) {
        if background == Some(0) {
            self.loot.forget_work();
        }
        self.stream_builds = builds;
        // A dev server left running must not keep a finished agent at work.
        if let Some(running) = &agents {
            self.loot.agents_running(running);
        }
        self.stream_agents = agents;
    }

    fn apply_notification(&mut self, event: &HookEvent, now: SystemTime) -> Option<Phase> {
        let kind = event.notification_type.as_deref().unwrap_or("");
        let next = match kind {
            "permission_prompt" => Phase::Waiting(WaitReason::Permission),
            // Idle after a finished turn is just "done, unread". Idle while
            // Claude was supposedly working means it asked and is waiting.
            // Idle while its own work runs is that wait, not a question.
            "idle_prompt" if self.waiting_on_own_work() => return None,
            "idle_prompt" | "agent_needs_input" => match self.phase {
                Phase::Working => Phase::Waiting(WaitReason::Input),
                _ => return None,
            },
            "elicitation_dialog" | "elicitation_url_dialog" => Phase::Waiting(WaitReason::Dialog),
            "elicitation_complete" | "elicitation_response" => Phase::Working,
            // The usage limit that stopped it has passed, and Claude Code
            // went on with the turn by itself.
            // Only a limit passes by itself: a sign in that failed is still
            // the human's to mend.
            "quota_auto_resume_fired" if self.limited() => Phase::Working,
            // `agent_completed` among them: a background agent that
            // finished is news, not a question.
            _ => return None,
        };
        // The tool says more than the message, where an agent names it here.
        let words = event
            .message
            .as_deref()
            .unwrap_or(&self.last_line)
            .to_string();
        let line = match (&event.tool_name, &event.message) {
            (Some(t), _) if kind == "permission_prompt" => waiting_on(t),
            (_, Some(m)) => first_line(m),
            _ => self.last_line.clone(),
        };
        match &next {
            Phase::Waiting(WaitReason::Permission) => {
                // A hireling's prompt shows in the parent's terminal: say
                // whose it is.
                let line = match self.band.asking() {
                    Some(h) => format!("{} {line}", h.kind),
                    None => line,
                };
                let tool = event.tool_name.as_deref();
                let ask = match tool {
                    Some(t) => Ask::permission(t, event.tool_input.as_ref(), false, now),
                    None => Ask {
                        tool: None,
                        detail: words,
                        ..Ask::permission("", None, false, now)
                    },
                };
                self.prompts.notified(tool, line, ask, false);
            }
            Phase::Waiting(WaitReason::Dialog) => {
                self.prompts
                    .notified(None, line, Ask::input(&words, now), true);
            }
            _ => {
                self.last_line = line;
                if next.asks() {
                    self.ask = Some(Ask::input(&words, now));
                }
            }
        }
        Some(next)
    }
}

/// "40 s", "12 min", "2 h 05 min". No seconds past a minute: nobody reads them.
pub fn format_age(d: Duration) -> String {
    let s = d.as_secs();
    if s < 60 {
        format!("{s} s")
    } else if s < 3600 {
        format!("{} min", s / 60)
    } else {
        format!("{} h {:02} min", s / 3600, (s % 3600) / 60)
    }
}

/// A session id that is unique enough and readable in a table:
/// `<base>-<seconds into the UTC day>`. Callers that can see the registry add
/// a suffix on the rare collision.
pub fn session_id(base: &str, now: SystemTime) -> String {
    let secs = now
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs() % 86_400)
        .unwrap_or(0);
    format!("{base}-{secs}")
}

/// Whether `id` is one [`session_id`] made from `base`, with or without
/// the suffix a collision adds. A quest's session is named after its
/// title, so "Warriv's rounds" must not read as a session of Warriv's.
pub fn made_from(id: &str, base: &str) -> bool {
    let Some(rest) = id.strip_prefix(base) else {
        return false;
    };
    if rest.is_empty() {
        return true;
    }
    let parts: Vec<&str> = match rest.strip_prefix('-') {
        Some(r) => r.split('-').collect(),
        None => return false,
    };
    parts.len() <= 2
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

fn first_line(s: &str) -> String {
    s.lines().next().unwrap_or("").trim().to_string()
}

/// What a tile says while a permission prompt waits on `tool`. An MCP
/// tool's id, `mcp__server__tool`, is long and mostly prefix: the tool's
/// own name is what the human recognises.
pub fn waiting_on(tool: &str) -> String {
    let short = tool
        .strip_prefix("mcp__")
        .and_then(|rest| rest.split_once("__"))
        .map_or(tool, |(_, name)| name);
    format!("waiting on {short}")
}

/// The tile's line while subagents run: each type once, with a count when
/// it runs more than one, such as "Explore x2, Plan".
pub fn subagent_line(types: &[String]) -> String {
    let mut seen: Vec<(&str, usize)> = Vec::new();
    for t in types {
        match seen.iter_mut().find(|(n, _)| n == t) {
            Some(e) => e.1 += 1,
            None => seen.push((t, 1)),
        }
    }
    seen.iter()
        .map(|(n, c)| {
            if *c > 1 {
                format!("{n} x{c}")
            } else {
                n.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_a_limit_stopped_is_free_to_restart_draft_or_not() {
        let mut s = Session::new("g1", "x", "");
        s.apply(&ev("UserPromptSubmit"), now());
        let mut f = ev("StopFailure");
        f.error_type = Some(RATE_LIMIT.into());
        s.apply(&f, now());
        assert!(s.limited());
        let later = now() + std::time::Duration::from_secs(60);
        assert!(s.free_to_restart(Some(later)));
        s.apply(&ev("Stop"), now());
        assert!(!s.limited());
        assert!(!s.free_to_restart(Some(later)));
    }

    #[test]
    fn a_failure_says_why_in_claude_codes_own_fields() {
        let mut s = Session::new("g1", "x", "");
        s.apply(&ev("UserPromptSubmit"), now());
        s.apply(&hook(r#"{"session_id":"c1","hook_event_name":"StopFailure","error":"rate_limit","error_details":"429 Too Many Requests","last_assistant_message":"API Error: Rate limit reached"}"#), now());
        assert!(s.limited());
        assert_eq!(s.last_line, "rate limit: 429 Too Many Requests");

        s.apply(&hook(r#"{"session_id":"c1","hook_event_name":"StopFailure","error":"authentication_failed"}"#), now());
        assert_eq!(
            s.phase,
            Phase::Waiting(WaitReason::Error("authentication_failed".into()))
        );
        assert_eq!(s.last_line, "sign in again");

        // A kind with no words of its own leaves the API's.
        s.apply(&hook(r#"{"session_id":"c1","hook_event_name":"StopFailure","error":"invalid_request","last_assistant_message":"API Error: bad\nmore"}"#), now());
        assert_eq!(s.last_line, "API Error: bad");
        assert_eq!(failure_words("unknown"), None);
        // A model server's failures are never Claude's limit or login.
        assert_eq!(local_failure("rate_limit"), LOCAL_BUSY);
        assert_eq!(local_failure("authentication_failed"), LOCAL_REFUSED);
        assert_eq!(local_failure("server_error"), LOCAL_DOWN);
        assert_eq!(local_failure("max_output_tokens"), "max_output_tokens");
        assert_eq!(
            failure_words(LOCAL_DOWN),
            Some("local server is not answering")
        );
        let mut local = Session::new("l1", "x", "C:/p/x");
        local.backend = crate::backend::Backend::Local {
            server: "http://localhost:11434".into(),
        };
        let mut failed = HookEvent::synthetic("StopFailure");
        failed.error_type = Some("rate_limit".into());
        local.apply(&failed, SystemTime::now());
        assert!(!local.limited());
        assert_eq!(
            local.phase,
            Phase::Waiting(WaitReason::Error(LOCAL_BUSY.into()))
        );
    }

    #[test]
    fn a_cyber_marker_turns_an_invalid_request_into_the_safeguard() {
        // The marker is on its own, not the first line, which is where a
        // real mid turn refusal puts the reason.
        assert!(is_safeguard("invalid_request", "API Error: 400\n[cyber]"));
        assert!(!is_safeguard("invalid_request", "just a malformed request"));
        assert!(!is_safeguard("rate_limit", "[cyber]"));

        // The ids an appeal needs, in the order they appear; none is fine.
        assert_eq!(
            safeguard_ids("refused [cyber] (request req_abc / msg_xyz)"),
            vec!["req_abc".to_string(), "msg_xyz".to_string()]
        );
        assert!(safeguard_ids("refused [cyber] with no ids").is_empty());

        let mut s = Session::new("g1", "x", "");
        s.apply(&ev("UserPromptSubmit"), now());
        s.apply(&hook(r#"{"session_id":"c1","hook_event_name":"StopFailure","error":"invalid_request","last_assistant_message":"API Error: 400 refused [cyber] (request req_abc / msg_xyz)"}"#), now());
        assert_eq!(s.phase, Phase::Waiting(WaitReason::Error(SAFEGUARD.into())));
        assert!(s.last_line.starts_with("safeguard refused: "));
        let kept = s.safeguard_refusal().expect("refusal kept for the runner");
        assert!(kept.text.contains("[cyber]"));
        assert_eq!(kept.ids, vec!["req_abc".to_string(), "msg_xyz".to_string()]);

        // The next prompt clears it: last turn's refusal is history.
        s.apply(&ev("UserPromptSubmit"), now());
        assert!(s.safeguard_refusal().is_none());
    }

    #[test]
    fn a_limit_that_passed_by_itself_is_work_again_and_a_finished_agent_is_no_question() {
        let mut s = Session::new("g1", "x", "");
        s.apply(&ev("UserPromptSubmit"), now());
        let mut f = ev("StopFailure");
        f.error_type = Some(RATE_LIMIT.into());
        s.apply(&f, now());
        let mut n = ev("Notification");
        n.notification_type = Some("quota_auto_resume_stale".into());
        assert!(!s.apply(&n, now()));
        assert!(s.limited());
        n.notification_type = Some("quota_auto_resume_fired".into());
        n.message = Some("Resuming after the limit reset".into());
        assert!(s.apply(&n, now()));
        assert_eq!(s.phase, Phase::Working);
        assert_eq!(s.last_line, "Resuming after the limit reset");

        s.apply(&ev("Stop"), now());
        // Not after a turn that just ended well.
        assert!(!s.apply(&n, now()));
        let mut done = ev("Notification");
        done.notification_type = Some("agent_completed".into());
        done.message = Some("Agent finished".into());
        assert!(!s.apply(&done, now()));
        assert_eq!(s.phase, Phase::Done);
        assert!(s.ask.is_none());
    }

    #[test]
    fn a_compaction_at_rest_leaves_the_tile_as_it_was() {
        let t0 = now();
        let later = |s: u64| t0 + Duration::from_secs(s);
        let mut s = Session::new("g1", "x", "");
        s.apply(&ev("UserPromptSubmit"), t0);
        let mut stop = ev("Stop");
        stop.last_assistant_message = Some("all green".into());
        s.apply(&stop, later(1));
        s.identify();
        assert!(!s.apply(&ev("PreCompact"), later(60)));
        assert!(s.is_compacting());
        assert_eq!(s.phase, Phase::Done);
        assert!(!s.apply(&ev("PostCompact"), later(90)));
        assert!(!s.is_compacting());
        assert_eq!(s.phase, Phase::Done);
        assert_eq!(s.last_line, "all green");
        // Read before, so not a new thing to look at, and no younger.
        assert!(!s.unread());
        assert_eq!(s.since, later(1));
    }

    #[test]
    fn a_compaction_cut_short_leaves_nothing_stuck() {
        // Whatever ends or interrupts work ends it, no PostCompact needed.
        let mut reset = ev("SessionStart");
        reset.source = Some("compact".into());
        let mut failed = ev("StopFailure");
        failed.error_type = Some(RATE_LIMIT.into());
        for end in [
            ev("Stop"),
            failed,
            ev("SessionEnd"),
            ev("Interrupt"),
            ev("StopCancelled"),
            ev("UserPromptSubmit"),
            ev("SessionStart"),
            reset,
        ] {
            for mid_turn in [true, false] {
                let mut s = Session::new("g1", "x", "");
                s.apply(&ev("UserPromptSubmit"), now());
                if !mid_turn {
                    s.apply(&ev("Stop"), now());
                }
                let before = s.phase.clone();
                s.apply(&ev("PreCompact"), now());
                assert_eq!(s.phase, before);
                s.apply(&end, now());
                assert!(!s.is_compacting(), "{}", end.hook_event_name);
            }
        }

        // At rest and interrupted, the tile never left Done.
        let mut s = Session::new("g1", "x", "");
        s.apply(&ev("UserPromptSubmit"), now());
        s.apply(&ev("Stop"), now());
        s.apply(&ev("PreCompact"), now());
        s.apply(&ev("Interrupt"), now());
        assert_eq!(s.phase, Phase::Done);
    }

    #[test]
    fn a_compaction_mid_turn_stays_work_and_ends_with_whatever_comes_next() {
        let mut s = Session::new("g1", "x", "");
        s.apply(&ev("UserPromptSubmit"), now());
        assert!(!s.apply(&ev("PreCompact"), now()));
        assert!(s.is_compacting());
        assert!(!s.apply(&ev("PostCompact"), now()));
        assert_eq!(s.phase, Phase::Working);
        assert!(!s.is_compacting());

        // Its PostCompact lost, the next tool says it is over, and a late
        // PostCompact then moves nothing.
        s.apply(&ev("PreCompact"), now());
        s.apply(&ev("PreToolUse"), now());
        assert!(!s.is_compacting());
        s.apply(&ev("Stop"), now());
        assert!(!s.apply(&ev("PostCompact"), now()));
        assert_eq!(s.phase, Phase::Done);

        // A subagent compacts its own context, not the session's.
        let mut sub = ev("PreCompact");
        sub.agent_id = Some("a1".into());
        assert!(!s.apply(&sub, now()));
        assert!(!s.is_compacting());
    }

    #[test]
    fn a_compaction_during_a_permission_wait_keeps_the_wait_and_its_line() {
        let mut s = Session::new("g1", "x", "");
        s.apply(&ev("UserPromptSubmit"), now());
        let mut ask = ev("PermissionRequest");
        ask.tool_name = Some("Bash".into());
        s.apply(&ask, now());
        let line = s.last_line.clone();
        assert_eq!(line, waiting_on("Bash"));
        for name in ["PreCompact", "PostCompact"] {
            assert!(!s.apply(&ev(name), now()));
            assert_eq!(s.phase, Phase::Waiting(WaitReason::Permission));
            assert_eq!(s.last_line, line);
            assert_eq!(s.waits_on.as_deref(), Some("Bash"));
            assert!(s.ask.is_some());
        }
    }

    #[test]
    fn only_a_limit_passes_by_itself() {
        let mut s = Session::new("g1", "x", "");
        s.apply(&ev("UserPromptSubmit"), now());
        let mut f = ev("StopFailure");
        f.error_type = Some("authentication_failed".into());
        s.apply(&f, now());
        let mut n = ev("Notification");
        n.notification_type = Some("quota_auto_resume_fired".into());
        assert!(!s.apply(&n, now()));
        assert!(s.phase.is_waiting());
    }

    #[test]
    fn a_new_session_starts_its_task_list_over() {
        let task = |id: &str| HookEvent {
            task_id: Some(id.into()),
            ..ev("TaskCreated")
        };
        let from = |source: &str| HookEvent {
            source: Some(source.into()),
            ..ev("SessionStart")
        };
        let ended = |reason: &str| HookEvent {
            reason: Some(reason.into()),
            ..ev("SessionEnd")
        };
        // Never completed, so nothing else would end the list.
        for new in [
            from("startup"),
            from("clear"),
            from("resume"),
            ended("clear"),
            ended("other"),
        ] {
            let mut s = Session::new("g1", "x", "");
            s.apply(&ev("UserPromptSubmit"), now());
            s.apply(&task("1"), now());
            assert_eq!(s.tasks.open(), 1);
            s.apply(&new, now());
            assert_eq!(s.tasks.line(), None, "{:?} {:?}", new.source, new.reason);
        }
        // Compacted mid turn, the conversation and its list go on.
        let mut s = Session::new("g1", "x", "");
        s.apply(&ev("UserPromptSubmit"), now());
        s.apply(&task("1"), now());
        s.apply(&from("compact"), now());
        assert_eq!(s.tasks.open(), 1);
    }

    #[test]
    fn tasks_are_counted_as_they_are_made_and_done() {
        let task = |name: &str, id: &str| HookEvent {
            task_id: Some(id.into()),
            ..ev(name)
        };
        let mut s = Session::new("g1", "x", "");
        assert_eq!(s.tasks.line(), None);
        s.apply(&ev("UserPromptSubmit"), now());
        s.apply(&task("TaskCreated", "1"), now());
        s.apply(&task("TaskCreated", "2"), now());
        s.apply(&task("TaskCreated", "2"), now());
        // A teammate's count too, and move no phase.
        let mut theirs = task("TaskCreated", "3");
        theirs.agent_id = Some("a1".into());
        s.apply(&theirs, now());
        assert!(!s.apply(&task("TaskCompleted", "1"), now()));
        s.apply(&task("TaskCompleted", "1"), now());
        assert_eq!((s.tasks.open(), s.tasks.done()), (2, 1));
        assert_eq!(s.tasks.line().as_deref(), Some("1 of 3 tasks"));

        // An unfinished list lasts into the next turn, a finished one not.
        s.apply(&ev("Stop"), now());
        s.apply(&ev("UserPromptSubmit"), now());
        assert_eq!(s.tasks.open(), 2);
        s.apply(&task("TaskCompleted", "2"), now());
        s.apply(&task("TaskCompleted", "3"), now());
        assert_eq!(s.tasks.line().as_deref(), Some("3 of 3 tasks"));
        s.apply(&ev("UserPromptSubmit"), now());
        assert_eq!(s.tasks.line(), None);
    }

    #[test]
    fn a_resume_on_another_model_leaves_its_line_once() {
        let said = |id: &str| {
            let mut e = ev(HookEvent::STATUS);
            e.session_id.clear();
            e.status = Some(Status {
                model_id: Some(id.into()),
                ..Status::default()
            });
            e
        };
        let mut s = Session::new("g1", "x", "");
        // Nothing kept, nothing to hold the resume against.
        s.await_model();
        s.apply(&said("claude-sonnet-5-5"), now());
        assert_eq!(s.model_moved, None);
        assert_eq!(s.last_model.as_deref(), Some("claude-sonnet-5-5"));
        // A pause keeps it, and the resume comes back on another.
        s.apply(&ev(HookEvent::PAUSE), now());
        s.await_model();
        s.apply(&said("claude-opus-5-5[1m]"), now());
        assert_eq!(
            s.model_moved.take().as_deref(),
            Some("Resumed on Opus 5.5. This conversation last ran on Sonnet 5.5.")
        );
        // Said once: a later switch in the same run is the human's.
        s.apply(&said("claude-haiku-5-5"), now());
        assert_eq!(s.model_moved, None);
        assert_eq!(s.last_model.as_deref(), Some("claude-haiku-5-5"));
        // A `/model` typed before the resumed session named its own is
        // the human's pick, and an alias is not kept as the last model.
        s.await_model();
        s.apply(&hook(r#"{"session_id":"c1","hook_event_name":"PostModelSwitch","from_model":"claude-haiku-5-5","to_model":"opus","source":"command"}"#), now());
        s.apply(&said("claude-opus-5-5"), now());
        assert_eq!(s.model_moved, None);
        assert_eq!(s.last_model.as_deref(), Some("claude-opus-5-5"));
    }

    #[test]
    fn a_model_switch_and_a_hooks_effort_correct_what_the_status_line_said() {
        let mut s = Session::new("g1", "x", "");
        let mut status = ev(HookEvent::STATUS);
        status.session_id.clear();
        status.status = Some(Status {
            model: Some("Sonnet 5".into()),
            effort: Some("high".into()),
            ..Status::default()
        });
        s.apply(&status, now());
        s.apply(&hook(r#"{"session_id":"c1","hook_event_name":"PostModelSwitch","from_model":"claude-sonnet-5","to_model":"claude-opus-5-5","source":"command"}"#), now());
        assert_eq!(s.model.as_deref(), Some("claude-opus-5-5"));
        let said = s.status.as_ref().unwrap();
        assert_eq!(said.model.as_deref(), Some("Opus 5.5"));
        // The same words as wherever else a model is named.
        assert_eq!(pretty_id("claude-haiku-4-5-20251001"), "Haiku 4.5");
        assert_eq!(s.phase, Phase::Idle);
        // An alias reads as a name too, as after `/model opus`.
        s.apply(&hook(r#"{"session_id":"c1","hook_event_name":"PostModelSwitch","from_model":"claude-opus-5-5","to_model":"opus","source":"command"}"#), now());
        assert_eq!(s.status.as_ref().unwrap().model.as_deref(), Some("Opus"));
        // A model server's is the name the human picked, as it is written.
        s.backend = crate::backend::Backend::Local {
            server: "http://localhost:11434".into(),
        };
        s.apply(&hook(r#"{"session_id":"c1","hook_event_name":"PostModelSwitch","from_model":"opus","to_model":"qwen3-coder:30b","source":"command"}"#), now());
        let said = s.status.as_ref().unwrap();
        assert_eq!(said.model.as_deref(), Some("qwen3-coder:30b"));
        s.backend = crate::backend::Backend::Claude;

        s.apply(&hook(r#"{"session_id":"c1","hook_event_name":"PreToolUse","tool_name":"Bash","effort":{"level":"low"}}"#), now());
        assert_eq!(s.status.as_ref().unwrap().effort.as_deref(), Some("low"));
        // A subagent may run at an effort of its own.
        s.apply(&hook(r#"{"session_id":"c1","hook_event_name":"PreToolUse","agent_id":"a1","effort":{"level":"max"}}"#), now());
        assert_eq!(s.status.as_ref().unwrap().effort.as_deref(), Some("low"));
    }

    #[test]
    fn a_tool_auto_mode_refused_is_still_the_turn_at_work() {
        let mut s = Session::new("g1", "x", "");
        s.apply(&ev("UserPromptSubmit"), now());
        let mut denied = ev("PermissionDenied");
        denied.tool_name = Some("Bash".into());
        denied.reason = Some("too risky".into());
        assert!(!s.apply(&denied, now()));
        assert_eq!(s.phase, Phase::Working);
        assert_eq!(s.last_line, "Bash");
    }

    #[test]
    fn subagent_types_are_grouped_for_the_tile() {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(subagent_line(&v(&[])), "");
        assert_eq!(
            subagent_line(&v(&["Explore", "Plan", "Explore"])),
            "Explore x2, Plan"
        );
    }

    #[test]
    fn an_id_is_made_from_its_base_and_a_number() {
        assert!(made_from("warriv", "warriv"));
        assert!(made_from("warriv-51234", "warriv"));
        assert!(made_from("warriv-51234-2", "warriv"));
        assert!(!made_from("warriv-s-rounds-70758", "warriv"));
        assert!(!made_from("warrivs-1", "warriv"));
        assert!(!made_from("warriv-", "warriv"));
        assert!(!made_from("warriv-1-2-3", "warriv"));
    }

    #[test]
    fn only_working_is_mid_turn() {
        assert!(Phase::Working.mid_turn());
        for p in [
            Phase::Idle,
            Phase::Waiting(WaitReason::Permission),
            Phase::Done,
            Phase::Ended,
            Phase::Paused,
        ] {
            assert!(!p.mid_turn(), "{p:?}");
        }
    }

    #[test]
    fn a_folio_follows_its_stream_into_the_conversation_a_clear_began() {
        let mut r = crate::registry::Registry::new();
        r.apply("f1", &ev("UserPromptSubmit"), now());
        let start = HookEvent {
            session_id: "c2".into(),
            agent_id: Some("a1".into()),
            agent_type: Some("general-purpose".into()),
            ..HookEvent::synthetic("SubagentStart")
        };
        // Before: the new conversation's hooks are a stranger's.
        assert_eq!(r.route("f1", &start), crate::registry::Route::Stranger);
        let s = r.get_mut("f1").unwrap();
        assert!(s.follow("c2", now()));
        assert!(!s.follow("c2", now()));
        assert_eq!(s.claude_session_id.as_deref(), Some("c2"));
        let to = crate::registry::Route::To("f1".into());
        assert_eq!(r.route("f1", &start), to);
        r.apply("f1", &start, now());
        let band = &r.get("f1").unwrap().band;
        assert_eq!(band.hirelings.len(), 1);
        assert_eq!(band.hirelings[0].kind, "general-purpose");
    }

    fn ev(name: &str) -> HookEvent {
        HookEvent {
            session_id: "c1".into(),
            cwd: "C:/repo".into(),
            ..HookEvent::synthetic(name)
        }
    }

    fn hook(payload: &str) -> HookEvent {
        HookEvent::from_json(payload.as_bytes()).unwrap()
    }

    fn now() -> SystemTime {
        SystemTime::now()
    }

    fn said(phase: Phase, line: &str) -> Option<(Phase, Option<String>)> {
        Some((phase, Some(line.to_string())))
    }

    fn heavy(waiting: bool) -> HookEvent {
        let queued = crate::heavy::Queued {
            waiting,
            holders: Vec::new(),
        };
        HookEvent {
            tool_input: serde_json::to_value(queued).ok(),
            ..HookEvent::synthetic(HookEvent::HEAVY)
        }
    }

    #[test]
    fn a_heavy_wait_shows_until_it_ends_or_goes_quiet() {
        let mut s = Session::new("t", "t", "C:/repo");
        let t0 = now();
        s.apply(&ev("UserPromptSubmit"), t0);
        assert!(!s.apply(&heavy(true), t0));
        assert_eq!(s.queued_line(t0).as_deref(), Some("queued for heavy"));
        let stale = t0 + Duration::from_secs(crate::heavy::QUEUED_STALE);
        assert_eq!(s.queued_line(stale), None);
        s.apply(&heavy(true), t0);
        s.apply(&heavy(false), t0);
        assert_eq!(s.queued_line(t0), None);
        // A turn that ended while it waited shows no queue.
        s.apply(&heavy(true), t0);
        s.apply(&ev("Stop"), t0);
        assert_eq!(s.queued_line(t0), None);
    }

    #[test]
    fn a_session_without_hooks_takes_the_programs_word() {
        let mut s = Session::new("t", "t", "C:/repo");
        let t0 = now();
        assert!(s.hear_program(said(Phase::Working, "build"), t0));
        assert_eq!(
            (s.phase.clone(), s.last_line.as_str()),
            (Phase::Working, "build")
        );
        assert!(s.hear_program(said(Phase::Done, "built"), t0));
        assert!(s.unseen);
        // Cleared: back at rest.
        assert!(s.hear_program(None, t0));
        assert_eq!(s.phase, Phase::Idle);
    }

    #[test]
    fn hooks_win_where_both_speak() {
        let mut s = Session::new("t", "t", "C:/repo");
        let t0 = now();
        s.apply(&ev("UserPromptSubmit"), t0);
        s.apply(&ev("Stop"), t0);
        assert!(!s.hear_program(said(Phase::Working, "x"), t0));
        assert_eq!(s.phase, Phase::Done);
        s.apply(&ev("UserPromptSubmit"), t0);
        assert!(!s.hear_program(said(Phase::Idle, "x"), t0));
        assert_eq!(s.phase, Phase::Working);
    }

    #[test]
    fn a_turn_the_program_ended_with_no_hook_ends_after_a_while() {
        let mut s = Session::new("t", "t", "C:/repo");
        let t0 = now();
        s.apply(&ev("UserPromptSubmit"), t0);
        let t1 = t0 + Duration::from_secs(1);
        s.hear_program(said(Phase::Idle, "interrupted"), t1);
        assert!(!s.weigh_program(t1 + LOST_HOOK - Duration::from_secs(1)));
        assert!(s.weigh_program(t1 + LOST_HOOK));
        assert_eq!(s.phase, Phase::Idle);
    }

    #[test]
    fn a_hook_after_the_program_spoke_overrules_it() {
        let mut s = Session::new("t", "t", "C:/repo");
        let t0 = now();
        s.apply(&ev("UserPromptSubmit"), t0);
        let t1 = t0 + Duration::from_secs(1);
        s.hear_program(said(Phase::Waiting(WaitReason::Permission), "x"), t1);
        s.apply(&ev("PostToolUse"), t1 + Duration::from_secs(1));
        assert!(!s.weigh_program(t1 + LOST_HOOK * 2));
        assert_eq!(s.phase, Phase::Working);
    }

    #[test]
    fn the_program_does_not_wake_a_paused_session() {
        let mut s = Session::new("t", "t", "C:/repo");
        s.apply(&HookEvent::synthetic(HookEvent::PAUSE), now());
        assert!(!s.hear_program(said(Phase::Working, "x"), now()));
        assert_eq!(s.phase, Phase::Paused);
    }

    #[test]
    fn the_mods_roster_says_which_subagents_run_and_their_type() {
        let mut s = Session::new("t", "t", "C:/repo");
        let t0 = now();
        s.apply(&ev("UserPromptSubmit"), t0);
        s.apply(
            &HookEvent {
                agent_id: Some("a1".into()),
                agent_type: Some("Explore".into()),
                ..ev(HookEvent::SPAWN)
            },
            t0,
        );
        // Spawned, roster not caught up: counted, with its type.
        assert_eq!(s.subagent_types(t0), vec!["Explore"]);
        let agent = |id: &str, ty: &str, status: &str| ModAgent {
            agent_id: id.into(),
            agent_type: ty.into(),
            status: status.into(),
            ..Default::default()
        };
        let roster = |agents| HookEvent {
            agents: Some(agents),
            ..ev(HookEvent::AGENTS)
        };
        s.apply(
            &roster(vec![
                agent("a1", "Explore", "running"),
                agent("a2", "general-purpose", "waiting"),
                agent("a3", "Plan", "completed"),
            ]),
            t0,
        );
        // Long past the quiet guess, the roster still holds them.
        let later = t0 + Duration::from_secs(300);
        assert_eq!(s.subagent_types(later), vec!["Explore", "general-purpose"]);
        // It ends when the mod says so, however recently it was heard.
        s.apply(&roster(vec![agent("a1", "Explore", "completed")]), later);
        assert_eq!(s.subagents(later), 0);
        // The process going forgets the roster and the types.
        s.apply(&ev("SessionEnd"), later);
        assert!(s.roster.is_none() && s.agent_types.is_empty());
    }

    #[test]
    fn background_agents_work_on_past_the_primary_s_stop() {
        let mut s = Session::new("t", "t", "C:/repo");
        let t0 = now();
        let running = |id: &str| ModAgent {
            agent_id: id.into(),
            agent_type: "Explore".into(),
            status: "running".into(),
            ..Default::default()
        };
        s.apply(&ev("UserPromptSubmit"), t0);
        s.apply(
            &HookEvent {
                agents: Some(vec![running("a1"), running("a2")]),
                ..ev(HookEvent::AGENTS)
            },
            t0,
        );
        assert_eq!(s.agents_alone(t0), 0, "the primary works too");
        s.apply(&ev("Stop"), t0);
        assert_eq!(s.phase, Phase::Done);
        let later = t0 + Duration::from_secs(300);
        assert_eq!(s.agents_alone(later), 2, "the roster outlives the turn");
        s.apply(
            &HookEvent {
                agents: Some(vec![running("a2")]),
                ..ev(HookEvent::AGENTS)
            },
            later,
        );
        assert_eq!(s.agents_alone(later), 1);
        // Woken by a2's report: the primary is at work again.
        s.apply(&ev("UserPromptSubmit"), later);
        assert_eq!(s.agents_alone(later), 0);
        assert_eq!(s.subagents(later), 1);
    }

    fn launched(agent: &str, call: &str) -> HookEvent {
        HookEvent {
            tool_name: Some("Agent".into()),
            tool_input: Some(serde_json::json!({ "prompt": "x" })),
            tool_response: Some(
                serde_json::json!({ "status": "async_launched", "agentId": agent }),
            ),
            tool_use_id: Some(call.into()),
            ..ev("PostToolUse")
        }
    }

    fn notified(kind: &str) -> HookEvent {
        HookEvent {
            notification_type: Some(kind.into()),
            ..ev("Notification")
        }
    }

    #[test]
    fn a_terminal_works_until_its_background_agent_reports() {
        let mut s = Session::new("t", "t", "C:/repo");
        s.apply(&ev("UserPromptSubmit"), now());
        s.apply(&launched("a1", "toolu_a"), now());
        s.apply(&ev("Stop"), now());
        assert_eq!(s.phase, Phase::Working);
        // Idle is that wait; a real question still shows.
        s.apply(&notified("idle_prompt"), now());
        assert_eq!(s.phase, Phase::Working);
        s.apply(&notified("permission_prompt"), now());
        assert_eq!(s.phase, Phase::Waiting(WaitReason::Permission));
        s.apply(&ev("PostToolUse"), now());
        s.apply(&notified("agent_needs_input"), now());
        assert_eq!(s.phase, Phase::Waiting(WaitReason::Input));

        let report = "<task-notification><tool-use-id>toolu_a</tool-use-id>\
                      <status>completed</status></task-notification>";
        s.apply(
            &HookEvent {
                user_prompt: Some(report.into()),
                ..ev("UserPromptSubmit")
            },
            now(),
        );
        s.apply(&ev("Stop"), now());
        assert_eq!(s.phase, Phase::Done);
    }

    #[test]
    fn a_folio_works_until_its_stream_lists_no_agent() {
        let explore = |id: &str| (id.to_string(), "Explore".to_string());
        let mut s = Session::new("t", "t", "C:/repo");
        s.apply(&ev("UserPromptSubmit"), now());
        s.apply(&launched("a1", "toolu_a"), now());
        s.apply(&launched("a2", "toolu_b"), now());
        // A dev server of its own beside them, which outlives them.
        s.apply(
            &HookEvent {
                tool_name: Some("Bash".into()),
                tool_input: Some(
                    serde_json::json!({ "command": "npm run dev", "run_in_background": true }),
                ),
                tool_response: Some(serde_json::json!({ "backgroundTaskId": "b1" })),
                tool_use_id: Some("toolu_dev".into()),
                ..ev("PostToolUse")
            },
            now(),
        );
        s.hear_stream(Some(3), Some(vec![explore("a1"), explore("a2")]), vec![]);
        s.apply(&ev("Stop"), now());
        assert_eq!(s.phase, Phase::Working);
        s.hear_stream(Some(2), Some(vec![explore("a2")]), vec![]);
        assert_eq!(s.loot.outstanding, ["toolu_b", "toolu_dev"]);
        s.apply(&ev("Stop"), now());
        assert_eq!(s.phase, Phase::Working);
        s.hear_stream(Some(1), Some(vec![]), vec![]);
        s.apply(&ev("Stop"), now());
        assert_eq!(s.phase, Phase::Done);
        assert_eq!(s.loot.outstanding, ["toolu_dev"]);
        // Asleep on a wakeup it set is still a wait.
        s.apply(
            &HookEvent {
                tool_name: Some("ScheduleWakeup".into()),
                ..ev("PostToolUse")
            },
            now(),
        );
        s.apply(&ev("Stop"), now());
        assert_eq!(s.phase, Phase::Working);
    }

    #[test]
    fn a_build_out_holds_a_folio_and_its_restart_and_a_dev_server_does_not() {
        let mut s = Session::new("t", "t", "C:/repo");
        s.apply(&ev("UserPromptSubmit"), now());
        s.hear_stream(Some(2), Some(vec![]), vec!["h1".into()]);
        s.apply(&ev("Stop"), now());
        assert_eq!(s.phase, Phase::Working);
        assert!(!s.free_to_restart(None));
        // Whatever the tile came to say meanwhile.
        s.phase = Phase::Done;
        assert!(!s.free_to_restart(None));
        s.phase = Phase::Waiting(WaitReason::Error(RATE_LIMIT.into()));
        assert!(s.free_to_restart(None), "a limit leaves it nothing to do");

        s.phase = Phase::Working;
        s.hear_stream(Some(1), Some(vec![]), vec![]);
        s.apply(&ev("Stop"), now());
        assert_eq!(s.phase, Phase::Done, "only the dev server runs on");
        assert!(s.free_to_restart(None));
    }

    #[test]
    fn a_question_does_not_free_a_terminal_whose_agents_are_out() {
        let mut s = Session::new("t", "t", "C:/repo");
        s.apply(&ev("UserPromptSubmit"), now());
        s.apply(&launched("a1", "toolu_a"), now());
        for reason in [WaitReason::Input, WaitReason::Error("server_error".into())] {
            s.phase = Phase::Waiting(reason);
            assert!(!s.free_to_restart(None));
        }
        s.phase = Phase::Waiting(WaitReason::Error(RATE_LIMIT.into()));
        assert!(s.free_to_restart(None));
        s.phase = Phase::Waiting(WaitReason::Input);
        s.loot.forget_work();
        assert!(s.free_to_restart(None));
    }

    #[test]
    fn a_folio_s_wait_is_its_builds_and_not_its_dev_server() {
        let mut s = Session::new("t", "t", "C:/repo");
        s.loot.outstanding.push("toolu_dev".into());
        s.hear_stream(Some(1), Some(vec![]), vec![]);
        assert!(!s.waiting_on_own_work(), "the runner may nudge it");
        // An agent off the list, waiting on its own build.
        s.hear_stream(Some(2), Some(vec![]), vec!["h1".into()]);
        assert!(s.waiting_on_own_work());
        s.hear_stream(Some(2), Some(vec![("a1".into(), "Explore".into())]), vec![]);
        assert!(s.waiting_on_own_work());
    }

    #[test]
    fn a_stream_that_has_not_spoken_ends_nothing() {
        let mut s = Session::new("t", "t", "C:/repo");
        s.apply(&launched("a1", "toolu_a"), now());
        s.hear_stream(None, None, vec![]);
        s.apply(&ev("Stop"), now());
        assert_eq!(s.phase, Phase::Working);
    }

    #[test]
    fn a_headless_stream_speaks_for_its_agents_where_the_mod_does_not() {
        let mut s = Session::new("t", "t", "C:/repo");
        let t0 = now();
        s.apply(&ev("UserPromptSubmit"), t0);
        // A subagent's hook and the stream's set name the same agent once.
        s.apply(
            &HookEvent {
                agent_id: Some("a1".into()),
                ..ev("PreToolUse")
            },
            t0,
        );
        s.stream_agents = Some(vec![("a1".into(), "Explore".into())]);
        s.apply(&ev("Stop"), t0);
        assert_eq!(s.subagent_types(t0), vec!["Explore"]);
        assert_eq!(s.phase, Phase::Working, "its agent still works");
        assert_eq!(s.subagents(t0), 1);
        // The mod's roster, once it speaks, wins.
        s.apply(
            &HookEvent {
                agents: Some(vec![]),
                ..ev(HookEvent::AGENTS)
            },
            t0,
        );
        assert_eq!(s.subagents(t0), 0);
        // And the process going forgets both.
        s.apply(&ev("SessionEnd"), t0);
        assert!(s.stream_agents.is_none());
    }

    #[test]
    fn a_roster_left_behind_cannot_keep_agents_at_work() {
        let roster = HookEvent {
            agents: Some(vec![ModAgent {
                agent_id: "a1".into(),
                status: "running".into(),
                ..Default::default()
            }]),
            ..ev(HookEvent::AGENTS)
        };
        let t0 = now();
        // Nothing heard from the session for long: the mod went with it.
        let mut s = Session::new("t", "t", "C:/repo");
        s.apply(&roster, t0);
        s.apply(&ev("Stop"), t0);
        assert_eq!(s.agents_alone(t0 + ROSTER_STALE / 2), 1);
        assert_eq!(s.agents_alone(t0 + ROSTER_STALE), 0);
        // A subagent's hook keeps it believed.
        s.apply(
            &HookEvent {
                agent_id: Some("a1".into()),
                ..ev("PreToolUse")
            },
            t0 + ROSTER_STALE / 2,
        );
        assert_eq!(s.agents_alone(t0 + ROSTER_STALE), 1);
        // A new process starts with none until its mod lists them.
        for end in ["SessionStart", HookEvent::PAUSE] {
            let mut s = Session::new("t", "t", "C:/repo");
            s.apply(&roster, t0);
            s.apply(&ev(end), t0);
            assert_eq!(s.subagents(t0), 0, "{end}");
        }
    }

    #[test]
    fn a_roster_from_an_older_mod_has_no_start() {
        let a: ModAgent = serde_json::from_str(r#"{"agent_id":"a1","status":"running"}"#).unwrap();
        assert_eq!(a.started_ms, None);
        let b: ModAgent =
            serde_json::from_str(r#"{"agent_id":"a1","started_ms":1761300000000}"#).unwrap();
        assert_eq!(b.started_ms, Some(1_761_300_000_000));
    }

    #[test]
    fn subagents_are_counted_while_they_are_heard_from() {
        let mut s = Session::new("t", "t", "C:/repo");
        let t0 = now();
        s.apply(&ev("UserPromptSubmit"), t0);
        let sub = |id: &str| HookEvent {
            agent_id: Some(id.into()),
            tool_name: Some("Read".into()),
            ..ev("PreToolUse")
        };
        s.apply(&sub("a1"), t0);
        s.apply(&sub("a2"), t0);
        s.apply(&sub("a1"), t0 + Duration::from_secs(20));
        assert_eq!(s.subagents(t0 + Duration::from_secs(21)), 2);
        // a2 went quiet: done.
        assert_eq!(s.subagents(t0 + Duration::from_secs(40)), 1);
        // A subagent's own stop does not end the turn's count.
        s.apply(
            &HookEvent {
                agent_id: Some("a1".into()),
                ..ev("Stop")
            },
            t0,
        );
        assert_eq!(s.subagents(t0 + Duration::from_secs(21)), 2);
        s.apply(&ev("Stop"), t0 + Duration::from_secs(22));
        assert_eq!(s.subagents(t0 + Duration::from_secs(22)), 0);
    }

    #[test]
    fn a_finished_turn_is_unread_until_identified() {
        let mut s = Session::new("g1", "fix-login", "C:/repo");
        s.apply(&ev("UserPromptSubmit"), now());
        assert!(!s.unread());
        s.apply(&ev("Stop"), now());
        assert!(s.unread());
        assert!(s.identify());
        assert!(!s.unread());
        assert!(!s.identify(), "a second look changes nothing");
    }

    #[test]
    fn the_next_turn_clears_unread_and_its_end_sets_it_again() {
        let mut s = Session::new("g1", "fix-login", "C:/repo");
        s.apply(&ev("Stop"), now());
        s.apply(&ev("UserPromptSubmit"), now());
        assert!(!s.unread());
        assert!(!s.unseen);
        s.apply(&ev("Stop"), now());
        assert!(s.unread());
    }

    #[test]
    fn a_stop_with_a_background_shell_running_is_not_done() {
        let mut s = Session::new("g1", "fix-login", "C:/repo");
        s.apply(&ev("UserPromptSubmit"), now());
        let mut bg = ev("PostToolUse");
        bg.tool_name = Some("Bash".into());
        bg.tool_input =
            Some(serde_json::json!({ "command": "cargo test", "run_in_background": true }));
        s.apply(&bg, now());
        let mut stop = ev("Stop");
        stop.last_assistant_message = Some("Waiting on the tests.".into());
        s.apply(&stop, now());
        assert_eq!(s.phase, Phase::Working);
        assert_eq!(s.last_line, "Waiting on the tests.");
        let mut wake = ev("UserPromptSubmit");
        wake.user_prompt =
            Some("<task-notification><status>completed</status></task-notification>".into());
        s.apply(&wake, now());
        s.apply(&ev("Stop"), now());
        assert_eq!(s.phase, Phase::Done);
    }

    #[test]
    fn a_stop_while_done_and_read_stays_read() {
        let mut s = Session::new("g1", "fix-login", "C:/repo");
        s.apply(&ev("Stop"), now());
        s.identify();
        // No phase change, so nothing new to look at.
        s.apply(&ev("Stop"), now());
        assert!(!s.unread());
    }

    #[test]
    fn happy_path_turn() {
        let mut s = Session::new("g1", "fix-login", "C:/repo");
        assert!(!s.apply(&ev("SessionStart"), now()));
        assert!(s.apply(&ev("UserPromptSubmit"), now()));
        assert_eq!(s.phase, Phase::Working);
        let mut t = ev("PreToolUse");
        t.tool_name = Some("Bash".into());
        assert!(!s.apply(&t, now()));
        assert_eq!(s.last_line, "Bash");
        let mut stop = ev("Stop");
        stop.last_assistant_message = Some("All green.\nDetails...".into());
        assert!(s.apply(&stop, now()));
        assert_eq!(s.phase, Phase::Done);
        assert_eq!(s.last_line, "All green.");
        assert_eq!(s.last_turn.as_deref(), Some("All green.\nDetails..."));
    }

    #[test]
    fn the_whole_last_prompt_is_kept() {
        let mut s = Session::new("g1", "fix-login", "C:/repo");
        let mut p = ev("UserPromptSubmit");
        p.user_prompt = Some(
            "Use 4210.
Always."
                .into(),
        );
        s.apply(&p, now());
        assert_eq!(s.last_line, "Use 4210.");
        assert_eq!(
            s.last_prompt.as_deref(),
            Some(
                "Use 4210.
Always."
            )
        );
    }

    #[test]
    fn a_cd_does_not_move_the_session() {
        let mut s = Session::new("g1", "x", "C:/repo");
        let mut e = ev("PreToolUse");
        e.cwd = "C:/repo/crates/ui/src".into();
        s.apply(&e, now());
        assert_eq!(s.cwd, "C:/repo");
        // A session registered without a folder takes the first one it hears.
        let mut s = Session::new("g2", "x", "");
        s.apply(&e, now());
        assert_eq!(s.cwd, "C:/repo/crates/ui/src");
    }

    #[test]
    fn permission_lights_up_and_clears() {
        let mut s = Session::new("g1", "x", "");
        s.apply(&ev("UserPromptSubmit"), now());
        let mut p = ev("PermissionRequest");
        p.tool_name = Some("Edit".into());
        assert!(s.apply(&p, now()));
        assert_eq!(s.phase, Phase::Waiting(WaitReason::Permission));
        assert_eq!(s.last_line, "waiting on Edit");
        assert_eq!(s.waits_on.as_deref(), Some("Edit"));
        assert!(s.apply(&ev("PostToolUse"), now()));
        assert_eq!(s.phase, Phase::Working);
        assert_eq!(s.waits_on, None);
    }

    #[test]
    fn a_waiting_line_names_the_mcp_tool_by_its_own_name() {
        assert_eq!(
            waiting_on("mcp__horadric__browser_click"),
            "waiting on browser_click"
        );
        assert_eq!(
            waiting_on("mcp__claude_ai_Slack__slack_send_message"),
            "waiting on slack_send_message"
        );
        assert_eq!(waiting_on("Bash"), "waiting on Bash");
        assert_eq!(waiting_on("mcp__odd"), "waiting on mcp__odd");
    }

    #[test]
    fn the_permission_notification_keeps_the_tool_it_waits_on() {
        // As Claude Code 2.1.296 sends them: the request names the tool,
        // the notification that follows only says so in words.
        let mut s = Session::new("g1", "x", "");
        s.apply(&ev("UserPromptSubmit"), now());
        let mut p = ev("PermissionRequest");
        p.tool_name = Some("mcp__pinger__ping_box".into());
        s.apply(&p, now());
        let mut n = ev("Notification");
        n.notification_type = Some("permission_prompt".into());
        n.message = Some("Claude needs your permission to use Ping the box".into());
        assert!(!s.apply(&n, now()));
        assert_eq!(s.last_line, "waiting on ping_box");
        assert_eq!(s.waits_on.as_deref(), Some("mcp__pinger__ping_box"));

        // With no tool known, the message is the best there is.
        let mut s = Session::new("g2", "x", "");
        s.apply(&ev("UserPromptSubmit"), now());
        assert!(s.apply(&n, now()));
        assert_eq!(
            s.last_line,
            "Claude needs your permission to use Ping the box"
        );
        assert_eq!(s.waits_on, None);

        // An agent that names the tool in the notification itself.
        let mut s = Session::new("g3", "x", "");
        s.apply(&ev("UserPromptSubmit"), now());
        n.tool_name = Some("bash".into());
        s.apply(&n, now());
        assert_eq!(s.last_line, "waiting on bash");
        s.apply(&ev("Stop"), now());
        assert_eq!(s.waits_on, None);
    }

    #[test]
    fn a_permission_request_says_what_it_asks_until_answered() {
        let mut s = Session::new("g1", "x", "");
        s.apply(&ev("UserPromptSubmit"), now());
        let mut p = ev("PermissionRequest");
        p.tool_name = Some("Bash".into());
        p.tool_input = Some(serde_json::json!({"command": "cargo test"}));
        p.permission_suggestions = Some(serde_json::json!([{"type": "addRules"}]));
        let asked = now();
        s.apply(&p, asked);
        let a = s.ask.clone().unwrap();
        assert_eq!(
            (a.kind.word(), a.detail.as_str()),
            ("permission", "cargo test")
        );
        assert_eq!(a.options.len(), 3);
        assert_eq!(a.since, asked);
        // The notification after it changes nothing about the ask.
        let mut n = ev("Notification");
        n.notification_type = Some("permission_prompt".into());
        n.message = Some("Claude needs your permission to use Bash".into());
        s.apply(&n, now());
        assert_eq!(s.ask, Some(a));
        s.apply(&ev("PostToolUse"), now());
        assert_eq!(s.ask, None);
    }

    #[test]
    fn claude_code_2_1_296s_own_payloads_make_the_asks() {
        // As a real Haiku session sent them, ids and paths cut.
        let hook = |json: &str| HookEvent::from_json(json.as_bytes()).unwrap();
        let mut s = Session::new("g1", "x", "");
        s.apply(&ev("UserPromptSubmit"), now());
        s.apply(&hook(r#"{"session_id":"c1","hook_event_name":"PermissionRequest","permission_mode":"default","tool_name":"Bash","tool_input":{"command":"echo hello > out.txt","description":"Write \"hello\" to out.txt"},"permission_suggestions":[{"type":"addDirectories","directories":["C:/p"],"destination":"session"}]}"#), now());
        s.apply(&hook(r#"{"session_id":"c1","hook_event_name":"Notification","message":"Claude needs your permission","notification_type":"permission_prompt"}"#), now());
        let a = s.ask.clone().unwrap();
        assert_eq!(a.detail, "echo hello > out.txt");
        let keys: Vec<_> = a.options.iter().map(|c| c.keys.as_str()).collect();
        assert_eq!(keys, ["1", "2", "\u{1b}"]);
        s.apply(&hook(r#"{"session_id":"c1","hook_event_name":"PostToolUse","tool_name":"Bash","tool_input":{"command":"echo hello > out.txt","description":"Write \"hello\" to out.txt"}}"#), now());

        s.apply(&hook(r#"{"session_id":"c1","hook_event_name":"PermissionRequest","tool_name":"AskUserQuestion","tool_input":{"questions":[{"question":"Tabs or spaces?","header":"Indentation","options":[{"label":"Tabs","description":"Use tab characters"},{"label":"Spaces","description":"Use space characters"}],"multiSelect":false}]}}"#), now());
        let a = s.ask.clone().unwrap();
        assert_eq!(
            (a.kind.word(), a.detail.as_str()),
            ("question", "Tabs or spaces?")
        );
        assert_eq!(a.options[1].label, "Spaces");
    }

    #[test]
    fn an_ask_user_question_is_a_question() {
        let mut s = Session::new("g1", "x", "");
        s.apply(&ev("UserPromptSubmit"), now());
        let mut p = ev("PermissionRequest");
        p.tool_name = Some("AskUserQuestion".into());
        p.tool_input = Some(serde_json::json!({"questions": [
            {"question": "Tabs or spaces?", "options": [{"label": "Tabs"}, {"label": "Spaces"}]}
        ]}));
        s.apply(&p, now());
        let a = s.ask.clone().unwrap();
        assert_eq!(
            (a.kind.word(), a.detail.as_str()),
            ("question", "Tabs or spaces?")
        );
        assert_eq!(a.options[1].keys, "2");
    }

    #[test]
    fn waiting_without_a_tool_asks_in_the_notifications_words() {
        let mut s = Session::new("g1", "x", "");
        s.apply(&ev("UserPromptSubmit"), now());
        let mut n = ev("Notification");
        n.notification_type = Some("permission_prompt".into());
        n.message = Some("Claude needs your permission".into());
        s.apply(&n, now());
        let a = s.ask.clone().unwrap();
        assert_eq!((a.kind.word(), a.tool.clone()), ("permission", None));
        assert_eq!(a.detail, "Claude needs your permission");

        let mut s = Session::new("g2", "x", "");
        s.apply(&ev("UserPromptSubmit"), now());
        n.notification_type = Some("elicitation_dialog".into());
        n.message = Some("Pick a server".into());
        s.apply(&n, now());
        assert_eq!(s.ask.as_ref().map(|a| a.kind.word()), Some("input"));
        // A failed turn waits too, but asks nothing.
        let mut f = ev("StopFailure");
        f.error_type = Some("rate_limit".into());
        s.apply(&f, now());
        assert_eq!(s.ask, None);
    }

    #[test]
    fn a_prompt_holds_the_phase_while_other_tools_go_on() {
        let hook = |name: &str, agent: &str, tool: &str, input: &str| HookEvent {
            session_id: "c1".into(),
            agent_id: (!agent.is_empty()).then(|| agent.into()),
            tool_name: Some(tool.into()),
            tool_input: Some(serde_json::json!({ "command": input })),
            ..HookEvent::synthetic(name)
        };
        let mut s = Session::new("g1", "x", "");
        s.apply(&ev("UserPromptSubmit"), now());
        assert!(s.apply(&hook("PermissionRequest", "", "Bash", "rm"), now()));
        assert!(!s.apply(&hook("PostToolUse", "", "Read", "b"), now()));
        assert!(!s.apply(&hook("PreToolUse", "", "Read", "c"), now()));
        assert_eq!(s.phase, Phase::Waiting(WaitReason::Permission));
        assert_eq!(
            (
                s.ask.as_ref().unwrap().detail.as_str(),
                s.last_line.as_str()
            ),
            ("rm", "waiting on Bash")
        );
        // Answered here, it is not there to be answered twice.
        assert!(s.prompt_answered(now()));
        assert_eq!(
            (&s.phase, &s.ask, s.last_line.as_str()),
            (&Phase::Working, &None, "Read")
        );
        assert!(!s.prompt_answered(now()));

        // A subagent asks after the turn that sent it.
        s.apply(&ev("Stop"), now());
        assert!(s.apply(&hook("PermissionRequest", "a1", "Bash", "mv"), now()));
        assert_eq!(s.ask.as_ref().unwrap().detail, "mv");
        assert_eq!(s.last_line, "agent waiting on Bash");
        assert!(s.apply(&hook("PostToolUse", "a1", "Bash", "mv"), now()));
        assert_eq!((&s.phase, &s.ask), (&Phase::Done, &None));
    }

    #[test]
    fn a_session_attached_again_is_unsure_until_its_turn_is_over() {
        let mut s = Session::new("g1", "x", "");
        s.apply(&ev("UserPromptSubmit"), now());
        let mut p = ev("PermissionRequest");
        p.tool_name = Some("Bash".into());
        s.apply(&p, now());
        let open = s.prompts.open();
        let mut again = Session::new("g1", "x", "");
        again.apply(&HookEvent::synthetic(HookEvent::REGISTER), now());
        again.attached(open, false, now());
        assert_eq!(again.phase, Phase::Waiting(WaitReason::Permission));
        assert!(again.ask.is_some() && again.unsure);
        again.prompt_answered(now());
        assert!(again.unsure, "another may stand behind it");
        again.apply(&ev("Stop"), now());
        assert!(!again.unsure);
    }

    #[test]
    fn claude_quit_mid_turn_and_a_process_exit_just_end() {
        let mut s = Session::new("g1", "x", "");
        s.apply(&ev("UserPromptSubmit"), now());
        s.apply(&ev("SessionEnd"), now());
        assert_eq!(s.phase, Phase::Ended);
        let mut s = Session::new("g2", "x", "");
        s.apply(&ev("UserPromptSubmit"), now());
        s.apply(&HookEvent::synthetic("SessionEnd"), now());
        assert_eq!(s.phase, Phase::Ended);
    }

    #[test]
    fn idle_after_done_stays_done() {
        let mut s = Session::new("g1", "x", "");
        s.apply(&ev("UserPromptSubmit"), now());
        s.apply(&ev("Stop"), now());
        let mut n = ev("Notification");
        n.notification_type = Some("idle_prompt".into());
        assert!(!s.apply(&n, now()));
        assert_eq!(s.phase, Phase::Done);
    }

    #[test]
    fn idle_while_working_means_question() {
        let mut s = Session::new("g1", "x", "");
        s.apply(&ev("UserPromptSubmit"), now());
        let mut n = ev("Notification");
        n.notification_type = Some("idle_prompt".into());
        n.message = Some("Claude is waiting for your input".into());
        assert!(s.apply(&n, now()));
        assert_eq!(s.phase, Phase::Waiting(WaitReason::Input));
    }

    #[test]
    fn subagent_events_are_ignored() {
        let mut s = Session::new("g1", "x", "");
        s.apply(&ev("UserPromptSubmit"), now());
        let mut stop = ev("Stop");
        stop.agent_id = Some("sub-1".into());
        assert!(!s.apply(&stop, now()));
        assert_eq!(s.phase, Phase::Working);
    }

    #[test]
    fn the_mods_reports_never_move_the_phase() {
        let mut s = Session::new("g1", "x", "");
        s.apply(&ev("UserPromptSubmit"), now());
        s.apply(&ev("Stop"), now());
        let spawn = HookEvent {
            agent_id: Some("a1".into()),
            agent_type: Some("Explore".into()),
            ..ev(HookEvent::SPAWN)
        };
        assert!(!s.apply(&spawn, now()));
        let roster = HookEvent {
            agents: Some(vec![]),
            ..ev(HookEvent::AGENTS)
        };
        assert!(!s.apply(&roster, now()));
        assert_eq!(s.phase, Phase::Done);
    }

    #[test]
    fn compaction_does_not_reset() {
        let mut s = Session::new("g1", "x", "");
        s.apply(&ev("UserPromptSubmit"), now());
        let mut c = ev("SessionStart");
        c.source = Some("compact".into());
        assert!(!s.apply(&c, now()));
        assert_eq!(s.phase, Phase::Working);
    }

    #[test]
    fn clear_and_resume_do_not_end_the_session() {
        for reason in ["clear", "resume"] {
            let mut s = Session::new("g1", "x", "");
            s.apply(&ev("UserPromptSubmit"), now());
            s.apply(&ev("Stop"), now());
            let mut end = ev("SessionEnd");
            end.reason = Some(reason.into());
            s.apply(&end, now());
            assert_eq!(s.phase, Phase::Idle, "{reason}");
        }
    }

    #[test]
    fn exit_ends_the_session() {
        let mut s = Session::new("g1", "x", "");
        let mut end = ev("SessionEnd");
        end.reason = Some("prompt_input_exit".into());
        assert!(s.apply(&end, now()));
        assert_eq!(s.phase, Phase::Ended);
    }

    #[test]
    fn failure_waits_with_reason() {
        let mut s = Session::new("g1", "x", "");
        s.apply(&ev("UserPromptSubmit"), now());
        let mut f = ev("StopFailure");
        f.error_type = Some("rate_limit".into());
        assert!(s.apply(&f, now()));
        assert_eq!(
            s.phase,
            Phase::Waiting(WaitReason::Error("rate_limit".into()))
        );
    }

    #[test]
    fn claude_id_follows_the_latest_real_one() {
        let mut s = Session::new("g1", "x", "");
        s.apply(&HookEvent::synthetic(HookEvent::REGISTER), now());
        assert_eq!(s.claude_session_id, None);
        s.apply(&ev("SessionStart"), now());
        assert_eq!(s.claude_session_id.as_deref(), Some("c1"));
        let mut cleared = ev("SessionStart");
        cleared.session_id = "c2".into();
        cleared.source = Some("clear".into());
        s.apply(&cleared, now());
        assert_eq!(s.claude_session_id.as_deref(), Some("c2"));
        assert!(!s.prompted);
        let mut prompt = ev("UserPromptSubmit");
        prompt.session_id = "c2".into();
        s.apply(&prompt, now());
        assert!(s.prompted);
    }

    #[test]
    fn another_conversation_under_the_same_tag_is_ignored() {
        let mut s = Session::new("g1", "x", "");
        s.apply(&ev("UserPromptSubmit"), now());
        s.apply(&ev("Stop"), now());
        let activity = s.activity.len();
        let mut stranger = ev("PreToolUse");
        stranger.session_id = "bg".into();
        stranger.tool_name = Some("Bash".into());
        assert!(!s.apply(&stranger, now()));
        assert_eq!(s.phase, Phase::Done);
        assert_eq!(s.claude_session_id.as_deref(), Some("c1"));
        assert_eq!(s.tool, None);
        assert_eq!(s.activity.len(), activity);
    }

    #[test]
    fn clear_and_resume_let_the_next_conversation_in() {
        for reason in ["clear", "resume"] {
            let mut s = Session::new("g1", "x", "");
            s.apply(&ev("UserPromptSubmit"), now());
            let mut end = ev("SessionEnd");
            end.reason = Some(reason.into());
            s.apply(&end, now());
            assert_eq!(s.claude_session_id, None);
            let mut next = ev("UserPromptSubmit");
            next.session_id = "c2".into();
            assert!(s.apply(&next, now()));
            assert_eq!(s.claude_session_id.as_deref(), Some("c2"));
            assert_eq!(s.phase, Phase::Working);
        }
    }

    #[test]
    fn a_command_waits_for_the_prompt_and_for_any_draft() {
        let t = |secs| SystemTime::UNIX_EPOCH + Duration::from_secs(secs);
        let mut s = Session::new("g1", "x", "");
        s.apply(&ev("SessionStart"), t(1));
        assert!(!s.free_for_command(None), "screen not up yet");
        s.status = Some(Status::default());
        assert!(s.free_for_command(None));
        assert!(!s.free_for_command(Some(t(2))), "typed, never sent");
        s.apply(&ev("UserPromptSubmit"), t(3));
        assert!(!s.free_for_command(Some(t(2))), "mid turn");
        s.apply(&ev("Stop"), t(4));
        assert!(s.free_for_command(Some(t(2))));
        assert!(s.free_for_command(Some(t(3))));
        assert!(!s.free_for_command(Some(t(5))), "a draft since");
        s.apply(&ev("PermissionRequest"), t(6));
        assert!(!s.free_for_command(None));
        s.shell = true;
        s.phase = Phase::Idle;
        assert!(!s.free_for_command(None));
    }

    #[test]
    fn a_restart_waits_for_the_turn_and_any_draft_but_not_a_question() {
        let t = |secs| SystemTime::UNIX_EPOCH + Duration::from_secs(secs);
        let mut s = Session::new("g1", "x", "");
        s.apply(&ev("SessionStart"), t(1));
        assert!(s.free_to_restart(None), "no status line needed");
        assert!(!s.free_to_restart(Some(t(2))), "typed, never sent");
        s.apply(&ev("UserPromptSubmit"), t(3));
        assert!(!s.free_to_restart(None), "mid turn");
        s.apply(&ev("PermissionRequest"), t(4));
        assert!(s.free_to_restart(Some(t(2))), "the question comes back");
        s.apply(&ev("Stop"), t(5));
        assert!(!s.free_to_restart(Some(t(6))), "a draft since");
        s.shell = true;
        assert!(!s.free_to_restart(None));
    }

    #[test]
    fn pause_and_register_bracket_a_restart() {
        let mut s = Session::new("g1", "x", "");
        s.apply(&ev("UserPromptSubmit"), now());
        assert!(s.apply(&HookEvent::synthetic(HookEvent::PAUSE), now()));
        assert_eq!(s.phase, Phase::Paused);
        assert!(s.apply(&HookEvent::synthetic(HookEvent::REGISTER), now()));
        assert_eq!(s.phase, Phase::Idle);
    }

    fn titled(text: &str, custom: bool) -> HookEvent {
        HookEvent {
            title: Some(Title {
                text: text.into(),
                custom,
            }),
            ..ev("Stop")
        }
    }

    #[test]
    fn claudes_title_replaces_the_folder_name() {
        let mut s = Session::new("horadric.ai-1", "horadric.ai", "");
        let mut e = titled("Tile naming", false);
        e.cwd = "C:\\dev\\Horadric.ai\\".into();
        assert_eq!(s.label(), "horadric.ai");
        s.apply(&e, now());
        assert_eq!(s.label(), "Tile naming");
        // An adopted session is named by its id, which says nothing either.
        let mut s = Session::new("g9", "g9", "C:/elsewhere");
        s.apply(&titled("Tile naming", false), now());
        assert_eq!(s.label(), "Tile naming");
    }

    #[test]
    fn a_worktree_named_after_its_project_takes_claudes_title() {
        let mut s = Session::new("h-1", "horadric.dev", "C:/Github/horadric.dev.session-3");
        s.worktree = Some(Worktree {
            path: "C:/Github/horadric.dev.session-3".into(),
            main: "C:/Github/horadric.dev".into(),
            branch: "session-3".into(),
            ports: None,
        });
        s.apply(&titled("Account switching", false), now());
        assert_eq!(s.label(), "Account switching");
    }

    #[test]
    fn a_given_name_stays_unless_renamed() {
        let mut s = Session::new("fix-login-1", "fix-login", "C:/repo");
        s.apply(&titled("Login redirect loop", false), now());
        assert_eq!(s.label(), "fix-login");
        s.apply(&titled("Login bug", true), now());
        assert_eq!(s.label(), "Login bug");
    }

    #[test]
    fn a_name_given_in_horadric_wins_until_the_next_rename() {
        let mut s = Session::new("g1", "repo", "C:/repo");
        s.apply(&titled("Old name", true), now());
        s.rename(Some("  Login fix "));
        assert_eq!(s.label(), "Login fix");
        // The same `/rename` heard again is not a new one.
        s.apply(&titled("Old name", true), now());
        s.apply(&titled("Made up", false), now());
        assert_eq!(s.label(), "Login fix");
        s.apply(&titled("Newer", true), now());
        assert_eq!(s.label(), "Newer");
        s.rename(Some("Mine"));
        s.rename(Some("   "));
        assert_eq!(s.label(), "Newer");
    }

    #[test]
    fn clear_forgets_the_title() {
        let mut s = Session::new("g1", "repo", "C:/repo");
        s.apply(&titled("Old work", false), now());
        let mut end = ev("SessionEnd");
        end.reason = Some("clear".into());
        s.apply(&end, now());
        assert_eq!(s.label(), "repo");
        s.apply(&titled("Old work", false), now());
        let mut start = ev("SessionStart");
        start.source = Some("clear".into());
        s.apply(&start, now());
        assert_eq!(s.label(), "repo");
    }

    #[test]
    fn the_tool_is_kept_until_the_turn_ends() {
        let mut s = Session::new("g1", "repo", "C:/repo");
        s.apply(&ev("UserPromptSubmit"), now());
        assert_eq!(s.tool, None);
        let mut t = ev("PreToolUse");
        t.tool_name = Some("Grep".into());
        s.apply(&t, now());
        assert_eq!(s.tool.as_deref(), Some("Grep"));
        s.apply(&ev("Notification"), now());
        assert_eq!(s.tool.as_deref(), Some("Grep"));
        s.apply(&ev("Stop"), now());
        assert_eq!(s.tool, None);
    }

    #[test]
    fn activity_fills_the_slices_it_happened_in() {
        let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let mut s = Session::new("g1", "repo", "C:/repo");
        // Four hooks nine minutes ago, one a minute ago.
        for _ in 0..4 {
            s.apply(&ev("PreToolUse"), t0);
        }
        let later = t0 + Duration::from_secs(8 * 60);
        s.apply(&ev("PostToolUse"), later);
        let now = t0 + Duration::from_secs(9 * 60);
        let a = s.activity(now, 10);
        assert_eq!(a.len(), 10);
        assert_eq!(a[0], 1.0, "nine minutes ago is the oldest slice");
        assert_eq!(a[8], 0.5, "one of four, square rooted");
        assert_eq!(a[9], 0.0);
        assert!(a[1..8].iter().all(|&v| v == 0.0));
        // Past the span it is forgotten, and a quiet session is all zero.
        let much_later = t0 + ACTIVITY_SPAN + Duration::from_secs(9 * 60);
        assert!(s.activity(much_later, 10).iter().all(|&v| v == 0.0));
        assert!(Session::new("x", "x", "x")
            .activity(now, 4)
            .iter()
            .all(|&v| v == 0.0));
        assert!(s.activity(now, 0).is_empty());
    }

    #[test]
    fn the_trace_stands_still_on_the_clock_and_says_how_far_it_scrolled() {
        let mut s = Session::new("t", "t", "C:/repo");
        // 20 slices of the ten minute span are 30 s each.
        let base = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        s.activity = vec![base + Duration::from_secs(5)];
        let (bars, into) = s.trace(base + Duration::from_secs(15), 20);
        assert_eq!(bars.len(), 20);
        assert_eq!(bars[19], 1.0);
        assert!((into - 0.5).abs() < 1e-3);
        // A slice later the same event has moved one bar left, not jumped.
        let (bars, into) = s.trace(base + Duration::from_secs(45), 20);
        assert_eq!((bars[18], bars[19]), (1.0, 0.0));
        assert!((into - 0.5).abs() < 1e-3);
        assert_eq!(s.trace(base, 0), (Vec::new(), 0.0));
    }

    #[test]
    fn activity_forgets_what_is_older_than_the_span() {
        let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let mut s = Session::new("g1", "repo", "C:/repo");
        s.apply(&ev("PreToolUse"), t0);
        s.apply(
            &ev("PreToolUse"),
            t0 + ACTIVITY_SPAN + Duration::from_secs(1),
        );
        assert_eq!(s.activity.len(), 1);
    }

    #[test]
    fn a_shell_counts_its_output_at_most_once_a_second() {
        let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let mut s = Session::new("g1", "Terminal", "C:/repo");
        s.touch(t0);
        s.touch(t0 + Duration::from_millis(400));
        assert_eq!(s.activity.len(), 1);
        s.touch(t0 + Duration::from_secs(1));
        assert_eq!(s.activity.len(), 2);
        assert_eq!(s.phase, Phase::Idle);
    }

    #[test]
    fn ages_read_like_a_human_wrote_them() {
        assert_eq!(format_age(Duration::from_secs(40)), "40 s");
        assert_eq!(format_age(Duration::from_secs(12 * 60 + 30)), "12 min");
        assert_eq!(
            format_age(Duration::from_secs(2 * 3600 + 5 * 60)),
            "2 h 05 min"
        );
    }

    #[test]
    fn session_ids_count_seconds_into_the_day() {
        let t = SystemTime::UNIX_EPOCH + Duration::from_secs(3 * 86_400 + 75);
        assert_eq!(session_id("fix-login", t), "fix-login-75");
    }

    #[test]
    fn parses_real_payload_shape() {
        let body = br#"{"session_id":"abc","transcript_path":"x","cwd":"C:/r","hook_event_name":"Notification","notification_type":"permission_prompt","message":"Claude needs your permission to use Bash","permission_mode":"default","unknown_field":1}"#;
        let e = HookEvent::from_json(body).unwrap();
        assert_eq!(e.notification_type.as_deref(), Some("permission_prompt"));
    }
}
