//! A minimal HTTP/1.1 server for nine purposes: accept `POST /horadric/hook`
//! from Claude Code, `POST /horadric/status` from its status line,
//! `POST /horadric/new` from `horadric new`, `POST /horadric/reload` from
//! `horadric reload`, `POST /horadric/tasks` from `horadric quest`,
//! `POST /horadric/browser`, `POST /horadric/recall` and
//! `POST /horadric/glow` from `horadric mcp` and `POST /horadric/know` from
//! Horadric's Claude mod. The browser, recall and the mod's are the ones
//! that wait for the app's answer, and so does a Claude Code prompt's
//! hook, which the memory answers with what it recalls on the prompt.
//!
//! Hand rolled on `std::net` because the whole protocol we need is a request
//! line, a handful of headers, a `Content-Length` body and a fixed reply. A
//! framework would be more code than this file.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use horadric_core::hireling_trace as trace;
use horadric_core::overlap::{self, Claims, Overlap};
use horadric_core::spend::uptake;
use horadric_core::{HookEvent, Limits, Status};
use serde_json::{json, Value};

use crate::{
    checkpoint, client, otel, pace, transcript, BOT_REQUEST_PATH, BROWSER_PATH, COMMAND_HEADER,
    GLOW_PATH, HEAVY_PATH, HOOK_PATH, KNOW_PATH, NEW_PATH, OWNER_HEADER, RECALL_PATH, RELOAD_PATH,
    SECRET_NAMES_PATH, SECRET_RUN_PATH, SECRET_SET_PATH, SESSION_HEADER, STATE_HEADER, STATUS_PATH,
    TASKS_PATH,
};

/// A hook event together with the Horadric session id from the header.
#[derive(Debug, Clone)]
pub struct Tagged {
    pub horadric_id: String,
    pub event: HookEvent,
    /// The account's limits, when the event brought them, as a status
    /// line's do.
    pub limits: Option<Limits>,
}

/// A request to start a session in a Horadric terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewSession {
    pub name: Option<String>,
    pub cwd: String,
    /// Passed to the agent as they are.
    pub args: Vec<String>,
}

impl NewSession {
    pub fn to_json(&self) -> String {
        json!({ "name": self.name, "cwd": self.cwd, "args": self.args }).to_string()
    }

    pub fn from_json(body: &[u8]) -> Option<Self> {
        let v: Value = serde_json::from_slice(body).ok()?;
        let cwd = v.get("cwd")?.as_str()?.to_string();
        let name = v.get("name").and_then(Value::as_str).map(str::to_string);
        let args = match v.get("args") {
            None | Some(Value::Null) => Vec::new(),
            Some(a) => a
                .as_array()?
                .iter()
                .map(|x| x.as_str().map(str::to_string))
                .collect::<Option<Vec<_>>>()?,
        };
        // An older `horadric new` could ask for another agent, which is
        // not started as Claude.
        match v.get("agent") {
            None | Some(Value::Null) => {}
            Some(a) if a.as_str()?.eq_ignore_ascii_case("claude") => {}
            Some(_) => return None,
        }
        Some(NewSession { name, cwd, args })
    }
}

/// A request to swap the running app for a new build and carry on with the
/// same sessions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reload {
    /// The `horadric.exe` to reload into. `horadricw.exe` sits beside it.
    pub exe: String,
    /// Skip waiting for sessions to finish their turn.
    pub now: bool,
}

impl Reload {
    pub fn to_json(&self) -> String {
        json!({ "exe": self.exe, "now": self.now }).to_string()
    }

    pub fn from_json(body: &[u8]) -> Option<Self> {
        let v: Value = serde_json::from_slice(body).ok()?;
        Some(Reload {
            exe: v.get("exe")?.as_str()?.to_string(),
            now: v.get("now").and_then(Value::as_bool).unwrap_or(false),
        })
    }
}

/// `horadric quest` changed the task list of the project in this folder.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TasksChanged {
    pub dir: String,
    /// The quest whose session Warriv answers, with `tell`.
    pub quest: Option<String>,
    /// What Warriv tells that quest's session, typed in between turns.
    pub tell: Option<String>,
    /// What a review found wrong with that quest, which sends it back.
    pub fix: Option<String>,
    /// A stone to cast, from `horadric runeword cast`.
    pub cast: Option<String>,
    /// What the quest just filed, `quest`, shares with others, for Warriv.
    pub overlap: Option<String>,
    /// The session that ran the command, so the app knows Warriv's own.
    pub by: Option<String>,
}

impl TasksChanged {
    pub fn to_json(&self) -> String {
        json!({
            "dir": self.dir,
            "quest": self.quest,
            "tell": self.tell,
            "fix": self.fix,
            "cast": self.cast,
            "overlap": self.overlap,
            "by": self.by,
        })
        .to_string()
    }

    pub fn from_json(body: &[u8]) -> Option<Self> {
        let v: Value = serde_json::from_slice(body).ok()?;
        let text = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
        Some(TasksChanged {
            dir: v.get("dir")?.as_str()?.to_string(),
            quest: text("quest"),
            tell: text("tell"),
            fix: text("fix"),
            cast: text("cast"),
            overlap: text("overlap"),
            by: text("by"),
        })
    }
}

/// An agent's call on its project's browser pane, from `horadric mcp`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserCall {
    /// The session that asked, whose project's page it is.
    pub session: String,
    /// What it asked, as `horadric mcp` wrote it.
    pub body: Value,
    pub reply: Reply,
}

/// Horadric's Claude mod asks what Horadric knows about its session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnowCall {
    pub session: String,
    /// The files it shares with other sessions, which only the listener
    /// knows, by session id.
    pub overlaps: Vec<Overlap>,
    pub reply: Reply,
}

/// A `lore_recall` from `horadric mcp`, for the app's memory. Any agent's
/// may ask, Horadric's session or not: the notes are the project's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecallCall {
    /// What was asked, as `horadric mcp` wrote it.
    pub body: Value,
    pub reply: Reply,
}

/// `horadric secret run`: a program the app is to start with secrets in its
/// environment. The values never leave the app; only the masked output and
/// the exit code come back, through [`SecretStream`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretRun {
    /// The session that asked, from its header. Empty means none, which
    /// the app refuses.
    pub session: String,
    /// The session's `HORADRIC_SECRET_KEY`, for the app to check.
    pub key: String,
    /// The secrets the program gets, by name.
    pub names: Vec<String>,
    /// Of those, the ones also written to its input, in order.
    pub stdin: Vec<String>,
    /// The program as typed. The app finds its full path on the session's
    /// `PATH` itself, never in `cwd`.
    pub program: String,
    pub args: Vec<String>,
    /// The folder the CLI ran in, where the program starts.
    pub cwd: String,
    pub out: SecretStream,
}

/// `horadric secret set`: a value to keep. Any terminal may ask, with or
/// without a session; the app asks the human before it keeps anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretSet {
    pub session: Option<String>,
    /// The session's `HORADRIC_SECRET_KEY`, empty without one. A call
    /// that names a session must prove it is that session's.
    pub key: String,
    /// The folder it was run in, which names the project.
    pub cwd: String,
    pub name: String,
    pub value: String,
    /// `"project"`, `"everywhere"` or `"identity:<slug>"`.
    pub owner: String,
    /// Answer `{"text": "..."}` (printed, optional) or `{"error": "..."}`.
    pub reply: Reply,
}

/// `horadric bot request`, from a session of a bot's task: a project to
/// register or a task to queue. Never one of [`Command`]: only a bot's
/// node takes it, on a channel of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotRequest {
    /// The asking session, from its header and proven by its token: the
    /// body never names who asks.
    pub session: String,
    /// What it asked, as `horadric bot request` wrote it.
    pub body: Value,
    /// Answer `{"ok": bool, "text": "..."}`.
    pub reply: Reply,
}

/// `horadric secret list`: the names a session may use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretNames {
    pub session: String,
    pub key: String,
    /// Answer `{"names": ["GITHUB_TOKEN", ...]}` or `{"error": "..."}`.
    pub reply: Reply,
}

impl SecretRun {
    /// Gives the stream back when the body is not one, to answer on.
    fn from_json(session: String, body: &[u8], out: TcpStream) -> Result<SecretRun, TcpStream> {
        match SecretRun::fields(body) {
            Some((key, names, stdin, program, args, cwd)) => Ok(SecretRun {
                session,
                key,
                names,
                stdin,
                program,
                args,
                cwd,
                out: SecretStream::new(out),
            }),
            None => Err(out),
        }
    }

    #[allow(clippy::type_complexity)]
    fn fields(
        body: &[u8],
    ) -> Option<(
        String,
        Vec<String>,
        Vec<String>,
        String,
        Vec<String>,
        String,
    )> {
        let v: Value = serde_json::from_slice(body).ok()?;
        let text = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
        let list = |k: &str| -> Option<Vec<String>> {
            match v.get(k) {
                None | Some(Value::Null) => Some(Vec::new()),
                Some(Value::Array(a)) => a.iter().map(|s| s.as_str().map(str::to_string)).collect(),
                Some(_) => None,
            }
        };
        Some((
            text("key").unwrap_or_default(),
            list("names")?,
            list("stdin")?,
            text("program")?,
            list("args")?,
            text("cwd")?,
        ))
    }
}

/// The connection a [`SecretRun`] answers on, handed to the app so the
/// listener thread is not held while the program runs. Clones share it, so
/// a thread for stdout and one for stderr can each write.
///
/// The wire, after an `HTTP/1.1 200 OK` head with no length (the body runs
/// to the close), is lines of one letter, a space and a value:
///
/// - `o <base64>`: bytes for stdout, already masked.
/// - `e <base64>`: bytes for stderr.
/// - `x <code>`: the program exited with this code. The last line.
/// - `! <message>`: refused or failed, said to the human. The last line.
///
/// A connection that closes with neither `x` nor `!` (the app dropped every
/// clone, or quit) is a failure to the CLI, never a hang.
#[derive(Clone)]
pub struct SecretStream {
    inner: Arc<Mutex<Option<StreamState>>>,
}

struct StreamState {
    stream: TcpStream,
    /// Whether the HTTP head went out, which waits for the first frame so
    /// the listener can still answer an error status before handing over.
    headed: bool,
}

/// Ends the body when the last clone goes, whoever else holds the socket.
/// The watch's copy of it was once one a program the app starts inherited,
/// so closing our handles alone left the CLI waiting for as long as that
/// program ran, and reset when it exited. [`own_copy`] keeps the copy from
/// children now, but a program started in the moment between the copy and
/// that call still gets it, so this stays.
impl Drop for StreamState {
    fn drop(&mut self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Write);
    }
}

/// A second handle to `stream` that no program started later inherits.
///
/// std makes every socket non inheritable, and asks the same of a clone,
/// but a clone is made by `WSASocketW` from the `WSADuplicateSocketW`
/// description of the first, and Windows ignores
/// `WSA_FLAG_NO_HANDLE_INHERIT` there: the handle comes back inheritable
/// (seen with `GetHandleInformation`, Rust 1.98, Windows 11). A child
/// then holds the connection open for as long as it lives.
fn own_copy(stream: &TcpStream) -> io::Result<TcpStream> {
    let copy = stream.try_clone()?;
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawSocket;
        // SAFETY: the handle is the open socket `copy` owns for the whole
        // call, and the call only changes a flag on it: it reads and
        // writes no memory of ours and takes no ownership.
        let handle = copy.as_raw_socket() as usize as *mut _;
        let cleared = unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
        if cleared == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(copy)
}

#[cfg(windows)]
const HANDLE_FLAG_INHERIT: u32 = 1;

// Declared by hand: one call does not earn this crate the `windows` crate,
// and kernel32 is linked into every Windows program already.
#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn SetHandleInformation(handle: *mut std::ffi::c_void, mask: u32, flags: u32) -> i32;
    #[cfg(test)]
    fn GetHandleInformation(handle: *mut std::ffi::c_void, flags: *mut u32) -> i32;
}

