//! Asking a small model one thing, for the app's own errands: tidying
//! dictation, titling conversations. A model served on this PC or the
//! local network is asked first where the human lets the helper jobs
//! use one, since it costs no Claude tokens and no `claude` start up.
//! Words that must stay local are asked of it whatever that switch
//! says. Haiku through the human's own `claude` is the way
//! back, run with no tools, hooks, MCP servers or saved session, so it is
//! no session of theirs and leaves no transcript to list.

use std::io::Read;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// Who may be asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// A local model first, Haiku when it gives nothing usable.
    Either,
    /// A local model or nobody: the words belong to a session that runs
    /// locally so they stay off Anthropic, and no title is better than a
    /// leaked one.
    LocalOnly,
}

/// The most of an errand's time a local model gets while Haiku is still
/// to be tried after it.
const LOCAL_MOST: Duration = Duration::from_secs(20);

/// Under this, `claude` could not even start, so Haiku is not tried.
const HAIKU_LEAST: Duration = Duration::from_secs(2);

/// How long the local model gets of `longest`. Half when Haiku comes
/// after, so a slow local model leaves Haiku time to start and answer
/// within the same cap.
fn local_share(longest: Duration, reach: Reach) -> Duration {
    match reach {
        Reach::LocalOnly => longest,
        Reach::Either => (longest / 2).min(LOCAL_MOST),
    }
}

/// The first reply `check` takes: the local model's, else Haiku's where
/// `reach` allows it, both within `longest` together. Each asker is given
/// how long it has. `check` stands in front of both, so a local model
/// that answers nonsense falls through to Haiku.
fn first_good<T>(
    reach: Reach,
    longest: Duration,
    local: impl FnOnce(Duration) -> Option<String>,
    haiku: impl FnOnce(Duration) -> Option<String>,
    check: impl Fn(&str) -> Option<T>,
) -> Option<T> {
    let began = Instant::now();
    if let Some(good) = local(local_share(longest, reach)).and_then(|r| check(&r)) {
        return Some(good);
    }
    if reach == Reach::LocalOnly {
        return None;
    }
    let left = longest.saturating_sub(began.elapsed());
    if left < HAIKU_LEAST {
        return None;
    }
    haiku(left).and_then(|r| check(&r))
}

/// What `check` makes of the reply to `prompt` under `system`, from a
/// local model or, where `reach` allows, from `model` through `claude`.
/// None when nobody gave a reply `check` takes within `longest`.
pub fn ask_checked<T>(
    model: &str,
    system: &str,
    prompt: &str,
    longest: Duration,
    reach: Reach,
    check: impl Fn(&str) -> Option<T>,
) -> Option<T> {
    first_good(
        reach,
        longest,
        |most| local(reach, system, prompt, most),
        |most| claude(model, system, prompt, most),
        check,
    )
}

/// The local model's reply. Words that may go nowhere else are asked of
/// it even while the helper jobs are kept off local models: the title of
/// a local conversation is made locally or not at all.
fn local(reach: Reach, system: &str, prompt: &str, most: Duration) -> Option<String> {
    match reach {
        Reach::LocalOnly => crate::local_llm::ask_private(system, prompt, most),
        Reach::Either => crate::local_llm::ask(system, prompt, most),
    }
}

/// The reply to `prompt` under `system`, from a local model when one
/// answers, else from `model` through `claude`. None when neither can be
/// asked, fails, or they take longer than `longest` together.
#[allow(dead_code)]
pub fn ask(model: &str, system: &str, prompt: &str, longest: Duration) -> Option<String> {
    ask_checked(model, system, prompt, longest, Reach::Either, said)
}

fn said(reply: &str) -> Option<String> {
    let reply = reply.trim();
    (!reply.is_empty()).then(|| reply.to_string())
}

