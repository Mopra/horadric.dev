//! A language model served on this PC or the local network in place of
//! Anthropic's, for Claude Code: LM Studio, Ollama, or another server that
//! answers the Anthropic Messages API at `/v1/messages`. Claude Code takes
//! it from its environment alone, so a session needs no flag, and its
//! hooks and MCP servers run in the client as before.

use serde::{Deserialize, Serialize};

use crate::usage::Defaults;

/// Where it is kept, in Horadric's state folder.
pub const FILE: &str = "local-llm.json";

/// Where the models are listed, in the order asked: Ollama's own list
/// first, since it says which are for embedding, then the OpenAI style one
/// every server here answers.
pub const MODEL_PATHS: [&str; 2] = ["/api/tags", "/v1/models"];

/// The path Claude Code sends every turn to.
pub const MESSAGES_PATH: &str = "/v1/messages";

/// What the test posts there: no model and no `max_tokens`, so a server
/// that speaks the API refuses it at once, without loading a model to
/// answer, and the refusal shows it is there.
pub const MESSAGES_PROBE: &str = "{}";

/// The token sent when the server asks for none. Claude Code will not
/// start without one, and a server that checks none takes any.
pub const NO_TOKEN: &str = "local";

/// Where a server says what context its loaded models run with: Ollama's
/// running models, then LM Studio's richer list. Both only read, so
/// asking loads no model.
pub const CONTEXT_PATHS: [&str; 2] = ["/api/ps", "/api/v0/models"];

/// The smallest window `CLAUDE_CODE_AUTO_COMPACT_WINDOW` takes as given:
/// Claude Code raises a smaller one to this.
pub const AUTO_COMPACT_MIN: u64 = 100_000;

/// The kinds of server the guide knows, each with where it usually is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    /// LM Studio's server on this PC, on its default port. A copy set to
    /// another port is typed in.
    LmStudio,
    Ollama,
    /// Any other address, typed whole.
    Custom,
}

impl Preset {
    pub const ALL: [Preset; 3] = [Preset::LmStudio, Preset::Ollama, Preset::Custom];

    /// The port a bare host gets. None leaves it to the scheme.
    pub fn port(self) -> Option<u16> {
        match self {
            Preset::LmStudio => Some(1234),
            Preset::Ollama => Some(11434),
            Preset::Custom => None,
        }
    }

    /// What the address field starts with.
    pub fn address(self) -> &'static str {
        match self {
            Preset::LmStudio => "localhost:1234",
            Preset::Ollama => "localhost:11434",
            Preset::Custom => "",
        }
    }

    /// The button that picks it.
    pub fn button(self) -> &'static str {
        match self {
            Preset::LmStudio => "LM Studio",
            Preset::Ollama => "Ollama",
            Preset::Custom => "Other",
        }
    }

    /// Which a kept address most likely came from, so changing it starts
    /// on the same button. With none kept, LM Studio on this PC, the one
    /// that needs nothing set up on another machine.
    pub fn of(url: &str) -> Preset {
        let host = host_of(url).split('/').next().unwrap_or_default();
        let lm_studio = ["localhost", "127.0.0.1"]
            .iter()
            .any(|h| ["1234", "1235"].iter().any(|p| host == format!("{h}:{p}")));
        if url.is_empty() {
            Preset::LmStudio
        } else if host.ends_with(":11434") {
            Preset::Ollama
        } else if lm_studio {
            Preset::LmStudio
        } else {
            Preset::Custom
        }
    }
}

/// The server and model, and whether sessions use them. Turned off, both
/// are kept, so going back to the local model is one click.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalLlm {
    #[serde(default)]
    pub enabled: bool,
    /// Normalised by [`normalize`]: scheme, host and port, no slash after.
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub model: String,
    /// The context the server runs the model with, in tokens, when known.
    /// Claude Code cannot ask a server for it and assumes 200k for a model
    /// it does not know, so without it a session would run into the
    /// server's limit before compacting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<u64>,
    /// Whether quest runs, Warriv and errands start on it too. Off, they
    /// keep their Claude model, whatever the human runs by hand: they run
    /// unwatched, and Warriv's record of which model does what only means
    /// something on Claude.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub automated: bool,
}

impl LocalLlm {
    /// Whether sessions start on it: on, with somewhere to go and
    /// something to ask for.
    pub fn active(&self) -> bool {
        self.enabled && self.saved()
    }

    /// Whether a session starts on it: one the human started when it is
    /// active, an `automated` one (a quest run, Warriv, an errand) only
    /// when the human said so too.
    pub fn for_session(&self, automated: bool) -> bool {
        self.active() && (!automated || self.automated)
    }

    /// What a quest's run is recorded as launched on, and its `Outcome:`
    /// line says: no Claude model, so Warriv leaves it out of what it
    /// learns of each. One word, as that line reads it.
    pub fn launch_name(&self) -> String {
        format!("local:{}", self.model.replace([' ', ','], "_"))
    }

    /// Whether a server and model are kept, on or off.
    pub fn saved(&self) -> bool {
        !self.url.is_empty() && !self.model.is_empty()
    }

    /// "qwen3.5:9b @ 192.168.1.104:11434", as the Account menu shows it.
    pub fn label(&self) -> String {
        format!("{} @ {}", self.model, host_of(&self.url))
    }

