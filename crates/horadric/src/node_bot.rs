//! The node's side of the bot (docs/plan/bot.md): what makes a `horadric
//! node` take tasks, run them as sessions and say how they went. Every
//! decision is `horadric_core::bot`'s. Here its ledger is kept on disk,
//! what was asked and what happened is fed to it, and the effects it
//! answers with are carried out: a worktree and a session, the human's
//! next words typed in, one branch pushed, a folder listed.
//!
//! A node is a bot only when told so, by the file `horadric node bot on`
//! writes in the state folder ([`switch`]).
//!
//! The ledger is written before anything it led to is done ([`Bot::turn`]),
//! so a node that dies in between finds at its next start what it was
//! about to do.
//!
//! Nothing here knows the node's own types: what the bot needs of the
//! machine it runs on is the [`Host`]. So all of it is built on every
//! platform and its tests run where it is written, with git for real;
//! only the Linux build uses it.

#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use horadric_core::bot::{
    self, Ask, Effect, Event, File, Kind, Ledger, Refused, SayAsk, StopAsk, Tasked, Tasks,
};
use horadric_core::session::RATE_LIMIT;
use horadric_core::worktree::{self, Worktree};
use horadric_core::{HookEvent, Phase, WaitReason};
use serde_json::{json, Value};

// The switch.

/// The file in the state folder that makes the node a bot. It holds the
/// bot's home.
pub const SWITCH_FILE: &str = "bot-on.json";

/// The folder in the user's home that is the bot's, unless `--home` says
/// another.
pub const HOME: &str = "me";

/// The bot's home when none was chosen.
pub fn default_home(user_home: &str) -> String {
    format!("{}/{HOME}", user_home.trim_end_matches('/'))
}

/// The bot's home if the node in state folder `dir` was told to be a bot,
/// None if not. A switch file that does not read still says on: its
/// human wrote it, and `fallback` is then the home.
pub fn switch(dir: &Path, fallback: &str) -> Option<String> {
    let text = fs::read_to_string(dir.join(SWITCH_FILE)).ok()?;
    let home = serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|v| v["home"].as_str().map(str::trim).map(str::to_string))
        .filter(|h| !h.is_empty());
    Some(home.unwrap_or_else(|| fallback.to_string()))
}

/// Turns the bot on, with `home`, or off with None. A running node reads
/// it at its next start.
pub fn set_switch(dir: &Path, home: Option<&str>) -> io::Result<()> {
    let path = dir.join(SWITCH_FILE);
    match home {
        Some(home) => {
            fs::create_dir_all(dir)?;
            fs::write(path, json!({ "home": home }).to_string())
        }
        None => match fs::remove_file(path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        },
    }
}

/// What `horadric node bot ...` asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Said {
    /// No word after `bot`: say whether it is on.
    Show,
    On { home: Option<String> },
    Off,
    Task(TaskArgs),
}

/// `horadric node bot task`: a task sent from a terminal on the node
/// itself, as a controller sends one.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TaskArgs {
    pub intent: Option<String>,
    pub project: Option<String>,
    pub model: Option<String>,
    pub prompt: String,
}

pub const BOT_USAGE: &str = "usage: horadric node bot [on [--home <path>] | off | \
     task [--project <path>] [--intent <id>] [--model <name>] <what to do>]";

/// Reads the words after `horadric node bot`.
pub fn command(args: &[String]) -> Result<Said, String> {
    let rest = args.get(1..).unwrap_or_default();
    match args.first().map(String::as_str) {
        None => Ok(Said::Show),
        Some("on") => {
            let (flags, words) = parse_flags(rest, &["--home"])?;
            if !words.is_empty() {
                return Err(BOT_USAGE.to_string());
            }
            Ok(Said::On {
                home: flags.into_iter().map(|(_, v)| v).next(),
            })
        }
        Some("off") if rest.is_empty() => Ok(Said::Off),
        Some("task") => {
            let (flags, words) = parse_flags(rest, &["--project", "--intent", "--model"])?;
            let prompt = words.join(" ");
            if prompt.trim().is_empty() {
                return Err(BOT_USAGE.to_string());
            }
            let of = |name: &str| {
                flags
                    .iter()
                    .find(|(n, _)| n == name)
                    .map(|(_, v)| v.clone())
            };
            Ok(Said::Task(TaskArgs {
                intent: of("--intent"),
                project: of("--project"),
                model: of("--model"),
                prompt,
            }))
        }
        Some(_) => Err(BOT_USAGE.to_string()),
    }
}

/// The `known` flags of `args` with their values, and the other words.
fn parse_flags(
    args: &[String],
    known: &[&str],
) -> Result<(Vec<(String, String)>, Vec<String>), String> {
    let (mut flags, mut words) = (Vec::new(), Vec::new());
    let mut args = args.iter();
    while let Some(a) = args.next() {
        if known.contains(&a.as_str()) {
            let value = args.next().ok_or_else(|| format!("{a} needs a value"))?;
            flags.push((a.clone(), value.clone()));
        } else if a.starts_with("--") {
            return Err(format!("unknown `{a}`\n{BOT_USAGE}"));
        } else {
            words.push(a.clone());
        }
    }
    Ok((flags, words))
}

/// The `task` message of a task sent from a terminal.
pub fn task_message(task: &TaskArgs, intent: &str) -> Value {
    let ask = Ask {
        intent: intent.to_string(),
        project: task.project.clone().unwrap_or_default(),
        prompt: task.prompt.clone(),
        model: task.model.clone(),
    };
    serde_json::to_value(bot::Heard::Task(ask)).unwrap_or(Value::Null)
}

// The ledger on disk.

/// The ledger kept in state folder `dir`, empty when none was kept yet.
/// Err when the file is there and does not read.
pub fn load(dir: &Path) -> Result<Ledger, String> {
    match fs::read_to_string(dir.join(bot::FILE)) {
        Ok(text) => Ledger::read(&text),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Ledger::default()),
        Err(e) => Err(format!("{} cannot be read: {e}", bot::FILE)),
    }
}

/// Keeps the ledger: written whole beside the old one and put in its
/// place in one step, so a node that dies while writing leaves the old
/// one and never half of a new.
pub fn save(dir: &Path, ledger: &Ledger) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let path = dir.join(bot::FILE);
    let tmp = path.with_extension("json.tmp");
    let mut file = fs::File::create(&tmp)?;
    file.write_all(ledger.write().as_bytes())?;
    // On the disk before the launch it allows, not only in a cache.
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, &path)
}

/// Adds one line to the audit file.
pub fn audit(dir: &Path, line: &str) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(bot::AUDIT_FILE))?;
    writeln!(file, "{line}")
}

// What may be worked in.

const NOT_OFFERED: &str = "That project is not one this node offers.";

/// Whether a task may work in `project`: a project the node serves
/// (`projects`: a folder one of its sessions works or worked in), or a
/// folder directly in one of its `roots` (the user's home and the folders
/// those projects lie in), which is what `projects` and `folders` offer a
/// controller. Any other path is refused however it is spelled, so a
/// task never makes a worktree of `/etc` or of a folder reached by `..`.
pub fn offered(project: &str, projects: &[String], roots: &[String]) -> bool {
    let clean = |p: &str| p.replace('\\', "/").trim_end_matches('/').to_string();
    let p = clean(project);
    let rooted = p.starts_with('/') || p.as_bytes().get(1) == Some(&b':');
    let plain = p
        .split('/')
        .skip(1)
        .all(|part| !matches!(part, "" | "." | ".."));
    if !rooted || !plain {
        return false;
    }
    if projects.iter().any(|known| clean(known) == p) {
        return true;
    }
    p.rfind('/').is_some_and(|i| {
        let parent = &p[..i];
        // A root of `/` would offer every folder at the top of the disk.
        !parent.is_empty() && roots.iter().any(|root| clean(root) == parent)
    })
}

