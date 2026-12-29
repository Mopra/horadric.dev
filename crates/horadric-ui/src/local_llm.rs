//! The model servers on this PC and the local network, as the rest of the
//! UI sees them: the saved list, what the last look found, and what a
//! session or a helper job on one of them starts with. The rules are in
//! `horadric_core::backend` and `horadric_core::local_llm`; here are the
//! file, the tokens and the HTTP.
//!
//! Nothing is set up by hand. A thread looks at the usual addresses on
//! this PC every few seconds, and a server that answers is listed by
//! itself.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use horadric_core::backend::{self, Backend, Choice, Found, Kind, Launch, Server, Servers};
use horadric_core::local_llm::{self as rules, Model};
/// The one place a model's two names are told apart: the one the human
/// sees on tiles and in menus, and the one a session runs on.
pub use horadric_core::local_llm::{run_name, shown_name};
use serde_json::{json, Value};

use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE,
};

use crate::credential;
use crate::net::{self, Redirects};

/// How long a look at a server may take over each step. One on this PC
/// or the local network answers in milliseconds.
const PROBE_MS: i32 = 2000;

/// The same for a look someone is waiting on: a question asked where no
/// watcher runs, which should hear "nothing is up" in about a second.
const QUICK_MS: i32 = 1000;

/// How long a port on this PC gets to take a connection. Windows spends
/// two seconds retrying one that refuses, whatever WinHTTP is told, and
/// most of the usual ports refuse on most PCs.
const KNOCK: Duration = Duration::from_millis(250);

/// How often the servers are looked at.
const EVERY: Duration = Duration::from_secs(15);

/// How long an address nobody typed is left alone after it answered and
/// was no model server. A development server on one of the usual ports
/// is not asked for its models every few seconds for as long as it runs.
const QUIET_FOR: Duration = Duration::from_secs(300);

/// The most a listing or an answer may weigh.
const LIMIT: usize = 4 << 20;

/// What a title or a summary may cost at most. A model that thinks first
/// spends some of it before it answers.
const HELPER_TOKENS: u32 = 200;

/// The largest model, in billions of parameters, that may be loaded just
/// to answer a helper question. A bigger one takes a minute to load and
/// pushes whatever the human runs out of the GPU.
const SMALL_BILLIONS: f64 = 10.0;

/// The smallest model, in billions of parameters, a helper question goes
/// to unless the human named it. Under this a model writes titles and
/// verdicts that are worse than none.
const LEAST_BILLIONS: f64 = 1.0;

/// What a model's detail says when it cannot call tools, as the core's
/// listing writes it, and when it can read images.
const NO_TOOLS: &str = "no tools";
const VISION: &str = "vision";

/// The lock's value even when a thread died holding it. Everything kept
/// behind these locks is swapped in whole, so it is never half written,
/// and reading a poisoned lock as "no servers" would send a session
/// meant for a local model to Claude.
fn held<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

// The file.

/// The file as last read or written, with when it was changed. None
/// until it has read once: a file that does not read is asked again each
/// time, so mending it by hand needs no restart. The time is there
/// because the app is not alone with the file: `horadric mcp` and other
/// commands live beside it and must see what it wrote since.
static KEPT: Mutex<Option<(Option<SystemTime>, Servers)>> = Mutex::new(None);

fn changed_at() -> Option<SystemTime> {
    std::fs::metadata(path().ok()?).ok()?.modified().ok()
}

fn path() -> Result<PathBuf, String> {
    horadric_hooks::state_dir()
        .map(|d| d.join(rules::FILE))
        .ok_or_else(|| format!("There is no state folder to keep {} in.", rules::FILE))
}

fn read_file() -> Result<Servers, String> {
    match std::fs::read_to_string(path()?) {
        Ok(text) => backend::parse(&text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Servers::default()),
        Err(e) => Err(format!("{} cannot be read: {e}", rules::FILE)),
    }
}

/// Through a temporary file and a rename, so a crash halfway leaves the
/// old file and never half of the new one, which would not read.
fn write_file(servers: &Servers) -> Result<(), String> {
    let path = path()?;
    let failed = |e: std::io::Error| format!("{} cannot be written: {e}", rules::FILE);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(failed)?;
    }
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::write(&tmp, backend::to_text(servers))
        .and_then(|()| std::fs::rename(&tmp, &path))
        .map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            failed(e)
        })
}

fn loaded(slot: &mut Option<(Option<SystemTime>, Servers)>) -> Result<Servers, String> {
    let at = changed_at();
    if let Some((_, s)) = slot.as_ref().filter(|(read_at, _)| *read_at == at) {
        return Ok(s.clone());
    }
    // Forgotten first, so a file that stopped reading is an error and
    // not what it said before.
    *slot = None;
    let read = read_file()?;
    *slot = Some((at, read.clone()));
    Ok(read)
}

/// Reads, changes and writes under one lock, so two changes at once (the
/// look adding a server while the human picks a model) both land.
fn change(with: impl FnOnce(&mut Servers) -> Result<(), String>) -> Result<Servers, String> {
    let mut slot = held(&KEPT);
    let before = loaded(&mut slot)?;
    let mut after = before.clone();
    with(&mut after)?;
    if after != before {
        write_file(&after)?;
        *slot = Some((changed_at(), after.clone()));
    }
    Ok(after)
}

/// The saved servers and choices. A missing file is an empty `Servers`; a
/// broken file is an error, never silently Claude.
pub fn servers() -> Result<Servers, String> {
    loaded(&mut held(&KEPT))
}

/// Why the saved servers and choices cannot be read, when they cannot.
/// While this says something, [`default_backend`] does not know what the
/// human chose, so whoever shows the choice shows this instead.
pub fn trouble() -> Option<String> {
    servers().err()
}

/// Writes the file whole through a temporary file and a rename.
pub fn save(servers: &Servers) -> Result<(), String> {
    let mut slot = held(&KEPT);
    write_file(servers)?;
    *slot = Some((changed_at(), servers.clone()));
    Ok(())
}

/// What a new session starts on when the human has not said: the saved
/// default choice, or Claude. A file that does not read gives Claude too,
/// which is why a caller that starts a session for the human asks
/// [`default_backend_or_why`] instead.
pub fn default_backend() -> Backend {
    default_backend_or_why().unwrap_or_default()
}

/// [`default_backend`], or why the choice cannot be read. Someone who
/// chose a local model for privacy must be told before a session of
/// theirs starts on Claude.
pub fn default_backend_or_why() -> Result<Backend, String> {
    servers().map(|s| s.default_backend())
}

fn named(choice: &Option<Choice>) -> Result<(), String> {
    match choice {
        Some(c) if c.server.trim().is_empty() || c.model.trim().is_empty() => {
            Err("A choice of model names its server and the model.".into())
        }
        _ => Ok(()),
    }
}

/// Makes this model the default for new sessions (None gives them back to
/// Claude). A command.
pub fn choose_default(choice: Option<Choice>) -> Result<(), String> {
    named(&choice)?;
    change(|s| {
        s.default = choice;
        Ok(())
    })
    .map(|_| ())
}

/// Makes this model the one small helper jobs run on (None leaves it to
/// whatever a server has loaded). A command.
pub fn choose_helper(choice: Option<Choice>) -> Result<(), String> {
    named(&choice)?;
    change(|s| {
        s.helper = choice;
        Ok(())
    })
    .map(|_| ())
}

/// Whether quests, Warriv and errands may pick a local model by
/// themselves. A file that does not read says no: they run unwatched.
pub fn automation() -> bool {
    servers().is_ok_and(|s| s.automation)
}

/// Whether Horadric decides by itself when a local model does the work
/// around the human's sessions: both [`automation`] and [`helpers`].
pub fn auto() -> bool {
    servers().is_ok_and(|s| s.auto())
}

/// Sets both at once, so no reader of the file ever sees half of it. A
/// command.
pub fn set_auto(on: bool) -> Result<(), String> {
    change(|s| {
        s.set_auto(on);
        Ok(())
    })
    .map(|_| ())
}

/// Whether the small helper jobs (titles, dictation tidy, the quest
/// judge, the `heavy` reading) may ask a local model. A file that does
/// not read says no: nobody asked for a model to be loaded.
pub fn helpers() -> bool {
    servers().is_ok_and(|s| s.helpers)
}

/// Whether a local session loads the human's other MCP servers, their
/// own and their plugins', beside Horadric's. Only someone who wrote it
/// into the file has it on. A file that does not read says no, which is
/// the lean start.
pub fn connectors() -> bool {
    servers().is_ok_and(|s| s.connectors)
}

/// What an automated or worker job should run on: the model chosen for
/// new sessions, else, on the first server that is up, the largest model
/// that calls tools and fits the graphics card. None when nothing is up
/// to run on. With a model chosen it never looks. With none it looks for
/// itself where no watcher runs, so it can block for about a second.
pub fn best_choice() -> Option<Choice> {
    let saved = servers().unwrap_or_default();
    if saved.default.is_some() {
        return saved.default;
    }
    best_of(&saved, &seen())
}

fn best_of(saved: &Servers, found: &[Found]) -> Option<Choice> {
    if let Some(chosen) = &saved.default {
        return Some(chosen.clone());
    }
    found.iter().find_map(|f| {
        Some(Choice {
            server: f.server.url.clone(),
            model: best_on(f)?,
        })
    })
}

/// The model on one server to run a session nobody picked a model for:
/// the largest that calls tools and fits the graphics card.
fn best_on(f: &Found) -> Option<String> {
    let mut able: Vec<Model> = f.chat_models();
    able.retain(calls_tools);
    let (slow, fits): (Vec<&Model>, Vec<&Model>) = able.iter().partition(|m| too_large(m));
    // The first listed wins among equals. With nothing that fits the
    // card every model crawls, and the smallest crawls the least.
    let best = match fits.is_empty() {
        false => fits.into_iter().reduce(|best, m| {
            // A model whose size is not said counts as the smallest.
            let size = |m: &Model| billions(&m.detail).unwrap_or(0.0);
            match size(m) > size(best) {
                true => m,
                false => best,
            }
        }),
        true => slow.into_iter().reduce(|best, m| {
            let size = |m: &Model| billions(&m.detail).unwrap_or(f64::INFINITY);
            match size(m) < size(best) {
                true => m,
                false => best,
            }
        }),
    }?;
    Some(best.name.clone())
}

/// Adds a server typed by hand (address normalised), with an optional
/// token kept in Credential Manager. Gives the normalised address. No
/// token given leaves a kept one alone; an empty one forgets it.
pub fn add_server(address: &str, token: Option<&str>) -> Result<String, String> {
    let url = rules::normalize(address, None)?;
    if let Some(token) = token {
        keep_token(&url, token)?;
    }
    change(|s| {
        match s.servers.iter_mut().find(|k| k.url == url) {
            Some(known) => known.added_by_hand = true,
            None => s.servers.push(Server {
                url: url.clone(),
                kind: Kind::guess(&url),
                added_by_hand: true,
            }),
        }
        Ok(())
    })?;
    refresh();
    Ok(url)
}

// The tokens.

/// The Credential Manager name of a server's token, the state folder's
/// name first, so a dev instance keeps its own, as the backup's secrets do.
fn target(server: &str) -> String {
    format!("{} local LLM token {server}", horadric_hooks::state_name())
}

/// The kept token, None when there is none, or why it cannot be read: a
/// session sent to the server with the placeholder instead would only be
/// refused, and say less about why.
fn token_or_why(server: &str) -> Result<Option<String>, String> {
    match credential::read_or_why(&target(server))? {
        None => Ok(None),
        Some((_, s)) => String::from_utf8(s)
            .map(Some)
            .map_err(|_| "The server's token in Credential Manager is not text.".into()),
    }
}

fn keep_token(server: &str, token: &str) -> Result<(), String> {
    if token.trim().is_empty() {
        credential::delete(&target(server));
        return Ok(());
    }
    credential::write(&target(server), "token", token.trim().as_bytes())
}

// The HTTP.

/// One request to a server, never following a redirect: it carries the
/// token, and a redirect would hand that to whatever host the answer
/// names.
fn send(
    method: &str,
    server: &str,
    path: &str,
    token: Option<&str>,
    body: Option<&Value>,
    ms: i32,
) -> Result<(u32, Vec<u8>), String> {
    let token = token.map(str::trim).filter(|t| !t.is_empty());
    let bearer = format!("Bearer {}", token.unwrap_or(""));
    let mut headers: Vec<(&str, &str)> = Vec::new();
    if let Some(t) = token {
        headers.push(("Authorization", bearer.as_str()));
        headers.push(("x-api-key", t));
    }
    if body.is_some() {
        headers.push(("Content-Type", "application/json"));
        headers.push(("anthropic-version", "2023-06-01"));
    }
    let bytes = body.map(|b| b.to_string().into_bytes()).unwrap_or_default();
    net::request_within(
        method,
        &format!("{}{path}", rules::dial(server)),
        &headers,
        &bytes,
        LIMIT,
        ms,
        Redirects::Refuse,
    )
    .map(|a| (a.status, a.body))
}

/// The body of a GET that answered 200.
fn fetch(server: &str, path: &str, token: Option<&str>, ms: i32) -> Option<Vec<u8>> {
    match send("GET", server, path, token, None, ms) {
        Ok((200, body)) => Some(body),
        _ => None,
    }
}

// The look.