    /// What a Claude Code session starts with to use it. Every model alias
    /// points at the one model, so background work (titles, summaries,
    /// subagents on Haiku) stays on the server instead of reaching for
    /// Anthropic. The experimental betas are off because a server that
    /// does not know a beta field answers 400, and the nonessential
    /// traffic is off because it goes to Anthropic. An empty API key
    /// hides one from the user's own environment, which would win.
    ///
    /// A known context sets the window Claude Code assumes for the model,
    /// which it compacts at, whatever its size. The auto-compact window is
    /// set too where it can be, at 100k or more, so a window saved with
    /// `/autocompact` cannot outgrow the server.
    pub fn env(&self, token: Option<&str>) -> Vec<(String, String)> {
        let token = token.map(str::trim).filter(|t| !t.is_empty());
        let pair = |k: &str, v: &str| (k.to_string(), v.to_string());
        let mut env = vec![
            pair("ANTHROPIC_BASE_URL", &self.url),
            pair("ANTHROPIC_AUTH_TOKEN", token.unwrap_or(NO_TOKEN)),
            pair("ANTHROPIC_API_KEY", ""),
            pair("ANTHROPIC_MODEL", &self.model),
        ];
        for alias in ["OPUS", "SONNET", "HAIKU"] {
            env.push(pair(
                &format!("ANTHROPIC_DEFAULT_{alias}_MODEL"),
                &self.model,
            ));
        }
        env.push(pair("CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS", "1"));
        env.push(pair("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"));
        if let Some(n) = self.context {
            env.push(pair("CLAUDE_CODE_MAX_CONTEXT_TOKENS", &n.to_string()));
            if n >= AUTO_COMPACT_MIN {
                env.push(pair("CLAUDE_CODE_AUTO_COMPACT_WINDOW", &n.to_string()));
            }
        }
        env
    }
}

/// The usage window's defaults for a session on the local model: its
/// model and the workflow subagents' are Claude's names, which the
/// server does not know, and as a flag `--model` beats `ANTHROPIC_MODEL`.
pub fn without_models(d: &Defaults) -> Defaults {
    Defaults {
        model: None,
        workflow_model: None,
        ..d.clone()
    }
}

/// The server's address from what was typed: a bare host gets the
/// preset's port, no scheme means `http`, and a path copied from a docs
/// page (`/v1`, `/v1/messages`) is dropped, since Claude Code adds its
/// own. Why not, when it cannot be an address.
pub fn normalize(typed: &str, port: Option<u16>) -> Result<String, String> {
    let typed = typed.trim();
    if typed.is_empty() {
        return Err("Type the server's address, such as 192.168.1.20 or gpu-box:8000.".into());
    }
    let (scheme, rest) = match typed.split_once("://") {
        Some((s, r)) if s.eq_ignore_ascii_case("http") => ("http", r),
        Some((s, r)) if s.eq_ignore_ascii_case("https") => ("https", r),
        Some((s, _)) => return Err(format!("{s}:// is not http or https.")),
        None => ("http", typed),
    };
    let rest = rest.split(['?', '#']).next().unwrap_or("");
    let (authority, path) = match rest.find('/') {
        Some(i) => rest.split_at(i),
        None => (rest, ""),
    };
    if authority.contains('@') {
        return Err("Put the token in its own field, not in the address.".into());
    }
    if authority
        .chars()
        .any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(format!("{typed} has a space in it."));
    }
    let (host, given) = match authority.rsplit_once(':') {
        // An IPv6 address in brackets has colons of its own.
        Some((h, p)) if !p.contains(']') => {
            let port = p
                .parse::<u16>()
                .ok()
                .filter(|&p| p != 0)
                .ok_or_else(|| format!("{p} is not a port."))?;
            (h, Some(port))
        }
        _ => (authority, None),
    };
    if host.is_empty() {
        return Err(format!("{typed} names no host."));
    }
    let host = host.to_ascii_lowercase();
    let base = base_path(path);
    Ok(match given.or(port) {
        Some(p) => format!("{scheme}://{host}:{p}{base}"),
        None => format!("{scheme}://{host}{base}"),
    })
}

/// The path a server sits under, behind a proxy say, with what Claude Code
/// adds itself taken off the end: `/v1` or `/v1/messages`, copied with
/// the address. No slash at the end, so paths join on.
fn base_path(path: &str) -> &str {
    let path = path.trim_end_matches('/');
    let lower = path.to_ascii_lowercase();
    let cut = ["/v1/messages", "/v1"]
        .iter()
        .find(|end| lower.ends_with(*end))
        .map_or(0, |end| end.len());
    path[..path.len() - cut].trim_end_matches('/')
}

/// Whether a session can start on the server, from the last look at it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reach {
    Answering,
    /// It did not answer, with why.
    Down(String),
    /// Not looked at lately, or at another address.
    Unknown,
}

/// How long a look at the server stands for it.
pub const FRESH_SECS: u64 = 15;

/// What the look at `looked` `age` seconds ago, which failed with `down`
/// or answered, says of the server at `url` now.
pub fn reach(url: &str, looked: &str, age: u64, down: Option<&str>) -> Reach {
    if url != looked || age > FRESH_SECS {
        return Reach::Unknown;
    }
    match down {
        Some(why) => Reach::Down(why.to_string()),
        None => Reach::Answering,
    }
}