/// Where a home task's folder is on disk: `out`, as the ledger named it,
/// below `home`. None for a name that is not a plain folder in the
/// home's `out`, whatever a ledger edited by hand says.
pub fn out_path(home: &str, out: &str) -> Option<PathBuf> {
    let slug = out.strip_prefix(bot::OUT)?.strip_prefix('/')?;
    let plain = !slug.is_empty()
        && !slug.starts_with('.')
        && slug
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.');
    (plain && !home.is_empty()).then(|| Path::new(home).join(bot::OUT).join(slug))
}

/// The folder of a task's worktree: beside its project, as a session's
/// own is, with the branch's slash taken out so it is one folder.
pub fn tree_folder(project: &str, branch: &str) -> String {
    worktree::folder(project, &branch.replace('/', "-"))
}

/// What a session is called and its id made from: the task's slug, which
/// is plain ASCII, where its title could hold anything.
fn session_name(branch: &str, out: &str) -> String {
    let slug = if branch.is_empty() { out } else { branch };
    slug.rsplit('/').next().unwrap_or("task").to_string()
}

/// What the agent is started with for a task: unattended in auto mode,
/// never bypass, on the model asked for, with the prompt as its first
/// words. Nothing for a program put in the agent's place
/// (`HORADRIC_AGENT`), which would take the flags for a script.
pub fn agent_args(prompt: &str, model: Option<&str>, flags: bool) -> Vec<String> {
    if !flags {
        return Vec::new();
    }
    let mut args = vec!["--permission-mode".to_string(), "auto".to_string()];
    if let Some(model) = model.map(str::trim).filter(|m| !m.is_empty()) {
        args.extend(["--model".to_string(), model.to_string()]);
    }
    args.push(prompt.to_string());
    args
}

/// The human's next words as they are typed into a session, before the
/// Enter that sends them. Several lines go as one paste, since a bare
/// line break would send the first line alone. An escape in the text is
/// dropped: it could end the paste early and type what follows as keys.
pub fn typed(text: &str) -> Vec<u8> {
    let text: String = text
        .replace("\r\n", "\n")
        .chars()
        .filter(|c| *c != '\u{1b}')
        .collect();
    let text = text.trim_end_matches('\n');
    if !text.contains('\n') {
        return text.as_bytes().to_vec();
    }
    format!("\u{1b}[200~{}\u{1b}[201~", text.replace('\n', "\r")).into_bytes()
}

/// The Enter after [`typed`], sent apart and a moment later so the agent
/// has taken the text in and does not read both as one paste.
const ENTER: &[u8] = b"\r";
const ENTER_AFTER: Duration = Duration::from_millis(300);

// What the hooks say.

/// What a hook event of a task's session means to the bot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Heard {
    Waiting,
    Working,
    /// Its turn ended.
    Stopped,
    RateLimited,
    Failed(String),
    Ended,
}

/// What `event` means to the bot, for a session whose phase was `before`
/// and is `after` now that the registry took the event in. None for what
/// changes nothing: a subagent's hooks, a tool call, a status line.
pub fn heard(event: &HookEvent, before: Option<&Phase>, after: &Phase) -> Option<Heard> {
    if event.is_subagent() {
        return None;
    }
    let waits = |p: &Phase| matches!(p, Phase::Waiting(_));
    match event.hook_event_name.as_str() {
        "Stop" => Some(Heard::Stopped),
        "StopFailure" => {
            let (kind, said) = event.failure();
            if kind == RATE_LIMIT {
                Some(Heard::RateLimited)
            } else {
                Some(Heard::Failed(said.map_or(kind, str::to_string)))
            }
        }
        // Words typed into the session itself open a turn.
        "UserPromptSubmit" => Some(Heard::Working),
        _ => match after {
            Phase::Ended if before != Some(&Phase::Ended) => Some(Heard::Ended),
            // An error is a StopFailure's, told above.
            Phase::Waiting(WaitReason::Error(_)) => None,
            Phase::Waiting(_) if !before.is_some_and(waits) => Some(Heard::Waiting),
            Phase::Working if before.is_some_and(waits) => Some(Heard::Working),
            _ => None,
        },
    }
}

// Processes with a limit.

/// How long git may take over what is on this disk.
const LOCAL: Duration = Duration::from_secs(20);
/// Making a worktree checks a whole tree out.
const TREE: Duration = Duration::from_secs(120);
/// What asks the remote. A push of a turn's commits is small; a remote
/// that does not answer in this time is not waited for.
const REMOTE: Duration = Duration::from_secs(120);

/// How a process ended that was run with a limit.
#[derive(Debug)]
pub struct Ran {
    /// It ended by itself and said it went well.
    pub ok: bool,
    /// It was stopped at its limit.
    pub stopped: bool,
    pub out: String,
    pub err: String,
}

/// Runs `cmd` to its end or to `limit`, where it is killed. Its outputs
/// are read on threads of their own, so a full pipe never stops it.
pub fn run(mut cmd: Command, limit: Duration) -> io::Result<Ran> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // A group of its own, so that what it started (the ssh under a git
    // push) is stopped with it.
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd.spawn()?;
    let out = drain(child.stdout.take());
    let err = drain(child.stderr.take());
    let until = Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < until => thread::sleep(Duration::from_millis(20)),
            _ => break None,
        }
    };
    if status.is_none() {
        #[cfg(target_os = "linux")]
        unsafe {
            libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
        }
        let _ = child.kill();
        let _ = child.wait();
    }
    // Something it started may hold a pipe open long after it: what was
    // read by then is all that is waited for.
    let read = |rx: Receiver<Vec<u8>>| {
        let bytes = rx.recv_timeout(Duration::from_secs(2)).unwrap_or_default();
        String::from_utf8_lossy(&bytes).into_owned()
    };
    Ok(Ran {
        ok: status.is_some_and(|s| s.success()),
        stopped: status.is_none(),
        out: read(out),
        err: read(err),
    })
}

fn drain(pipe: Option<impl Read + Send + 'static>) -> Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        let _ = tx.send(bytes);
    });
    rx
}

/// Runs git in `dir` for `limit` at most. It never asks: a question about
/// a login or an unknown host would wait for ever on a node, where no one
/// sits. Answers what it printed, or why it failed in a line.
fn git(dir: &Path, args: &[&str], limit: Duration) -> Result<String, String> {
    let mut cmd = Command::new("git");
    horadric_hooks::no_window(&mut cmd);
    cmd.args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_SSH_COMMAND", ssh_unasked());
    let verb = args.first().copied().unwrap_or_default();
    let ran = run(cmd, limit).map_err(|e| format!("git could not be run: {e}"))?;
    if ran.stopped {
        return Err(format!(
            "git {verb} was stopped after {} seconds",
            limit.as_secs()
        ));
    }
    if !ran.ok {
        return Err(brief(&ran.err).unwrap_or_else(|| format!("git {verb} failed")));
    }
    Ok(ran.out)
}