/// What the last look found.
static LOOK: Mutex<Vec<Found>> = Mutex::new(Vec::new());
/// When it was, in seconds since 1970, and 0 before the first.
static LOOKED_AT: AtomicU64 = AtomicU64::new(0);
static WATCHING: AtomicBool = AtomicBool::new(false);
/// Whether a look was asked for before the next one is due.
static ASKED: Mutex<bool> = Mutex::new(false);
static BELL: Condvar = Condvar::new();

/// What each model can do, by server and model.
type Abilities = HashMap<(String, String), Vec<String>>;

/// What Ollama's `/api/show` said each model can do, by server and
/// model, for an Ollama whose list does not say. Asked once per model.
static SHOWN: Mutex<Option<Abilities>> = Mutex::new(None);

/// Starts the discovery thread once. Safe to call again.
pub fn watch() {
    if WATCHING.swap(true, Ordering::SeqCst) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("local-llm-watch".into())
        .spawn(|| {
            let mut asked_for = false;
            loop {
                look(asked_for);
                let asked = held(&ASKED);
                let (mut asked, _) = BELL
                    .wait_timeout_while(asked, EVERY, |asked| !*asked)
                    .unwrap_or_else(PoisonError::into_inner);
                asked_for = *asked;
                *asked = false;
            }
        });
    if spawned.is_err() {
        WATCHING.store(false, Ordering::SeqCst);
    }
}

/// Asks for a fresh probe soon. Never blocks.
pub fn refresh() {
    *held(&ASKED) = true;
    BELL.notify_all();
}

/// The last discovery: every server that answered, with its chat models
/// and loaded contexts. Never blocks.
pub fn found() -> Vec<Found> {
    held(&LOOK).clone()
}

/// Whether this server answered the last probe.
pub fn up(server: &str) -> bool {
    held(&LOOK).iter().any(|f| f.server.url == server)
}

/// Whether the listing says this model can call tools, which a session
/// cannot do without. True where the server does not say.
pub fn calls_tools(model: &Model) -> bool {
    !model.detail.split(", ").any(|p| p == NO_TOOLS)
}

/// Whether the listing says this model is too large for the graphics
/// card of the PC that serves it, see [`mark_fit`]. False where the size
/// or the card is not known.
pub fn too_large(model: &Model) -> bool {
    model.detail.contains(rules::TOO_LARGE)
}

/// Whether the listing says this model reads images.
pub fn sees_images(model: &Model) -> bool {
    model.detail.split(", ").any(|p| p == VISION)
}

/// The watcher's turn: a look, and the saved list brought up to date
/// with it. `asked_for` is a look the human is waiting on, which knocks
/// on the addresses left alone too.
fn look(asked_for: bool) {
    // A look is a handful of requests to each server, one after another.
    let longest = Duration::from_millis(4 * PROBE_MS as u64);
    let mut found = survey(PROBE_MS, longest, asked_for);
    // With a file that does not read nothing is written: the list is the
    // human's to mend, and what answered is still shown.
    if let Ok(settled) = change(|s| {
        *s = settle(s, &found);
        Ok(())
    }) {
        for f in &mut found {
            if let Some(known) = settled.server(&f.server.url) {
                f.server = known.clone();
            }
        }
    }
    remember(found);
}

fn remember(found: Vec<Found>) {
    *held(&LOOK) = found;
    LOOKED_AT.store(now(), Ordering::SeqCst);
}

/// What is up, for a caller that cannot count on the watcher: the short
/// lived commands and `horadric mcp` never start it. The last look while
/// it is fresh, else a quick one made here, so it can block for about a
/// second. It starts no watcher and only reads: listing what it finds in
/// the saved file is the watcher's work, and so the app's alone.
pub fn seen() -> Vec<Found> {
    let age = now().saturating_sub(LOOKED_AT.load(Ordering::SeqCst));
    if age <= 2 * EVERY.as_secs() {
        return found();
    }
    let found = survey(QUICK_MS, Duration::from_millis(QUICK_MS as u64), false);
    remember(found.clone());
    found
}

/// The addresses left alone, with when each may be asked again.
static QUIET: Mutex<Vec<(String, Instant)>> = Mutex::new(Vec::new());

fn due(quiet: &[(String, Instant)], url: &str, now: Instant) -> bool {
    !quiet
        .iter()
        .any(|(known, until)| known == url && now < *until)
}

/// Leaves `url` alone until `until`, or asks it again as before.
fn hush(url: &str, until: Option<Instant>) {
    let mut quiet = held(&QUIET);
    quiet.retain(|(known, _)| known != url);
    quiet.extend(until.map(|at| (url.to_string(), at)));
}

/// What a look at one address came back with.
#[derive(Debug)]
enum Seen {
    /// Nothing takes a connection there, or nothing answered in time.
    Nothing,
    /// Something answered, and it is no model server.
    Stranger,
    Server(Found),
}

/// Where a look goes: the saved servers, then the usual addresses on
/// this PC. Each with whether the human vouches for it, by having typed
/// its address or chosen a model on it. The rest must show they are
/// model servers, see `rules::believable`.
fn targets(saved: &Servers) -> Vec<(String, bool)> {
    let chosen = |url: &str| {
        [&saved.default, &saved.helper]
            .into_iter()
            .flatten()
            .any(|c| c.server == url)
    };
    let mut targets: Vec<(String, bool)> = (saved.servers.iter())
        .map(|k| (k.url.clone(), k.added_by_hand || chosen(&k.url)))
        .collect();
    let usual = [rules::OLLAMA, rules::LM_STUDIO]
        .into_iter()
        .chain(rules::LLAMA_CPP);
    for url in usual {
        if !targets.iter().any(|(t, _)| t == url) {
            targets.push((url.to_string(), false));
        }
    }
    targets
}

/// One look at every saved server and the usual addresses on this PC,
/// all at once, so the servers that are off cost one wait together.
/// Whatever has not answered after `longest` is counted as off, and its
/// thread left to finish by itself: a host that drops what it is sent
/// must not hold up the ones that answered.
///
/// An address nobody vouches for that answered as something else is
/// left alone for [`QUIET_FOR`], unless the look was `asked_for`.
fn survey(ms: i32, longest: Duration, asked_for: bool) -> Vec<Found> {
    let began = Instant::now();
    let mut targets = targets(&servers().unwrap_or_default());
    {
        let quiet = held(&QUIET);
        targets.retain(|(url, vouched)| *vouched || asked_for || due(&quiet, url, began));
    }
    let (tell, told) = std::sync::mpsc::channel();
    for (i, (url, vouched)) in targets.iter().cloned().enumerate() {
        let tell = tell.clone();
        let _ = std::thread::Builder::new()
            .name("local-llm-probe".into())
            .spawn(move || {
                // A token that cannot be read looks without one: the
                // server then says no, and is not listed as up.
                let token = token_or_why(&url).ok().flatten();
                let _ = tell.send((i, probe_as(&url, token.as_deref(), ms, vouched)));
            });
    }
    drop(tell);
    let until = began + longest;
    let mut found: Vec<(usize, Found)> = Vec::new();
    while let Ok((i, seen)) = told.recv_timeout(until.saturating_duration_since(Instant::now())) {
        let (url, vouched) = &targets[i];
        match seen {
            Seen::Server(f) => {
                hush(url, None);
                found.push((i, f));
            }
            Seen::Stranger if !vouched => hush(url, Some(Instant::now() + QUIET_FOR)),
            Seen::Stranger | Seen::Nothing => hush(url, None),
        }
    }
    // In the order of the saved list, not of who answered first.
    found.sort_by_key(|(i, _)| *i);
    found.into_iter().map(|(_, f)| f).collect()
}

/// Whether anything takes a connection at a numbered address, asked
/// with a short wait of its own. True for a named host, which is not
/// looked up here: WinHTTP does that, with the proxy settings it knows.
fn listening(url: &str) -> bool {
    let Some(parts) = horadric_core::release::split_url(&rules::dial(url)) else {
        return false;
    };
    let host = parts.host.trim_matches(['[', ']']);
    match host.parse::<std::net::IpAddr>() {
        Ok(ip) => std::net::TcpStream::connect_timeout(&(ip, parts.port).into(), KNOCK).is_ok(),
        Err(_) => true,
    }
}

/// The saved list after a look: a server that answered is listed by
/// itself, with the kind it turned out to be, and one only ever found by
/// looking goes when it is gone, unless a choice still names it.
fn settle(saved: &Servers, found: &[Found]) -> Servers {
    let mut out = saved.clone();
    let chosen = |url: &str| {
        [&saved.default, &saved.helper]
            .into_iter()
            .flatten()
            .any(|c| c.server == url)
    };
    out.servers.retain(|s| {
        s.added_by_hand || chosen(&s.url) || found.iter().any(|f| f.server.url == s.url)
    });
    for f in found {
        match out.servers.iter_mut().find(|s| s.url == f.server.url) {
            Some(known) => known.kind = f.server.kind,
            None => out.servers.push(Server {
                url: f.server.url.clone(),
                kind: f.server.kind,
                added_by_hand: false,
            }),
        }
    }
    out
}

/// A look at an address the human vouches for, as the tests against
/// this PC make it.
#[cfg(test)]
fn probe(url: &str, token: Option<&str>, ms: i32) -> Option<Found> {
    match probe_as(url, token, ms, true) {
        Seen::Server(found) => Some(found),
        Seen::Nothing | Seen::Stranger => None,
    }
}

/// Asks the server at `url` for its models, then for the contexts of the
/// loaded ones. Nothing more is asked once it cannot be reached, so an
/// address with nothing behind it costs one wait. An address not
/// `vouched` for must also show it is a model server and not something
/// else with a list at that path.
fn probe_as(url: &str, token: Option<&str>, ms: i32, vouched: bool) -> Seen {
    if !listening(url) {
        return Seen::Nothing;
    }
    let mut answered = false;
    let mut listed = None;
    for path in rules::MODEL_PATHS {
        let Ok((status, body)) = send("GET", url, path, token, None, ms) else {
            break;
        };
        answered = true;
        if let Some(models) = rules::parse_models(&body).filter(|_| status == 200) {
            listed = Some((path, models, body));
            break;
        }
    }
    let Some((path, mut models, listing)) = listed else {
        return match answered {
            true => Seen::Stranger,
            false => Seen::Nothing,
        };
    };
    // Only Ollama answers its own list, the first one asked.
    let ollama = path == rules::MODEL_PATHS[0];
    let state = fetch(url, rules::CONTEXT_PATHS[usize::from(!ollama)], token, ms);
    let lm_studio = (state.as_deref()).filter(|b| !ollama && rules::says_lm_studio(b));
    let props = match ollama || lm_studio.is_some() {
        true => None,
        false => fetch(url, rules::PROPS_PATH, token, ms),
    };
    if !vouched {
        let sure = |version: Option<&[u8]>| {
            rules::believable(ollama, &listing, lm_studio, props.as_deref(), version)
        };
        // The version is asked last and only when the rest left it open.
        if !sure(None) && !sure(fetch(url, rules::VERSION_PATH, token, ms).as_deref()) {
            return Seen::Stranger;
        }
    }
    let kind = match ollama {
        true => Kind::Ollama,
        false => kind_from(url, &listing, lm_studio, props.as_deref()),
    };
    if ollama {
        abilities(url, token, &listing, &mut models);
    }
    // This PC's card says nothing of the one in another PC.
    if let Some(card) = video_memory().filter(|_| on_this_pc(url)) {
        mark_fit(&mut models, &rules::parse_sizes(&listing), card);
    }
    models.retain(|m| !rules::is_derived(&m.name));
    let mut contexts =
        (state.as_deref()).map_or_else(Vec::new, |b| shown_contexts(rules::parse_contexts(b)));
    if !ollama {
        let waiting = lm_studio.map(rules::parse_unloaded_contexts);
        expect(url, waiting.unwrap_or_default());
    }
    if kind == Kind::LlamaCpp {
        contexts.extend(llama_contexts(
            url,
            token,
            ms,
            &listing,
            &models,
            props.as_deref(),
        ));
    }
    Seen::Server(Found {
        server: Server {
            url: url.to_string(),
            kind,
            added_by_hand: false,
        },
        models,
        contexts,
        answered_at: now(),
    })
}

/// The most of a llama.cpp router's loaded models asked for their
/// context in one look.
const ROUTER_ASKS: usize = 4;

/// The context llama.cpp runs each loaded model with. A server with one
/// model says it for the whole server; a router is asked per model it
/// has loaded, and loads none for the question.
fn llama_contexts(
    url: &str,
    token: Option<&str>,
    ms: i32,
    listing: &[u8],
    models: &[Model],
    props: Option<&[u8]>,
) -> Vec<(String, u64)> {
    if let (Some(n), [only]) = (props.and_then(rules::props_context), models) {
        return vec![(only.name.clone(), n)];
    }
    let loaded = rules::loaded_in_router(listing)
        .into_iter()
        .take(ROUTER_ASKS);
    loaded
        .filter_map(|name| {
            let props = fetch(url, &rules::props_path(&name), token, ms)?;
            Some((name, rules::props_context(&props)?))
        })
        .collect()
}

/// Each server with its models and the context of each.
type Contexts = Vec<(String, Vec<(String, u64)>)>;

/// What each server said its models that are not loaded yet will run
/// with, by server. Beside the look and not in it: everything in a
/// `Found`'s contexts is loaded, and callers count on that.
static EXPECTED: Mutex<Contexts> = Mutex::new(Vec::new());

