//! What answers a session: Anthropic, or a model server on this PC or the
//! local network. The backend is a property of each session, saved with
//! it, so a conversation started on a local model for privacy never comes
//! back on Anthropic by itself.
//!
//! Everything here is pure. Looking for servers, reading the file and
//! starting the process are done elsewhere with what this module says.

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::local_llm::{self, Model};

/// Who a session's turns are sent to.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Backend {
    #[default]
    Claude,
    /// A server that speaks Anthropic's API, at the base address
    /// [`local_llm::normalize`] gives.
    Local { server: String },
}

impl Backend {
    pub fn is_claude(&self) -> bool {
        matches!(self, Backend::Claude)
    }

    pub fn is_local(&self) -> bool {
        !self.is_claude()
    }

    /// The server a local session talks to.
    pub fn server(&self) -> Option<&str> {
        match self {
            Backend::Claude => None,
            Backend::Local { server } => Some(server),
        }
    }
}

/// The program behind a server, which decides where it lists its models
/// and what it is called in the menu.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Ollama,
    LmStudio,
    LlamaCpp,
    #[default]
    Other,
}

impl Kind {
    /// The kind an address most likely is, from its port alone. A guess
    /// for an address typed by hand, until the server has answered.
    pub fn guess(url: &str) -> Kind {
        let authority = local_llm::host_of(url).split('/').next().unwrap_or("");
        match authority.rsplit_once(':').map(|(_, port)| port) {
            Some("11434") => Kind::Ollama,
            Some("1234") => Kind::LmStudio,
            Some("8080" | "9931") => Kind::LlamaCpp,
            _ => Kind::Other,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Kind::Ollama => "Ollama",
            Kind::LmStudio => "LM Studio",
            Kind::LlamaCpp => "llama.cpp",
            Kind::Other => "Local server",
        }
    }
}

/// A server Horadric knows of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Server {
    /// Normalised by [`local_llm::normalize`].
    pub url: String,
    #[serde(default)]
    pub kind: Kind,
    /// The human typed its address, so it stays listed while it does not
    /// answer. One only found by looking is dropped when it is gone.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub added_by_hand: bool,
}

/// A model on a server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub server: String,
    pub model: String,
}

impl Choice {
    pub fn backend(&self) -> Backend {
        Backend::Local {
            server: self.server.clone(),
        }
    }
}

/// What [`local_llm::FILE`] keeps: the servers, and what the human chose
/// to run on them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Servers {
    #[serde(default)]
    pub servers: Vec<Server>,
    /// What a new session starts on when the human picked a local model
    /// for new sessions. None is Claude.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Choice>,
    /// The model small helper jobs (titles, summaries) use. None is
    /// whatever a server has loaded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helper: Option<Choice>,
    /// Whether quest runs, Warriv and errands may start on a local model
    /// too. They run unwatched, so it is off until the human says so.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub automation: bool,
    /// Whether the small helper jobs (titles, dictation tidy, the quest
    /// judge, the `heavy` reading) may ask a local model. Off until the
    /// human says so: a PC that happens to run a model server did not ask
    /// for its models to be loaded.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub helpers: bool,
    /// `helpers` was set by hand. Written for a Horadric up to 0.51 that
    /// reads this file: there the first choice of a local model turned
    /// the helpers on unless this said it was decided.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub helpers_decided: bool,
    /// The copies Horadric made on Ollama servers, under the names they
    /// run on. Only these are ever deleted: a model of the human's own
    /// may end in the same mark.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub copies: Vec<Copied>,
    /// Whether a local session loads the human's other MCP servers, their
    /// own and their plugins', beside Horadric's. Off unless they say so:
    /// those servers' tools can fill most of a local model's window
    /// before the first word. Nothing in the interface sets it, it is
    /// read for whoever wrote it into the file.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub connectors: bool,
}

/// A copy of a model Horadric made on a server, see
/// [`local_llm::run_name`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Copied {
    pub server: String,
    pub model: String,
}

impl Servers {
    /// The backend a new session the human starts gets.
    pub fn default_backend(&self) -> Backend {
        self.default
            .as_ref()
            .map_or(Backend::Claude, Choice::backend)
    }

    /// The saved server at `url`.
    pub fn server(&self, url: &str) -> Option<&Server> {
        self.servers.iter().find(|s| s.url == url)
    }

    /// The copies Horadric made on `server`, by the names they run on.
    pub fn copies_on(&self, server: &str) -> Vec<String> {
        let made = self.copies.iter().filter(|c| c.server == server);
        made.map(|c| c.model.clone()).collect()
    }

    /// Notes copies made on `server` and forgets the ones that are gone.
    pub fn note_copies(&mut self, server: &str, made: &[String], gone: &[String]) {
        self.copies
            .retain(|c| c.server != server || !gone.contains(&c.model));
        for model in made {
            if !self
                .copies
                .iter()
                .any(|c| c.server == server && c.model == *model)
            {
                self.copies.push(Copied {
                    server: server.to_string(),
                    model: model.clone(),
                });
            }
        }
    }

    /// Whether Horadric decides by itself when a local model does the
    /// work around the human's sessions: the quests and the small jobs.
    pub fn auto(&self) -> bool {
        self.automation && self.helpers
    }