/// The ssh git reaches a remote with, told not to ask. What the node's
/// environment chose is kept.
fn ssh_unasked() -> String {
    let own = std::env::var("GIT_SSH_COMMAND")
        .ok()
        .filter(|v| !v.trim().is_empty());
    format!("{} -o BatchMode=yes", own.as_deref().unwrap_or("ssh"))
}

/// What git said went wrong, short enough for a task's reply: its last
/// line with words, where git puts the reason.
fn brief(err: &str) -> Option<String> {
    let line = err.lines().map(str::trim).rfind(|l| !l.is_empty())?;
    Some(line.chars().take(300).collect())
}

/// The names of the branches `project` has, here and as it last saw its
/// remotes, which a new task's branch must not meet. Empty when git does
/// not say: a name that is taken after all fails the launch, not the
/// node.
fn heads(project: &Path) -> Vec<String> {
    git(
        project,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/heads",
            "refs/remotes",
        ],
        LOCAL,
    )
    .map(|out| out.lines().map(str::to_string).collect())
    .unwrap_or_default()
}

/// The ref a task's branch starts from, among `refs`: the remote's
/// default branch as this clone knows it (`origin_head`), else the usual
/// names, the remote's before the local ones, since the branch is read
/// against the remote. None when there is none of them, and the checkout's
/// own head must do.
pub fn base_ref(origin_head: Option<&str>, refs: &[String]) -> Option<String> {
    let has = |name: &str| refs.iter().any(|r| r == name);
    origin_head
        .map(str::trim)
        .filter(|h| has(h))
        .or_else(|| {
            [
                "refs/remotes/origin/main",
                "refs/remotes/origin/master",
                "refs/heads/main",
                "refs/heads/master",
            ]
            .into_iter()
            .find(|name| has(name))
        })
        .map(str::to_string)
}

/// The commit a new branch of `project` starts at: the default branch's
/// head, see [`base_ref`].
fn base(project: &Path) -> Result<String, String> {
    let origin_head = git(
        project,
        &["symbolic-ref", "-q", "refs/remotes/origin/HEAD"],
        LOCAL,
    )
    .ok();
    let from = base_ref(origin_head.as_deref(), &heads(project)).unwrap_or_else(|| "HEAD".into());
    git(
        project,
        &["rev-parse", "--verify", "-q", &format!("{from}^{{commit}}")],
        LOCAL,
    )
    .map(|sha| sha.trim().to_string())
    .map_err(|_| "The project has no commit to start a branch from.".to_string())
}

/// The key under `branch.<name>.` in the project's git config where the
/// commit a task's branch began at is kept, to tell at each turn's end
/// whether the branch moved. With the branch, so it outlives the node
/// and goes when the branch does.
const BASE_KEY: &str = "horadricbotbase";

/// The commit `branch` is at when that is not where it began, None when
/// its session made no commits.
fn moved(project: &Path, branch: &str) -> Option<String> {
    let name = format!("refs/heads/{branch}");
    let head = git(
        project,
        &["rev-parse", "--verify", "-q", &format!("{name}^{{commit}}")],
        LOCAL,
    )
    .ok()?
    .trim()
    .to_string();
    let began = git(
        project,
        &["config", "--get", &format!("branch.{branch}.{BASE_KEY}")],
        LOCAL,
    );
    let moved = match began {
        Ok(began) => began.trim() != head,
        // Where it began was not kept: it moved if it holds a commit no
        // other branch has, here or on the remote.
        Err(_) => git(
            project,
            &[
                "rev-list",
                "--count",
                &name,
                "--not",
                &format!("--exclude={branch}"),
                "--branches",
                &format!("--exclude=origin/{branch}"),
                "--remotes",
            ],
            LOCAL,
        )
        .is_ok_and(|n| n.trim() != "0"),
    };
    moved.then_some(head)
}

/// The most entries looked at when a home task's folder is listed, so a
/// task that wrote a tree of thousands does not hold the bot up.
const LISTED_MOST: usize = 5000;

/// The files in `folder` and below, by their path below it with forward
/// slashes. Links are not followed: what they point at is not in the
/// folder.
pub fn listing(folder: &Path) -> Vec<File> {
    let mut files = Vec::new();
    let mut dirs = vec![(folder.to_path_buf(), String::new())];
    let mut seen = 0;
    while let Some((dir, prefix)) = dirs.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > LISTED_MOST {
                return files;
            }
            let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                dirs.push((entry.path(), format!("{name}/")));
            } else if kind.is_file() {
                let size = entry.metadata().map_or(0, |m| m.len());
                files.push(File { name, size });
            }
        }
    }
    files.sort_by(|a, b| a.name.cmp(&b.name));
    files
}

/// The names of the folders in `out`, which a new home task's must not
/// meet.
fn folders(out: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(out) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect()
}

// The machine the bot runs on.

/// A session to start for a task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Start {
    /// What it is called, and what its id is made from.
    pub name: String,
    pub cwd: PathBuf,
    /// A repo task's worktree, kept with the session as a session's own.
    pub tree: Option<Worktree>,
    pub args: Vec<String>,
    /// No human sent the task: the host then sets [`UNATTENDED_ENV`] for
    /// the session. Never for a task a controller sent.
    pub unattended: bool,
}

/// Set to `1` in the session of a task no human sent, one the clock
/// started (docs/plan/bot.md, stage 4), so what runs in it can tell that
/// nobody asked just now.
pub const UNATTENDED_ENV: &str = "HORADRIC_BOT_UNATTENDED";

/// Whether the task of a launch is one no human sent. None is yet: every
/// task comes from a controller's `task`. When the clock starts tasks,
/// this is where its word is read, and the one place that says so.
const fn unattended() -> bool {
    false
}

/// The systemd unit `text` with the port the node was installed under
/// (`HORADRIC_PORT`), so the service listens where its hooks were told
/// to post and its commands look for it. Unchanged with no port chosen.
pub fn unit_with_port(text: &str, port: Option<&str>) -> String {
    match port.map(str::trim).filter(|p| p.parse::<u16>().is_ok()) {
        Some(port) => text.replacen(
            "[Service]
",
            &format!("[Service]
Environment=HORADRIC_PORT={port}
"),
            1,
        ),
        None => text.to_string(),
    }
}

/// What the machine knows of a session, for its last reply.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Told {
    pub cwd: String,
    /// The agent's own id of the conversation.
    pub conversation: Option<String>,
    /// What its last Stop hook carried.
    pub last_turn: Option<String>,
}

/// What a task may be started in, see [`offered`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Offers {
    pub projects: Vec<String>,
    pub roots: Vec<String>,
}

/// What the bot needs of the node it runs on. Sessions started through
/// it get what the node gives every session, so their hooks report as
/// any session's do.
pub trait Host: Send + Sync + 'static {
    /// Starts a session. Answers its id.
    fn start(&self, start: Start) -> Result<String, String>;
    /// Types into a session, as a viewer's `input` does. False when it
    /// has no console here.
    fn type_in(&self, session: &str, bytes: &[u8]) -> bool;
    /// Ends a session, as a controller's `stop` does.
    fn end(&self, session: &str);
    /// The sessions with a console now.
    fn live(&self) -> Vec<String>;
    fn offers(&self) -> Offers;
    fn session(&self, id: &str) -> Option<Told>;
    /// Whether the program sessions run takes the agent's flags.
    fn flags(&self) -> bool;
    /// Pushes word of a task to the human's phones, where this machine
    /// holds a key and their subscriptions. Never waits on the push.
    fn push(&self, _word: &Word) {}
}

