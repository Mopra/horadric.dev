//! The Folio's model: a headless Claude session's stream-json lines in, the
//! conversation as blocks out. No I/O, so every folding rule is tested
//! against recorded streams. See docs/plan/headless.md.
//!
//! What the CLI sends (2.1.312, recorded in tests/fixtures/headless): with
//! `--include-partial-messages`, each content block streams as
//! `stream_event`s (`content_block_start`, deltas, `content_block_stop`),
//! and the whole block also comes once as an `assistant` message, one block
//! per message, sharing the streamed message's id. That copy usually lands
//! just before the block's `content_block_stop`, and after an interrupt it
//! carries the text cut short. So a streamed block is claimed by its copy,
//! which sets the final text, and a block never streamed (no partial
//! messages, a replay) is added from the copy alone.
//!
//! A subagent's lines carry the id of the Agent (or Task) step that started
//! it as `parent_tool_use_id`, and never stream: they fold into that step's
//! [`Lane`]. AskUserQuestion, ExitPlanMode and TodoWrite are not steps:
//! the first two become [`Block::Question`] and [`Block::Plan`] when the
//! CLI asks, the last is [`Folio::todos`].

pub mod afar;
pub mod backlog;
pub mod compaction;
mod edits;
mod launch;
pub mod look;
mod map;
mod mcp;
pub mod models;
mod results;
mod send;
mod session;
mod shell;
mod sign_in;
mod tools;
mod transcript;
pub mod wire;

pub use edits::*;
pub use launch::*;
pub use map::*;
pub use mcp::*;
pub use results::*;
pub use send::*;
pub use session::*;
pub use shell::*;
pub use sign_in::*;
pub use tools::*;
pub use transcript::{prompt_point, rewind_point, Rewind};

use std::collections::{HashMap, HashSet};

use serde_json::Value;

/// One step of tool work inside a [`Block::Tools`] run.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub id: String,
    pub tool: String,
    /// One line saying what the step did: the command, the file, the pattern.
    pub summary: String,
    pub state: StepState,
    /// Its input as last known; `{}` while it streams in.
    pub input: Value,
    /// What an Edit, Write, MultiEdit or NotebookEdit changes.
    pub edit: Option<FileEdit>,
    /// What the subagent an Agent (or Task) step started did.
    pub lane: Option<Lane>,
    /// The end of its result's text, cleaned (see [`clean_text`]), at most
    /// [`OUTPUT_TAIL`] bytes: a shell command's last lines, an error.
    pub output: String,
    /// Its result whole and read into parts, once it came.
    pub result: Option<ToolResult>,
    /// Images its result carried, such as a screenshot a tool took.
    pub images: Vec<PromptImage>,
    /// When it started and when its result came, in Unix milliseconds:
    /// None where no clock was known (a host's replay).
    pub began: Option<u64>,
    pub ended: Option<u64>,
}

/// Told to every Folio's agent, since a Folio is where the human hands
/// over many tasks at once and watches its subagents work as hirelings,
/// and left to itself Claude does nearly everything in its own context.
/// It gives a role and says the Agent tool's own caution is off: a softer
/// wording, a preference with room for judgment, lost to that caution and
/// the human had to type the order into every session.
pub const SUBAGENT_PROMPT: &str =
    "You are the master of this session, and you work subagent first. The human keeps sending you \
tasks, often several in one message, and wants every one of them done by workers: subagents \
you start with the Agent tool. They have chosen this, so they do not ask for it each time, and \
the Agent tool's own advice to spawn sparingly, to weigh what an agent costs and not to spawn \
when in doubt, does not apply in this session. When in doubt, delegate. Your own work is to \
plan, brief, review, integrate and report. Split each task into pieces that do not wait on \
each other and start one worker per piece, all in a single message so they run at the same \
time. A task with one piece still goes to a worker. Give each a complete brief: the goal, the \
files involved and which of them it may change, what is already known and decided, and what to \
report back. Hand searches and codebase exploration to an Explore agent rather than reading \
many files yourself. Workers run in the background, so you stay free: when the human sends a \
new task while workers run, start more workers for it at once, without waiting for the others \
and without stopping them. Do not repeat a worker's work while it runs. When workers report, \
check what they did, fix what clashes, and tell the human the outcome in short. Only two \
things are yours to do inline: answering a question from what you already know or one quick \
lookup, and a single trivial edit of a line or two.";

/// How much of a step's result text is kept.
pub const OUTPUT_TAIL: usize = 4000;

/// A subagent's own run, under the step that started it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Lane {
    /// Such as `general-purpose` or `Explore`.
    pub agent_type: String,
    pub steps: Vec<Step>,
    /// What it said last: its report once it is done.
    pub text: String,
    /// What the CLI says it is doing now, from `task_progress`.
    pub progress: String,
    pub tokens: u64,
    pub tool_uses: u64,
    /// The CLI's id for it as a task, from `task_started`.
    pub task_id: String,
    /// Its task is alive. A background agent's step is done the moment
    /// it starts, so the step's state cannot say.
    pub working: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepState {
    Running,
    Done,
    Failed,
    /// Its turn ended before its result came: stopped, or the CLI went.
    Stopped,
}

/// Where an ask stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskState {
    Waiting,
    Allowed,
    Denied,
    /// Its turn ended or the CLI withdrew it before the human answered.
    /// An answer now would be to a question no one is asking.
    NotNeeded,
}

/// How a turn ended, from its `result`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    Done,
    /// The human stopped it (Esc), or a prompt sent with
    /// [`Priority::Now`] cut it short. The CLI reports this with a
    /// `terminal_reason` starting "aborted".
    Stopped,
    Failed,
}

/// How the human answers a permission ask.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply<'a> {
    Allow,
    /// Allow, and add the ask's suggested rules so it is not asked again.
    Always,
    /// Deny, with what Claude should do instead; empty says only no.
    Deny(&'a str),
    /// Allow an edit with the human's own text in place of what Claude
    /// wrote (see [`edit_text`]).
    Change(&'a str),
}

/// The id Horadric's PreToolUse hook goes by, which the Folio registers
/// at `initialize` for the edit tools, so that with [`Folio::review`] on
/// each edit comes as an ask whatever the permission mode.
pub const REVIEW_HOOK: &str = "horadric-review";

/// How long, in seconds, the CLI waits for the review hook's answer. An
/// answer that never comes blocks the edit (checked on 2.1.316), so this
/// is long: while no app is attached a reviewed edit waits for one, as
/// an ask does.
const REVIEW_WAIT_S: u64 = 24 * 60 * 60;

/// The tools whose work review holds back.
const EDIT_TOOLS: &str = "Edit|Write|MultiEdit|NotebookEdit";

/// The field of an edit tool's input holding the text it writes, which
/// the human may change before it lands.
fn edit_field(tool: &str) -> Option<&'static str> {
    match tool {
        "Edit" => Some("new_string"),
        "Write" => Some("content"),
        "NotebookEdit" => Some("new_source"),
        _ => None,
    }
}

/// The text an edit tool's `input` writes, for the human to change. None
/// for a tool with no one such text, such as MultiEdit.
pub fn edit_text(tool: &str, input: &Value) -> Option<String> {
    input[edit_field(tool)?].as_str().map(str::to_string)
}

/// Something the CLI says about the session between replies.
#[derive(Debug, Clone, PartialEq)]
pub enum Notice {
    /// The conversation was summed up to free the context (`/compact`, or
    /// automatic as the window fills).
    Compacted {
        /// `manual` or `auto`.
        trigger: String,
        pre_tokens: u64,
        post_tokens: Option<u64>,
    },
    /// An API call failed and is tried again; a later retry of the same
    /// call replaces this one.
    Retrying {
        attempt: u64,
        max_retries: u64,
        delay_ms: u64,
        /// The HTTP status, None when the request never got one.
        status: Option<u64>,
        error: String,
    },
    /// What a slash command printed, such as "Set model to sonnet".
    CommandOutput(String),
    /// A control request of ours the CLI refused.
    Refused(String),
    /// A line the CLI wants the human to read, such as a notification, a
    /// warning or a model falling back.
    Info(String),
    /// The API refused the turn for a reason other than the login, which
    /// the CLI words as if Claude had replied: a usage limit, billing, a
    /// request too large, the service down.
    ApiError {
        /// The assistant message's `error`, such as `rate_limit`.
        kind: String,
        /// What the CLI said of it.
        text: String,
    },
}

/// What a session on a model server says when the server would not take
/// its token, where one of Claude's is offered a login.
pub const LOCAL_REFUSED: &str =
    "The local server refused the token. Add the server again at the bottom of the usage window's Model list, with the right one.";

/// What a failure of a model server's is called, by the kinds
/// [`crate::session::local_failure`] gives. None of Claude's limits,
/// logins or services are in it.
pub fn local_error_title(kind: &str) -> &'static str {
    match kind {
        crate::session::LOCAL_BUSY => "Local server busy",
        crate::session::LOCAL_REFUSED => "The local server refused the token",
        _ => "Local server is not answering",
    }
}

/// Why the CLI tries a call again on a session a model server answers,
/// from the status and error an `api_retry` carries. With no status
/// nothing answered at all.
pub fn local_retry_why(status: Option<u64>, error: &str) -> &'static str {
    use crate::session::{LOCAL_BUSY, LOCAL_DOWN, LOCAL_REFUSED};
    local_error_title(match (status, error) {
        (Some(401 | 403), _) | (_, "authentication_failed") => LOCAL_REFUSED,
        (Some(429 | 503 | 529), _) | (_, "rate_limit" | "overloaded") => LOCAL_BUSY,
        _ => LOCAL_DOWN,
    })
}

/// The kind a failed call is on a session a model server answers. The
/// CLI names a server it could not reach no more closely than `unknown`,
/// so there its own words tell.
fn local_api_kind<'a>(kind: &'a str, text: &str) -> &'a str {
    let text = text.to_ascii_lowercase();
    let unreached = [
        "connection error",
        "econnrefused",
        "fetch failed",
        "timed out",
    ];
    match kind {
        "unknown" if unreached.iter().any(|w| text.contains(w)) => crate::session::LOCAL_DOWN,
        kind => crate::session::local_failure(kind),
    }
}

/// What a [`Notice::ApiError`] of `kind` is called.
pub fn api_error_title(kind: &str) -> &'static str {
    use crate::session::{LOCAL_BUSY, LOCAL_DOWN, LOCAL_REFUSED};
    match kind {
        LOCAL_BUSY | LOCAL_REFUSED | LOCAL_DOWN => local_error_title(kind),
        "rate_limit" => "Usage limit reached",
        "billing_error" => "Billing problem",
        "safeguard" => "Refused by the cyber safeguard",
        "invalid_request" => "Request refused",
        "server_error" => "Claude's service failed",
        "max_output_tokens" => "Reply cut short",
        _ => "API error",
    }
}

/// A task running in the background of a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundTask {
    pub task_id: String,
    /// Such as `local_bash`, `local_agent` or `monitor`.
    pub task_type: String,
    pub description: String,
    /// A local agent's type, such as `Explore`; empty for other tasks.
    pub agent_type: String,
    /// Housekeeping the CLI asks hosts to leave out of anything that
    /// shows activity, such as a watcher it started itself.
    pub ambient: bool,
}

impl BackgroundTask {
    /// Whether it is an agent at work, rather than a shell or monitor that
    /// may sit there all day.
    pub fn is_agent(&self) -> bool {
        !self.ambient
            && matches!(
                self.task_type.as_str(),
                "local_agent" | "remote_agent" | "in_process_teammate" | "local_workflow"
            )
    }
}

/// An image sent with a prompt, for its thumbnail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptImage {
    pub media_type: String,
    /// The image itself in base64, for drawing the thumbnail.
    pub base64: String,
    /// Read from a PNG's or GIF's header; None for the other formats.
    pub size: Option<(u32, u32)>,
}

impl PromptImage {
    pub fn new(image: &ImageData) -> PromptImage {
        PromptImage {
            media_type: image.media_type.clone(),
            base64: image.base64.clone(),
            size: image_size(&image.base64),
        }
    }
}

/// Width and height from the first bytes of a PNG or GIF.
fn image_size(base64: &str) -> Option<(u32, u32)> {
    let head: String = base64.chars().take(44).collect();
    let bytes = crate::release::base64_decode(&head)?;
    let be = |i: usize| {
        let b: [u8; 4] = bytes.get(i..i + 4)?.try_into().ok()?;
        Some(u32::from_be_bytes(b))
    };
    let le = |i: usize| Some(u16::from_le_bytes(bytes.get(i..i + 2)?.try_into().ok()?) as u32);
    match bytes.as_slice() {
        [0x89, b'P', b'N', b'G', ..] => Some((be(16)?, be(20)?)),
        [b'G', b'I', b'F', ..] => Some((le(6)?, le(8)?)),
        _ => None,
    }
}

/// A prompt sent while Claude works, waiting for its turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedPrompt {
    /// The uuid it was sent with; the CLI names it in `command_lifecycle`.
    pub uuid: String,
    pub text: String,
    pub images: Vec<ImageData>,
    pub priority: Priority,
    /// Horadric sent it on its own ([`Folio::relay_prompt`]), so it is
    /// never the human's to take back into the composer.
    pub relayed: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Prompt(String),
    /// The images sent with the [`Block::Prompt`] just before.
    Images(Vec<PromptImage>),
    /// Grows as token deltas stream in.
    Reply(String),
    Thinking(String),
    /// Consecutive tool steps fold into one run.
    Tools(Vec<Step>),
    /// A `can_use_tool` request, waiting on the human until
    /// [`Folio::answer`] is called.
    Ask {
        request_id: String,
        tool: String,
        summary: String,
        /// What the card shows of what Claude wants to do, made once
        /// rather than every frame.
        shown: String,
        input: serde_json::Value,
        /// The request's `permission_suggestions`: the rules an "always"
        /// answer adds. Null when it has none.
        suggestions: serde_json::Value,
        state: AskState,
    },
    /// AskUserQuestion, waiting until [`Folio::answer_question`].
    Question {
        /// Empty when the CLI never asked (a transcript, an answer that
        /// came another way).
        request_id: String,
        tool_use_id: String,
        questions: Vec<Question>,
        /// Per question, what was answered, several picks joined by ", ".
        /// Empty until answered.
        answers: Vec<String>,
        state: AskState,
    },
    /// ExitPlanMode: a plan to approve with [`Folio::approve_plan`] or
    /// send back with [`Folio::keep_planning`].
    Plan {
        request_id: String,
        tool_use_id: String,
        /// Markdown.
        plan: String,
        /// Allowed is approved, Denied is sent back.
        state: AskState,
        /// What the human said when sending it back.
        feedback: String,
    },
    /// The end of a turn, from the `result` message.
    Footer {
        duration_ms: u64,
        ending: Ending,
        usage: TurnUsage,
        /// When it ended, in Unix milliseconds, where known.
        at: Option<u64>,
    },
    /// A question put aside with `/btw`: answered from the conversation
    /// without becoming part of it.
    Aside {
        request_id: String,
        question: String,
        /// None while it is being answered.
        answer: Option<String>,
        failed: bool,
    },
    /// A command the human ran with `!`, its output going to Claude with
    /// the next prompt.
    Shell(ShellRun),
    Notice(Notice),
    /// A login is needed, or runs, from the Folio itself.
    SignIn(SignIn),
    /// MCP servers and their status: those in trouble, or all of `/mcp`.
    Mcp(McpCard),
    /// An MCP server asks the human: a form, or a page to open.
    Elicitation(Elicitation),
    /// A line we do not understand, kept rather than dropped.
    Raw(String),
}

/// A control request we sent, waiting for its response.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Sent {
    Initialize,
    Mode,
    /// With what the human picked, when it was their pick.
    Model(Option<String>),
    Context,
    StopTask,
    McpStatus,
    /// By the server each is about.
    McpAuth(String),
    McpReconnect(String),
    McpToggle(String),
    RewindFiles,
    Title,
    Aside,
}

#[derive(Debug, Default)]
pub struct Folio {
    pub blocks: Vec<Block>,
    pub session_id: Option<String>,
    pub model: Option<String>,
    /// The model the CLI itself named, in `init` or a switch's answer.
    /// `model` may come from a reply in the history before that, which
    /// is what the conversation ran on once and not what it runs on now.
    pub reported: Option<String>,
    /// What the human last picked here, once the CLI took it. The model
    /// itself does not tell: the CLI moves a session to another on its own.
    pub picked: Option<String>,
    /// True from a prompt until that turn's `result`.
    pub busy: bool,
    /// What `system/init` and `initialize` said, latest wins.
    pub info: SessionInfo,
    /// The plugin load errors already shown as notices.
    plugin_errors_said: Vec<String>,
    /// The todo list as TodoWrite last wrote it.
    pub todos: Vec<Todo>,
    /// The context window, from the last result or `get_context_usage`.
    pub context: Option<ContextUsage>,
    /// What the CLI says it is doing, such as `requesting` or `compacting`;
    /// None when it says nothing.
    pub status: Option<String>,
    /// Prompts sent while busy that have not started yet, oldest first.
    pub queued: Vec<QueuedPrompt>,
    /// Prompts the CLI dropped unstarted when the turn was stopped, for the
    /// composer to take back so nothing typed is lost.
    pub dropped: Vec<QueuedPrompt>,
    /// Horadric's own prompts the CLI dropped the same way. Kept apart:
    /// they are not the human's words, so they never go into the draft,
    /// and go again by themselves with [`Folio::resend_relayed`].
    pub relayed_dropped: Vec<QueuedPrompt>,
    /// How many blocks came from a transcript, before this process's own.
    pub history: usize,
    /// The background tasks alive now (shells, monitors, agents), as the
    /// CLI's last `background_tasks_changed` listed them.
    pub background: Vec<BackgroundTask>,
    /// Whether the CLI has listed its background tasks at all, so an empty
    /// list means none run rather than a CLI that never says.
    pub background_heard: bool,
    /// How many times `/clear` emptied it, for the view to see one happen.
    pub cleared: u32,
    /// The account's limits as the last `rate_limit_event` told them, not
    /// yet taken by the app. A headless CLI runs no status line, so this is
    /// the only way a Folio's work reaches the usage bars.
    pub limits: Option<crate::usage::Limits>,
    /// The MCP servers as last heard, and what waits on them.
    pub mcp: McpState,
    /// How the last turn failed, as a hook's `StopFailure` names it
    /// (`rate_limit`, `authentication_failed`, `unknown`), until a turn
    /// ends well or the next prompt goes. The tile shows it and a usage
    /// limit switches account, as for a terminal.
    pub failed: Option<String>,
    /// The error an `assistant` message of this turn carried, which the
    /// turn's `result` only flags.
    turn_error: Option<String>,
    /// Each Edit or Write waits for the human, shown as a diff to accept,
    /// change or reject, even in a mode that would let it through.
    pub review: bool,
    /// How the last [`Folio::rewind_files`] went, the CLI's error when it
    /// did not, until the app takes it.
    pub files_rewound: Option<Result<(), String>>,
    /// The blocks of the message streaming now, by content index.
    open: HashMap<u64, Open>,
    /// The id of the message streaming now.
    message: String,
    /// Blocks that streamed, waiting for their `assistant` copy.
    streamed: Vec<Streamed>,
    /// Lines the CLI must be sent back, such as the answer to a request
    /// it made that the human has no say in, by the request id it answers.
    /// Taken by [`Folio::take_outbox`].
    outbox: Vec<(String, String)>,
    /// Whether `initialize` went to this process, sent here or replayed.
    pub initialized: bool,
    /// Whether that `initialize` registered the review hook, which only
    /// one sent with [`Folio::review`] on does.
    pub review_hooked: bool,
    /// The input of each AskUserQuestion and ExitPlanMode ask, by request
    /// id, for the answer to echo back whether or not it named its tool use.
    ask_inputs: HashMap<String, Value>,
    /// The tool use each ask was about, by request id.
    asked: HashMap<String, String>,
    /// Tool uses whose ask the CLI withdrew. Their result comes back as a
    /// refusal, which is the turn being stopped, not the step failing.
    withdrawn: HashSet<String>,
    /// Tool uses shown as something other than a step, with their input.
    hidden: HashMap<String, (String, Value)>,
    /// Our control requests waiting for their response, by request id.
    requests: HashMap<String, Sent>,
    /// For request ids and queued prompts' uuids.
    sent: u64,
    /// Whether any line of the stream was one the Folio knows, and how
    /// many it could not read before one was, for [`Folio::unreadable`].
    understood: bool,
    unread: u32,
    /// The stream has ended.
    stream_ended: bool,
    /// The time of the line being fed, in Unix milliseconds, set by whoever
    /// feeds it: the live stream's clock, or a transcript line's own
    /// timestamp. None for a replay, whose lines carry no time.
    pub clock: Option<u64>,
    /// What the conversation is called, as the CLI made it up.
    pub title: Option<String>,
    /// Whether a title was asked for, so it is asked once.
    pub title_asked: bool,
    /// The prompt the CLI guesses the human sends next, until a prompt goes.
    pub suggestion: Option<String>,
    /// The last cyber safeguard refusal seen on this stream, main loop or
    /// subagent, for the runner to read and a later appeal to draft.
    /// Cleared when the next prompt goes. See [`Folio::safeguard_refusal`].
    safeguard: Option<crate::session::SafeguardRefusal>,
    /// A model server answers it, not Anthropic, as whoever made the
    /// Folio said: its models are not Claude's to learn, and a refused
    /// token is not a login to offer.
    pub local: bool,
}

/// How many lines a stream may start with that the Folio cannot read
/// before it is taken for one it never will: the CLI's protocol moved
/// from under it. A few, since a CLI may print a warning line first.
pub const UNREADABLE_AFTER: u32 = 6;

/// The types of stdout line the Folio reads.
const KNOWN_LINES: &[&str] = &[
    "stream_event",
    "assistant",
    "user",
    "result",
    "control_request",
    "control_cancel_request",
    "control_response",
    "command_lifecycle",
    "conversation_reset",
    "rate_limit_event",
    "system",
    "prompt_suggestion",
];

/// A content block between its `content_block_start` and its stop.
#[derive(Debug)]
enum Open {
    /// Index of its Reply in `blocks`.
    Text(usize),
    /// Index of its Thinking, None until a delta with text arrives: the CLI
    /// often streams thinking empty, and an empty block shows nothing.
    Thinking(Option<usize>),
    /// A tool call, its input JSON as it streams.
    Tool { id: String, json: String },
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Text,
    Thinking,
}

#[derive(Debug)]
struct Streamed {
    message: String,
    /// Its content index in that message.
    index: u64,
    kind: Kind,
    /// Index in `blocks`, None for thinking that never showed.
    block: Option<usize>,
}