/// The reply to `prompt` under `system` from `model` through `claude`, or
/// None when it cannot be started, fails, or takes longer than `longest`.
fn claude(model: &str, system: &str, prompt: &str, longest: Duration) -> Option<String> {
    let mut c = Command::new(horadric_pty::headless::claude_exe()?);
    c.arg("-p")
        .arg(prompt)
        .args(["--model", model, "--tools", "", "--strict-mcp-config"])
        .arg("--no-session-persistence")
        .args(["--settings", r#"{"disableAllHooks":true}"#])
        .args(["--system-prompt", system])
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(windows::Win32::System::Threading::CREATE_NO_WINDOW.0);
    for k in horadric_pty::headless::ENV_REMOVE {
        c.env_remove(k);
    }
    // A Horadric started from inside a local session inherits its
    // environment, and Haiku asked through that would go to the local
    // server with the Claude login.
    for k in horadric_core::backend::LOCAL_ENV {
        c.env_remove(k);
    }
    for (k, _) in std::env::vars() {
        if k.starts_with("HORADRIC_") {
            c.env_remove(k);
        }
    }
    let mut child = c.spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = thread::spawn(move || {
        let mut s = String::new();
        let _ = stdout.read_to_string(&mut s);
        s
    });
    let began = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(None) if began.elapsed() < longest => {
                thread::sleep(Duration::from_millis(50));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    reader.join().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    const LONG: Duration = Duration::from_secs(45);

    fn whole(reply: &str) -> Option<String> {
        Some(reply.to_string())
    }

    #[test]
    fn a_good_local_reply_never_starts_haiku() {
        let asked = Cell::new(false);
        let got = first_good(
            Reach::Either,
            LONG,
            |_| Some("local".into()),
            |_| {
                asked.set(true);
                Some("haiku".into())
            },
            whole,
        );
        assert_eq!(got.as_deref(), Some("local"));
        assert!(!asked.get());
    }

    #[test]
    fn no_local_model_falls_back_to_haiku() {
        let got = first_good(
            Reach::Either,
            LONG,
            |_| None,
            |_| Some("haiku".into()),
            whole,
        );
        assert_eq!(got.as_deref(), Some("haiku"));
    }

    #[test]
    fn local_nonsense_falls_through_to_haiku() {
        let check = |r: &str| (r != "nonsense").then(|| r.to_string());
        let got = first_good(
            Reach::Either,
            LONG,
            |_| Some("nonsense".into()),
            |_| Some("haiku".into()),
            check,
        );
        assert_eq!(got.as_deref(), Some("haiku"));
    }

    #[test]
    fn a_private_request_never_reaches_haiku() {
        let asked = Cell::new(false);
        let haiku = |_| {
            asked.set(true);
            Some("haiku".to_string())
        };
        let got = first_good(Reach::LocalOnly, LONG, |_| None, haiku, whole);
        assert_eq!(got, None);
        assert!(!asked.get());
        let check = |_: &str| None::<String>;
        let got = first_good(Reach::LocalOnly, LONG, |_| Some("bad".into()), haiku, check);
        assert_eq!(got, None);
        assert!(!asked.get());
    }

    #[test]
    fn the_local_model_gets_half_unless_it_is_alone() {
        let twelve = Duration::from_secs(12);
        assert_eq!(local_share(twelve, Reach::Either), Duration::from_secs(6));
        assert_eq!(local_share(LONG, Reach::Either), LOCAL_MOST);
        assert_eq!(local_share(LONG, Reach::LocalOnly), LONG);
    }

    #[test]
    fn haiku_gets_what_is_left_and_nothing_when_too_little() {
        let given = Cell::new(Duration::ZERO);
        let haiku = |most| {
            given.set(most);
            Some("haiku".to_string())
        };
        first_good(Reach::Either, LONG, |_| None, haiku, whole);
        assert!(given.get() <= LONG && given.get() > LONG - Duration::from_secs(5));
        let short = Duration::from_secs(1);
        assert_eq!(
            first_good(Reach::Either, short, |_| None, haiku, whole),
            None
        );
    }

    #[test]
    fn an_empty_reply_is_no_reply() {
        assert_eq!(said("  \n"), None);
        assert_eq!(said(" Fix the tiles\n").as_deref(), Some("Fix the tiles"));
    }
}
