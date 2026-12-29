//! A language model served on this PC or the local network in place of
//! Anthropic's, for Claude Code: LM Studio, Ollama, or another server that
//! answers the Anthropic Messages API at `/v1/messages`. Claude Code takes
//! it from its environment alone, so a session needs no flag, and its
//! hooks and MCP servers run in the client as before.

use crate::backend::Kind;
use crate::usage::Defaults;

/// Where it is kept, in Horadric's state folder.
pub const FILE: &str = "local-llm.json";

/// Where the models are listed, in the order asked: Ollama's own list
/// first, since it says which are for embedding, then the OpenAI style one
/// every server here answers.
pub const MODEL_PATHS: [&str; 2] = ["/api/tags", "/v1/models"];

/// The path Claude Code sends every turn to.
pub const MESSAGES_PATH: &str = "/v1/messages";

/// The token sent when the server asks for none. Claude Code will not
/// start without one, and a server that checks none takes any.
pub const NO_TOKEN: &str = "local";

/// Where a server says what context its loaded models run with: Ollama's
/// running models, then LM Studio's richer list. Both only read, so
/// asking loads no model.
pub const CONTEXT_PATHS: [&str; 2] = ["/api/ps", "/api/v0/models"];

/// Where Ollama says its version, which nothing else on that port does.
pub const VERSION_PATH: &str = "/api/version";

/// Where llama.cpp says what it runs with, the context among it.
pub const PROPS_PATH: &str = "/props";

/// The smallest window `CLAUDE_CODE_AUTO_COMPACT_WINDOW` takes as given:
/// Claude Code raises a smaller one to this.
pub const AUTO_COMPACT_MIN: u64 = 100_000;

/// Where each kind of server usually is on this PC, for a look that finds
/// them without the human typing an address.
pub const OLLAMA: &str = "http://localhost:11434";
pub const LM_STUDIO: &str = "http://localhost:1234";
/// llama.cpp's own server, then the port its router mode uses.
pub const LLAMA_CPP: [&str; 2] = ["http://localhost:8080", "http://localhost:9931"];

/// The context every model a session runs on through Ollama is given.
/// Claude Code's own prompt and tools take about 21k tokens and it keeps
/// room for its answer on top, so 32k compacts before the first turn is
/// over; 64k works.
pub const DERIVED_CONTEXT: u32 = 65_536;

/// The context assumed for a model whose server does not say what it
/// runs with. Claude Code takes a name it does not know for a model with
/// a million tokens and would never compact, so a low guess is the safe
/// one: it compacts early, where a high one overflows without a word.
pub const UNKNOWN_CONTEXT: u32 = 32_768;

/// What ends the name of a model Horadric derived from one of Ollama's.
const DERIVED_MARK: &str = "-hd64k";

/// Whether Horadric made this model, as [`run_name`] names them. Such a
/// model is never listed: the human sees the one it was made from.
pub fn is_derived(model: &str) -> bool {
    model.len() > DERIVED_MARK.len() && model.ends_with(DERIVED_MARK)
}

/// The model the human sees for the one a session runs on, for tiles and
/// menus: a derived model's is the one it was made from.
pub fn shown_name(model: &str) -> String {
    match is_derived(model) {
        true => model[..model.len() - DERIVED_MARK.len()].to_string(),
        false => model.to_string(),
    }
}

/// The model a session runs on for the one the human picked. Ollama
/// takes no context with a request on the Messages API and loads a model
/// with a few thousand tokens, cutting a longer prompt without a word.
/// The context it does honour is one written into a model, so a session
/// runs on a copy of the picked one that says [`DERIVED_CONTEXT`]. The
/// copy shares the weights and takes no room. The mark goes on the tag,
/// which every Ollama name has, so the name reads back as it was.
pub fn run_name(kind: Kind, model: &str) -> String {
    if kind != Kind::Ollama || is_derived(model) {
        return model.to_string();
    }
    let tagged = model
        .rsplit('/')
        .next()
        .is_some_and(|last| last.contains(':'));
    match tagged {
        true => format!("{model}{DERIVED_MARK}"),
        false => format!("{model}:latest{DERIVED_MARK}"),
    }
}