    /// Hands Horadric that decision, or keeps it all on Claude.
    pub fn set_auto(&mut self, on: bool) {
        self.automation = on;
        self.helpers = on;
        self.helpers_decided = true;
    }
}

/// Reads what [`to_text`] wrote. A file that does not read is an error
/// and never an empty list: an empty list means Claude, and someone who
/// chose a local model for privacy must be told before anything of theirs
/// goes to Anthropic. A file that is not there is the caller's to tell
/// apart, and is the only case that means nothing was ever chosen.
pub fn parse(text: &str) -> Result<Servers, String> {
    let value: Value = serde_json::from_str(text)
        .map_err(|e| format!("{} does not read: {e}", local_llm::FILE))?;
    // Serde would take a list for the struct, field by field.
    if !value.is_object() {
        return Err(format!(
            "{} does not read: it holds no settings.",
            local_llm::FILE
        ));
    }
    let servers: Servers = serde_json::from_value(value)
        .map_err(|e| format!("{} does not read: {e}", local_llm::FILE))?;
    for (what, choice) in [("default", &servers.default), ("helper", &servers.helper)] {
        if choice
            .as_ref()
            .is_some_and(|c| c.server.trim().is_empty() || c.model.trim().is_empty())
        {
            return Err(format!(
                "{} does not read: its {what} names no server or no model.",
                local_llm::FILE
            ));
        }
    }
    Ok(servers)
}

pub fn to_text(servers: &Servers) -> String {
    serde_json::to_string_pretty(servers).unwrap_or_default()
}

/// What a look at one server came back with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub server: Server,
    /// Every model it lists, embedding ones too.
    pub models: Vec<Model>,
    /// The context each loaded model runs with, as
    /// [`local_llm::parse_contexts`] read it. A model not loaded is not
    /// here.
    pub contexts: Vec<(String, u64)>,
    /// When it answered, in seconds since 1970, so a stale look can be
    /// told from a fresh one.
    pub answered_at: u64,
}

impl Found {
    /// The context the server has `model` loaded with, when it said.
    pub fn context_of(&self, model: &str) -> Option<u32> {
        self.contexts
            .iter()
            .find(|(name, _)| name == model)
            .map(|(_, n)| u32::try_from(*n).unwrap_or(u32::MAX))
    }

    /// The models a session can run on: an embedding model cannot chat.
    pub fn chat_models(&self) -> Vec<Model> {
        chat_only(&self.models)
    }

    /// The backend of a session started on this server.
    pub fn backend(&self) -> Backend {
        Backend::Local {
            server: self.server.url.clone(),
        }
    }
}

/// A copy Horadric made of a model stands for that model and is never a
/// row of its own.
fn chat_only(models: &[Model]) -> Vec<Model> {
    models
        .iter()
        .filter(|m| !m.embedding && !local_llm::is_derived(&m.name))
        .cloned()
        .collect()
}

/// Every environment variable a local launch sets. A Claude session and
/// every helper strip exactly these, so nothing of a local session leaks
/// into them, from Horadric's own environment or anywhere else.
pub const LOCAL_ENV: &[&str] = &[
    "ANTHROPIC_BASE_URL",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_MODEL",
    "ANTHROPIC_DEFAULT_OPUS_MODEL",
    "ANTHROPIC_DEFAULT_SONNET_MODEL",
    "ANTHROPIC_DEFAULT_HAIKU_MODEL",
    "ANTHROPIC_DEFAULT_FABLE_MODEL",
    "CLAUDE_CODE_SUBAGENT_MODEL",
    "CLAUDE_CODE_MAX_CONTEXT_TOKENS",
    "CLAUDE_CODE_AUTO_COMPACT_WINDOW",
    "CLAUDE_CODE_MAX_OUTPUT_TOKENS",
    "CLAUDE_CODE_MAX_RETRIES",
    "CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS",
    "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC",
    "CLAUDE_CODE_ATTRIBUTION_HEADER",
];

/// The flags that name a model. On a local launch each would carry one of
/// Claude's names to a server that does not know it.
const MODEL_FLAGS: [&str; 2] = ["--model", "--fallback-model"];

/// Makes Claude Code load the MCP servers of `--mcp-config` alone, which
/// is Horadric's: none of the human's own, and none a plugin brings.
/// Plugins, skills and hooks load as ever (tried on 2.1.358).
pub const STRICT_MCP: &str = "--strict-mcp-config";

/// A session whose own arguments carry one of these chose its MCP
/// servers itself, and keeps them.
const MCP_FLAGS: [&str; 2] = ["--mcp-config", STRICT_MCP];

/// Claude Code's own web search is run by Anthropic's servers, so on a
/// model server it only ever answers that it is unavailable. Horadric's
/// `web_search` is there in its place.
pub const NO_WEB_SEARCH: &str = "WebSearch";

/// The two spellings of the flag that takes tools away.
const DISALLOW_FLAGS: [&str; 2] = ["--disallowedTools", "--disallowed-tools"];

/// How to start `claude` for a session.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Launch {
    pub env_set: Vec<(String, String)>,
    /// Taken out of the environment the process would inherit.
    pub env_remove: Vec<&'static str>,
    pub args: Vec<String>,
    /// Flags for this start alone, never saved with the session: what
    /// they say is decided anew at every start.
    pub flags: Vec<String>,
    /// Settings to hand over with `--settings`, empty when there are none.
    pub settings: Map<String, Value>,
}

