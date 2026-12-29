//! Has a small model title conversations in the background and keeps the
//! titles: a session's own at the end of its turns, so its tile and pane
//! carry it, and the ones a history list shows that have none yet. A list
//! that is open when one lands is drawn again with it.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicIsize, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use crate::haiku::Reach;
use horadric_core::retitle::{self, Titles};
use horadric_hooks::transcript::Past;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::InvalidateRect;

/// Asked at once, so a backlog clears in minutes, not an hour.
const WORKERS: usize = 3;

/// Titled per list opening at most: the newest, which are the ones looked
/// for. Older ones are titled as later lists reach them.
const PER_LIST: usize = 60;

/// A title is a few words; a local model gets the first part of this,
/// and Haiku through `claude` starting takes most of the rest.
const LONGEST: Duration = Duration::from_secs(45);

struct Queue {
    waiting: VecDeque<(String, PathBuf, u64)>,
    /// Ids waiting or being titled, so a list opened twice asks once.
    busy: Vec<String>,
    workers: usize,
}

fn queue() -> &'static Mutex<Queue> {
    static Q: OnceLock<Mutex<Queue>> = OnceLock::new();
    Q.get_or_init(|| {
        Mutex::new(Queue {
            waiting: VecDeque::new(),
            busy: Vec::new(),
            workers: 0,
        })
    })
}

/// Counts titles made, so an open list knows to read them again.
static MADE: AtomicU64 = AtomicU64::new(0);

/// The window drawing the last list asked for, drawn again when a title
/// lands.
static VIEW: AtomicIsize = AtomicIsize::new(0);

pub fn made() -> u64 {
    MADE.load(Ordering::Relaxed)
}

/// Told of each title made, by conversation id, to put it on the tiles
/// holding that conversation.
type Landed = Box<dyn Fn(&str, &str) + Send + Sync>;
static LANDED: OnceLock<Landed> = OnceLock::new();

pub fn on_landed(f: impl Fn(&str, &str) + Send + Sync + 'static) {
    let _ = LANDED.set(Box::new(f));
}

/// A session's turn ended with its transcript at `path`: its conversation
/// is titled when it has no title of the model's yet or has doubled since.
/// A `/rename` is never replaced.
pub fn turn_ended(path: &str) {
    let path = std::path::Path::new(path);
    let Some(id) = path.file_stem().and_then(|s| s.to_str()) else {
        return;
    };
    let Ok(len) = std::fs::metadata(path).map(|m| m.len()) else {
        return;
    };
    if !horadric_hooks::transcript::model_titles().wants(id, len) {
        return;
    }
    if horadric_hooks::transcript::tail_title(path).is_some_and(|t| t.custom) {
        return;
    }
    let Ok(mut q) = queue().lock() else {
        return;
    };
    if !q.busy.iter().any(|b| b == id) {
        q.busy.push(id.to_string());
        // Ahead of a history list's backlog: it is the one on screen.
        q.waiting
            .push_front((id.to_string(), path.to_path_buf(), len));
    }
    start(&mut q);
}

fn start(q: &mut Queue) {
    while q.workers < WORKERS && !q.waiting.is_empty() {
        q.workers += 1;
        thread::spawn(work);
    }
}

/// Titles the conversations in `past` that want one, newest first, with
/// `view` drawn again as each lands. A `/rename` is never replaced.
pub fn want(past: &[Past], view: isize) {
    if view != 0 {
        VIEW.store(view, Ordering::Relaxed);
    }
    let titles = horadric_hooks::transcript::model_titles();
    let Ok(mut q) = queue().lock() else {
        return;
    };
    let wanted = past
        .iter()
        .filter(|p| !p.title.custom && titles.wants(&p.id, p.len))
        .take(PER_LIST);
    for p in wanted {
        if !q.busy.contains(&p.id) {
            q.busy.push(p.id.clone());
            q.waiting.push_back((p.id.clone(), p.path.clone(), p.len));
        }
    }
    start(&mut q);
}

fn work() {
    loop {
        let next = queue().lock().ok().and_then(|mut q| {
            let n = q.waiting.pop_front();
            if n.is_none() {
                q.workers -= 1;
            }
            n
        });
        let Some((id, path, len)) = next else {
            return;
        };
        if let Some(title) = title_of(&path) {
            keep(&id, title, len);
        }
        if let Ok(mut q) = queue().lock() {
            q.busy.retain(|b| b != &id);
        }
    }
}

fn title_of(path: &std::path::Path) -> Option<String> {
    let prompt = horadric_hooks::transcript::retitle_input(path)?;
    crate::haiku::ask_checked(
        retitle::MODEL,
        retitle::SYSTEM,
        &prompt,
        LONGEST,
        reach(answered_by(path)),
        retitle::titled,
    )
}

