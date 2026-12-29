//! Reads and writes `%APPDATA%\Horadric\state.json`, or `Horadric-dev` for a
//! dev instance, which must never load or overwrite the real sessions.

use std::fs;
use std::path::{Path, PathBuf};

use horadric_core::chronicle;
use horadric_core::history::{self, History};
use horadric_core::journal::{self, Entry};
use horadric_core::spend::Sitting;
use horadric_core::SavedState;

pub(crate) fn dir() -> Option<PathBuf> {
    horadric_hooks::state_dir()
}

/// The same folder under `%LOCALAPPDATA%`, for what should not roam with
/// the profile: the programs session hosts run from.
pub(crate) fn local_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|a| PathBuf::from(a).join(horadric_hooks::state_name()))
}

pub fn load() -> SavedState {
    let Some(dir) = dir() else {
        return SavedState::default();
    };
    let path = dir.join("state.json");
    match fs::read(&path) {
        Ok(bytes) => {
            let (state, damaged) = SavedState::read(&bytes);
            if damaged {
                set_aside(&path);
            }
            state
        }
        // Before the state file, recent projects had a file of their own.
        Err(_) => SavedState {
            recent: fs::read(dir.join("recent.json"))
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default(),
            ..Default::default()
        },
    }
}

/// Keeps a state file that did not read whole as `state.json.bad-<secs>`,
/// so the next save leaves what was lost where a human can get it back.
fn set_aside(path: &Path) {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let _ = fs::copy(path, path.with_extension(format!("json.bad-{secs}")));
}

/// Writes the settings Horadric hands each `claude` it starts with
/// `--settings`: `horadric status` as the status line, run from `exe`, and
/// the reviews folder open without a prompt, since a runeword's reviewer
/// writes there and the session it reviewed reads it back, both unattended.
/// Photos the phone sends land in `portal-attach`, outside the project, and
/// the agent reads them without asking: the phone sent them to be read.
/// Only those sessions get it, so a `claude` started anywhere else keeps
/// its own. Written on every start, since `exe` moves with an install or a
/// reload.
pub fn write_status_settings(exe: &Path) -> Option<PathBuf> {
    let dir = dir()?;
    fs::create_dir_all(&dir).ok()?;
    let path = dir.join("claude-settings.json");
    fs::write(&path, status_settings(exe, &dir).to_string()).ok()?;
    Some(path)
}

fn status_settings(exe: &Path, dir: &Path) -> serde_json::Value {
    let reviews = rule_path(&dir.join("reviews"));
    let attach = rule_path(&dir.join("portal-attach"));
    serde_json::json!({
        "statusLine": { "type": "command", "command": exe_command(exe, "status"), "padding": 0 },
        "permissions": { "allow": [
            format!("Read({reviews})"),
            format!("Edit({reviews})"),
            format!("Read({attach})"),
        ] }
    })
}

/// `extra` laid over `base`: objects merge key by key, lists add up and
/// anything else in `extra` wins. Claude Code takes one `--settings`, so
/// what a session needs beyond the status settings goes into one file.
pub fn merge_settings(base: &serde_json::Value, extra: &serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    match (base, extra) {
        (Value::Object(b), Value::Object(e)) => {
            let mut out = b.clone();
            for (k, v) in e {
                let merged = match out.get(k) {
                    Some(old) => merge_settings(old, v),
                    None => v.clone(),
                };
                out.insert(k.clone(), merged);
            }
            Value::Object(out)
        }
        (Value::Array(b), Value::Array(e)) => {
            let mut out = b.clone();
            out.extend(e.iter().filter(|v| !b.contains(v)).cloned());
            Value::Array(out)
        }
        (_, e) => e.clone(),
    }
}

