//! The process side of the cloud: the headless `claude -p` that carries
//! one call of the `RemoteTrigger` tool, and the git that tells what the
//! cloud may be sent and what it pushed back. What is asked and how an
//! answer reads is in `horadric_core::cloud`; nothing here decides.
//!
//! Every call is a whole model turn on the human's subscription, so
//! nothing here loops, retries or runs on a timer.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use horadric_core::cloud::{self, Facts, Run, Spec, Trigger};
use horadric_core::{handoff, tasks};
use serde_json::{json, Value};

use crate::tasks as file;

/// How long one call may take before the helper is stopped.
pub const LONGEST: Duration = Duration::from_secs(90);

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

/// Runs the helper for one call of the tool with `input`, in `project`.
/// An error only when `claude` cannot be started: a run that failed or
/// was stopped still gives its stream, since the tool may have been
/// called before it went wrong.
pub fn carry(cli: Cli, project: &Path, input: &Value) -> Result<Reply, Failed> {
    let unstarted = |why: String| Failed { why, reply: None };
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
        .args(["--permission-mode", if reads(input) { "default" } else { "auto" }])
        .current_dir(project)
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for k in cli.unset {
        c.env_remove(k);
    }
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("HORADRIC_") {
            c.env_remove(k);
        }
    }
    let mut child = c
        .spawn()
        .map_err(|e| unstarted(format!("cannot start claude: {e}")))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| unstarted("claude has no output".into()))?;
    let reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout.read_to_end(&mut bytes);
        String::from_utf8_lossy(&bytes).into_owned()
    });
    let began = Instant::now();
    let mut trouble = loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break None,
            Ok(Some(status)) => break Some(format!("claude ended with {status}")),
            Ok(None) if began.elapsed() < LONGEST => thread::sleep(Duration::from_millis(50)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                break Some(format!(
                    "claude was stopped after {} seconds",
                    LONGEST.as_secs()
                ));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                break Some(format!("claude could not be waited for: {e}"));
            }
        }
    };
    let stream = reader.join().unwrap_or_default();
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
/// The call the model made is checked against the one asked for, so an
/// answer about another trigger or another action is never believed.
pub fn call(cli: Cli, project: &Path, input: &Value) -> Result<(Value, Reply), Failed> {
    let reply = carry(cli, project, input)?;
    let result = match cloud::tool_result(&reply.stream) {
        Ok(result) => result,
        Err(e) => return Err(Failed::after(reply, e)),
    };
    let echoed = cloud::tool_input(&reply.stream).unwrap_or(Value::Null);
    if !cloud::sent_as_asked(input, &echoed) {
        let why = format!(
            "the helper did not make the call it was asked to make (it sent {})",
            cut(&echoed.to_string())
        );
        return Err(Failed::after(reply, why));
    }
    Ok((result, reply))
}

fn cut(text: &str) -> String {
    match text.char_indices().nth(300) {
        Some((at, _)) => format!("{}...", &text[..at]),
        None => text.to_string(),
    }
}

/// Every trigger of the account.
pub fn list(cli: Cli, project: &Path) -> Result<(Vec<Trigger>, Reply), Failed> {
    let (result, reply) = call(cli, project, &cloud::call("list", None, None))?;
    Ok((cloud::triggers(&result), reply))
}

/// The ids of every trigger a helper run was answered with: after a
/// create gone wrong, those that may have been made.
fn answered(stream: &str) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    let lines = stream
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l.trim()).ok())
        .filter(|v| v["type"] == "user");
    for v in lines {
        let mut texts: Vec<String> = Vec::new();
        for detail in [&v["tool_use_result"], &v["toolUseResult"]] {
            texts.extend(detail["json"].as_str().map(str::to_string));
        }
        for block in v["message"]["content"].as_array().into_iter().flatten() {
            let content = &block["content"];
            let parts = content.as_array().into_iter().flatten();
            for text in parts.filter_map(|b| b["text"].as_str()).chain(content.as_str()) {
                texts.push(text.split_once('\n').map_or(text, |(_, body)| body).into());
            }
        }
        for text in texts {
            let Some(read) = cloud::leading_json(&text) else {
                continue;
            };
            for t in cloud::triggers(&read) {
                if !ids.contains(&t.id) {
                    ids.push(t.id);
                }
            }
        }
    }
    ids
}