/// The text typed into the model field, when it names a model whole and
/// is not one the server listed: taken as typed rather than as the first
/// listed one with those letters in it.
pub fn typed_model<'a>(models: &[Model], typed: &'a str) -> Option<&'a str> {
    let typed = typed.trim();
    (!typed.is_empty() && !models.iter().any(|m| m.name == typed)).then_some(typed)
}

/// The host and port of a normalised address, for a label.
pub fn host_of(url: &str) -> &str {
    url.split_once("://").map_or(url, |(_, rest)| rest)
}

/// A model a server lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Model {
    pub name: String,
    /// What the list says of it beside the name, such as "9.7B".
    pub detail: String,
    /// It makes embeddings and cannot chat, so the picker leaves it out.
    pub embedding: bool,
}

/// The models in a listing, from Ollama's `/api/tags`
/// (`{"models":[{"name":..}]}`) or the OpenAI style `/v1/models`
/// (`{"data":[{"id":..}]}`). None when the body is neither, which is how
/// a web page, another service on that port, or LM Studio's answer to a
/// path it does not have shows itself.
pub fn parse_models(body: &[u8]) -> Option<Vec<Model>> {
    let v: serde_json::Value = serde_json::from_slice(body).ok()?;
    let (list, key) = match v.get("models").and_then(|m| m.as_array()) {
        Some(l) => (l, "name"),
        None => (v.get("data").and_then(|m| m.as_array())?, "id"),
    };
    let mut models: Vec<Model> = Vec::new();
    for m in list {
        let Some(name) = m
            .get(key)
            .or_else(|| m.get("model"))
            .and_then(|n| n.as_str())
        else {
            continue;
        };
        if name.trim().is_empty() || models.iter().any(|k| k.name == name) {
            continue;
        }
        models.push(Model {
            name: name.to_string(),
            detail: detail_of(m),
            embedding: is_embedding(name, m),
        });
    }
    Some(models)
}

/// Ollama says what a model can do; elsewhere only the name tells, and
/// LM Studio names its embedding models so.
fn is_embedding(name: &str, m: &serde_json::Value) -> bool {
    let can = |c: &str| {
        m.get("capabilities")
            .and_then(|c| c.as_array())
            .map(|all| all.iter().any(|x| x.as_str() == Some(c)))
    };
    match (can("completion"), can("embedding")) {
        (Some(true), _) => false,
        (_, Some(true)) => true,
        _ => {
            let n = name.to_ascii_lowercase();
            n.contains("embedding") || n.contains("embed-")
        }
    }
}

/// The size Ollama gives, and a warning when it says the model cannot
/// call tools, which Claude Code cannot do without.
fn detail_of(m: &serde_json::Value) -> String {
    let size = m
        .pointer("/details/parameter_size")
        .and_then(|s| s.as_str())
        .unwrap_or("");
    let tools = m
        .get("capabilities")
        .and_then(|c| c.as_array())
        .map(|all| all.iter().any(|x| x.as_str() == Some("tools")));
    match (size, tools) {
        ("", Some(false)) => "no tools".into(),
        (s, Some(false)) => format!("{s}, no tools"),
        (s, _) => s.to_string(),
    }
}

/// What one request of the test came to: the status and body, or why it
/// never answered.
pub type Reply = Result<(u32, Vec<u8>), String>;

/// Whether the server answers the Anthropic Messages API Claude Code
/// speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Messages {
    /// It refused the empty request the way Anthropic's API does.
    Native,
    /// It has no such path: an OpenAI compatible server only.
    Missing,
    /// Something answered there, but not as the API does.
    Unclear,
}

/// What a test that reached a model server found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// The models to pick from, embedding ones left out.
    pub models: Vec<Model>,
    /// How many embedding models were left out.
    pub hidden: usize,
    pub messages: Messages,
    /// The context each loaded model runs with, as [`parse_contexts`]
    /// read it. A model not loaded is not here.
    pub contexts: Vec<(String, u64)>,
}

impl Found {
    /// The context `model` runs with, when the server said.
    pub fn context_of(&self, model: &str) -> Option<u64> {
        self.contexts
            .iter()
            .find(|(name, _)| name == model)
            .map(|(_, n)| *n)
    }
}

/// The context each loaded model runs with, from Ollama's `/api/ps`
/// (`context_length`) or LM Studio's `/api/v0/models`
/// (`loaded_context_length` of a loaded model). Not the largest context
/// a model was trained for, which both also report: a server runs it with
/// less, and that is the limit a session meets.
pub fn parse_contexts(body: &[u8]) -> Vec<(String, u64)> {
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
        return Vec::new();
    };
    let ollama = v.get("models").and_then(|m| m.as_array());
    let lm_studio = v.get("data").and_then(|m| m.as_array());
    let mut found = Vec::new();
    for m in ollama.into_iter().flatten() {
        let name = m.get("name").or_else(|| m.get("model"));
        let n = m.get("context_length").and_then(|n| n.as_u64());
        if let (Some(name), Some(n)) = (name.and_then(|x| x.as_str()), n) {
            found.push((name.to_string(), n));
        }
    }
    for m in lm_studio.into_iter().flatten() {
        if m.get("state").and_then(|s| s.as_str()) != Some("loaded") {
            continue;
        }
        let name = m.get("id").and_then(|x| x.as_str());
        let n = m.get("loaded_context_length").and_then(|n| n.as_u64());
        if let (Some(name), Some(n)) = (name, n) {
            found.push((name.to_string(), n));
        }
    }
    found.retain(|(_, n)| *n > 0);
    found
}