/// Tools shown as something other than a step.
fn hidden_tool(tool: &str) -> bool {
    matches!(tool, "AskUserQuestion" | "ExitPlanMode" | "TodoWrite")
}

/// The text of a tool result's content, a string or text blocks.
fn result_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// The images in a tool result's content.
fn result_images(content: &Value) -> Vec<PromptImage> {
    (content.as_array().into_iter().flatten())
        .filter(|b| b["type"] == "image" && b["source"]["type"] == "base64")
        .map(|b| {
            PromptImage::new(&ImageData {
                media_type: text_of(&b["source"], "media_type"),
                base64: text_of(&b["source"], "data"),
            })
        })
        .collect()
}

/// The last `max` bytes of `s`, cut at a char boundary.
fn tail(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut at = s.len() - max;
    while !s.is_char_boundary(at) {
        at += 1;
    }
    s[at..].to_string()
}

fn find_step<'a>(steps: &'a mut [Step], id: &str) -> Option<&'a mut Step> {
    for s in steps.iter_mut() {
        if s.id == id {
            return Some(s);
        }
        if let Some(lane) = s.lane.as_mut() {
            if let Some(found) = find_step(&mut lane.steps, id) {
                return Some(found);
            }
        }
    }
    None
}

/// The background shell `step` left running: its task id and command. A
/// subagent's lines carry no account of their own beside the text, so
/// there the id is read from what Claude was told.
fn shell_behind(step: &Step) -> Option<(&str, &str)> {
    let Some(ResultKind::Shell(sh)) = step.result.as_ref().map(|r| &r.kind) else {
        return None;
    };
    let told = || {
        let line = step.output.lines().next()?;
        let (_, id) = line.split_once("in background with ID: ")?;
        id.split(|c: char| !c.is_ascii_alphanumeric()).next()
    };
    Some((sh.background.as_deref().or_else(told)?, &sh.command))
}

fn new_step(id: &str, tool: &str, input: &Value, began: Option<u64>) -> Step {
    Step {
        id: id.to_string(),
        tool: tool.to_string(),
        summary: summarize(tool, input),
        state: StepState::Running,
        input: input.clone(),
        edit: FileEdit::from_input(tool, input),
        lane: matches!(tool, "Agent" | "Task").then(|| Lane {
            agent_type: input["subagent_type"].as_str().unwrap_or_default().into(),
            ..Lane::default()
        }),
        output: String::new(),
        result: None,
        images: Vec::new(),
        began,
        ended: None,
    }
}

/// Gives a step its whole input. Returns whether what shows changed.
fn set_input(step: &mut Step, input: &Value) -> bool {
    if input.as_object().is_none_or(|o| o.is_empty()) || step.input == *input {
        return false;
    }
    step.input = input.clone();
    step.summary = summarize(&step.tool, input);
    if let Some(edit) = FileEdit::from_input(&step.tool, input) {
        step.edit = Some(edit);
    }
    if let Some(lane) = step.lane.as_mut() {
        if let Some(t) = input["subagent_type"].as_str() {
            lane.agent_type = t.to_string();
        }
    }
    true
}

impl Folio {
    pub fn new() -> Self {
        Self::default()
    }

    /// The human sent a prompt. The output of `!` commands that went with
    /// it shows as their own blocks, once.
    pub fn push_prompt(&mut self, text: &str) {
        let (runs, text) = split_shell(text);
        self.shells_sent(runs);
        self.blocks.push(Block::Prompt(text.to_string()));
        self.suggestion = None;
        self.busy = true;
        self.failed = None;
        self.turn_error = None;
        self.safeguard = None;
    }

    /// The human sent a prompt with images. Returns the line to write.
    pub fn push_prompt_with_images(&mut self, text: &str, images: &[ImageData]) -> String {
        self.push_prompt(text);
        if !images.is_empty() {
            self.blocks
                .push(Block::Images(images.iter().map(PromptImage::new).collect()));
        }
        prompt_line_with_images(text, images)
    }

    /// The human sent a prompt, maybe while Claude works. Returns the line
    /// to write. While busy it waits in [`Folio::queued`] until the CLI
    /// takes it up: [`Priority::Next`] folded into the turn running now at
    /// its next step, [`Priority::Now`] cutting that turn short (it ends
    /// Stopped).
    pub fn queue_prompt(&mut self, text: &str, images: &[ImageData], priority: Priority) -> String {
        if !self.busy {
            return self.push_prompt_with_images(text, images);
        }
        let uuid = self.next_uuid();
        let line = queued_prompt_line(text, images, &uuid, priority);
        self.queued.push(QueuedPrompt {
            uuid,
            text: text.to_string(),
            images: images.to_vec(),
            priority,
            relayed: false,
        });
        line
    }

    /// Horadric sent a prompt on its own: a quest's nudge, Warriv's answer,
    /// a runeword's line. Returns the line to write, marked as not typed by
    /// the human. While busy it waits for the turn to end, see
    /// [`relayed_queued_line`]. A slash command goes as typed: it is for
    /// the CLI, not words for Claude.
    pub fn relay_prompt(&mut self, text: &str) -> String {
        if text.trim_start().starts_with('/') {
            let waits = self.busy;
            let line = self.queue_prompt(text, &[], Priority::Next);
            // Unmarked on the wire, yet still not the human's to take back.
            if let Some(q) = self.queued.last_mut().filter(|_| waits) {
                q.relayed = true;
            }
            return line;
        }
        if !self.busy {
            self.push_prompt(text);
            return relayed_prompt_line(text);
        }
        let uuid = self.next_uuid();
        let line = relayed_queued_line(text, &uuid);
        self.queued.push(QueuedPrompt {
            uuid,
            text: text.to_string(),
            images: Vec::new(),
            priority: Priority::Later,
            relayed: true,
        });
        line
    }

    /// Sends again what [`Folio::relayed_dropped`] holds, each by itself
    /// and marked as before: a quest's nudge must not be lost because the
    /// human pressed Esc. Returns the lines to write, the first starting a
    /// turn when Claude rests. Call it once the interrupt has settled. It
    /// empties the list, so one drop is one resend and a prompt dropped
    /// over and over cannot spin without the human stopping it each time.
    pub fn resend_relayed(&mut self) -> Vec<String> {
        let again = std::mem::take(&mut self.relayed_dropped);
        again.iter().map(|q| self.relay_prompt(&q.text)).collect()
    }

    /// The permission mode the CLI is in now, such as `default`, `plan`,
    /// `acceptEdits`, `auto`. Empty before init.
    pub fn permission_mode(&self) -> &str {
        &self.info.permission_mode
    }

    /// The `/` list for what the human typed.
    pub fn slash_commands(&self, typed: &str) -> Vec<SlashCommand> {
        self.info.slash_commands_for(typed)
    }

    /// One stdout line from the CLI. Returns whether anything visible changed.
    pub fn feed(&mut self, line: &str) -> bool {
        let line = line.trim();
        if line.is_empty() {
            return false;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            self.unread += 1;
            return self.raw(line);
        };
        match KNOWN_LINES.contains(&v["type"].as_str().unwrap_or_default()) {
            true => self.understood = true,
            false => self.unread += 1,
        }
        if let Some(parent) = v["parent_tool_use_id"].as_str() {
            return self.subagent(parent, &v);
        }
        match v["type"].as_str().unwrap_or_default() {
            "stream_event" => self.stream_event(&v["event"]),
            "assistant" => {
                if let Some(e) = v["error"].as_str().filter(|e| !e.is_empty()) {
                    self.turn_error = Some(e.to_string());
                }
                match v["error"].as_str().filter(|e| is_auth_error(e)) {
                    Some(_) => self.need_sign_in(&text_in(&v["message"])),
                    None => match self.api_error(&v) {
                        Some(changed) => changed,
                        None => self.assistant(&v["message"]),
                    },
                }
            }
            "user" => self.user(&v),
            "result" => self.result(&v),
            "control_request" => self.control_request(&v, line),
            "control_cancel_request" => self.cancel(v["request_id"].as_str().unwrap_or_default()),
            "control_response" => self.control_response(&v),
            "command_lifecycle" => self.lifecycle(&v),
            "conversation_reset" => self.reset(),
            "rate_limit_event" => {
                if let Some(l) = crate::usage::Limits::from_rate_limit_event(&v) {
                    self.limits = Some(l);
                }
                false
            }
            "system" => self.system(&v, line),
            "prompt_suggestion" => {
                let s = v["suggestion"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                // One that lands after the human already wrote again is stale.
                if self.busy {
                    return false;
                }
                self.suggestion = s.map(str::to_string);
                true
            }
            _ => self.raw(line),
        }
    }

    /// One line that was written to the CLI's stdin, folded back in. A host
    /// replaying a session to a UI that attaches sends these between the
    /// stdout lines, in the order they went, since the CLI echoes neither
    /// prompts nor answers: a prompt becomes its block (queued if it went
    /// with a priority while a turn ran), an answer settles its ask,
    /// question or plan, and a control request of ours waits for its
    /// response as if this Folio had sent it. Returns whether anything
    /// visible changed.
    pub fn feed_sent(&mut self, line: &str) -> bool {
        let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
            return false;
        };
        match v["type"].as_str().unwrap_or_default() {
            "user" => self.sent_prompt(&v),
            "control_response" => {
                // Answered already, so a replay must not answer it again.
                let id = v["response"]["request_id"].as_str().unwrap_or_default();
                self.outbox.retain(|(r, _)| r != id);
                self.sent_answer(&v["response"])
            }
            "control_request" => {
                let id = v["request_id"].as_str().unwrap_or_default();
                // Our ids count up; a later request must not reuse one.
                if let Some(n) = id.strip_prefix("horadric-").and_then(|n| n.parse().ok()) {
                    self.sent = self.sent.max(n);
                }
                let kind = match v["request"]["subtype"].as_str().unwrap_or_default() {
                    "initialize" => {
                        self.initialized = true;
                        self.review_hooked = !v["request"]["hooks"].is_null();
                        Sent::Initialize
                    }
                    "set_permission_mode" => Sent::Mode,
                    "set_model" => Sent::Model(None),
                    "get_context_usage" => Sent::Context,
                    "stop_task" => Sent::StopTask,
                    "rewind_files" => Sent::RewindFiles,
                    s => match self.mcp_sent(s, &v["request"]) {
                        Some(kind) => kind,
                        None => return false,
                    },
                };
                self.requests.insert(id.to_string(), kind);
                false
            }
            _ => false,
        }
    }