/// Who answered a conversation, as its transcript tells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answered {
    Claude,
    /// A model that is not one of Claude's answered at least once.
    Local,
    /// No reply names a model, or the transcript does not read.
    Unknown,
}

/// Only a conversation every reply of which came from Claude may be shown
/// to Haiku. One that ran locally stays off Anthropic, and so does one
/// that can not be told: it is titled when a local model is up, or when
/// a later turn shows who answers it.
fn reach(answered: Answered) -> Reach {
    match answered {
        Answered::Claude => Reach::Either,
        Answered::Local | Answered::Unknown => Reach::LocalOnly,
    }
}

/// The model that wrote this transcript line, when it is a reply. Claude
/// Code writes replies of its own (a failed request, a limit reached)
/// under the model `<synthetic>`, which tell nothing of who answers.
fn model_of(line: &str) -> Option<String> {
    // Most of a transcript is tool results, not worth parsing.
    if !line.contains(r#""type":"assistant""#) {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    if value.get("type")?.as_str()? != "assistant" {
        return None;
    }
    let model = value.get("message")?.get("model")?.as_str()?;
    (!model.is_empty() && model != "<synthetic>").then(|| model.to_string())
}

/// One reply from a model that is not Claude's is enough: a conversation
/// moved to Claude later still holds what was said in private.
fn answered<'a>(lines: impl Iterator<Item = &'a str>) -> Answered {
    let mut seen = Answered::Unknown;
    for model in lines.filter_map(model_of) {
        if !model.starts_with("claude") {
            return Answered::Local;
        }
        seen = Answered::Claude;
    }
    seen
}

fn answered_by(path: &std::path::Path) -> Answered {
    match std::fs::read(path) {
        Ok(bytes) => answered(String::from_utf8_lossy(&bytes).lines()),
        Err(_) => Answered::Unknown,
    }
}

/// Writes the title in, read again under the lock so workers finishing
/// together keep each other's.
fn keep(id: &str, title: String, len: u64) {
    static WRITING: Mutex<()> = Mutex::new(());
    let Some(state) = horadric_hooks::state_dir() else {
        return;
    };
    let Ok(_held) = WRITING.lock() else {
        return;
    };
    let mut titles = Titles::load(&state);
    titles.put(id, title, len);
    if titles.save(&state).is_err() {
        return;
    }
    if let Some(landed) = LANDED.get() {
        landed(id, &titles.made[id].title);
    }
    MADE.fetch_add(1, Ordering::Relaxed);
    let view = VIEW.load(Ordering::Relaxed);
    if view != 0 {
        unsafe {
            let _ = InvalidateRect(Some(HWND(view as *mut _)), None, false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(model: &str) -> String {
        format!(
            r#"{{"parentUuid":"a","type":"assistant","message":{{"model":"{model}","role":"assistant","content":[]}}}}"#
        )
    }

    const PROMPT: &str = r#"{"type":"user","message":{"role":"user","content":"hi"}}"#;

    #[test]
    fn a_claude_conversation_may_reach_haiku() {
        let lines = [
            PROMPT.to_string(),
            reply("claude-opus-5-5"),
            reply("claude-haiku-4-5"),
        ];
        let a = answered(lines.iter().map(String::as_str));
        assert_eq!(a, Answered::Claude);
        assert_eq!(reach(a), Reach::Either);
    }

    #[test]
    fn one_local_reply_keeps_the_whole_conversation_local() {
        let lines = [
            reply("claude-opus-5-5"),
            reply("qwen3-coder:30b"),
            reply("claude-opus-5-5"),
        ];
        let a = answered(lines.iter().map(String::as_str));
        assert_eq!(a, Answered::Local);
        assert_eq!(reach(a), Reach::LocalOnly);
    }

    #[test]
    fn a_conversation_nobody_answered_stays_local() {
        let lines = [PROMPT.to_string(), reply("<synthetic>")];
        let a = answered(lines.iter().map(String::as_str));
        assert_eq!(a, Answered::Unknown);
        assert_eq!(reach(a), Reach::LocalOnly);
    }

    #[test]
    fn a_model_named_in_a_tool_call_is_not_who_answered() {
        let line = r#"{"type":"user","message":{"role":"user","content":"\"type\":\"assistant\" \"model\":\"llama\""}}"#;
        assert_eq!(model_of(line), None);
        let call = r#"{"type":"assistant","message":{"model":"claude-opus-5-5","content":[{"type":"tool_use","input":{"model":"llama"}}]}}"#;
        assert_eq!(model_of(call).as_deref(), Some("claude-opus-5-5"));
    }
}
