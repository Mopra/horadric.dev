//! The terminal tools in `horadric mcp`: a session opens a plain terminal
//! on the Horadric stage, with a command to run in it, and reads what it
//! printed. They go to the app the way the browser tools do. Without them
//! an agent asked for a terminal started a console window of its own.

use serde_json::{json, Value};

use super::{cap, text, tool};

/// Whether this build has them: they are panes on the stage, which a
/// Linux node has not.
pub(super) const HAS_TERMINALS: bool = cfg!(windows);

pub(super) fn tools() -> Vec<Value> {
    if !HAS_TERMINALS {
        return Vec::new();
    }
    vec![
        tool(
            "terminal_open",
            "Open a terminal on the Horadric stage beside this session, in the project's \
             folder, with a tile of its own, and run command in it when given. The user sees \
             it and can type in it; the shell stays open after the command ends. Use it \
             whenever the user asks for a terminal or wants something run where they can \
             watch it (a dev server, a watcher, a log), in place of Start-Process, start, wt \
             or any other window of your own. It answers at once: read the output with \
             terminal_read.",
            json!({
                "command": { "type": "string", "description": "What to run, as typed in the user's shell (PowerShell unless they chose another), like npm run dev. Left out, an empty terminal" },
                "name": { "type": "string", "description": "A short name for its tile; the command when left out" },
            }),
            &[],
        ),
        tool(
            "terminal_read",
            "The last lines a terminal you opened with terminal_open printed, to see that a \
             dev server came up, on which port, or why it failed. A terminal the user opened \
             is not read.",
            json!({
                "id": { "type": "string", "description": "The id terminal_open answered; not needed while only one is open" },
                "lines": { "type": "integer", "description": "How many lines from the end, 60 when left out" },
            }),
            &[],
        ),
    ]
}

/// Answers a `terminal_*` tool through `app`, None for any other tool.
pub(super) fn call(
    name: &str,
    args: &Value,
    app: &mut impl FnMut(Value) -> Result<Value, String>,
) -> Option<Result<Vec<Value>, String>> {
    if !name.starts_with("terminal_") {
        return None;
    }
    if !HAS_TERMINALS {
        return Some(Err("the terminal_ tools work only on Windows".into()));
    }
    let mut body = json!({ "op": name });
    for key in ["command", "name", "id", "lines"] {
        if let Some(v) = args.get(key).filter(|v| !v.is_null()) {
            body[key] = v.clone();
        }
    }
    Some(match name {
        "terminal_open" => app(body).map(|a| {
            let id = a["id"].as_str().unwrap_or_default();
            let named = a["name"].as_str().unwrap_or("Terminal");
            let shown = if a["shown"] == true {
                "The user can see it on the stage."
            } else {
                "It has a tile in this project; the stage does not show this project right now."
            };
            vec![text(format!(
                "Opened the terminal \"{named}\" (id {id}). {shown}"
            ))]
        }),
        "terminal_read" => app(body).map(|a| {
            let said = a["text"].as_str().unwrap_or_default();
            vec![text(if said.trim().is_empty() {
                "It has printed nothing yet.".to_string()
            } else {
                cap(said.to_string())
            })]
        }),
        _ => Err(format!("there is no tool {name}")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_terminal_is_opened_with_its_command_and_read_by_its_id() {
        if !HAS_TERMINALS {
            return;
        }
        let sent = std::cell::RefCell::new(Vec::new());
        let mut app = |body: Value| {
            sent.borrow_mut().push(body.clone());
            Ok(match body["op"].as_str() {
                Some("terminal_open") => {
                    json!({ "id": "agent-terminal-7", "name": "npm run dev", "shown": true })
                }
                _ => json!({ "text": "ready on http://localhost:3000" }),
            })
        };
        let open = json!({ "command": "npm run dev" });
        let a = call("terminal_open", &open, &mut app).unwrap().unwrap();
        assert!(a[0]["text"].as_str().unwrap().contains("agent-terminal-7"));
        let read = json!({ "id": "agent-terminal-7", "lines": 5 });
        let a = call("terminal_read", &read, &mut app).unwrap().unwrap();
        assert_eq!(a[0]["text"], "ready on http://localhost:3000");
        assert!(call("forge_open", &json!({}), &mut app).is_none());
        let sent = sent.borrow();
        assert_eq!(
            sent[0],
            json!({ "op": "terminal_open", "command": "npm run dev" })
        );
        assert_eq!(sent[1]["id"], "agent-terminal-7");
        assert_eq!(sent[1]["lines"], 5);
    }
}