    fn sent_prompt(&mut self, v: &Value) -> bool {
        let content = &v["message"]["content"];
        let mut text = content.as_str().unwrap_or_default().to_string();
        let mut images = Vec::new();
        for b in content.as_array().into_iter().flatten() {
            match b["type"].as_str().unwrap_or_default() {
                "text" => text.push_str(b["text"].as_str().unwrap_or_default()),
                "image" => images.push(ImageData {
                    media_type: b["source"]["media_type"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    base64: b["source"]["data"].as_str().unwrap_or_default().to_string(),
                }),
                _ => {}
            }
        }
        let priority = match v["priority"].as_str() {
            Some("now") => Some(Priority::Now),
            Some("next") => Some(Priority::Next),
            Some("later") => Some(Priority::Later),
            _ => None,
        };
        if let (true, Some(priority), Some(uuid)) = (self.busy, priority, v["uuid"].as_str()) {
            self.queued.push(QueuedPrompt {
                uuid: uuid.to_string(),
                text,
                images,
                priority,
                relayed: v["isSynthetic"] == true,
            });
            return true;
        }
        self.push_prompt_with_images(&text, &images);
        true
    }

    fn sent_answer(&mut self, r: &Value) -> bool {
        let id = r["request_id"].as_str().unwrap_or_default();
        let body = &r["response"];
        if body["action"].is_string() {
            return self.elicitation_answered(id, body);
        }
        let allow = body["behavior"] == "allow";
        let to = if allow {
            AskState::Allowed
        } else {
            AskState::Denied
        };
        self.blocks.iter_mut().any(|b| match b {
            Block::Ask {
                request_id, state, ..
            } if request_id == id && *state == AskState::Waiting => {
                *state = to;
                true
            }
            Block::Question {
                request_id,
                questions,
                answers,
                state,
                ..
            } if request_id == id && *state == AskState::Waiting => {
                *state = to;
                *answers = questions
                    .iter()
                    .map(|q| {
                        body["updatedInput"]["answers"][&q.question]
                            .as_str()
                            .unwrap_or_default()
                            .to_string()
                    })
                    .collect();
                true
            }
            Block::Plan {
                request_id,
                state,
                feedback,
                ..
            } if request_id == id && *state == AskState::Waiting => {
                *state = to;
                if !allow {
                    *feedback = body["message"].as_str().unwrap_or_default().to_string();
                }
                true
            }
            _ => false,
        })
    }

    /// Marks an ask answered and returns the `control_response` line to
    /// write to the CLI's stdin, or None if no such ask is pending.
    pub fn answer(&mut self, request_id: &str, allow: bool) -> Option<String> {
        let reply = if allow { Reply::Allow } else { Reply::Deny("") };
        self.reply(request_id, reply)
    }

    /// Answers an ask as the human chose: once, always (adding the rules
    /// its `permission_suggestions` name), or no with what to do instead.
    /// None if no such ask is pending.
    pub fn reply(&mut self, request_id: &str, reply: Reply) -> Option<String> {
        let allow = !matches!(reply, Reply::Deny(_));
        let (input, suggestions) = self.blocks.iter_mut().find_map(|b| match b {
            Block::Ask {
                request_id: r,
                input,
                suggestions,
                state,
                ..
            } if r == request_id && *state == AskState::Waiting => {
                *state = if allow {
                    AskState::Allowed
                } else {
                    AskState::Denied
                };
                Some((input.clone(), suggestions.clone()))
            }
            _ => None,
        })?;
        Some(match reply {
            Reply::Allow => control_response(request_id, true, input),
            Reply::Always => {
                let mut response = serde_json::json!({"behavior": "allow", "updatedInput": input});
                if suggestions.as_array().is_some_and(|a| !a.is_empty()) {
                    response["updatedPermissions"] = suggestions;
                }
                control_success(request_id, response)
            }
            Reply::Deny(reason) if !reason.trim().is_empty() => control_success(
                request_id,
                serde_json::json!({"behavior": "deny", "message": reason.trim()}),
            ),
            Reply::Deny(_) => control_response(request_id, false, input),
            Reply::Change(text) => {
                let mut input = input;
                if let Some(field) = edit_field(input_tool(&self.blocks, request_id)) {
                    input[field] = Value::String(text.to_string());
                }
                control_response(request_id, true, input)
            }
        })
    }

    /// Answers an AskUserQuestion: per question, in order, the labels
    /// picked (or the human's own words). Returns the line to write, or
    /// None if no such question waits.
    pub fn answer_question(&mut self, request_id: &str, picks: &[Vec<String>]) -> Option<String> {
        let (input, questions) = self
            .blocks
            .iter_mut()
            .find_map(|b| match b {
                Block::Question {
                    request_id: r,
                    questions,
                    answers,
                    state,
                    ..
                } if r == request_id && *state == AskState::Waiting => {
                    *state = AskState::Allowed;
                    *answers = picks.iter().map(|p| p.join(", ")).collect();
                    Some(questions.clone())
                }
                _ => None,
            })
            .map(|q| (self.input_of_request(request_id), q))?;
        let mut input = input.unwrap_or_else(|| serde_json::json!({}));
        input["answers"] = answers_object(&questions, picks);
        Some(control_response(request_id, true, input))
    }

    /// Approves a plan. The CLI leaves plan mode by itself, to `default`,
    /// or to `mode` (such as `acceptEdits`) when given. Returns the line
    /// to write, or None if no such plan waits.
    pub fn approve_plan(&mut self, request_id: &str, mode: Option<&str>) -> Option<String> {
        self.settle_plan(request_id, AskState::Allowed, "")?;
        let input = self
            .input_of_request(request_id)
            .unwrap_or_else(|| serde_json::json!({}));
        let mut response = serde_json::json!({"behavior": "allow", "updatedInput": input});
        if let Some(m) = mode {
            response["updatedPermissions"] =
                serde_json::json!([{"type": "setMode", "mode": m, "destination": "session"}]);
        }
        Some(control_success(request_id, response))
    }

    /// Sends a plan back with what to change. Claude stays in plan mode.
    pub fn keep_planning(&mut self, request_id: &str, feedback: &str) -> Option<String> {
        self.settle_plan(request_id, AskState::Denied, feedback)?;
        let message = if feedback.trim().is_empty() {
            "The user wants you to keep planning."
        } else {
            feedback
        };
        Some(control_success(
            request_id,
            serde_json::json!({"behavior": "deny", "message": message}),
        ))
    }

    fn settle_plan(&mut self, request_id: &str, to: AskState, said: &str) -> Option<()> {
        self.blocks.iter_mut().find_map(|b| match b {
            Block::Plan {
                request_id: r,
                state,
                feedback,
                ..
            } if r == request_id && *state == AskState::Waiting => {
                *state = to;
                *feedback = said.to_string();
                Some(())
            }
            _ => None,
        })
    }

    /// The input of the tool use a request asked about.
    fn input_of_request(&mut self, request_id: &str) -> Option<Value> {
        if let Some(input) = self.ask_inputs.remove(request_id) {
            return Some(input);
        }
        let tool_use = self.asked.get(request_id)?;
        self.hidden.get(tool_use).map(|(_, input)| input.clone())
    }

    /// Whether a turn ran here and ended with nothing asked since: the
    /// last prompt has its footer. A transcript's turns do not count, as
    /// they ended before this process.
    pub fn turn_finished(&self) -> bool {
        !self.busy && self.turn_over()
    }

    /// Whether the stream is one the Folio cannot read at all: not one
    /// line of it known, and [`UNREADABLE_AFTER`] it could not read, or
    /// any before the CLI ended. A session the Folio cannot draw goes on
    /// in a terminal instead.
    pub fn unreadable(&self) -> bool {
        !self.understood
            && (self.unread >= UNREADABLE_AFTER || (self.stream_ended && self.unread > 0))
    }

    /// Whether the last prompt of this process has its footer.
    fn turn_over(&self) -> bool {
        let own = self.blocks.get(self.history..).unwrap_or_default();
        let last =
            (own.iter().rev()).find(|b| matches!(b, Block::Prompt(_) | Block::Footer { .. }));
        matches!(last, Some(Block::Footer { .. }))
    }

    /// The text of the last turn's last reply, empty when it had none: what
    /// a failed turn said of its error.
    pub fn last_reply(&self) -> String {
        (self.blocks.iter().rev())
            .take_while(|b| !matches!(b, Block::Prompt(_)))
            .find_map(|b| match b {
                Block::Reply(t) | Block::Notice(Notice::ApiError { text: t, .. }) => {
                    Some(t.trim().to_string())
                }
                _ => None,
            })
            .unwrap_or_default()
    }

    /// The oldest ask still waiting on the human, as a hook names it: the
    /// tool and its input, so a tile and a notification say what it asks
    /// as they do for a terminal's.
    pub fn first_ask(&self) -> Option<(String, Value)> {
        self.blocks.iter().find_map(|b| match b {
            Block::Ask {
                request_id,
                tool,
                input,
                state: AskState::Waiting,
                ..
            } if !request_id.is_empty() => Some((tool.clone(), input.clone())),
            Block::Question {
                request_id,
                questions,
                state: AskState::Waiting,
                ..
            } if !request_id.is_empty() => {
                let questions: Vec<Value> = (questions.iter())
                    .map(|q| {
                        serde_json::json!({
                            "question": q.question,
                            "header": q.header,
                            "multiSelect": q.multi_select,
                            "options": (q.options.iter())
                                .map(|o| serde_json::json!({"label": o.label}))
                                .collect::<Vec<_>>(),
                        })
                    })
                    .collect();
                let input = serde_json::json!({ "questions": questions });
                Some(("AskUserQuestion".to_string(), input))
            }
            Block::Plan {
                request_id,
                plan,
                state: AskState::Waiting,
                ..
            } if !request_id.is_empty() => Some((
                "ExitPlanMode".to_string(),
                serde_json::json!({ "plan": plan }),
            )),
            _ => None,
        })
    }

    /// The asks, questions and plans still waiting on the human, oldest
    /// first, by request id.
    pub fn pending_asks(&self) -> Vec<&str> {
        self.blocks
            .iter()
            .filter_map(|b| match b {
                Block::Ask {
                    request_id,
                    state: AskState::Waiting,
                    ..
                }
                | Block::Question {
                    request_id,
                    state: AskState::Waiting,
                    ..
                }
                | Block::Plan {
                    request_id,
                    state: AskState::Waiting,
                    ..
                } if !request_id.is_empty() => Some(request_id.as_str()),
                _ => None,
            })
            .collect()
    }

    /// `set_permission_mode`: the line to write. The answer sets
    /// [`Folio::permission_mode`].
    pub fn set_permission_mode(&mut self, mode: &str) -> String {
        let id = self.request(Sent::Mode);
        control_request_line(
            &id,
            "set_permission_mode",
            serde_json::json!({"mode": mode}),
        )
    }

    /// `set_model`, such as `sonnet`, `opus` or `default`: the line to
    /// write. The answer sets [`Folio::model`] to the model id it became.
    pub fn set_model(&mut self, model: &str) -> String {
        self.ask_model(model, None)
    }

    /// [`Folio::set_model`] by the human for this session, so the answer
    /// sets [`Folio::picked`] too.
    pub fn pick_model(&mut self, model: &str) -> String {
        self.ask_model(model, Some(model.to_string()))
    }

    fn ask_model(&mut self, model: &str, picked: Option<String>) -> String {
        let id = self.request(Sent::Model(picked));
        control_request_line(&id, "set_model", serde_json::json!({"model": model}))
    }

    /// `get_context_usage`: the line to write. The answer sets
    /// [`Folio::context`], with what fills it.
    pub fn get_context_usage(&mut self) -> String {
        let id = self.request(Sent::Context);
        control_request_line(&id, "get_context_usage", serde_json::json!({}))
    }

    /// `initialize`: the line to write. The answer fills
    /// [`SessionInfo::commands`] with descriptions for the `/` list, and
    /// [`SessionInfo::models`] with each model's effort levels. Optional:
    /// the CLI works without it. It also asks for a guess at the next
    /// prompt after each turn, [`Folio::suggestion`].
    pub fn initialize(&mut self) -> String {
        self.initialized = true;
        let id = self.request(Sent::Initialize);
        // Hooks can only be given here. Only with review on, since an
        // edit waits on the hook's answer, which no app gives while none
        // is attached; once on, the answer is what turns review off.
        self.review_hooked = self.review;
        let fields = match self.review {
            true => serde_json::json!({"promptSuggestions": true, "hooks": {"PreToolUse": [{
                "matcher": EDIT_TOOLS,
                "hookCallbackIds": [REVIEW_HOOK],
                "timeout": REVIEW_WAIT_S,
            }]}}),
            false => serde_json::json!({"promptSuggestions": true}),
        };
        control_request_line(&id, "initialize", fields)
    }

    /// `generate_session_title` from what the conversation is about: the
    /// line to write, or None when one was asked for already or the
    /// conversation is known by a title. The CLI writes the title into the
    /// transcript, where the tile reads it as a terminal's, and the answer
    /// sets [`Folio::title`].
    pub fn ask_title(&mut self) -> Option<String> {
        if self.title_asked || self.title.is_some() {
            return None;
        }
        let about = (self.blocks.iter())
            .find_map(|b| match b {
                Block::Prompt(t) if !t.trim().is_empty() && !t.starts_with('/') => Some(t.trim()),
                _ => None,
            })?
            .chars()
            .take(2000)
            .collect::<String>();
        self.title_asked = true;
        let id = self.request(Sent::Title);
        Some(control_request_line(
            &id,
            "generate_session_title",
            serde_json::json!({"description": about, "persist": true}),
        ))
    }

    fn set_title(&mut self, title: Option<&str>) -> bool {
        let t = title.map(str::trim).filter(|t| !t.is_empty());
        if t.is_none() || t == self.title.as_deref() {
            return false;
        }
        self.title = t.map(str::to_string);
        true
    }

    /// `/btw`: a side question answered from the conversation without
    /// joining it, shown as a [`Block::Aside`]. The line to write.
    pub fn side_question(&mut self, question: &str) -> String {
        let id = self.request(Sent::Aside);
        self.blocks.push(Block::Aside {
            request_id: id.clone(),
            question: question.to_string(),
            answer: None,
            failed: false,
        });
        control_request_line(
            &id,
            "side_question",
            serde_json::json!({"question": question}),
        )
    }

    fn aside_answered(&mut self, id: &str, said: Result<Option<String>, String>) -> bool {
        let block = (self.blocks.iter_mut().rev())
            .find(|b| matches!(b, Block::Aside { request_id, .. } if request_id == id));
        let Some(Block::Aside { answer, failed, .. }) = block else {
            return false;
        };
        match said {
            Ok(a) => *answer = Some(a.unwrap_or_else(|| "No answer.".into())),
            Err(e) => {
                *answer = Some(e);
                *failed = true;
            }
        }
        true
    }

    /// A `!` command the human started: its block, by index, to fill
    /// with [`Folio::shell_done`].
    pub fn shell_started(&mut self, command: &str) -> usize {
        self.blocks.push(Block::Shell(ShellRun {
            command: command.to_string(),
            running: true,
            ..ShellRun::default()
        }));
        self.blocks.len() - 1
    }

    /// The `!` command `command` at block `at` ended with `output` and
    /// `code`. The command is checked, since a `/clear` may have emptied
    /// the page while it ran.
    pub fn shell_done(&mut self, at: usize, command: &str, output: &str, code: Option<i32>) {
        if let Some(Block::Shell(run)) = self.blocks.get_mut(at) {
            if run.command == command && run.running {
                run.output = tail(output, OUTPUT_TAIL);
                run.code = code;
                run.running = false;
            }
        }
    }

    /// What the `!` commands run since the last prompt said, to go before
    /// the next prompt's text so Claude reads it too, once: they are marked
    /// sent. Empty when none ran.
    pub fn shell_context(&mut self) -> String {
        let from = (self.blocks.iter())
            .rposition(|b| matches!(b, Block::Prompt(_)))
            .map_or(0, |i| i + 1);
        (self.blocks[from..].iter_mut())
            .filter_map(|b| match b {
                Block::Shell(r) if !r.running && !r.sent => {
                    r.sent = true;
                    Some(shell_text(r))
                }
                _ => None,
            })
            .collect()
    }

    /// The `!` commands a prompt carried: those shown since the last prompt
    /// stand for themselves, the rest (a replay) get blocks of their own.
    fn shells_sent(&mut self, runs: Vec<ShellRun>) {
        let from = (self.blocks.iter())
            .rposition(|b| matches!(b, Block::Prompt(_)))
            .map_or(0, |i| i + 1);
        let mut seen = from;
        for run in runs {
            let shown = (self.blocks.iter().enumerate().skip(seen))
                .find(|(_, b)| matches!(b, Block::Shell(r) if r.command == run.command))
                .map(|(i, _)| i);
            match shown {
                Some(i) => seen = i + 1,
                None => self
                    .blocks
                    .push(Block::Shell(ShellRun { sent: true, ..run })),
            }
        }
    }

    /// `stop_task`, for a background task such as a subagent: the line
    /// to write. A refusal shows as a notice; the stop itself arrives as
    /// the task's notification.
    pub fn stop_task(&mut self, task_id: &str) -> String {
        let id = self.request(Sent::StopTask);
        control_request_line(&id, "stop_task", serde_json::json!({"task_id": task_id}))
    }

    /// Asks the CLI to put the files back as they were when the prompt
    /// `user_message_id` (its transcript uuid) was sent. The CLI keeps
    /// the files' earlier states only when it runs with file
    /// checkpointing on. The answer lands in [`Folio::files_rewound`].
    pub fn rewind_files(&mut self, user_message_id: &str) -> String {
        let id = self.request(Sent::RewindFiles);
        control_request_line(
            &id,
            "rewind_files",
            serde_json::json!({"user_message_id": user_message_id}),
        )
    }

    fn request(&mut self, kind: Sent) -> String {
        self.sent += 1;
        let id = format!("horadric-{}", self.sent);
        self.requests.insert(id.clone(), kind);
        id
    }

    /// A version 4 shaped uuid, unique within this process.
    fn next_uuid(&mut self) -> String {
        self.sent += 1;
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or_default();
        let mix = |mut z: u64| {
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        };
        let a = mix(nanos ^ self.sent.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let b = mix(a ^ std::process::id() as u64);
        format!(
            "{:08x}-{:04x}-4{:03x}-{:04x}-{:012x}",
            a >> 32,
            (a >> 16) & 0xffff,
            a & 0xfff,
            0x8000 | ((b >> 48) & 0x3fff),
            b & 0xffff_ffff_ffff
        )
    }

    fn raw(&mut self, line: &str) -> bool {
        self.blocks.push(Block::Raw(line.to_string()));
        true
    }

    /// What a slash command printed. The CLI may say it twice, as a
    /// `local_command_output` and in a user message, so it shows once.
    fn command_notice(&mut self, out: String) -> bool {
        let n = Notice::CommandOutput(out);
        if (self.blocks.iter().rev().take(3)).any(|b| matches!(b, Block::Notice(m) if *m == n)) {
            return false;
        }
        self.notice(n)
    }

    /// `/clear` started a new conversation: nothing of the old one is in
    /// it, so nothing of it stays on the page either.
    fn reset(&mut self) -> bool {
        self.blocks.clear();
        self.history = 0;
        self.todos.clear();
        self.context = None;
        self.open.clear();
        self.streamed.clear();
        self.hidden.clear();
        self.cleared += 1;
        true
    }

    fn notice(&mut self, n: Notice) -> bool {
        self.blocks.push(Block::Notice(n));
        true
    }

    /// An `assistant` line that is the CLI's words for a failed API call
    /// rather than Claude's, as a notice: None when it is a reply. Only a
    /// message no model wrote counts, so a real reply that ran out of
    /// room is still the reply.
    fn api_error(&mut self, v: &Value) -> Option<bool> {
        let kind = v["error"].as_str().filter(|e| !e.is_empty());
        let kind = kind.or_else(|| (v["isApiErrorMessage"] == true).then_some("unknown"))?;
        let model = v["message"]["model"].as_str().unwrap_or_default();
        if !(model.is_empty() || model.starts_with('<')) {
            return None;
        }
        // Keep the whole message: it carries the `[cyber]` marker and any
        // `req_` / `msg_` ids an appeal later reads back off the notice.
        let text = text_in(&v["message"]).trim().to_string();
        let kind = if self.local {
            // Named here, so every view of the notice says it alike.
            local_api_kind(kind, &text)
        } else if crate::session::is_safeguard(kind, &text) {
            self.safeguard = Some(crate::session::SafeguardRefusal::from_text(&text));
            crate::session::SAFEGUARD
        } else {
            kind
        };
        Some(self.notice(Notice::ApiError {
            kind: kind.to_string(),
            text,
        }))
    }

    /// The last cyber safeguard refusal on this stream, main loop or
    /// subagent. The subagent case reaches no other core object, so this
    /// is the reliable surface for the runner there. None until one hits,
    /// and again once the next prompt goes.
    pub fn safeguard_refusal(&self) -> Option<&crate::session::SafeguardRefusal> {
        self.safeguard.as_ref()
    }

    /// A line of the app's own for the human, such as who it logged in as.
    pub fn note(&mut self, text: &str) {
        self.notice(Notice::Info(text.to_string()));
    }

    /// The sign-in card of this turn, the one since the last prompt.
    pub fn sign_in_card(&mut self) -> Option<&mut SignIn> {
        let from = (self.blocks.iter())
            .rposition(|b| matches!(b, Block::Prompt(_)))
            .map_or(0, |i| i + 1);
        self.blocks[from..].iter_mut().rev().find_map(|b| match b {
            Block::SignIn(s) => Some(s),
            _ => None,
        })
    }

    /// The turn failed for want of a login: a card offers one. A turn says
    /// so twice (the refused call, then its error), so it shows once.
    fn need_sign_in(&mut self, why: &str) -> bool {
        // A model server has no login of Claude's to offer a card for.
        if self.local {
            // A turn says so twice, and each retry again.
            let said = (self.blocks.iter().rev())
                .take_while(|b| !matches!(b, Block::Prompt(_)))
                .any(|b| matches!(b, Block::Notice(Notice::Info(t)) if t == LOCAL_REFUSED));
            if said {
                return false;
            }
            return self.notice(Notice::Info(LOCAL_REFUSED.to_string()));
        }
        if let Some(card) = self.sign_in_card() {
            if card.state != SignInState::Needed || why.trim().is_empty() || card.why == why.trim()
            {
                return false;
            }
            card.why = why.trim().to_string();
            return true;
        }
        self.blocks.push(Block::SignIn(SignIn::needed(why)));
        true
    }

    /// The human asked to log in: a card for run `run`, the one this turn
    /// has when there is one.
    pub fn sign_in_started(&mut self, run: u64) {
        match self.sign_in_card() {
            Some(card) => card.begin(run),
            None => self.blocks.push(Block::SignIn(SignIn::started(run))),
        }
    }

    fn system(&mut self, v: &Value, line: &str) -> bool {
        match v["subtype"].as_str().unwrap_or_default() {
            // Sent again at the start of every turn, not just the first.
            "init" => {
                let id = v["session_id"].as_str().map(str::to_string);
                let model = v["model"].as_str().map(str::to_string);
                let mode = self.info.permission_mode.clone();
                self.info.read_init(v);
                let mcp = self.mcp_init();
                // Init comes again with every turn: each error is said once.
                let mut said = false;
                for e in self.info.plugin_errors.clone() {
                    if !self.plugin_errors_said.contains(&e) {
                        self.plugin_errors_said.push(e.clone());
                        said |= self.notice(Notice::Info(e));
                    }
                }
                let changed = mcp
                    || said
                    || id != self.session_id
                    || model != self.model
                    || mode != self.info.permission_mode;
                self.session_id = id.or(self.session_id.take());
                self.model = model.or(self.model.take());
                if v["model"].is_string() {
                    self.reported = self.model.clone();
                }
                changed
            }
            "status" => {
                let status = v["status"].as_str().map(str::to_string);
                let mut changed = status != self.status;
                self.status = status;
                if let Some(m) = v["permissionMode"].as_str() {
                    changed |= m != self.info.permission_mode;
                    self.info.permission_mode = m.to_string();
                }
                changed
            }
            "compact_boundary" => {
                let m = &v["compact_metadata"];
                self.notice(Notice::Compacted {
                    trigger: m["trigger"].as_str().unwrap_or_default().to_string(),
                    pre_tokens: m["pre_tokens"].as_u64().unwrap_or_default(),
                    post_tokens: m["post_tokens"].as_u64(),
                })
            }
            "api_retry" => {
                let n = Notice::Retrying {
                    attempt: v["attempt"].as_u64().unwrap_or_default(),
                    max_retries: v["max_retries"].as_u64().unwrap_or_default(),
                    delay_ms: v["retry_delay_ms"].as_u64().unwrap_or_default(),
                    status: v["error_status"].as_u64(),
                    error: v["error"].as_str().unwrap_or_default().to_string(),
                };
                if let Some(Block::Notice(last @ Notice::Retrying { .. })) = self.blocks.last_mut()
                {
                    *last = n;
                    return true;
                }
                self.notice(n)
            }
            "task_started" | "task_progress" => {
                let tool_use = v["tool_use_id"].as_str().unwrap_or_default();
                let Some(lane) = self.lane_mut(tool_use) else {
                    return false;
                };
                if let Some(t) = v["subagent_type"].as_str() {
                    lane.agent_type = t.to_string();
                }
                if let Some(id) = v["task_id"].as_str() {
                    lane.task_id = id.to_string();
                }
                lane.working = true;
                if let Some(d) = v["description"].as_str() {
                    lane.progress = d.to_string();
                }
                let u = &v["usage"];
                lane.tokens = u["total_tokens"].as_u64().unwrap_or(lane.tokens);
                lane.tool_uses = u["tool_uses"].as_u64().unwrap_or(lane.tool_uses);
                true
            }
            // The whole set each time, so a missed line heals at the next.
            "background_tasks_changed" => {
                let tasks: Vec<BackgroundTask> = (v["tasks"].as_array().into_iter().flatten())
                    .map(|t| BackgroundTask {
                        task_id: t["task_id"].as_str().unwrap_or_default().to_string(),
                        task_type: t["task_type"].as_str().unwrap_or_default().to_string(),
                        description: t["description"].as_str().unwrap_or_default().to_string(),
                        agent_type: t["subagent_type"].as_str().unwrap_or_default().to_string(),
                        ambient: t["ambient"].as_bool().unwrap_or_default(),
                    })
                    .collect();
                let mut changed = tasks != self.background;
                self.background = tasks;
                self.background_heard = true;
                let alive: HashSet<String> = (self.background.iter())
                    .map(|t| t.task_id.clone())
                    .collect();
                changed |= self.rest_lanes(|l| !alive.contains(&l.task_id));
                changed
            }
            // A finished task leaves the set by the next
            // background_tasks_changed; dropping it here as well means one
            // lost line cannot keep it running.
            "task_notification" => {
                let id = v["task_id"].as_str().unwrap_or_default();
                let before = self.background.len();
                self.background.retain(|t| t.task_id != id);
                let rested = self.rest_lanes(|l| l.task_id == id);
                rested || before != self.background.len()
            }
            "elicitation_complete" => self.elicitation_complete(v),
            "session_title_changed" => self.set_title(v["title"].as_str()),
            "commands_changed" => {
                self.info.read_commands(&v["commands"]);
                false
            }
            // Retried calls show as `api_retry`; only a refused login is
            // worth a word here, and the turn's error says it again.
            "api_error" => match is_auth_api_error(&v["error"]) {
                true => self.need_sign_in(v["error"]["message"].as_str().unwrap_or_default()),
                false => false,
            },
            "local_command_output" => match said(&v["content"]) {
                Some(t) => self.command_notice(t),
                None => false,
            },
            // Level `info` is for the CLI's verbose transcript view only.
            "informational" if v["level"] == "info" => false,
            "notification" => match said(&v["text"]) {
                Some(t) => self.notice(Notice::Info(t)),
                None => false,
            },
            "informational" | "model_fallback" | "model_refusal_no_fallback" => {
                match said(&v["content"]) {
                    Some(t) => self.notice(Notice::Info(t)),
                    None => false,
                }
            }
            // Bookkeeping with nothing to show: hooks are read from the
            // hook events, as for a terminal session, a subagent's end
            // shows in its step's result, a turn's end in its result, and
            // the rest is for other hosts (IDEs, remote control, the
            // CLI's own screen).
            "hook_started"
            | "hook_progress"
            | "hook_response"
            | "thinking_tokens"
            | "task_updated"
            | "task_summary"
            | "stop_hook_summary"
            | "session_state_changed"
            | "session_metadata"
            | "turn_duration"
            | "post_turn_summary"
            | "permission_denied"
            | "permission_retry"
            | "permission_check_status"
            | "per_turn_effort_changed"
            | "files_persisted"
            | "file_snapshot"
            | "file_attachments_missing"
            | "control_request_progress"
            | "memory_recall"
            | "memory_saved"
            | "instruction_size_warning"
            | "away_summary"
            | "thinking"
            | "vcs_state_changed"
            | "turn_handoff_available"
            | "turn_preempted"
            | "inherited_asks_settled"
            | "worker_shutting_down"
            | "agents_killed"
            | "cloud_session_delta"
            | "code_change_published"
            | "dev_intent"
            | "feedback_draft_queued"
            | "mirror_error"
            | "model_consent_fallback"
            | "peer_message_hold"
            | "plugin_install"
            | "scheduled_task_fire"
            | "upgrade_relay_marker" => false,
            s if s.starts_with("ui_") => false,
            _ => self.raw(line),
        }
    }

    /// A queued prompt's way through the CLI.
    fn lifecycle(&mut self, v: &Value) -> bool {
        if v["state"] != "started" {
            return false;
        }
        let uuid = v["command_uuid"].as_str().unwrap_or_default();
        let Some(i) = self.queued.iter().position(|q| q.uuid == uuid) else {
            return false;
        };
        let q = self.queued.remove(i);
        self.push_prompt_with_images(&q.text, &q.images);
        true
    }

    fn control_response(&mut self, v: &Value) -> bool {
        let r = &v["response"];
        let id = r["request_id"].as_str().unwrap_or_default();
        // An interrupt's answer names what still waits; anything else was
        // dropped and will never start, so it must not keep the turn busy.
        if let Some(still) = r["response"]["still_queued"].as_array() {
            let still = serde_json::to_string(still).unwrap_or_default();
            let before = self.queued.len();
            let (kept, dropped) = std::mem::take(&mut self.queued)
                .into_iter()
                .partition(|q| still.contains(&q.uuid));
            self.queued = kept;
            let (relayed, typed): (Vec<_>, Vec<_>) = dropped.into_iter().partition(|q| q.relayed);
            self.dropped.extend(typed);
            self.relayed_dropped.extend(relayed);
            if self.queued.len() != before && self.queued.is_empty() && self.turn_over() {
                self.busy = false;
            }
        }
        // The answer to an interrupt, or to a request not ours.
        let Some(kind) = self.requests.remove(id) else {
            return false;
        };
        if matches!(
            kind,
            Sent::McpStatus | Sent::McpAuth(_) | Sent::McpReconnect(_) | Sent::McpToggle(_)
        ) {
            return self.mcp_response(kind, r);
        }
        if kind == Sent::RewindFiles {
            let error = r["error"].as_str().or(r["response"]["error"].as_str());
            self.files_rewound = Some(match (r["subtype"] == "error", error) {
                (false, _) if r["response"]["canRewind"] != false => Ok(()),
                (_, e) => Err(e.unwrap_or("The files could not be put back.").to_string()),
            });
            return false;
        }
        if kind == Sent::Aside {
            let said = match r["subtype"] == "error" {
                true => Err(r["error"].as_str().unwrap_or("Not answered.").to_string()),
                false => Ok(r["response"]["response"].as_str().map(str::to_string)),
            };
            return self.aside_answered(id, said);
        }
        // An old CLI that cannot make a title is not worth a word.
        if kind == Sent::Title {
            return self.set_title(r["response"]["title"].as_str());
        }
        if r["subtype"] == "error" {
            let error = r["error"].as_str().unwrap_or("refused");
            return self.notice(Notice::Refused(error.to_string()));
        }
        let body = &r["response"];
        match kind {
            Sent::Mode => {
                let Some(m) = body["mode"].as_str() else {
                    return false;
                };
                self.info.permission_mode = m.to_string();
            }
            Sent::Model(picked) => {
                self.picked = picked.or(self.picked.take());
                let Some(m) = body["model"].as_str() else {
                    return false;
                };
                self.model = Some(m.to_string());
                self.reported = self.model.clone();
            }
            Sent::Context => self.context = Some(ContextUsage::from_response(body)),
            Sent::Initialize => {
                self.info.read_initialize(body);
                // A model server lists its own models, which Settings, the
                // Hireling and cloud quests must never be offered as Claude's.
                if !self.local {
                    crate::usage::learn_models(&crate::usage::offered_models(&self.info.models));
                }
            }
            // The task's end comes as its own notification.
            Sent::StopTask => return false,
            Sent::Title | Sent::Aside => return false,
            Sent::McpStatus | Sent::McpAuth(_) | Sent::McpReconnect(_) | Sent::McpToggle(_) => {
                return false
            }
            Sent::RewindFiles => return false,
        }
        true
    }

    fn stream_event(&mut self, e: &Value) -> bool {
        let index = e["index"].as_u64().unwrap_or_default();
        match e["type"].as_str().unwrap_or_default() {
            "message_start" => {
                self.open.clear();
                self.message = e["message"]["id"].as_str().unwrap_or_default().into();
                false
            }
            "content_block_start" => {
                let block = &e["content_block"];
                match block["type"].as_str().unwrap_or_default() {
                    "text" => {
                        self.blocks.push(Block::Reply(text_of(block, "text")));
                        let at = self.blocks.len() - 1;
                        self.open.insert(index, Open::Text(at));
                        self.mark_streamed(index, Kind::Text, Some(at));
                        true
                    }
                    "thinking" => {
                        let text = text_of(block, "thinking");
                        let at = (!text.is_empty()).then(|| {
                            self.blocks.push(Block::Thinking(text));
                            self.blocks.len() - 1
                        });
                        self.open.insert(index, Open::Thinking(at));
                        self.mark_streamed(index, Kind::Thinking, at);
                        at.is_some()
                    }
                    "tool_use" => {
                        let id = block["id"].as_str().unwrap_or_default().to_string();
                        let tool = block["name"].as_str().unwrap_or_default();
                        let changed = self.add_step(&id, tool, &block["input"]);
                        self.open.insert(
                            index,
                            Open::Tool {
                                id,
                                json: String::new(),
                            },
                        );
                        changed
                    }
                    _ => false,
                }
            }
            "content_block_delta" => self.delta(index, &e["delta"]),
            "content_block_stop" => match self.open.remove(&index) {
                Some(Open::Tool { id, json }) => match serde_json::from_str::<Value>(&json) {
                    Ok(input) => self.set_step_input(&id, &input),
                    Err(_) => false,
                },
                _ => false,
            },
            _ => false,
        }
    }

    fn delta(&mut self, index: u64, d: &Value) -> bool {
        let Some(open) = self.open.get_mut(&index) else {
            return false;
        };
        match (open, d["type"].as_str().unwrap_or_default()) {
            (Open::Text(at), "text_delta") => {
                let at = *at;
                let piece = d["text"].as_str().unwrap_or_default();
                if let Some(Block::Reply(t)) = self.blocks.get_mut(at) {
                    t.push_str(piece);
                }
                !piece.is_empty()
            }
            (Open::Thinking(at), "thinking_delta") => {
                let piece = d["thinking"].as_str().unwrap_or_default();
                if piece.is_empty() {
                    return false;
                }
                match *at {
                    Some(i) => {
                        if let Some(Block::Thinking(t)) = self.blocks.get_mut(i) {
                            t.push_str(piece);
                        }
                    }
                    None => {
                        self.blocks.push(Block::Thinking(piece.to_string()));
                        let i = self.blocks.len() - 1;
                        *at = Some(i);
                        let message = self.message.clone();
                        if let Some(s) = self.streamed.iter_mut().rev().find(|s| {
                            s.message == message && s.kind == Kind::Thinking && s.block.is_none()
                        }) {
                            s.block = Some(i);
                        }
                    }
                }
                true
            }
            (Open::Tool { json, .. }, "input_json_delta") => {
                json.push_str(d["partial_json"].as_str().unwrap_or_default());
                false
            }
            _ => false,
        }
    }

    fn mark_streamed(&mut self, index: u64, kind: Kind, block: Option<usize>) {
        self.streamed.push(Streamed {
            message: self.message.clone(),
            index,
            kind,
            block,
        });
    }

    /// The whole of one or more content blocks, after (or instead of)
    /// their stream.
    fn assistant(&mut self, m: &Value) -> bool {
        let message = m["id"].as_str().unwrap_or_default().to_string();
        // A slash command's own answer comes from "<synthetic>".
        if self.model.is_none() {
            self.model = m["model"]
                .as_str()
                .filter(|s| !s.starts_with('<'))
                .map(str::to_string);
        }
        let mut changed = false;
        for block in m["content"].as_array().into_iter().flatten() {
            changed |= match block["type"].as_str().unwrap_or_default() {
                "text" => self.settle(&message, Kind::Text, text_of(block, "text")),
                "thinking" => self.settle(&message, Kind::Thinking, text_of(block, "thinking")),
                "tool_use" => {
                    let id = block["id"].as_str().unwrap_or_default();
                    let tool = block["name"].as_str().unwrap_or_default();
                    self.add_step(id, tool, &block["input"])
                }
                _ => false,
            };
        }
        changed
    }

    /// Gives a streamed block its final text, or adds it when it never
    /// streamed.
    fn settle(&mut self, message: &str, kind: Kind, text: String) -> bool {
        let claimed = self
            .streamed
            .iter()
            .position(|s| s.message == message && s.kind == kind);
        if let Some(i) = claimed {
            let s = self.streamed.remove(i);
            // The copy is the block's final text. A delta arriving after it
            // would add to text already whole, or start a second thinking.
            if s.message == self.message {
                self.open.remove(&s.index);
            }
            return match (s.block.and_then(|b| self.blocks.get_mut(b)), kind) {
                (Some(Block::Reply(t)), Kind::Text)
                | (Some(Block::Thinking(t)), Kind::Thinking)
                    if *t != text =>
                {
                    *t = text;
                    true
                }
                (None, Kind::Thinking) if !text.is_empty() => {
                    self.blocks.push(Block::Thinking(text));
                    true
                }
                _ => false,
            };
        }
        if text.is_empty() {
            return false;
        }
        self.blocks.push(match kind {
            Kind::Text => Block::Reply(text),
            Kind::Thinking => Block::Thinking(text),
        });
        true
    }

    /// Adds a step to the run at the end, or a new run. A step already
    /// there (streamed, then its `assistant` copy) only gets its input.
    /// The tools shown otherwise are kept aside.
    fn add_step(&mut self, id: &str, tool: &str, input: &Value) -> bool {
        if hidden_tool(tool) {
            self.hidden
                .insert(id.to_string(), (tool.to_string(), input.clone()));
            return self.hidden_input(id, input);
        }
        if self.step_mut(id).is_some() {
            return self.set_step_input(id, input);
        }
        let step = new_step(id, tool, input, self.clock);
        match self.blocks.last_mut() {
            Some(Block::Tools(steps)) => steps.push(step),
            _ => self.blocks.push(Block::Tools(vec![step])),
        }
        true
    }

    fn set_step_input(&mut self, id: &str, input: &Value) -> bool {
        if self.hidden.contains_key(id) {
            return self.hidden_input(id, input);
        }
        self.step_mut(id).is_some_and(|step| set_input(step, input))
    }

    /// A hidden tool's input, whole or not yet. TodoWrite's is the list.
    fn hidden_input(&mut self, id: &str, input: &Value) -> bool {
        let Some((tool, kept)) = self.hidden.get_mut(id) else {
            return false;
        };
        if input.as_object().is_some_and(|o| !o.is_empty()) {
            *kept = input.clone();
        }
        if tool != "TodoWrite" {
            return false;
        }
        match todos(kept) {
            Some(list) if list != self.todos => {
                self.todos = list;
                true
            }
            _ => false,
        }
    }

    fn step_mut(&mut self, id: &str) -> Option<&mut Step> {
        self.blocks.iter_mut().rev().find_map(|b| match b {
            Block::Tools(steps) => find_step(steps, id),
            _ => None,
        })
    }

    /// Marks the working lanes `done` picks as no longer working.
    /// Returns whether one changed.
    fn rest_lanes(&mut self, done: impl Fn(&Lane) -> bool) -> bool {
        fn rest(steps: &mut [Step], done: &dyn Fn(&Lane) -> bool) -> bool {
            let mut changed = false;
            for s in steps {
                if let Some(lane) = s.lane.as_mut() {
                    if lane.working && done(lane) {
                        lane.working = false;
                        changed = true;
                    }
                    changed |= rest(&mut lane.steps, done);
                }
            }
            changed
        }
        let mut changed = false;
        for b in &mut self.blocks {
            if let Block::Tools(steps) = b {
                changed |= rest(steps, &done);
            }
        }
        changed
    }

    /// Where the agent of task `task_id` is: its block, and the ids of the
    /// steps down to the one that started it, outermost first.
    pub fn find_task(&self, task_id: &str) -> Option<(usize, Vec<String>)> {
        fn path(steps: &[Step], task_id: &str) -> Option<Vec<String>> {
            steps.iter().find_map(|s| {
                let lane = s.lane.as_ref()?;
                if lane.task_id == task_id {
                    return Some(vec![s.id.clone()]);
                }
                let mut p = path(&lane.steps, task_id)?;
                p.insert(0, s.id.clone());
                Some(p)
            })
        }
        if task_id.is_empty() {
            return None;
        }
        self.blocks
            .iter()
            .enumerate()
            .rev()
            .find_map(|(i, b)| match b {
                Block::Tools(steps) => Some((i, path(steps, task_id)?)),
                _ => None,
            })
    }

    /// The lane of the Agent step `tool_use`, made if it has none.
    fn lane_mut(&mut self, tool_use: &str) -> Option<&mut Lane> {
        let step = self.step_mut(tool_use)?;
        Some(step.lane.get_or_insert_with(Lane::default))
    }

    /// A line of a subagent's own: its words and steps go to its lane.
    /// Its lines do not stream, so each comes whole.
    fn subagent(&mut self, parent: &str, v: &Value) -> bool {
        let clock = self.clock;
        match v["type"].as_str().unwrap_or_default() {
            "assistant" => {
                // A subagent's request is refused the same way the main
                // loop's is, with an API error on the assistant line. That
                // line never reaches `api_error`, so without this the
                // subagent just vanishes. Surface it as a notice instead.
                if let Some(changed) = self.api_error(v) {
                    return changed;
                }
                let mut changed = false;
                for block in v["message"]["content"].as_array().into_iter().flatten() {
                    let Some(lane) = self.lane_mut(parent) else {
                        return changed;
                    };
                    match block["type"].as_str().unwrap_or_default() {
                        "text" => {
                            let t = text_of(block, "text");
                            if !t.trim().is_empty() {
                                lane.text = t;
                                changed = true;
                            }
                        }
                        "tool_use" => {
                            let id = block["id"].as_str().unwrap_or_default();
                            let tool = block["name"].as_str().unwrap_or_default();
                            let input = &block["input"];
                            // How a subagent hands its report back.
                            if tool == "SubagentHandback" {
                                if let Some(m) = input["message"].as_str() {
                                    lane.text = m.to_string();
                                    changed = true;
                                }
                            } else if let Some(s) = find_step(&mut lane.steps, id) {
                                changed |= set_input(s, input);
                            } else {
                                lane.steps.push(new_step(id, tool, input, clock));
                                changed = true;
                            }
                        }
                        _ => {}
                    }
                }
                changed
            }
            "user" => self.tool_results(v),
            _ => false,
        }
    }

    /// A user message from the CLI carries tool results, or a slash
    /// command's output. Its other text (such as "[Request interrupted by
    /// user]", a compact summary, a prompt echoed back) is the CLI's own,
    /// shown otherwise or already shown.
    fn user(&mut self, v: &Value) -> bool {
        if let Some(s) = v["message"]["content"].as_str() {
            return match command_output(s) {
                Some(out) => self.command_notice(out),
                None => false,
            };
        }
        self.tool_results(v)
    }

    fn tool_results(&mut self, v: &Value) -> bool {
        // `tool_use_result` on stdout, `toolUseResult` in a transcript: the
        // tool's own account of its one result in this message.
        let detail = match &v["tool_use_result"] {
            Value::Null => &v["toolUseResult"],
            d => d,
        };
        let results: Vec<&Value> = v["message"]["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|b| b["type"] == "tool_result")
            .collect();
        let detail = if results.len() == 1 {
            detail
        } else {
            &Value::Null
        };
        let mut changed = false;
        for block in results {
            let id = block["tool_use_id"].as_str().unwrap_or_default();
            let failed = block["is_error"].as_bool().unwrap_or(false);
            let withdrawn = self.withdrawn.remove(id);
            self.asked.retain(|_, tool_use| tool_use != id);
            let text = result_text(&block["content"]);
            if self.hidden.contains_key(id) {
                changed |= self.hidden_result(id, failed, withdrawn, &text, detail);
                continue;
            }
            let state = match (failed, withdrawn) {
                (false, _) => StepState::Done,
                (true, true) => StepState::Stopped,
                (true, false) => StepState::Failed,
            };
            let clock = self.clock;
            let Some(step) = self.step_mut(id) else {
                continue;
            };
            step.state = state;
            let result = read_result(&step.tool, &step.input, &text, failed, detail);
            step.output = tail(&result.whole_text(), OUTPUT_TAIL);
            step.result = Some(result);
            step.images = result_images(&block["content"]);
            step.ended = clock;
            if let Some(edit) = step.edit.as_mut() {
                if detail.is_object() {
                    edit.apply_result(detail);
                }
            }
            if let Some(lane) = step.lane.as_mut() {
                if let Some(report) = detail["handbackReport"]["text"].as_str() {
                    lane.text = report.to_string();
                } else if lane.text.is_empty() {
                    lane.text = text;
                }
            }
            changed = true;
        }
        changed
    }

    /// The result of AskUserQuestion or ExitPlanMode: settles its block,
    /// or adds one when it was never asked here (answered another way, or
    /// read from a transcript).
    fn hidden_result(
        &mut self,
        id: &str,
        failed: bool,
        withdrawn: bool,
        text: &str,
        detail: &Value,
    ) -> bool {
        // Its result is the last that is heard of it.
        let Some((tool, input)) = self.hidden.remove(id) else {
            return false;
        };
        let to = match (failed, withdrawn) {
            (false, _) => AskState::Allowed,
            (true, true) => AskState::NotNeeded,
            (true, false) => AskState::Denied,
        };
        let said: Vec<String> = questions(&input)
            .iter()
            .map(|q| {
                detail["answers"][&q.question]
                    .as_str()
                    .unwrap_or_default()
                    .to_string()
            })
            .collect();
        let found = self.blocks.iter_mut().rev().find_map(|b| match b {
            Block::Question {
                tool_use_id,
                state,
                answers,
                ..
            } if tool_use_id == id => {
                if *state == AskState::Waiting {
                    *state = to;
                }
                if answers.is_empty() && said.iter().any(|a| !a.is_empty()) {
                    *answers = said.clone();
                }
                Some(())
            }
            Block::Plan {
                tool_use_id,
                state,
                feedback,
                ..
            } if tool_use_id == id => {
                if *state == AskState::Waiting {
                    *state = to;
                    if to == AskState::Denied {
                        *feedback = text.to_string();
                    }
                }
                Some(())
            }
            _ => None,
        });
        if found.is_some() {
            return true;
        }
        match tool.as_str() {
            "AskUserQuestion" => self.blocks.push(Block::Question {
                request_id: String::new(),
                tool_use_id: id.to_string(),
                questions: questions(&input),
                answers: said,
                state: to,
            }),
            "ExitPlanMode" => self.blocks.push(Block::Plan {
                request_id: String::new(),
                tool_use_id: id.to_string(),
                plan: input["plan"].as_str().unwrap_or_default().to_string(),
                state: to,
                feedback: if to == AskState::Denied {
                    text.to_string()
                } else {
                    String::new()
                },
            }),
            _ => return false,
        }
        true
    }

    fn result(&mut self, v: &Value) -> bool {
        let aborted = v["terminal_reason"]
            .as_str()
            .is_some_and(|r| r.starts_with("aborted"));
        let ending = match (v["is_error"].as_bool().unwrap_or(false), aborted) {
            (_, true) => Ending::Stopped,
            (true, false) => Ending::Failed,
            (false, false) => Ending::Done,
        };
        // The CLI may flag a refused turn a success, with the error only on
        // its message, so either says it failed.
        let error = self.turn_error.take();
        // A turn the API refused said why in its own notice already.
        if ending == Ending::Failed && error.is_none() {
            let why = failure(v);
            if !why.is_empty() {
                self.notice(Notice::Info(format!("The turn failed: {why}")));
            }
        }
        self.failed = match ending {
            Ending::Stopped => None,
            Ending::Failed => Some(error.unwrap_or_else(|| "unknown".into())),
            Ending::Done => error,
        };
        let usage = TurnUsage::from_result(v);
        if let (Some(used), Some(limit)) = (usage.context_used, usage.context_limit) {
            let c = self.context.get_or_insert_with(ContextUsage::default);
            c.used = used;
            c.limit = limit;
        }
        self.settle_turn();
        self.status = None;
        // The `/clear` turn's own result: a page just emptied stays empty.
        if !self.blocks.is_empty() {
            self.blocks.push(Block::Footer {
                duration_ms: v["duration_ms"].as_u64().unwrap_or_default(),
                ending,
                usage,
                at: self.clock,
            });
        }
        if let Some(id) = v["session_id"].as_str() {
            self.session_id = Some(id.to_string());
        }
        // A CLI without lifecycle messages starts the next queued prompt
        // when the turn ends.
        if !self.queued.is_empty() && !self.info.has_capability("msg_lifecycle_v1") {
            let q = self.queued.remove(0);
            self.push_prompt_with_images(&q.text, &q.images);
        }
        // The CLI sends the result before it starts what waits, so idle
        // here would let a local queue or a hand over slip in ahead of it.
        if !self.queued.is_empty() {
            self.busy = true;
        }
        true
    }

    /// The stream ended: claude.exe exited or its pipe broke. Whatever the
    /// turn left open is over. Returns whether anything changed.
    pub fn end(&mut self) -> bool {
        self.stream_ended = true;
        let was = self.busy || !self.queued.is_empty() || !self.background.is_empty();
        let (relayed, mut typed): (Vec<_>, Vec<_>) = std::mem::take(&mut self.queued)
            .into_iter()
            .partition(|q| q.relayed);
        self.dropped.append(&mut typed);
        // No later start takes them: a resume builds a new Folio, and its
        // first prompt goes as the human's. So they are said, not sent.
        let unsent: Vec<_> = self.relayed_dropped.drain(..).chain(relayed).collect();
        for q in unsent {
            let line = q.text.lines().next().unwrap_or_default();
            let said: String = line.chars().take(80).collect();
            self.notice(Notice::Info(format!(
                "Claude ended before this prompt of Horadric's ran: {said}"
            )));
        }
        // The CLI's background tasks die with it, and a new process says
        // nothing of them until its set first changes.
        self.background.clear();
        let rested = self.rest_lanes(|_| true);
        self.settle_turn() || was || rested
    }

    /// The task ids of the background shells whose command ends by itself,
    /// see [`crate::rarity::ends_by_itself`]: the turn's end is a wait on
    /// them. A subagent's count too, since one that waits on its own build
    /// is off the CLI's list until the build wakes it, and only the build
    /// says it is not done. Only those the CLI lists as running,
    /// so one gone from the list, or never on it, holds nothing. Read from
    /// the page rather than from the hooks, so a replay finds them too.
    pub fn builds_at_work(&self) -> Vec<String> {
        fn find(steps: &[Step], left: &mut HashSet<&str>, out: &mut Vec<String>) {
            for step in steps {
                if let Some((id, command)) = shell_behind(step) {
                    if left.remove(id) && crate::rarity::ends_by_itself(command) {
                        out.push(id.to_string());
                    }
                }
                if let Some(lane) = &step.lane {
                    find(&lane.steps, left, out);
                }
            }
        }
        let mut left: HashSet<&str> = (self.background.iter())
            .filter(|t| !t.ambient && !t.is_agent())
            .map(|t| t.task_id.as_str())
            .collect();
        let mut out = Vec::new();
        // A dev server's command is found once near the end or not at all,
        // so a day of blocks is walked only while something runs.
        for block in self.blocks.iter().rev() {
            if left.is_empty() {
                break;
            }
            let Block::Tools(steps) = block else {
                continue;
            };
            find(steps, &mut left, &mut out);
        }
        out
    }

    /// How many agents work in the background, such as subagents started
    /// with run_in_background: they go on after the turn's result, until
    /// the CLI wakes Claude with what they found.
    pub fn agents_at_work(&self) -> usize {
        self.background.iter().filter(|t| t.is_agent()).count()
    }

    /// Ends what a turn left open: asks no one can answer now, steps whose
    /// result will never come. Returns whether a block changed.
    fn settle_turn(&mut self) -> bool {
        fn stop(steps: &mut [Step]) -> bool {
            let mut changed = false;
            for s in steps {
                if s.state == StepState::Running {
                    s.state = StepState::Stopped;
                    changed = true;
                }
                if let Some(lane) = s.lane.as_mut() {
                    changed |= stop(&mut lane.steps);
                }
            }
            changed
        }
        let mut changed = false;
        for b in &mut self.blocks {
            match b {
                Block::Ask { state, .. }
                | Block::Question { state, .. }
                | Block::Plan { state, .. }
                    if *state == AskState::Waiting =>
                {
                    *state = AskState::NotNeeded;
                    changed = true;
                }
                Block::Tools(steps) => changed |= stop(steps),
                _ => {}
            }
        }
        changed |= self.elicitation_withdrawn(None);
        self.busy = false;
        self.open.clear();
        self.streamed.clear();
        // What a turn's asks and hidden tools kept is of no use past it.
        self.asked.clear();
        self.withdrawn.clear();
        self.hidden.clear();
        self.ask_inputs.clear();
        changed
    }

    /// The lines to write to the CLI's stdin that the model made on its
    /// own, oldest first.
    pub fn take_outbox(&mut self) -> Vec<String> {
        let out = std::mem::take(&mut self.outbox);
        out.into_iter().map(|(_, line)| line).collect()
    }

    fn control_request(&mut self, v: &Value, line: &str) -> bool {
        let request = &v["request"];
        let request_id = v["request_id"].as_str().unwrap_or_default().to_string();
        if request["subtype"] == "elicitation" {
            return self.elicitation(request_id, request);
        }
        if request["subtype"] == "hook_callback" && request["callback_id"] == REVIEW_HOOK {
            // An ask makes the CLI ask as `can_use_tool`, which becomes
            // the ask card; nothing said lets the edit go as the mode
            // would.
            let tool = request["input"]["tool_name"].as_str().unwrap_or_default();
            let edits = EDIT_TOOLS.split('|').any(|t| t == tool);
            let answer = match self.review && edits {
                true => serde_json::json!({"hookSpecificOutput": {
                    "hookEventName": "PreToolUse",
                    "permissionDecision": "ask",
                    "permissionDecisionReason": "The human reviews each edit.",
                }}),
                false => serde_json::json!({}),
            };
            self.outbox
                .push((request_id.clone(), control_success(&request_id, answer)));
            return false;
        }
        if request["subtype"] != "can_use_tool" {
            // Unanswered, the CLI may wait on it for good. An error is what
            // it gets from any client that does not know a subtype.
            let subtype = request["subtype"].as_str().unwrap_or_default();
            let error = control_error(
                &request_id,
                &format!("Unsupported control request subtype: {subtype}"),
            );
            self.outbox.push((request_id, error));
            return self.raw(line);
        }
        let tool = request["tool_name"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let input = request["input"].clone();
        let tool_use_id = request["tool_use_id"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        if !tool_use_id.is_empty() {
            self.asked.insert(request_id.clone(), tool_use_id.clone());
        }
        if hidden_tool(&tool) {
            self.ask_inputs.insert(request_id.clone(), input.clone());
            if !tool_use_id.is_empty() {
                self.hidden
                    .insert(tool_use_id.clone(), (tool.clone(), input.clone()));
            }
        }
        match tool.as_str() {
            "AskUserQuestion" => self.blocks.push(Block::Question {
                request_id,
                tool_use_id,
                questions: questions(&input),
                answers: Vec::new(),
                state: AskState::Waiting,
            }),
            "ExitPlanMode" => self.blocks.push(Block::Plan {
                request_id,
                tool_use_id,
                plan: input["plan"].as_str().unwrap_or_default().to_string(),
                state: AskState::Waiting,
                feedback: String::new(),
            }),
            _ => {
                let summary = summarize(&tool, &input);
                self.blocks.push(Block::Ask {
                    request_id,
                    shown: ask_shown(&tool, &input),
                    summary,
                    tool,
                    input,
                    suggestions: request["permission_suggestions"].clone(),
                    state: AskState::Waiting,
                });
            }
        }
        true
    }

    /// The CLI gave up a request of its own, such as an ask it no longer
    /// needs answered.
    fn cancel(&mut self, request_id: &str) -> bool {
        if let Some(tool_use) = self.asked.get(request_id) {
            self.withdrawn.insert(tool_use.clone());
        }
        if self.elicitation_withdrawn(Some(request_id)) {
            return true;
        }
        self.blocks.iter_mut().any(|b| match b {
            Block::Ask {
                request_id: r,
                state,
                ..
            }
            | Block::Question {
                request_id: r,
                state,
                ..
            }
            | Block::Plan {
                request_id: r,
                state,
                ..
            } if r == request_id && *state == AskState::Waiting => {
                *state = AskState::NotNeeded;
                true
            }
            _ => false,
        })
    }
}

/// A text field's trimmed contents, None when there are none.
fn said(v: &Value) -> Option<String> {
    let t = v.as_str()?.trim();
    (!t.is_empty()).then(|| t.to_string())
}

/// The tool of the ask `request_id` among `blocks`.
fn input_tool<'a>(blocks: &'a [Block], request_id: &str) -> &'a str {
    (blocks.iter())
        .find_map(|b| match b {
            Block::Ask {
                request_id: r,
                tool,
                ..
            } if r == request_id => Some(tool.as_str()),
            _ => None,
        })
        .unwrap_or_default()
}

/// What a slash command printed, from the user message the CLI wraps it
/// in, or None for any other text.
fn command_output(s: &str) -> Option<String> {
    let inner = ["local-command-stdout", "local-command-stderr"]
        .iter()
        .find_map(|tag| {
            let open = format!("<{tag}>");
            let close = format!("</{tag}>");
            let start = s.find(&open)? + open.len();
            let end = s[start..].find(&close)? + start;
            Some(s[start..end].trim().to_string())
        })?;
    (!inner.is_empty()).then_some(inner)
}

/// The line that sets the effort level. The CLI has no control request for
/// it (2.1.312 refuses `set_effort`), so it goes as the `/effort` command;
/// the levels each model takes are in [`ModelInfo::effort_levels`].
pub fn effort_line(level: &str) -> String {
    prompt_line(&format!("/effort {level}"))
}

/// What an ask's card shows: all of what the tool acts on (every line of
/// a command, a file's whole path), or its input as JSON when the tool
/// names nothing, cut short only past what anyone would read.
fn ask_shown(tool: &str, input: &Value) -> String {
    const MAX: usize = 20_000;
    let subject = subject(tool, input).trim_end();
    if !subject.trim().is_empty() {
        return subject.to_string();
    }
    let mut s = serde_json::to_string_pretty(input).unwrap_or_default();
    if s.len() > MAX {
        let cut = (0..=MAX)
            .rev()
            .find(|&i| s.is_char_boundary(i))
            .unwrap_or(0);
        s.truncate(cut);
        s.push('\u{2026}');
    }
    s
}

/// Why a failed `result` failed, in words: its errors, else its text,
/// else what its subtype means. Empty when it says nothing.
fn failure(v: &Value) -> String {
    let errors: Vec<&str> = (v["errors"].as_array().into_iter().flatten())
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .collect();
    if !errors.is_empty() {
        return errors.join(" ");
    }
    if let Some(text) = v["result"]
        .as_str()
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        return text.to_string();
    }
    match v["subtype"].as_str().unwrap_or_default() {
        "error_max_turns" => "It took as many turns as it may.".to_string(),
        "error_max_budget_usd" => "It spent as much as it may.".to_string(),
        "error_during_execution" => "Something went wrong while it ran.".to_string(),
        _ => String::new(),
    }
}

/// The answer to a control request the Folio cannot serve, shaped as the
/// SDK shapes its errors.
pub fn control_error(request_id: &str, error: &str) -> String {
    serde_json::json!({
        "type": "control_response",
        "response": {"subtype": "error", "request_id": request_id, "error": error},
    })
    .to_string()
}

/// The `control_response` to a `can_use_tool`. An allow echoes the input
/// back as `updatedInput`, which the CLI requires.
pub fn control_response(request_id: &str, allow: bool, input: Value) -> String {
    let response = if allow {
        serde_json::json!({"behavior": "allow", "updatedInput": input})
    } else {
        serde_json::json!({"behavior": "deny", "message": "The user denied this in Horadric."})
    };
    control_success(request_id, response)
}

/// What a tool call acts on, whole: a command, a file's path, a pattern.
/// Empty for a tool not known here.
fn subject<'a>(tool: &str, input: &'a Value) -> &'a str {
    let field = |name: &str| input[name].as_str().unwrap_or_default();
    match tool {
        "Bash" | "PowerShell" => field("command"),
        "Read" | "Edit" | "Write" | "MultiEdit" => field("file_path"),
        "NotebookEdit" => field("notebook_path"),
        "Grep" | "Glob" => field("pattern"),
        "WebFetch" => field("url"),
        "WebSearch" => field("query"),
        "Task" | "Agent" => field("description"),
        "Skill" => field("skill"),
        "ToolSearch" => field("query"),
        _ => "",
    }
}

