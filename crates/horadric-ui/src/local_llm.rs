//! The model servers on this PC and the local network, as the rest of the
//! UI sees them: the saved list, what the last look found, and what a
//! session or a helper job on one of them starts with. The rules are in
//! `horadric_core::backend` and `horadric_core::local_llm`; here are the
//! file, the tokens and the HTTP.

use std::time::Duration;

use horadric_core::backend::{self, Backend, Choice, Found, Launch, Servers};

/// The saved servers and choices. A missing file is an empty `Servers`; a
/// broken file is an error, never silently Claude.
pub fn servers() -> Result<Servers, String> {
    Ok(Servers::default())
}

/// Writes the file whole through a temporary file and a rename.
pub fn save(_servers: &Servers) -> Result<(), String> {
    Err("Saving the local servers is not built yet.".into())
}

/// Starts the discovery thread once. Safe to call again.
pub fn watch() {}

/// Asks for a fresh probe soon. Never blocks.
pub fn refresh() {}

/// The last discovery: every server that answered, with its chat models
/// and loaded contexts. Never blocks.
pub fn found() -> Vec<Found> {
    Vec::new()
}

/// Whether this server answered the last probe.
pub fn up(_server: &str) -> bool {
    false
}

/// What a session on this backend starts with: looks up the model (the
/// `--model` in `own_args`, else the saved default choice for that server,
/// else the server's first chat model), its context, the token and the
/// picker rows, then calls `backend::launch`. For `Backend::Claude` it is
/// `backend::launch` straight.
pub fn launch_for(backend: &Backend, own_args: &[String]) -> Launch {
    backend::launch(backend, None, None, None, &[], own_args)
}

/// What a new session starts on when the human has not said: the saved
/// default choice, or Claude.
pub fn default_backend() -> Backend {
    Backend::Claude
}

/// Makes this model the default for new sessions (None gives them back to
/// Claude). A command.
pub fn choose_default(_choice: Option<Choice>) -> Result<(), String> {
    Err("Choosing a local model is not built yet.".into())
}

/// Adds a server typed by hand (address normalised), with an optional
/// token kept in Credential Manager. Gives the normalised address.
pub fn add_server(_address: &str, _token: Option<&str>) -> Result<String, String> {
    Err("Adding a server is not built yet.".into())
}

/// A one shot question to the helper model over HTTP, for small jobs like
/// titles. Blocks, so call it off the UI thread. None when no server is
/// up, no suitable model, it timed out or answered nonsense; the caller
/// then falls back.
pub fn ask(_system: &str, _prompt: &str, _longest: Duration) -> Option<String> {
    None
}

/// The same, on a named server and model, for a worker sized question.
pub fn ask_on(
    _server: &str,
    _model: &str,
    _system: &str,
    _prompt: &str,
    _max_tokens: u32,
    _longest: Duration,
) -> Result<String, String> {
    Err("Asking a local model is not built yet.".into())
}

/// Makes sure `model` is loaded on `server` with a context a session can
/// work in, and gives that context. Blocks, so call it off the UI thread.
pub fn ready(_server: &str, _model: &str) -> Result<Option<u32>, String> {
    Ok(None)
}