/// Writes the settings of one session that needs more than the status
/// settings at `base` (a lean quest's connectors), as one file of its own,
/// and says where. Rewritten on every start, as the status settings are.
pub fn write_session_settings(
    id: &str,
    base: Option<&Path>,
    extra: &serde_json::Value,
) -> Option<PathBuf> {
    let base = base
        .and_then(|p| fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    let dir = dir()?.join("session-settings");
    fs::create_dir_all(&dir).ok()?;
    // A session reads its file once, at start; a week on, none still needs
    // it, and a resume writes its own again.
    let week = std::time::Duration::from_secs(7 * 86_400);
    for old in fs::read_dir(&dir).into_iter().flatten().flatten() {
        let stale = old
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|m| m.elapsed().ok())
            .is_some_and(|age| age > week);
        if stale {
            let _ = fs::remove_file(old.path());
        }
    }
    let name: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let path = dir.join(format!("{name}.json"));
    fs::write(&path, merge_settings(&base, extra).to_string()).ok()?;
    Some(path)
}

/// The conversations held on a model server, each with its backend,
/// oldest first. Kept beside the state because a conversation outlives
/// its tile: History reopens one long after the session that held it was
/// closed, and it must come back on the server it was held on.
pub type Talks = Vec<(String, horadric_core::backend::Backend)>;

/// How many conversations [`Talks`] keeps before the oldest go.
const TALKS_KEPT: usize = 2000;

const TALKS_FILE: &str = "local-conversations.json";