/// The address requests are sent to. Windows tries `localhost` over IPv6
/// first, where none of these servers listen, and that costs two seconds
/// for every new connection. The saved address stays as it was typed.
pub fn dial(url: &str) -> String {
    for scheme in ["http://", "https://"] {
        let rest = url
            .strip_prefix(scheme)
            .and_then(|r| r.strip_prefix("localhost"))
            .filter(|r| r.is_empty() || r.starts_with([':', '/']));
        if let Some(rest) = rest {
            return format!("{scheme}127.0.0.1{rest}");
        }
    }
    url.to_string()
}

/// The most a model may answer in one turn, out of a window of
/// `context`. Claude Code keeps 32k for the answer unless told, which
/// leaves a 64k window half empty before it compacts.
pub fn output_tokens(context: u64) -> u64 {
    match context < AUTO_COMPACT_MIN {
        true => 8192,
        false => 16_384,
    }
}

/// How often Claude Code tries a turn again. Left alone it tries ten
/// times over more than two minutes at a server that is off or refuses
/// the token, and the human waits that long to hear it.
pub const RETRIES: &str = "3";

/// What a quest's run on `model` is recorded as launched on, and its
/// `Outcome:` line says: no Claude model, so Warriv leaves it out of what
/// it learns of each. One word, as that line reads it.
pub fn launch_name(model: &str) -> String {
    format!("local:{}", model.replace([' ', ','], "_"))
}

/// Every variable through which Claude Code picks a model: the session's
/// own, each alias, and the one subagents run on. A local launch points
/// all of them at its one model, since any left alone names a model of
/// Claude's the server does not have.
pub const MODEL_ENV: [&str; 6] = [
    "ANTHROPIC_MODEL",
    "ANTHROPIC_DEFAULT_OPUS_MODEL",
    "ANTHROPIC_DEFAULT_SONNET_MODEL",
    "ANTHROPIC_DEFAULT_HAIKU_MODEL",
    "ANTHROPIC_DEFAULT_FABLE_MODEL",
    "CLAUDE_CODE_SUBAGENT_MODEL",
];

