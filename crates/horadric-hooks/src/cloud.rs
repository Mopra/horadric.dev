//! The process side of the cloud: the headless `claude -p` that carries
//! one call of the `RemoteTrigger` tool, and the git that tells what the
//! cloud may be sent and what it pushed back. What is asked and how an
//! answer reads is in `horadric_core::cloud`; nothing here decides.
//!
//! Every call is a whole model turn on the human's subscription, so
//! nothing here loops, retries or runs on a timer.

use std::io::{self, Read};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use horadric_core::cloud::{self, Facts, Listed, Run, Spec, Trigger, When};
use horadric_core::{handoff, tasks};
use serde_json::{json, Value};

use crate::tasks as file;

/// How long one call may take before the helper is stopped.
pub const LONGEST: Duration = Duration::from_secs(90);

/// How far ahead a quest sent now is set to fire. The cloud refuses a
/// time that has passed when the call arrives, and the helper may take
/// two slow turns to make it, so this is well past [`LONGEST`].
pub const AHEAD: u64 = 5 * 60;

/// How long git may take to ask GitHub for its branches, and to answer
/// from the disk.
const LISTING: Duration = Duration::from_secs(30);

/// How long git may take to fetch a branch.
const FETCHING: Duration = Duration::from_secs(120);

/// How long the output of a process that is gone is waited for. Something
/// it started may hold the pipe open for as long as it lives.
const DRAINING: Duration = Duration::from_secs(2);

/// The remote the cloud's branches are looked for on.
const REMOTE: &str = "origin";

/// What the helper may call: the tool, and the one that loads it, since
/// the tool is not loaded when a session starts.
const ALLOWED: &str = "ToolSearch,RemoteTrigger";

/// The cheapest model that carries a body unchanged.
const MODEL: &str = "haiku";

/// In place of Claude Code's own system prompt, which is most of what a
/// call would cost and tells the model to do much more than carry.
const SYSTEM: &str = "You carry one tool call for a program. Do what the message says and \
                      nothing more.";

/// Hooks off so the helper is no session of the human's, and their mail
/// and chat connectors left out: the helper has no use for them and they
/// cost tokens on every call.
const SETTINGS: &str = r#"{"disableAllHooks":true,"disableClaudeAiConnectors":true}"#;

/// The installed Claude Code as the caller found it. This crate cannot
/// ask `horadric-pty`, which knows both, so the binary and the app hand
/// them in: `headless::claude_exe()` and `headless::ENV_REMOVE`.
#[derive(Debug, Clone, Copy)]
pub struct Cli<'a> {
    pub exe: &'a Path,
    /// Taken out of the helper's environment, beside every `HORADRIC_*`.
    pub unset: &'a [&'a str],
}

/// What one helper run gave.
#[derive(Debug, Clone)]
pub struct Reply {
    /// The stream-json lines, for `cloud::tool_result` and
    /// `cloud::tool_input`.
    pub stream: String,
    pub secs: f32,
    /// Every token the turn was billed for, cached ones too.
    pub tokens: u64,
    /// Why the run did not end well, where it did not.
    pub trouble: Option<String>,
}

/// A call that did not give what was asked for, with the run it cost
/// where the helper ran at all.
#[derive(Debug, Clone)]
pub struct Failed {
    pub why: String,
    pub reply: Option<Reply>,
    /// Set by a create only: it is certain that no trigger of it is left
    /// to fire, because the cloud was never asked, said no, or what it
    /// made was disabled. False says the cloud may have taken the quest,
    /// and then it must not be sent again before a person has looked.
    pub unmade: bool,
}

impl Failed {
    fn after(reply: Reply, why: String) -> Failed {
        // What ended the run says more than what is missing from it.
        let why = match &reply.trouble {
            Some(t) if !why.contains(t.as_str()) => format!("{t}: {why}"),
            _ => why,
        };
        Failed {
            why,
            reply: Some(reply),
            unmade: false,
        }
    }
}

impl From<Failed> for String {
    fn from(f: Failed) -> String {
        f.why
    }
}

/// Whether an action only reads. The others make, change or fire a
/// trigger, which Claude Code lets through on a person's own yes or on
/// its auto mode's review, and on no allow rule.
fn reads(input: &Value) -> bool {
    matches!(
        input["action"].as_str(),
        Some("list" | "get" | "list_runs" | "get_run_log")
    )
}