/// A query: the conversations kept, none when the file is not there.
pub fn local_talks() -> Talks {
    dir()
        .and_then(|d| fs::read(d.join(TALKS_FILE)).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// A command: writes the conversations kept.
pub fn save_local_talks(talks: &Talks) {
    let Some(dir) = dir() else {
        return;
    };
    let body = serde_json::to_vec(talks).unwrap_or_default();
    if let Err(e) = fs::write(dir.join(TALKS_FILE), body) {
        eprintln!("horadric: cannot keep which conversations are local: {e}");
    }
}

/// Notes that `conversation` is held on `backend`. True when the list
/// changed. One of Claude's is never listed, since that is what an
/// unknown conversation is taken for anyway.
pub fn note_talk(
    talks: &mut Talks,
    conversation: &str,
    backend: &horadric_core::backend::Backend,
) -> bool {
    if backend.is_claude() || talks.iter().any(|(c, b)| c == conversation && b == backend) {
        return false;
    }
    talks.retain(|(c, _)| c != conversation);
    talks.push((conversation.to_string(), backend.clone()));
    let over = talks.len().saturating_sub(TALKS_KEPT);
    talks.drain(..over);
    true
}

/// What `conversation` was held on, Claude when it is not listed.
pub fn talk_backend(talks: &Talks, conversation: &str) -> horadric_core::backend::Backend {
    talks
        .iter()
        .find(|(c, _)| c == conversation)
        .map(|(_, b)| b.clone())
        .unwrap_or_default()
}

/// Writes the MCP config Horadric hands each `claude` it starts with
/// `--mcp-config`: `horadric mcp`, run from `exe`, whose tools drive the
/// project's browser pane. It finds its session by the environment it
/// inherits. Written on every start, as the status settings are.
pub fn write_mcp_config(exe: &Path) -> Option<PathBuf> {
    let dir = dir()?;
    fs::create_dir_all(&dir).ok()?;
    let path = dir.join("claude-mcp.json");
    let body = horadric_core::agent::mcp_config(&exe.to_string_lossy());
    fs::write(&path, body.to_string()).ok()?;
    Some(path)
}

/// Claude Code runs the command in a shell that may be Git Bash, cmd or
/// PowerShell. Forward slashes read as a path in all three, and quotes
/// only where a space needs them, since PowerShell takes a quoted first
/// word as a string rather than a program.
pub fn exe_command(exe: &Path, rest: &str) -> String {
    let exe = exe.to_string_lossy().replace('\\', "/");
    if exe.contains(' ') {
        format!("\"{exe}\" {rest}")
    } else {
        format!("{exe} {rest}")
    }
}

/// A folder and all below it, as a permission rule names it. Claude Code
/// matches Windows paths in POSIX form, and `//` starts a path at the root
/// rather than at the project.
fn rule_path(dir: &Path) -> String {
    let posix = dir.to_string_lossy().replace('\\', "/");
    let posix = match posix.split_once(":/") {
        Some((drive, rest)) => format!("{}/{rest}", drive.to_lowercase()),
        None => posix.trim_start_matches('/').to_string(),
    };
    format!("//{}/**", posix.trim_end_matches('/'))
}

/// Writes beside and renames, so a crash or a power cut mid write leaves the
/// previous state rather than half a file.
pub fn save(state: &SavedState) {
    let Some(dir) = dir() else { return };
    let _ = fs::create_dir_all(&dir);
    let tmp = dir.join("state.json.tmp");
    if fs::write(&tmp, state.to_json()).is_ok() {
        let _ = fs::rename(&tmp, dir.join("state.json"));
    }
    let _ = fs::remove_file(dir.join("recent.json"));
}

/// The browser pane's history, or none when there is no file yet.
pub fn load_history() -> History {
    dir()
        .and_then(|d| fs::read(d.join(history::FILE)).ok())
        .map(|b| History::read(&b))
        .unwrap_or_default()
}

/// Writes the browser pane's history the way [`save`] writes the state.
pub fn save_history(h: &History) {
    let Some(dir) = dir() else { return };
    let _ = fs::create_dir_all(&dir);
    let tmp = dir.join(format!("{}.tmp", history::FILE));
    if fs::write(&tmp, h.to_json()).is_ok() {
        let _ = fs::rename(&tmp, dir.join(history::FILE));
    }
}

/// Adds a line to the journal the quest log reads.
pub fn journal(e: &Entry) {
    append(journal::FILE, &e.line());
}

/// Adds a line to the chronicle the quest log reads. It is never trimmed,
/// and `horadric quest` writes it too, from a session's shell, where a
/// failure must not fail the report, so it says nothing either way.
pub fn chronicle(r: &chronicle::Record) {
    append(chronicle::FILE, &r.line());
}

fn append(file: &str, line: &str) {
    use std::io::Write;
    let Some(dir) = dir() else { return };
    let _ = fs::create_dir_all(&dir);
    let file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(file));
    if let Ok(mut f) = file {
        let _ = f.write_all(line.as_bytes());
    }
}

/// The journal's lines from `since` on, in Unix seconds.
pub fn journal_since(since: u64) -> Vec<Entry> {
    let Some(dir) = dir() else {
        return Vec::new();
    };
    let text = fs::read_to_string(dir.join(journal::FILE)).unwrap_or_default();
    let mut entries = journal::parse(&text);
    entries.retain(|e| e.at >= since);
    entries
}

/// Every line of the chronicle, for the quest log.
pub fn chronicle_all() -> Vec<chronicle::Record> {
    let Some(dir) = dir() else {
        return Vec::new();
    };
    chronicle::parse(&fs::read_to_string(dir.join(chronicle::FILE)).unwrap_or_default())
}

/// The record of what the quest `id` of the project `key` spent: every
/// conversation the chronicle saw a turn of under it, and `live`, ones
/// whose turn has not ended and so has no turn in it yet. None when
/// nothing counts.
pub fn spent(
    records: &[chronicle::Record],
    key: &str,
    id: &str,
    title: &str,
    live: Vec<(String, String)>,
    now: u64,
) -> Option<chronicle::Record> {
    let mut seen = live;
    for c in chronicle::conversations(records, key, id) {
        if !seen.iter().any(|(s, _)| *s == c.0) {
            seen.push(c);
        }
    }
    let sittings: Vec<Sitting> = seen
        .into_iter()
        .filter_map(|(conversation, cwd)| {
            let spend = horadric_hooks::transcript::spend(&cwd, &conversation)?;
            (!spend.is_empty()).then_some(Sitting {
                conversation,
                spend,
            })
        })
        .collect();
    (!sittings.is_empty()).then(|| chronicle::Record {
        at: now,
        project: key.to_string(),
        quest: id.to_string(),
        title: title.to_string(),
        what: chronicle::Happened::Spent { sittings },
    })
}

/// Drops the journal's lines older than a week, the way [`save`] writes.
pub fn trim_journal(now: u64) {
    let Some(dir) = dir() else { return };
    let path = dir.join(journal::FILE);
    let Ok(text) = fs::read_to_string(&path) else {
        return;
    };
    if let Some(kept) = journal::trimmed(&text, now) {
        let tmp = dir.join("journal.jsonl.tmp");
        if fs::write(&tmp, kept).is_ok() {
            let _ = fs::rename(&tmp, &path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_local_conversation_is_remembered_with_its_server() {
        use horadric_core::backend::Backend;
        let on = |server: &str| Backend::Local {
            server: server.into(),
        };
        let mut talks = Talks::new();
        assert!(!note_talk(&mut talks, "a", &Backend::Claude));
        assert!(note_talk(&mut talks, "a", &on("http://localhost:11434")));
        assert!(!note_talk(&mut talks, "a", &on("http://localhost:11434")));
        assert!(note_talk(&mut talks, "b", &on("http://gpu-box:8000")));
        assert_eq!(talk_backend(&talks, "a"), on("http://localhost:11434"));
        assert_eq!(talk_backend(&talks, "never seen"), Backend::Claude);
        // Moved to another server, it is listed once, as the newest.
        assert!(note_talk(&mut talks, "a", &on("http://gpu-box:8000")));
        assert_eq!(talks.len(), 2);
        assert_eq!(talks[1].0, "a");
        for i in 0..TALKS_KEPT {
            note_talk(&mut talks, &format!("c{i}"), &on("http://gpu-box:8000"));
        }
        assert_eq!(talks.len(), TALKS_KEPT);
        assert_eq!(talk_backend(&talks, "b"), Backend::Claude);
        let read: Talks = serde_json::from_slice(&serde_json::to_vec(&talks).unwrap()).unwrap();
        assert_eq!(read, talks);
    }

    #[test]
    fn a_rule_path_is_posix_from_the_root() {
        assert_eq!(
            rule_path(Path::new(r"C:\Users\me\AppData\Roaming\Horadric\reviews")),
            "//c/Users/me/AppData/Roaming/Horadric/reviews/**"
        );
        assert_eq!(
            rule_path(Path::new(r"D:\My Data\reviews\")),
            "//d/My Data/reviews/**"
        );
    }

    #[test]
    fn sessions_read_phone_photos_without_asking() {
        let s = status_settings(
            Path::new(r"C:\h\horadric.exe"),
            Path::new(r"C:\Users\me\AppData\Roaming\Horadric"),
        );
        let allow = s["permissions"]["allow"].as_array().unwrap();
        assert!(allow
            .iter()
            .any(|r| r == "Read(//c/Users/me/AppData/Roaming/Horadric/portal-attach/**)"));
        assert!(!allow.iter().any(|r| r
            .as_str()
            .is_some_and(|r| r.starts_with("Edit") && r.contains("portal-attach"))));
    }

    #[test]
    fn a_lean_quest_keeps_its_status_line_and_adds_its_switches() {
        let base = serde_json::json!({
            "statusLine": {"type": "command", "command": "h status"},
            "permissions": {"allow": ["Read(a)"]},
            "deniedMcpServers": [{"serverName": "x"}]
        });
        let extra = serde_json::json!({
            "disableClaudeAiConnectors": true,
            "deniedMcpServers": [{"serverName": "x"}, {"serverName": "claude.ai Slack"}],
            "permissions": {"allow": ["Read(b)"]}
        });
        assert_eq!(
            merge_settings(&base, &extra),
            serde_json::json!({
                "statusLine": {"type": "command", "command": "h status"},
                "permissions": {"allow": ["Read(a)", "Read(b)"]},
                "deniedMcpServers": [{"serverName": "x"}, {"serverName": "claude.ai Slack"}],
                "disableClaudeAiConnectors": true
            })
        );
        assert_eq!(merge_settings(&base, &serde_json::json!({})), base);
    }

    #[test]
    fn the_status_command_quotes_only_for_a_space() {
        assert_eq!(
            exe_command(
                Path::new(r"C:\Users\me\AppData\Local\Programs\Horadric\horadric.exe"),
                "status"
            ),
            "C:/Users/me/AppData/Local/Programs/Horadric/horadric.exe status"
        );
        assert_eq!(
            exe_command(
                Path::new(r"C:\Program Files\Horadric\horadric.exe"),
                "status"
            ),
            "\"C:/Program Files/Horadric/horadric.exe\" status"
        );
    }
}