/// One line of the [`SecretStream`] wire, as the CLI reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    Out(Vec<u8>),
    Err(Vec<u8>),
    Exit(i32),
    Fail(String),
}

impl Frame {
    /// Reads one line, without its line end. None for a line no app sends.
    pub fn parse(line: &str) -> Option<Frame> {
        let (kind, value) = line.split_once(' ').unwrap_or((line, ""));
        let bytes = || horadric_core::release::base64_decode(value);
        Some(match kind {
            "o" => Frame::Out(bytes()?),
            "e" => Frame::Err(bytes()?),
            "x" => Frame::Exit(value.trim().parse().ok()?),
            "!" => Frame::Fail(value.to_string()),
            _ => return None,
        })
    }
}

/// The most a stream line carries, so the CLI never holds a huge one.
const FRAME_BYTES: usize = 3 * 16 * 1024;

impl SecretStream {
    fn new(stream: TcpStream) -> SecretStream {
        // The program may say nothing for an hour, and a CLI that stops
        // reading has gone, which the write learns as a reset.
        let _ = stream.set_write_timeout(None);
        SecretStream {
            inner: Arc::new(Mutex::new(Some(StreamState {
                stream,
                headed: false,
            }))),
        }
    }

    /// Writes the program's stdout, masked by the caller.
    pub fn out(&mut self, b: &[u8]) -> io::Result<()> {
        for piece in b.chunks(FRAME_BYTES) {
            self.line(&format!(
                "o {}\n",
                horadric_core::release::base64_encode(piece)
            ))?;
        }
        Ok(())
    }

    /// Writes the program's stderr, masked by the caller.
    pub fn err(&mut self, b: &[u8]) -> io::Result<()> {
        for piece in b.chunks(FRAME_BYTES) {
            self.line(&format!(
                "e {}\n",
                horadric_core::release::base64_encode(piece)
            ))?;
        }
        Ok(())
    }

    /// Ends the run with the program's exit code. Clones still writing
    /// after this get an error.
    pub fn exit(self, code: i32) {
        let _ = self.line(&format!("x {code}\n"));
        self.close();
    }

    /// Ends the run with why it could not go on, one line for the human.
    pub fn fail(self, why: &str) {
        let why = why.replace(['\r', '\n'], " ");
        let _ = self.line(&format!("! {why}\n"));
        self.close();
    }

    fn line(&self, line: &str) -> io::Result<()> {
        let mut guard = self.inner.lock().map_err(|_| io::ErrorKind::BrokenPipe)?;
        let Some(state) = guard.as_mut() else {
            return Err(io::ErrorKind::BrokenPipe.into());
        };
        if !state.headed {
            (&state.stream).write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\n",
            )?;
            state.headed = true;
        }
        (&state.stream).write_all(line.as_bytes())
    }

    /// Sets `gone` once the CLI has left. It sends nothing after its
    /// request, so a read that ends or fails means it went away, which
    /// otherwise shows only when a write fails, and a program that prints
    /// nothing would run on for nobody. The watch holds the connection
    /// only weakly, and stops once the run is closed or dropped, so it
    /// never keeps a CLI waiting on a connection the app is done with.
    pub fn watch_gone(&self, gone: Arc<AtomicBool>) {
        let Some(mut peer) = self
            .inner
            .lock()
            .ok()
            .and_then(|g| g.as_ref().and_then(|s| own_copy(&s.stream).ok()))
        else {
            gone.store(true, Ordering::Relaxed);
            return;
        };
        let _ = peer.set_read_timeout(Some(Duration::from_millis(500)));
        let run = Arc::downgrade(&self.inner);
        thread::spawn(move || {
            let mut buf = [0u8; 256];
            loop {
                match peer.read(&mut buf) {
                    Ok(0) => break,
                    Ok(_) => {}
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                        ) =>
                    {
                        let open = run
                            .upgrade()
                            .is_some_and(|r| r.lock().is_ok_and(|s| s.is_some()));
                        if !open {
                            return;
                        }
                    }
                    Err(_) => break,
                }
            }
            gone.store(true, Ordering::Relaxed);
        });
    }

    fn close(self) {
        if let Ok(mut guard) = self.inner.lock() {
            *guard = None;
        }
    }
}

impl std::fmt::Debug for SecretStream {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("SecretStream")
    }
}

/// Like [`Reply`], not part of what was asked.
impl PartialEq for SecretStream {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for SecretStream {}

/// Where the app sends its answer, a JSON body. It is not part of what was
/// asked, so any two are equal.
#[derive(Debug, Clone)]
pub struct Reply {
    to: Sender<String>,
    /// Set when the caller stopped waiting.
    gone: Arc<AtomicBool>,
}

impl Reply {
    fn new() -> (Reply, Receiver<String>) {
        let (to, rx) = std::sync::mpsc::channel();
        let gone = Arc::new(AtomicBool::new(false));
        (Reply { to, gone }, rx)
    }

    pub fn send(&self, body: Value) {
        let _ = self.to.send(body.to_string());
    }

    /// Whether the caller still waits. One that gave up was told the call
    /// failed and may make it again, so a call not begun by then must not
    /// begin late: it would act twice.
    pub fn wanted(&self) -> bool {
        !self.gone.load(Ordering::Relaxed)
    }

    fn give_up(&self) {
        self.gone.store(true, Ordering::Relaxed);
    }
}

impl PartialEq for Reply {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for Reply {}

/// The longest an agent waits on its browser: a page that is slow to load,
/// or a script that runs long. A test's app may start a process before it
/// answers, which takes over a second on a busy CI runner.
const BROWSER_WAIT: Duration = Duration::from_secs(if cfg!(test) { 5 } else { 90 });

/// A `secret set` waits on the human confirming it on the tile.
const SECRET_SET_WAIT: Duration = Duration::from_secs(if cfg!(test) { 5 } else { 600 });

/// The mod asks again in a few seconds, so an app busy for longer than
/// this is not worth waiting on.
const KNOW_WAIT: Duration = Duration::from_secs(2);

/// A bot request may check a remote and wait for its first copy.
pub const BOT_REQUEST_WAIT: Duration = Duration::from_secs(if cfg!(test) { 5 } else { 180 });

/// A recall waits on the model, which may be embedding notes it has not
/// seen. Past this the server answers by words itself.
const RECALL_WAIT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 10 });

/// A recall on a prompt holds the human's prompt up, and Claude Code
/// gives the hook five seconds in all: past this the prompt goes on
/// without it.
pub(crate) const PROMPT_WAIT: Duration = Duration::from_secs(3);

/// The same for a sentence said to the Hireling, which the human waits
/// on aloud. `claude` calls the model only once its hook is answered, so
/// all of this is silence: at 1.5 s it was 1.25 s of every reply (seen
/// 2026-12-22). A memory slower than this is not heard; the Hireling can
/// still ask it with lore_recall.
const HIRELING_PROMPT_WAIT: Duration = Duration::from_millis(400);

/// The most of a prompt a recall reads: a pasted log is not a question,
/// and its first lines say what it is about.
const PROMPT_CHARS: usize = 2000;

/// What the command line can ask the running app for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    New(NewSession),
    Reload(Reload),
    Tasks(TasksChanged),
    /// A session edited a file another session changed and has not
    /// committed, in the same working tree.
    Overlap(Overlap),
    Browser(BrowserCall),
    Know(KnowCall),
    Recall(RecallCall),
    SecretRun(SecretRun),
    SecretSet(SecretSet),
    SecretNames(SecretNames),
}

/// Header a request to a guarded listener carries its token in: a
/// session's for what a session posts, the node's for a command.
pub const TOKEN_HEADER: &str = "x-horadric-token";

/// Environment variable a session of a guarded node gets its token in.
/// Given through the environment and never on a command line, which every
/// local user can read.
pub const TOKEN_ENV: &str = "HORADRIC_HOOK_TOKEN";

/// The file in the state folder the node's secret is kept in, readable by
/// the node's own user alone.
pub const SECRET_FILE: &str = "hook-secret";

/// What a bot node asks of every request to its port, which other local
/// users and its own sessions can reach: a session's hooks carry the token
/// the node made for that session, so one session cannot speak for
/// another and nobody speaks for a session the node did not start; a
/// command carries the node's own token, which only the node's user can
/// read. The tokens are made from one secret, so nothing is kept per
/// session and a session whose host outlived the node is still known.
#[derive(Clone)]
pub struct Guard {
    secret: Vec<u8>,
}

impl Guard {
    /// None for a secret too short to be one.
    pub fn new(secret: Vec<u8>) -> Option<Guard> {
        (secret.len() >= 16).then_some(Guard { secret })
    }

    /// The guard of the secret kept in state folder `dir`.
    pub fn of_dir(dir: &std::path::Path) -> Option<Guard> {
        let text = std::fs::read_to_string(dir.join(SECRET_FILE)).ok()?;
        Guard::new(unhex(text.trim())?)
    }

    /// The token of session `id`, given to it in [`TOKEN_ENV`].
    pub fn session_token(&self, id: &str) -> String {
        hex(&horadric_core::webpush::hmac_sha256(
            &self.secret,
            format!("session:{id}").as_bytes(),
        ))
    }

    /// The token a command from the node's own user carries.
    pub fn command_token(&self) -> String {
        hex(&horadric_core::webpush::hmac_sha256(
            &self.secret,
            b"command",
        ))
    }

    /// Whether a request naming session `id` and carrying `token` comes
    /// from that session.
    pub fn session_ok(&self, id: &str, token: &str) -> bool {
        !id.is_empty() && same(token, &self.session_token(id))
    }

    pub fn command_ok(&self, token: &str) -> bool {
        same(token, &self.command_token())
    }
}

/// The command token of the node keeping its state here, for `horadric
/// new` run as the node's user. None where there is no guarded node.
pub fn command_token_here() -> Option<String> {
    Guard::of_dir(&crate::state_dir()?).map(|g| g.command_token())
}

/// Compared in time that does not depend on where they differ.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

/// Starts listening on 127.0.0.1 and forwards every tagged event on `tx`,
/// and every command on `commands` when there is an app to take them.
///
/// Runs on its own thread and never returns unless the socket fails. Requests
/// without a session header are answered 200 and dropped: that is a `claude`
/// running outside Horadric, and it must never be slowed down or shown an error.
/// Events owned by a Horadric on another port are passed on to it.
pub fn serve(port: u16, tx: Sender<Tagged>, commands: Option<Sender<Command>>) -> io::Result<()> {
    serve_guarded(port, tx, commands, None)
}

/// [`serve`], and with a [`Guard`] every request is held to it: what a
/// session posts must carry its token, a command the node's, and nothing
/// is passed on to another port. A request that fails it is refused, 403.
pub fn serve_guarded(
    port: u16,
    tx: Sender<Tagged>,
    commands: Option<Sender<Command>>,
    guard: Option<Guard>,
) -> io::Result<()> {
    serve_bot(port, tx, commands, guard, None)
}

/// [`serve_guarded`] for a bot, whose tasks' sessions may also ask it
/// for a project or a follow on task, handed on `requests`. Taken only
/// with a guard: without one no token says which session asks.
pub fn serve_bot(
    port: u16,
    tx: Sender<Tagged>,
    commands: Option<Sender<Command>>,
    guard: Option<Guard>,
    requests: Option<Sender<BotRequest>>,
) -> io::Result<()> {
    let listener = bind(port)?;
    let guard = guard.map(Arc::new);
    for stream in listener.incoming() {
        let stream = match stream {
            Ok(s) => s,
            Err(_) => continue,
        };
        let tx = tx.clone();
        let commands = commands.clone();
        let guard = guard.clone();
        let requests = requests.clone();
        thread::spawn(move || {
            // Claude Code waits for the hook to finish. A slow reply is a
            // slow agent, so every path here answers fast and gives up fast.
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
            let _ = handle(
                stream,
                port,
                &tx,
                commands.as_ref(),
                guard.as_deref(),
                requests.as_ref(),
            );
        });
    }
    Ok(())
}