/// A session's last reply, whole: from its transcript, and failing that
/// what its Stop hook said.
pub fn last_reply(told: &Told) -> Option<String> {
    told.conversation
        .as_deref()
        .and_then(|id| horadric_hooks::transcript::last_reply(&told.cwd, id))
        .or_else(|| told.last_turn.clone())
        .filter(|reply| !reply.trim().is_empty())
}

/// Word to the human about a task, with what its push shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Word {
    pub kind: bot::Note,
    pub intent: String,
    /// Empty for a task that never had a session.
    pub session: String,
    /// The line the ledger said it in, for the log.
    pub text: String,
    /// The task's title, see `bot::title`.
    pub title: String,
    /// The task's project, empty for a home task.
    pub project: String,
    /// Its session's last reply, or why it failed.
    pub reply: String,
}

/// Word to the human about a task: it waits, it is done, it failed. The
/// one place such word leaves the bot: logged, and pushed to the human's
/// phones by the node's own push (`node_push`, through [`Host::push`]).
pub fn notify(host: &dyn Host, word: &Word) {
    eprintln!(
        "horadric node: bot: {} ({:?}, task {}, session {})",
        word.text, word.kind, word.intent, word.session
    );
    host.push(word);
}

// The bot.

/// The bot of one node. Cheap to copy: every copy is the same bot.
#[derive(Clone)]
pub struct Bot(Arc<Inner>);

struct Inner {
    host: Box<dyn Host>,
    /// The state folder, where the ledger and the audit are.
    dir: PathBuf,
    home: String,
    ledger: Mutex<Ledger>,
    /// Why the ledger on disk did not read. No task is taken then: a
    /// ledger begun anew would forget every intent it answered.
    broken: Option<String>,
    work: Mutex<Sender<Work>>,
}