/// A command that shows no console when a windowed app runs it.
fn quiet(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut c = Command::new(program);
    c.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c
}

/// How a process that was run ended.
enum End {
    Done(ExitStatus),
    /// Stopped at its limit, with all it started.
    Stopped,
    /// It could not be waited for, and was stopped.
    Lost(String),
}

/// A process that was run to its end or to its limit.
struct Ran {
    end: End,
    out: String,
    err: String,
    /// Whether both outputs were read to their end. Not when something
    /// the process started still held one after it was gone.
    #[cfg_attr(not(test), allow(dead_code))]
    whole: bool,
}

/// One output of a process, read on a thread of its own so that a full
/// pipe never stops the process, and kept where the reader can be left
/// behind: a read ends only when every holder of the pipe is gone, which
/// may be long after the process.
struct Drain {
    bytes: Arc<Mutex<Vec<u8>>>,
    done: mpsc::Receiver<()>,
}

impl Drain {
    fn of(pipe: Option<impl Read + Send + 'static>) -> Drain {
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let (tell, done) = mpsc::channel();
        if let Some(mut pipe) = pipe {
            let into = Arc::clone(&bytes);
            thread::spawn(move || {
                let mut buf = [0u8; 8192];
                loop {
                    match pipe.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => match into.lock() {
                            Ok(mut all) => all.extend_from_slice(&buf[..n]),
                            Err(_) => break,
                        },
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                        Err(_) => break,
                    }
                }
                let _ = tell.send(());
            });
        }
        Drain { bytes, done }
    }

    /// What was read, and whether that is all of it. Called once the
    /// process is gone, so the wait is for what was already written.
    fn take(self) -> (String, bool) {
        let whole = !matches!(
            self.done.recv_timeout(DRAINING),
            Err(mpsc::RecvTimeoutError::Timeout)
        );
        let text = match self.bytes.lock() {
            Ok(all) => String::from_utf8_lossy(&all).into_owned(),
            Err(_) => String::new(),
        };
        (text, whole)
    }
}