/// Binds, retrying for a few seconds. After a reload the Horadric before
/// held the port until a moment ago.
fn bind(port: u16) -> io::Result<TcpListener> {
    let mut tries = 0;
    loop {
        match TcpListener::bind(("127.0.0.1", port)) {
            Ok(l) => return Ok(l),
            Err(e) if tries >= 50 => return Err(e),
            Err(_) => {
                tries += 1;
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

fn handle(
    stream: TcpStream,
    port: u16,
    tx: &Sender<Tagged>,
    commands: Option<&Sender<Command>>,
    guard: Option<&Guard>,
    requests: Option<&Sender<BotRequest>>,
) -> io::Result<()> {
    // Read through a borrow, never a `try_clone`: on Windows the clone is
    // an inheritable handle, so a git or a session the app starts meanwhile
    // keeps the connection open after the reply. The caller then waits on
    // it, or is reset when that child exits, though its call ran.
    let mut reader = BufReader::new(&stream);

    let Some(request_line) = read_capped(&mut reader)? else {
        return respond(&stream, "431 Request Header Fields Too Large");
    };
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");

    let mut content_length = 0usize;
    let mut horadric_id = String::new();
    let mut owner = None;
    let mut command = String::new();
    let mut state = String::new();
    let mut token = String::new();
    let mut from_browser = false;
    let mut foreign_host = false;
    let mut count = 0;
    loop {
        count += 1;
        if count > MAX_HEADERS {
            return respond(&stream, "431 Request Header Fields Too Large");
        }
        let Some(line) = read_capped(&mut reader)? else {
            return respond(&stream, "431 Request Header Fields Too Large");
        };
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            let name = name.trim().to_ascii_lowercase();
            let value = value.trim();
            match name.as_str() {
                "content-length" => content_length = value.parse().unwrap_or(0),
                n if n == SESSION_HEADER => horadric_id = value.to_string(),
                n if n == OWNER_HEADER => owner = value.parse::<u16>().ok(),
                n if n == COMMAND_HEADER => command = value.to_string(),
                n if n == STATE_HEADER => state = value.to_string(),
                n if n == TOKEN_HEADER => token = value.to_string(),
                "host" => foreign_host = !local_host(value, port),
                n if n == "origin" || n.starts_with("sec-fetch-") => from_browser = true,
                _ => {}
            }
        }
    }

    // Every path, hooks included: a page can post a hook with a no-cors
    // fetch that needs no preflight, and Claude Code, its exporter and
    // Horadric's own client never send an Origin. A Host that is not this
    // machine is a page whose name was rebound to 127.0.0.1.
    if from_browser || foreign_host {
        return respond(&stream, "403 Forbidden");
    }

    let paths = [
        HOOK_PATH,
        STATUS_PATH,
        NEW_PATH,
        RELOAD_PATH,
        TASKS_PATH,
        BROWSER_PATH,
        KNOW_PATH,
        GLOW_PATH,
        RECALL_PATH,
        HEAVY_PATH,
        SECRET_RUN_PATH,
        SECRET_SET_PATH,
        SECRET_NAMES_PATH,
        BOT_REQUEST_PATH,
        otel::LOGS_PATH,
        otel::METRICS_PATH,
    ];
    if method != "POST" || !paths.contains(&path) {
        return respond(&stream, "404 Not Found");
    }
    // A request names no session in its body, so only a token can say
    // which asks, and only a bot's port has tokens.
    if path == BOT_REQUEST_PATH && guard.is_none() {
        return respond(&stream, "403 Forbidden");
    }
    if let Some(guard) = guard {
        if !guarded(guard, path, &horadric_id, &token, &command, &state) {
            return respond(&stream, "403 Forbidden");
        }
        // Every session of a guarded node is its own: an owner header
        // would only send its events to another port.
        owner = None;
    }
    // A megabyte is far more than any hook payload. Anything bigger is not
    // Claude Code and is not worth reading.
    if content_length > 1 << 20 {
        return respond(&stream, "413 Payload Too Large");
    }

    let mut body = vec![0u8; content_length];
    reader.read_exact(&mut body)?;

    if path == STATUS_PATH {
        // Like a hook: answered at once, dropped without a session. Always
        // posted straight to the owner, so there is nothing to pass on.
        respond(&stream, "200 OK")?;
        if let (false, Some(status)) = (horadric_id.is_empty(), Status::from_json(&body)) {
            // The id lets the tile tell its own status line from one a
            // background session sends under its tag.
            let session_id = serde_json::from_slice::<serde_json::Value>(&body)
                .ok()
                .and_then(|v| v.get("session_id")?.as_str().map(str::to_string))
                .unwrap_or_default();
            let limits = Some(status.limits.clone()).filter(|l| !l.is_empty());
            let event = HookEvent {
                status: Some(status),
                session_id,
                ..HookEvent::synthetic(HookEvent::STATUS)
            };
            let _ = tx.send(Tagged {
                horadric_id,
                event,
                limits,
            });
        }
        return Ok(());
    }

    if path == otel::LOGS_PATH || path == otel::METRICS_PATH {
        if from_browser {
            return respond(&stream, "403 Forbidden");
        }
        // An empty object is a full success to an OTLP exporter.
        respond(&stream, "200 OK")?;
        if path == otel::LOGS_PATH && !horadric_id.is_empty() {
            spent(&horadric_id, &body, tx);
        }
        return Ok(());
    }

    if path == BOT_REQUEST_PATH {
        if command != "bot-request" {
            return respond(&stream, "403 Forbidden");
        }
        let Some(requests) = requests else {
            return respond(&stream, "503 Service Unavailable");
        };
        return bot_request(&stream, horadric_id, &body, requests);
    }

    if path == KNOW_PATH {
        // Read only, but what sessions are doing is not a web page's.
        if from_browser || horadric_id.is_empty() {
            return respond(&stream, "403 Forbidden");
        }
        let Some(commands) = commands else {
            return respond(&stream, "503 Service Unavailable");
        };
        return know(&stream, horadric_id, commands);
    }

    if path != HOOK_PATH {
        // Starting a process is the one thing a web page must never reach.
        let wanted = match path {
            NEW_PATH => "new",
            TASKS_PATH => "tasks",
            BROWSER_PATH => "browser",
            GLOW_PATH => "glow",
            RECALL_PATH => "recall",
            HEAVY_PATH => "heavy",
            SECRET_RUN_PATH => "secret-run",
            SECRET_SET_PATH => "secret-set",
            SECRET_NAMES_PATH => "secret-names",
            _ => "reload",
        };
        if from_browser || command != wanted {
            return respond(&stream, "403 Forbidden");
        }
        let ours = crate::state_header();
        if !crate::same_state(&ours, &state) {
            let why = crate::refusal(port, &ours, &state);
            return respond_with(
                &stream,
                "409 Conflict",
                &json!({ "error": why }).to_string(),
            );
        }
        if path == GLOW_PATH {
            return glow(&stream, horadric_id, &body, tx, HookEvent::GLOW);
        }
        if path == HEAVY_PATH {
            return glow(&stream, horadric_id, &body, tx, HookEvent::HEAVY);
        }
        let Some(commands) = commands else {
            return respond(&stream, "503 Service Unavailable");
        };
        if path == BROWSER_PATH {
            return browser(&stream, horadric_id, &body, commands);
        }
        if path == RECALL_PATH {
            return recall(&stream, &horadric_id, &body, commands);
        }
        if path == SECRET_SET_PATH {
            return secret_set(&stream, horadric_id, &body, commands);
        }
        if path == SECRET_NAMES_PATH {
            return secret_names(&stream, horadric_id, &body, commands);
        }
        if path == SECRET_RUN_PATH {
            // The reader borrows the stream, and nothing more is read.
            drop(reader);
            return secret_run(stream, horadric_id, &body, commands);
        }
        let request = match path {
            NEW_PATH => NewSession::from_json(&body).map(Command::New),
            TASKS_PATH => TasksChanged::from_json(&body).map(Command::Tasks),
            _ => Reload::from_json(&body).map(Command::Reload),
        };
        let Some(request) = request else {
            return respond(&stream, "400 Bad Request");
        };
        let _ = commands.send(request);
        return respond(&stream, "200 OK");
    }

    // Parsing is all that happens before the reply, which tells an agent
    // that just edited a file another session is still changing. A
    // prompt's reply waits for the memory instead, after the event is
    // handed on, so the tile turns to working at once.
    let parsed = HookEvent::from_json(&body).ok().and_then(sane);
    // The Hireling's sessions have no files to rewind: a checkpoint was
    // a wait before every one of their prompts (a git start in a folder
    // that is no repository). They do recall, on the human's own words.
    let hireling = parsed.as_ref().is_some_and(is_hireling);
    // A turn's checkpoint is taken before the agent hears back, so its
    // first edit cannot come before it. Only the app keeps them, and only
    // for sessions it holds: an event passed on is the owner's to keep.
    // Not where the sessions are another user's: a checkpoint runs git
    // over their folder as this one, under the attributes they wrote.
    let own_folders = !horadric_core::apart::on();
    if let (Some(event), Some(_), false, true, false) = (
        &parsed,
        commands,
        owner.is_some_and(|o| o != port),
        own_folders,
        hireling,
    ) {
        checkpoint::hear(&horadric_id, event);
    }
    let prompt = parsed
        .as_ref()
        .filter(|_| !horadric_id.is_empty())
        .and_then(|e| prompt_recall(&horadric_id, e, &body, hireling));
    let overlap = match &parsed {
        Some(event) => claims()
            .lock()
            .ok()
            .and_then(|mut c| c.hear(&horadric_id, event, SystemTime::now())),
        None => None,
    };
    let known = match (&overlap, &parsed, commands) {
        (None, Some(event), Some(commands)) => before_search(&horadric_id, event, commands),
        _ => None,
    };
    let wide = parsed
        .as_ref()
        .filter(|_| !horadric_id.is_empty())
        .and_then(|e| pace().lock().ok()?.hear(&horadric_id, e));
    let known = match (known, wide) {
        (Some(k), Some(w)) => Some(format!("{k}\n\n{w}")),
        (k, w) => k.or(w),
    };
    // A prompt is answered once, below; an overlap only comes of an edit,
    // and what the lore knows only before a search.
    match (&overlap, known, &prompt) {
        (_, _, Some(_)) => {}
        (Some(o), _, None) => {
            respond_with(&stream, "200 OK", &overlap::reply(&overlap::context(o)))?
        }
        (None, Some(text), None) => {
            respond_with(&stream, "200 OK", &overlap::reply_to("PreToolUse", &text))?
        }
        (None, None, None) => respond(&stream, "200 OK")?,
    }
    if let (Some(o), Some(commands)) = (overlap, commands) {
        let _ = commands.send(Command::Overlap(o));
    }

    // Untagged events are kept too: a background session whose daemon was
    // started outside Horadric has no tag, and the app asks Claude Code
    // whether a conversation is one of those before it shows anything.
    if let Some(owner) = owner.filter(|&o| o != port && !horadric_id.is_empty()) {
        // Without the owner header the other Horadric keeps it, so this can
        // not bounce back. Nobody listening there means the event is lost,
        // which is what it would be without the hop.
        let body = String::from_utf8_lossy(&body);
        let headers = [(SESSION_HEADER, horadric_id.as_str())];
        if prompt.is_none() {
            let _ = client::post(owner, HOOK_PATH, &headers, &body);
            return Ok(());
        }
        // The owner's memory answers its own session's prompt.
        let answer = client::ask(owner, HOOK_PATH, &headers, &body, PROMPT_WAIT)
            .ok()
            .filter(|(status, _)| *status == 200);
        return match answer {
            Some((_, reply)) => respond_with(&stream, "200 OK", &reply),
            None => respond(&stream, "200 OK"),
        };
    }
    if let Some(mut event) = parsed {
        if event.may_retitle() {
            event.title = transcript::title(&event.transcript_path);
            event.title = transcript::best_title(event.title.take(), &event.session_id);
        } else if event.may_peek_title() {
            event.title = transcript::tail_title(std::path::Path::new(&event.transcript_path));
            event.title = transcript::best_title(event.title.take(), &event.session_id);
        }
        let _ = tx.send(Tagged {
            horadric_id,
            event,
            limits: None,
        });
    }
    match (prompt, commands) {
        (Some(ask), Some(commands)) => {
            let wait = if hireling {
                HIRELING_PROMPT_WAIT
            } else {
                PROMPT_WAIT
            };
            let begun = Instant::now();
            let how = offer(&stream, ask, commands, wait)?;
            if hireling {
                recall_marked(begun.elapsed(), how);
            }
            Ok(())
        }
        (Some(_), None) => respond(&stream, "200 OK"),
        (None, _) => Ok(()),
    }
}

/// Whether a guarded listener takes a request to `path` from session `id`
/// (empty for none) carrying `token`, command header `command` and state
/// header `state`. What a session says of itself needs that session's
/// token. A new session needs the node's: only its user starts one. Any
/// other command needs the node's or a session's own, and the node's
/// comes with the state folder it is for, never with none.
pub fn guarded(
    guard: &Guard,
    path: &str,
    id: &str,
    token: &str,
    command: &str,
    state: &str,
) -> bool {
    let by_node = || {
        guard.command_ok(token)
            && !state.trim().is_empty()
            && crate::same_state(&crate::state_header(), state)
    };
    match path {
        HOOK_PATH
        | STATUS_PATH
        | KNOW_PATH
        | BOT_REQUEST_PATH
        | otel::LOGS_PATH
        | otel::METRICS_PATH => guard.session_ok(id, token),
        NEW_PATH => command == "new" && by_node(),
        _ => by_node() || guard.session_ok(id, token),
    }
}

/// The event as far as it may be believed, or None when it is no event of
/// Claude Code's. Its session id names files and its transcript is read,
/// so an id that is not a plain name is dropped and a transcript that is
/// not a local `.jsonl` is forgotten; everything after reads the paths
/// from here, the memory keeper and the folio's watch of a subagent's
/// transcript included.
fn sane(mut event: HookEvent) -> Option<HookEvent> {
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    if event.session_id.len() > 128 || !event.session_id.chars().all(plain) {
        return None;
    }
    if !event.transcript_path.is_empty() && transcript::trusted(&event.transcript_path).is_none() {
        event.transcript_path.clear();
    }
    if event
        .agent_transcript_path
        .as_deref()
        .is_some_and(|p| !p.is_empty() && transcript::trusted(p).is_none())
    {
        event.agent_transcript_path = None;
    }
    // Where the sessions are another user's, the path is theirs to name
    // and could lead to this user's own files: the memory would keep
    // them and recall them to the session. Their transcripts are in a
    // home this user cannot read anyway.
    if horadric_core::apart::on() {
        event.transcript_path.clear();
        event.agent_transcript_path = None;
    }
    Some(event)
}

/// Whether `event` is from one of the Hireling's sessions, by the folder
/// it runs in, the rule the app knows them by.
fn is_hireling(event: &HookEvent) -> bool {
    crate::state_dir().is_some_and(|d| horadric_core::hireling_talk::is_folder(&event.cwd, &d))
}

/// What the memory is asked on a Claude Code prompt of session
/// `horadric_id`, or None when `event` is no prompt worth a recall: a
/// slash command is an order to Claude Code, not a question. Claude Code
/// names the text `prompt`, which [`HookEvent`] does not read.
fn prompt_recall(
    horadric_id: &str,
    event: &HookEvent,
    body: &[u8],
    hireling: bool,
) -> Option<Value> {
    if event.hook_event_name != "UserPromptSubmit" {
        return None;
    }
    let raw: Value = serde_json::from_slice(body).ok()?;
    let text = raw.get("prompt")?.as_str()?.trim();
    // A Hireling prompt is mostly what was seen on the screen: only the
    // human's words in it are a question, and one without any (the doer's
    // task, its report) is none.
    let text = match hireling {
        true => horadric_core::hireling_talk::said_in(text)?,
        false => text,
    };
    // `/compact` is a command, `/src/a.rs is broken` a path.
    let first = text.split_whitespace().next().unwrap_or("");
    let command = first.starts_with('/') && !first[1..].contains('/');
    // A background task reporting back is the harness talking, not a question.
    if text.is_empty() || command || text.starts_with("<task-notification>") {
        return None;
    }
    let query: String = text.chars().take(PROMPT_CHARS).collect();
    Some(json!({
        "dir": event.cwd,
        "query": query,
        "prompt": true,
        "strong": true,
        "session": horadric_id,
        "agent_session": event.session_id,
    }))
}

/// Answers a prompt's hook with what the memory recalls on it, or with
/// nothing when it recalls nothing close or takes too long. Says which,
/// for the trace.
fn offer(
    stream: &TcpStream,
    ask: Value,
    commands: &Sender<Command>,
    wait: Duration,
) -> io::Result<&'static str> {
    let said = |k: &str| ask[k].as_str().unwrap_or("").to_string();
    let (session, conversation) = (said("session"), said("agent_session"));
    let (reply, rx) = Reply::new();
    let gone = Arc::clone(&reply.gone);
    let call = RecallCall { body: ask, reply };
    if commands.send(Command::Recall(call)).is_err() {
        return respond(stream, "200 OK").map(|()| "no memory");
    }
    let mut none = "nothing close";
    let text = match rx.recv_timeout(wait) {
        Ok(answer) => serde_json::from_str::<Value>(&answer)
            .ok()
            .and_then(|v| v.get("text")?.as_str().map(str::to_string))
            .unwrap_or_default(),
        Err(_) => {
            gone.store(true, Ordering::Relaxed);
            none = "too late";
            String::new()
        }
    };
    if text.is_empty() {
        return respond(stream, "200 OK").map(|()| none);
    }
    respond_with(
        stream,
        "200 OK",
        &overlap::reply_to("UserPromptSubmit", &text),
    )?;
    crate::given::keep(uptake::PROMPT, &session, &conversation, &text);
    Ok("recalled")
}

/// Marks in the talker's turn how long its prompt was held for a recall,
/// and what came of it: the time between `prompt.sent` and `claude.init`.
fn recall_marked(held: Duration, how: &str) {
    if let Some(dir) = crate::state_dir() {
        let turn = trace::rolling(&dir.join(horadric_core::hireling_talk::TURN_FILE));
        let ms = held.as_millis() as u64;
        trace::mark(&turn, trace::RECALL, Some(ms), how);
    }
}

/// The longest a search is held for what the lore knows. The tool waits on
/// it, so a memory that is busy is not worth waiting on.
const SEARCH_WAIT: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 1500 });