fn expect(server: &str, contexts: Vec<(String, u64)>) {
    let mut all = held(&EXPECTED);
    all.retain(|(known, _)| known != server);
    if !contexts.is_empty() {
        all.push((server.to_string(), contexts));
    }
}

fn expected(server: &str, model: &str) -> Option<u32> {
    let all = held(&EXPECTED);
    let (_, contexts) = all.iter().find(|(known, _)| known == server)?;
    let (_, n) = contexts.iter().find(|(name, _)| name == model)?;
    Some(u32::try_from(*n).unwrap_or(u32::MAX))
}

/// The loaded contexts under the names the human sees: a copy that is
/// loaded is its model being loaded.
fn shown_contexts(loaded: Vec<(String, u64)>) -> Vec<(String, u64)> {
    let mut shown: Vec<(String, u64)> = Vec::new();
    for (name, context) in loaded {
        let name = shown_name(&name);
        if !shown.iter().any(|(known, _)| *known == name) {
            shown.push((name, context));
        }
    }
    shown
}

/// The kind of a server that is not Ollama, from its OpenAI style list
/// and what it answered at LM Studio's own path and at llama.cpp's. The
/// port is only a guess, so what the server says of itself comes first.
fn kind_from(url: &str, listing: &[u8], lm_studio: Option<&[u8]>, props: Option<&[u8]>) -> Kind {
    if lm_studio.is_some_and(rules::says_lm_studio) {
        return Kind::LmStudio;
    }
    match rules::says_llama_cpp(listing, props) {
        true => Kind::LlamaCpp,
        false => Kind::guess(url),
    }
}

/// Marks what each of Ollama's models can do. A newer Ollama says so in
/// its list; an older one is asked per model, once.
fn abilities(url: &str, token: Option<&str>, listing: &[u8], models: &mut [Model]) {
    let said = listed_abilities(listing);
    for m in models {
        let key = (url.to_string(), m.name.clone());
        let known = said
            .get(&m.name)
            .cloned()
            .or_else(|| held(&SHOWN).as_ref()?.get(&key).cloned());
        let can = known.or_else(|| {
            let body = json!({ "model": m.name });
            let reply = send("POST", url, "/api/show", token, Some(&body), PROBE_MS).ok()?;
            let can = abilities_of(&serde_json::from_slice(&reply.1).ok()?)?;
            held(&SHOWN)
                .get_or_insert_with(HashMap::new)
                .insert(key, can.clone());
            Some(can)
        });
        if let Some(can) = can {
            mark(m, &can);
        }
    }
}

fn abilities_of(model: &Value) -> Option<Vec<String>> {
    let all = model.get("capabilities")?.as_array()?;
    Some(
        all.iter()
            .filter_map(|c| c.as_str().map(str::to_string))
            .collect(),
    )
}

/// What Ollama's list says each model can do, by name.
fn listed_abilities(listing: &[u8]) -> HashMap<String, Vec<String>> {
    let v: Value = serde_json::from_slice(listing).unwrap_or_default();
    let models = v.get("models").and_then(Value::as_array);
    models
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let name = m.get("name").or_else(|| m.get("model"))?.as_str()?;
            Some((name.to_string(), abilities_of(m)?))
        })
        .collect()
}

/// Writes what a model can do where the picker shows it. The core's
/// `Model` has a field for embedding only, so tools and vision live in
/// its detail, read back by [`calls_tools`] and [`sees_images`].
fn mark(model: &mut Model, can: &[String]) {
    let has = |what: &str| can.iter().any(|c| c == what);
    model.embedding = has("embedding") && !has("completion");
    let mut parts: Vec<&str> = model
        .detail
        .split(", ")
        .filter(|p| !p.is_empty() && *p != NO_TOOLS && *p != VISION)
        .collect();
    if !has("tools") {
        parts.push(NO_TOOLS);
    }
    if has("vision") {
        parts.push(VISION);
    }
    model.detail = parts.join(", ");
}

/// Says in the detail of each model too large for a graphics card with
/// `card` bytes of its own that it is, where menus show it and
/// [`too_large`] reads it back. `sizes` is what each weighs on disk; a
/// model without one is left alone.
fn mark_fit(models: &mut [Model], sizes: &[(String, u64)], card: u64) {
    for m in models {
        let size = sizes.iter().find(|(name, _)| *name == m.name);
        let fits = size.is_none_or(|(_, bytes)| rules::fits_card(*bytes, card));
        if fits || too_large(m) {
            continue;
        }
        m.detail = match m.detail.as_str() {
            "" => rules::TOO_LARGE.to_string(),
            detail => format!("{detail}, {}", rules::TOO_LARGE),
        };
    }
}

/// Whether a server's address is this PC's own.
fn on_this_pc(url: &str) -> bool {
    horadric_core::release::split_url(&rules::dial(url))
        .is_some_and(|parts| matches!(parts.host.trim_matches(['[', ']']), "127.0.0.1" | "::1"))
}

/// The memory of this PC's best graphics card, in bytes: the most any
/// adapter has to itself. None when no card has any, as with graphics
/// built into the processor, which share the PC's memory. Asked once: a
/// card is not swapped while Horadric runs.
fn video_memory() -> Option<u64> {
    static KNOWN: OnceLock<Option<u64>> = OnceLock::new();
    *KNOWN.get_or_init(|| {
        let mut most = 0;
        // SAFETY: plain COM calls on a factory made and dropped here.
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
            let mut i = 0;
            while let Ok(adapter) = factory.EnumAdapters1(i) {
                i += 1;
                let Ok(desc) = adapter.GetDesc1() else {
                    continue;
                };
                // Windows' software renderer is no card.
                if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0 {
                    most = most.max(desc.DedicatedVideoMemory as u64);
                }
            }
        }
        // Under a gigabyte is what built in graphics report for show.
        (most >= 1 << 30).then_some(most)
    })
}

/// What kind of server this is, as far as anyone knows.
fn kind_of(server: &str) -> Kind {
    let seen = held(&LOOK)
        .iter()
        .find(|f| f.server.url == server)
        .map(|f| f.server.kind);
    seen.or_else(|| Some(servers().ok()?.server(server)?.kind))
        .unwrap_or_else(|| Kind::guess(server))
}

// Starting a session.

/// What a session on this backend starts with: looks up the model (the
/// `--model` in `own_args`, else the saved default choice for that server,
/// else the server's first chat model), its context, the token and the
/// picker rows, then calls `backend::launch_as`. For `Backend::Claude` it
/// is `backend::launch` straight.
///
/// A `--model` that is one of Claude's names was left in the arguments
/// and gives way to the saved choice. Any other is kept, listed or not,
/// see [`model_for`]. One that names a copy made by [`ready`] is the
/// model it was made from. On Ollama the launch names the copies, for
/// the session and every picker row, and the picker offers the models
/// whose copy is there or being made.
pub fn launch_for(backend: &Backend, own_args: &[String]) -> Launch {
    let Some(server) = backend.server() else {
        return backend::launch(backend, None, None, None, &[], own_args);
    };
    let seen = on_server(server);
    let kind = kind_of(server);
    let rows = seen.as_ref().map(Found::chat_models).unwrap_or_default();
    let rows = rows_ready(rows, kind, offered_on(server).as_deref());
    // A file that does not read has no choice to offer. The session stays
    // on its server either way, so nothing of it goes anywhere else.
    let saved = servers().unwrap_or_default();
    let asked = asked_model(own_args).map(shown_name);
    let model = model_for(
        server,
        asked.as_deref(),
        saved.default.as_ref(),
        seen.as_ref(),
    );
    let reported = model.as_deref().and_then(|m| {
        let loaded = seen.as_ref().and_then(|f| f.context_of(m));
        loaded.or_else(|| expected(server, m))
    });
    // Unreadable is sent as none: the server then refuses the session,
    // which goes nowhere else for it.
    let token = token_or_why(server).ok().flatten();
    let launch = backend::launch_as(
        backend,
        kind,
        model.as_deref(),
        Some(context_for(kind, reported)),
        token.as_deref(),
        &rows,
        own_args,
    );
    match saved.connectors {
        true => launch.with_connectors(),
        false => launch,
    }
}

/// The window a session is told it has. On Ollama it is what the copies
/// are made with, whatever happens to be loaded now. Elsewhere it is
/// what the server reports, and a guess on the low side when it reports
/// nothing, since a session told nothing assumes a million tokens.
fn context_for(kind: Kind, reported: Option<u32>) -> u32 {
    match kind {
        Kind::Ollama => rules::DERIVED_CONTEXT,
        _ => reported.unwrap_or(rules::UNKNOWN_CONTEXT),
    }
}

/// The model the arguments name, the last one when there are several, as
/// the CLI reads them.
fn asked_model(args: &[String]) -> Option<&str> {
    let mut asked = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--model" {
            asked = it.next().map(String::as_str).or(asked);
        } else if let Some(m) = a.strip_prefix("--model=") {
            asked = Some(m);
        }
    }
    asked.map(str::trim).filter(|m| !m.is_empty())
}

/// What the last look found at `server`.
fn on_server(server: &str) -> Option<Found> {
    let look = held(&LOOK);
    look.iter().find(|f| f.server.url == server).cloned()
}

/// Which model a session on `server` runs. The one its arguments name
/// is kept even when the server does not list it: the model was removed
/// or the list is not read yet, and the CLI saying the model is missing
/// is honest where a conversation quietly resumed on another model is
/// not. Only one of Claude's names gives way, and an embedding model,
/// which can never chat. With no model named it is the saved choice for
/// this server, else what [`best_on`] picks, never just the first listed.
fn model_for(
    server: &str,
    asked: Option<&str>,
    default: Option<&Choice>,
    seen: Option<&Found>,
) -> Option<String> {
    let listed = seen.map_or(&[][..], |f| f.models.as_slice());
    let lists = |name: &str| listed.iter().any(|m| m.name == name);
    let cannot_chat = |name: &str| listed.iter().any(|m| m.name == name && m.embedding);
    let kept = asked
        .filter(|m| !cannot_chat(m))
        .filter(|m| lists(m) || !rules::is_claudes(m));
    let chosen = default
        .filter(|c| c.server == server)
        .map(|c| c.model.as_str());
    kept.or(chosen)
        .map(str::to_string)
        .or_else(|| seen.and_then(best_on))
}

/// The picker rows of a session: on Ollama only the models whose copy is
/// there or being made, once [`ready`] has said which, since a row
/// without its copy fails when the human switches to it.
fn rows_ready(mut rows: Vec<Model>, kind: Kind, offered: Option<&[String]>) -> Vec<Model> {
    if let (Kind::Ollama, Some(offered)) = (kind, offered) {
        rows.retain(|m| offered.contains(&m.name));
    }
    rows
}

/// Makes sure a session can start on `model` at `server`, and gives the
/// context it will have. Blocks for about a second at most, so call it
/// off the UI thread, before the session starts. `model` is either of
/// its names. Nothing is loaded here: the session's first turn does that.
///
/// On Ollama it makes the copy the session runs on (see [`run_name`])
/// and returns. In the app the copies of the other models the picker
/// offers are made afterwards on a thread of their own, so the human can
/// switch to them a moment later and no session waits for them. A short
/// lived command makes its own copy only.
/// Elsewhere it reads what the server has the model loaded with, or
/// says it will load it with.
pub fn ready(server: &str, model: &str) -> Result<Option<u32>, String> {
    let token = token_or_why(server)?;
    let token = token.as_deref();
    let kind = kind_of(server);
    if kind == Kind::Ollama {
        return ollama_ready(server, &shown_name(model), token).map(Some);
    }
    let of = |all: Vec<(String, u64)>| {
        let (_, n) = all.into_iter().find(|(name, _)| name == model)?;
        Some(u32::try_from(n).unwrap_or(u32::MAX))
    };
    let state = match kind {
        Kind::LlamaCpp => None,
        _ => fetch(server, rules::CONTEXT_PATHS[1], token, PROBE_MS),
    };
    let loaded = match kind {
        Kind::LlamaCpp => llama_context(server, model, token),
        _ => state.as_deref().and_then(|b| of(rules::parse_contexts(b))),
    };
    if let Some(n) = loaded {
        note_context(server, model, n);
        return Ok(Some(n));
    }
    Ok(state
        .as_deref()
        .and_then(|b| of(rules::parse_unloaded_contexts(b))))
}

/// The context llama.cpp runs `model` with: the server's own when it
/// serves one model, else what its router says of this one.
fn llama_context(server: &str, model: &str, token: Option<&str>) -> Option<u32> {
    let said = |path: &str| rules::props_context(&fetch(server, path, token, PROBE_MS)?);
    let n = said(rules::PROPS_PATH).or_else(|| said(&rules::props_path(model)))?;
    Some(u32::try_from(n).unwrap_or(u32::MAX))
}