impl Launch {
    /// The launch with the human's other MCP servers loaded too, as
    /// [`Servers::connectors`] asks for.
    pub fn with_connectors(mut self) -> Launch {
        self.flags.retain(|f| f != STRICT_MCP);
        self
    }
}

/// How a session on `backend` starts. `own_args` are what the session
/// would be started with anyway, `picker` the models its server lists.
///
/// A Claude launch sets nothing and removes all of [`LOCAL_ENV`]: a
/// Horadric started from inside a local session inherits that session's
/// environment, and would pass it on.
///
/// A local launch always sets `ANTHROPIC_AUTH_TOKEN`, to a placeholder
/// when the server asks for none. That variable is what stops Claude Code
/// sending the claude.ai login to the server. `token` goes into the
/// environment only, never into the arguments or settings, which show in
/// process lists and files. Every model flag in `own_args` gives way to
/// the one local model, in either form it was written.
///
/// With no `model` named, the first chat model of `picker` is run. With
/// none there either, no model is named at all and the launch still
/// carries no name of Claude's.
///
/// A local launch is lean: [`STRICT_MCP`] is among its `flags` unless the
/// session's own arguments choose its MCP servers, see
/// [`Launch::with_connectors`]. And it is without [`NO_WEB_SEARCH`], by a
/// flag of its own or in the session's own list of tools taken away.
pub fn launch(
    backend: &Backend,
    model: Option<&str>,
    context: Option<u32>,
    token: Option<&str>,
    picker: &[Model],
    own_args: &[String],
) -> Launch {
    launch_as(
        backend,
        Kind::Other,
        model,
        context,
        token,
        picker,
        own_args,
    )
}

/// [`launch`] on a server of `kind`, which decides the name a model runs
/// under: [`local_llm::run_name`] of the one the human picked. `model`
/// may be either name, and `picker` holds the names the human sees. The
/// rows of the picker run under the same kind of name, since a session
/// has one context for every model it can switch to.
pub fn launch_as(
    backend: &Backend,
    kind: Kind,
    model: Option<&str>,
    context: Option<u32>,
    token: Option<&str>,
    picker: &[Model],
    own_args: &[String],
) -> Launch {
    let Backend::Local { server } = backend else {
        return Launch {
            env_remove: LOCAL_ENV.to_vec(),
            args: own_args.to_vec(),
            ..Launch::default()
        };
    };
    let rows = chat_only(picker);
    let model = model
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .or(rows.first().map(|m| m.name.as_str()))
        .map(|m| local_llm::run_name(kind, &local_llm::shown_name(m)));
    let model = model.as_deref();
    let mut args = without_models(own_args);
    let mut env_set = local_llm::env(server, model.unwrap_or(""), context.map(u64::from), token);
    match model {
        Some(m) => args.insert(0, format!("--model={m}")),
        // The address and the token stand without a model: they are what
        // keeps the session and its login off Anthropic.
        None => env_set.retain(|(k, _)| !local_llm::MODEL_ENV.contains(&k.as_str())),
    }
    let env_remove = LOCAL_ENV
        .iter()
        .copied()
        .filter(|name| !env_set.iter().any(|(k, _)| k == name))
        .collect();
    let mut flags = Vec::new();
    if !MCP_FLAGS.iter().any(|f| brings(&args, f)) {
        flags.push(STRICT_MCP.to_string());
    }
    if !disallow(&mut args, NO_WEB_SEARCH) {
        flags.push(format!("{}={NO_WEB_SEARCH}", DISALLOW_FLAGS[0]));
    }
    let mut settings = Map::new();
    settings.insert("skipWebFetchPreflight".into(), Value::Bool(true));
    if let Some(picker) = model_picker(kind, &rows, model) {
        settings.insert("modelPicker".into(), picker);
    }
    Launch {
        env_set,
        env_remove,
        args,
        flags,
        settings,
    }
}

/// Whether `args` carry `flag`, in the `--flag value` or `--flag=value`
/// form.
fn brings(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| {
        a == flag
            || a.strip_prefix(flag)
                .is_some_and(|rest| rest.starts_with('='))
    })
}

/// Adds `tool` to the tools `args` take away, where they take any away:
/// Claude Code reads the flag's values as one list, split at commas and
/// spaces, in either form (tried on 2.1.358). False when `args` have no
/// such flag, and the caller passes one of its own.
fn disallow(args: &mut Vec<String>, tool: &str) -> bool {
    let named = |list: &str| list.split([',', ' ']).any(|t| t == tool);
    for i in 0..args.len() {
        if DISALLOW_FLAGS.contains(&args[i].as_str()) {
            let values = args[i + 1..].iter().take_while(|v| !v.starts_with('-'));
            if !values.into_iter().any(|v| named(v)) {
                args.insert(i + 1, tool.to_string());
            }
            return true;
        }
        let list = DISALLOW_FLAGS
            .iter()
            .find_map(|f| args[i].strip_prefix(f)?.strip_prefix('='));
        if let Some(list) = list {
            if !named(list) {
                let sep = if list.is_empty() { "" } else { "," };
                args[i] = format!("{}{sep}{tool}", args[i]);
            }
            return true;
        }
    }
    false
}