/// Makes the trigger for `spec`. A model carried the body, so the call it
/// made is checked against the one asked for: when it differs, or the
/// tool was called more than once, whatever was made is disabled and the
/// error says so.
pub fn create(cli: Cli, project: &Path, spec: &Spec) -> Result<(Trigger, Reply), Failed> {
    let input = cloud::call("create", None, Some(&cloud::create_body(spec)));
    let reply = carry(cli, project, &input)?;
    let times = cloud::calls(&reply.stream);
    let echoed = cloud::tool_input(&reply.stream);
    let wrong = if times > 1 {
        Some(format!("The helper called the tool {times} times"))
    } else if echoed
        .as_ref()
        .is_some_and(|e| !cloud::sent_as_asked(&input, e))
    {
        Some("The helper changed what it was asked to send".to_string())
    } else {
        None
    };
    if let Some(wrong) = wrong {
        let made = answered(&reply.stream);
        if made.is_empty() {
            let why = format!("{wrong}, and the cloud made no trigger.");
            return Err(Failed::after(reply, why));
        }
        let mut left = Vec::new();
        for id in &made {
            if let Err(e) = disable(cli, project, id) {
                left.push(format!("{id} ({})", e.why));
            }
        }
        let why = match left.is_empty() {
            true => format!(
                "{wrong}, so {} was disabled. Nothing was sent.",
                made.join(", ")
            ),
            false => format!(
                "{wrong}, and disabling failed for {}. Disable it at {}",
                left.join(", "),
                cloud::link(&made[0])
            ),
        };
        return Err(Failed::after(reply, why));
    }
    let result = match cloud::tool_result(&reply.stream) {
        Ok(result) => result,
        Err(e) => return Err(Failed::after(reply, e)),
    };
    match cloud::triggers(&result).into_iter().next() {
        Some(trigger) => Ok((trigger, reply)),
        None => {
            let why = format!(
                "the cloud answered with no trigger: {}",
                cut(&result.to_string())
            );
            Err(Failed::after(reply, why))
        }
    }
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
/// `Model:` line gives. Sonnet where it names none.
pub fn model(name: Option<&str>) -> &'static str {
    match name {
        Some("haiku") => "claude-haiku-5-5",
        Some("opus") => "claude-opus-5-5",
        _ => "claude-sonnet-5-5",
    }
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = quiet("git")
        .args(args)
        .current_dir(dir)
        // A question about a login would wait for ever behind no console.
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
    }
    let said = String::from_utf8_lossy(&out.stderr).trim().to_string();
    Err(match said.is_empty() {
        true => format!("git {} failed", args.join(" ")),
        false => said,
    })
}

/// What must be known before a quest of `project` is sent. Nothing here
/// asks the network: the unpushed commits are counted against what the
/// last fetch or push left.
pub fn facts(claude: Option<&Path>, project: &Path) -> Facts {
    let cli = claude.and_then(|exe| {
        let out = quiet(exe).arg("--version").output().ok()?;
        cloud::version(&String::from_utf8_lossy(&out.stdout))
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

/// The `claude/` branches on GitHub now, as `refs/heads/claude/<slug>`.
/// One look over the network, no model.
pub fn heads(project: &Path) -> Result<Vec<String>, String> {
    let listed = git(project, &["ls-remote", "--heads", REMOTE, "claude/*"])?;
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
    git(project, &["fetch", "--no-tags", REMOTE, &spec]).map(|_| ())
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
        assert_eq!(of("https://github.com/acme/widgets").as_deref(), Some("env_3"));
        assert_eq!(of("https://github.com/acme/new").as_deref(), Some("env_1"));
        assert_eq!(environment(&[], "https://github.com/acme/new"), None);
    }

    #[test]
    fn every_trigger_a_run_was_answered_with_is_found() {
        let answer = |id: &str, how: &str| {
            let body = format!("{{\"id\":\"{id}\",\"name\":\"horadric: x\"}}");
            match how {
                "detail" => json!({"type": "user", "tool_use_result": {"status": 200, "json": body},
                    "message": {"content": [{"type": "tool_result", "content": "HTTP 200"}]}}),
                _ => json!({"type": "user", "message": {"content": [
                    {"type": "tool_result", "content": format!("HTTP 200\n{body}\n\nScheduled: once")}]}}),
            }
        };
        let stream = format!(
            "{}\nnot json\n{}\n{}\n",
            answer("trig_1", "detail"),
            answer("trig_2", "text"),
            answer("trig_1", "text")
        );
        assert_eq!(answered(&stream), ["trig_1", "trig_2"]);
        assert!(answered("{\"type\":\"result\"}").is_empty());
    }

    #[test]
    fn a_quest_model_becomes_the_full_name() {
        assert_eq!(model(Some("haiku")), "claude-haiku-5-5");
        assert_eq!(model(Some("opus")), "claude-opus-5-5");
        assert_eq!(model(None), "claude-sonnet-5-5");
    }
}