/// A context length as typed: a token count, or thousands with `k` as in
/// `128k`, as Claude Code reads it. A `k` meant as 1024 comes out a little
/// under the server's limit, which is the safe side. Empty is none.
pub fn parse_context(typed: &str) -> Result<Option<u64>, String> {
    let t = typed.trim().replace(['_', ',', '.', ' '], "");
    if t.is_empty() {
        return Ok(None);
    }
    let (digits, times) = match t.strip_suffix(['k', 'K']) {
        Some(d) => (d, 1000),
        None => (t.as_str(), 1),
    };
    let n = digits
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(times))
        .filter(|n| *n > 0)
        .ok_or_else(|| {
            format!(
                "`{}` is not a number of tokens, such as 131072 or 128k.",
                typed.trim()
            )
        })?;
    Ok(Some(n))
}

/// How the server took the empty request to [`MESSAGES_PATH`]. A 4xx in
/// Anthropic's error shape means the path is there and only the request
/// was wrong, which it was on purpose.
pub fn messages_of(reply: &Reply) -> Messages {
    let Ok((status, body)) = reply else {
        return Messages::Unclear;
    };
    if *status == 404 || *status == 405 {
        return Messages::Missing;
    }
    let shaped = serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .is_some_and(|v| {
            v.get("type").and_then(|t| t.as_str()) == Some("error") && v.get("error").is_some()
        });
    match (*status, shaped) {
        (200..=299, _) => Messages::Native,
        (400..=499, true) => Messages::Native,
        _ => Messages::Unclear,
    }
}

/// What the test came to: the models found and whether the server speaks
/// Claude Code's API, or why it cannot be used with what to do. `lists`
/// are the replies to [`MODEL_PATHS`] tried, in order, the first that
/// lists models winning; `messages` the reply from [`MESSAGES_PATH`],
/// None when the server was never reached.
pub fn verdict(url: &str, lists: &[Reply], messages: Option<&Reply>) -> Result<Found, String> {
    let host = host_of(url);
    let listed = lists
        .iter()
        .flatten()
        .filter(|(s, _)| *s == 200)
        .find_map(|(_, b)| parse_models(b));
    let refused = lists
        .iter()
        .chain(messages)
        .flatten()
        .map(|(s, _)| *s)
        .find(|s| *s == 401 || *s == 403);
    if let Some(status) = refused {
        return Err(format!(
            "{host} refused the token ({status}). Check the token, or leave it \
             empty if the server asks for none."
        ));
    }
    let Some(all) = listed else {
        if lists.iter().chain(messages).any(|r| r.is_ok()) {
            return Err(format!(
                "Something answers at {host}, but not with a model list, so it is \
                 not an LM Studio or Ollama server. Check the port: LM Studio's is \
                 set in its Developer tab, Ollama uses 11434."
            ));
        }
        let why = lists
            .iter()
            .find_map(|r| r.as_ref().err())
            .map_or(String::new(), |e| format!(" ({e})"));
        return Err(format!(
            "Nothing answers at {host}{why}. Is the server running? In LM Studio, \
             start it in the Developer tab. A server on another PC must listen on \
             the network, not only on its own machine (Ollama needs \
             OLLAMA_HOST=0.0.0.0, LM Studio \"Serve on Local Network\"), and that \
             PC's firewall must let the port in."
        ));
    };
    let hidden = all.iter().filter(|m| m.embedding).count();
    let models: Vec<Model> = all.into_iter().filter(|m| !m.embedding).collect();
    if models.is_empty() {
        let only = match hidden {
            0 => "no models".to_string(),
            _ => "only embedding models".to_string(),
        };
        return Err(format!(
            "{host} answered, but has {only}. Download a chat model first (in \
             LM Studio's Discover tab, or `ollama pull qwen3.5:9b`), then test again."
        ));
    }
    Ok(Found {
        models,
        hidden,
        messages: messages.map_or(Messages::Unclear, messages_of),
        contexts: Vec::new(),
    })
}

/// What to tell the human when the server lists models but may not speak
/// Claude Code's API. None when it does.
pub fn messages_warning(host: &str, m: Messages) -> Option<String> {
    match m {
        Messages::Native => None,
        Messages::Missing => Some(format!(
            "{host} lists models but has no {MESSAGES_PATH}: it only speaks the \
             OpenAI API, and Claude Code needs Anthropic's. Update the server \
             (Ollama 0.14 or later, LM Studio 0.4 or later), or put a proxy \
             such as LiteLLM in front of it."
        )),
        Messages::Unclear => Some(format!(
            "{host} lists models, but its {MESSAGES_PATH} did not answer the way \
             Anthropic's API does, so Claude Code may not work with it."
        )),
    }
}