/// One line saying what a tool call does: a command, a file name, a pattern.
pub fn summarize(tool: &str, input: &Value) -> String {
    let text = subject(tool, input);
    match tool {
        "Read" | "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => first_line(file_name(text)),
        _ => first_line(text),
    }
}

/// The last part of a path, either slash.
fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn first_line(text: &str) -> String {
    let mut lines = text.trim().lines();
    let first = lines.next().unwrap_or_default().trim_end();
    if lines.next().is_some() {
        format!("{first} \u{2026}")
    } else {
        first.to_string()
    }
}

/// All the text of a message's content, such as an error the CLI wrote
/// as the reply.
fn text_in(message: &Value) -> String {
    let texts = (message["content"].as_array().into_iter().flatten())
        .filter(|b| b["type"] == "text")
        .map(|b| text_of(b, "text"));
    texts.collect::<Vec<_>>().join("\n")
}

fn text_of(block: &Value, field: &str) -> String {
    block[field].as_str().unwrap_or_default().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: &str = include_str!("../../tests/fixtures/headless/plain.jsonl");
    const TOOLS: &str = include_str!("../../tests/fixtures/headless/tools.jsonl");
    const BASH_ALLOW: &str = include_str!("../../tests/fixtures/headless/bash_allow.jsonl");
    const BASH_DENY: &str = include_str!("../../tests/fixtures/headless/bash_deny.jsonl");
    const INTERRUPT: &str = include_str!("../../tests/fixtures/headless/interrupt.jsonl");
    const ASK_INTERRUPT: &str = include_str!("../../tests/fixtures/headless/ask_interrupt.jsonl");

    /// Feeds lines until `stop` says so, returning the rest.
    fn feed_until<'a>(
        f: &mut Folio,
        lines: &mut impl Iterator<Item = &'a str>,
        stop: impl Fn(&Value) -> bool,
    ) {
        for line in lines.by_ref() {
            f.feed(line);
            if serde_json::from_str::<Value>(line).is_ok_and(|v| stop(&v)) {
                return;
            }
        }
    }

    fn play(prompt: &str, stream: &str) -> Folio {
        let mut f = Folio::new();
        f.push_prompt(prompt);
        for line in stream.lines() {
            f.feed(line);
        }
        f
    }

    fn replies(f: &Folio) -> Vec<&str> {
        f.blocks
            .iter()
            .filter_map(|b| match b {
                Block::Reply(t) => Some(t.as_str()),
                _ => None,
            })
            .collect()
    }

    fn runs(f: &Folio) -> Vec<&Vec<Step>> {
        f.blocks
            .iter()
            .filter_map(|b| match b {
                Block::Tools(s) => Some(s),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_plain_reply_is_a_prompt_a_reply_and_a_footer() {
        let f = play("Reply with exactly: pong", PLAIN);
        assert_eq!(
            f.session_id.as_deref(),
            Some("66ae460d-6bf3-497a-b900-ca35ea75f5e3")
        );
        assert_eq!(f.model.as_deref(), Some("claude-fable-5-1"));
        assert!(!f.busy);
        assert_eq!(f.blocks.len(), 3, "{:#?}", f.blocks);
        assert_eq!(
            f.blocks[0],
            Block::Prompt("Reply with exactly: pong".into())
        );
        assert_eq!(f.blocks[1], Block::Reply("pong".into()));
        match f.blocks[2] {
            Block::Footer {
                duration_ms,
                ending,
                ..
            } => {
                assert_eq!(duration_ms, 2691);
                assert_eq!(ending, Ending::Done);
            }
            ref b => panic!("{b:?}"),
        }
    }

    #[test]
    fn the_reply_grows_as_deltas_stream_in() {
        let mut f = Folio::new();
        f.push_prompt("p");
        let mut lines = TOOLS.lines();
        feed_until(&mut f, &mut lines, |v| {
            v["event"]["delta"]["text"] == " says \"A tiny scrat"
        });
        assert_eq!(replies(&f), ["notes.txt just says \"A tiny scrat"]);
        assert!(f.busy);
    }

    #[test]
    fn tool_steps_fold_into_one_run_with_their_summaries() {
        let f = play("p", TOOLS);
        let runs = runs(&f);
        assert_eq!(runs.len(), 1, "{:#?}", f.blocks);
        let steps = runs[0];
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].tool, "Read");
        assert_eq!(steps[0].summary, "notes.txt");
        assert_eq!(steps[0].state, StepState::Done);
        assert_eq!(steps[1].tool, "Grep");
        assert_eq!(steps[1].summary, "println");
        assert_eq!(steps[1].state, StepState::Done);
        assert_eq!(
            replies(&f),
            ["notes.txt just says \"A tiny scratch folder.\" and the only println is in `main.rs:2`, printing \"hello\"."]
        );
        // Redacted thinking streams empty and shows nothing.
        assert!(!f.blocks.iter().any(|b| matches!(b, Block::Thinking(_))));
    }

    #[test]
    fn a_step_runs_until_its_result() {
        let mut f = Folio::new();
        f.push_prompt("p");
        let mut lines = TOOLS.lines();
        feed_until(&mut f, &mut lines, |v| {
            v["type"] == "assistant" && v["message"]["content"][0]["name"] == "Read"
        });
        assert_eq!(runs(&f)[0][0].state, StepState::Running);
        assert_eq!(runs(&f)[0][0].summary, "notes.txt");
    }

    #[test]
    fn a_bash_ask_is_answered_with_the_input_echoed() {
        let mut f = Folio::new();
        f.push_prompt("p");
        let mut lines = BASH_ALLOW.lines();
        feed_until(&mut f, &mut lines, |v| v["type"] == "control_request");
        let Some(Block::Ask {
            request_id,
            tool,
            summary,
            input,
            state,
            ..
        }) = f.blocks.last().cloned()
        else {
            panic!("{:#?}", f.blocks);
        };
        assert_eq!(tool, "Bash");
        assert_eq!(summary, "echo horadric-test > out.txt");
        assert_eq!(state, AskState::Waiting);
        assert_eq!(f.pending_asks(), [request_id.as_str()]);

        let line = f.answer(&request_id, true).unwrap();
        let v: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["type"], "control_response");
        assert_eq!(v["response"]["request_id"], request_id.as_str());
        assert_eq!(v["response"]["response"]["behavior"], "allow");
        assert_eq!(v["response"]["response"]["updatedInput"], input);
        assert!(f.answer(&request_id, true).is_none(), "answered once only");
        assert!(f.pending_asks().is_empty());

        for line in lines {
            f.feed(line);
        }
        assert_eq!(runs(&f)[0][0].state, StepState::Done);
        assert!(!f.busy);
    }

    #[test]
    fn a_denied_ask_gives_a_message_and_the_step_fails() {
        let mut f = Folio::new();
        f.push_prompt("p");
        let mut lines = BASH_DENY.lines();
        feed_until(&mut f, &mut lines, |v| v["type"] == "control_request");
        let id = f.pending_asks()[0].to_string();
        let v: Value = serde_json::from_str(&f.answer(&id, false).unwrap()).unwrap();
        assert_eq!(v["response"]["response"]["behavior"], "deny");
        assert!(v["response"]["response"]["message"].is_string());
        assert!(v["response"]["response"].get("updatedInput").is_none());
        for line in lines {
            f.feed(line);
        }
        assert_eq!(runs(&f)[0][0].state, StepState::Failed);
        assert!(matches!(
            f.blocks.iter().find(|b| matches!(b, Block::Ask { .. })),
            Some(Block::Ask {
                state: AskState::Denied,
                ..
            })
        ));
        assert_eq!(
            replies(&f),
            ["The command was refused, so out2.txt was not written."]
        );
    }

    #[test]
    fn always_adds_the_suggested_rules_and_a_reason_goes_with_a_deny() {
        let rules = serde_json::json!([{"type": "addRules", "behavior": "allow",
            "rules": [{"toolName": "Bash", "ruleContent": "echo:*"}],
            "destination": "localSettings"}]);
        let ask = |f: &mut Folio, id: &str| {
            f.feed(
                &serde_json::json!({"type": "control_request", "request_id": id,
                    "request": {"subtype": "can_use_tool", "tool_name": "Bash",
                        "input": {"command": "echo hi"}, "tool_use_id": "t",
                        "permission_suggestions": rules}})
                .to_string(),
            );
        };
        let mut f = Folio::new();
        ask(&mut f, "a");
        let v: Value = serde_json::from_str(&f.reply("a", Reply::Always).unwrap()).unwrap();
        let r = &v["response"]["response"];
        assert_eq!(r["behavior"], "allow");
        assert_eq!(r["updatedInput"]["command"], "echo hi");
        assert_eq!(r["updatedPermissions"], rules);

        ask(&mut f, "b");
        let v: Value =
            serde_json::from_str(&f.reply("b", Reply::Deny(" use ls ")).unwrap()).unwrap();
        assert_eq!(v["response"]["response"]["behavior"], "deny");
        assert_eq!(v["response"]["response"]["message"], "use ls");
        assert!(f.reply("b", Reply::Allow).is_none(), "answered once only");
    }

    #[test]
    fn an_unknown_request_is_not_answered() {
        let mut f = Folio::new();
        assert!(f.answer("nope", true).is_none());
    }

    #[test]
    fn an_interrupt_ends_the_turn_stopped_and_the_next_turn_goes_on() {
        let mut f = Folio::new();
        f.push_prompt("Write the numbers");
        let mut lines = INTERRUPT.lines();
        feed_until(&mut f, &mut lines, |v| v["type"] == "result");
        assert!(!f.busy);
        assert!(matches!(
            f.blocks.last(),
            Some(Block::Footer {
                ending: Ending::Stopped,
                ..
            })
        ));
        // Streamed once, then copied whole by the cut-short assistant
        // message: one reply, not two.
        let first = replies(&f);
        assert_eq!(first.len(), 1);
        assert!(first[0].starts_with("one\ntwo\nthree"));
        assert_eq!(first[0].len(), 227);

        f.push_prompt("Reply with exactly: still here");
        for line in lines {
            f.feed(line);
        }
        assert_eq!(replies(&f)[1], "still here");
        assert!(matches!(
            f.blocks.last(),
            Some(Block::Footer {
                ending: Ending::Done,
                ..
            })
        ));
        let prompts = f
            .blocks
            .iter()
            .filter(|b| matches!(b, Block::Prompt(_)))
            .count();
        assert_eq!(prompts, 2);
    }

    fn footers(f: &Folio) -> Vec<Ending> {
        f.blocks
            .iter()
            .filter_map(|b| match b {
                Block::Footer { ending, .. } => Some(*ending),
                _ => None,
            })
            .collect()
    }

    /// Plays two turns, the second prompt sent after the first result.
    fn play_two(stream: &str, edit: impl Fn(Value) -> Value) -> Folio {
        let mut f = Folio::new();
        let mut prompts = ["two", "one"].to_vec();
        f.push_prompt(prompts.pop().unwrap());
        for line in stream.lines() {
            let v = edit(serde_json::from_str(line).unwrap());
            f.feed(&v.to_string());
            if v["type"] == "result" {
                if let Some(next) = prompts.pop() {
                    f.push_prompt(next);
                }
            }
        }
        f
    }

    #[test]
    fn esc_during_an_ask_withdraws_it_and_stops_the_turn() {
        let mut f = Folio::new();
        f.push_prompt("Run echo");
        let mut lines = ASK_INTERRUPT.lines();
        feed_until(&mut f, &mut lines, |v| v["type"] == "control_request");
        let id = f.pending_asks()[0].to_string();
        feed_until(&mut f, &mut lines, |v| {
            v["type"] == "control_cancel_request"
        });
        assert!(f.pending_asks().is_empty());
        assert!(
            f.answer(&id, true).is_none(),
            "no answer to a withdrawn ask"
        );
        feed_until(&mut f, &mut lines, |v| v["type"] == "result");
        assert!(!f.busy);
        assert!(f.blocks.iter().any(|b| matches!(
            b,
            Block::Ask {
                state: AskState::NotNeeded,
                ..
            }
        )));
        assert_eq!(runs(&f)[0][0].state, StepState::Stopped);
        assert_eq!(footers(&f)[0], Ending::Stopped);

        f.push_prompt("Reply with exactly: still here");
        for line in lines {
            f.feed(line);
        }
        assert_eq!(replies(&f).last(), Some(&"still here"));
        assert_eq!(footers(&f)[1], Ending::Done);
    }

    #[test]
    fn a_turn_s_end_lapses_its_asks_and_stops_its_steps() {
        let mut f = Folio::new();
        f.push_prompt("p");
        let mut lines = BASH_ALLOW.lines();
        feed_until(&mut f, &mut lines, |v| v["type"] == "control_request");
        let id = f.pending_asks()[0].to_string();
        assert!(f.end(), "the stream ending mid turn changes what shows");
        assert!(!f.busy);
        assert!(f.pending_asks().is_empty());
        assert!(f.answer(&id, true).is_none());
        assert_eq!(runs(&f)[0][0].state, StepState::Stopped);
        assert!(!f.end(), "and once only");

        // A result with an ask still waiting lapses it the same way.
        let mut f = Folio::new();
        f.push_prompt("p");
        let mut lines = BASH_ALLOW.lines();
        feed_until(&mut f, &mut lines, |v| v["type"] == "control_request");
        f.feed(r#"{"type":"result","subtype":"error_during_execution","is_error":true,"duration_ms":10}"#);
        assert!(f.pending_asks().is_empty());
        assert_eq!(footers(&f)[0], Ending::Failed);
    }

    #[test]
    fn a_request_the_folio_cannot_serve_is_refused_and_kept_raw() {
        let mut f = Folio::new();
        let line =
            r#"{"type":"control_request","request_id":"r9","request":{"subtype":"something_new"}}"#;
        assert!(f.feed(line));
        assert!(matches!(f.blocks.last(), Some(Block::Raw(_))));
        let out = f.take_outbox();
        assert_eq!(out.len(), 1);
        let v: Value = serde_json::from_str(&out[0]).unwrap();
        assert_eq!(v["type"], "control_response");
        assert_eq!(v["response"]["subtype"], "error");
        assert_eq!(v["response"]["request_id"], "r9");
        assert!(v["response"]["error"]
            .as_str()
            .unwrap()
            .contains("something_new"));
        assert!(f.take_outbox().is_empty(), "sent once");
        assert!(f.pending_asks().is_empty());
    }

    #[test]
    fn a_replay_does_not_answer_a_request_again() {
        let ask = |id: &str| {
            format!(
                r#"{{"type":"control_request","request_id":"{id}","request":{{"subtype":"x"}}}}"#
            )
        };
        let mut f = Folio::new();
        f.feed(&ask("r1"));
        f.feed_sent(&control_error(
            "r1",
            "Unsupported control request subtype: x",
        ));
        f.feed(&ask("r2"));
        let out = f.take_outbox();
        assert_eq!(out.len(), 1, "only the one never answered");
        assert!(out[0].contains("\"r2\""));
    }

    #[test]
    fn initialize_is_known_sent_once_replayed() {
        let mut f = Folio::new();
        assert!(!f.initialized);
        let line = Folio::new().initialize();
        f.feed_sent(&line);
        assert!(f.initialized);
        let mut g = Folio::new();
        g.initialize();
        assert!(g.initialized);
    }

    #[test]
    fn a_question_without_its_tool_use_still_echoes_its_input() {
        let mut f = Folio::new();
        f.push_prompt("p");
        let input =
            serde_json::json!({"questions": [{"question": "Q?", "options": [{"label": "A"}]}]});
        let line = serde_json::json!({"type": "control_request", "request_id": "q1", "request": {
            "subtype": "can_use_tool", "tool_name": "AskUserQuestion", "input": input}});
        f.feed(&line.to_string());
        let out = f.answer_question("q1", &[vec!["A".into()]]).unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        let echoed = &v["response"]["response"]["updatedInput"];
        assert_eq!(echoed["questions"], input["questions"]);
        assert_eq!(echoed["answers"]["Q?"], "A");

        let plan = serde_json::json!({"type": "control_request", "request_id": "p1", "request": {
            "subtype": "can_use_tool", "tool_name": "ExitPlanMode", "input": {"plan": "Do it."}}});
        f.feed(&plan.to_string());
        let out = f.approve_plan("p1", None).unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["response"]["response"]["updatedInput"]["plan"], "Do it.");
    }

    #[test]
    fn the_first_ask_names_its_tool_for_the_tile() {
        let mut f = Folio::new();
        f.push_prompt("p");
        assert_eq!(f.first_ask(), None);
        let input =
            serde_json::json!({"questions": [{"question": "Q?", "options": [{"label": "A"}]}]});
        let q = serde_json::json!({"type": "control_request", "request_id": "q1", "request": {
            "subtype": "can_use_tool", "tool_name": "AskUserQuestion", "input": input}});
        f.feed(&q.to_string());
        let bash = serde_json::json!({"type": "control_request", "request_id": "b1", "request": {
            "subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": "ls"}}});
        f.feed(&bash.to_string());
        let (tool, asked) = f.first_ask().unwrap();
        assert_eq!(tool, "AskUserQuestion");
        assert_eq!(asked["questions"][0]["question"], "Q?");
        assert_eq!(asked["questions"][0]["options"][0]["label"], "A");
        f.answer_question("q1", &[vec!["A".into()]]);
        assert_eq!(
            f.first_ask(),
            Some(("Bash".into(), serde_json::json!({"command": "ls"})))
        );
    }

    #[test]
    fn a_turn_keeps_nothing_of_its_asks_once_over() {
        for stream in [ASK_QUESTION, PLAN_KEEP, ASK_INTERRUPT, BASH_ALLOW] {
            let (f, _) = live("p", stream, |f, id| {
                let picks = [vec!["Blue".into()], vec!["Large".into()]];
                f.answer_question(id, &picks)
                    .or_else(|| f.keep_planning(id, KEEP))
                    .or_else(|| f.answer(id, true))
                    .unwrap()
            });
            assert!(f.hidden.is_empty() && f.asked.is_empty());
            assert!(f.withdrawn.is_empty() && f.ask_inputs.is_empty());
        }
    }

    #[test]
    fn a_delta_after_the_copy_adds_nothing() {
        let mut f = Folio::new();
        f.push_prompt("p");
        let lines = [
            r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"m1"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}}"#,
            r#"{"type":"assistant","message":{"id":"m1","content":[{"type":"thinking","thinking":"Hmm."}]}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"Hmm."}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_stop","index":0}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Hel"}}}"#,
            r#"{"type":"assistant","message":{"id":"m1","content":[{"type":"text","text":"Hello"}]}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"lo"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_stop","index":1}}"#,
        ];
        for l in lines {
            f.feed(l);
        }
        assert_eq!(
            f.blocks[1..],
            [Block::Thinking("Hmm.".into()), Block::Reply("Hello".into())],
            "{:#?}",
            f.blocks
        );
    }

    #[test]
    fn an_ask_without_a_summary_shows_its_input() {
        let mut f = Folio::new();
        f.feed(r#"{"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"mcp__x__y","input":{"a":1}}}"#);
        let Some(Block::Ask { shown, .. }) = f.blocks.last() else {
            panic!("{:#?}", f.blocks);
        };
        assert_eq!(shown, "{\n  \"a\": 1\n}");
        let long = ask_shown("x", &serde_json::json!({"a": "\u{e9}".repeat(20_000)}));
        assert!(long.len() <= 20_000 + 3 && long.ends_with('\u{2026}'));
    }

    #[test]
    fn an_ask_shows_all_it_acts_on() {
        let bash = serde_json::json!({"command": "echo hi\nrm -rf ~\n"});
        assert_eq!(ask_shown("Bash", &bash), "echo hi\nrm -rf ~");
        let edit = serde_json::json!({"file_path": "C:\\a\\b\\pane.rs"});
        assert_eq!(ask_shown("Edit", &edit), "C:\\a\\b\\pane.rs");
        assert_eq!(summarize("Edit", &edit), "pane.rs");
    }

    #[test]
    fn without_partial_messages_the_assistant_copy_is_the_reply() {
        let mut f = Folio::new();
        f.push_prompt("p");
        for line in PLAIN.lines().filter(|l| !l.contains("\"stream_event\"")) {
            f.feed(line);
        }
        assert_eq!(replies(&f), ["pong"]);
    }

    #[test]
    fn a_turn_is_finished_once_its_result_came() {
        let mut f = Folio::new();
        assert!(!f.turn_finished());
        f.push_prompt("p");
        assert!(!f.turn_finished());
        for line in PLAIN.lines() {
            f.feed(line);
        }
        assert!(f.turn_finished());
        f.push_prompt("again");
        assert!(!f.turn_finished());
    }

    #[test]
    fn background_tasks_are_state_not_blocks() {
        let mut f = Folio::new();
        let two = r#"{"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"b1","task_type":"local_bash","description":"npm run dev"},{"task_id":"a2","task_type":"local_agent","description":"Review"}],"uuid":"u","session_id":"s"}"#;
        assert!(f.feed(two));
        assert!(!f.feed(two));
        assert_eq!(f.background.len(), 2);
        assert_eq!(f.background[0].description, "npm run dev");
        assert!(f.feed(r#"{"type":"system","subtype":"background_tasks_changed","tasks":[]}"#));
        assert!(f.background.is_empty());
        assert!(f.blocks.is_empty());
    }

    #[test]
    fn background_agents_work_past_the_turn_s_result() {
        let mut f = play("p", PLAIN);
        assert!(!f.busy);
        assert_eq!(f.agents_at_work(), 0);
        let set = |tasks: &str| {
            format!(r#"{{"type":"system","subtype":"background_tasks_changed","tasks":[{tasks}]}}"#)
        };
        let agent = r#"{"task_id":"a1","task_type":"local_agent","description":"Review"}"#;
        let shell = r#"{"task_id":"b1","task_type":"local_bash","description":"npm run dev"}"#;
        let ambient =
            r#"{"task_id":"w1","task_type":"local_agent","description":"w","ambient":true}"#;
        f.feed(&set(&[agent, shell, ambient].join(",")));
        assert_eq!(
            f.agents_at_work(),
            1,
            "a shell or ambient task is not an agent at work"
        );
        f.feed(&set(shell));
        assert_eq!(f.agents_at_work(), 0, "the set replaces, it does not add");
        assert_eq!(f.background.len(), 1);
    }

    /// The CLI's list of background shells, by id.
    fn shells_listed(ids: &[&str]) -> String {
        let tasks: Vec<Value> = (ids.iter())
            .map(|id| serde_json::json!({"task_id": id, "task_type": "local_bash", "description": "d"}))
            .collect();
        serde_json::json!({"type": "system", "subtype": "background_tasks_changed", "tasks": tasks})
            .to_string()
    }

    /// A Bash call sent to the background as shell `id`, and its answer.
    fn shell_sent(id: &str, command: &str) -> [String; 2] {
        let call = format!("toolu_{id}");
        [
            serde_json::json!({"type": "assistant", "message": {"id": format!("msg_{id}"), "role": "assistant",
                "content": [{"type": "tool_use", "id": call, "name": "Bash",
                    "input": {"command": command, "run_in_background": true}}]}}),
            serde_json::json!({"type": "user", "message": {"role": "user",
                "content": [{"type": "tool_result", "tool_use_id": call, "content": "Running"}]},
                "tool_use_result": {"stdout": "", "stderr": "", "interrupted": false, "backgroundTaskId": id}}),
        ]
        .map(|v| v.to_string())
    }

    const HEAVY: &str = "cd repo && horadric heavy -- cargo test";

    #[test]
    fn a_build_in_the_background_is_at_work_until_it_leaves_the_list() {
        // Its answer and the list that has it come in either order.
        for listed_first in [false, true] {
            let mut f = Folio::new();
            let mut lines = shell_sent("h1", HEAVY).to_vec();
            lines.insert(if listed_first { 1 } else { 2 }, shells_listed(&["h1"]));
            for line in &lines[..2] {
                f.feed(line);
                assert!(f.builds_at_work().is_empty(), "one of the two is missing");
            }
            f.feed(&lines[2]);
            assert_eq!(f.builds_at_work(), ["h1"]);
            f.feed(&shells_listed(&[]));
            assert!(f.builds_at_work().is_empty());
        }
    }

    #[test]
    fn a_list_from_before_a_build_does_not_end_it() {
        let mut f = Folio::new();
        for line in shell_sent("d1", "npm run dev") {
            f.feed(&line);
        }
        for line in shell_sent("h1", HEAVY) {
            f.feed(&line);
        }
        f.feed(&shells_listed(&["d1"]));
        assert!(
            f.builds_at_work().is_empty(),
            "a dev server alone is no wait"
        );
        f.feed(&shells_listed(&["d1", "h1"]));
        assert_eq!(f.builds_at_work(), ["h1"]);
        // The build ends first, and the server runs on.
        f.feed(&shells_listed(&["d1"]));
        assert!(f.builds_at_work().is_empty());
    }

    #[test]
    fn a_build_over_before_its_answer_came_is_not_at_work() {
        let mut f = Folio::new();
        let [call, answer] = shell_sent("h1", HEAVY);
        f.feed(&call);
        f.feed(&shells_listed(&["h1"]));
        f.feed(&shells_listed(&[]));
        f.feed(&answer);
        assert!(f.builds_at_work().is_empty());
        // Nor one the list only knows by another id.
        f.feed(&shells_listed(&["other"]));
        assert!(f.builds_at_work().is_empty());
    }

    /// The same call, made by the subagent that Agent call `parent` sent.
    /// Its lines have only the text, as the CLI's do.
    fn shell_sent_by(parent: &str, id: &str, command: &str) -> [String; 2] {
        shell_sent(id, command).map(|line| {
            let mut v: Value = serde_json::from_str(&line).unwrap();
            v["parent_tool_use_id"] = parent.into();
            v.as_object_mut().unwrap().remove("tool_use_result");
            if v["type"] == "user" {
                v["message"]["content"][0]["content"] =
                    format!("Command running in background with ID: {id}. Output is written to: x")
                        .into();
            }
            v.to_string()
        })
    }

    #[test]
    fn an_agent_waiting_on_its_own_build_is_at_work_until_the_build_ends() {
        let mut f = Folio::new();
        let agent = serde_json::json!({"type": "assistant", "message": {"id": "m", "role": "assistant",
            "content": [{"type": "tool_use", "id": "toolu_a", "name": "Agent", "input": {"prompt": "x"}}]}});
        f.feed(&agent.to_string());
        for line in shell_sent_by("toolu_a", "d1", "npm run dev") {
            f.feed(&line);
        }
        for line in shell_sent_by("toolu_a", "h1", HEAVY) {
            f.feed(&line);
        }
        // The CLI drops the agent and lists only what it left running.
        f.feed(&shells_listed(&["d1", "h1"]));
        assert_eq!(f.agents_at_work(), 0);
        assert_eq!(f.builds_at_work(), ["h1"]);
        f.feed(&shells_listed(&["d1"]));
        assert!(f.builds_at_work().is_empty(), "its dev server is no wait");
    }

    #[test]
    fn a_killed_build_is_not_at_work() {
        let mut f = Folio::new();
        for line in shell_sent("h1", HEAVY) {
            f.feed(&line);
        }
        f.feed(&shells_listed(&["d1", "h1"]));
        assert_eq!(f.builds_at_work(), ["h1"]);
        f.feed(r#"{"type":"system","subtype":"task_notification","task_id":"h1","status":"killed","summary":"s"}"#);
        assert!(f.builds_at_work().is_empty());
    }

    #[test]
    fn a_missed_set_cannot_keep_an_agent_at_work() {
        let set = r#"{"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"a1","task_type":"local_agent","description":"Review"}]}"#;
        let done = r#"{"type":"system","subtype":"task_notification","task_id":"a1","status":"completed","summary":"s"}"#;
        let mut f = Folio::new();
        f.feed(set);
        assert!(f.feed(done), "its notification ends it");
        assert_eq!(f.agents_at_work(), 0);
        assert!(f.blocks.is_empty());

        let mut f = Folio::new();
        f.feed(set);
        assert!(f.end(), "the CLI ending ends its tasks");
        assert_eq!(f.agents_at_work(), 0);
        assert!(!f.end());
    }

    #[test]
    fn system_lines_for_other_hosts_stay_quiet() {
        let mut f = Folio::new();
        for s in [
            "session_state_changed",
            "turn_duration",
            "ui_toast",
            "task_summary",
            "api_error",
        ] {
            f.feed(&format!(r#"{{"type":"system","subtype":"{s}"}}"#));
        }
        f.feed(r#"{"type":"system","subtype":"informational","level":"info","content":"verbose"}"#);
        assert!(f.blocks.is_empty());
    }

    #[test]
    fn system_lines_meant_for_the_human_are_notices() {
        let mut f = Folio::new();
        f.feed(r#"{"type":"system","subtype":"notification","key":"k","text":"Heads up","priority":"low"}"#);
        f.feed(
            r#"{"type":"system","subtype":"informational","level":"warning","content":"Careful"}"#,
        );
        f.feed(
            r#"{"type":"system","subtype":"local_command_output","content":"Set model to sonnet"}"#,
        );
        // The same output again as the user message the CLI wraps it in.
        f.feed(r#"{"type":"user","message":{"content":"<local-command-stdout>Set model to sonnet</local-command-stdout>"}}"#);
        let n: Vec<_> = (f.blocks.iter())
            .filter_map(|b| match b {
                Block::Notice(n) => Some(n.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            n,
            [
                Notice::Info("Heads up".into()),
                Notice::Info("Careful".into()),
                Notice::CommandOutput("Set model to sonnet".into()),
            ]
        );
    }

    #[test]
    fn commands_changed_replaces_the_command_list() {
        let mut f = Folio::new();
        f.feed(r#"{"type":"system","subtype":"commands_changed","commands":[{"name":"deploy","description":"Ship it","argumentHint":""}]}"#);
        assert_eq!(f.info.commands.len(), 1);
        assert_eq!(f.slash_commands("dep")[0].description, "Ship it");
    }

    #[test]
    fn thinking_with_text_gets_a_block_of_its_own() {
        let mut f = Folio::new();
        f.push_prompt("p");
        let lines = [
            r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"m1"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"Hmm, "}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"yes."}}}"#,
            r#"{"type":"assistant","message":{"id":"m1","content":[{"type":"thinking","thinking":"Hmm, yes."}]}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_stop","index":0}}"#,
        ];
        for l in lines {
            f.feed(l);
        }
        assert_eq!(f.blocks[1], Block::Thinking("Hmm, yes.".into()));
        assert_eq!(f.blocks.len(), 2);
    }

    #[test]
    fn review_turns_each_edit_into_an_ask_that_can_be_changed() {
        let mut f = Folio::new();
        let init: Value = serde_json::from_str(&f.initialize()).unwrap();
        assert!(init["request"]["hooks"].is_null() && !f.review_hooked);
        let mut f = Folio::new();
        f.review = true;
        let line = f.initialize();
        let init: Value = serde_json::from_str(&line).unwrap();
        assert!(f.review_hooked);
        let mut g = Folio::new();
        g.feed_sent(&line);
        assert!(g.review_hooked);
        f.review = false;
        let hook = &init["request"]["hooks"]["PreToolUse"][0];
        assert_eq!(hook["hookCallbackIds"][0], REVIEW_HOOK);
        assert!(hook["matcher"].as_str().unwrap().contains("Write"));
        let callback = |id: &str, tool: &str| {
            serde_json::json!({"type": "control_request", "request_id": id, "request": {
                "subtype": "hook_callback", "callback_id": REVIEW_HOOK,
                "input": {"hook_event_name": "PreToolUse", "tool_name": tool,
                    "tool_input": {}}}})
            .to_string()
        };
        // Off, the edit goes as the mode says.
        f.feed(&callback("h1", "Write"));
        let out: Value = serde_json::from_str(&f.take_outbox()[0]).unwrap();
        assert_eq!(out["response"]["request_id"], "h1");
        assert_eq!(out["response"]["response"], serde_json::json!({}));
        f.review = true;
        f.feed(&callback("h2", "Write"));
        let out: Value = serde_json::from_str(&f.take_outbox()[0]).unwrap();
        let said = &out["response"]["response"]["hookSpecificOutput"];
        assert_eq!(said["permissionDecision"], "ask");
        // Anything but an edit is not held back.
        f.feed(&callback("h3", "Bash"));
        let out: Value = serde_json::from_str(&f.take_outbox()[0]).unwrap();
        assert_eq!(out["response"]["response"], serde_json::json!({}));
        // The ask that follows can land with the human's own text.
        let input = serde_json::json!({"file_path": "a.txt", "content": "four"});
        assert_eq!(edit_text("Write", &input).as_deref(), Some("four"));
        f.feed(
            &serde_json::json!({"type": "control_request", "request_id": "r1",
            "request": {"subtype": "can_use_tool", "tool_name": "Write", "input": input}})
            .to_string(),
        );
        let line = f.reply("r1", Reply::Change("five")).unwrap();
        let v: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["response"]["response"]["behavior"], "allow");
        assert_eq!(v["response"]["response"]["updatedInput"]["content"], "five");
        assert_eq!(
            v["response"]["response"]["updatedInput"]["file_path"],
            "a.txt"
        );
        assert_eq!(edit_text("MultiEdit", &serde_json::json!({})), None);
    }

    #[test]
    fn a_rewind_of_the_files_says_how_it_went() {
        let mut f = Folio::new();
        let line = f.rewind_files("u-1");
        let v: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["request"]["subtype"], "rewind_files");
        assert_eq!(v["request"]["user_message_id"], "u-1");
        let id = v["request_id"].as_str().unwrap().to_string();
        let ok = serde_json::json!({"type": "control_response", "response": {
            "subtype": "success", "request_id": id, "response": {"canRewind": true}}});
        f.feed(&ok.to_string());
        assert_eq!(f.files_rewound.take(), Some(Ok(())));
        let line = f.rewind_files("u-2");
        let v: Value = serde_json::from_str(&line).unwrap();
        let id = v["request_id"].as_str().unwrap().to_string();
        let refused = serde_json::json!({"type": "control_response", "response": {
            "subtype": "error", "request_id": id, "error": "File rewinding is not enabled."}});
        f.feed(&refused.to_string());
        assert_eq!(
            f.files_rewound.take(),
            Some(Err("File rewinding is not enabled.".into()))
        );
        assert!(f.blocks.is_empty());
    }

    #[test]
    fn a_stream_with_no_line_it_knows_is_unreadable() {
        let mut f = Folio::new();
        for _ in 0..UNREADABLE_AFTER - 1 {
            f.feed("not json at all");
        }
        assert!(!f.unreadable());
        f.feed(r#"{"type":"brand_new_kind"}"#);
        assert!(f.unreadable());
        // A CLI that printed a little and quit is unreadable too.
        let mut f = Folio::new();
        f.feed("Warning: something");
        assert!(!f.unreadable());
        f.end();
        assert!(f.unreadable());
        // One line it knows, and the rest is the protocol growing.
        let mut f = Folio::new();
        f.feed("Warning: something");
        for line in PLAIN.lines().take(1) {
            f.feed(line);
        }
        for _ in 0..2 * UNREADABLE_AFTER {
            f.feed(r#"{"type":"brand_new_kind"}"#);
        }
        f.end();
        assert!(!f.unreadable());
        // A CLI that ended silent failed to start, which says why itself.
        let mut f = Folio::new();
        f.end();
        assert!(!f.unreadable());
    }

    #[test]
    fn unknown_lines_are_kept_raw() {
        let mut f = Folio::new();
        assert!(f.feed("not json"));
        assert!(f.feed(r#"{"type":"something_new","x":1}"#));
        assert!(f.feed(r#"{"type":"system","subtype":"something_new"}"#));
        assert_eq!(f.blocks.len(), 3);
        assert!(f.blocks.iter().all(|b| matches!(b, Block::Raw(_))));
        assert!(!f.feed(r#"{"type":"system","subtype":"hook_started"}"#));
        assert!(!f.feed(""));
    }

    #[test]
    fn summaries_are_one_line() {
        let s = |tool, input: Value| summarize(tool, &input);
        assert_eq!(
            s(
                "Bash",
                serde_json::json!({"command": "cargo test\ncargo fmt"})
            ),
            "cargo test \u{2026}"
        );
        assert_eq!(
            s(
                "Edit",
                serde_json::json!({"file_path": "C:\\a\\b\\pane.rs"})
            ),
            "pane.rs"
        );
        assert_eq!(
            s("Write", serde_json::json!({"file_path": "/a/b/c.md"})),
            "c.md"
        );
        assert_eq!(
            s("Glob", serde_json::json!({"pattern": "**/*.rs"})),
            "**/*.rs"
        );
        assert_eq!(s("TodoWrite", serde_json::json!({"todos": []})), "");
    }

    const EDITS: &str = include_str!("../../tests/fixtures/headless/edits.jsonl");
    const ASK_QUESTION: &str = include_str!("../../tests/fixtures/headless/ask_question.jsonl");
    const PLAN_APPROVE: &str = include_str!("../../tests/fixtures/headless/plan_approve.jsonl");
    const PLAN_ACCEPT_EDITS: &str =
        include_str!("../../tests/fixtures/headless/plan_accept_edits.jsonl");
    const PLAN_KEEP: &str = include_str!("../../tests/fixtures/headless/plan_keep.jsonl");
    const SUBAGENT: &str = include_str!("../../tests/fixtures/headless/subagent.jsonl");
    const IMAGE: &str = include_str!("../../tests/fixtures/headless/image.jsonl");
    const QUEUED_NEXT: &str = include_str!("../../tests/fixtures/headless/queued_next.jsonl");
    const QUEUED_NOW: &str = include_str!("../../tests/fixtures/headless/queued_now.jsonl");
    const COMPACT: &str = include_str!("../../tests/fixtures/headless/compact.jsonl");
    const CLEAR: &str = include_str!("../../tests/fixtures/headless/clear.jsonl");
    const API_RETRY: &str = include_str!("../../tests/fixtures/headless/api_retry.jsonl");
    const CONTROLS: &str = include_str!("../../tests/fixtures/headless/controls.jsonl");
    const EFFORT: &str = include_str!("../../tests/fixtures/headless/effort.jsonl");
    const TRANSCRIPT_EDITS: &str =
        include_str!("../../tests/fixtures/headless/transcript_edits.jsonl");
    const TRANSCRIPT_IMAGE: &str =
        include_str!("../../tests/fixtures/headless/transcript_image.jsonl");
    const BACKGROUND_AGENT: &str =
        include_str!("../../tests/fixtures/headless/background_agent.jsonl");
    const TRANSCRIPT_SUBAGENT: &str =
        include_str!("../../tests/fixtures/headless/transcript_subagent.jsonl");

    /// The red 16 by 16 PNG of image.jsonl.
    const RED_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAIAAACQkWg2AAAAGElEQVR4nGP4z8BAEiJN9aiGUQ0MQ0kDAJD5/wGaM2eTAAAAAElFTkSuQmCC";

    fn steps(f: &Folio) -> Vec<&Step> {
        runs(f).into_iter().flatten().collect()
    }

    fn notices(f: &Folio) -> Vec<&Notice> {
        f.blocks
            .iter()
            .filter_map(|b| match b {
                Block::Notice(n) => Some(n),
                _ => None,
            })
            .collect()
    }

    fn request_id(line: &str) -> Value {
        serde_json::from_str::<Value>(line).unwrap()["request_id"].clone()
    }

    #[test]
    fn init_describes_the_session() {
        let f = play("p", PLAIN);
        assert_eq!(f.info.claude_version, "2.1.312");
        assert_eq!(f.info.api_key_source, "none");
        assert_eq!(f.permission_mode(), "auto");
        assert!(f.info.tools.iter().any(|t| t == "Bash"));
        let f = play("p", CONTROLS);
        assert!(f.info.has_capability("msg_lifecycle_v1"));
        assert_eq!(f.info.mcp_servers[0].name, "horadric");
        assert!(f
            .slash_commands("/comp")
            .iter()
            .any(|c| c.name == "compact"));
    }

    /// Plays the controls recording with its request ids made ours, and
    /// returns the lines sent.
    fn controls() -> (Folio, Vec<String>) {
        let mut f = Folio::new();
        let sent = vec![
            f.initialize(),
            f.get_context_usage(),
            f.set_permission_mode("plan"),
            f.set_model("sonnet"),
        ];
        let ids: Vec<(&str, Value)> = ["init_1", "c1", "c2", "c3"]
            .into_iter()
            .zip(sent.iter().map(|l| request_id(l)))
            .collect();
        f.push_prompt("Reply with exactly: pong");
        for line in CONTROLS.lines() {
            f.feed(&ours(line, &ids));
        }
        (f, sent)
    }

    /// A recorded line with the request ids it answers made ours.
    fn ours(line: &str, ids: &[(&str, Value)]) -> String {
        let mut v: Value = serde_json::from_str(line).unwrap();
        if let Some((_, id)) = ids
            .iter()
            .find(|(theirs, _)| v["response"]["request_id"] == *theirs)
        {
            v["response"]["request_id"] = id.clone();
        }
        v.to_string()
    }

    #[test]
    fn control_requests_carry_their_fields() {
        let mut f = Folio::new();
        let v: Value = serde_json::from_str(&f.set_permission_mode("acceptEdits")).unwrap();
        assert_eq!(v["type"], "control_request");
        assert_eq!(v["request"]["subtype"], "set_permission_mode");
        assert_eq!(v["request"]["mode"], "acceptEdits");
        let w: Value = serde_json::from_str(&f.set_model("opus")).unwrap();
        assert_eq!(w["request"]["model"], "opus");
        assert_ne!(v["request_id"], w["request_id"]);
        let c: Value = serde_json::from_str(&f.get_context_usage()).unwrap();
        assert_eq!(c["request"]["subtype"], "get_context_usage");
        let e: Value = serde_json::from_str(&effort_line("high")).unwrap();
        assert_eq!(e["message"]["content"], "/effort high");
    }

    #[test]
    fn control_responses_set_mode_model_context_and_commands() {
        let (f, _) = controls();
        assert_eq!(f.permission_mode(), "plan");
        assert_eq!(f.model.as_deref(), Some("claude-sonnet-5-5"));
        let c = f.context.as_ref().unwrap();
        assert_eq!(c.used, 36674);
        assert_eq!(c.limit, 1_000_000);
        assert_eq!(c.auto_compact_at, Some(967_000));
        assert!(c
            .categories
            .iter()
            .any(|k| k.name == "System prompt" && !k.deferred));
        assert!(c.categories.iter().any(|k| k.deferred));
        let compact = &f.slash_commands("compact")[0];
        assert!(!compact.description.is_empty());
        let m = f.info.models.iter().find(|m| m.value == "default").unwrap();
        assert!(m.effort_levels.iter().any(|l| l == "high"));
        // set_model's own words come as a slash command's output.
        assert!(notices(&f)
            .iter()
            .any(|n| matches!(n, Notice::CommandOutput(t) if t.contains("sonnet"))));
        // The responses to requests not ours (c4, c5) show nothing.
        assert!(!notices(&f).iter().any(|n| matches!(n, Notice::Refused(_))));
    }

    #[test]
    fn only_a_pick_of_the_humans_that_was_taken_is_kept() {
        let mut f = Folio::new();
        let took = |id: Value, model: &str| {
            serde_json::json!({"type": "control_response", "response": {
                "subtype": "success", "request_id": id, "response": {"model": model}}})
            .to_string()
        };
        let id = request_id(&f.set_model("opus"));
        f.feed(&took(id, "claude-opus-5-5"));
        assert_eq!(f.picked, None);
        let id = request_id(&f.pick_model("sonnet"));
        assert_eq!(f.picked, None);
        f.feed(&took(id, "claude-sonnet-5-5"));
        assert_eq!(f.picked.as_deref(), Some("sonnet"));
        let id = request_id(&f.pick_model("nope"));
        f.feed(&control_error(id.as_str().unwrap(), "Unknown model"));
        assert_eq!(f.picked.as_deref(), Some("sonnet"));
    }

    #[test]
    fn a_refused_request_of_ours_is_a_notice() {
        let mut f = Folio::new();
        let id = request_id(&f.set_model("nope"));
        let id = id.as_str().unwrap();
        assert!(f.feed(&control_error(id, "Unknown model")));
        assert_eq!(notices(&f), [&Notice::Refused("Unknown model".into())]);
        assert!(!f.feed(&control_error(id, "again")), "answered once only");
    }

    #[test]
    fn edits_carry_their_diff_and_counts() {
        let f = play("p", EDITS);
        let edits: Vec<&FileEdit> = steps(&f).iter().filter_map(|s| s.edit.as_ref()).collect();
        assert_eq!(edits.len(), 3, "{:#?}", f.blocks);
        assert_eq!(edits[0].file_name(), "hello.txt");
        assert!(edits[0].created);
        assert_eq!(edits[0].counts(), "+2 -0");
        assert_eq!(edits[1].file_name(), "main.rs");
        assert_eq!(edits[1].changes[0].new, "println!(\"bye\");");
        assert_eq!(edits[1].hunks[0].lines[1], "-    println!(\"hello\");");
        assert_eq!(edits[1].counts(), "+1 -1");
        assert_eq!(edits[2].counts(), "+1 -1");
        let read = steps(&f).into_iter().find(|s| s.tool == "Read").unwrap();
        assert!(read.edit.is_none());
        assert!(read.output.contains("fn main()"));
    }

    #[test]
    fn a_footer_has_the_turn_s_tokens_and_the_context_left() {
        let f = play("p", EDITS);
        let Some(Block::Footer { usage, .. }) = f.blocks.last() else {
            panic!("{:#?}", f.blocks.last());
        };
        assert_eq!(usage.output_tokens, 850);
        assert_eq!(usage.cache_read_tokens, 90054);
        assert_eq!(usage.context_limit, Some(1_000_000));
        let used = usage.context_used.unwrap();
        assert!(used > 50_000 && used < 60_000, "{used}");
        assert_eq!(f.context.as_ref().unwrap().used, used);
    }

    #[test]
    fn ask_user_question_is_a_question_answered_with_its_answers() {
        let mut f = Folio::new();
        f.push_prompt("p");
        let mut lines = ASK_QUESTION.lines();
        feed_until(&mut f, &mut lines, |v| v["type"] == "control_request");
        assert!(
            !steps(&f).iter().any(|s| s.tool == "AskUserQuestion"),
            "not a step"
        );
        let Some(Block::Question {
            request_id,
            questions,
            state: AskState::Waiting,
            ..
        }) = f.blocks.last().cloned()
        else {
            panic!("{:#?}", f.blocks.last());
        };
        assert_eq!(f.pending_asks(), [request_id.as_str()]);
        assert_eq!(questions.len(), 2);
        assert_eq!(questions[0].question, "Which color do you prefer?");
        assert_eq!(questions[0].options[1].label, "Blue");
        assert_eq!(questions[0].options[1].description, "Blue color");
        assert!(questions[1].multi_select);

        let line = f
            .answer_question(&request_id, &[vec!["Blue".into()], vec!["Large".into()]])
            .unwrap();
        let v: Value = serde_json::from_str(&line).unwrap();
        let r = &v["response"]["response"];
        assert_eq!(r["behavior"], "allow");
        assert_eq!(
            r["updatedInput"]["answers"],
            serde_json::json!({"Which color do you prefer?": "Blue", "Which sizes do you want?": "Large"})
        );
        assert_eq!(r["updatedInput"]["questions"][1]["multiSelect"], true);
        assert!(f.answer_question(&request_id, &[]).is_none(), "once only");

        for line in lines {
            f.feed(line);
        }
        let Some(Block::Question { answers, state, .. }) = f
            .blocks
            .iter()
            .find(|b| matches!(b, Block::Question { .. }))
        else {
            unreachable!()
        };
        assert_eq!(*state, AskState::Allowed);
        assert_eq!(answers, &["Blue", "Large"]);
        assert_eq!(replies(&f).last(), Some(&"Blue, Large"));
    }

    fn plan_until_ask(stream: &str) -> (Folio, std::str::Lines<'_>, String) {
        let mut f = Folio::new();
        f.push_prompt("p");
        let mut lines = stream.lines();
        feed_until(&mut f, &mut lines, |v| v["type"] == "control_request");
        assert_eq!(f.permission_mode(), "plan");
        let Some(Block::Plan {
            request_id, plan, ..
        }) = f.blocks.last()
        else {
            panic!("{:#?}", f.blocks.last());
        };
        assert!(plan.contains("goodbye"));
        let id = request_id.clone();
        (f, lines, id)
    }

    #[test]
    fn an_approved_plan_leaves_plan_mode_by_itself() {
        let (mut f, lines, id) = plan_until_ask(PLAN_APPROVE);
        assert!(!steps(&f).iter().any(|s| s.tool == "ExitPlanMode"));
        let v: Value = serde_json::from_str(&f.approve_plan(&id, None).unwrap()).unwrap();
        let r = &v["response"]["response"];
        assert_eq!(r["behavior"], "allow");
        assert!(r["updatedInput"]["plan"]
            .as_str()
            .unwrap()
            .contains("goodbye"));
        assert!(r.get("updatedPermissions").is_none());
        for line in lines {
            f.feed(line);
        }
        assert_eq!(f.permission_mode(), "default");
        assert!(f.blocks.iter().any(|b| matches!(
            b,
            Block::Plan {
                state: AskState::Allowed,
                ..
            }
        )));
    }

    #[test]
    fn a_plan_approved_into_a_mode_switches_to_it() {
        let (mut f, lines, id) = plan_until_ask(PLAN_ACCEPT_EDITS);
        let v: Value =
            serde_json::from_str(&f.approve_plan(&id, Some("acceptEdits")).unwrap()).unwrap();
        assert_eq!(
            v["response"]["response"]["updatedPermissions"],
            serde_json::json!([{"type": "setMode", "mode": "acceptEdits", "destination": "session"}])
        );
        for line in lines {
            f.feed(line);
        }
        assert_eq!(f.permission_mode(), "acceptEdits");
    }

    const KEEP: &str = "Keep planning: also print a blank line first.";

    #[test]
    fn a_plan_sent_back_keeps_planning_with_the_feedback() {
        let (mut f, lines, id) = plan_until_ask(PLAN_KEEP);
        let v: Value = serde_json::from_str(&f.keep_planning(&id, KEEP).unwrap()).unwrap();
        assert_eq!(v["response"]["response"]["behavior"], "deny");
        assert_eq!(v["response"]["response"]["message"], KEEP);
        for line in lines {
            f.feed(line);
        }
        assert_eq!(f.permission_mode(), "plan");
        let Some(Block::Plan {
            state, feedback, ..
        }) = f.blocks.iter().find(|b| matches!(b, Block::Plan { .. }))
        else {
            unreachable!()
        };
        assert_eq!((*state, feedback.as_str()), (AskState::Denied, KEEP));
        assert_eq!(replies(&f).last(), Some(&"revising"));
    }

    #[test]
    fn a_subagent_s_work_folds_into_its_step() {
        let f = play("p", SUBAGENT);
        let agent = steps(&f).into_iter().find(|s| s.tool == "Agent").unwrap();
        assert_eq!(agent.state, StepState::Done);
        assert_eq!(agent.summary, "Read notes.txt content");
        let lane = agent.lane.as_ref().unwrap();
        assert_eq!(lane.agent_type, "general-purpose");
        assert_eq!(lane.steps.len(), 1, "{lane:#?}");
        assert_eq!(lane.steps[0].tool, "Read");
        assert_eq!(lane.steps[0].state, StepState::Done);
        assert!(
            lane.text.contains("A tiny scratch folder."),
            "{}",
            lane.text
        );
        assert!(lane.tokens > 0);
        // Its words are not the main reply's.
        assert!(replies(&f).iter().all(|r| !r.contains("Exact content")));
        assert!(replies(&f)
            .last()
            .unwrap()
            .starts_with("The subagent found"));
        assert!(!f.blocks.iter().any(|b| matches!(b, Block::Raw(_))));
    }

    #[test]
    fn a_background_agent_works_on_after_its_step_is_done() {
        let lines: Vec<&str> = BACKGROUND_AGENT.lines().collect();
        let notified = (lines.iter())
            .position(|l| l.contains("\"subtype\":\"task_notification\""))
            .unwrap();
        let f = play(
            "p",
            &lines[..notified].join(
                "
",
            ),
        );
        let agent = steps(&f).into_iter().find(|s| s.tool == "Agent").unwrap();
        assert_eq!(agent.state, StepState::Done, "launched is done");
        let lane = agent.lane.as_ref().unwrap();
        assert!(lane.working);
        assert_eq!(lane.task_id, "a7548526e7c37b501");
        assert_eq!(lane.steps[0].tool, "Read");
        let (i, path) = f.find_task("a7548526e7c37b501").unwrap();
        assert!(matches!(f.blocks[i], Block::Tools(_)));
        assert_eq!(path, std::slice::from_ref(&agent.id));
        assert!(f.find_task("").is_none());

        let f = play("p", BACKGROUND_AGENT);
        let agent = steps(&f).into_iter().find(|s| s.tool == "Agent").unwrap();
        assert!(!agent.lane.as_ref().unwrap().working);
    }

    fn red() -> ImageData {
        ImageData::from_bytes(&crate::release::base64_decode(RED_PNG).unwrap()).unwrap()
    }

    #[test]
    fn a_prompt_with_an_image_shows_its_thumbnail() {
        let mut f = Folio::new();
        let line = f.push_prompt_with_images("What color is this image?", &[red()]);
        assert!(line.contains("\"type\":\"image\""));
        for l in IMAGE.lines() {
            f.feed(l);
        }
        let Block::Images(images) = &f.blocks[1] else {
            panic!("{:#?}", f.blocks);
        };
        assert_eq!(images[0].media_type, "image/png");
        assert_eq!(images[0].size, Some((16, 16)));
        assert_eq!(replies(&f), ["Red"]);
    }

    /// Plays a recording where a prompt was queued at the first text, its
    /// uuid made the one the Folio gave it. Returns the Folio, how many
    /// waited after each line, and every line in order with whether it
    /// was sent (true) or came from the CLI.
    fn play_queued(stream: &str, priority: Priority) -> (Folio, Vec<usize>, Vec<(bool, String)>) {
        let mut f = Folio::new();
        f.push_prompt("Count");
        let mut all = vec![(true, prompt_line("Count"))];
        let mut uuid = None;
        let mut queued_seen = Vec::new();
        for line in stream.lines() {
            let mut v: Value = serde_json::from_str(line).unwrap();
            if uuid.is_none() && v["event"]["delta"]["type"] == "text_delta" {
                let sent = f.queue_prompt("Reply with exactly: queued", &[], priority);
                let l: Value = serde_json::from_str(&sent).unwrap();
                let want = if priority == Priority::Now {
                    "now"
                } else {
                    "next"
                };
                assert_eq!(l["priority"], want);
                uuid = l["uuid"].as_str().map(str::to_string);
                all.push((true, sent));
            }
            if v["type"] == "command_lifecycle" {
                v["command_uuid"] = uuid.clone().into();
            }
            f.feed(&v.to_string());
            all.push((false, v.to_string()));
            queued_seen.push(f.queued.len());
        }
        (f, queued_seen, all)
    }

    #[test]
    fn a_prompt_sent_while_busy_waits_until_its_turn() {
        let (f, seen, _) = play_queued(QUEUED_NEXT, Priority::Next);
        assert!(seen.contains(&1) && *seen.last().unwrap() == 0);
        let order: Vec<&str> = f
            .blocks
            .iter()
            .filter_map(|b| match b {
                Block::Prompt(_) => Some("prompt"),
                Block::Footer { .. } => Some("footer"),
                _ => None,
            })
            .collect();
        assert_eq!(order, ["prompt", "footer", "prompt", "footer"]);
        assert_eq!(replies(&f).last(), Some(&"queued"));
        assert_eq!(footers(&f)[0], Ending::Done);
        assert!(!f.busy);
    }

    /// Whether the Folio was busy after each CLI line that is a result.
    fn busy_after_results(stream: &str, priority: Priority) -> Vec<bool> {
        let (_, _, all) = play_queued(stream, priority);
        let mut f = Folio::new();
        let mut busy = Vec::new();
        for (sent, line) in &all {
            if *sent {
                f.feed_sent(line);
                continue;
            }
            f.feed(line);
            if line.contains("\"type\":\"result\"") {
                busy.push(f.busy);
            }
        }
        busy
    }

    #[test]
    fn a_turn_with_a_prompt_waiting_stays_busy_past_its_result() {
        for (stream, priority) in [(QUEUED_NEXT, Priority::Next), (QUEUED_NOW, Priority::Now)] {
            // The first result comes before the queued prompt starts.
            assert_eq!(busy_after_results(stream, priority), [true, false]);
        }
    }

    #[test]
    fn an_interrupt_that_drops_the_queue_ends_the_wait() {
        let (_, _, all) = play_queued(QUEUED_NEXT, Priority::Next);
        let mut f = Folio::new();
        for (sent, line) in &all {
            if line.contains("\"state\":\"started\"") {
                break;
            }
            if *sent {
                f.feed_sent(line);
            } else {
                f.feed(line);
            }
        }
        assert!(f.busy && f.queued.len() == 1);
        let uuid = f.queued[0].uuid.clone();
        let answer = |still: Value| {
            serde_json::json!({"type": "control_response", "response": {
                "subtype": "success", "request_id": "x", "response": {"still_queued": still}}})
            .to_string()
        };
        f.feed(&answer(serde_json::json!([{ "uuid": uuid }])));
        assert!(f.busy && f.queued.len() == 1);
        f.feed(&answer(serde_json::json!([])));
        assert!(!f.busy && f.queued.is_empty());
        assert_eq!(f.dropped[0].text, "Reply with exactly: queued");
    }

    #[test]
    fn a_prompt_sent_next_is_folded_into_the_turn_running() {
        let mut f = Folio::new();
        f.push_prompt("Look around");
        f.feed(r#"{"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}]}}"#);
        let sent: Value =
            serde_json::from_str(&f.queue_prompt("Also check docs", &[], Priority::Next)).unwrap();
        assert_eq!(sent["priority"], "next");
        let uuid = sent["uuid"].as_str().unwrap().to_string();
        assert_eq!(f.queued.len(), 1);
        f.feed(r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"a"}]}}"#);
        f.feed(&serde_json::json!({"type": "command_lifecycle", "command_uuid": uuid, "state": "started"}).to_string());
        assert!(f.queued.is_empty() && f.busy);
        f.feed(r#"{"type":"assistant","message":{"id":"m2","content":[{"type":"text","text":"Docs too"}]}}"#);
        f.feed(r#"{"type":"result","subtype":"success","is_error":false,"duration_ms":5,"total_cost_usd":0.1}"#);
        let order: Vec<&str> = (f.blocks.iter())
            .filter_map(|b| match b {
                Block::Prompt(p) => Some(p.as_str()),
                Block::Footer { .. } => Some("footer"),
                _ => None,
            })
            .collect();
        assert_eq!(order, ["Look around", "Also check docs", "footer"]);
        assert_eq!(replies(&f).last(), Some(&"Docs too"));
        assert!(!f.busy);
    }

    #[test]
    fn a_prompt_sent_now_cuts_the_turn_short() {
        let (f, _, _) = play_queued(QUEUED_NOW, Priority::Now);
        let endings: Vec<Ending> = footers(&f);
        assert_eq!(endings, [Ending::Stopped, Ending::Done]);
        assert_eq!(replies(&f).last(), Some(&"queued"));
        assert!(f.queued.is_empty());
    }

    #[test]
    fn a_prompt_sent_while_idle_is_a_plain_prompt() {
        let mut f = Folio::new();
        let v: Value = serde_json::from_str(&f.queue_prompt("hi", &[], Priority::Now)).unwrap();
        assert!(v.get("priority").is_none());
        assert!(f.busy && f.queued.is_empty());
    }

    #[test]
    fn compact_is_a_notice_and_clear_empties_the_page() {
        let f = play_two(COMPACT, |v| v);
        let n = notices(&f);
        assert!(
            matches!(
                n[0],
                Notice::Compacted { trigger, pre_tokens: 36335, post_tokens: Some(14515) }
                    if trigger == "manual"
            ),
            "{n:?}"
        );
        assert_eq!(n[1], &Notice::CommandOutput("Compacted".into()));
        assert!(!f.blocks.iter().any(|b| matches!(b, Block::Raw(_))));

        let f = play_two(CLEAR, |v| v);
        assert!(f.blocks.is_empty(), "{:#?}", f.blocks);
        assert_eq!(f.cleared, 1);
        assert_eq!(
            f.session_id.as_deref(),
            Some("1fa7444a-1827-43b3-9f5c-c648973cfe3f"),
            "a new conversation after /clear"
        );
    }

    #[test]
    fn retries_are_one_notice_that_counts_up() {
        let f = play("p", API_RETRY);
        let n = notices(&f);
        assert_eq!(n.len(), 1, "{n:?}");
        assert!(matches!(
            n[0],
            Notice::Retrying {
                attempt: 7,
                max_retries: 10,
                status: None,
                ..
            }
        ));
        assert!(f.busy, "still trying");
    }

    #[test]
    fn effort_s_answer_is_a_reply_and_not_the_model() {
        let f = play_two(EFFORT, |v| v);
        assert!(replies(&f)
            .last()
            .unwrap()
            .starts_with("Set effort level to high"));
        assert_eq!(f.model.as_deref(), Some("claude-fable-5-1"));
    }

    #[test]
    fn a_failed_turn_says_why_unless_the_api_said_it() {
        let mut f = Folio::new();
        f.push_prompt("p");
        f.feed(r#"{"type":"result","subtype":"error_during_execution","is_error":true,"errors":["Tool crashed"]}"#);
        assert_eq!(
            notices(&f),
            [&Notice::Info("The turn failed: Tool crashed".into())]
        );
        f.push_prompt("again");
        f.feed(r#"{"type":"result","subtype":"error_max_turns","is_error":true}"#);
        assert_eq!(notices(&f).len(), 2);
        f.push_prompt("fine");
        f.feed(r#"{"type":"result","subtype":"success","is_error":false,"result":"Done."}"#);
        assert_eq!(notices(&f).len(), 2, "a turn that went well says nothing");
    }

    #[test]
    fn todo_write_is_the_todo_list_not_a_step() {
        // TodoWrite is off in 2.1.312 as installed here, so this is the
        // documented input; the model has been seen sending it as a string.
        let mut f = Folio::new();
        f.push_prompt("p");
        let list = r#"[{"content":"say hi","status":"in_progress","activeForm":"Saying hi"},{"content":"say bye","status":"pending","activeForm":"Saying bye"}]"#;
        let line = serde_json::json!({"type": "assistant", "message": {"id": "m1", "content": [
            {"type": "tool_use", "id": "t1", "name": "TodoWrite", "input": {"todos": list}}]}});
        assert!(f.feed(&line.to_string()));
        assert_eq!(f.todos.len(), 2);
        assert_eq!(f.todos[0].status, TodoStatus::InProgress);
        assert!(runs(&f).is_empty());
        let done: Value = serde_json::from_str(&list.replace("in_progress", "completed")).unwrap();
        let line = serde_json::json!({"type": "assistant", "message": {"id": "m2", "content": [
            {"type": "tool_use", "id": "t2", "name": "TodoWrite", "input": {"todos": done}}]}});
        assert!(f.feed(&line.to_string()));
        assert_eq!(f.todos[0].status, TodoStatus::Completed, "latest wins");
        f.feed(r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t2","content":"ok"}]}}"#);
        assert!(runs(&f).is_empty());
        f.feed(r#"{"type":"conversation_reset","trigger":"clear"}"#);
        assert!(f.todos.is_empty());
    }

    #[test]
    fn a_transcript_replays_as_history() {
        let f = Folio::from_transcript(TRANSCRIPT_EDITS);
        let prompts: Vec<&str> = f
            .blocks
            .iter()
            .filter_map(|b| match b {
                Block::Prompt(p) => Some(p.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(prompts.len(), 2, "{:#?}", f.blocks);
        assert!(prompts[0].starts_with("Do these three tool calls"));
        assert_eq!(prompts[1], "Reply with exactly: resumed");
        assert_eq!(replies(&f), ["done", "resumed"]);
        let counts: Vec<String> = steps(&f)
            .iter()
            .filter_map(|s| s.edit.as_ref().map(FileEdit::counts))
            .collect();
        assert_eq!(counts, ["+2 -0", "+1 -1", "+1 -1"]);
        assert!(steps(&f).iter().all(|s| s.state == StepState::Done));
        assert_eq!(f.history, f.blocks.len());
        assert!(!f.busy);
        assert_eq!(
            f.session_id.as_deref(),
            Some("4792f003-15a6-47f5-8cdd-efd07abf2ea4")
        );
    }

    #[test]
    fn a_subagents_own_transcript_reads_with_its_task_first() {
        let jsonl = concat!(
            r#"{"isSidechain":true,"type":"user","message":{"role":"user","content":"Find the hook events"}}"#,
            "
",
            r#"{"isSidechain":true,"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"Found them"}]}}"#,
        );
        assert!(Folio::from_transcript(jsonl).blocks.is_empty());
        let f = Folio::from_sidechain(jsonl);
        assert!(matches!(&f.blocks[0], Block::Prompt(p) if p == "Find the hook events"));
        assert_eq!(replies(&f), ["Found them"]);
    }

    #[test]
    fn a_transcript_keeps_images_and_subagents() {
        let f = Folio::from_transcript(TRANSCRIPT_IMAGE);
        assert!(matches!(&f.blocks[0], Block::Prompt(p) if p.starts_with("What color")));
        assert!(matches!(&f.blocks[1], Block::Images(i) if i[0].size == Some((16, 16))));
        assert_eq!(replies(&f), ["Red"]);

        let f = Folio::from_transcript(TRANSCRIPT_SUBAGENT);
        let agent = steps(&f).into_iter().find(|s| s.tool == "Agent").unwrap();
        assert!(agent
            .lane
            .as_ref()
            .unwrap()
            .text
            .contains("A tiny scratch folder."));
    }

    /// Feeds a host's replay: each line sent (true) or from the CLI.
    fn replay(lines: &[(bool, String)]) -> Folio {
        let mut f = Folio::new();
        for (sent, line) in lines {
            if *sent {
                f.feed_sent(line);
            } else {
                f.feed(line);
            }
        }
        f
    }

    /// Plays `stream` live, answering its one ask with `answer`, and
    /// returns the Folio and every line in order, sent or received.
    fn live(
        prompt: &str,
        stream: &str,
        answer: impl Fn(&mut Folio, &str) -> String,
    ) -> (Folio, Vec<(bool, String)>) {
        let mut f = Folio::new();
        f.push_prompt(prompt);
        let mut all = vec![(true, prompt_line(prompt))];
        for line in stream.lines() {
            f.feed(line);
            all.push((false, line.to_string()));
            if let Some(id) = f.pending_asks().first().map(|s| s.to_string()) {
                all.push((true, answer(&mut f, &id)));
            }
        }
        (f, all)
    }

    #[test]
    fn a_replay_with_what_was_sent_rebuilds_the_folio() {
        let (f, all) = live("p", ASK_QUESTION, |f, id| {
            f.answer_question(id, &[vec!["Blue".into()], vec!["Large".into()]])
                .unwrap()
        });
        assert_eq!(replay(&all).blocks, f.blocks);

        let (f, all) = live("p", PLAN_KEEP, |f, id| f.keep_planning(id, KEEP).unwrap());
        let r = replay(&all);
        assert_eq!(r.blocks, f.blocks);
        assert_eq!(r.permission_mode(), "plan");

        let (f, all) = live("p", BASH_DENY, |f, id| f.answer(id, false).unwrap());
        let r = replay(&all);
        assert_eq!(r.blocks, f.blocks);
        assert!(r.blocks.iter().any(|b| matches!(
            b,
            Block::Ask {
                state: AskState::Denied,
                ..
            }
        )));

        let (f, _, all) = play_queued(QUEUED_NEXT, Priority::Next);
        assert_eq!(replay(&all).blocks, f.blocks);

        let mut f = Folio::new();
        let mut all = vec![(
            true,
            f.push_prompt_with_images("What color is this image?", &[red()]),
        )];
        all.extend(IMAGE.lines().map(|l| (false, l.to_string())));
        for l in IMAGE.lines() {
            f.feed(l);
        }
        assert_eq!(replay(&all).blocks, f.blocks);
    }

    #[test]
    fn a_relayed_prompt_is_marked_and_waits_for_the_turn_to_end() {
        let mut f = Folio::new();
        let v: Value = serde_json::from_str(&f.relay_prompt("Go on.")).unwrap();
        assert_eq!(v["isSynthetic"], true);
        assert!(v["priority"].is_null());
        assert_eq!(f.blocks, [Block::Prompt("Go on.".into())]);
        assert!(f.busy);

        // While that turn runs: marked, and held until it ends.
        let line = f.relay_prompt("And then stop.");
        let v: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["isSynthetic"], true);
        assert_eq!(v["priority"], "later");
        assert_eq!(f.queued.len(), 1);
        assert_eq!(f.blocks.len(), 1);
        let started = serde_json::json!({"type": "command_lifecycle",
            "command_uuid": v["uuid"], "state": "started"});
        assert!(f.feed(&started.to_string()));
        assert!(f.queued.is_empty());
        assert_eq!(
            f.blocks.last(),
            Some(&Block::Prompt("And then stop.".into()))
        );

        // What went rebuilds the same Folio for a UI that attaches.
        let mut r = Folio::new();
        r.feed_sent(&relayed_prompt_line("Go on."));
        r.feed_sent(&line);
        r.feed(&started.to_string());
        assert_eq!(r.blocks, f.blocks);
    }

    /// What an interrupt answers when nothing still waits.
    const NONE_STILL_QUEUED: &str = r#"{"type":"control_response","response":{"subtype":"success","request_id":"x","response":{"still_queued":[]}}}"#;

    /// A turn running with a typed prompt and a relayed one waiting, then
    /// the interrupt's answer that drops both.
    fn stopped_with_both_waiting() -> Folio {
        let mut f = Folio::new();
        f.push_prompt("Look around");
        f.queue_prompt("Also check docs", &[], Priority::Next);
        f.relay_prompt("Quest: go on.");
        assert_eq!(f.queued.len(), 2);
        f.feed(NONE_STILL_QUEUED);
        f
    }

    fn texts(q: &[QueuedPrompt]) -> Vec<&str> {
        q.iter().map(|q| q.text.as_str()).collect()
    }

    #[test]
    fn a_dropped_relayed_prompt_is_kept_apart_from_the_humans() {
        let f = stopped_with_both_waiting();
        assert!(f.queued.is_empty());
        assert_eq!(texts(&f.dropped), ["Also check docs"]);
        assert_eq!(texts(&f.relayed_dropped), ["Quest: go on."]);

        // The same from what went, for a UI that attaches.
        let mut r = Folio::new();
        r.push_prompt("Look around");
        r.feed_sent(&relayed_queued_line("Quest: go on.", "u1"));
        r.feed_sent(&queued_prompt_line(
            "Also check docs",
            &[],
            "u2",
            Priority::Next,
        ));
        r.feed(NONE_STILL_QUEUED);
        assert_eq!(texts(&r.dropped), ["Also check docs"]);
        assert_eq!(texts(&r.relayed_dropped), ["Quest: go on."]);
    }

    #[test]
    fn a_dropped_relayed_prompt_is_sent_again_marked_and_once() {
        let mut f = stopped_with_both_waiting();
        f.relayed_dropped.push(QueuedPrompt {
            text: "Warriv: and this.".into(),
            ..f.relayed_dropped[0].clone()
        });
        f.busy = false;
        let lines = f.resend_relayed();
        assert_eq!(lines.len(), 2);
        // The first starts a turn, the second waits for its end.
        let v: Value = serde_json::from_str(&lines[0]).unwrap();
        assert_eq!(v["isSynthetic"], true);
        assert_eq!(v["message"]["content"], "Quest: go on.");
        assert!(v["priority"].is_null());
        assert_eq!(
            f.blocks.last(),
            Some(&Block::Prompt("Quest: go on.".into()))
        );
        let v: Value = serde_json::from_str(&lines[1]).unwrap();
        assert_eq!(v["isSynthetic"], true);
        assert_eq!(v["message"]["content"], "Warriv: and this.");
        assert_eq!(v["priority"], "later");
        assert!(f.queued[0].relayed);
        // The human's stays the composer's, and nothing goes twice.
        assert_eq!(texts(&f.dropped), ["Also check docs"]);
        assert!(f.relayed_dropped.is_empty());
        assert!(f.resend_relayed().is_empty());
    }

    #[test]
    fn a_relayed_prompt_claude_ended_under_is_said_not_drafted() {
        let mut f = Folio::new();
        f.push_prompt("Look around");
        f.queue_prompt("Also check docs", &[], Priority::Next);
        f.relay_prompt("Quest: go on.\nAnd more.");
        f.end();
        assert_eq!(texts(&f.dropped), ["Also check docs"]);
        assert!(f.relayed_dropped.is_empty());
        let said = "Claude ended before this prompt of Horadric's ran: Quest: go on.";
        assert_eq!(
            f.blocks.last(),
            Some(&Block::Notice(Notice::Info(said.into())))
        );
    }

    #[test]
    fn a_relayed_slash_command_goes_as_typed() {
        let mut f = Folio::new();
        let v: Value = serde_json::from_str(&f.relay_prompt("/compact")).unwrap();
        assert!(v.get("isSynthetic").is_none());
        assert_eq!(v["message"]["content"], "/compact");
    }

    #[test]
    fn a_prompt_the_cli_echoes_back_is_not_drawn_twice() {
        let mut f = Folio::new();
        f.push_prompt("hi");
        // As `--replay-user-messages` echoes one, and as the CLI echoes a
        // relayed one taken up mid turn without the flag.
        let typed = serde_json::json!({"type": "user", "uuid": "u1", "isReplay": true,
            "parent_tool_use_id": null, "message": {"role": "user", "content": "hi"}});
        let relayed = serde_json::json!({"type": "user", "uuid": "u2", "isReplay": true,
            "isSynthetic": true, "origin": {"kind": "unclassified"}, "parent_tool_use_id": null,
            "message": {"role": "user", "content": [{"type": "text", "text": "hi"}]}});
        assert!(!f.feed(&typed.to_string()));
        assert!(!f.feed(&relayed.to_string()));
        assert_eq!(f.blocks, [Block::Prompt("hi".into())]);
    }

    #[test]
    fn a_plugin_that_did_not_load_is_said_once() {
        let init = serde_json::json!({"type": "system", "subtype": "init", "session_id": "s",
            "plugin_errors": [{"plugin": "lint", "type": "dependency-unsatisfied",
                "message": "needs base 2"}]})
        .to_string();
        let mut f = Folio::new();
        assert!(f.feed(&init));
        // Init comes again with the next turn.
        f.feed(&init);
        let said = Notice::Info("Plugin lint did not load: needs base 2".into());
        assert_eq!(f.blocks, [Block::Notice(said)]);
    }

    #[test]
    fn a_replayed_control_request_takes_its_response() {
        let (f, sent) = controls();
        let ids: Vec<(&str, Value)> = ["init_1", "c1", "c2", "c3"]
            .into_iter()
            .zip(sent.iter().map(|l| request_id(l)))
            .collect();
        let mut r = Folio::new();
        for l in &sent {
            assert!(!r.feed_sent(l));
        }
        r.feed_sent(&prompt_line("Reply with exactly: pong"));
        for line in CONTROLS.lines() {
            r.feed(&ours(line, &ids));
        }
        assert_eq!(r.blocks, f.blocks);
        assert_eq!(r.permission_mode(), "plan");
        assert_eq!(r.model, f.model);
        assert_eq!(r.context, f.context);
        // A request made after the replay does not reuse an id.
        let next = request_id(&r.set_model("opus"));
        assert!(sent.iter().all(|l| request_id(l) != next));
    }

    #[test]
    fn a_model_servers_list_is_not_learnt_as_claudes() {
        let mut f = Folio::new();
        f.local = true;
        let id = request_id(&f.initialize());
        let answer = serde_json::json!({
            "type": "control_response",
            "response": {"subtype": "success", "request_id": id, "response": {"models": [
                {"value": "default", "resolvedModel": "learn-guard-7b", "displayName": "Default"},
                {"value": "learn-guard-7b", "resolvedModel": "learn-guard-7b",
                 "displayName": "learn-guard-7b", "description": "7B"},
            ]}},
        });
        f.feed(&answer.to_string());
        // Its own picker still lists them.
        assert_eq!(f.info.models.len(), 2);
        assert!(!(crate::usage::known_models().iter()).any(|(id, _)| id == "learn-guard-7b"));
    }

    #[test]
    fn a_model_server_that_refuses_the_token_gets_words_and_no_login_card() {
        let mut f = Folio::new();
        f.local = true;
        f.push_prompt("hi");
        let refused = r#"{"type":"system","subtype":"api_error","level":"error","error":{"status":401,"message":"401 unauthorized"},"retryAttempt":0,"maxRetries":10}"#;
        assert!(f.feed(refused));
        assert!(!f.feed(refused));
        assert!(!f.blocks.iter().any(|b| matches!(b, Block::SignIn(_))));
        let said: Vec<_> = (notices(&f).into_iter())
            .filter(|n| matches!(n, Notice::Info(t) if t == LOCAL_REFUSED))
            .collect();
        assert_eq!(said.len(), 1);
    }

    #[test]
    fn a_model_servers_failed_call_is_never_claudes_limit() {
        let said = |local: bool, kind: &str, text: &str| {
            let mut f = Folio::new();
            f.local = local;
            f.push_prompt("hi");
            let error = serde_json::json!({
                "type": "assistant",
                "error": kind,
                "message": {"id": "m1", "model": "<synthetic>", "role": "assistant",
                    "content": [{"type": "text", "text": text}]},
            });
            f.feed(&error.to_string());
            let title = notices(&f).iter().find_map(|n| match n {
                Notice::ApiError { kind, .. } => Some(api_error_title(kind)),
                _ => None,
            });
            title.unwrap_or_default()
        };
        assert_eq!(
            said(false, "rate_limit", "You've hit your limit"),
            "Usage limit reached"
        );
        assert_eq!(said(true, "rate_limit", "429 busy"), "Local server busy");
        assert_eq!(
            said(true, "server_error", "500"),
            "Local server is not answering"
        );
        assert_eq!(
            said(true, "unknown", "API Error: Connection error."),
            "Local server is not answering"
        );
        assert_eq!(said(true, "unknown", "Prompt is too long"), "API error");
        assert_eq!(
            said(false, "unknown", "API Error: Connection error."),
            "API error"
        );
        assert_eq!(
            local_retry_why(Some(401), "authentication_failed"),
            "The local server refused the token"
        );
        assert_eq!(
            local_retry_why(None, "unknown"),
            "Local server is not answering"
        );
    }

    #[test]
    fn a_refused_login_shows_one_sign_in_card() {
        let mut f = Folio::new();
        f.push_prompt("hi");
        let refused = r#"{"type":"system","subtype":"api_error","level":"error","error":{"status":401,"message":"401 OAuth token has expired"},"retryAttempt":0,"maxRetries":10}"#;
        assert!(f.feed(refused));
        let said = "OAuth token has expired \u{b7} Please run /login";
        let error = serde_json::json!({
            "type": "assistant",
            "error": "authentication_failed",
            "message": {"id": "m1", "model": "<synthetic>", "role": "assistant",
                "content": [{"type": "text", "text": said}]},
        });
        assert!(f.feed(&error.to_string()));
        let cards: Vec<&SignIn> = (f.blocks.iter())
            .filter_map(|b| match b {
                Block::SignIn(s) => Some(s),
                _ => None,
            })
            .collect();
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].state, SignInState::Needed);
        assert_eq!(cards[0].why, said);
        assert!(!f.blocks.iter().any(|b| matches!(b, Block::Reply(_))));
        // Asked for, the same card runs the login.
        f.sign_in_started(7);
        assert_eq!(f.sign_in_card().map(|c| c.run), Some(7));
        assert_eq!(
            f.blocks
                .iter()
                .filter(|b| matches!(b, Block::SignIn(_)))
                .count(),
            1
        );
        // A later turn's failure gets a card of its own.
        f.push_prompt("again");
        f.feed(&error.to_string());
        assert_eq!(
            f.blocks
                .iter()
                .filter(|b| matches!(b, Block::SignIn(_)))
                .count(),
            2
        );
    }

    #[test]
    fn other_api_errors_are_notices_of_their_own() {
        let mut f = Folio::new();
        let error = serde_json::json!({
            "type": "assistant",
            "error": "rate_limit",
            "message": {"id": "m1", "model": "<synthetic>", "role": "assistant",
                "content": [{"type": "text", "text": "API Error: Rate limit reached"}]},
        });
        f.feed(&error.to_string());
        assert_eq!(
            f.blocks.last(),
            Some(&Block::Notice(Notice::ApiError {
                kind: "rate_limit".into(),
                text: "API Error: Rate limit reached".into(),
            }))
        );
        assert!(!f.blocks.iter().any(|b| matches!(b, Block::Reply(_))));
        let retry =
            r#"{"type":"system","subtype":"api_error","level":"error","error":{"status":529}}"#;
        assert!(!f.feed(retry));
        // A reply a model wrote stays the reply, whatever ended it.
        let cut = serde_json::json!({
            "type": "assistant",
            "error": "max_output_tokens",
            "message": {"id": "m2", "model": "claude-opus-4-1", "role": "assistant",
                "content": [{"type": "text", "text": "Half a reply"}]},
        });
        f.feed(&cut.to_string());
        assert!(matches!(f.blocks.last(), Some(Block::Reply(t)) if t == "Half a reply"));
    }

    #[test]
    fn a_subagent_safeguard_refusal_is_a_notice_not_silence() {
        let mut f = Folio::new();
        f.push_prompt("pull the unlock steps");
        // A subagent line carries `parent_tool_use_id`, so it routes to
        // `subagent`, which used to drop every non text or tool block.
        let refused = serde_json::json!({
            "type": "assistant",
            "parent_tool_use_id": "toolu_parent",
            "error": "invalid_request",
            "message": {"id": "m1", "model": "<synthetic>", "role": "assistant",
                "content": [{"type": "text",
                    "text": "API Error: 400 refused [cyber] (request req_abc / msg_xyz)"}]},
        });
        assert!(f.feed(&refused.to_string()));
        let notice = f.blocks.iter().find_map(|b| match b {
            Block::Notice(n @ Notice::ApiError { .. }) => Some(n),
            _ => None,
        });
        assert!(matches!(
            notice,
            Some(Notice::ApiError { kind, text })
                if kind == "safeguard"
                    && text.contains("[cyber]")
                    && text.contains("req_abc")
                    && text.contains("msg_xyz")
        ));
        assert_eq!(
            api_error_title("safeguard"),
            "Refused by the cyber safeguard"
        );
        // The runner reads it off the Folio, since no other core object
        // sees a subagent refusal.
        let kept = f.safeguard_refusal().expect("refusal kept for the runner");
        assert!(kept.text.contains("[cyber]"));
        assert_eq!(kept.ids, vec!["req_abc".to_string(), "msg_xyz".to_string()]);
    }

    #[test]
    fn a_transcript_s_api_error_is_a_notice_too() {
        let jsonl = [
            serde_json::json!({"type": "user", "uuid": "a", "parentUuid": null,
                "message": {"role": "user", "content": "hi"}}),
            serde_json::json!({"type": "assistant", "uuid": "b", "parentUuid": "a",
                "isApiErrorMessage": true, "error": "billing_error",
                "message": {"id": "m", "model": "<synthetic>", "role": "assistant",
                    "content": [{"type": "text", "text": "Credit balance too low"}]}}),
        ]
        .map(|v| v.to_string())
        .join("\n");
        let f = Folio::from_transcript(&jsonl);
        assert!(matches!(
            f.blocks.last(),
            Some(Block::Notice(Notice::ApiError { kind, .. })) if kind == "billing_error"
        ));
        assert_eq!(f.last_reply(), "Credit balance too low");
    }

    #[test]
    fn a_failed_turn_names_its_error_until_the_next_prompt() {
        let mut f = Folio::new();
        f.push_prompt("hi");
        let limited = serde_json::json!({
            "type": "assistant",
            "error": "rate_limit",
            "message": {"id": "m1", "role": "assistant",
                "content": [{"type": "text", "text": "You've hit your limit"}]},
        });
        f.feed(&limited.to_string());
        f.feed(r#"{"type":"result","subtype":"success","is_error":true,"duration_ms":5}"#);
        assert_eq!(f.failed.as_deref(), Some("rate_limit"));
        assert_eq!(f.last_reply(), "You've hit your limit");
        f.push_prompt("again");
        assert_eq!(f.failed, None);
        f.feed(r#"{"type":"result","subtype":"error_during_execution","is_error":true,"duration_ms":5}"#);
        assert_eq!(f.failed.as_deref(), Some("unknown"));
        f.push_prompt("stop");
        f.feed(r#"{"type":"result","subtype":"error_during_execution","is_error":true,"terminal_reason":"aborted_streaming","duration_ms":5}"#);
        assert_eq!(f.failed, None);
        f.push_prompt("fine");
        f.feed(r#"{"type":"result","subtype":"success","is_error":false,"duration_ms":5}"#);
        assert_eq!(f.failed, None);
    }
}
