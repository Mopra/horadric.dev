//! The app's side of the `terminal_*` tools of `horadric mcp`: a session
//! opens a plain terminal on the stage, with a command to run in it, and
//! reads what it printed. Without them an agent asked for a terminal
//! started a console window of its own, outside Horadric. They come the
//! way the Forge's do, as a browser call whose `op` starts with
//! `terminal_`, so an agent only reaches its own project.

use horadric_core::session::made_from;
use horadric_hooks::listener::Reply;
use serde_json::{json, Value};

use super::{project_key, App};
use crate::browse::error;
use crate::{portal, shell};

/// The lines `terminal_read` gives when not told how many, and the most.
const LINES: usize = 60;
const MOST_LINES: usize = portal::HISTORY;

impl App {
    /// Answers the `terminal_*` call `body` from a session of the project
    /// `key`. The reply back when `body` is not one, for the browser to
    /// answer.
    pub(super) fn terminal_call(&mut self, key: &str, body: &Value, reply: Reply) -> Option<Reply> {
        let Some(op) = body["op"].as_str().filter(|o| o.starts_with("terminal_")) else {
            return Some(reply);
        };
        let said = |k: &str| body[k].as_str().map(str::trim).filter(|s| !s.is_empty());
        match op {
            "terminal_open" => {
                let id = match self.start_shell(key, shell::AGENT_ID, said("name"), said("command"))
                {
                    Ok(id) => id,
                    Err(e) => {
                        reply.send(error(&format!("cannot open a terminal: {e}")));
                        return None;
                    }
                };
                // Shown at once where the human looks at this project, but
                // the keyboard stays where they type. Another project's
                // stage is not taken from them: the tile is there to click.
                let staged = self.stage.as_ref().map(|s| s.project()).as_deref() == Some(key);
                let shown = staged && self.fill_stage(key);
                reply.send(json!({ "id": id, "name": self.name_of(&id), "shown": shown }));
            }
            "terminal_read" => {
                let id = match self.agent_terminal(key, said("id")) {
                    Ok(id) => id,
                    Err(e) => {
                        reply.send(error(&e));
                        return None;
                    }
                };
                let lines = body["lines"].as_u64().map_or(LINES, |n| n as usize);
                let text = self.console_of(&id).map(|c| {
                    let screen = c.screen.lock().map(|s| portal::screen_text(&s.term).lines);
                    tail(&screen.unwrap_or_default(), lines.clamp(1, MOST_LINES))
                });
                match text {
                    Some(text) => {
                        reply.send(json!({ "id": id, "name": self.name_of(&id), "text": text }))
                    }
                    None => reply.send(error("that terminal is not running")),
                }
            }
            _ => reply.send(error("unknown terminal call")),
        }
        None
    }

    /// The running terminal an agent opened in the project `key`: the one
    /// with this `id`, or the only one when none is named.
    fn agent_terminal(&self, key: &str, id: Option<&str>) -> Result<String, String> {
        let mut open: Vec<(String, String)> = self
            .shared
            .registry
            .lock()
            .map(|r| {
                r.all()
                    .filter(|s| s.shell && project_key(s) == key)
                    .filter(|s| made_from(&s.id, shell::AGENT_ID))
                    .map(|s| (s.id.clone(), s.label().to_string()))
                    .collect()
            })
            .unwrap_or_default();
        open.retain(|(id, _)| (self.consoles.get(id)).is_some_and(|c| c.exit_code().is_none()));
        let listed = || {
            let all: Vec<String> =
                (open.iter().map(|(id, name)| format!("{id} ({name})"))).collect();
            all.join(", ")
        };
        match id {
            Some(id) if open.iter().any(|(o, _)| o == id) => Ok(id.to_string()),
            Some(_) if open.is_empty() => {
                Err("no terminal opened with terminal_open runs in this project".into())
            }
            Some(id) => Err(format!(
                "{id} is not a running terminal opened with terminal_open here. Those are: {}",
                listed()
            )),
            None => match open.as_slice() {
                [] => Err("no terminal opened with terminal_open runs in this project".into()),
                [(only, _)] => Ok(only.clone()),
                _ => Err(format!("say which terminal: id. Those are: {}", listed())),
            },
        }
    }
}

/// The last `most` of `lines`, without the empty rows a screen ends in.
fn tail(lines: &[String], most: usize) -> String {
    let end = lines
        .iter()
        .rposition(|l| !l.trim().is_empty())
        .map_or(0, |i| i + 1);
    lines[end.saturating_sub(most)..end].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tail_drops_the_empty_rows_a_screen_ends_in() {
        let lines: Vec<String> = (["a", "b", "", "c", "", ""].iter())
            .map(|l| l.to_string())
            .collect();
        assert_eq!(tail(&lines, 2), "\nc");
        assert_eq!(tail(&lines, 60), "a\nb\n\nc");
        assert_eq!(tail(&[], 60), "");
    }
}