/// `args` without any flag that names a model, in the `--flag value` and
/// the `--flag=value` form.
fn without_models(args: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len());
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if MODEL_FLAGS.contains(&a.as_str()) {
            it.next();
        } else if !MODEL_FLAGS
            .iter()
            .any(|f| a.strip_prefix(f).is_some_and(|rest| rest.starts_with('=')))
        {
            out.push(a.clone());
        }
    }
    out
}

/// The `modelPicker` setting that makes `/model` list the server's models
/// in place of Claude's. Its shape is Claude Code's, from the settings
/// reference, and lives here alone so a change there is one edit.
///
/// Claude Code falls back to its built in list when no row survives, so
/// with no model listed the one in use is the only row.
fn model_picker(kind: Kind, rows: &[Model], model: Option<&str>) -> Option<Value> {
    let mut options: Vec<Value> = rows.iter().map(|m| picker_row(kind, m)).collect();
    if options.is_empty() {
        let model = model?;
        options.push(json!({ "model": model, "label": local_llm::shown_name(model) }));
    }
    Some(json!({ "options": options, "replaceBuiltInOptions": true }))
}

/// A row runs under one name and is shown under the one the human knows.
fn picker_row(kind: Kind, m: &Model) -> Value {
    let run = local_llm::run_name(kind, &m.name);
    match m.detail.as_str() {
        "" => json!({ "model": run, "label": m.name }),
        detail => json!({ "model": run, "label": m.name, "description": detail }),
    }
}

/// What a session is called on a tile and in a quest's `Outcome:` line:
/// Claude's model name, or `local:<model>` so a local run is never
/// counted as one of Claude's.
pub fn label(backend: &Backend, model: Option<&str>) -> String {
    let model = model.map(str::trim).filter(|m| !m.is_empty());
    match (backend, model) {
        (Backend::Claude, Some(m)) => m.to_string(),
        (Backend::Claude, None) => crate::escalate::DEFAULT.to_string(),
        (Backend::Local { .. }, Some(m)) => local_llm::launch_name(m),
        (Backend::Local { .. }, None) => crate::tasks::LOCAL.to_string(),
    }
}

/// What moving a conversation to another backend takes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Switch {
    /// The process has to start again: the backend is in its environment.
    pub restart: bool,
    /// The conversation would not fit the target comfortably as it is.
    pub compact_first: bool,
    /// A conversation that stayed on this network is sent to Anthropic.
    /// The human is told before it happens.
    pub leaves_machine: bool,
}

/// The part of a target window a conversation may fill and still move
/// over as it is, in percent. Above it there is too little room left for
/// the next turn's answer.
pub const FITS_PERCENT: u64 = 80;