/// Ollama takes no context with a request on the Messages API, and a
/// model warmed with one through its own API is loaded again with the
/// small default at the next turn. Only a context written into a model
/// holds, so each model gets a copy that says it. Making one takes under
/// a second and no room, as it shares the weights. A copy is made again
/// when its model was pulled anew since, or it would run the old weights.
///
/// Only the session's own copy is waited for. With sixty models pulled,
/// making every copy first held the first session up for as many
/// requests. The others are made later, and only by the app: a short
/// lived command has no later.
fn ollama_ready(server: &str, model: &str, token: Option<&str>) -> Result<u32, String> {
    let (status, listing) = send("GET", server, rules::MODEL_PATHS[0], token, None, PROBE_MS)?;
    if status != 200 {
        return Err(said(status, &listing));
    }
    // A file that does not read names no copy, so nothing is deleted.
    let made = servers().map_or_else(|_| Vec::new(), |s| s.copies_on(server));
    let mut gone = vanished(&listing, &made);
    for left in orphans(&listing, &made) {
        let body = json!({ "model": left });
        // One that stays is tried again at the next session.
        let deleted = send(
            "DELETE",
            server,
            "/api/delete",
            token,
            Some(&body),
            PROBE_MS,
        );
        if matches!(deleted, Ok((200 | 404, _))) {
            gone.push(left);
        }
    }
    let mut lacking = copies_to_make(&listing, model);
    let mut new = Vec::new();
    if lacking.first().is_some_and(|base| base == model) {
        lacking.remove(0);
        make_copy(server, model, token)?;
        new.push(run_name(Kind::Ollama, model));
    }
    note_copies(server, &new, &gone);
    let later = match WATCHING.load(Ordering::SeqCst) {
        true => later_copies(lacking, on_server(server).as_ref(), &failed_on(server)),
        false => Vec::new(),
    };
    offer(server, offered(&listing, model, &later));
    copy_later(server, token, later);
    Ok(rules::DERIVED_CONTEXT)
}

/// How long Ollama may take to write a copy's few lines.
const CREATE_MS: i32 = 20_000;

/// The most copies made after a session's own, for one start. Whoever
/// has more models than that gets the rest at later starts.
const LATER_COPIES: usize = 12;

/// The copies that could not be made in this run, by server and model,
/// so a model Ollama cannot copy is not tried again at every start.
static FAILED: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
/// The servers a thread is making copies on.
static COPYING: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// The models each Ollama's picker may offer, see [`offered`].
static OFFERED: Mutex<Vec<(String, Vec<String>)>> = Mutex::new(Vec::new());

fn make_copy(server: &str, base: &str, token: Option<&str>) -> Result<(), String> {
    let copy = json!({
        "model": run_name(Kind::Ollama, base),
        "from": base,
        "parameters": { "num_ctx": rules::DERIVED_CONTEXT },
        "stream": false,
    });
    let (status, body) = send("POST", server, "/api/create", token, Some(&copy), CREATE_MS)?;
    match status {
        200 => Ok(()),
        _ => Err(said(status, &body)),
    }
}

/// Keeps the list of the copies Horadric made up to date. A file that
/// cannot be written costs only this: a copy not listed is never deleted.
fn note_copies(server: &str, made: &[String], gone: &[String]) {
    if made.is_empty() && gone.is_empty() {
        return;
    }
    let _ = change(|s| {
        s.note_copies(server, made, gone);
        Ok(())
    });
}

fn failed_on(server: &str) -> Vec<String> {
    let failed = held(&FAILED);
    let here = failed.iter().filter(|(known, _)| known == server);
    here.map(|(_, base)| base.clone()).collect()
}

fn offer(server: &str, models: Vec<String>) {
    let mut all = held(&OFFERED);
    all.retain(|(known, _)| known != server);
    all.push((server.to_string(), models));
}

fn offered_on(server: &str) -> Option<Vec<String>> {
    let all = held(&OFFERED);
    let (_, models) = all.iter().find(|(known, _)| known == server)?;
    Some(models.clone())
}

/// Makes the copies of `bases` on a thread of its own, one at a time.
/// Failing to make another row's copy is no session's trouble: the row
/// goes from the picker, and is not tried again in this run.
fn copy_later(server: &str, token: Option<&str>, bases: Vec<String>) {
    if bases.is_empty() {
        return;
    }
    {
        // One thread a server: a second session starting meanwhile would
        // ask for the same copies.
        let mut busy = held(&COPYING);
        if busy.iter().any(|known| known == server) {
            return;
        }
        busy.push(server.to_string());
    }
    let done = |server: &str| held(&COPYING).retain(|known| known != server);
    let (at, token) = (server.to_string(), token.map(str::to_string));
    let spawned = std::thread::Builder::new()
        .name("local-llm-copies".into())
        .spawn(move || {
            for base in bases {
                match make_copy(&at, &base, token.as_deref()) {
                    Ok(()) => note_copies(&at, &[run_name(Kind::Ollama, &base)], &[]),
                    Err(_) => {
                        if let Some((_, offered)) =
                            held(&OFFERED).iter_mut().find(|(known, _)| *known == at)
                        {
                            offered.retain(|known| *known != base);
                        }
                        held(&FAILED).push((at.clone(), base));
                    }
                }
            }
            done(&at);
        });
    if spawned.is_err() {
        done(server);
    }
}

/// Which of the models still lacking a copy get one after the session's
/// own: not one that failed in this run, the ones that fit the graphics
/// card first, and [`LATER_COPIES`] at most.
fn later_copies(lacking: Vec<String>, seen: Option<&Found>, failed: &[String]) -> Vec<String> {
    let slow = |base: &String| {
        seen.is_some_and(|f| f.models.iter().any(|m| m.name == *base && too_large(m)))
    };
    let (large, fit): (Vec<String>, Vec<String>) = lacking
        .into_iter()
        .filter(|base| !failed.contains(base))
        .partition(slow);
    fit.into_iter().chain(large).take(LATER_COPIES).collect()
}

/// The models of Ollama's list a session's picker may offer: the
/// session's own, those whose copy is listed, and those in `later`,
/// whose copy is being made.
fn offered(listing: &[u8], model: &str, later: &[String]) -> Vec<String> {
    let listed = rules::parse_models(listing).unwrap_or_default();
    let has = |name: &str| listed.iter().any(|m| m.name == name);
    listed
        .iter()
        .filter(|m| !m.embedding && !rules::is_derived(&m.name))
        .map(|m| &m.name)
        .filter(|base| *base == model || later.contains(base) || has(&run_name(Kind::Ollama, base)))
        .cloned()
        .collect()
}

/// The models of Ollama's list that need their copy made: `model` first,
/// whether listed or not, so its own failure is the one reported.
fn copies_to_make(listing: &[u8], model: &str) -> Vec<String> {
    let v: Value = serde_json::from_slice(listing).unwrap_or_default();
    let changed: HashMap<&str, &str> = (v.get("models").and_then(Value::as_array))
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let name = m.get("name").or_else(|| m.get("model"))?.as_str()?;
            Some((
                name,
                m.get("modified_at").and_then(Value::as_str).unwrap_or(""),
            ))
        })
        .collect();
    // Both times are the one server's, written the same way, so they
    // compare as text.
    let lacks = |base: &str| match changed.get(run_name(Kind::Ollama, base).as_str()) {
        Some(copied) => changed.get(base).is_some_and(|pulled| pulled > copied),
        None => true,
    };
    let listed = rules::parse_models(listing).unwrap_or_default();
    let others = listed
        .iter()
        .filter(|m| !m.embedding && !rules::is_derived(&m.name) && m.name != model)
        .map(|m| m.name.as_str());
    [model]
        .into_iter()
        .chain(others)
        .filter(|base| lacks(base))
        .map(str::to_string)
        .collect()
}

/// The copies in Ollama's list whose model is no longer in it: they
/// would run weights the human removed, and nothing else clears them
/// away. Only ever one of `made`, the copies Horadric made itself: a
/// model of the human's own may end in the same mark.
fn orphans(listing: &[u8], made: &[String]) -> Vec<String> {
    let listed = rules::parse_models(listing).unwrap_or_default();
    let has = |name: &str| listed.iter().any(|m| m.name == name);
    listed
        .iter()
        .filter(|m| rules::is_derived(&m.name) && made.contains(&m.name))
        .filter(|m| !has(&shown_name(&m.name)))
        .map(|m| m.name.clone())
        .collect()
}

/// The copies of `made` Ollama no longer lists, removed by the human or
/// with the whole server, which are then forgotten. None while the list
/// does not read, or every copy would be forgotten with it.
fn vanished(listing: &[u8], made: &[String]) -> Vec<String> {
    let Some(listed) = rules::parse_models(listing) else {
        return Vec::new();
    };
    let has = |name: &String| listed.iter().any(|m| m.name == *name);
    made.iter().filter(|name| !has(name)).cloned().collect()
}

/// A model Ollama has loaded, under the name it runs on.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Running {
    name: String,
    context: u32,
}

/// `model` in Ollama's `/api/ps`, when it or its copy is loaded.
fn running_of(ps: &[u8], model: &str) -> Option<Running> {
    let v: Value = serde_json::from_slice(ps).ok()?;
    let shown = shown_name(model);
    v.get("models")?.as_array()?.iter().find_map(|m| {
        let name = ["name", "model"]
            .iter()
            .filter_map(|k| m.get(k).and_then(Value::as_str))
            .find(|name| shown_name(name) == shown)?;
        let context = m.get("context_length").and_then(Value::as_u64)?;
        Some(Running {
            name: name.to_string(),
            context: u32::try_from(context).unwrap_or(u32::MAX),
        })
    })
}

/// Tells the last look what a model is loaded with, so a session started
/// right after does not wait for the next look to know.
fn note_context(server: &str, model: &str, context: u32) {
    let mut look = held(&LOOK);
    if let Some(f) = look.iter_mut().find(|f| f.server.url == server) {
        f.contexts.retain(|(name, _)| name != model);
        f.contexts.push((model.to_string(), u64::from(context)));
    }
}

// Asking.

/// A one shot question to the helper model over HTTP, for small jobs like
/// titles. Blocks, so call it off the UI thread. None at once while the
/// human has not let the helper jobs use a local model, see [`helpers`]:
/// a PC that happens to run a model server is not made to load one. None
/// too when no server is up, no suitable model, it timed out or answered
/// nonsense; the caller then falls back. It needs no watcher: where none
/// runs it looks for itself, and says None within about a second when
/// nothing is up.
pub fn ask(system: &str, prompt: &str, longest: Duration) -> Option<String> {
    match helpers() {
        true => ask_private(system, prompt, longest),
        false => None,
    }
}

/// [`ask`] for words that must stay on this network, those of a session
/// on a local model: whatever [`helpers`] says. The human chose a local
/// model for that conversation, and the only other one to ask is Claude.
pub fn ask_private(system: &str, prompt: &str, longest: Duration) -> Option<String> {
    // A file that does not read names no helper, and a model a server
    // has loaded can still answer.
    let saved = servers().unwrap_or_default();
    let on = helper_choice(&saved, &seen())?;
    let question = Question {
        system,
        prompt,
        max_tokens: HELPER_TOKENS,
        // A title needs no room, and a small context loads fastest.
        cold_context: None,
    };
    put(&on.server, &on.model, &question, longest).ok()
}

/// What is asked, and how much room the answer and the material get.
struct Question<'a> {
    system: &'a str,
    prompt: &'a str,
    max_tokens: u32,
    /// The context Ollama loads the model with when it is not loaded.
    /// None is its small default.
    cold_context: Option<u32>,
}

/// The same, on a named server and model, for a worker sized question.
/// `longest` bounds each step of the exchange, the wait for the answer
/// being the one that counts. On Ollama a model that is not loaded is
/// loaded with the context [`ready`] promises, as a session's would be.
pub fn ask_on(
    server: &str,
    model: &str,
    system: &str,
    prompt: &str,
    max_tokens: u32,
    longest: Duration,
) -> Result<String, String> {
    let question = Question {
        system,
        prompt,
        max_tokens,
        cold_context: Some(rules::DERIVED_CONTEXT),
    };
    put(server, model, &question, longest)
}

fn put(server: &str, model: &str, q: &Question, longest: Duration) -> Result<String, String> {
    let token = token_or_why(server)?;
    let token = token.as_deref();
    let ms = i32::try_from(longest.as_millis())
        .unwrap_or(i32::MAX)
        .max(1);
    if kind_of(server) == Kind::Ollama {
        if let Some(answer) = ask_ollama(server, model, q, token, ms) {
            return answer;
        }
    }
    let body = messages_body(model, q.system, q.prompt, q.max_tokens);
    let (status, reply) = send(
        "POST",
        server,
        rules::MESSAGES_PATH,
        Some(token.unwrap_or(rules::NO_TOKEN)),
        Some(&body),
        ms,
    )?;
    read_reply(status, &reply)
}

/// Ollama's own chat, for two things its Messages API cannot say: not to
/// think before a five word title, and which context to answer in.
/// Without the second Ollama loads the model again with its small
/// default, under a session that was running on it with more. So a
/// model that is loaded, as itself or as its copy, is asked under that
/// name with that context. None when what answers has no such path, a
/// proxy in front of something else.
fn ask_ollama(
    server: &str,
    model: &str,
    q: &Question,
    token: Option<&str>,
    ms: i32,
) -> Option<Result<String, String>> {
    let loaded = fetch(server, rules::CONTEXT_PATHS[0], token, PROBE_MS)
        .and_then(|ps| running_of(&ps, model));
    let (name, context) = match &loaded {
        Some(r) => (r.name.as_str(), Some(r.context)),
        None => (model, q.cold_context),
    };
    let body = chat_body(name, q.system, q.prompt, q.max_tokens, context);
    let (status, reply) = match send("POST", server, "/api/chat", token, Some(&body), ms) {
        Ok(answer) => answer,
        Err(why) => return Some(Err(why)),
    };
    match status {
        404 | 405 if !is_ollama_error(&reply) => None,
        _ => Some(read_reply(status, &reply)),
    }
}