/// The most of the lore's answer put before an agent that only searched.
const SEARCH_CONTEXT: usize = 1200;

/// The name a Grep or Glob looks for, when it is a name: an identifier,
/// maybe with `::` or `.` in it, of at least three characters. A pattern
/// that is a real regex or a path wildcard says nothing the lore can match.
pub fn searched_name(tool: &str, input: &Value) -> Option<String> {
    let raw = match tool {
        "Grep" => input.get("pattern")?.as_str()?.to_string(),
        // `**/overlap*.rs` looks for `overlap`: the file's own name.
        "Glob" => {
            let file = input.get("pattern")?.as_str()?.rsplit(['/', '\\']).next()?;
            file.split('.').next()?.replace('*', "")
        }
        _ => return None,
    };
    let name = raw.trim().trim_start_matches("\\b").trim_end_matches("\\b");
    let name = name.trim_end_matches('(');
    let shaped = name.len() >= 3
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || "_:.-".contains(c))
        && name.chars().any(char::is_alphabetic);
    shaped.then(|| name.to_string())
}

/// Names a session was told about already, so a second search for one
/// brings nothing new.
fn told() -> &'static Mutex<std::collections::HashSet<(String, String)>> {
    static TOLD: OnceLock<Mutex<std::collections::HashSet<(String, String)>>> = OnceLock::new();
    TOLD.get_or_init(Default::default)
}

/// Before an agent greps or globs for a name, what the lore knows of it
/// (where it is defined, notes naming it), so the next search is not
/// needed. None when it knows nothing strong, or the memory was slow.
fn before_search(session: &str, event: &HookEvent, commands: &Sender<Command>) -> Option<String> {
    if event.hook_event_name != "PreToolUse" || event.cwd.is_empty() {
        return None;
    }
    let name = searched_name(event.tool_name.as_deref()?, event.tool_input.as_ref()?)?;
    if !told()
        .lock()
        .ok()?
        .insert((session.to_string(), name.to_lowercase()))
    {
        return None;
    }
    let (reply, rx) = Reply::new();
    let gone = Arc::clone(&reply.gone);
    let body = json!({ "dir": event.cwd, "query": name, "strong": true });
    commands
        .send(Command::Recall(RecallCall { body, reply }))
        .ok()?;
    let answer = rx.recv_timeout(SEARCH_WAIT).inspect_err(|_| {
        gone.store(true, Ordering::Relaxed);
    });
    let answer: Value = serde_json::from_str(&answer.ok()?).ok()?;
    let text = answer.get("text")?.as_str()?;
    if text.starts_with("Nothing matches") {
        return None;
    }
    let mut text: String = text.chars().take(SEARCH_CONTEXT).collect();
    if text.len() < answer["text"].as_str()?.len() {
        text.push_str(" ...");
    }
    crate::given::keep(uptake::SEARCH, session, &event.session_id, &text);
    Some(format!(
        "Horadric: the lore knows this of `{name}` already:\n{text}"
    ))
}

/// Hands news of a session that is not a hook to the app as Horadric's
/// own event `name`: what a lore tool showed it ([`HookEvent::GLOW`]) or
/// that its `horadric heavy` waits ([`HookEvent::HEAVY`]). Nothing waits
/// on it: it is news, not work.
fn glow(
    stream: &TcpStream,
    session: String,
    body: &[u8],
    tx: &Sender<Tagged>,
    name: &str,
) -> io::Result<()> {
    let Ok(input) = serde_json::from_slice::<Value>(body) else {
        return respond(stream, "400 Bad Request");
    };
    if session.is_empty() {
        return respond(stream, "400 Bad Request");
    }
    respond(stream, "200 OK")?;
    let event = HookEvent {
        tool_input: Some(input),
        ..HookEvent::synthetic(name)
    };
    let _ = tx.send(Tagged {
        horadric_id: session,
        event,
        limits: None,
    });
    Ok(())
}

/// Hands an agent's browser call to the app and answers with what the app
/// answers. Only a session's: the page is its project's.
fn browser(
    stream: &TcpStream,
    session: String,
    body: &[u8],
    commands: &Sender<Command>,
) -> io::Result<()> {
    let Ok(body) = serde_json::from_slice::<Value>(body) else {
        return respond(stream, "400 Bad Request");
    };
    if session.is_empty() {
        return respond(stream, "400 Bad Request");
    }
    let (reply, rx) = Reply::new();
    let call = BrowserCall {
        session,
        body,
        reply: reply.clone(),
    };
    if commands.send(Command::Browser(call)).is_err() {
        return respond(stream, "503 Service Unavailable");
    }
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    match rx.recv_timeout(BROWSER_WAIT) {
        Ok(answer) => respond_with(stream, "200 OK", &answer),
        Err(_) => {
            reply.give_up();
            respond(stream, "504 Gateway Timeout")
        }
    }
}

/// Hands a `secret run` to the app with the connection itself, which the
/// app answers on as the program runs. Only a session's: the key is
/// checked by the app, which knows the live ones.
fn secret_run(
    stream: TcpStream,
    session: String,
    body: &[u8],
    commands: &Sender<Command>,
) -> io::Result<()> {
    if session.is_empty() {
        return respond_with(
            &stream,
            "400 Bad Request",
            &json!({ "error": "this terminal was not started by Horadric, so it has no secrets" })
                .to_string(),
        );
    }
    let call = match SecretRun::from_json(session, body, stream) {
        Ok(call) => call,
        Err(stream) => return respond(&stream, "400 Bad Request"),
    };
    if let Err(std::sync::mpsc::SendError(Command::SecretRun(call))) =
        commands.send(Command::SecretRun(call))
    {
        call.out.fail("Horadric is not taking commands");
    }
    Ok(())
}