/// The models whose name holds `typed`, ignoring case, at most `most`.
pub fn matching<'a>(models: &'a [Model], typed: &str, most: usize) -> Vec<&'a Model> {
    let typed = typed.trim().to_lowercase();
    models
        .iter()
        .filter(|m| m.name.to_lowercase().contains(&typed))
        .take(most)
        .collect()
}

/// Parses what [`FILE`] holds. A broken file is no local model rather
/// than an error: Claude is what sessions fall back on.
pub fn parse(text: &str) -> LocalLlm {
    serde_json::from_str(text).unwrap_or_default()
}

pub fn to_text(l: &LocalLlm) -> String {
    serde_json::to_string_pretty(l).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bare_host_gets_the_presets_port_and_http() {
        assert_eq!(
            normalize("192.168.1.104", Preset::Ollama.port()).unwrap(),
            "http://192.168.1.104:11434"
        );
        assert_eq!(
            normalize(" LocalHost ", Preset::LmStudio.port()).unwrap(),
            "http://localhost:1234"
        );
        assert_eq!(
            normalize("gpu-box", Preset::Custom.port()).unwrap(),
            "http://gpu-box"
        );
    }

    #[test]
    fn a_given_port_and_scheme_are_kept() {
        assert_eq!(
            normalize("gpu:8000", Some(11434)).unwrap(),
            "http://gpu:8000"
        );
        assert_eq!(
            normalize("HTTPS://llm.lan:8443/", None).unwrap(),
            "https://llm.lan:8443"
        );
    }

    #[test]
    fn what_claude_code_adds_is_dropped_from_a_copied_path() {
        assert_eq!(
            normalize("http://10.0.0.5:8080/v1/messages", None).unwrap(),
            "http://10.0.0.5:8080"
        );
        assert_eq!(
            normalize("localhost:1235/v1", None).unwrap(),
            "http://localhost:1235"
        );
        assert_eq!(
            normalize("localhost:1235/V1/", None).unwrap(),
            "http://localhost:1235"
        );
    }

    #[test]
    fn a_base_path_is_kept() {
        assert_eq!(
            normalize("https://gw.lan/llm/anthropic", None).unwrap(),
            "https://gw.lan/llm/anthropic"
        );
        assert_eq!(
            normalize("https://gw.lan/llm/anthropic/v1/messages", None).unwrap(),
            "https://gw.lan/llm/anthropic"
        );
        assert_eq!(
            normalize("gw:8000/proxy/v1/?beta=true", None).unwrap(),
            "http://gw:8000/proxy"
        );
        assert_eq!(
            normalize("gw:8000/api/v10", None).unwrap(),
            "http://gw:8000/api/v10"
        );
        assert_eq!(Preset::of("http://localhost:1234/proxy"), Preset::LmStudio);
    }

    #[test]
    fn an_ipv6_address_in_brackets_keeps_its_colons() {
        assert_eq!(
            normalize("[fe80::1]", Some(11434)).unwrap(),
            "http://[fe80::1]:11434"
        );
        assert_eq!(
            normalize("[fe80::1]:8000", None).unwrap(),
            "http://[fe80::1]:8000"
        );
    }

    #[test]
    fn what_cannot_be_an_address_says_why() {
        for bad in [
            "",
            "ftp://host",
            "host:99999",
            "host:0",
            "user:pw@host",
            "http://",
            "my host",
            ":80",
        ] {
            assert!(normalize(bad, Some(1)).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_host_is_the_address_without_its_scheme() {
        assert_eq!(host_of("http://gpu:8000"), "gpu:8000");
        assert_eq!(host_of("gpu:8000"), "gpu:8000");
    }

    #[test]
    fn a_kept_address_finds_its_preset() {
        assert_eq!(Preset::of("http://localhost:1234"), Preset::LmStudio);
        assert_eq!(Preset::of("http://localhost:1235"), Preset::LmStudio);
        assert_eq!(Preset::of("http://127.0.0.1:1234"), Preset::LmStudio);
        assert_eq!(Preset::of("http://localhost:1236"), Preset::Custom);
        assert_eq!(Preset::of("http://192.168.1.104:11434"), Preset::Ollama);
        assert_eq!(Preset::of("http://gpu:8000"), Preset::Custom);
        assert_eq!(Preset::of(""), Preset::LmStudio);
        for p in Preset::ALL {
            assert!(!p.button().is_empty());
            if p != Preset::Custom {
                let url = normalize(p.address(), p.port()).unwrap();
                assert_eq!(Preset::of(&url), p);
            }
        }
    }

    /// Ollama 0.34's `/api/tags`, cut down.
    const OLLAMA_TAGS: &str = r#"{"models":[
        {"name":"qwen3.5:9b","model":"qwen3.5:9b","details":{"parameter_size":"9.7B"},
         "capabilities":["completion","vision","tools","thinking"]},
        {"name":"hf.co/acon96/Home-Llama-3.2-3B:q8_0","details":{"parameter_size":"3.2B"},
         "capabilities":["completion"]},
        {"name":"nomic-embed-text:latest","capabilities":["embedding"]}]}"#;

    /// LM Studio's `/v1/models`.
    const LM_STUDIO_MODELS: &str = r#"{"data":[
        {"id":"meta/muse-glimmer-1.5","object":"model","owned_by":"organization_owner"},
        {"id":"text-embedding-nomic-embed-text-v1.5","object":"model"}],"object":"list"}"#;

    #[test]
    fn ollamas_list_gives_names_sizes_and_what_cannot_chat() {
        let m = parse_models(OLLAMA_TAGS.as_bytes()).unwrap();
        let names: Vec<&str> = m.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "qwen3.5:9b",
                "hf.co/acon96/Home-Llama-3.2-3B:q8_0",
                "nomic-embed-text:latest"
            ]
        );
        assert_eq!(m[0].detail, "9.7B");
        assert_eq!(m[1].detail, "3.2B, no tools");
        assert_eq!(
            m.iter().map(|m| m.embedding).collect::<Vec<_>>(),
            [false, false, true]
        );
    }

    #[test]
    fn lm_studios_list_gives_ids_and_its_embedding_model_by_name() {
        let m = parse_models(LM_STUDIO_MODELS.as_bytes()).unwrap();
        assert_eq!(m[0].name, "meta/muse-glimmer-1.5");
        assert!(!m[0].embedding);
        assert!(m[1].embedding);
        assert_eq!(m[0].detail, "");
    }

    #[test]
    fn a_page_that_is_no_list_is_none() {
        assert_eq!(parse_models(b"<html>hello</html>"), None);
        // LM Studio's answer to `/api/tags`, with a 200.
        assert_eq!(
            parse_models(br#"{"error":"Unexpected endpoint or method. (GET /api/tags)"}"#),
            None
        );
        assert_eq!(parse_models(br#"{"models":[]}"#), Some(vec![]));
    }

    fn ok(status: u32, body: &str) -> Reply {
        Ok((status, body.as_bytes().to_vec()))
    }

    const ANTHROPIC_400: &str = r#"{"type":"error","error":{"type":"invalid_request_error","message":"model is required"}}"#;

    #[test]
    fn an_anthropic_shaped_refusal_means_the_api_is_there() {
        assert_eq!(messages_of(&ok(400, ANTHROPIC_400)), Messages::Native);
        assert_eq!(
            messages_of(&ok(404, "404 page not found")),
            Messages::Missing
        );
        assert_eq!(messages_of(&ok(405, "")), Messages::Missing);
        assert_eq!(
            messages_of(&ok(
                400,
                r#"{"error":{"message":"bad","type":"invalid_request_error"}}"#
            )),
            Messages::Unclear
        );
        assert_eq!(messages_of(&ok(500, ANTHROPIC_400)), Messages::Unclear);
        assert_eq!(messages_of(&Err("timed out".into())), Messages::Unclear);
    }

    #[test]
    fn lm_studio_is_found_through_its_second_list() {
        let lists = [
            ok(
                200,
                r#"{"error":"Unexpected endpoint or method. (GET /api/tags)"}"#,
            ),
            ok(200, LM_STUDIO_MODELS),
        ];
        let found = verdict(
            "http://localhost:1235",
            &lists,
            Some(&ok(400, ANTHROPIC_400)),
        )
        .unwrap();
        assert_eq!(found.models.len(), 1);
        assert_eq!(found.models[0].name, "meta/muse-glimmer-1.5");
        assert_eq!(found.hidden, 1);
        assert_eq!(found.messages, Messages::Native);
    }

    #[test]
    fn ollama_is_found_through_its_own_list() {
        let found = verdict(
            "http://192.168.1.104:11434",
            &[ok(200, OLLAMA_TAGS)],
            Some(&ok(400, ANTHROPIC_400)),
        )
        .unwrap();
        assert_eq!(found.models.len(), 2);
        assert_eq!(found.hidden, 1);
    }

    #[test]
    fn an_openai_only_server_is_found_but_warned_about() {
        let found = verdict(
            "http://h:8000",
            &[ok(404, ""), ok(200, r#"{"data":[{"id":"m"}]}"#)],
            Some(&ok(404, "")),
        )
        .unwrap();
        assert_eq!(found.messages, Messages::Missing);
        let w = messages_warning("h:8000", found.messages).unwrap();
        assert!(w.contains("OpenAI"), "{w}");
        assert!(messages_warning("h", Messages::Unclear).is_some());
        assert!(messages_warning("h", Messages::Native).is_none());
    }

    #[test]
    fn an_empty_list_says_to_download_a_model() {
        let why = verdict("http://h:11434", &[ok(200, r#"{"models":[]}"#)], None).unwrap_err();
        assert!(why.contains("has no models"), "{why}");
        let embed = r#"{"data":[{"id":"text-embedding-x"}]}"#;
        let why = verdict("http://h:1", &[ok(200, embed)], None).unwrap_err();
        assert!(why.contains("only embedding models"), "{why}");
    }

    #[test]
    fn a_refused_token_says_so() {
        let why = verdict("http://h:8000", &[ok(401, ""), ok(401, "")], None).unwrap_err();
        assert!(why.contains("refused the token (401)"), "{why}");
        let why = verdict(
            "http://h:8000",
            &[ok(200, LM_STUDIO_MODELS)],
            Some(&ok(403, "")),
        )
        .unwrap_err();
        assert!(why.contains("token"), "{why}");
    }

    #[test]
    fn something_else_on_the_port_is_not_a_model_server() {
        let why = verdict("http://h:80", &[ok(404, ""), ok(200, "<html>")], None).unwrap_err();
        assert!(why.contains("not with a model list"), "{why}");
    }

    #[test]
    fn nothing_answering_says_how_to_reach_the_server() {
        let lists = [Err("cannot connect".to_string())];
        let why = verdict("http://h:11434", &lists, None).unwrap_err();
        assert!(
            why.contains("Nothing answers at h:11434 (cannot connect)"),
            "{why}"
        );
        assert!(why.contains("OLLAMA_HOST"), "{why}");
    }

    #[test]
    fn typing_narrows_the_models() {
        let m = parse_models(OLLAMA_TAGS.as_bytes()).unwrap();
        let names = |t: &str, n| -> Vec<String> {
            matching(&m, t, n).iter().map(|m| m.name.clone()).collect()
        };
        assert_eq!(names("LLAMA", 6), ["hf.co/acon96/Home-Llama-3.2-3B:q8_0"]);
        assert_eq!(names("", 2).len(), 2);
        assert!(names("gpt", 6).is_empty());
    }

    fn on() -> LocalLlm {
        LocalLlm {
            enabled: true,
            url: "http://localhost:1235".into(),
            model: "meta/muse-glimmer-1.5".into(),
            context: None,
            automated: false,
        }
    }

    #[test]
    fn a_fresh_look_at_the_same_server_says_whether_it_answers() {
        let url = "http://localhost:1234";
        assert_eq!(reach(url, url, 3, None), Reach::Answering);
        assert_eq!(
            reach(url, url, 3, Some("timed out")),
            Reach::Down("timed out".into())
        );
        assert_eq!(reach(url, url, FRESH_SECS + 1, None), Reach::Unknown);
        assert_eq!(reach(url, "http://gpu:8000", 0, None), Reach::Unknown);
    }

    #[test]
    fn a_name_typed_whole_wins_over_the_list() {
        let models = vec![Model {
            name: "qwen3.5:9b".into(),
            detail: String::new(),
            embedding: false,
        }];
        assert_eq!(typed_model(&models, " qwen3.5 "), Some("qwen3.5"));
        assert_eq!(typed_model(&models, "qwen3.5:9b"), None);
        assert_eq!(typed_model(&models, "  "), None);
    }

    #[test]
    fn quests_and_warriv_stay_on_claude_unless_asked() {
        let mut l = on();
        assert!(l.for_session(false));
        assert!(!l.for_session(true));
        l.automated = true;
        assert!(l.for_session(true));
        l.enabled = false;
        assert!(!l.for_session(false) && !l.for_session(true));
    }

    #[test]
    fn a_local_run_is_recorded_apart_from_claudes_models() {
        let l = LocalLlm {
            model: "qwen3.5:9b".into(),
            ..on()
        };
        assert_eq!(l.launch_name(), "local:qwen3.5:9b");
        let spaced = LocalLlm {
            model: "my model, v2".into(),
            ..on()
        };
        assert_eq!(spaced.launch_name(), "local:my_model__v2");
        let run = crate::escalate::Run {
            model: l.launch_name(),
            escalated: false,
            minutes: Some(3),
            ending: crate::escalate::Ending::Blocked,
            tokens: None,
        };
        let back = crate::escalate::Run::read(&run.line()).unwrap();
        assert_eq!(back.model, "local:qwen3.5:9b");
    }

    #[test]
    fn a_known_context_sets_the_window_and_compaction_where_allowed() {
        let get = |context: Option<u64>, k: &str| {
            let l = LocalLlm { context, ..on() };
            l.env(None)
                .into_iter()
                .find(|(n, _)| n == k)
                .map(|(_, v)| v)
        };
        let big = Some(131_072);
        assert_eq!(
            get(big, "CLAUDE_CODE_MAX_CONTEXT_TOKENS").as_deref(),
            Some("131072")
        );
        assert_eq!(
            get(big, "CLAUDE_CODE_AUTO_COMPACT_WINDOW").as_deref(),
            Some("131072")
        );
        let small = Some(65_536);
        assert_eq!(
            get(small, "CLAUDE_CODE_MAX_CONTEXT_TOKENS").as_deref(),
            Some("65536")
        );
        assert_eq!(get(small, "CLAUDE_CODE_AUTO_COMPACT_WINDOW"), None);
        assert_eq!(get(None, "CLAUDE_CODE_MAX_CONTEXT_TOKENS"), None);
        assert_eq!(get(None, "CLAUDE_CODE_AUTO_COMPACT_WINDOW"), None);
    }

    #[test]
    fn ollamas_running_models_give_their_context() {
        let ps = br#"{"models":[{"name":"qwen3.5:9b","model":"qwen3.5:9b","size":6014380276,"context_length":16384}]}"#;
        assert_eq!(parse_contexts(ps), [("qwen3.5:9b".to_string(), 16384)]);
        assert!(parse_contexts(br#"{"models":[]}"#).is_empty());
    }

    #[test]
    fn lm_studio_gives_the_loaded_context_not_the_trained_one() {
        let list = br#"{"data":[
            {"id":"meta/muse-glimmer-1.5","state":"loaded","max_context_length":1048576,"loaded_context_length":131072},
            {"id":"text-embedding-nomic-embed-text-v1.5","state":"not-loaded","max_context_length":2048}
        ],"object":"list"}"#;
        assert_eq!(
            parse_contexts(list),
            [("meta/muse-glimmer-1.5".to_string(), 131_072)]
        );
    }

    #[test]
    fn a_reply_without_contexts_gives_none() {
        for body in [
            &b"not json"[..],
            b"{}",
            br#"{"error":"not found"}"#,
            br#"{"data":[{"id":"m"}]}"#,
        ] {
            assert!(parse_contexts(body).is_empty());
        }
    }

    #[test]
    fn a_found_model_has_its_context_and_another_has_none() {
        let f = Found {
            models: Vec::new(),
            hidden: 0,
            messages: Messages::Native,
            contexts: vec![("qwen3.5:9b".into(), 16384)],
        };
        assert_eq!(f.context_of("qwen3.5:9b"), Some(16384));
        assert_eq!(f.context_of("llama3"), None);
    }

    #[test]
    fn a_typed_context_takes_counts_and_thousands() {
        assert_eq!(parse_context(""), Ok(None));
        assert_eq!(parse_context("  "), Ok(None));
        assert_eq!(parse_context("131072"), Ok(Some(131_072)));
        assert_eq!(parse_context("131,072"), Ok(Some(131_072)));
        assert_eq!(parse_context("128k"), Ok(Some(128_000)));
        assert_eq!(parse_context("64K"), Ok(Some(64_000)));
        for bad in ["0", "lots", "-5", "k", "12m"] {
            assert!(parse_context(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_env_points_claude_code_and_every_alias_at_the_server() {
        let env = on().env(Some(" secret "));
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("ANTHROPIC_BASE_URL"), Some("http://localhost:1235"));
        assert_eq!(get("ANTHROPIC_AUTH_TOKEN"), Some("secret"));
        assert_eq!(get("ANTHROPIC_API_KEY"), Some(""));
        for k in [
            "ANTHROPIC_MODEL",
            "ANTHROPIC_DEFAULT_OPUS_MODEL",
            "ANTHROPIC_DEFAULT_SONNET_MODEL",
            "ANTHROPIC_DEFAULT_HAIKU_MODEL",
        ] {
            assert_eq!(get(k), Some("meta/muse-glimmer-1.5"), "{k}");
        }
        assert_eq!(get("CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS"), Some("1"));
        assert_eq!(get("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC"), Some("1"));
        assert_eq!(env.len(), 9);
    }

    #[test]
    fn a_name_with_slashes_and_colons_goes_through_as_it_is() {
        let l = LocalLlm {
            model: "hf.co/acon96/Home-Llama-3.2-3B:q8_0".into(),
            ..on()
        };
        assert!(l.env(None).contains(&(
            "ANTHROPIC_MODEL".into(),
            "hf.co/acon96/Home-Llama-3.2-3B:q8_0".into()
        )));
        assert_eq!(
            l.label(),
            "hf.co/acon96/Home-Llama-3.2-3B:q8_0 @ localhost:1235"
        );
    }

    #[test]
    fn no_token_sends_a_placeholder() {
        for token in [None, Some(""), Some("  ")] {
            let env = on().env(token);
            assert!(env.contains(&("ANTHROPIC_AUTH_TOKEN".into(), NO_TOKEN.into())));
        }
    }

    #[test]
    fn it_is_active_only_when_on_and_complete() {
        assert!(on().active());
        let off = LocalLlm {
            enabled: false,
            ..on()
        };
        assert!(!off.active());
        assert!(off.saved());
        assert!(!LocalLlm {
            model: String::new(),
            ..on()
        }
        .active());
    }

    #[test]
    fn claudes_models_stay_out_and_the_rest_is_kept() {
        let d = Defaults {
            model: Some("opus".into()),
            effort: Some("high".into()),
            permission_mode: Some("plan".into()),
            workflow_model: Some("sonnet".into()),
            models: vec![("opus".into(), "Opus".into())],
        };
        let kept = without_models(&d);
        assert_eq!(kept.model, None);
        assert_eq!(kept.workflow_model, None);
        assert_eq!(kept.effort.as_deref(), Some("high"));
        assert_eq!(kept.permission_mode.as_deref(), Some("plan"));
        assert!(kept.flags(&[]).iter().all(|f| f != "--model"));
        assert!(kept.env().is_empty());
    }

    #[test]
    fn a_context_is_kept_and_an_old_file_has_none() {
        let l = LocalLlm {
            context: Some(131_072),
            ..on()
        };
        assert_eq!(parse(&to_text(&l)), l);
        assert!(!to_text(&on()).contains("context"));
        assert!(!to_text(&on()).contains("automated"));
        let both = LocalLlm {
            automated: true,
            ..on()
        };
        assert_eq!(parse(&to_text(&both)), both);
        let old = r#"{"enabled":true,"url":"http://localhost:1235","model":"m"}"#;
        assert_eq!(parse(old).context, None);
    }

    #[test]
    fn the_file_round_trips_and_a_broken_one_is_off() {
        assert_eq!(parse(&to_text(&on())), on());
        assert_eq!(parse("not json"), LocalLlm::default());
        assert_eq!(parse("{}"), LocalLlm::default());
    }
}