/// What waits for the bot's own thread, done in the order it came.
enum Work {
    Do(Effect),
    Fed(Event),
    /// A session's turn ended.
    Turn(String),
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl Bot {
    /// Reads the ledger in state folder `dir` and tells it the node
    /// started, with the sessions that live and the bot's `home`.
    pub fn start(host: Box<dyn Host>, dir: PathBuf, home: String) -> Bot {
        let (ledger, broken) = match load(&dir) {
            Ok(ledger) => (ledger, None),
            Err(why) => (Ledger::default(), Some(why)),
        };
        let (tx, rx) = mpsc::channel();
        let bot = Bot(Arc::new(Inner {
            host,
            dir,
            home,
            ledger: Mutex::new(ledger),
            broken,
            work: Mutex::new(tx),
        }));
        {
            let bot = bot.clone();
            thread::spawn(move || bot.work(rx));
        }
        match &bot.0.broken {
            Some(why) => eprintln!("horadric node: bot: {why}. No task is taken until it reads."),
            None => bot.feed(Event::Boot {
                live: bot.0.host.live(),
                home: bot.0.home.clone(),
            }),
        }
        bot
    }

    /// The `tasks` message.
    pub fn tasks(&self) -> Tasks {
        lock(&self.0.ledger).tasks()
    }

    /// Whether `session` is a task's, so its hooks are the bot's to hear.
    pub fn about(&self, session: &str) -> bool {
        lock(&self.0.ledger).of_session(session).is_some()
    }

    /// A controller's `task`.
    pub fn task(&self, ask: &Ask, by: &str) -> Result<Tasked, String> {
        self.whole()?;
        // A resend is answered from the ledger alone: its project may be
        // gone by now and its answer is owed all the same.
        let known = lock(&self.0.ledger).task(ask.intent.trim()).is_some();
        let project = ask.project.trim();
        let taken = if known {
            Vec::new()
        } else if project.is_empty() {
            folders(&Path::new(&self.0.home).join(bot::OUT))
        } else {
            heads(&self.project(project)?)
        };
        self.turn(|l| bot::take(l, ask, by, &taken, now()))?
            .map_err(Refused::why)
    }

    /// A controller's `task_say`.
    pub fn say(&self, ask: &SayAsk, by: &str) -> Result<Tasked, String> {
        self.whole()?;
        self.turn(|l| bot::say(l, ask, by, now()))?
            .map_err(Refused::why)
    }

    /// A controller's `task_stop`.
    pub fn stop(&self, ask: &StopAsk, by: &str) -> Result<Tasked, String> {
        self.whole()?;
        self.turn(|l| bot::halt(l, ask, by, now()))?
            .map_err(Refused::why)
    }

    /// A controller's `bot_hold`.
    pub fn hold(&self, on: bool, by: &str) -> Result<(), String> {
        self.whole()?;
        let event = Event::Hold {
            on,
            by: by.to_string(),
        };
        self.turn(|l| {
            let (l, effects) = bot::step(l, &event, now());
            (l, (), effects)
        })
    }

    /// What a hook of a task's session said, see [`heard`].
    pub fn hear(&self, session: &str, heard: Heard) {
        let session = session.to_string();
        self.later(match heard {
            Heard::Stopped => Work::Turn(session),
            Heard::Waiting => Work::Fed(Event::Waiting { session }),
            Heard::Working => Work::Fed(Event::Working { session }),
            Heard::RateLimited => Work::Fed(Event::RateLimited { session }),
            Heard::Failed(why) => Work::Fed(Event::Failed { session, why }),
            Heard::Ended => Work::Fed(Event::Ended {
                session,
                asked: false,
            }),
        });
    }

    /// A session is gone: its program ended, or with `asked` a
    /// controller's `stop` ended it.
    pub fn gone(&self, session: &str, asked: bool) {
        self.later(Work::Fed(Event::Ended {
            session: session.to_string(),
            asked,
        }));
    }

    fn whole(&self) -> Result<(), String> {
        match &self.0.broken {
            Some(why) => Err(format!("The bot takes no task: {why}")),
            None => Ok(()),
        }
    }

    fn later(&self, work: Work) {
        let _ = lock(&self.0.work).send(work);
    }

    /// One step of the ledger: `f` decides, what it decided is written to
    /// disk, and only then are its effects handed on to be carried out.
    /// When it cannot be written nothing is done and the ledger stays as
    /// it was, so nothing ever happens that the disk does not know of.
    fn turn<T>(&self, f: impl FnOnce(Ledger) -> (Ledger, T, Vec<Effect>)) -> Result<T, String> {
        let mut held = lock(&self.0.ledger);
        let (next, answer, effects) = f(held.clone());
        if next != *held {
            save(&self.0.dir, &next)
                .map_err(|e| format!("The bot's ledger could not be written: {e}"))?;
            *held = next;
        }
        // Handed on with the ledger still held, so effects are done in
        // the order their ledgers were written.
        for effect in effects {
            self.later(Work::Do(effect));
        }
        Ok(answer)
    }

    fn feed(&self, event: Event) {
        let stepped = self.turn(|l| {
            let (l, effects) = bot::step(l, &event, now());
            (l, (), effects)
        });
        if let Err(why) = stepped {
            eprintln!("horadric node: bot: {why}");
        }
    }

    /// The bot's own thread: what the hooks said and what the ledger
    /// asked for, one after another, off the threads that serve.
    fn work(self, rx: Receiver<Work>) {
        for work in rx {
            match work {
                Work::Fed(event) => self.feed(event),
                Work::Turn(session) => self.turn_ended(&session),
                Work::Do(effect) => self.carry(effect),
            }
        }
    }

    fn carry(&self, effect: Effect) {
        match effect {
            Effect::Audit(line) => {
                if let Err(e) = audit(&self.0.dir, &line) {
                    eprintln!("horadric node: bot: the audit could not be written: {e}");
                }
            }
            Effect::Notify {
                kind,
                intent,
                session,
                text,
            } => {
                let task = lock(&self.0.ledger).task(&intent).cloned();
                let (title, project, reply) = task
                    .map(|t| (bot::title(&t.prompt), t.project, t.reply))
                    .unwrap_or_default();
                let word = Word {
                    kind,
                    intent,
                    session,
                    text,
                    title,
                    project,
                    reply,
                };
                notify(&*self.0.host, &word);
            }
            Effect::Launch {
                intent,
                kind,
                dir,
                branch,
                out,
                prompt,
                model,
            } => {
                // A worktree and a fetch take their time, and the next
                // hook must not wait on them.
                let bot = self.clone();
                thread::spawn(move || {
                    let args = agent_args(&prompt, model.as_deref(), bot.0.host.flags());
                    let started = match kind {
                        Kind::Branch => bot.launch_in_tree(&dir, &branch, args),
                        _ => bot.launch_at_home(&dir, &out, args),
                    };
                    bot.feed(match started {
                        Ok(session) => Event::Started { intent, session },
                        Err(why) => Event::LaunchFailed { intent, why },
                    });
                });
            }
            Effect::Push {
                intent,
                project,
                branch,
                head: _,
            } => {
                let bot = self.clone();
                thread::spawn(move || {
                    bot.feed(match bot.push(&project, &branch) {
                        Ok(remote) => Event::Pushed { intent, remote },
                        Err(why) => Event::PushFailed { intent, why },
                    });
                });
            }
            Effect::Say {
                intent: _,
                session,
                text,
            } => {
                let host = &self.0.host;
                let said = host.type_in(&session, &typed(&text)) && {
                    thread::sleep(ENTER_AFTER);
                    host.type_in(&session, ENTER)
                };
                if !said {
                    let why = "its session is not running here, so it did not hear".to_string();
                    self.feed(Event::Failed { session, why });
                }
            }
            Effect::Stop { intent: _, session } => {
                self.0.host.end(&session);
                self.feed(Event::Ended {
                    session,
                    asked: false,
                });
            }
        }
    }

    /// The folder of `project` if a task may work there: one the node
    /// offers ([`offered`]) that is a git repository.
    fn project(&self, project: &str) -> Result<PathBuf, String> {
        let offers = self.0.host.offers();
        if !offered(project, &offers.projects, &offers.roots) {
            return Err(NOT_OFFERED.to_string());
        }
        let dir = PathBuf::from(project);
        if !dir.join(".git").exists() {
            return Err(
                "That project is not a git repository, so a task has no branch to work on \
                 there."
                    .to_string(),
            );
        }
        Ok(dir)
    }

    /// A repo task's launch: a worktree of `project` on the new `branch`,
    /// from the default branch's head, and a session in it.
    fn launch_in_tree(
        &self,
        project: &str,
        branch: &str,
        args: Vec<String>,
    ) -> Result<String, String> {
        if !bot::ours(branch) {
            return Err(format!("`{branch}` is not a branch the bot makes."));
        }
        let dir = self.project(project)?;
        // So the branch starts where the remote is now. A project with no
        // remote, or one out of reach, starts from what this clone has.
        let _ = git(&dir, &["fetch", "--quiet", "origin"], REMOTE);
        let base = base(&dir)?;
        let path = tree_folder(project, branch);
        if Path::new(&path).exists() {
            return Err(format!("{path} is there already."));
        }
        git(
            &dir,
            &["worktree", "add", "--quiet", "-b", branch, &path, &base],
            TREE,
        )?;
        let key = format!("branch.{branch}.{BASE_KEY}");
        let _ = git(&dir, &["config", &key, &base], LOCAL);
        let started = self.0.host.start(Start {
            name: session_name(branch, ""),
            cwd: PathBuf::from(&path),
            tree: Some(Worktree {
                path: path.clone(),
                main: project.to_string(),
                branch: branch.to_string(),
                ports: None,
            }),
            args,
            unattended: unattended(),
        });
        if started.is_err() {
            // Nothing ran in it: an empty branch left behind would only
            // take the name from the next task told the same.
            if git(&dir, &["worktree", "remove", "--force", &path], LOCAL).is_ok() {
                let _ = git(&dir, &["branch", "-D", branch], LOCAL);
            }
        }
        started
    }

    /// A home task's launch: its folder made, and a session in the home.
    fn launch_at_home(&self, home: &str, out: &str, args: Vec<String>) -> Result<String, String> {
        if home.is_empty() || home != self.0.home {
            return Err("This bot has no home to run it in.".to_string());
        }
        let folder =
            out_path(home, out).ok_or_else(|| format!("`{out}` is not a folder the bot makes."))?;
        fs::create_dir_all(&folder).map_err(|e| format!("Could not make {out}: {e}"))?;
        self.0.host.start(Start {
            name: session_name("", out),
            cwd: PathBuf::from(home),
            tree: None,
            args,
            unattended: unattended(),
        })
    }

    /// Pushes exactly a task's branch to the same name, never forced, and
    /// answers what the remote lists after it.
    fn push(&self, project: &str, branch: &str) -> Result<Vec<(String, String)>, String> {
        let spec = bot::refspec(branch)
            .ok_or_else(|| format!("`{branch}` is not a branch the bot pushes"))?;
        let dir = self.project(project)?;
        git(&dir, &["push", "--quiet", "origin", &spec], REMOTE)?;
        let listed = git(&dir, &["ls-remote", "--heads", "origin"], REMOTE)?;
        Ok(bot::ls_remote(&listed))
    }

    /// A session's turn ended: what it left is looked at here, on the
    /// bot's thread, and the ledger told.
    fn turn_ended(&self, session: &str) {
        let (task, out) = {
            let ledger = lock(&self.0.ledger);
            let Some(task) = ledger.of_session(session) else {
                return;
            };
            (task.clone(), ledger.listing(session).map(str::to_string))
        };
        let reply = self
            .0
            .host
            .session(session)
            .as_ref()
            .and_then(last_reply)
            .unwrap_or_default();
        let head = (task.kind == Kind::Branch)
            .then(|| moved(Path::new(&task.project), &task.branch))
            .flatten();
        let files = out
            .and_then(|out| out_path(&self.0.home, &out))
            .map(|folder| listing(&folder))
            .unwrap_or_default();
        let session = session.to_string();
        // A turn that ends was open. One the session began by itself,
        // woken by work it had left running, was never said to be: said
        // here, so what it made is delivered like any turn's.
        self.feed(Event::Working {
            session: session.clone(),
        });
        self.feed(Event::Stopped {
            session,
            head,
            files,
            reply,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horadric_core::bot::State;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_string).collect()
    }

    /// A folder of this test's own.
    fn scratch(name: &str) -> PathBuf {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "horadric-bot-{name}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_switch_is_a_file_and_holds_the_home() {
        let dir = scratch("switch");
        assert_eq!(switch(&dir, "/home/me/me"), None);
        set_switch(&dir, Some("/srv/bot")).unwrap();
        assert_eq!(switch(&dir, "/home/me/me").as_deref(), Some("/srv/bot"));
        // Written by hand with nothing in it, it still says on.
        fs::write(dir.join(SWITCH_FILE), "").unwrap();
        assert_eq!(switch(&dir, "/home/me/me").as_deref(), Some("/home/me/me"));
        set_switch(&dir, None).unwrap();
        set_switch(&dir, None).unwrap();
        assert_eq!(switch(&dir, "/home/me/me"), None);
        assert_eq!(default_home("/home/me/"), "/home/me/me");
    }

    #[test]
    fn the_bot_command_reads_its_words() {
        assert_eq!(command(&[]), Ok(Said::Show));
        assert_eq!(command(&words("on")), Ok(Said::On { home: None }));
        assert_eq!(
            command(&words("on --home /srv/bot")),
            Ok(Said::On {
                home: Some("/srv/bot".into())
            })
        );
        assert_eq!(command(&words("off")), Ok(Said::Off));
        assert_eq!(
            command(&words(
                "task --project /home/me/widgets --intent i1 Fix the login"
            )),
            Ok(Said::Task(TaskArgs {
                intent: Some("i1".into()),
                project: Some("/home/me/widgets".into()),
                model: None,
                prompt: "Fix the login".into(),
            }))
        );
        for bad in [
            "on extra",
            "off now",
            "task",
            "task --project",
            "task --force x",
            "maybe",
        ] {
            assert!(command(&words(bad)).is_err(), "{bad}");
        }
        let said = TaskArgs {
            prompt: "Find a dentist".into(),
            ..TaskArgs::default()
        };
        assert_eq!(
            task_message(&said, "i9"),
            json!({"t": "task", "intent": "i9", "prompt": "Find a dentist"})
        );
    }

    #[test]
    fn a_task_works_only_where_the_node_offers() {
        let projects = ["/home/me/widgets".to_string(), "/srv/app/".to_string()];
        let roots = ["/home/me".to_string(), "/srv".to_string()];
        let ok = |p: &str| offered(p, &projects, &roots);
        assert!(ok("/home/me/widgets"));
        assert!(ok("/home/me/widgets/"));
        assert!(ok("/srv/app"));
        // A folder directly in a root, as `folders` lists them.
        assert!(ok("/home/me/gadgets"));
        for no in [
            "/etc",
            "/",
            "",
            "widgets",
            "/home/me/gadgets/deep",
            "/home/me/../../etc",
            "/home/me/./widgets",
            "/home/me//widgets",
            "/home/other/widgets",
            "/home",
        ] {
            assert!(!ok(no), "{no}");
        }
        // A root of the whole disk offers nothing.
        assert!(!offered("/etc", &[], &["/".to_string()]));
        assert!(offered(
            r"C:\code\widgets",
            &[],
            &[r"C:\code".to_string()]
        ));
    }

    #[test]
    fn a_home_tasks_folder_is_a_plain_one_in_out() {
        assert_eq!(
            out_path("/home/me/me", "out/find-a-dentist"),
            Some(PathBuf::from("/home/me/me").join("out").join("find-a-dentist"))
        );
        for no in ["out/", "out", "out/../x", "out/a/b", "/etc", "outside/x", "out/.x"] {
            assert_eq!(out_path("/home/me/me", no), None, "{no}");
        }
        assert_eq!(out_path("", "out/x"), None);
        assert_eq!(
            tree_folder("/home/me/widgets", "bot/fix-it"),
            "/home/me/widgets.bot-fix-it"
        );
        assert_eq!(session_name("bot/fix-it", ""), "fix-it");
        assert_eq!(session_name("", "out/find-a-dentist"), "find-a-dentist");
    }

    #[test]
    fn a_unit_installed_under_a_port_listens_on_it() {
        let unit = "[Unit]
Description=x

[Service]
ExecStart=/h node
";
        assert_eq!(
            unit_with_port(unit, Some("43100")),
            "[Unit]
Description=x

[Service]
Environment=HORADRIC_PORT=43100
ExecStart=/h node
"
        );
        assert_eq!(unit_with_port(unit, None), unit);
        assert_eq!(unit_with_port(unit, Some("x
ExecStartPre=/bin/sh")), unit);
    }

    #[test]
    fn the_agent_starts_in_auto_mode_with_the_prompt_last() {
        assert_eq!(
            agent_args("Do it", Some("opus"), true),
            ["--permission-mode", "auto", "--model", "opus", "Do it"]
        );
        assert_eq!(
            agent_args("Do it", Some(" "), true),
            ["--permission-mode", "auto", "Do it"]
        );
        // A shell in the agent's place takes no flags and no prompt.
        assert!(agent_args("Do it", Some("opus"), false).is_empty());
    }

    #[test]
    fn several_lines_are_typed_as_one_paste() {
        assert_eq!(typed("Also fix the logout\n"), b"Also fix the logout");
        assert_eq!(
            typed("One\r\nTwo"),
            b"\x1b[200~One\rTwo\x1b[201~".to_vec()
        );
        // The text cannot end the paste itself.
        assert_eq!(
            typed("One\x1b[201~\nrm"),
            b"\x1b[200~One[201~\rrm\x1b[201~".to_vec()
        );
    }

    fn hook(json: &str) -> HookEvent {
        HookEvent::from_json(json.as_bytes()).unwrap()
    }

    #[test]
    fn hooks_are_heard_as_what_they_mean_to_a_task() {
        let ev = |name: &str| HookEvent::synthetic(name);
        let asks = Phase::Waiting(WaitReason::Permission);
        let h = |e: &HookEvent, before: &Phase, after: &Phase| heard(e, Some(before), after);
        assert_eq!(
            h(&ev("Stop"), &Phase::Working, &Phase::Done),
            Some(Heard::Stopped)
        );
        assert_eq!(
            h(&ev("UserPromptSubmit"), &Phase::Done, &Phase::Working),
            Some(Heard::Working)
        );
        assert_eq!(
            h(&ev("PermissionRequest"), &Phase::Working, &asks),
            Some(Heard::Waiting)
        );
        // Said once, however many hooks follow while it waits.
        assert_eq!(h(&ev("Notification"), &asks, &asks), None);
        assert_eq!(
            h(&ev("PostToolUse"), &asks, &Phase::Working),
            Some(Heard::Working)
        );
        assert_eq!(h(&ev("PostToolUse"), &Phase::Working, &Phase::Working), None);
        assert_eq!(
            h(&ev("SessionEnd"), &Phase::Done, &Phase::Ended),
            Some(Heard::Ended)
        );
        let limit = hook(
            r#"{"session_id":"c","hook_event_name":"StopFailure","error":"rate_limit"}"#,
        );
        let failed = Phase::Waiting(WaitReason::Error("x".into()));
        assert_eq!(
            h(&limit, &Phase::Working, &failed),
            Some(Heard::RateLimited)
        );
        let broke = hook(
            r#"{"session_id":"c","hook_event_name":"StopFailure","error":"server_error","error_details":"529 overloaded"}"#,
        );
        assert_eq!(
            h(&broke, &Phase::Working, &failed),
            Some(Heard::Failed("529 overloaded".into()))
        );
        // A subagent's turn is not the task's.
        let sub = hook(r#"{"session_id":"c","hook_event_name":"Stop","agent_id":"a1"}"#);
        assert_eq!(h(&sub, &Phase::Working, &Phase::Working), None);
    }

    #[test]
    fn a_branch_starts_from_the_remotes_default() {
        let refs = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let all = refs(&[
            "refs/heads/main",
            "refs/heads/trunk",
            "refs/remotes/origin/main",
            "refs/remotes/origin/trunk",
        ]);
        assert_eq!(
            base_ref(Some("refs/remotes/origin/trunk\n"), &all).as_deref(),
            Some("refs/remotes/origin/trunk")
        );
        assert_eq!(
            base_ref(None, &all).as_deref(),
            Some("refs/remotes/origin/main")
        );
        // A default the clone no longer has is not started from.
        assert_eq!(
            base_ref(Some("refs/remotes/origin/gone"), &refs(&["refs/heads/master"])).as_deref(),
            Some("refs/heads/master")
        );
        assert_eq!(base_ref(None, &refs(&["refs/heads/work"])), None);
    }

    #[test]
    fn the_ledger_is_kept_whole_and_the_audit_grows() {
        let dir = scratch("ledger");
        assert_eq!(load(&dir), Ok(Ledger::default()));
        let ledger = Ledger {
            hold: true,
            home: "/home/me/me".into(),
            ..Ledger::default()
        };
        save(&dir, &ledger).unwrap();
        save(&dir, &ledger).unwrap();
        assert_eq!(load(&dir), Ok(ledger));
        assert!(!dir.join("bot.json.tmp").exists());
        fs::write(dir.join(bot::FILE), "{\"tasks\":").unwrap();
        assert!(load(&dir).is_err());
        audit(&dir, "{\"a\":1}").unwrap();
        audit(&dir, "{\"a\":2}").unwrap();
        assert_eq!(
            fs::read_to_string(dir.join(bot::AUDIT_FILE)).unwrap(),
            "{\"a\":1}\n{\"a\":2}\n"
        );
    }

    #[test]
    fn a_folder_is_listed_with_what_is_below_it() {
        let dir = scratch("listing");
        fs::create_dir_all(dir.join("notes/deep")).unwrap();
        fs::write(dir.join("b.md"), "12345").unwrap();
        fs::write(dir.join("notes/a.txt"), "1").unwrap();
        fs::write(dir.join("notes/deep/c.txt"), "").unwrap();
        let file = |name: &str, size| File {
            name: name.into(),
            size,
        };
        assert_eq!(
            listing(&dir),
            [
                file("b.md", 5),
                file("notes/a.txt", 1),
                file("notes/deep/c.txt", 0)
            ]
        );
        assert!(listing(&dir.join("none")).is_empty());
        let mut names = folders(&dir);
        names.sort();
        assert_eq!(names, ["b.md", "notes"]);
    }

    #[test]
    fn a_process_past_its_limit_is_stopped() {
        let mut quick = Command::new("git");
        quick.arg("--version");
        let ran = run(quick, LOCAL).unwrap();
        assert!(ran.ok && !ran.stopped && ran.out.contains("git version"));
        #[cfg(windows)]
        let slow = {
            let mut c = Command::new("ping");
            c.args(["-n", "30", "127.0.0.1"]);
            c
        };
        #[cfg(not(windows))]
        let slow = {
            let mut c = Command::new("sleep");
            c.arg("30");
            c
        };
        let began = Instant::now();
        let ran = run(slow, Duration::from_millis(300)).unwrap();
        assert!(ran.stopped && !ran.ok);
        assert!(began.elapsed() < Duration::from_secs(10));
        assert!(git(Path::new("."), &["no-such-verb"], LOCAL).is_err());
    }

    // The bot whole, on a machine that is not there: git for real, the
    // sessions made up.

    #[derive(Default)]
    struct Fake {
        projects: Vec<String>,
        /// The state folder, to see what the ledger on disk said when a
        /// session was started.
        state: PathBuf,
        started: Mutex<Vec<(Start, String)>>,
        typed: Mutex<Vec<(String, Vec<u8>)>>,
        ended: Mutex<Vec<String>>,
        words: Mutex<Vec<Word>>,
    }

    impl Host for Arc<Fake> {
        fn start(&self, start: Start) -> Result<String, String> {
            let on_disk = fs::read_to_string(self.state.join(bot::FILE)).unwrap_or_default();
            let mut started = lock(&self.started);
            let id = format!("s{}", started.len() + 1);
            started.push((start, on_disk));
            Ok(id)
        }
        fn type_in(&self, session: &str, bytes: &[u8]) -> bool {
            lock(&self.typed).push((session.to_string(), bytes.to_vec()));
            true
        }
        fn end(&self, session: &str) {
            lock(&self.ended).push(session.to_string());
        }
        fn live(&self) -> Vec<String> {
            Vec::new()
        }
        fn offers(&self) -> Offers {
            Offers {
                projects: self.projects.clone(),
                roots: Vec::new(),
            }
        }
        fn session(&self, _id: &str) -> Option<Told> {
            Some(Told {
                last_turn: Some("I did it.".into()),
                ..Told::default()
            })
        }
        fn flags(&self) -> bool {
            true
        }
        fn push(&self, word: &Word) {
            lock(&self.words).push(word.clone());
        }
    }

    fn sh(dir: &Path, args: &[&str]) -> String {
        let mut all = vec![
            "-c",
            "user.name=Bot",
            "-c",
            "user.email=bot@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ];
        all.extend(args);
        git(dir, &all, TREE).unwrap_or_else(|e| panic!("git {args:?}: {e}"))
    }

    /// Waits for the ledger to say `want` of task `intent`.
    fn until(bot: &Bot, intent: &str, want: impl Fn(&bot::Task) -> bool) -> bot::Task {
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            let task = lock(&bot.0.ledger).task(intent).cloned();
            match task {
                Some(task) if want(&task) => return task,
                task if Instant::now() > end => panic!("still {task:?}"),
                _ => thread::sleep(Duration::from_millis(20)),
            }
        }
    }

    fn ask(intent: &str, project: &str, prompt: &str) -> Ask {
        Ask {
            intent: intent.into(),
            project: project.into(),
            prompt: prompt.into(),
            model: None,
        }
    }

    #[test]
    fn a_repo_task_runs_in_a_worktree_and_is_done_once_its_branch_is_on_the_remote() {
        let root = scratch("repo");
        let (repo, remote, state) = (root.join("widgets"), root.join("remote.git"), root.join("state"));
        fs::create_dir_all(&repo).unwrap();
        sh(&root, &["init", "--quiet", "--bare", "remote.git"]);
        sh(&repo, &["init", "--quiet", "-b", "main"]);
        fs::write(repo.join("a.txt"), "a").unwrap();
        sh(&repo, &["add", "a.txt"]);
        sh(&repo, &["commit", "--quiet", "-m", "first"]);
        sh(&repo, &["remote", "add", "origin", &remote.to_string_lossy()]);
        sh(&repo, &["push", "--quiet", "origin", "main"]);
        let project = repo.to_string_lossy().into_owned();
        let fake = Arc::new(Fake {
            projects: vec![project.clone()],
            state: state.clone(),
            ..Fake::default()
        });
        let bot = Bot::start(Box::new(Arc::clone(&fake)), state.clone(), String::new());

        // A path the node does not offer is refused, and nothing is kept.
        let elsewhere = root.join("remote.git").to_string_lossy().into_owned();
        assert_eq!(
            bot.task(&ask("i0", &elsewhere, "Fix it"), "pc"),
            Err(NOT_OFFERED.to_string())
        );
        assert!(bot.tasks().list.is_empty());

        let tasked = bot.task(&ask("i1", &project, "Fix it"), "pc").unwrap();
        assert_eq!((tasked.id.as_str(), tasked.branch.as_str()), ("", "bot/fix-it"));
        let task = until(&bot, "i1", |t| t.state == State::Working);
        assert_eq!(task.session, "s1");
        {
            let started = lock(&fake.started);
            let (start, on_disk) = &started[0];
            // Written down as starting before the session was.
            assert!(on_disk.contains("\"starting\""), "{on_disk}");
            assert_eq!(start.name, "fix-it");
            assert_eq!(start.cwd, PathBuf::from(tree_folder(&project, "bot/fix-it")));
            assert_eq!(start.tree.as_ref().unwrap().branch, "bot/fix-it");
            assert_eq!(start.args[..2], ["--permission-mode", "auto"]);
            assert!(start.args[2].contains("Fix it"));
        }
        // The same press again: the same answer, and no second session.
        let again = bot.task(&ask("i1", &project, "Fix it"), "phone").unwrap();
        assert_eq!((again.id.as_str(), again.branch.as_str()), ("s1", "bot/fix-it"));
        thread::sleep(Duration::from_millis(200));
        assert_eq!(lock(&fake.started).len(), 1);
        // The same words under another intent get a branch of their own.
        let other = bot.task(&ask("i2", &project, "Fix it"), "pc").unwrap();
        assert_eq!(other.branch, "bot/fix-it-2");
        until(&bot, "i2", |t| t.state == State::Working);

        // A turn with no commits is done and pushes nothing.
        bot.hear("s2", Heard::Stopped);
        let idle = until(&bot, "i2", |t| t.state == State::Done);
        assert_eq!((idle.head, idle.pushed, idle.reply.as_str()), (None, false, "I did it."));

        // A turn with a commit is done once the remote shows it.
        let tree = PathBuf::from(tree_folder(&project, "bot/fix-it"));
        fs::write(tree.join("b.txt"), "b").unwrap();
        sh(&tree, &["add", "b.txt"]);
        sh(&tree, &["commit", "--quiet", "-m", "second"]);
        let head = sh(&tree, &["rev-parse", "HEAD"]).trim().to_string();
        bot.hear("s1", Heard::Stopped);
        let done = until(&bot, "i1", |t| t.state == State::Done);
        assert_eq!((done.head.as_deref(), done.pushed), (Some(head.as_str()), true));
        let there = sh(&root, &["--git-dir", "remote.git", "rev-parse", "refs/heads/bot/fix-it"]);
        assert_eq!(there.trim(), head);
        // The default branch was not touched.
        assert_eq!(
            sh(&root, &["--git-dir", "remote.git", "rev-parse", "refs/heads/main"]),
            sh(&repo, &["rev-parse", "refs/heads/main"])
        );

        // More words reach the session: the text, then Enter.
        let say = SayAsk {
            intent: "i1".into(),
            text: "Also the logout".into(),
        };
        bot.say(&say, "phone").unwrap();
        let end = Instant::now() + Duration::from_secs(10);
        while lock(&fake.typed).len() < 2 && Instant::now() < end {
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            *lock(&fake.typed),
            [
                ("s1".to_string(), b"Also the logout".to_vec()),
                ("s1".to_string(), b"\r".to_vec())
            ]
        );
        assert_eq!(until(&bot, "i1", |_| true).state, State::Working);

        // Stopped by a controller: its session is ended and it is over.
        bot.stop(&StopAsk { intent: "i1".into() }, "phone").unwrap();
        let stopped = until(&bot, "i1", |t| t.over());
        assert_eq!(stopped.state, State::Stopped);
        assert_eq!(*lock(&fake.ended), ["s1"]);

        // The audit is written after the ledger, by the bot's own thread.
        let end = Instant::now() + Duration::from_secs(10);
        let mut lines = String::new();
        while !lines.contains("\"outcome\":\"stopped\"") && Instant::now() < end {
            thread::sleep(Duration::from_millis(20));
            lines = fs::read_to_string(state.join(bot::AUDIT_FILE)).unwrap_or_default();
        }
        for outcome in ["taken", "done", "said", "stop asked", "stopped"] {
            assert!(lines.contains(&format!("\"outcome\":\"{outcome}\"")), "{outcome}");
        }
        // What the disk holds is what the bot holds.
        assert_eq!(load(&state).unwrap(), *lock(&bot.0.ledger));
    }

    #[test]
    fn a_home_task_runs_in_the_home_and_lists_its_folder() {
        let root = scratch("home");
        let (home, state) = (root.join("me"), root.join("state"));
        let home_text = home.to_string_lossy().into_owned();
        let fake = Arc::new(Fake {
            state: state.clone(),
            ..Fake::default()
        });
        let bot = Bot::start(Box::new(Arc::clone(&fake)), state, home_text.clone());
        let tasked = bot.task(&ask("h1", "", "Find a dentist"), "phone").unwrap();
        assert_eq!((tasked.kind, tasked.branch.as_str()), (Kind::Files, ""));
        until(&bot, "h1", |t| t.state == State::Working);
        let folder = home.join("out").join("find-a-dentist");
        assert!(folder.is_dir());
        assert_eq!(lock(&fake.started)[0].0.cwd, home);
        assert_eq!(lock(&fake.started)[0].0.tree, None);
        fs::write(folder.join("dentists.md"), "three").unwrap();
        bot.hear("s1", Heard::Stopped);
        let done = until(&bot, "h1", |t| t.state == State::Done);
        assert_eq!(
            done.files,
            [File {
                name: "dentists.md".into(),
                size: 5
            }]
        );
        assert_eq!(done.turn, 1);
        // The phones are told, with the task's title and its reply.
        let end = Instant::now() + Duration::from_secs(10);
        while lock(&fake.words).is_empty() && Instant::now() < end {
            thread::sleep(Duration::from_millis(20));
        }
        let word = lock(&fake.words)[0].clone();
        assert_eq!(word.kind, bot::Note::Done);
        assert_eq!(
            (word.intent.as_str(), word.session.as_str(), word.project.as_str()),
            ("h1", "s1", "")
        );
        assert_eq!((word.title.as_str(), word.reply.as_str()), ("Find a dentist", "I did it."));
        // The session ending leaves it done, and over.
        bot.gone("s1", false);
        assert!(until(&bot, "h1", |t| t.over()).state == State::Done);
        // A folder that is there is not written into by the next task.
        let next = bot.task(&ask("h2", "", "Find a dentist"), "phone").unwrap();
        assert_eq!(next.id, "");
        let second = until(&bot, "h2", |t| t.state == State::Working);
        assert_eq!(second.out, "out/find-a-dentist-2");
    }

    #[test]
    fn a_ledger_that_does_not_read_takes_no_task() {
        let state = scratch("broken");
        fs::write(state.join(bot::FILE), "{\"tasks\":").unwrap();
        let bot = Bot::start(Box::new(Arc::new(Fake::default())), state.clone(), String::new());
        let refused = bot.task(&ask("i1", "", "Do it"), "pc").unwrap_err();
        assert!(refused.contains("does not read"), "{refused}");
        assert!(bot.hold(true, "pc").is_err());
        // The file is left for a person to mend.
        assert_eq!(fs::read_to_string(state.join(bot::FILE)).unwrap(), "{\"tasks\":");
    }
}