/// What it takes to carry a conversation of `used_tokens` from `from` to
/// `to`, whose model has a window of `target_window` tokens. An unknown
/// size or window asks for no compaction: there is nothing to judge by.
pub fn switch_plan(
    from: &Backend,
    to: &Backend,
    used_tokens: Option<u64>,
    target_window: Option<u32>,
) -> Switch {
    let compact_first = match (used_tokens, target_window) {
        (Some(used), Some(window)) => used.saturating_mul(100) > u64::from(window) * FITS_PERCENT,
        _ => false,
    };
    Switch {
        restart: from != to,
        compact_first,
        leaves_machine: from.is_local() && to.is_claude(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const URL: &str = "http://localhost:11434";
    const DIALLED: &str = "http://127.0.0.1:11434";
    const CLAUDE_NAMES: [&str; 5] = [
        "opus",
        "sonnet",
        "haiku",
        "claude-opus-5-5",
        "claude-sonnet-5-5[1m]",
    ];

    fn local() -> Backend {
        Backend::Local { server: URL.into() }
    }

    fn model(name: &str, detail: &str, embedding: bool) -> Model {
        Model {
            name: name.into(),
            detail: detail.into(),
            embedding,
        }
    }

    fn listed() -> Vec<Model> {
        vec![
            model("qwen3:14b", "14.8B", false),
            model("nomic-embed-text:latest", "", true),
            model("qwen/qwen3-coder-30b", "", false),
        ]
    }

    fn args(s: &[&str]) -> Vec<String> {
        s.iter().map(|a| a.to_string()).collect()
    }

    fn get<'a>(l: &'a Launch, k: &str) -> Option<&'a str> {
        l.env_set
            .iter()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.as_str())
    }

    #[test]
    fn a_local_launch_always_carries_a_token_and_an_empty_key() {
        for token in [None, Some(""), Some("  "), Some("s3cret")] {
            for model in [None, Some("qwen3:14b")] {
                for picker in [Vec::new(), listed()] {
                    let l = launch(&local(), model, None, token, &picker, &[]);
                    let sent = get(&l, "ANTHROPIC_AUTH_TOKEN").unwrap();
                    assert!(!sent.is_empty());
                    assert_eq!(sent == "s3cret", token == Some("s3cret"));
                    assert_eq!(get(&l, "ANTHROPIC_API_KEY"), Some(""));
                    assert_eq!(get(&l, "ANTHROPIC_BASE_URL"), Some(DIALLED));
                }
            }
        }
        let none = launch(&local(), None, None, None, &[], &[]);
        assert_eq!(
            get(&none, "ANTHROPIC_AUTH_TOKEN"),
            Some(local_llm::NO_TOKEN)
        );
    }

    #[test]
    fn a_local_launch_points_every_alias_at_the_one_model() {
        let l = launch(&local(), Some("qwen3:14b"), Some(131_072), None, &[], &[]);
        for k in [
            "ANTHROPIC_MODEL",
            "ANTHROPIC_DEFAULT_OPUS_MODEL",
            "ANTHROPIC_DEFAULT_SONNET_MODEL",
            "ANTHROPIC_DEFAULT_HAIKU_MODEL",
            "ANTHROPIC_DEFAULT_FABLE_MODEL",
            "CLAUDE_CODE_SUBAGENT_MODEL",
        ] {
            assert_eq!(get(&l, k), Some("qwen3:14b"), "{k}");
        }
        assert_eq!(get(&l, "CLAUDE_CODE_MAX_CONTEXT_TOKENS"), Some("131072"));
        assert_eq!(get(&l, "CLAUDE_CODE_AUTO_COMPACT_WINDOW"), Some("131072"));
        assert_eq!(get(&l, "CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS"), Some("1"));
        assert_eq!(
            get(&l, "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC"),
            Some("1")
        );
        assert_eq!(get(&l, "CLAUDE_CODE_ATTRIBUTION_HEADER"), Some("0"));
        assert_eq!(get(&l, "CLAUDE_CODE_MAX_OUTPUT_TOKENS"), Some("16384"));
        assert_eq!(get(&l, "CLAUDE_CODE_MAX_RETRIES"), Some("3"));
        assert!(l.env_remove.is_empty());
    }

    #[test]
    fn a_small_or_unknown_context_removes_what_it_does_not_set() {
        let small = launch(&local(), Some("m"), Some(32_768), None, &[], &[]);
        assert_eq!(get(&small, "CLAUDE_CODE_MAX_CONTEXT_TOKENS"), Some("32768"));
        assert_eq!(get(&small, "CLAUDE_CODE_MAX_OUTPUT_TOKENS"), Some("8192"));
        assert_eq!(small.env_remove, ["CLAUDE_CODE_AUTO_COMPACT_WINDOW"]);
        let unknown = launch(&local(), Some("m"), None, None, &[], &[]);
        assert_eq!(
            unknown.env_remove,
            [
                "CLAUDE_CODE_MAX_CONTEXT_TOKENS",
                "CLAUDE_CODE_AUTO_COMPACT_WINDOW",
                "CLAUDE_CODE_MAX_OUTPUT_TOKENS"
            ]
        );
    }

    #[test]
    fn a_claude_launch_sets_nothing_and_removes_all_of_the_local_env() {
        let own = args(&["--model", "opus", "--effort=high"]);
        let l = launch(
            &Backend::Claude,
            Some("opus"),
            Some(200_000),
            Some("s3cret"),
            &listed(),
            &own,
        );
        assert!(l.env_set.is_empty());
        assert_eq!(l.env_remove, LOCAL_ENV);
        assert_eq!(l.args, own);
        assert!(l.settings.is_empty());
    }

    #[test]
    fn every_name_a_local_launch_sets_is_in_the_local_env() {
        let l = launch(
            &local(),
            Some("qwen3:14b"),
            Some(200_000),
            Some("t"),
            &listed(),
            &[],
        );
        for (k, _) in &l.env_set {
            assert!(LOCAL_ENV.contains(&k.as_str()), "{k}");
        }
        // And the other way, so the list holds nothing a launch never sets.
        assert_eq!(l.env_set.len(), LOCAL_ENV.len());
        for (i, name) in LOCAL_ENV.iter().enumerate() {
            assert!(!LOCAL_ENV[..i].contains(name), "{name} twice");
        }
    }

    #[test]
    fn no_claude_model_name_survives_into_a_local_launch() {
        for name in CLAUDE_NAMES {
            let eq = format!("--model={name}");
            let fallback = format!("--fallback-model={name}");
            for own in [
                args(&["--model", name, "--effort", "high"]),
                args(&["--effort", "high", &eq]),
                args(&["--model", name, &eq, "--model", name]),
                args(&["--fallback-model", name, "--verbose"]),
                args(&[&fallback, "--model", name]),
                args(&["--model"]),
            ] {
                for model in [Some("qwen3:14b"), None] {
                    let l = launch(&local(), model, None, None, &[], &own);
                    assert!(
                        !l.args.iter().any(|a| a.contains(name)),
                        "{own:?} gave {:?}",
                        l.args
                    );
                    let named: Vec<&String> =
                        l.args.iter().filter(|a| a.contains("model")).collect();
                    match model {
                        Some(m) => assert_eq!(named, [&format!("--model={m}")]),
                        None => assert!(named.is_empty(), "{named:?}"),
                    }
                }
            }
        }
        let kept = launch(
            &local(),
            Some("m"),
            None,
            None,
            &[],
            &args(&["--effort", "high", "--model", "opus", "--verbose"]),
        );
        assert_eq!(kept.args, ["--model=m", "--effort", "high", "--verbose"]);
    }

    #[test]
    fn the_token_is_in_the_environment_and_nowhere_else() {
        let token = "s3cret-t0ken";
        let l = launch(
            &local(),
            Some("qwen3:14b"),
            Some(131_072),
            Some(token),
            &listed(),
            &args(&["--effort", "high"]),
        );
        assert_eq!(get(&l, "ANTHROPIC_AUTH_TOKEN"), Some(token));
        assert!(!Value::Object(l.settings.clone())
            .to_string()
            .contains(token));
        assert!(!l.args.iter().any(|a| a.contains(token)));
        let holding: Vec<&str> = l
            .env_set
            .iter()
            .filter(|(_, v)| v.contains(token))
            .map(|(k, _)| k.as_str())
            .collect();
        assert_eq!(holding, ["ANTHROPIC_AUTH_TOKEN"]);
    }

    #[test]
    fn the_picker_lists_the_chat_models_given_and_only_those() {
        let l = launch(&local(), Some("qwen3:14b"), None, None, &listed(), &[]);
        assert_eq!(l.settings["skipWebFetchPreflight"], Value::Bool(true));
        assert_eq!(
            l.settings["modelPicker"],
            json!({
                "options": [
                    { "model": "qwen3:14b", "label": "qwen3:14b", "description": "14.8B" },
                    { "model": "qwen/qwen3-coder-30b", "label": "qwen/qwen3-coder-30b" },
                ],
                "replaceBuiltInOptions": true,
            })
        );
    }

    #[test]
    fn on_ollama_a_session_and_its_picker_run_on_the_copies() {
        let run = "qwen3:14b-hd64k";
        // The model comes as the human picked it, or as the app pinned it
        // into the session's arguments the first time it started.
        for named in ["qwen3:14b", run] {
            let l = launch_as(
                &local(),
                Kind::Ollama,
                Some(named),
                Some(65_536),
                None,
                &listed(),
                &args(&["--model", named]),
            );
            assert_eq!(l.args, [format!("--model={run}")]);
            for k in local_llm::MODEL_ENV {
                assert_eq!(get(&l, k), Some(run), "{k}");
            }
            assert_eq!(
                l.settings["modelPicker"]["options"],
                json!([
                    { "model": run, "label": "qwen3:14b", "description": "14.8B" },
                    { "model": "qwen/qwen3-coder-30b:latest-hd64k", "label": "qwen/qwen3-coder-30b" },
                ])
            );
        }
        let first = launch_as(&local(), Kind::Ollama, None, None, None, &listed(), &[]);
        assert_eq!(first.args, [format!("--model={run}")]);
        let alone = launch_as(&local(), Kind::Ollama, Some("m:1"), None, None, &[], &[]);
        assert_eq!(
            alone.settings["modelPicker"]["options"],
            json!([{ "model": "m:1-hd64k", "label": "m:1" }])
        );
    }

    #[test]
    fn a_local_launch_is_lean_unless_the_session_or_the_human_says_otherwise() {
        let lean = launch(
            &local(),
            Some("m"),
            None,
            None,
            &[],
            &args(&["--effort", "high"]),
        );
        assert_eq!(
            lean.flags,
            ["--strict-mcp-config", "--disallowedTools=WebSearch"]
        );
        // Never among what is saved with the session, or turning the
        // connectors on would not reach a session that started lean.
        assert_eq!(lean.args, ["--model=m", "--effort", "high"]);
        assert_eq!(
            lean.with_connectors().flags,
            ["--disallowedTools=WebSearch"]
        );
        for own in [
            args(&["--mcp-config", "own.json"]),
            args(&["--mcp-config=own.json"]),
            args(&["--strict-mcp-config"]),
        ] {
            let l = launch(&local(), Some("m"), None, None, &[], &own);
            assert_eq!(l.flags, ["--disallowedTools=WebSearch"], "{own:?}");
            assert_eq!(l.args[1..], own[..]);
        }
        let claude = launch(&Backend::Claude, None, None, None, &[], &[]);
        assert!(claude.flags.is_empty());
    }

    #[test]
    fn web_search_joins_the_tools_a_session_already_takes_away() {
        for (own, want) in [
            (
                args(&["--disallowedTools=Bash,Edit", "--verbose"]),
                args(&["--disallowedTools=Bash,Edit,WebSearch", "--verbose"]),
            ),
            (
                args(&["--disallowed-tools", "Bash", "Edit", "--verbose"]),
                args(&[
                    "--disallowed-tools",
                    "WebSearch",
                    "Bash",
                    "Edit",
                    "--verbose",
                ]),
            ),
            (
                args(&["--disallowedTools="]),
                args(&["--disallowedTools=WebSearch"]),
            ),
            (
                args(&["--disallowedTools"]),
                args(&["--disallowedTools", "WebSearch"]),
            ),
            // Said already, in either form: nothing is said twice.
            (
                args(&["--disallowedTools=Bash,WebSearch"]),
                args(&["--disallowedTools=Bash,WebSearch"]),
            ),
            (
                args(&["--disallowedTools", "Bash WebSearch"]),
                args(&["--disallowedTools", "Bash WebSearch"]),
            ),
        ] {
            let l = launch(&local(), Some("m"), None, None, &[], &own);
            assert_eq!(l.args[1..], want[..], "{own:?}");
            assert_eq!(l.flags, ["--strict-mcp-config"], "{own:?}");
        }
    }

    #[test]
    fn the_connectors_choice_is_saved_only_when_it_is_on() {
        let mut s = Servers::default();
        assert!(!to_text(&s).contains("connectors"));
        s.connectors = true;
        let back = parse(&to_text(&s)).unwrap();
        assert!(back.connectors);
        assert!(!parse("{}").unwrap().connectors);
    }

    #[test]
    fn a_copy_is_never_a_model_of_its_own() {
        let mut models = listed();
        models.push(model("qwen3:14b-hd64k", "14.8B", false));
        let f = Found {
            server: Server {
                url: URL.into(),
                kind: Kind::Ollama,
                added_by_hand: false,
            },
            models,
            contexts: Vec::new(),
            answered_at: 1,
        };
        let names: Vec<String> = f.chat_models().into_iter().map(|m| m.name).collect();
        assert_eq!(names, ["qwen3:14b", "qwen/qwen3-coder-30b"]);
    }

    #[test]
    fn an_empty_picker_offers_the_model_in_use_and_never_claudes() {
        let l = launch(&local(), Some("qwen3:14b"), None, None, &[], &[]);
        assert_eq!(
            l.settings["modelPicker"],
            json!({
                "options": [{ "model": "qwen3:14b", "label": "qwen3:14b" }],
                "replaceBuiltInOptions": true,
            })
        );
        let bare = launch(&local(), None, None, None, &[], &[]);
        assert!(!bare.settings.contains_key("modelPicker"));
    }

    #[test]
    fn no_model_named_runs_the_first_chat_model_listed() {
        let picker = vec![
            model("nomic-embed-text:latest", "", true),
            model("qwen3:14b", "", false),
        ];
        let l = launch(&local(), None, None, None, &picker, &[]);
        assert_eq!(l.args, ["--model=qwen3:14b"]);
        assert_eq!(get(&l, "ANTHROPIC_MODEL"), Some("qwen3:14b"));
        let none = launch(
            &local(),
            Some(" "),
            None,
            None,
            &[],
            &args(&["--model=opus"]),
        );
        assert!(none.args.is_empty());
        assert_eq!(get(&none, "ANTHROPIC_MODEL"), None);
        assert_eq!(get(&none, "CLAUDE_CODE_SUBAGENT_MODEL"), None);
        assert!(none.env_remove.contains(&"ANTHROPIC_MODEL"));
    }

    #[test]
    fn a_broken_servers_file_is_an_error_and_never_claude() {
        for bad in [
            "",
            "not json",
            "[]",
            "null",
            "\"claude\"",
            r#"{"servers":"#,
            r#"{"servers":{}}"#,
            r#"{"servers":[{"kind":"ollama"}]}"#,
            r#"{"default":{"server":"http://localhost:11434"}}"#,
            r#"{"default":{"server":"","model":"m"}}"#,
            r#"{"helper":{"server":"http://localhost:11434","model":" "}}"#,
            r#"{"automation":"yes"}"#,
        ] {
            let why = parse(bad).expect_err(bad);
            assert!(why.contains(local_llm::FILE), "{why}");
        }
    }

    #[test]
    fn auto_is_both_switches_and_no_choice_of_a_model_touches_them() {
        let mut s = Servers::default();
        assert!(!s.auto());
        s.default = Some(Choice {
            server: URL.into(),
            model: "m".into(),
        });
        assert!(!s.automation && !s.helpers, "a default is no Auto");
        s.set_auto(true);
        assert!(s.automation && s.helpers && s.auto());
        // As an older Horadric and the other readers of the file see it.
        let back = parse(&to_text(&s)).unwrap();
        assert!(back.automation && back.helpers && back.helpers_decided);
        s.set_auto(false);
        assert!(!s.automation && !s.helpers);
        let one = parse(r#"{"helpers":true}"#).unwrap();
        assert!(one.helpers && !one.auto());
    }

    #[test]
    fn the_copies_made_are_noted_once_and_forgotten_when_gone() {
        let mut s = Servers::default();
        let names = |all: &[&str]| all.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        s.note_copies(URL, &names(&["a:1-hd64k", "b:1-hd64k"]), &[]);
        s.note_copies(URL, &names(&["a:1-hd64k"]), &[]);
        s.note_copies("http://gpu-box:11434", &names(&["a:1-hd64k"]), &[]);
        assert_eq!(s.copies_on(URL), ["a:1-hd64k", "b:1-hd64k"]);
        s.note_copies(URL, &[], &names(&["a:1-hd64k"]));
        assert_eq!(s.copies_on(URL), ["b:1-hd64k"]);
        assert_eq!(s.copies_on("http://gpu-box:11434"), ["a:1-hd64k"]);
    }

    #[test]
    fn the_servers_file_round_trips() {
        let choice = |model: &str| Choice {
            server: URL.into(),
            model: model.into(),
        };
        let s = Servers {
            servers: vec![
                Server {
                    url: URL.into(),
                    kind: Kind::Ollama,
                    added_by_hand: false,
                },
                Server {
                    url: "http://gpu-box:8000".into(),
                    kind: Kind::Other,
                    added_by_hand: true,
                },
            ],
            default: Some(choice("qwen3:14b")),
            helper: Some(choice("qwen3:4b")),
            automation: true,
            helpers: true,
            helpers_decided: true,
            copies: vec![Copied {
                server: URL.into(),
                model: "qwen3:14b-hd64k".into(),
            }],
            connectors: true,
        };
        assert_eq!(parse(&to_text(&s)), Ok(s.clone()));
        assert_eq!(s.default_backend(), local());
        assert_eq!(s.server(URL).map(|s| s.kind), Some(Kind::Ollama));
        assert_eq!(s.server("http://elsewhere"), None);
        // Nothing chosen is Claude, and is said by an empty file that reads.
        assert_eq!(parse("{}"), Ok(Servers::default()));
        assert_eq!(Servers::default().default_backend(), Backend::Claude);
        assert_eq!(to_text(&Servers::default()), "{\n  \"servers\": []\n}");
    }

    #[test]
    fn a_backend_is_written_as_one_word_or_its_server() {
        assert_eq!(
            serde_json::to_string(&Backend::Claude).unwrap(),
            "\"claude\""
        );
        let written = serde_json::to_string(&local()).unwrap();
        assert_eq!(written, r#"{"local":{"server":"http://localhost:11434"}}"#);
        assert_eq!(serde_json::from_str::<Backend>(&written).unwrap(), local());
        assert_eq!(Backend::default(), Backend::Claude);
        assert_eq!(local().server(), Some(URL));
        assert_eq!(Backend::Claude.server(), None);
    }

    #[test]
    fn a_port_guesses_the_kind_of_server() {
        assert_eq!(Kind::guess(local_llm::OLLAMA), Kind::Ollama);
        assert_eq!(Kind::guess(local_llm::LM_STUDIO), Kind::LmStudio);
        for url in local_llm::LLAMA_CPP {
            assert_eq!(Kind::guess(url), Kind::LlamaCpp);
        }
        assert_eq!(
            Kind::guess("http://192.168.1.104:11434/proxy"),
            Kind::Ollama
        );
        assert_eq!(Kind::guess("https://gw.lan/llm"), Kind::Other);
        assert_eq!(Kind::guess("http://[fe80::1]"), Kind::Other);
    }

    #[test]
    fn a_found_model_has_the_context_it_is_loaded_with() {
        let f = Found {
            server: Server {
                url: URL.into(),
                kind: Kind::Ollama,
                added_by_hand: false,
            },
            models: listed(),
            contexts: vec![("qwen3:14b".into(), 16_384), ("huge".into(), u64::MAX)],
            answered_at: 1_800_000_000,
        };
        assert_eq!(f.context_of("qwen3:14b"), Some(16_384));
        assert_eq!(f.context_of("qwen/qwen3-coder-30b"), None);
        assert_eq!(f.context_of("huge"), Some(u32::MAX));
        assert_eq!(f.chat_models().len(), 2);
        assert_eq!(f.backend(), local());
    }

    #[test]
    fn a_label_tells_a_local_run_from_claudes() {
        assert_eq!(label(&Backend::Claude, Some("opus")), "opus");
        assert_eq!(label(&Backend::Claude, None), "default");
        assert_eq!(label(&local(), Some("qwen3:14b")), "local:qwen3:14b");
        assert_eq!(label(&local(), Some("my model, v2")), "local:my_model__v2");
        assert_eq!(label(&local(), None), "local");
        let run = crate::escalate::Run::read(&format!(
            "Outcome: {}, 3m, green",
            label(&local(), Some("qwen3:14b"))
        ))
        .unwrap();
        assert_eq!(run.model, "local:qwen3:14b");
    }

    #[test]
    fn a_switch_restarts_only_between_backends() {
        let other = Backend::Local {
            server: "http://gpu-box:8000".into(),
        };
        let plan = |from: &Backend, to: &Backend| switch_plan(from, to, None, None);
        assert!(!plan(&Backend::Claude, &Backend::Claude).restart);
        assert!(!plan(&local(), &local()).restart);
        assert!(plan(&Backend::Claude, &local()).restart);
        assert!(plan(&local(), &Backend::Claude).restart);
        assert!(plan(&local(), &other).restart);
    }

    #[test]
    fn only_local_to_claude_leaves_the_machine() {
        let other = Backend::Local {
            server: "http://gpu-box:8000".into(),
        };
        let leaves =
            |from: &Backend, to: &Backend| switch_plan(from, to, None, None).leaves_machine;
        assert!(leaves(&local(), &Backend::Claude));
        assert!(!leaves(&Backend::Claude, &local()));
        assert!(!leaves(&local(), &other));
        assert!(!leaves(&local(), &local()));
        assert!(!leaves(&Backend::Claude, &Backend::Claude));
    }

    #[test]
    fn a_conversation_too_big_for_the_target_compacts_first() {
        let compact =
            |used, window| switch_plan(&Backend::Claude, &local(), used, window).compact_first;
        assert!(!compact(Some(80_000), Some(100_000)));
        assert!(compact(Some(80_001), Some(100_000)));
        assert!(compact(Some(150_000), Some(32_768)));
        assert!(!compact(Some(10_000), Some(32_768)));
        assert!(!compact(None, Some(32_768)));
        assert!(!compact(Some(150_000), None));
        assert!(compact(Some(u64::MAX), Some(u32::MAX)));
        // A new model on the same server can be smaller too.
        assert!(switch_plan(&local(), &local(), Some(90_000), Some(100_000)).compact_first);
    }
}