/// Stops a process and everything it started. Killing the process alone
/// leaves what it started running, with its pipes still held.
fn stop(child: &mut Child) {
    // By the tree first: once the process is gone, nothing leads to what
    // it started.
    #[cfg(windows)]
    {
        let _ = quiet("taskkill")
            .args(["/T", "/F", "/PID", &child.id().to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Runs a command for `limit` at most and gives what it wrote. Nothing
/// here waits longer than the limit and the drains, whatever the process
/// or anything it started does.
fn ran(mut c: Command, limit: Duration) -> io::Result<Ran> {
    let mut child = c.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let out = Drain::of(child.stdout.take());
    let err = Drain::of(child.stderr.take());
    let began = Instant::now();
    let end = loop {
        match child.try_wait() {
            Ok(Some(status)) => break End::Done(status),
            Ok(None) if began.elapsed() < limit => thread::sleep(Duration::from_millis(50)),
            Ok(None) => {
                stop(&mut child);
                break End::Stopped;
            }
            Err(e) => {
                stop(&mut child);
                break End::Lost(e.to_string());
            }
        }
    };
    let (out, whole_out) = out.take();
    let (err, whole_err) = err.take();
    Ok(Ran {
        end,
        out,
        err,
        whole: whole_out && whole_err,
    })
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Runs the helper for one call of the tool with `input`, in `project`.
/// An error only when `claude` cannot be started: a run that failed or
/// was stopped still gives its stream, since the tool may have been
/// called before it went wrong.
pub fn carry(cli: Cli, project: &Path, input: &Value) -> Result<Reply, Failed> {
    let mut c = quiet(cli.exe);
    c.arg("-p")
        .arg(cloud::ask(input))
        .args(["--output-format", "stream-json", "--verbose"])
        .args(["--model", MODEL])
        .args(["--tools", ALLOWED])
        .args(["--allowedTools", ALLOWED])
        .arg("--strict-mcp-config")
        .arg("--no-session-persistence")
        .arg("--disable-slash-commands")
        .args(["--setting-sources", "project,local"])
        .args(["--settings", SETTINGS])
        .args(["--system-prompt", SYSTEM])
        // Nobody is there to say yes, so the review decides, as it does in
        // the human's own sessions. Never a mode that skips the question.
        .args([
            "--permission-mode",
            if reads(input) { "default" } else { "auto" },
        ])
        .current_dir(project);
    for k in cli.unset {
        c.env_remove(k);
    }
    // The helper works with the Claude login. A local server's address
    // left in the environment would send that login, and the work, there.
    for k in horadric_core::backend::LOCAL_ENV {
        c.env_remove(k);
    }
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("HORADRIC_") {
            c.env_remove(k);
        }
    }
    let began = Instant::now();
    let ran = ran(c, LONGEST).map_err(|e| Failed {
        why: format!("cannot start claude: {e}"),
        reply: None,
        // It never ran, so the cloud was never asked.
        unmade: true,
    })?;
    let mut trouble = match ran.end {
        End::Done(status) if status.success() => None,
        End::Done(status) => Some(format!("claude ended with {status}")),
        End::Stopped => Some(format!(
            "claude was stopped after {} seconds",
            LONGEST.as_secs()
        )),
        End::Lost(e) => Some(format!("claude could not be waited for: {e}")),
    };
    let stream = ran.out;
    let secs = began.elapsed().as_secs_f32();
    let last = stream
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l.trim()).ok())
        .rfind(|v| v["type"] == "result");
    let usage = last.as_ref().map(|v| &v["usage"]);
    let tokens = [
        "input_tokens",
        "cache_creation_input_tokens",
        "cache_read_input_tokens",
        "output_tokens",
    ]
    .iter()
    .filter_map(|k| usage?[*k].as_u64())
    .sum();
    // Not logged in, or out of usage: the turn itself says so.
    if let Some(v) = last.filter(|v| v["is_error"].as_bool().unwrap_or(false)) {
        if let Some(said) = v["result"].as_str().filter(|s| !s.trim().is_empty()) {
            trouble = Some(tasks::one_line(said));
        }
    }
    Ok(Reply {
        stream,
        secs,
        tokens,
        trouble,
    })
}

/// What the tool answered one call with `input`, and what the call cost.
/// Believed only when the helper made that one call and no other: an
/// answer to the right call says nothing of what a misled helper did to
/// another trigger before it.
pub fn call(cli: Cli, project: &Path, input: &Value) -> Result<(Value, Reply), Failed> {
    let reply = carry(cli, project, input)?;
    if let Err(why) = cloud::one_as_asked(input, &reply.stream) {
        return Err(Failed::after(reply, why));
    }
    match cloud::tool_result(&reply.stream) {
        Ok(result) => Ok((result, reply)),
        Err(e) => Err(Failed::after(reply, e)),
    }
}

fn cut(text: &str) -> String {
    match text.char_indices().nth(300) {
        Some((at, _)) => format!("{}...", &text[..at]),
        None => text.to_string(),
    }
}

/// The triggers of the account's first page. [`list_all`] says whether
/// that is all of them.
pub fn list(cli: Cli, project: &Path) -> Result<(Vec<Trigger>, Reply), Failed> {
    let (result, reply) = call(cli, project, &cloud::call("list", None, None))?;
    Ok((cloud::triggers(&result), reply))
}

/// The triggers of the account as one list call gives them, and whether
/// that is all of them. One call and no more: how the cloud takes a next
/// page is not known, and a guessed argument would be a call that was not
/// asked for.
pub fn list_all(cli: Cli, project: &Path) -> Result<(Listed, Reply), Failed> {
    let (result, reply) = call(cli, project, &cloud::call("list", None, None))?;
    Ok((cloud::listed(&result), reply))
}

/// Makes the trigger for `spec`. A model carried the body, so the run is
/// believed only when it made that one call and no other. When it did
/// not, the triggers its own create was answered with, under the name
/// asked for, are disabled, and nothing else is touched: a trigger the
/// helper listed, ran or changed is the human's own, and the error names
/// the calls so they can look.
pub fn create(cli: Cli, project: &Path, spec: &Spec) -> Result<(Trigger, Reply), Failed> {
    let input = cloud::call("create", None, Some(&cloud::create_body(spec)));
    let reply = carry(cli, project, &input)?;
    let made = cloud::made(&reply.stream, &spec.name);
    let Err(wrong) = cloud::one_as_asked(&input, &reply.stream) else {
        let result = match cloud::tool_result(&reply.stream) {
            Ok(result) => result,
            Err(e) => {
                return Err(Failed {
                    unmade: made.nothing(),
                    ..Failed::after(reply, e)
                })
            }
        };
        return match cloud::triggers(&result).into_iter().next() {
            Some(trigger) => Ok((trigger, reply)),
            None => {
                let why = format!(
                    "the cloud answered with no trigger: {}",
                    cut(&result.to_string())
                );
                Err(Failed::after(reply, why))
            }
        };
    };
    let (mut off, mut left) = (Vec::new(), Vec::new());
    for t in &made.ours {
        match disable(cli, project, &t.id) {
            Ok(_) => off.push(t.id.clone()),
            Err(e) => left.push(format!(
                "{} could not be disabled ({}), do it at {}",
                t.id,
                e.why,
                cloud::link(&t.id)
            )),
        }
    }
    for t in &made.others {
        left.push(format!(
            "{} was made under the name \"{}\" and left as it is, see {}",
            t.id,
            cut(&t.name),
            cloud::link(&t.id)
        ));
    }
    let mut why = format!("{wrong}.");
    if !off.is_empty() {
        why.push_str(&format!(" What it made was disabled: {}.", off.join(", ")));
    }
    for one in &left {
        why.push_str(&format!(" {one}."));
    }
    if made.unknown {
        why.push_str(" It may have made a trigger its answer does not show.");
    }
    if made.nothing() {
        why.push_str(" The cloud made no trigger.");
    }
    Err(Failed {
        unmade: left.is_empty() && !made.unknown,
        ..Failed::after(reply, why)
    })
}

/// Makes the trigger for `spec` to fire once, [`AHEAD`] from now, whatever
/// time the spec names, and says when that is. The time is taken here,
/// after everything the caller did to build the spec: one taken before a
/// list for the environment has passed by the time the cloud reads it.
pub fn create_soon(
    cli: Cli,
    project: &Path,
    spec: &Spec,
) -> Result<((Trigger, u64), Reply), Failed> {
    let at = unix_now() + AHEAD;
    let spec = Spec {
        when: When::Once(at),
        ..spec.clone()
    };
    create(cli, project, &spec).map(|(trigger, reply)| ((trigger, at), reply))
}

/// Stops a trigger from firing. It stays in the web list, the one place
/// it can be deleted.
pub fn disable(cli: Cli, project: &Path, id: &str) -> Result<((), Reply), Failed> {
    let body = json!({"enabled": false});
    let (result, reply) = call(cli, project, &cloud::call("update", Some(id), Some(&body)))?;
    // Believed only when the cloud says so itself.
    match cloud::triggers(&result).first() {
        Some(t) if t.id == id && !t.enabled => Ok(((), reply)),
        _ => {
            let why = format!(
                "the cloud did not say {id} is off: {}",
                cut(&result.to_string())
            );
            Err(Failed::after(reply, why))
        }
    }
}

/// Fires a trigger now, beside its clock.
pub fn run(cli: Cli, project: &Path, id: &str) -> Result<((), Reply), Failed> {
    call(cli, project, &cloud::call("run", Some(id), None)).map(|(_, reply)| ((), reply))
}

/// The runs of a trigger, and the answer as it came, for what
/// `cloud::runs` does not keep.
pub fn runs(cli: Cli, project: &Path, id: &str) -> Result<((Vec<Run>, Value), Reply), Failed> {
    let (result, reply) = call(cli, project, &cloud::call("list_runs", Some(id), None))?;
    Ok(((cloud::runs(&result), result), reply))
}

/// The log of one run: lines of text, newest last, as the cloud wrote
/// them. It quotes whatever the run read, so it is shown and never
/// followed.
pub fn run_log(cli: Cli, project: &Path, session: &str) -> Result<(String, Reply), Failed> {
    let (_, reply) = call(cli, project, &cloud::run_log(session))?;
    match cloud::tool_text(&reply.stream) {
        Some(said) => Ok((said, reply)),
        None => Err(Failed::after(reply, "the run has no log yet".into())),
    }
}

/// The environment a new trigger runs in, taken from those the account
/// has: one that already ran this repository, else the newest listed.
/// None when the account has no trigger to learn one from.
pub fn environment(triggers: &[Trigger], repo: &str) -> Option<String> {
    let of = |t: &Trigger| t.environment.clone();
    triggers
        .iter()
        .filter(|t| t.repo.as_deref() == Some(repo))
        .find_map(of)
        .or_else(|| triggers.iter().find_map(of))
}

/// The model's full name as the cloud takes it, from the name a quest's
/// `Model:` line gives: the newest of that family Horadric knows of
/// ([`horadric_core::usage::newest_of`], which falls back on the built in
/// list for a family the CLI did not offer). Sonnet where it names none.
pub fn model(name: Option<&str>) -> String {
    let family = name
        .filter(|f| matches!(*f, "haiku" | "opus"))
        .unwrap_or("sonnet");
    // The built in list has every family named here, so the alias is only
    // a last word that still names a model.
    horadric_core::usage::newest_of(family).unwrap_or_else(|| family.to_string())
}

/// Runs git in `dir` for `limit` at most. With `ssh`, the command git
/// reaches a remote with over ssh.
fn git_as(
    dir: &Path,
    args: &[&str],
    limit: Duration,
    ssh: Option<String>,
) -> Result<String, String> {
    let mut c = quiet("git");
    c.args(args)
        .current_dir(dir)
        // A question about a login would wait for ever behind no console,
        // and the credential manager would ask in a window of its own.
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never");
    if let Some(ssh) = ssh {
        c.env("GIT_SSH_COMMAND", ssh);
    }
    let ran = ran(c, limit).map_err(|e| format!("cannot run git: {e}"))?;
    let verb = args.first().copied().unwrap_or_default();
    match ran.end {
        End::Done(status) if status.success() => Ok(ran.out),
        End::Done(_) => Err(match ran.err.trim() {
            "" => format!("git {} failed", args.join(" ")),
            said => said.to_string(),
        }),
        End::Stopped => Err(format!(
            "git {verb} was stopped after {} seconds",
            limit.as_secs()
        )),
        End::Lost(e) => Err(format!("git {verb} could not be waited for: {e}")),
    }
}

/// Git that answers from the disk.
fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    git_as(dir, args, LISTING, None)
}

/// Git that asks the remote. Over ssh it must fail and not ask: for a
/// passphrase, or whether an unknown host is to be trusted.
fn git_remote(dir: &Path, args: &[&str], limit: Duration) -> Result<String, String> {
    git_as(dir, args, limit, ssh_unasked(dir))
}

/// The ssh command of this repository with the asking turned off. The
/// variable that carries it wins over the repository's own setting, so
/// that setting is read and kept: on Windows it is often what points git
/// at the ssh that holds the keys. None where git is told its ssh in a
/// way that takes no such option, and the limit alone must do.
fn ssh_unasked(dir: &Path) -> Option<String> {
    let set = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
    let own = set("GIT_SSH_COMMAND").or_else(|| {
        git(dir, &["config", "--get", "core.sshCommand"])
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    });
    match own {
        Some(own) => Some(format!("{own} -o BatchMode=yes")),
        None if set("GIT_SSH").is_some() => None,
        None => Some("ssh -o BatchMode=yes".to_string()),
    }
}

/// What must be known before a quest of `project` is sent. Nothing here
/// asks the network: the unpushed commits are counted against what the
/// last fetch or push left.
pub fn facts(claude: Option<&Path>, project: &Path) -> Facts {
    let cli = claude.and_then(|exe| {
        let mut c = quiet(exe);
        c.arg("--version");
        cloud::version(&ran(c, LISTING).ok()?.out)
    });
    let remotes = format!("--remotes={REMOTE}");
    // A repository with no commit has none to push either.
    let unpushed = git(project, &["rev-list", "--count", "HEAD", "--not", &remotes])
        .ok()
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or(0);
    Facts {
        cli,
        repo: cloud::repo_url(&handoff::remote_urls(project)),
        unpushed,
        out: cloud::out(&tasks::parse(&file::read(project))),
    }
}

/// The project's repository on GitHub, as its triggers name it. Read from
/// the git config, with no look over the network.
pub fn repo(project: &Path) -> Option<String> {
    cloud::repo_url(&handoff::remote_urls(project))
}

/// The `claude/` branches on GitHub now, as `refs/heads/claude/<slug>`.
/// One look over the network, no model.
pub fn heads(project: &Path) -> Result<Vec<String>, String> {
    let listed = git_remote(
        project,
        &["ls-remote", "--heads", REMOTE, "claude/*"],
        LISTING,
    )?;
    Ok(listed
        .lines()
        .filter_map(|l| l.split_whitespace().nth(1))
        .map(str::to_string)
        .collect())
}

/// Fetches a branch the cloud pushed, to `origin/<branch>` here. Nothing
/// is checked out or merged.
pub fn fetch(project: &Path, branch: &str) -> Result<(), String> {
    // Written out in full so a name from the log is never read as a flag.
    let spec = format!("+refs/heads/{branch}:refs/remotes/{REMOTE}/{branch}");
    git_remote(project, &["fetch", "--no-tags", REMOTE, &spec], FETCHING).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trigger(id: &str, repo: &str, environment: Option<&str>) -> Trigger {
        Trigger {
            id: id.into(),
            name: String::new(),
            when: None,
            enabled: true,
            ended: None,
            last_fired: None,
            next_run: None,
            created: None,
            repo: Some(repo.into()),
            model: None,
            prompt: None,
            environment: environment.map(str::to_string),
        }
    }

    #[test]
    fn the_environment_of_the_same_repository_wins() {
        let all = [
            trigger("trig_1", "https://github.com/acme/other", Some("env_1")),
            trigger("trig_2", "https://github.com/acme/widgets", None),
            trigger("trig_3", "https://github.com/acme/widgets", Some("env_3")),
        ];
        let of = |repo| environment(&all, repo);
        assert_eq!(
            of("https://github.com/acme/widgets").as_deref(),
            Some("env_3")
        );
        assert_eq!(of("https://github.com/acme/new").as_deref(), Some("env_1"));
        assert_eq!(environment(&[], "https://github.com/acme/new"), None);
    }

    /// `cmd` running `line`, quoted as cmd reads it.
    #[cfg(windows)]
    fn cmd(line: &str) -> Command {
        let mut c = quiet("cmd");
        c.args(["/d", "/c", line]);
        c
    }

    #[cfg(windows)]
    #[test]
    fn a_run_past_its_limit_is_stopped_with_all_it_started() {
        // Ping is started by cmd and holds its pipes: were cmd alone
        // stopped, the output would not end for a minute.
        let began = Instant::now();
        let ran = ran(
            cmd("echo first& ping -n 60 127.0.0.1"),
            Duration::from_secs(1),
        )
        .unwrap();
        assert!(matches!(ran.end, End::Stopped));
        assert!(ran.out.contains("first"));
        assert!(ran.whole, "something still holds the output");
        assert!(began.elapsed() < Duration::from_secs(30));
    }

    #[cfg(windows)]
    #[test]
    fn output_held_by_what_a_process_left_behind_is_not_waited_for() {
        // Cmd is gone at once and ping lives on with its pipes.
        let began = Instant::now();
        let ran = ran(
            cmd("echo first& start /b ping -n 12 127.0.0.1"),
            Duration::from_secs(30),
        )
        .unwrap();
        assert!(matches!(ran.end, End::Done(status) if status.success()));
        assert!(ran.out.contains("first"));
        assert!(!ran.whole);
        assert!(began.elapsed() < Duration::from_secs(9));
    }

    #[test]
    fn a_process_that_ends_gives_both_its_outputs() {
        let mut c = quiet("git");
        c.arg("--version");
        let ran = ran(c, LISTING).unwrap();
        assert!(matches!(ran.end, End::Done(status) if status.success()));
        assert!(ran.out.starts_with("git version"));
        assert!(ran.whole && ran.err.is_empty());
        assert!(ran_missing().is_err());
    }

    fn ran_missing() -> io::Result<Ran> {
        ran(quiet("horadric-no-such-program"), LISTING)
    }

    #[test]
    fn a_quest_model_becomes_the_full_name() {
        assert!(model(Some("haiku")).starts_with("claude-haiku-"));
        assert!(model(Some("opus")).starts_with("claude-opus-"));
        assert!(model(None).starts_with("claude-sonnet-"));
    }
}