/// Hands a `secret set` to the app and answers with what it answers. The
/// human confirms first, so this waits long.
fn secret_set(
    stream: &TcpStream,
    session: String,
    body: &[u8],
    commands: &Sender<Command>,
) -> io::Result<()> {
    let Ok(v) = serde_json::from_slice::<Value>(body) else {
        return respond(stream, "400 Bad Request");
    };
    let text = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    let (Some(cwd), Some(name), Some(value)) = (text("cwd"), text("name"), text("value")) else {
        return respond(stream, "400 Bad Request");
    };
    let (reply, rx) = Reply::new();
    let call = SecretSet {
        session: Some(session).filter(|s| !s.is_empty()),
        key: text("key").unwrap_or_default(),
        cwd,
        name,
        value,
        owner: text("owner").unwrap_or_else(|| "project".into()),
        reply: reply.clone(),
    };
    wait_reply(
        stream,
        Command::SecretSet(call),
        reply,
        rx,
        SECRET_SET_WAIT,
        commands,
    )
}

/// Hands a `secret list` to the app and answers with what it answers.
fn secret_names(
    stream: &TcpStream,
    session: String,
    body: &[u8],
    commands: &Sender<Command>,
) -> io::Result<()> {
    let Ok(v) = serde_json::from_slice::<Value>(body) else {
        return respond(stream, "400 Bad Request");
    };
    let (reply, rx) = Reply::new();
    let call = SecretNames {
        session,
        key: v
            .get("key")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        reply: reply.clone(),
    };
    wait_reply(
        stream,
        Command::SecretNames(call),
        reply,
        rx,
        KNOW_WAIT * 5,
        commands,
    )
}

/// Hands a session's request to the bot and answers with what it answers.
fn bot_request(
    stream: &TcpStream,
    session: String,
    body: &[u8],
    requests: &Sender<BotRequest>,
) -> io::Result<()> {
    let Ok(body) = serde_json::from_slice::<Value>(body) else {
        return respond(stream, "400 Bad Request");
    };
    let (reply, rx) = Reply::new();
    let call = BotRequest {
        session,
        body,
        reply: reply.clone(),
    };
    if requests.send(call).is_err() {
        return respond(stream, "503 Service Unavailable");
    }
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    match rx.recv_timeout(BOT_REQUEST_WAIT) {
        Ok(answer) => respond_with(stream, "200 OK", &answer),
        Err(_) => {
            reply.give_up();
            respond(stream, "504 Gateway Timeout")
        }
    }
}

/// Sends a command carrying `reply` and answers the caller with what comes
/// back on `rx`, or a timeout.
fn wait_reply(
    stream: &TcpStream,
    command: Command,
    reply: Reply,
    rx: Receiver<String>,
    wait: Duration,
    commands: &Sender<Command>,
) -> io::Result<()> {
    if commands.send(command).is_err() {
        return respond(stream, "503 Service Unavailable");
    }
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    match rx.recv_timeout(wait) {
        Ok(answer) => respond_with(stream, "200 OK", &answer),
        Err(_) => {
            reply.give_up();
            respond(stream, "504 Gateway Timeout")
        }
    }
}

/// Hands a recall to the app and answers with what the app answers.
fn recall(
    stream: &TcpStream,
    session: &str,
    body: &[u8],
    commands: &Sender<Command>,
) -> io::Result<()> {
    let Ok(mut body) = serde_json::from_slice::<Value>(body) else {
        return respond(stream, "400 Bad Request");
    };
    // A session's recall is about itself, as its header (and on a guarded
    // listener its token) says, whatever its body names: one session must
    // not take the line another was handed.
    if !session.is_empty() && body.is_object() {
        body["session"] = json!(session);
    }
    let (reply, rx) = Reply::new();
    // The flag, not the reply, is kept: an app that drops the call
    // closes the reply, and the caller hears at once.
    let gone = Arc::clone(&reply.gone);
    if commands
        .send(Command::Recall(RecallCall { body, reply }))
        .is_err()
    {
        return respond(stream, "503 Service Unavailable");
    }
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    match rx.recv_timeout(RECALL_WAIT) {
        Ok(answer) => respond_with(stream, "200 OK", &answer),
        Err(_) => {
            // The server answers by words now; a recall still queued
            // behind others is not worth the memory's time.
            gone.store(true, Ordering::Relaxed);
            respond(stream, "504 Gateway Timeout")
        }
    }
}

/// Hands the mod's question to the app with the files its session shares,
/// and answers with what the app answers.
fn know(stream: &TcpStream, session: String, commands: &Sender<Command>) -> io::Result<()> {
    let overlaps = shared_files(&session);
    let (reply, rx) = Reply::new();
    let call = KnowCall {
        session,
        overlaps,
        reply,
    };
    if commands.send(Command::Know(call)).is_err() {
        return respond(stream, "503 Service Unavailable");
    }
    match rx.recv_timeout(KNOW_WAIT) {
        Ok(answer) => respond_with(stream, "200 OK", &answer),
        Err(_) => respond(stream, "504 Gateway Timeout"),
    }
}

/// The files `session` shares with other sessions, as `/horadric/know`
/// would answer. A Folio's band asks here, in the process that serves the
/// listener, rather than over the port.
pub fn shared_files(session: &str) -> Vec<Overlap> {
    claims()
        .lock()
        .map(|c| c.shared(session, SystemTime::now()))
        .unwrap_or_default()
}

/// Every session's turn as [`pace::Pace`] counts it.
fn pace() -> &'static Mutex<pace::Pace> {
    static PACE: OnceLock<Mutex<pace::Pace>> = OnceLock::new();
    PACE.get_or_init(Default::default)
}

/// Who changed which file, across every session this listener hears.
fn claims() -> &'static Mutex<Claims> {
    static CLAIMS: OnceLock<Mutex<Claims>> = OnceLock::new();
    CLAIMS.get_or_init(Default::default)
}

/// Passes on what an OTLP export says the session tagged `horadric_id`
/// spent, one event per conversation in it, which picks its tile as a
/// status line's id does.
fn spent(horadric_id: &str, body: &[u8], tx: &Sender<Tagged>) {
    let mut by: Vec<(String, Vec<horadric_core::usage::Spent>)> = Vec::new();
    for (session, s) in otel::api_requests(body) {
        match by.iter_mut().find(|(id, _)| *id == session) {
            Some((_, list)) => list.push(s),
            None => by.push((session, vec![s])),
        }
    }
    for (session_id, spent) in by {
        let event = HookEvent {
            session_id,
            spent,
            ..HookEvent::synthetic(HookEvent::SPENT)
        };
        let _ = tx.send(Tagged {
            horadric_id: horadric_id.to_string(),
            event,
            limits: None,
        });
    }
}

/// Longer than any header Claude Code or Horadric sends; a line past it is
/// not read on, so a client cannot make a thread hold megabytes.
const MAX_LINE: u64 = 8 * 1024;
const MAX_HEADERS: usize = 64;

/// One line of the head, or None when it runs past [`MAX_LINE`]. Empty at
/// the end of the stream.
fn read_capped(reader: &mut impl BufRead) -> io::Result<Option<String>> {
    let mut line = Vec::new();
    let read = reader.take(MAX_LINE).read_until(b'\n', &mut line)?;
    Ok((read < MAX_LINE as usize || line.ends_with(b"\n")).then(|| header_text(&line)))
}

/// A line of the head as text. Claude Code sends a header's value as
/// Latin-1, so a session named after a folder with an å sends one byte
/// that is not UTF-8. Read as UTF-8 only, the line failed, the connection
/// closed with no reply, and every hook of that session was lost.
fn header_text(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_string(),
        Err(_) => bytes.iter().map(|&b| char::from(b)).collect(),
    }
}

/// Whether a Host header names this machine on `port`. A bare address is
/// what Horadric's own client sends.
fn local_host(value: &str, port: u16) -> bool {
    let (name, at) = match value.rsplit_once(':') {
        Some((n, p)) if !n.is_empty() && !p.contains(']') => (n, Some(p)),
        _ => (value, None),
    };
    let named = ["127.0.0.1", "localhost", "[::1]"]
        .iter()
        .any(|h| name.eq_ignore_ascii_case(h));
    named && at.is_none_or(|p| p.parse::<u16>() == Ok(port))
}

fn respond(stream: &TcpStream, status: &str) -> io::Result<()> {
    respond_with(stream, status, "{}")
}