/// What a Claude Code session starts with to use `model` on the server at
/// `url`. Every model alias points at the one model, so background work
/// (titles, summaries, subagents on Haiku) stays on the server instead of
/// reaching for Anthropic. The experimental betas are off because a server
/// that does not know a beta field answers 400, and the nonessential
/// traffic is off because it goes to Anthropic. An empty API key
/// hides one from the user's own environment, which would win. The
/// attribution header is off because it changes from turn to turn at the
/// head of the prompt, and a local server would lose its prompt cache to
/// it and read the whole conversation again every turn.
///
/// A known context sets the window Claude Code assumes for the model,
/// which it compacts at, whatever its size, and how much of it an answer
/// may take. The auto-compact window is set too where it can be, at 100k
/// or more, so a window saved with `/autocompact` cannot outgrow the
/// server. The address is the one [`dial`] gives.
pub fn env(
    url: &str,
    model: &str,
    context: Option<u64>,
    token: Option<&str>,
) -> Vec<(String, String)> {
    let token = token.map(str::trim).filter(|t| !t.is_empty());
    let pair = |k: &str, v: &str| (k.to_string(), v.to_string());
    let mut env = vec![
        pair("ANTHROPIC_BASE_URL", &dial(url)),
        pair("ANTHROPIC_AUTH_TOKEN", token.unwrap_or(NO_TOKEN)),
        pair("ANTHROPIC_API_KEY", ""),
    ];
    env.extend(MODEL_ENV.iter().map(|name| pair(name, model)));
    env.push(pair("CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS", "1"));
    env.push(pair("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"));
    env.push(pair("CLAUDE_CODE_ATTRIBUTION_HEADER", "0"));
    env.push(pair("CLAUDE_CODE_MAX_RETRIES", RETRIES));
    if let Some(n) = context {
        env.push(pair("CLAUDE_CODE_MAX_CONTEXT_TOKENS", &n.to_string()));
        env.push(pair(
            "CLAUDE_CODE_MAX_OUTPUT_TOKENS",
            &output_tokens(n).to_string(),
        ));
        if n >= AUTO_COMPACT_MIN {
            env.push(pair("CLAUDE_CODE_AUTO_COMPACT_WINDOW", &n.to_string()));
        }
    }
    env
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

/// The server's address from what was typed: a bare host gets `port`, no scheme means `http`, and a path copied from a docs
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
        if name.trim().is_empty() || is_remote(m) || models.iter().any(|k| k.name == name) {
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

/// Whether Ollama serves this model from its cloud and not from this
/// machine. Such a model is left out of every list: a conversation
/// started on a local model for privacy must not leave the network.
fn is_remote(m: &serde_json::Value) -> bool {
    ["remote_host", "remote_model"].iter().any(|k| {
        m.get(k)
            .and_then(|v| v.as_str())
            .is_some_and(|v| !v.trim().is_empty())
    })
}

fn json(body: &[u8]) -> Option<serde_json::Value> {
    serde_json::from_slice(body).ok()
}

/// Whether `body` reads as Ollama's `/api/tags` with a model in it. An
/// empty list says too little: any service may answer that.
pub fn ollama_list(body: &[u8]) -> bool {
    let named = |m: &serde_json::Value| {
        let name = m.get("name").or_else(|| m.get("model"));
        m.is_object() && name.is_some_and(|n| n.is_string())
    };
    json(body)
        .as_ref()
        .and_then(|v| v.get("models")?.as_array())
        .is_some_and(|all| !all.is_empty() && all.iter().all(named))
}

/// Whether `body` reads as an OpenAI style `/v1/models`: every entry
/// calls itself a model, and an empty list calls itself a list.
pub fn model_list(body: &[u8]) -> bool {
    let Some(v) = json(body) else {
        return false;
    };
    let is =
        |v: &serde_json::Value, what: &str| v.get("object").and_then(|o| o.as_str()) == Some(what);
    match v.get("data").and_then(|d| d.as_array()) {
        Some(all) if all.is_empty() => is(&v, "list"),
        Some(all) => all
            .iter()
            .all(|m| is(m, "model") && m.get("id").is_some_and(|id| id.is_string())),
        None => false,
    }
}

/// Whether `body` is Ollama's answer at [`VERSION_PATH`].
pub fn says_ollama(body: &[u8]) -> bool {
    json(body).is_some_and(|v| v.get("version").is_some_and(|n| n.is_string()))
}

/// Whether `body` is LM Studio's own list, at the second of
/// [`CONTEXT_PATHS`]: its entries say whether each model is loaded.
pub fn says_lm_studio(body: &[u8]) -> bool {
    let Some(v) = json(body) else {
        return false;
    };
    match v.get("data").and_then(|d| d.as_array()) {
        Some(all) if all.is_empty() => v.get("object").and_then(|o| o.as_str()) == Some("list"),
        Some(all) => all
            .iter()
            .all(|m| m.get("id").is_some_and(|id| id.is_string()) && m.get("state").is_some()),
        None => false,
    }
}

/// Whether `body` is llama.cpp's answer at [`PROPS_PATH`], or `listing`
/// its list of models, which names it as their owner.
pub fn says_llama_cpp(listing: &[u8], props: Option<&[u8]>) -> bool {
    let owned = json(listing)
        .as_ref()
        .and_then(|v| v.get("data")?.as_array())
        .is_some_and(|all| {
            all.iter()
                .any(|m| m.get("owned_by").and_then(|o| o.as_str()) == Some("llamacpp"))
        });
    let props = props.and_then(json).is_some_and(|v| {
        ["default_generation_settings", "build_info", "total_slots"]
            .iter()
            .any(|k| v.get(k).is_some())
    });
    owned || props
}

/// Whether what answered at an address nobody typed is a model server.
/// A model list alone is not enough there: a development server on a
/// usual port may answer one, and would be saved and offered to every
/// session. Ollama's own list with a model in it says so by its shape.
/// Anything else needs its OpenAI style list to look like models, and
/// one answer only its kind of server gives. `ollama` says the listing
/// came from Ollama's own path; the rest are the bodies that answered
/// 200 at each server's own path.
pub fn believable(
    ollama: bool,
    listing: &[u8],
    lm_studio: Option<&[u8]>,
    props: Option<&[u8]>,
    version: Option<&[u8]>,
) -> bool {
    let version = version.is_some_and(says_ollama);
    match ollama {
        true => ollama_list(listing) || version,
        false => {
            let own = lm_studio.is_some_and(says_lm_studio) || says_llama_cpp(listing, props);
            model_list(listing) && (own || version)
        }
    }
}

/// Whether `model` is one of Claude's names and not a server's: an alias
/// Claude Code knows, or a full name of a Claude model.
pub fn is_claudes(model: &str) -> bool {
    let name = model.trim().to_ascii_lowercase();
    let name = name.split('[').next().unwrap_or("");
    name.starts_with("claude-")
        || matches!(
            name,
            "opus" | "sonnet" | "haiku" | "fable" | "opusplan" | "default" | "best"
        )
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

/// What a model takes on the graphics card beside its weights when it
/// runs with [`DERIVED_CONTEXT`]: the context itself, about 2.5 GB.
pub const CONTEXT_ROOM: u64 = 5 << 29;

/// What a model's detail says when it does not fit this PC's graphics
/// card. It then runs mostly on the processor, many times slower.
pub const TOO_LARGE: &str = "larger than the graphics card, slow";

/// Whether a model whose file weighs `size` bytes runs on a graphics card
/// with `video_memory` bytes of its own, context and all. The file is
/// about what the weights take once loaded.
pub fn fits_card(size: u64, video_memory: u64) -> bool {
    size.saturating_add(CONTEXT_ROOM) <= video_memory
}

/// What each model weighs on disk, in bytes, from Ollama's `/api/tags`.
/// Empty for a list that does not say, as the OpenAI style one.
pub fn parse_sizes(body: &[u8]) -> Vec<(String, u64)> {
    let v: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
    let models = v.get("models").and_then(|m| m.as_array());
    models
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let name = m.get("name").or_else(|| m.get("model"))?.as_str()?;
            let size = m.get("size")?.as_u64().filter(|s| *s > 0)?;
            Some((name.to_string(), size))
        })
        .collect()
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

/// The context LM Studio says a model that is not loaded yet will have,
/// from its `/api/v0/models`: the one it was last loaded with when the
/// entry says, else the largest the model takes. A guess at what the
/// load will give, and a better one than a number that fits no model.
pub fn parse_unloaded_contexts(body: &[u8]) -> Vec<(String, u64)> {
    let v = json(body).unwrap_or_default();
    let models = v.get("data").and_then(|m| m.as_array());
    let mut found = Vec::new();
    for m in models.into_iter().flatten() {
        if m.get("state").and_then(|s| s.as_str()) == Some("loaded") {
            continue;
        }
        let said = |key: &str| m.get(key).and_then(|n| n.as_u64()).filter(|n| *n > 0);
        let n = said("loaded_context_length").or_else(|| said("max_context_length"));
        if let (Some(name), Some(n)) = (m.get("id").and_then(|x| x.as_str()), n) {
            found.push((name.to_string(), n));
        }
    }
    found
}

/// The context llama.cpp runs its model with, from [`PROPS_PATH`]: what
/// one slot holds, which is the limit a session meets.
pub fn props_context(body: &[u8]) -> Option<u64> {
    json(body)?
        .pointer("/default_generation_settings/n_ctx")?
        .as_u64()
        .filter(|n| *n > 0)
}

/// The models llama.cpp's router has loaded, from its `/v1/models`. A
/// server with one model lists no status and gives none.
pub fn loaded_in_router(listing: &[u8]) -> Vec<String> {
    let v = json(listing).unwrap_or_default();
    let models = v.get("data").and_then(|m| m.as_array());
    models
        .into_iter()
        .flatten()
        .filter(|m| m.pointer("/status/value").and_then(|s| s.as_str()) == Some("loaded"))
        .filter_map(|m| m.get("id")?.as_str().map(str::to_string))
        .collect()
}

/// Where llama.cpp's router says what `model` runs with. It is told not
/// to load the model for the question: a look must load nothing.
pub fn props_path(model: &str) -> String {
    let mut named = String::new();
    for b in model.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                named.push(b as char)
            }
            _ => named.push_str(&format!("%{b:02X}")),
        }
    }
    format!("{PROPS_PATH}?model={named}&autoload=false")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_served_from_ollamas_cloud_is_in_no_list() {
        let tags = br#"{"models":[
            {"name":"here:1","size":5},
            {"name":"cloud:1","remote_host":"https://ollama.com:443","remote_model":"cloud"},
            {"name":"far:1","remote_model":"far"},
            {"name":"blank:1","remote_host":""}]}"#;
        let names: Vec<String> = (parse_models(tags).unwrap().into_iter())
            .map(|m| m.name)
            .collect();
        assert_eq!(names, ["here:1", "blank:1"]);
    }

    #[test]
    fn a_server_nobody_typed_needs_more_than_a_list_to_be_believed() {
        let tags = OLLAMA_TAGS.as_bytes();
        let models = LM_STUDIO_MODELS.as_bytes();
        let v0 = &br#"{"data":[{"id":"m","state":"not-loaded"}],"object":"list"}"#[..];
        let props = &br#"{"default_generation_settings":{"n_ctx":8192},"total_slots":1}"#[..];
        let version = &br#"{"version":"0.34.0"}"#[..];
        assert!(believable(true, tags, None, None, None));
        // An Ollama with nothing pulled yet says who it is by its version.
        let empty = br#"{"models":[]}"#;
        assert!(!believable(true, empty, None, None, None));
        assert!(believable(true, empty, None, None, Some(version)));
        assert!(believable(false, models, Some(v0), None, None));
        assert!(believable(false, models, None, Some(props), None));
        assert!(believable(false, models, None, None, Some(version)));
        let llama = br#"{"data":[{"id":"m","object":"model","owned_by":"llamacpp"}]}"#;
        assert!(believable(false, llama, None, None, None));
        // A list alone, as a development server's API might answer.
        assert!(!believable(false, models, None, None, None));
        let page = &b"<html>"[..];
        assert!(!believable(
            false,
            models,
            Some(page),
            Some(page),
            Some(page)
        ));
        let err = &br#"{"error":"Unexpected endpoint"}"#[..];
        assert!(!believable(false, models, Some(err), Some(err), Some(err)));
        // Entries that do not call themselves models, whatever else says.
        let users = br#"{"data":[{"id":"u1","name":"Ann"}]}"#;
        assert!(!believable(
            false,
            users,
            Some(v0),
            Some(props),
            Some(version)
        ));
        let bare = br#"{"data":[]}"#;
        assert!(!believable(false, bare, Some(v0), None, None));
        assert!(believable(
            false,
            br#"{"data":[],"object":"list"}"#,
            Some(v0),
            None,
            None
        ));
    }

    #[test]
    fn claudes_names_are_told_from_a_servers() {
        for name in [
            "opus",
            "Sonnet",
            "haiku",
            "opus[1m]",
            "claude-fable-5-2",
            "default",
        ] {
            assert!(is_claudes(name), "{name}");
        }
        for name in [
            "qwen3.5:9b",
            "gemma4:latest",
            "meta/muse-glimmer-1.5",
            "opus-like:7b",
        ] {
            assert!(!is_claudes(name), "{name}");
        }
    }

    #[test]
    fn lm_studio_says_what_a_model_not_loaded_will_have() {
        let list = br#"{"data":[
            {"id":"a","state":"loaded","max_context_length":1048576,"loaded_context_length":131072},
            {"id":"b","state":"not-loaded","max_context_length":8192},
            {"id":"c","state":"not-loaded","max_context_length":262144,"loaded_context_length":16384},
            {"id":"d","state":"not-loaded"}]}"#;
        assert_eq!(
            parse_unloaded_contexts(list),
            [("b".to_string(), 8192), ("c".to_string(), 16_384)]
        );
        assert!(parse_unloaded_contexts(b"not json").is_empty());
    }

    #[test]
    fn llama_cpp_says_its_context_in_its_props() {
        let props = br#"{"default_generation_settings":{"id":0,"id_task":-1,"n_ctx":65536,
            "params":{"n_predict":-1}},"total_slots":1,"model_path":"m.gguf"}"#;
        assert_eq!(props_context(props), Some(65_536));
        assert_eq!(props_context(br#"{"total_slots":1}"#), None);
        assert_eq!(
            props_context(br#"{"default_generation_settings":{"n_ctx":0}}"#),
            None
        );
        assert_eq!(props_context(b"<html>"), None);
        let router = br#"{"data":[
            {"id":"ggml-org/gemma-3-4b-it-GGUF:Q4_K_M","status":{"value":"loaded"}},
            {"id":"other","status":{"value":"unloaded"}}]}"#;
        assert_eq!(
            loaded_in_router(router),
            ["ggml-org/gemma-3-4b-it-GGUF:Q4_K_M"]
        );
        assert!(loaded_in_router(LM_STUDIO_MODELS.as_bytes()).is_empty());
        assert_eq!(
            props_path("ggml-org/gemma-3-4b-it-GGUF:Q4_K_M"),
            "/props?model=ggml-org%2Fgemma-3-4b-it-GGUF%3AQ4_K_M&autoload=false"
        );
    }

    #[test]
    fn a_bare_host_gets_the_port_asked_for_and_http() {
        assert_eq!(
            normalize("192.168.1.104", Some(11434)).unwrap(),
            "http://192.168.1.104:11434"
        );
        assert_eq!(
            normalize(" LocalHost ", Some(1234)).unwrap(),
            "http://localhost:1234"
        );
        assert_eq!(normalize("gpu-box", None).unwrap(), "http://gpu-box");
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

    #[test]
    fn a_model_fits_the_card_with_room_for_its_context() {
        let gb = |n: f64| (n * 1e9) as u64;
        // A 12 GB card as Windows reports it.
        let card = 12 << 30;
        assert!(fits_card(gb(9.6), card));
        assert!(fits_card(gb(3.3), card));
        assert!(!fits_card(gb(11.0), card));
        assert!(!fits_card(gb(19.9), card));
        assert!(!fits_card(u64::MAX, card));
        assert!(!fits_card(0, 0));
    }

    #[test]
    fn ollamas_list_says_what_each_model_weighs() {
        let tags = br#"{"models":[
            {"name":"a:1","size":9608350718},
            {"model":"b:1","size":3324173934},
            {"name":"cloud:1","size":0},
            {"name":"old:1"}]}"#;
        assert_eq!(
            parse_sizes(tags),
            [
                ("a:1".to_string(), 9_608_350_718),
                ("b:1".to_string(), 3_324_173_934)
            ]
        );
        assert!(parse_sizes(LM_STUDIO_MODELS.as_bytes()).is_empty());
        assert!(parse_sizes(b"not json").is_empty());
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

    const URL: &str = "http://localhost:1235";
    const MODEL: &str = "meta/muse-glimmer-1.5";

    #[test]
    fn the_usual_addresses_are_already_normalised() {
        for url in [OLLAMA, LM_STUDIO, LLAMA_CPP[0], LLAMA_CPP[1]] {
            assert_eq!(normalize(url, None).unwrap(), url);
        }
    }

    #[test]
    fn a_local_run_is_recorded_apart_from_claudes_models() {
        assert_eq!(launch_name("qwen3.5:9b"), "local:qwen3.5:9b");
        assert_eq!(launch_name("my model, v2"), "local:my_model__v2");
        let run = crate::escalate::Run {
            model: launch_name("qwen3.5:9b"),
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
            env(URL, MODEL, context, None)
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
        assert_eq!(
            get(big, "CLAUDE_CODE_MAX_OUTPUT_TOKENS").as_deref(),
            Some("16384")
        );
        assert_eq!(
            get(small, "CLAUDE_CODE_MAX_OUTPUT_TOKENS").as_deref(),
            Some("8192")
        );
        assert_eq!(get(None, "CLAUDE_CODE_MAX_OUTPUT_TOKENS"), None);
    }

    #[test]
    fn a_session_on_ollama_runs_on_a_copy_that_reads_back_as_the_model() {
        for (base, run) in [
            ("gemma4:latest", "gemma4:latest-hd64k"),
            ("qwen3-coder:30b", "qwen3-coder:30b-hd64k"),
            ("gemma4", "gemma4:latest-hd64k"),
            (
                "hf.co/acon96/Home-Llama-3.2-3B:q8_0",
                "hf.co/acon96/Home-Llama-3.2-3B:q8_0-hd64k",
            ),
            (
                "registry.lan:5000/team/m",
                "registry.lan:5000/team/m:latest-hd64k",
            ),
        ] {
            assert_eq!(run_name(Kind::Ollama, base), run);
            assert!(is_derived(run) && !is_derived(base));
            // Made once: the copy of a copy is the copy.
            assert_eq!(run_name(Kind::Ollama, run), run);
            if base.rsplit('/').next().unwrap().contains(':') {
                assert_eq!(shown_name(run), base);
            }
        }
        assert_eq!(shown_name("gemma4:latest-hd64k"), "gemma4:latest");
        assert_eq!(shown_name("gemma4:latest"), "gemma4:latest");
        assert_eq!(shown_name("-hd64k"), "-hd64k");
        for kind in [Kind::LmStudio, Kind::LlamaCpp, Kind::Other] {
            assert_eq!(
                run_name(kind, "qwen/qwen3-coder-30b"),
                "qwen/qwen3-coder-30b"
            );
        }
    }

    #[test]
    fn localhost_is_dialled_by_number() {
        assert_eq!(dial("http://localhost:11434"), "http://127.0.0.1:11434");
        assert_eq!(dial("http://localhost"), "http://127.0.0.1");
        assert_eq!(dial("https://localhost/llm"), "https://127.0.0.1/llm");
        assert_eq!(dial("http://localhost.lan:80"), "http://localhost.lan:80");
        assert_eq!(dial("http://gpu-box:8000"), "http://gpu-box:8000");
    }

    #[test]
    fn the_env_points_claude_code_and_every_alias_at_the_server() {
        let env = env(URL, MODEL, None, Some(" secret "));
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("ANTHROPIC_BASE_URL"), Some("http://127.0.0.1:1235"));
        assert_eq!(get("ANTHROPIC_AUTH_TOKEN"), Some("secret"));
        assert_eq!(get("ANTHROPIC_API_KEY"), Some(""));
        for k in MODEL_ENV {
            assert_eq!(get(k), Some(MODEL), "{k}");
        }
        assert_eq!(get("CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS"), Some("1"));
        assert_eq!(get("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC"), Some("1"));
        assert_eq!(get("CLAUDE_CODE_ATTRIBUTION_HEADER"), Some("0"));
        assert_eq!(get("CLAUDE_CODE_MAX_RETRIES"), Some("3"));
        assert_eq!(env.len(), 13);
    }

    #[test]
    fn a_name_with_slashes_and_colons_goes_through_as_it_is() {
        let name = "hf.co/acon96/Home-Llama-3.2-3B:q8_0";
        assert!(env(URL, name, None, None).contains(&("ANTHROPIC_MODEL".into(), name.into())));
    }

    #[test]
    fn no_token_sends_a_placeholder() {
        for token in [None, Some(""), Some("  ")] {
            let env = env(URL, MODEL, None, token);
            assert!(env.contains(&("ANTHROPIC_AUTH_TOKEN".into(), NO_TOKEN.into())));
        }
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
}