/// Ollama answers 404 for a model it does not have too, in its own
/// words, which is not the path being missing.
fn is_ollama_error(body: &[u8]) -> bool {
    serde_json::from_slice::<Value>(body)
        .ok()
        .is_some_and(|v| v.get("error").is_some())
}

fn messages_body(model: &str, system: &str, prompt: &str, max_tokens: u32) -> Value {
    let mut body = json!({
        "model": model,
        "max_tokens": max_tokens,
        "messages": [{ "role": "user", "content": prompt }],
    });
    if !system.trim().is_empty() {
        body["system"] = json!(system);
    }
    body
}

fn chat_body(
    model: &str,
    system: &str,
    prompt: &str,
    max_tokens: u32,
    loaded_context: Option<u32>,
) -> Value {
    let mut messages = Vec::new();
    if !system.trim().is_empty() {
        messages.push(json!({ "role": "system", "content": system }));
    }
    messages.push(json!({ "role": "user", "content": prompt }));
    let mut body = json!({
        "model": model,
        "messages": messages,
        "stream": false,
        "think": false,
        "options": { "num_predict": max_tokens },
    });
    if let Some(n) = loaded_context {
        body["options"]["num_ctx"] = json!(n);
    }
    body
}

/// What a server said went wrong, short enough for a toast.
fn said(status: u32, body: &[u8]) -> String {
    let v: Value = serde_json::from_slice(body).unwrap_or_default();
    let why = v
        .pointer("/error/message")
        .or_else(|| v.get("error"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| String::from_utf8_lossy(body).chars().take(200).collect());
    format!("The server answered {status}: {}", why.trim())
}

/// The text of an answer, from Anthropic's Messages API (the text blocks,
/// never the thinking ones) or Ollama's chat.
fn read_reply(status: u32, body: &[u8]) -> Result<String, String> {
    if status != 200 {
        return Err(said(status, body));
    }
    let v: Value =
        serde_json::from_slice(body).map_err(|_| "The server's answer is not JSON.".to_string())?;
    let text = match v.get("content").and_then(Value::as_array) {
        Some(blocks) => blocks
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(""),
        None => v
            .pointer("/message/content")
            .and_then(Value::as_str)
            .ok_or("The server's answer holds no text.")?
            .to_string(),
    };
    let text = without_thinking(&text);
    match text.trim() {
        "" => Err("The model answered nothing.".into()),
        said => Ok(said.to_string()),
    }
}

/// `text` without what a model thought aloud in tags of its own. A
/// thought never closed was cut off by the token limit, and everything
/// after its start is thought.
fn without_thinking(text: &str) -> String {
    let mut out = text.to_string();
    for tag in ["think", "thinking"] {
        let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
        while let Some(start) = out.find(&open) {
            let end = out[start..]
                .find(&close)
                .map_or(out.len(), |i| start + i + close.len());
            out.replace_range(start..end, "");
        }
    }
    out
}

/// A model's size in billions of parameters, from a detail such as
/// "9.7B, no tools". None where the server does not say.
fn billions(detail: &str) -> Option<f64> {
    let size = detail.split(',').next()?.trim();
    let (number, scale) = match size.chars().last()?.to_ascii_uppercase() {
        'B' => (&size[..size.len() - 1], 1.0),
        'M' => (&size[..size.len() - 1], 0.001),
        _ => return None,
    };
    number.trim().parse::<f64>().ok().map(|n| n * scale)
}

/// The model a helper question goes to: the one the human named for it
/// while its server lists it, else the smallest model some server already
/// has loaded, else the smallest model there is when it is small and
/// fits the graphics card. A big model is never loaded for a title, and
/// one under [`LEAST_BILLIONS`] is never picked.
fn helper_choice(saved: &Servers, found: &[Found]) -> Option<Choice> {
    let named = saved.helper.as_ref().filter(|h| {
        found
            .iter()
            .any(|f| f.server.url == h.server && f.models.iter().any(|m| m.name == h.model))
    });
    if let Some(h) = named {
        return Some(h.clone());
    }
    let mut chat: Vec<(&Found, Model, f64)> = Vec::new();
    for f in found {
        for m in f.chat_models() {
            let size = billions(&m.detail).unwrap_or(f64::INFINITY);
            if size >= LEAST_BILLIONS {
                chat.push((f, m, size));
            }
        }
    }
    // Stable, so models of one size keep the order they are listed in.
    chat.sort_by(|a, b| a.2.total_cmp(&b.2));
    let pick = |(f, m, _): &(&Found, Model, f64)| Choice {
        server: f.server.url.clone(),
        model: m.name.clone(),
    };
    let loaded = chat
        .iter()
        .find(|(f, m, _)| f.context_of(&m.name).is_some());
    loaded
        .or_else(|| (chat.iter()).find(|(_, m, size)| *size <= SMALL_BILLIONS && !too_large(m)))
        .map(pick)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLLAMA: &str = rules::OLLAMA;
    const BOX: &str = "http://gpu-box:8000";

    fn model(name: &str, detail: &str) -> Model {
        Model {
            name: name.into(),
            detail: detail.into(),
            embedding: false,
        }
    }

    fn found(url: &str, models: &[(&str, &str)], loaded: &[(&str, u64)]) -> Found {
        Found {
            server: Server {
                url: url.into(),
                kind: Kind::guess(url),
                added_by_hand: false,
            },
            models: models.iter().map(|(n, d)| model(n, d)).collect(),
            contexts: loaded.iter().map(|(n, c)| (n.to_string(), *c)).collect(),
            answered_at: 1,
        }
    }

    fn choice(server: &str, model: &str) -> Choice {
        Choice {
            server: server.into(),
            model: model.into(),
        }
    }

    fn args(s: &[&str]) -> Vec<String> {
        s.iter().map(|a| a.to_string()).collect()
    }

    #[test]
    fn the_named_helper_answers_while_its_server_lists_it() {
        let saved = Servers {
            helper: Some(choice(OLLAMA, "big:31b")),
            ..Servers::default()
        };
        let up = [found(
            OLLAMA,
            &[("small:4b", "4.0B"), ("big:31b", "31.3B")],
            &[("small:4b", 4096)],
        )];
        assert_eq!(helper_choice(&saved, &up), Some(choice(OLLAMA, "big:31b")));
        // Gone from the list, or its server off: what is loaded answers.
        let gone = [found(
            OLLAMA,
            &[("small:4b", "4.0B")],
            &[("small:4b", 4096)],
        )];
        assert_eq!(
            helper_choice(&saved, &gone),
            Some(choice(OLLAMA, "small:4b"))
        );
        let elsewhere = [found(BOX, &[("m", "")], &[("m", 8192)])];
        assert_eq!(helper_choice(&saved, &elsewhere), Some(choice(BOX, "m")));
    }

    #[test]
    fn a_loaded_model_answers_before_one_that_must_load() {
        let up = [found(
            OLLAMA,
            &[("small:4b", "4.0B"), ("big:31b", "31.3B")],
            &[("big:31b", 65_536)],
        )];
        assert_eq!(
            helper_choice(&Servers::default(), &up),
            Some(choice(OLLAMA, "big:31b"))
        );
        let both = [found(
            OLLAMA,
            &[("big:31b", "31.3B"), ("small:4b", "4.0B")],
            &[("big:31b", 65_536), ("small:4b", 4096)],
        )];
        assert_eq!(
            helper_choice(&Servers::default(), &both),
            Some(choice(OLLAMA, "small:4b"))
        );
    }

    #[test]
    fn a_big_or_unsized_model_is_never_loaded_for_a_helper_question() {
        let none = Servers::default();
        let big = [found(OLLAMA, &[("big:31b", "31.3B"), ("odd", "")], &[])];
        assert_eq!(helper_choice(&none, &big), None);
        let small = [found(
            OLLAMA,
            &[("big:31b", "31.3B"), ("mid:8b", "8.0B"), ("tiny", "270M")],
            &[],
        )];
        assert_eq!(helper_choice(&none, &small), Some(choice(OLLAMA, "mid:8b")));
        assert_eq!(helper_choice(&none, &[]), None);
    }

    #[test]
    fn a_model_under_a_billion_parameters_is_never_picked_as_helper() {
        let none = Servers::default();
        let cold = [found(OLLAMA, &[("tiny", "270M"), ("half", "0.5B")], &[])];
        assert_eq!(helper_choice(&none, &cold), None);
        // Loaded or not: its titles are worse than none.
        let loaded = [found(
            OLLAMA,
            &[("tiny", "270M"), ("one", "1.0B")],
            &[("tiny", 4096)],
        )];
        assert_eq!(helper_choice(&none, &loaded), Some(choice(OLLAMA, "one")));
        // The human's own word stands.
        let named = Servers {
            helper: Some(choice(OLLAMA, "tiny")),
            ..Servers::default()
        };
        assert_eq!(helper_choice(&named, &loaded), Some(choice(OLLAMA, "tiny")));
    }

    #[test]
    fn an_embedding_model_never_answers() {
        let mut f = found(OLLAMA, &[("embed", "0.1B"), ("chat", "4.0B")], &[]);
        f.models[0].embedding = true;
        f.contexts.push(("embed".into(), 2048));
        assert_eq!(
            helper_choice(&Servers::default(), &[f]),
            Some(choice(OLLAMA, "chat"))
        );
    }

    #[test]
    fn a_size_reads_from_the_detail() {
        assert_eq!(billions("9.7B"), Some(9.7));
        assert_eq!(billions("3.2B, no tools"), Some(3.2));
        assert_eq!(billions("268M, vision"), Some(0.268));
        assert_eq!(billions(""), None);
        assert_eq!(billions("no tools"), None);
        assert_eq!(billions("vision"), None);
    }

    #[test]
    fn a_messages_reply_gives_its_text_and_never_its_thinking() {
        let reply = br#"{"content":[
            {"type":"thinking","thinking":"The user wants a title."},
            {"type":"text","text":"<think>short</think> Fix the "},
            {"type":"text","text":"login test\n"}],"stop_reason":"end_turn"}"#;
        assert_eq!(read_reply(200, reply).unwrap(), "Fix the login test");
        let chat = br#"{"message":{"role":"assistant","content":" A title ","thinking":"hm"},"done":true}"#;
        assert_eq!(read_reply(200, chat).unwrap(), "A title");
    }

    #[test]
    fn nonsense_and_refusals_are_errors() {
        for (status, body) in [
            (200, &b"<html>"[..]),
            (200, b"{}"),
            (200, br#"{"content":[]}"#),
            (
                200,
                br#"{"content":[{"type":"thinking","thinking":"only"}]}"#,
            ),
            (
                200,
                br#"{"content":[{"type":"text","text":"<think>cut off"}]}"#,
            ),
            (200, br#"{"message":{"content":"  "}}"#),
            (404, br#"{"error":"model 'x' not found"}"#),
        ] {
            assert!(read_reply(status, body).is_err(), "{status}");
        }
        let anthropic = br#"{"type":"error","error":{"type":"x","message":"no such model"}}"#;
        assert_eq!(
            read_reply(400, anthropic).unwrap_err(),
            "The server answered 400: no such model"
        );
        assert_eq!(
            read_reply(404, br#"{"error":"model 'x' not found"}"#).unwrap_err(),
            "The server answered 404: model 'x' not found"
        );
        assert!(is_ollama_error(br#"{"error":"model 'x' not found"}"#));
        assert!(!is_ollama_error(b"404 page not found"));
    }

    #[test]
    fn thinking_in_tags_is_cut_out() {
        assert_eq!(without_thinking("<think>a</think>b<think>c</think>d"), "bd");
        assert_eq!(without_thinking("<thinking>a</thinking>b"), "b");
        assert_eq!(without_thinking("a<think>never closed"), "a");
        assert_eq!(without_thinking("plain"), "plain");
    }

    #[test]
    fn the_chat_question_keeps_the_loaded_context_and_does_not_think() {
        let body = chat_body("m", "sys", "hi", 60, Some(65_536));
        assert_eq!(body["think"], json!(false));
        assert_eq!(body["stream"], json!(false));
        assert_eq!(body["options"]["num_ctx"], json!(65_536));
        assert_eq!(body["options"]["num_predict"], json!(60));
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"][1]["content"], "hi");
        let cold = chat_body("m", " ", "hi", 60, None);
        assert!(cold["options"].get("num_ctx").is_none());
        assert_eq!(cold["messages"].as_array().unwrap().len(), 1);
        let messages = messages_body("m", "", "hi", 60);
        assert!(messages.get("system").is_none());
        assert_eq!(messages["max_tokens"], json!(60));
        assert_eq!(messages_body("m", "sys", "hi", 60)["system"], "sys");
    }

    #[test]
    fn a_launch_runs_the_model_asked_for_when_the_server_has_it() {
        let seen = found(OLLAMA, &[("a", ""), ("b", "")], &[]);
        let default = choice(OLLAMA, "b");
        let pick = |asked, default, seen| model_for(OLLAMA, asked, default, seen);
        assert_eq!(pick(Some("a"), Some(&default), Some(&seen)).unwrap(), "a");
        // One of Claude's names left in the arguments gives way.
        assert_eq!(
            pick(Some("opus"), Some(&default), Some(&seen)).unwrap(),
            "b"
        );
        assert_eq!(pick(Some("opus"), None, Some(&seen)).unwrap(), "a");
        assert_eq!(pick(None, Some(&default), Some(&seen)).unwrap(), "b");
        assert_eq!(pick(None, None, Some(&seen)).unwrap(), "a");
        // Another server's default says nothing here.
        let other = choice(BOX, "b");
        assert_eq!(pick(None, Some(&other), Some(&seen)).unwrap(), "a");
    }

    #[test]
    fn a_launch_on_a_server_that_is_off_keeps_what_it_can() {
        let default = choice(OLLAMA, "b");
        // With no list to hold it against, a session's own model stays.
        assert_eq!(
            model_for(OLLAMA, Some("mine"), Some(&default), None).unwrap(),
            "mine"
        );
        assert_eq!(
            model_for(OLLAMA, Some("opus"), Some(&default), None).unwrap(),
            "b"
        );
        assert_eq!(model_for(OLLAMA, Some("mine"), None, None).unwrap(), "mine");
        assert_eq!(model_for(OLLAMA, None, None, None), None);
        let empty = found(OLLAMA, &[], &[]);
        assert_eq!(model_for(OLLAMA, Some("opus"), None, Some(&empty)), None);
    }

    #[test]
    fn a_sessions_own_model_is_kept_when_the_server_no_longer_lists_it() {
        let seen = found(
            OLLAMA,
            &[
                ("tiny", "270M, no tools"),
                ("small:4b", "4.0B"),
                ("big:9b", "9.0B"),
            ],
            &[],
        );
        let default = choice(OLLAMA, "small:4b");
        let pick = |asked, default| model_for(OLLAMA, asked, default, Some(&seen));
        // Removed from the server: the CLI says so, nothing is swapped in.
        assert_eq!(pick(Some("gone:7b"), Some(&default)).unwrap(), "gone:7b");
        assert_eq!(pick(Some("gone:7b"), None).unwrap(), "gone:7b");
        // No model named: the saved choice, else the best that calls
        // tools, and never the first listed for being first.
        assert_eq!(pick(None, Some(&default)).unwrap(), "small:4b");
        assert_eq!(pick(None, None).unwrap(), "big:9b");
        assert_eq!(pick(Some("claude-fable-5-2"), None).unwrap(), "big:9b");
        let no_tools = found(OLLAMA, &[("tiny", "270M, no tools")], &[]);
        assert_eq!(model_for(OLLAMA, None, None, Some(&no_tools)), None);
    }

    #[test]
    fn an_embedding_model_is_not_what_a_launch_falls_to() {
        let mut seen = found(OLLAMA, &[("embed", ""), ("chat", "")], &[]);
        seen.models[0].embedding = true;
        assert_eq!(
            model_for(OLLAMA, Some("embed"), None, Some(&seen)).unwrap(),
            "chat"
        );
    }

    #[test]
    fn the_last_model_in_the_arguments_is_the_one_asked_for() {
        assert_eq!(
            asked_model(&args(&["--model", "a", "--model=b"])),
            Some("b")
        );
        assert_eq!(
            asked_model(&args(&["--model=a", "--model", "b"])),
            Some("b")
        );
        assert_eq!(asked_model(&args(&["--effort", "high"])), None);
        assert_eq!(asked_model(&args(&["--model=a", "--model"])), Some("a"));
        assert_eq!(asked_model(&args(&["--model", " "])), None);
        assert_eq!(asked_model(&args(&["--fallback-model", "a"])), None);
    }

    #[test]
    fn a_server_that_answers_is_listed_by_itself() {
        let saved = Servers {
            servers: vec![Server {
                url: BOX.into(),
                kind: Kind::Other,
                added_by_hand: true,
            }],
            ..Servers::default()
        };
        let after = settle(&saved, &[found(OLLAMA, &[], &[])]);
        assert_eq!(after.servers.len(), 2);
        assert_eq!(after.servers[0].url, BOX);
        assert_eq!(
            after.servers[1],
            Server {
                url: OLLAMA.into(),
                kind: Kind::Ollama,
                added_by_hand: false,
            }
        );
        // Looking again changes nothing, so nothing is written again.
        assert_eq!(settle(&after, &[found(OLLAMA, &[], &[])]), after);
    }

    #[test]
    fn a_found_server_goes_when_it_is_gone_unless_typed_or_chosen() {
        let listed = |default: Option<Choice>| Servers {
            servers: vec![
                Server {
                    url: BOX.into(),
                    kind: Kind::Other,
                    added_by_hand: true,
                },
                Server {
                    url: OLLAMA.into(),
                    kind: Kind::Ollama,
                    added_by_hand: false,
                },
            ],
            default,
            ..Servers::default()
        };
        let gone = settle(&listed(None), &[]);
        assert_eq!(gone.servers.len(), 1);
        assert_eq!(gone.servers[0].url, BOX);
        let chosen = listed(Some(choice(OLLAMA, "m")));
        assert_eq!(settle(&chosen, &[]), chosen);
    }

    #[test]
    fn a_server_is_the_kind_it_says_it_is() {
        let mut saved = Servers::default();
        saved.servers.push(Server {
            url: BOX.into(),
            kind: Kind::Other,
            added_by_hand: true,
        });
        let mut seen = found(BOX, &[], &[]);
        seen.server.kind = Kind::LmStudio;
        let after = settle(&saved, &[seen]);
        assert_eq!(after.servers[0].kind, Kind::LmStudio);
        assert!(after.servers[0].added_by_hand);

        let openai = br#"{"data":[{"id":"m","owned_by":"organization_owner"}]}"#;
        let llama = br#"{"data":[{"id":"m","owned_by":"llamacpp"}]}"#;
        let v0 = br#"{"data":[{"id":"m","state":"not-loaded"}]}"#;
        let props = br#"{"default_generation_settings":{"n_ctx":8192},"total_slots":1}"#;
        assert_eq!(kind_from(BOX, openai, Some(v0), None), Kind::LmStudio);
        assert_eq!(kind_from(BOX, llama, None, None), Kind::LlamaCpp);
        assert_eq!(kind_from(BOX, openai, None, Some(props)), Kind::LlamaCpp);
        assert_eq!(kind_from(BOX, openai, None, None), Kind::Other);
        assert_eq!(
            kind_from(BOX, openai, Some(br#"{"error":"nope"}"#), None),
            Kind::Other
        );
        assert_eq!(
            kind_from(rules::LM_STUDIO, openai, None, None),
            Kind::LmStudio
        );
    }

    #[test]
    fn a_look_vouches_only_for_what_the_human_typed_or_chose() {
        let server = |url: &str, added_by_hand| Server {
            url: url.into(),
            kind: Kind::Other,
            added_by_hand,
        };
        let saved = Servers {
            servers: vec![
                server(BOX, true),
                server(rules::LLAMA_CPP[0], false),
                server(rules::LM_STUDIO, false),
            ],
            default: Some(choice(rules::LM_STUDIO, "m")),
            ..Servers::default()
        };
        assert_eq!(
            targets(&saved),
            [
                (BOX.to_string(), true),
                (rules::LLAMA_CPP[0].to_string(), false),
                (rules::LM_STUDIO.to_string(), true),
                (OLLAMA.to_string(), false),
                (rules::LLAMA_CPP[1].to_string(), false),
            ]
        );
        assert!(targets(&Servers::default())
            .iter()
            .all(|(_, vouched)| !vouched));
    }

    #[test]
    fn an_address_that_was_no_model_server_is_left_alone_for_a_while() {
        let now = Instant::now();
        let quiet = [(rules::LLAMA_CPP[0].to_string(), now + QUIET_FOR)];
        assert!(!due(&quiet, rules::LLAMA_CPP[0], now));
        assert!(!due(&quiet, rules::LLAMA_CPP[0], now + QUIET_FOR / 2));
        assert!(due(&quiet, rules::LLAMA_CPP[0], now + QUIET_FOR));
        assert!(due(&quiet, OLLAMA, now));
        assert!(due(&[], OLLAMA, now));
        assert!(QUIET_FOR > 10 * EVERY);
    }

    #[test]
    fn what_a_model_can_do_is_kept_in_its_detail() {
        let caps = |s: &[&str]| args(s);
        let mut m = model("a", "9.7B");
        mark(&mut m, &caps(&["completion", "vision", "tools"]));
        assert_eq!(m.detail, "9.7B, vision");
        assert!(sees_images(&m) && calls_tools(&m) && !m.embedding);
        // Marking twice, or over what the core wrote, says it once.
        let mut m = model("b", "3.2B, no tools");
        mark(&mut m, &caps(&["completion"]));
        mark(&mut m, &caps(&["completion"]));
        assert_eq!(m.detail, "3.2B, no tools");
        assert!(!calls_tools(&m) && !sees_images(&m));
        let mut m = model("nomic", "");
        mark(&mut m, &caps(&["embedding"]));
        assert!(m.embedding);
        assert_eq!(m.detail, "no tools");
        assert!(calls_tools(&model("unknown", "")));
    }

    #[test]
    fn ollamas_list_says_what_each_model_can_do() {
        let tags = br#"{"models":[
            {"name":"a","capabilities":["completion","tools"]},
            {"name":"old"}]}"#;
        let said = listed_abilities(tags);
        assert_eq!(said.get("a"), Some(&args(&["completion", "tools"])));
        assert_eq!(said.get("old"), None);
        assert!(listed_abilities(b"not json").is_empty());
    }

    #[test]
    fn a_running_model_is_found_as_itself_or_as_its_copy() {
        let ps = br#"{"models":[
            {"name":"a:1-hd64k","model":"a:1-hd64k","context_length":65536},
            {"name":"b:1","context_length":4096},
            {"name":"c:1"}]}"#;
        let on = |name: &str, context| {
            Some(Running {
                name: name.into(),
                context,
            })
        };
        assert_eq!(running_of(ps, "a:1"), on("a:1-hd64k", 65_536));
        assert_eq!(running_of(ps, "a:1-hd64k"), on("a:1-hd64k", 65_536));
        assert_eq!(running_of(ps, "b:1"), on("b:1", 4096));
        assert_eq!(running_of(ps, "b:1-hd64k"), on("b:1", 4096));
        assert_eq!(running_of(ps, "c:1"), None);
        assert_eq!(running_of(ps, "gone"), None);
        assert_eq!(running_of(br#"{"models":[]}"#, "a:1"), None);
        assert_eq!(
            shown_contexts(vec![
                ("a:1-hd64k".into(), 65_536),
                ("a:1".into(), 4096),
                ("b:1".into(), 4096)
            ]),
            [("a:1".to_string(), 65_536), ("b:1".to_string(), 4096)]
        );
    }

    #[test]
    fn every_model_the_picker_offers_gets_its_copy_once() {
        let tags = br#"{"models":[
            {"name":"a:1","modified_at":"2026-05-29T06:41:24+02:00"},
            {"name":"a:1-hd64k","modified_at":"2026-12-29T12:00:00+01:00"},
            {"name":"b:1","modified_at":"2026-12-29T13:00:00+01:00"},
            {"name":"b:1-hd64k","modified_at":"2026-12-29T12:00:00+01:00"},
            {"name":"c:1","modified_at":"2026-05-29T06:41:24+02:00"},
            {"name":"nomic-embed-text:latest","capabilities":["embedding"]}]}"#;
        // b was pulled anew after its copy was made, c has none.
        assert_eq!(copies_to_make(tags, "a:1"), ["b:1", "c:1"]);
        assert_eq!(copies_to_make(tags, "c:1"), ["c:1", "b:1"]);
        // A model the list does not have is still tried, so Ollama says
        // why it cannot be run.
        assert_eq!(copies_to_make(tags, "gone:1"), ["gone:1", "b:1", "c:1"]);
        assert_eq!(copies_to_make(b"{}", "a:1"), ["a:1"]);
    }

    #[test]
    fn the_other_copies_come_later_the_ones_that_fit_first_and_not_all() {
        let names = |all: &[&str]| args(all);
        let slow = format!("31.3B, {}", rules::TOO_LARGE);
        let seen = found(
            OLLAMA,
            &[
                ("big:31b", &slow),
                ("a:1", "4.0B"),
                ("bad:1", ""),
                ("b:1", ""),
            ],
            &[],
        );
        let lacking = names(&["big:31b", "a:1", "bad:1", "b:1", "unseen:1"]);
        assert_eq!(
            later_copies(lacking.clone(), Some(&seen), &names(&["bad:1"])),
            ["a:1", "b:1", "unseen:1", "big:31b"]
        );
        // With no look to say what fits, in the order listed.
        assert_eq!(later_copies(lacking.clone(), None, &[]), lacking);
        let many: Vec<String> = (0..60).map(|i| format!("m{i}:1")).collect();
        let first = later_copies(many.clone(), None, &[]);
        assert_eq!(first.len(), LATER_COPIES);
        assert_eq!(first[..], many[..LATER_COPIES]);
        assert!(later_copies(Vec::new(), Some(&seen), &[]).is_empty());
    }

    #[test]
    fn the_picker_offers_only_models_whose_copy_is_there_or_coming() {
        let tags = br#"{"models":[
            {"name":"a:1"},
            {"name":"a:1-hd64k"},
            {"name":"b:1"},
            {"name":"c:1"},
            {"name":"d:1"},
            {"name":"nomic-embed-text:latest","capabilities":["embedding"]}]}"#;
        let later = args(&["c:1"]);
        assert_eq!(offered(tags, "b:1", &later), ["a:1", "b:1", "c:1"]);
        assert_eq!(offered(tags, "b:1", &[]), ["a:1", "b:1"]);
        let rows = || vec![model("a:1", ""), model("b:1", ""), model("d:1", "")];
        let names = |rows: Vec<Model>| rows.into_iter().map(|m| m.name).collect::<Vec<_>>();
        let ready = offered(tags, "b:1", &later);
        assert_eq!(
            names(rows_ready(rows(), Kind::Ollama, Some(&ready))),
            ["a:1", "b:1"]
        );
        // Before anything was made ready, and on servers without copies,
        // every model is a row.
        assert_eq!(names(rows_ready(rows(), Kind::Ollama, None)).len(), 3);
        assert_eq!(
            names(rows_ready(rows(), Kind::LmStudio, Some(&ready))).len(),
            3
        );
    }

    #[test]
    fn a_session_is_told_a_window_whatever_the_server_says() {
        assert_eq!(context_for(Kind::Ollama, None), 65_536);
        assert_eq!(context_for(Kind::Ollama, Some(4096)), 65_536);
        assert_eq!(context_for(Kind::LmStudio, Some(131_072)), 131_072);
        assert_eq!(context_for(Kind::LlamaCpp, None), 32_768);
        assert_eq!(context_for(Kind::Other, None), 32_768);
    }

    #[test]
    fn an_unwatched_job_runs_on_the_chosen_model_or_the_largest_with_tools() {
        let up = [
            found(
                OLLAMA,
                &[
                    ("small:4b", "4.2B, vision"),
                    ("big:31b", "31.3B"),
                    ("huge:70b", "70B, no tools"),
                    ("odd", ""),
                ],
                &[],
            ),
            found(BOX, &[("m", "120B")], &[]),
        ];
        let none = Servers::default();
        assert_eq!(best_of(&none, &up), Some(choice(OLLAMA, "big:31b")));
        let chosen = Servers {
            default: Some(choice(BOX, "m")),
            ..Servers::default()
        };
        assert_eq!(best_of(&chosen, &up), Some(choice(BOX, "m")));
        assert_eq!(best_of(&chosen, &[]), Some(choice(BOX, "m")));
        assert_eq!(best_of(&none, &[]), None);
        // A server with nothing to run is passed over for the next.
        let empty_first = [found(OLLAMA, &[("x", "no tools")], &[]), up[1].clone()];
        assert_eq!(best_of(&none, &empty_first), Some(choice(BOX, "m")));
        let unsized_only = [found(BOX, &[("p", ""), ("q", "")], &[])];
        assert_eq!(best_of(&none, &unsized_only), Some(choice(BOX, "p")));
    }

    #[test]
    fn an_unwatched_job_runs_on_the_largest_model_that_fits_the_card() {
        const SLOW: &str = rules::TOO_LARGE;
        let none = Servers::default();
        let big = format!("31.3B, {SLOW}");
        let huge = format!("70B, vision, {SLOW}");
        let up = [found(
            OLLAMA,
            &[
                ("small:4b", "4.2B"),
                ("big:31b", &big),
                ("mid:8b", "8.0B, vision"),
                ("twin:8b", "8.0B"),
                ("huge:70b", &huge),
            ],
            &[],
        )];
        assert_eq!(best_of(&none, &up), Some(choice(OLLAMA, "mid:8b")));
        // Nothing fits: the smallest, and never one that calls no tools.
        let tiny = format!("1.0B, no tools, {SLOW}");
        let slow = [found(
            OLLAMA,
            &[("huge:70b", &huge), ("big:31b", &big), ("tiny", &tiny)],
            &[],
        )];
        assert_eq!(best_of(&none, &slow), Some(choice(OLLAMA, "big:31b")));
        // The human's own choice stands, slow or not.
        let chosen = Servers {
            default: Some(choice(OLLAMA, "big:31b")),
            ..Servers::default()
        };
        assert_eq!(best_of(&chosen, &up), Some(choice(OLLAMA, "big:31b")));
    }

    #[test]
    fn a_model_too_large_for_the_card_says_so_in_its_detail() {
        let card = 12 << 30;
        let sizes = [
            ("fits:8b".to_string(), 9_608_350_718),
            ("big:31b".to_string(), 19_868_981_791),
            ("bare".to_string(), 40_000_000_000),
        ];
        let mut models = [
            model("fits:8b", "8.0B, vision"),
            model("big:31b", "31.3B, no tools"),
            model("bare", ""),
            model("unsized", "70B"),
        ];
        mark_fit(&mut models, &sizes, card);
        // Twice says it once.
        mark_fit(&mut models, &sizes, card);
        let details: Vec<&str> = models.iter().map(|m| m.detail.as_str()).collect();
        assert_eq!(
            details,
            [
                "8.0B, vision",
                "31.3B, no tools, larger than the graphics card, slow",
                "larger than the graphics card, slow",
                "70B",
            ]
        );
        assert!(too_large(&models[1]) && !calls_tools(&models[1]));
        assert!(!too_large(&models[0]) && !too_large(&models[3]));
        assert_eq!(billions(&models[1].detail), Some(31.3));
        // What it can do, marked after, keeps the warning.
        mark(&mut models[1], &args(&["completion", "tools"]));
        assert!(too_large(&models[1]) && calls_tools(&models[1]));
        // A card with room for everything marks nothing.
        let mut roomy = [model("big:31b", "31.3B")];
        mark_fit(&mut roomy, &sizes, 48 << 30);
        assert_eq!(roomy[0].detail, "31.3B");
    }

    #[test]
    fn a_model_too_large_for_the_card_is_not_loaded_for_a_helper_question() {
        let slow = format!("8.0B, {}", rules::TOO_LARGE);
        let cold = [found(
            OLLAMA,
            &[("mid:8b", &slow), ("next:9b", "9.0B")],
            &[],
        )];
        assert_eq!(
            helper_choice(&Servers::default(), &cold),
            Some(choice(OLLAMA, "next:9b"))
        );
        // Loaded already, it answers: asking it loads nothing.
        let loaded = [found(
            OLLAMA,
            &[("mid:8b", &slow), ("next:9b", "9.0B")],
            &[("mid:8b", 65_536)],
        )];
        assert_eq!(
            helper_choice(&Servers::default(), &loaded),
            Some(choice(OLLAMA, "mid:8b"))
        );
    }

    #[test]
    fn only_this_pcs_servers_are_held_against_its_card() {
        for here in [OLLAMA, "http://127.0.0.1:1234", "http://[::1]:8080"] {
            assert!(on_this_pc(here), "{here}");
        }
        for away in [BOX, "http://192.168.1.20:11434", "http://localhost.lan:80"] {
            assert!(!on_this_pc(away), "{away}");
        }
    }

    #[test]
    fn a_copy_whose_model_is_gone_is_cleared_away() {
        let tags = br#"{"models":[
            {"name":"a:1"},
            {"name":"a:1-hd64k"},
            {"name":"gone:1-hd64k"},
            {"name":"registry.lan:5000/team/m:latest-hd64k"},
            {"name":"mine-64k:latest"},
            {"name":"-hd64k"}]}"#;
        let made = args(&["a:1-hd64k", "gone:1-hd64k", "left:1-hd64k", "-hd64k"]);
        assert_eq!(orphans(tags, &made), ["gone:1-hd64k"]);
        // A model of the human's own that ends in the mark is not ours
        // to delete, whatever became of the model it is named after.
        assert!(orphans(tags, &[]).is_empty());
        assert!(orphans(b"{}", &made).is_empty());
        assert!(orphans(b"not json", &made).is_empty());
        // What the human removed is forgotten, and nothing while the
        // list does not read.
        assert_eq!(vanished(tags, &made), ["left:1-hd64k"]);
        assert!(vanished(b"not json", &made).is_empty());
    }

    #[test]
    fn a_choice_names_its_server_and_model() {
        assert!(named(&None).is_ok());
        assert!(named(&Some(choice(OLLAMA, "m"))).is_ok());
        assert!(named(&Some(choice(OLLAMA, " "))).is_err());
        assert!(named(&Some(choice("", "m"))).is_err());
    }

    /// Against the servers on this PC, read only: it lists what is there
    /// and loads nothing.
    #[test]
    #[ignore = "talks to the model servers on this PC"]
    fn looks_at_this_pc() {
        for url in [rules::OLLAMA, rules::LM_STUDIO, rules::LLAMA_CPP[0]] {
            let started = Instant::now();
            let seen = probe(url, None, QUICK_MS);
            println!("{url}: {:?} in {:?}", seen, started.elapsed());
        }
        let started = Instant::now();
        let all = seen();
        println!("{} up in {:?}", all.len(), started.elapsed());
    }

    /// The watcher's own looks at this PC, as the pickers read them: what
    /// answered must still be there after the next look. It writes the
    /// saved list, so it runs as the dev instance only.
    #[test]
    #[ignore = "talks to the model servers on this PC"]
    fn the_pickers_find_what_the_watcher_saw() {
        assert!(horadric_hooks::dev(), "set HORADRIC_DEV=1");
        for asked_for in [false, false, true] {
            look(asked_for);
            for f in super::found() {
                println!("{} {:?}", f.server.url, f.server.kind);
                for m in f.chat_models() {
                    println!("  {}: {}", m.name, m.detail);
                }
            }
            assert!(
                !super::found().is_empty(),
                "no model server is up on this PC"
            );
        }
    }

    /// What an unwatched job would run on with this PC's card and
    /// servers and no saved choice. Read only: it loads nothing.
    #[test]
    #[ignore = "talks to the model servers on this PC"]
    fn picks_for_this_pc() {
        println!("video memory: {:?}", video_memory());
        let up = seen();
        for f in &up {
            for m in f.chat_models() {
                println!("{} {}: {}", f.server.url, m.name, m.detail);
            }
        }
        println!("best: {:?}", best_of(&Servers::default(), &up));
        println!("helper: {:?}", helper_choice(&Servers::default(), &up));
    }

    /// Makes the copies on this PC's Ollama, which loads nothing and
    /// takes no room, and reads one back.
    #[test]
    #[ignore = "talks to the model servers on this PC"]
    fn readies_this_pcs_ollama() {
        let model = std::env::var("HORADRIC_TEST_MODEL").expect("HORADRIC_TEST_MODEL");
        let started = Instant::now();
        let context = ollama_ready(rules::OLLAMA, &model, None);
        println!("{context:?} in {:?}", started.elapsed());
        assert_eq!(context, Ok(rules::DERIVED_CONTEXT));
        let again = Instant::now();
        assert_eq!(ollama_ready(rules::OLLAMA, &model, None), context);
        println!("again in {:?}", again.elapsed());
        let seen = probe(rules::OLLAMA, None, QUICK_MS).unwrap();
        assert!(seen.models.iter().all(|m| !rules::is_derived(&m.name)));
        assert!(seen.models.iter().any(|m| m.name == model));
    }

    /// Asks a model named in `HORADRIC_TEST_MODEL` on this PC's Ollama.
    /// It loads that model when it is not loaded, so name a small one.
    #[test]
    #[ignore = "talks to the model servers on this PC"]
    fn asks_this_pcs_ollama() {
        let model = std::env::var("HORADRIC_TEST_MODEL").expect("HORADRIC_TEST_MODEL");
        let started = Instant::now();
        let question = Question {
            system: "Give a title of at most five words. Only the title.",
            prompt: "help me fix the flaky login test in our CI",
            max_tokens: HELPER_TOKENS,
            cold_context: None,
        };
        let answer = ask_ollama(rules::OLLAMA, &model, &question, None, 60_000);
        println!("{answer:?} in {:?}", started.elapsed());
        assert!(answer.unwrap().is_ok());
    }

    // Whole sessions: the `claude` on the path, started with what
    // `launch_for` gives, against this PC's Ollama. The project they run
    // in is named in `HORADRIC_E2E_PROJECT`, a throwaway repository whose
    // `src/config.py` says `RETRY_LIMIT = 7`.

    /// The longest one run may take, a cold load of the model included.
    const LONGEST: Duration = Duration::from_secs(240);

    /// Without the human's own hooks, plugins and MCP servers: their
    /// hooks would report these runs to the installed app as sessions.
    const ALONE: [&str; 3] = ["--setting-sources", "project,local", "--strict-mcp-config"];

    const READ_TASK: &str = "Read the file src/config.py and tell me the value of RETRY_LIMIT. \
        Answer with the number only.";
    const RECALL: &str = "Which file did I ask you to read, and which value did you report? \
        Answer in one line.";

    /// What one `claude -p` run printed.
    struct Turn {
        events: Vec<Value>,
        took: Duration,
        errors: String,
    }

    impl Turn {
        /// The last result: a run with a background agent prints two.
        fn result(&self) -> Option<&Value> {
            self.events.iter().rev().find(|e| e["type"] == "result")
        }

        /// A call that failed still says `subtype: success`, so the error
        /// mark is what counts.
        fn ok(&self) -> bool {
            self.result()
                .is_some_and(|r| r["subtype"] == "success" && r["is_error"] == false)
        }

        fn text(&self) -> String {
            let said = self.result().and_then(|r| r["result"].as_str());
            said.unwrap_or("").to_string()
        }

        fn session(&self) -> String {
            let id = self.result().and_then(|r| r["session_id"].as_str());
            id.unwrap_or("").to_string()
        }

        fn replies(&self) -> impl Iterator<Item = &Value> {
            let said = self.events.iter().filter(|e| e["type"] == "assistant");
            said.map(|e| &e["message"])
        }

        fn models(&self) -> Vec<String> {
            let mut all: Vec<String> = Vec::new();
            for name in self.replies().filter_map(|m| m["model"].as_str()) {
                if !all.iter().any(|known| known == name) {
                    all.push(name.to_string());
                }
            }
            all
        }

        fn tools(&self) -> Vec<String> {
            self.replies()
                .filter_map(|m| m["content"].as_array())
                .flatten()
                .filter(|b| b["type"] == "tool_use")
                .filter_map(|b| b["name"].as_str().map(str::to_string))
                .collect()
        }

        /// What a usage block says was read, fresh and from the cache.
        fn read_in(usage: &Value) -> u64 {
            [
                "input_tokens",
                "cache_read_input_tokens",
                "cache_creation_input_tokens",
            ]
            .iter()
            .filter_map(|k| usage[k].as_u64())
            .sum()
        }

        /// The prompt of the first request, as the server counted it.
        fn first_input(&self) -> u64 {
            self.replies()
                .map(|m| Self::read_in(&m["usage"]))
                .find(|n| *n > 0)
                .unwrap_or(0)
        }

        fn all_input(&self) -> u64 {
            self.result().map_or(0, |r| Self::read_in(&r["usage"]))
        }

        fn written(&self) -> u64 {
            let n = self
                .result()
                .and_then(|r| r["usage"]["output_tokens"].as_u64());
            n.unwrap_or(0)
        }

        fn say(&self, what: &str) {
            let r = self.result().cloned().unwrap_or_default();
            println!(
                "{what}: ok {} in {:?}, api {} ms, turns {}, models {:?}, tools {:?}, \
                 first input {}, all input {}, output {}, session {}\n  answer: {:?}",
                self.ok(),
                self.took,
                r["duration_api_ms"],
                r["num_turns"],
                self.models(),
                self.tools(),
                self.first_input(),
                self.all_input(),
                self.written(),
                self.session(),
                self.text(),
            );
            if !self.ok() {
                println!("  result: {r}\n  stderr: {}", self.errors.trim());
            }
        }
    }

    fn project() -> PathBuf {
        PathBuf::from(std::env::var("HORADRIC_E2E_PROJECT").expect("HORADRIC_E2E_PROJECT"))
    }

    fn test_model() -> String {
        std::env::var("HORADRIC_TEST_MODEL").unwrap_or_else(|_| "gemma4:latest".into())
    }

    /// Variables to try on the local side, as `A=1;B=2` in
    /// `HORADRIC_E2E_ENV`.
    fn tried_env() -> Vec<(String, String)> {
        let said = std::env::var("HORADRIC_E2E_ENV").unwrap_or_default();
        let pairs = said.split(';').filter_map(|p| p.split_once('='));
        pairs.map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    /// One prompt to `claude -p` in `project`, started as the app starts a
    /// session: the launch's arguments, its settings in a file, what it
    /// sets set and what it removes removed.
    fn turn(launch: &Launch, project: &std::path::Path, prompt: &str, more: &[&str]) -> Turn {
        use std::io::Read;
        use std::process::{Command, Stdio};
        static FILES: AtomicU64 = AtomicU64::new(0);
        let mut cmd = Command::new("claude");
        cmd.current_dir(project)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .args(&launch.args)
            .args(["-p", prompt, "--output-format", "stream-json", "--verbose"])
            .args(ALONE)
            .args(more);
        let settings = (!launch.settings.is_empty()).then(|| {
            let n = FILES.fetch_add(1, Ordering::SeqCst);
            let name = format!("horadric-e2e-{}-{n}.json", std::process::id());
            let path = std::env::temp_dir().join(name);
            std::fs::write(&path, Value::Object(launch.settings.clone()).to_string()).unwrap();
            path
        });
        if let Some(path) = &settings {
            cmd.arg("--settings").arg(path);
        }
        // The test may itself run under a session of Claude Code inside
        // Horadric, and a nested `claude` must be nobody's child.
        for (name, _) in std::env::vars_os() {
            let n = name.to_string_lossy();
            let parents = n.starts_with("CLAUDE") && n != "CLAUDE_CONFIG_DIR";
            if parents || n.starts_with("HORADRIC_") || n == "AI_AGENT" {
                cmd.env_remove(&name);
            }
        }
        for name in &launch.env_remove {
            cmd.env_remove(name);
        }
        cmd.envs(launch.env_set.iter().map(|(k, v)| (k, v)));
        if !launch.env_set.is_empty() {
            cmd.envs(tried_env());
        }
        let started = Instant::now();
        let mut child = cmd.spawn().expect("claude is on the path");
        let read = |mut pipe: Box<dyn Read + Send>| {
            std::thread::spawn(move || {
                let mut all = String::new();
                let _ = pipe.read_to_string(&mut all);
                all
            })
        };
        let out = read(Box::new(child.stdout.take().unwrap()));
        let err = read(Box::new(child.stderr.take().unwrap()));
        while child.try_wait().ok().flatten().is_none() {
            if started.elapsed() > LONGEST {
                let _ = child.kill();
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = child.wait();
        let took = started.elapsed();
        if let Some(path) = &settings {
            let _ = std::fs::remove_file(path);
        }
        let printed = out.join().unwrap_or_default();
        Turn {
            events: printed
                .lines()
                .filter_map(|l| serde_json::from_str(l).ok())
                .collect(),
            took,
            errors: err.join().unwrap_or_default(),
        }
    }

    fn on_ollama() -> Backend {
        Backend::Local {
            server: OLLAMA.into(),
        }
    }

    /// The launch of a session on `model`, after what the app does before
    /// one starts: a look, and the copies made.
    fn local_launch(model: &str) -> Launch {
        assert!(!seen().is_empty(), "no model server is up on this PC");
        assert_eq!(ready(OLLAMA, model), Ok(Some(rules::DERIVED_CONTEXT)));
        launch_for(&on_ollama(), &args(&["--model", model]))
    }

    /// `model`'s copy in Ollama's `/api/ps`, when it is loaded.
    fn loaded_copy(model: &str) -> Option<Value> {
        let ps: Value = serde_json::from_slice(&fetch(OLLAMA, "/api/ps", None, PROBE_MS)?).ok()?;
        let run = run_name(Kind::Ollama, model);
        let all = ps["models"].as_array()?;
        all.iter().find(|m| m["name"] == run.as_str()).cloned()
    }

    /// How fast the loaded copy writes, in tokens a second by Ollama's
    /// own count, asked in the context it is loaded with so nothing is
    /// loaded again.
    fn pace(model: &str) -> Option<f64> {
        let run = run_name(Kind::Ollama, model);
        let body = chat_body(
            &run,
            "",
            "Explain in about 150 words what a conveyor belt is.",
            300,
            Some(rules::DERIVED_CONTEXT),
        );
        let (_, reply) = send("POST", OLLAMA, "/api/chat", None, Some(&body), 120_000).ok()?;
        let v: Value = serde_json::from_slice(&reply).ok()?;
        let (count, nanos) = (v["eval_count"].as_f64()?, v["eval_duration"].as_f64()?);
        Some(count / (nanos / 1e9))
    }

    /// Whether an answer holds this number as a number of its own: "5.71"
    /// does not say 5.
    fn says(text: &str, number: f64) -> bool {
        text.split(|c: char| !c.is_ascii_digit() && c != '.')
            .filter_map(|word| word.trim_matches('.').parse::<f64>().ok())
            .any(|n| n == number)
    }

    /// A session reads a file with a tool on the copy with the large
    /// context, all of it on the graphics card, and its second turn
    /// remembers the first.
    #[test]
    #[ignore = "runs claude against this PC's Ollama, and loads a model"]
    fn a_session_on_this_pcs_ollama_reads_a_file_and_goes_on() {
        let (project, model) = (project(), test_model());
        let run = run_name(Kind::Ollama, &model);
        let launch = local_launch(&model);
        println!("launch args {:?}", launch.args);
        println!("launch removes {:?}", launch.env_remove);
        for (k, v) in &launch.env_set {
            println!("  {k}={v}");
        }
        println!("settings {}", Value::Object(launch.settings.clone()));
        println!(
            "with no model asked for: {:?}",
            launch_for(&on_ollama(), &[]).args
        );

        let first = turn(&launch, &project, READ_TASK, &[]);
        first.say("first turn");
        assert!(first.ok());
        assert_eq!(first.models(), std::slice::from_ref(&run));
        assert!(
            first.tools().iter().any(|t| t == "Read"),
            "no file was read"
        );
        assert!(first.text().contains('7'), "{}", first.text());
        let copy = loaded_copy(&model).expect("the copy is loaded");
        println!("loaded: {copy}");
        assert_eq!(copy["context_length"], json!(rules::DERIVED_CONTEXT));
        assert_eq!(
            copy["size"], copy["size_vram"],
            "not all on the graphics card"
        );
        // Ollama cuts a prompt longer than the context without a word,
        // and a cut prompt is counted as a few thousand tokens.
        assert!(first.first_input().max(first.all_input()) > 10_000);

        let second = turn(&launch, &project, RECALL, &["--resume", &first.session()]);
        second.say("second turn");
        assert!(second.ok());
        assert_eq!(second.models(), [run]);
        assert!(second.text().contains("config.py"), "{}", second.text());
        assert!(second.first_input().max(second.all_input()) > first.first_input());
    }

    /// A conversation started on a local model goes on at Claude, and one
    /// started at Claude goes on locally. Two small calls to Claude, so
    /// only with `HORADRIC_E2E_CLAUDE` set.
    #[test]
    #[ignore = "runs claude against this PC's Ollama and against Claude itself"]
    fn a_conversation_moves_between_claude_and_this_pcs_ollama() {
        std::env::var("HORADRIC_E2E_CLAUDE").expect("HORADRIC_E2E_CLAUDE, since this spends");
        let (project, model) = (project(), test_model());
        let local = local_launch(&model);
        let claude = launch_for(&Backend::Claude, &args(&["--model", "haiku"]));
        assert!(claude.env_set.is_empty() && claude.settings.is_empty());

        let here = turn(&local, &project, READ_TASK, &[]);
        here.say("local, first turn");
        let there = turn(&claude, &project, RECALL, &["--resume", &here.session()]);
        there.say("the same on Claude");
        let to_claude = here.ok() && there.ok() && there.text().contains("config.py");

        let there = turn(&claude, &project, READ_TASK, &[]);
        there.say("Claude, first turn");
        let here = turn(&local, &project, RECALL, &["--resume", &there.session()]);
        here.say("the same on local");
        let to_local = there.ok() && here.ok() && here.text().contains("config.py");

        println!("local to Claude: {to_claude}, Claude to local: {to_local}");
        assert!(to_claude && to_local);
    }

    /// A title from the helper, cold and then warm, and what an unwatched
    /// job would run on.
    #[test]
    #[ignore = "talks to the model servers on this PC, and loads a small model"]
    fn the_helper_writes_a_title_on_this_pc() {
        let about = "I have been chasing a flaky login test in our CI for two days. It passes \
            on my machine every time, but on the build agents it fails about one run in five, \
            always with a timeout while waiting for the session cookie. I suspect the fake \
            clock, since the failures started when we moved the token refresh to a timer.";
        println!(
            "helper: {:?}",
            helper_choice(&servers().unwrap_or_default(), &seen())
        );
        let mut last = None;
        for round in ["first", "again"] {
            let started = Instant::now();
            last = ask_private("You write short titles.", about, Duration::from_secs(20));
            println!("{round}: {last:?} in {:?}", started.elapsed());
        }
        println!("best choice: {:?}", best_choice());
        assert!(last.is_some());
    }

    /// Which of the models named in `HORADRIC_TEST_MODELS` (commas
    /// between) do the file task, three tries each, and how fast.
    #[test]
    #[ignore = "runs claude against this PC's Ollama, and loads every model named"]
    fn the_models_here_are_tried_on_a_tool_task() {
        let project = project();
        let named = std::env::var("HORADRIC_TEST_MODELS")
            .unwrap_or_else(|_| "gemma4:latest,qwen3.5:4b,gemma4:e2b".into());
        // The second takes two files and a division: 2100 / 420.
        let tasks = [
            (READ_TASK, 7.0),
            (
                "How many seconds does a parcel 2100 mm long take to pass the scanner? Read \
                 the code under src to find out. End with the number.",
                5.0,
            ),
        ];
        let mut lines = Vec::new();
        for model in named.split(',').map(str::trim) {
            let launch = local_launch(model);
            for (i, (task, answer)) in tasks.iter().enumerate() {
                let mut passed = 0;
                let mut took = Vec::new();
                for round in 0..3 {
                    let t = turn(&launch, &project, task, &[]);
                    t.say(&format!("{model}, task {i}, try {round}"));
                    let read = t.tools().iter().any(|tool| tool == "Read");
                    passed += u32::from(t.ok() && read && says(&t.text(), *answer));
                    took.push(t.took.as_secs_f32());
                }
                lines.push(format!("{model} task {i}: {passed} of 3, seconds {took:?}"));
            }
            let fits = loaded_copy(model).map(|c| c["size"] == c["size_vram"]);
            lines.push(format!(
                "{model}: {:.0} tokens a second, all on the card: {fits:?}",
                pace(model).unwrap_or(0.0)
            ));
        }
        println!("{}", lines.join("\n"));
    }
}