fn respond_with(mut stream: &TcpStream, status: &str, body: &str) -> io::Result<()> {
    let reply = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(reply.as_bytes())?;
    stream.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpStream;
    use std::sync::mpsc;

    #[test]
    fn a_search_for_a_name_is_a_name_and_a_regex_is_not() {
        let grep = |p: &str| searched_name("Grep", &json!({ "pattern": p }));
        let glob = |p: &str| searched_name("Glob", &json!({ "pattern": p }));
        assert_eq!(grep("overlap").as_deref(), Some("overlap"));
        assert_eq!(grep("\\bRecallCall\\b").as_deref(), Some("RecallCall"));
        assert_eq!(grep("fn recall(").as_deref(), None);
        assert_eq!(grep("a.*b|c"), None);
        assert_eq!(grep("ab"), None);
        assert_eq!(glob("crates/**/overlap*.rs").as_deref(), Some("overlap"));
        assert_eq!(glob("**/*.rs"), None);
        assert_eq!(
            searched_name("Read", &json!({ "pattern": "overlap" })),
            None
        );
    }

    #[test]
    fn a_search_brings_what_the_lore_knows_once() {
        let (tx, rx) = mpsc::channel();
        let app = thread::spawn(move || {
            if let Ok(Command::Recall(call)) = rx.recv_timeout(Duration::from_secs(2)) {
                assert_eq!(call.body["strong"], true);
                call.reply.send(json!({ "text": "Defined in a.rs" }));
            }
        });
        let event = HookEvent {
            session_id: "s".into(),
            hook_event_name: "PreToolUse".into(),
            cwd: "/p".into(),
            tool_name: Some("Grep".into()),
            tool_input: Some(json!({ "pattern": "UniqueSearchedName" })),
            ..Default::default()
        };
        let text = before_search("once", &event, &tx).unwrap();
        assert!(text.contains("Defined in a.rs"), "{text}");
        app.join().unwrap();
        assert!(before_search("once", &event, &tx).is_none());
    }

    fn post(port: u16, headers: &str, body: &str) -> String {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let req = format!(
            "POST {HOOK_PATH} HTTP/1.1\r\nHost: 127.0.0.1\r\n{headers}Content-Length: {}\r\n\r\n{body}",
            body.len()
        );
        s.write_all(req.as_bytes()).unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    }

    fn start() -> (u16, mpsc::Receiver<Tagged>) {
        // Bind to port 0 to find a free one, then hand it to serve().
        let probe = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || serve(port, tx, None));
        // Wait until it accepts.
        for _ in 0..50 {
            if TcpStream::connect(("127.0.0.1", port)).is_ok() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        (port, rx)
    }

    #[test]
    fn tagged_post_is_forwarded() {
        let (port, rx) = start();
        let reply = post(
            port,
            "X-Horadric-Session: tile-7\r\n",
            r#"{"session_id":"c","hook_event_name":"Stop"}"#,
        );
        assert!(reply.starts_with("HTTP/1.1 200"));
        let got = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(got.horadric_id, "tile-7");
        assert_eq!(got.event.hook_event_name, "Stop");
    }

    #[test]
    fn a_header_is_read_as_utf8_or_else_as_latin1() {
        assert_eq!(header_text("stopårsager\r\n".as_bytes()), "stopårsager\r\n");
        assert_eq!(header_text(b"stop\xe5rsager\r\n"), "stopårsager\r\n");
        assert_eq!(header_text(b""), "");
    }

    #[test]
    fn a_session_with_an_a_ring_in_its_name_is_heard_however_it_is_spelled() {
        let (port, rx) = start();
        let body = r#"{"session_id":"c","hook_event_name":"Stop"}"#;
        let spellings: [&[u8]; 2] = [b"stop\xe5rsager-1", "stopårsager-1".as_bytes()];
        for name in spellings {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            let mut req =
                format!("POST {HOOK_PATH} HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Horadric-Session: ")
                    .into_bytes();
            req.extend_from_slice(name);
            req.extend_from_slice(
                format!("\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes(),
            );
            s.write_all(&req).unwrap();
            let mut out = String::new();
            s.read_to_string(&mut out).unwrap();
            assert!(
                out.starts_with("HTTP/1.1 200"),
                "no reply for {name:?}: {out:?}"
            );
            let got = rx.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(got.horadric_id, "stopårsager-1");
        }
    }

    #[test]
    fn a_hook_from_a_web_page_or_a_rebound_name_is_refused() {
        let (port, rx) = start();
        let body = r#"{"session_id":"c","hook_event_name":"Stop"}"#;
        for headers in [
            "X-Horadric-Session: t\r\nOrigin: https://a.b\r\n".to_string(),
            "X-Horadric-Session: t\r\nSec-Fetch-Mode: no-cors\r\n".to_string(),
        ] {
            assert!(post(port, &headers, body).starts_with("HTTP/1.1 403"));
        }
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let req = format!(
            "POST {HOOK_PATH} HTTP/1.1\r\nHost: evil.example:{port}\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        s.write_all(req.as_bytes()).unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        assert!(out.starts_with("HTTP/1.1 403"), "{out}");
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
    }

    #[test]
    fn only_this_machine_on_this_port_is_a_local_host() {
        assert!(local_host("127.0.0.1", 43117));
        assert!(local_host("127.0.0.1:43117", 43117));
        assert!(local_host("LocalHost:43117", 43117));
        assert!(local_host("[::1]:43117", 43117));
        assert!(local_host("[::1]", 43117));
        assert!(!local_host("127.0.0.1:43118", 43117));
        assert!(!local_host("evil.example:43117", 43117));
        assert!(!local_host("127.0.0.1.evil.example", 43117));
        assert!(!local_host("", 43117));
    }

    #[test]
    fn an_odd_session_id_is_dropped_and_a_foreign_transcript_forgotten() {
        let (port, rx) = start();
        post(
            port,
            "X-Horadric-Session: t\r\n",
            r#"{"session_id":"..\\x","hook_event_name":"Stop"}"#,
        );
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
        post(
            port,
            "X-Horadric-Session: t\r\n",
            r#"{"session_id":"c","hook_event_name":"Stop","transcript_path":"\\\\evil@80\\s\\t.jsonl"}"#,
        );
        let got = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(got.event.transcript_path, "");
        post(
            port,
            "X-Horadric-Session: t\r\n",
            r#"{"session_id":"c","hook_event_name":"SubagentStop","agent_transcript_path":"//evil/s/a.jsonl"}"#,
        );
        let got = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(got.event.agent_transcript_path, None);
    }

    #[test]
    fn an_endless_header_line_is_refused() {
        let (port, _rx) = start();
        let long = format!("X-Pad: {}\r\n", "a".repeat(MAX_LINE as usize));
        assert!(post(port, &long, "{}").starts_with("HTTP/1.1 431"));
    }

    #[test]
    fn an_edit_to_a_file_another_session_changed_is_answered_with_a_warning() {
        let (port, _rx) = start();
        let edit = r#"{"session_id":"c","hook_event_name":"PostToolUse","tool_name":"Edit",
            "tool_input":{"file_path":"C:/listener-test/shared.rs"}}"#;
        let first = post(port, "X-Horadric-Session: one\r\n", edit);
        assert!(first.ends_with("\r\n\r\n{}"), "{first}");
        let second = post(port, "X-Horadric-Session: two\r\n", edit);
        assert!(second.starts_with("HTTP/1.1 200"), "{second}");
        assert!(second.contains("additionalContext"), "{second}");
        assert!(second.contains("C:/listener-test/shared.rs"), "{second}");
    }

    #[test]
    fn event_owned_elsewhere_is_passed_on() {
        let (host, host_rx) = start();
        let (dev, dev_rx) = start();
        let reply = post(
            host,
            &format!("X-Horadric-Session: tile-9\r\nX-Horadric-Port: {dev}\r\n"),
            r#"{"session_id":"c","hook_event_name":"Stop"}"#,
        );
        assert!(reply.starts_with("HTTP/1.1 200"));
        let got = dev_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(got.horadric_id, "tile-9");
        assert_eq!(got.event.hook_event_name, "Stop");
        assert!(host_rx.recv_timeout(Duration::from_millis(200)).is_err());
    }

    #[test]
    fn event_owned_here_or_by_nobody_stays() {
        let (port, rx) = start();
        for owner in [format!("{port}"), String::new(), "junk".into()] {
            post(
                port,
                &format!("X-Horadric-Session: tile-1\r\nX-Horadric-Port: {owner}\r\n"),
                r#"{"session_id":"c","hook_event_name":"Stop"}"#,
            );
            assert_eq!(
                rx.recv_timeout(Duration::from_secs(2)).unwrap().horadric_id,
                "tile-1"
            );
        }
    }

    #[test]
    fn status_is_forwarded_as_an_event() {
        let (port, rx) = start();
        let body = r#"{"model":{"display_name":"Haiku"},"rate_limits":{"five_hour":{"used_percentage":9}}}"#;
        let reply = post_to(port, STATUS_PATH, "X-Horadric-Session: tile-3\r\n", body);
        assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
        let got = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(got.horadric_id, "tile-3");
        assert_eq!(got.event.hook_event_name, HookEvent::STATUS);
        let status = got.event.status.unwrap();
        assert_eq!(status.model.as_deref(), Some("Haiku"));
        assert_eq!(status.limits.five_hour.map(|l| l.used), Some(9.0));
        // Untagged, it is a status line outside Horadric.
        post_to(port, STATUS_PATH, "", body);
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
    }

    fn guard() -> Guard {
        Guard::new(b"a secret of sixteen bytes or more".to_vec()).unwrap()
    }

    #[test]
    fn a_guard_knows_each_session_by_its_own_token() {
        let g = guard();
        assert!(g.session_ok("s1", &g.session_token("s1")));
        // One session's token does not speak for another.
        assert!(!g.session_ok("s2", &g.session_token("s1")));
        assert!(!g.session_ok("", &g.session_token("")));
        assert!(!g.session_ok("s1", ""));
        // A session's token is no command's, nor the other way.
        assert!(!g.command_ok(&g.session_token("s1")));
        assert!(!g.session_ok("s1", &g.command_token()));
        assert!(Guard::new(b"short".to_vec()).is_none());
        assert_eq!(unhex(&hex(&[0, 1, 254])), Some(vec![0, 1, 254]));
        assert_eq!(unhex("0g"), None);
    }

    #[test]
    fn a_guard_holds_commands_to_the_nodes_token_and_its_state() {
        let g = guard();
        let ours = crate::state_header();
        let node = g.command_token();
        let s1 = g.session_token("s1");
        let ok = |path: &str, id: &str, token: &str, cmd: &str, state: &str| {
            guarded(&g, path, id, token, cmd, state)
        };
        assert!(ok(NEW_PATH, "", &node, "new", &ours));
        // No state, a session's token, or none at all: refused.
        assert!(!ok(NEW_PATH, "", &node, "new", ""));
        assert!(!ok(NEW_PATH, "s1", &s1, "new", &ours));
        assert!(!ok(NEW_PATH, "", "", "new", &ours));
        assert!(ok(HOOK_PATH, "s1", &s1, "", ""));
        assert!(!ok(HOOK_PATH, "s2", &s1, "", ""));
        assert!(!ok(HOOK_PATH, "s1", &node, "", &ours));
        // A session asks the lore with its own token.
        assert!(ok(RECALL_PATH, "s1", &s1, "recall", ""));
        assert!(!ok(RECALL_PATH, "", "", "recall", &ours));
    }

    #[test]
    fn a_guarded_listener_refuses_a_hook_without_its_sessions_token() {
        let probe = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);
        let (tx, rx) = mpsc::channel();
        let (new_tx, new_rx) = mpsc::channel();
        thread::spawn(move || serve_guarded(port, tx, Some(new_tx), Some(guard())));
        for _ in 0..50 {
            if TcpStream::connect(("127.0.0.1", port)).is_ok() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let stop = r#"{"session_id":"c","hook_event_name":"Stop"}"#;
        let forged = post(port, "X-Horadric-Session: s2\r\n", stop);
        assert!(forged.starts_with("HTTP/1.1 403"), "{forged}");
        let other = format!(
            "X-Horadric-Session: s2\r\nX-Horadric-Token: {}\r\n",
            guard().session_token("s1")
        );
        assert!(post(port, &other, stop).starts_with("HTTP/1.1 403"));
        assert!(post(port, "", stop).starts_with("HTTP/1.1 403"));
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
        let own = format!(
            "X-Horadric-Session: s2\r\nX-Horadric-Token: {}\r\n",
            guard().session_token("s2")
        );
        assert!(post(port, &own, stop).starts_with("HTTP/1.1 200"));
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap().horadric_id,
            "s2"
        );
        let body = r#"{"cwd":"/tmp"}"#;
        let refused = post_new(port, "X-Horadric-Command: new\r\n", body);
        assert!(refused.starts_with("HTTP/1.1 403"), "{refused}");
        let mut asked = format!(
            "X-Horadric-Command: new\r\nX-Horadric-Token: {}\r\n",
            guard().command_token()
        );
        let ours = crate::state_header();
        if !ours.is_empty() {
            asked.push_str(&format!("X-Horadric-State: {ours}\r\n"));
            assert!(post_new(port, &asked, body).starts_with("HTTP/1.1 200"));
            assert!(matches!(
                new_rx.recv_timeout(Duration::from_secs(2)),
                Ok(Command::New(_))
            ));
        }
    }

    #[test]
    fn a_bot_request_is_taken_only_with_the_asking_sessions_own_token() {
        let free = |guarded: bool| {
            let probe = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let port = probe.local_addr().unwrap().port();
            drop(probe);
            let (tx, _rx) = mpsc::channel();
            let (req_tx, req_rx) = mpsc::channel::<BotRequest>();
            let g = guarded.then(guard);
            thread::spawn(move || serve_bot(port, tx, None, g, Some(req_tx)));
            for _ in 0..50 {
                if TcpStream::connect(("127.0.0.1", port)).is_ok() {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            (port, req_rx)
        };
        let (port, req_rx) = free(true);
        let body = r#"{"kind":"task","prompt":"Now the same in the other repository"}"#;
        let ask = |headers: &str| post_to(port, BOT_REQUEST_PATH, headers, body);
        let token = |id: &str| guard().session_token(id);
        let cmd = "X-Horadric-Command: bot-request\r\n";
        // No token, another session's, the node's, or no command header.
        assert!(ask(&format!("{cmd}X-Horadric-Session: s1\r\n")).starts_with("HTTP/1.1 403"));
        let other = format!(
            "{cmd}X-Horadric-Session: s1\r\nX-Horadric-Token: {}\r\n",
            token("s2")
        );
        assert!(ask(&other).starts_with("HTTP/1.1 403"));
        let node = format!(
            "{cmd}X-Horadric-Session: s1\r\nX-Horadric-Token: {}\r\n",
            guard().command_token()
        );
        assert!(ask(&node).starts_with("HTTP/1.1 403"));
        let bare = format!(
            "X-Horadric-Session: s1\r\nX-Horadric-Token: {}\r\n",
            token("s1")
        );
        assert!(ask(&bare).starts_with("HTTP/1.1 403"));
        assert!(req_rx.recv_timeout(Duration::from_millis(200)).is_err());
        let answering = thread::spawn(move || {
            let call = req_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(call.session, "s1");
            assert_eq!(call.body["kind"], "task");
            call.reply.send(json!({"ok": true, "text": "queued"}));
        });
        let own = format!(
            "{cmd}X-Horadric-Session: s1\r\nX-Horadric-Token: {}\r\n",
            token("s1")
        );
        let got = ask(&own);
        answering.join().unwrap();
        assert!(got.starts_with("HTTP/1.1 200"), "{got}");
        assert!(got.ends_with(r#"{"ok":true,"text":"queued"}"#), "{got}");
        // A port with no guard knows no session's token, so takes none.
        let (port, _req_rx) = free(false);
        let own = format!(
            "{cmd}X-Horadric-Session: s1\r\nX-Horadric-Token: {}\r\n",
            token("s1")
        );
        let got = post_to(port, BOT_REQUEST_PATH, &own, body);
        assert!(got.starts_with("HTTP/1.1 403"), "{got}");
    }

    #[test]
    fn untagged_post_is_passed_on_without_a_tag() {
        let (port, rx) = start();
        let reply = post(port, "", r#"{"session_id":"c","hook_event_name":"Stop"}"#);
        assert!(reply.starts_with("HTTP/1.1 200"));
        let got = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(got.horadric_id, "");
        assert_eq!(got.event.session_id, "c");
    }

    fn start_with_new() -> (u16, mpsc::Receiver<Command>) {
        let probe = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);
        let (tx, _rx) = mpsc::channel();
        let (new_tx, new_rx) = mpsc::channel();
        thread::spawn(move || serve(port, tx, Some(new_tx)));
        for _ in 0..50 {
            if TcpStream::connect(("127.0.0.1", port)).is_ok() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        (port, new_rx)
    }

    fn post_new(port: u16, headers: &str, body: &str) -> String {
        post_to(port, NEW_PATH, headers, body)
    }

    fn post_to(port: u16, path: &str, headers: &str, body: &str) -> String {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let req = format!(
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n{headers}Content-Length: {}\r\n\r\n{body}",
            body.len()
        );
        s.write_all(req.as_bytes()).unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    }

    #[test]
    fn new_session_request_is_forwarded() {
        let (port, rx) = start_with_new();
        let want = NewSession {
            name: Some("fix-login".into()),
            cwd: "C:/dev/app".into(),
            args: vec!["--model".into(), "haiku".into()],
        };
        let reply = post_new(port, "X-Horadric-Command: new\r\n", &want.to_json());
        assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            Command::New(want)
        );
    }

    #[test]
    fn reload_request_is_forwarded() {
        let (port, rx) = start_with_new();
        let want = Reload {
            exe: "C:/dev/horadric/target/release/horadric.exe".into(),
            now: true,
        };
        let reply = post_to(
            port,
            RELOAD_PATH,
            "X-Horadric-Command: reload\r\n",
            &want.to_json(),
        );
        assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            Command::Reload(want)
        );
    }

    #[test]
    fn reload_needs_its_own_header_and_no_origin() {
        let (port, rx) = start_with_new();
        let body = r#"{"exe":"C:/x/horadric.exe"}"#;
        for headers in [
            "",
            "X-Horadric-Command: new\r\n",
            "X-Horadric-Command: reload\r\nOrigin: https://example.com\r\n",
        ] {
            let reply = post_to(port, RELOAD_PATH, headers, body);
            assert!(reply.starts_with("HTTP/1.1 403"), "{headers}: {reply}");
        }
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
    }

    #[test]
    fn a_changed_task_list_is_forwarded_with_its_own_header_only() {
        let (port, rx) = start_with_new();
        let want = TasksChanged {
            dir: "C:/dev/app".into(),
            quest: Some("Serve the API".into()),
            tell: Some("Use port 4100.".into()),
            fix: Some("No tests.".into()),
            cast: Some("Ship Local".into()),
            overlap: Some("Shares crates/api with Fix the API.".into()),
            by: Some("warriv-5".into()),
        };
        let json = want.to_json();
        let reply = post_to(port, TASKS_PATH, "X-Horadric-Command: new\r\n", &json);
        assert!(reply.starts_with("HTTP/1.1 403"), "{reply}");
        let reply = post_to(port, TASKS_PATH, "X-Horadric-Command: tasks\r\n", &json);
        assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            Command::Tasks(want)
        );
    }

    #[test]
    fn the_mod_is_answered_what_the_app_knows_of_its_session() {
        let (port, rx) = start_with_new();
        let app = thread::spawn(move || match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Command::Know(call)) => {
                assert_eq!(call.session, "tile-know");
                assert!(call.overlaps.is_empty());
                call.reply.send(json!({ "quest": "Serve the API" }));
            }
            other => panic!("{other:?}"),
        });
        let reply = post_to(port, KNOW_PATH, "X-Horadric-Session: tile-know\r\n", "{}");
        app.join().unwrap();
        assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
        assert!(reply.contains("Serve the API"), "{reply}");
    }

    #[test]
    fn the_mod_must_name_its_session_and_not_be_a_web_page() {
        let (port, rx) = start_with_new();
        for headers in [
            "",
            "X-Horadric-Session: tile-know\r\nOrigin: https://example.com\r\n",
        ] {
            let reply = post_to(port, KNOW_PATH, headers, "{}");
            assert!(reply.starts_with("HTTP/1.1 403"), "{headers}: {reply}");
        }
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
    }

    #[test]
    fn a_browser_call_is_answered_with_what_the_app_answers() {
        let (port, rx) = start_with_new();
        let app = thread::spawn(move || match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Command::Browser(call)) => {
                assert_eq!(call.session, "tile-2");
                assert_eq!(call.body["op"], "info");
                call.reply.send(json!({ "open": false }));
            }
            other => panic!("{other:?}"),
        });
        let headers = "X-Horadric-Command: browser\r\nX-Horadric-Session: tile-2\r\n";
        let reply = post_to(port, BROWSER_PATH, headers, r#"{"op":"info"}"#);
        app.join().unwrap();
        assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
        assert!(reply.ends_with(r#"{"open":false}"#), "{reply}");
    }

    fn secret_run_lines(port: u16, rx: mpsc::Receiver<Command>, drop_it: bool) -> Vec<String> {
        let app = thread::spawn(move || match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Command::SecretRun(call)) => {
                assert_eq!(call.session, "tile-s");
                assert_eq!((call.key.as_str(), call.program.as_str()), ("k", "gh"));
                assert_eq!(call.names, ["A", "B"]);
                assert_eq!(call.args, ["pr", "create"]);
                let mut out = call.out;
                // A watch must never hold the connection open itself.
                out.watch_gone(Arc::new(AtomicBool::new(false)));
                // Written after the listener thread is gone, from a clone.
                thread::sleep(Duration::from_millis(50));
                out.clone().err(b"warn").unwrap();
                out.out(b"[A]\n").unwrap();
                if !drop_it {
                    out.exit(7);
                }
            }
            other => panic!("{other:?}"),
        });
        let body = json!({
            "key": "k", "names": ["A", "B"], "program": "gh",
            "args": ["pr", "create"], "cwd": "C:/x",
        });
        let headers = [(COMMAND_HEADER, "secret-run"), (SESSION_HEADER, "tile-s")];
        let (status, reader) =
            client::open(port, SECRET_RUN_PATH, &headers, &body.to_string()).unwrap();
        app.join().unwrap();
        assert_eq!(status, 200);
        reader.lines().map(Result::unwrap).collect()
    }

    #[test]
    fn a_secret_run_notices_the_cli_leave() {
        let (port, rx) = start_with_new();
        let app = thread::spawn(move || match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Command::SecretRun(call)) => {
                let gone = Arc::new(AtomicBool::new(false));
                call.out.watch_gone(Arc::clone(&gone));
                let mut out = call.out;
                out.out(b"x").unwrap();
                let until = std::time::Instant::now() + Duration::from_secs(5);
                while !gone.load(Ordering::Relaxed) && std::time::Instant::now() < until {
                    thread::sleep(Duration::from_millis(20));
                }
                gone.load(Ordering::Relaxed)
            }
            other => panic!("{other:?}"),
        });
        let body =
            json!({ "key": "k", "names": ["A"], "program": "gh", "args": [], "cwd": "C:/x" });
        let headers = [(COMMAND_HEADER, "secret-run"), (SESSION_HEADER, "tile-s")];
        let (status, reader) =
            client::open(port, SECRET_RUN_PATH, &headers, &body.to_string()).unwrap();
        assert_eq!(status, 200);
        drop(reader);
        assert!(app.join().unwrap(), "the app never heard the CLI go");
    }

    #[test]
    fn a_secret_run_streams_its_output_and_exit_code() {
        let (port, rx) = start_with_new();
        let lines = secret_run_lines(port, rx, false);
        let frames: Vec<_> = lines.iter().map(|l| Frame::parse(l).unwrap()).collect();
        assert_eq!(
            frames,
            [
                Frame::Err(b"warn".to_vec()),
                Frame::Out(b"[A]\n".to_vec()),
                Frame::Exit(7)
            ]
        );
    }

    #[test]
    fn a_secret_run_the_app_drops_ends_without_an_exit_code() {
        let (port, rx) = start_with_new();
        let lines = secret_run_lines(port, rx, true);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines.iter().all(|l| !l.starts_with("x ")));
    }

    /// A run the app drops must end for the CLI at once, not when a
    /// program started during it exits, whether or not that program got
    /// a copy of the connection.
    #[cfg(windows)]
    #[test]
    fn a_dropped_secret_run_ends_though_a_child_holds_the_connection() {
        let (port, rx) = start_with_new();
        let app = thread::spawn(move || match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Command::SecretRun(call)) => {
                let mut out = call.out;
                out.watch_gone(Arc::new(AtomicBool::new(false)));
                let child = std::process::Command::new("ping")
                    .args(["-n", "6", "127.0.0.1"])
                    .stdout(std::process::Stdio::null())
                    .spawn()
                    .unwrap();
                out.out(b"[A]\n").unwrap();
                drop(out);
                (child, std::time::Instant::now())
            }
            other => panic!("{other:?}"),
        });
        let body =
            json!({ "key": "k", "names": ["A"], "program": "gh", "args": [], "cwd": "C:/x" });
        let headers = [(COMMAND_HEADER, "secret-run"), (SESSION_HEADER, "tile-s")];
        let (status, reader) =
            client::open(port, SECRET_RUN_PATH, &headers, &body.to_string()).unwrap();
        // Stops at the first error: a reset is given again on every read.
        let lines: io::Result<Vec<String>> = reader.lines().collect();
        let finished = std::time::Instant::now();
        let (mut child, dropped) = app.join().unwrap();
        let _ = child.kill();
        assert_eq!(status, 200);
        assert_eq!(lines.unwrap().len(), 1);
        let waited = finished.saturating_duration_since(dropped);
        assert!(waited < Duration::from_secs(2), "waited {waited:?}");
    }

    /// Nothing here shuts the write side down, so only the handles
    /// closing ends the connection: a child holding the copy would keep
    /// the caller waiting until it exits.
    #[cfg(windows)]
    #[test]
    fn a_copy_of_a_connection_is_not_inherited_by_a_child() {
        use std::os::windows::io::AsRawSocket;
        let inherited = |s: &TcpStream| {
            let mut flags = 0u32;
            // SAFETY: an open socket's handle, and a u32 of ours to fill.
            let ok =
                unsafe { GetHandleInformation(s.as_raw_socket() as usize as *mut _, &mut flags) };
            assert_ne!(ok, 0, "{}", io::Error::last_os_error());
            flags & HANDLE_FLAG_INHERIT != 0
        };
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut caller = TcpStream::connect(("127.0.0.1", port)).unwrap();
        caller
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let (accepted, _) = listener.accept().unwrap();
        assert!(!inherited(&accepted));
        // What own_copy is for: std's own clone is inherited. Should a
        // later std fix this, the call can go.
        assert!(inherited(&accepted.try_clone().unwrap()));
        let copy = own_copy(&accepted).unwrap();
        assert!(!inherited(&copy));

        let mut child = std::process::Command::new("ping")
            .args(["-n", "4", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        drop(copy);
        drop(accepted);
        let closed = std::time::Instant::now();
        let mut buf = [0u8; 8];
        let read = caller.read(&mut buf);
        let waited = closed.elapsed();
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(read.unwrap(), 0);
        assert!(waited < Duration::from_secs(2), "waited {waited:?}");
    }

    #[test]
    fn a_secret_run_needs_a_session_and_its_command_header() {
        let (port, rx) = start_with_new();
        let body = r#"{"program":"gh","cwd":"C:/x"}"#;
        let no_session = post_to(
            port,
            SECRET_RUN_PATH,
            "X-Horadric-Command: secret-run\r\n",
            body,
        );
        assert!(no_session.starts_with("HTTP/1.1 400"), "{no_session}");
        let no_command = post_to(port, SECRET_RUN_PATH, "X-Horadric-Session: s\r\n", body);
        assert!(no_command.starts_with("HTTP/1.1 403"), "{no_command}");
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
    }

    #[test]
    fn a_secret_set_is_answered_with_what_the_app_answers() {
        let (port, rx) = start_with_new();
        let app = thread::spawn(move || match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Command::SecretSet(call)) => {
                assert_eq!(call.session, None);
                assert_eq!((call.name.as_str(), call.value.as_str()), ("A", "v"));
                assert_eq!(call.owner, "everywhere");
                call.reply.send(json!({ "text": "kept" }));
            }
            other => panic!("{other:?}"),
        });
        let body = r#"{"cwd":"C:/x","name":"A","value":"v","owner":"everywhere"}"#;
        let reply = post_to(
            port,
            SECRET_SET_PATH,
            "X-Horadric-Command: secret-set\r\n",
            body,
        );
        app.join().unwrap();
        assert!(reply.ends_with(r#"{"text":"kept"}"#), "{reply}");
    }

    #[test]
    fn a_recall_is_answered_with_what_the_app_answers() {
        let (port, rx) = start_with_new();
        let app = thread::spawn(move || match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Command::Recall(call)) => {
                assert_eq!(call.body["query"], "reload");
                call.reply
                    .send(json!({ "text": "#1 (note, a minute ago)" }));
            }
            other => panic!("{other:?}"),
        });
        let reply = post_to(
            port,
            RECALL_PATH,
            "X-Horadric-Command: recall
",
            r#"{"query":"reload"}"#,
        );
        app.join().unwrap();
        assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
        assert!(
            reply.ends_with(r##"{"text":"#1 (note, a minute ago)"}"##),
            "{reply}"
        );
    }

    #[test]
    fn a_prompt_is_answered_with_what_the_memory_recalls_on_it() {
        let (port, rx) = start_with_new();
        let app = thread::spawn(move || match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Command::Recall(call)) => {
                assert_eq!(call.body["prompt"], true);
                assert_eq!(call.body["query"], "how does reload work?");
                assert_eq!(call.body["session"], "tile-3");
                assert_eq!(call.body["agent_session"], "c");
                assert_eq!(call.body["dir"], "C:/p");
                call.reply
                    .send(json!({ "text": "#1 (note, a minute ago)" }));
            }
            other => panic!("{other:?}"),
        });
        let reply = post(
            port,
            "X-Horadric-Session: tile-3\r\n",
            r#"{"session_id":"c","hook_event_name":"UserPromptSubmit","cwd":"C:/p",
                "prompt":"how does reload work?"}"#,
        );
        app.join().unwrap();
        assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
        let body: Value = serde_json::from_str(reply.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        let out = &body["hookSpecificOutput"];
        assert_eq!(out["hookEventName"], "UserPromptSubmit");
        assert_eq!(out["additionalContext"], "#1 (note, a minute ago)");
    }

    #[test]
    fn a_prompt_with_nothing_close_or_no_question_goes_on_bare() {
        let (port, rx) = start_with_new();
        let app = thread::spawn(move || {
            match rx.recv_timeout(Duration::from_secs(2)) {
                Ok(Command::Recall(call)) => call.reply.send(json!({ "text": "" })),
                other => panic!("{other:?}"),
            }
            rx
        });
        let prompt = |text: &str| {
            format!(
                r#"{{"session_id":"c","hook_event_name":"UserPromptSubmit","cwd":"C:/p","prompt":"{text}"}}"#
            )
        };
        let reply = post(port, "X-Horadric-Session: tile-3\r\n", &prompt("why?"));
        let rx = app.join().unwrap();
        assert!(reply.ends_with("\r\n\r\n{}"), "{reply}");
        // A slash command, or a claude Horadric did not start, is not asked
        // about at all.
        let reply = post(port, "X-Horadric-Session: tile-3\r\n", &prompt("/compact"));
        assert!(reply.ends_with("\r\n\r\n{}"), "{reply}");
        let reply = post(port, "", &prompt("why?"));
        assert!(reply.ends_with("\r\n\r\n{}"), "{reply}");
        let note = "<task-notification><status>completed</status></task-notification>";
        let reply = post(port, "X-Horadric-Session: tile-3\r\n", &prompt(note));
        assert!(reply.ends_with("\r\n\r\n{}"), "{reply}");
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
    }

    #[test]
    fn a_recall_needs_its_header_and_no_origin() {
        let (port, rx) = start_with_new();
        for headers in [
            "X-Horadric-Command: browser
",
            "X-Horadric-Command: recall
Origin: https://a.b
",
        ] {
            let reply = post_to(port, RECALL_PATH, headers, "{}");
            assert!(reply.starts_with("HTTP/1.1 403"), "{headers}: {reply}");
        }
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
    }

    /// The app starts gits and sessions while a call waits on it. None of
    /// them may hold the caller's connection open: the caller would wait
    /// past its answer, or be reset when the child exits, with its call
    /// done all the same.
    #[cfg(windows)]
    #[test]
    fn a_child_the_app_starts_meanwhile_does_not_hold_the_reply() {
        let (port, rx) = start_with_new();
        let app = thread::spawn(move || match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Command::Browser(call)) => {
                let child = std::process::Command::new("ping")
                    .args(["-n", "4", "127.0.0.1"])
                    .stdout(std::process::Stdio::null())
                    .spawn()
                    .unwrap();
                call.reply.send(json!({ "ok": true }));
                (child, std::time::Instant::now())
            }
            other => panic!("{other:?}"),
        });
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let body = r#"{"op":"info"}"#;
        let req = format!(
            "POST {BROWSER_PATH} HTTP/1.1\r\nX-Horadric-Command: browser\r\n\
             X-Horadric-Session: tile-2\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        s.write_all(req.as_bytes()).unwrap();
        let mut out = String::new();
        let read = s.read_to_string(&mut out);
        let finished = std::time::Instant::now();
        let (mut child, replied) = app.join().unwrap();
        let _ = child.kill();
        read.unwrap();
        assert!(out.ends_with(r#"{"ok":true}"#), "{out}");
        // Timed from the answer, not the request, since starting the child
        // alone can take a second on a busy runner.
        let waited = finished.saturating_duration_since(replied);
        assert!(waited < Duration::from_secs(2), "waited {waited:?}");
    }

    #[test]
    fn a_browser_call_given_up_on_is_no_longer_wanted() {
        let (port, rx) = start_with_new();
        let headers = "X-Horadric-Command: browser
X-Horadric-Session: tile-2
";
        let reply = post_to(port, BROWSER_PATH, headers, r#"{"op":"info"}"#);
        assert!(reply.starts_with("HTTP/1.1 504"), "{reply}");
        match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Command::Browser(call)) => assert!(!call.reply.wanted()),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_browser_call_needs_its_header_a_session_and_no_origin() {
        let (port, rx) = start_with_new();
        for headers in [
            "X-Horadric-Session: tile-2\r\n",
            "X-Horadric-Command: browser\r\n",
            "X-Horadric-Command: browser\r\nX-Horadric-Session: t\r\nOrigin: https://a.b\r\n",
        ] {
            let reply = post_to(port, BROWSER_PATH, headers, r#"{"op":"info"}"#);
            assert!(reply.starts_with("HTTP/1.1 4"), "{headers}: {reply}");
        }
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
    }

    #[test]
    fn a_glow_is_passed_on_as_an_event_of_its_session() {
        let (port, rx) = start();
        let body = r#"{"nodes":["note:3"],"touch":"recall"}"#;
        let headers = "X-Horadric-Command: glow
X-Horadric-Session: tile-g
";
        let reply = post_to(port, GLOW_PATH, headers, body);
        assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
        let t = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(t.horadric_id, "tile-g");
        assert_eq!(t.event.hook_event_name, HookEvent::GLOW);
        assert_eq!(t.event.tool_input.unwrap()["nodes"][0], "note:3");
    }

    #[test]
    fn a_glow_needs_its_header_a_session_and_no_origin() {
        let (port, rx) = start();
        for headers in [
            "X-Horadric-Session: tile-g
",
            "X-Horadric-Command: glow
",
            "X-Horadric-Command: glow
X-Horadric-Session: t
Origin: https://a.b
",
        ] {
            let reply = post_to(port, GLOW_PATH, headers, "{}");
            assert!(reply.starts_with("HTTP/1.1 4"), "{headers}: {reply}");
        }
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
    }

    #[test]
    fn a_task_list_change_from_an_older_build_still_reads() {
        let t = TasksChanged::from_json(br#"{"dir":"C:/dev/app"}"#).unwrap();
        assert_eq!((t.quest, t.tell), (None, None));
        // A tomb's report, from before the tombs were removed.
        let t = TasksChanged::from_json(br#"{"dir":"C:/dev/app","tomb":"a-1.x2.1","why":"x"}"#);
        assert_eq!(t.map(|t| t.dir).as_deref(), Some("C:/dev/app"));
    }

    #[test]
    fn reload_json_defaults_to_waiting() {
        let r = Reload::from_json(br#"{"exe":"C:/x/horadric.exe"}"#).unwrap();
        assert!(!r.now);
        assert_eq!(Reload::from_json(br#"{"now":true}"#), None);
    }

    #[test]
    fn new_session_needs_the_header_and_no_origin() {
        let (port, rx) = start_with_new();
        let body = r#"{"cwd":"C:/x"}"#;
        assert!(post_new(port, "", body).starts_with("HTTP/1.1 403"));
        let browser = "X-Horadric-Command: new\r\nOrigin: https://example.com\r\n";
        assert!(post_new(port, browser, body).starts_with("HTTP/1.1 403"));
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
    }

    #[test]
    fn a_command_from_another_state_folder_is_refused_with_the_owner_named() {
        let (port, rx) = start_with_new();
        let ours = crate::state_header();
        let body = r#"{"cwd":"C:/x"}"#;
        let from =
            |state: &str| format!("X-Horadric-Command: new\r\nX-Horadric-State: {state}\r\n");
        let reply = post_new(port, &from(&ours), body);
        assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
        assert!(rx.recv_timeout(Duration::from_secs(2)).is_ok());
        if ours.is_empty() {
            return;
        }
        let reply = post_new(port, &from(r"C:\elsewhere\Horadric-dev"), body);
        assert!(reply.starts_with("HTTP/1.1 409"), "{reply}");
        assert!(reply.contains(&format!("port {port}")), "{reply}");
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
    }

    #[test]
    fn new_session_without_the_app_is_unavailable() {
        let (port, _rx) = start();
        let reply = post_new(port, "X-Horadric-Command: new\r\n", r#"{"cwd":"C:/x"}"#);
        assert!(reply.starts_with("HTTP/1.1 503"), "{reply}");
    }

    #[test]
    fn new_session_json_tolerates_missing_optionals() {
        let n = NewSession::from_json(br#"{"cwd":"C:/x"}"#).unwrap();
        assert_eq!(n.name, None);
        assert!(n.args.is_empty());
        assert_eq!(NewSession::from_json(br#"{"name":"x"}"#), None);
        assert!(NewSession::from_json(br#"{"cwd":"C:/x","agent":"claude"}"#).is_some());
        assert_eq!(
            NewSession::from_json(br#"{"cwd":"C:/x","agent":"codex"}"#),
            None
        );
    }

    #[test]
    fn wrong_path_is_404() {
        let (port, _rx) = start();
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.write_all(b"GET /nope HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        assert!(out.starts_with("HTTP/1.1 404"));
    }
}
