//! The Hireling's reach into Horadric's projects in `horadric mcp`
//! (docs/plan/skydive.md, decided 2026-12-15): it lists the projects and
//! their sessions, shows one on the stage, starts a session in a project,
//! tells a session something, adds a quest to a project's log or removes
//! one, learns or forgets a word dictation mishears, and clears the
//! Hireling's own session, starts it fresh for a new topic or takes it back
//! to the thread before, once its turn ends. The talker also gives, tells
//! and stops goals, and a goal's brain ends its own and answers or
//! interrupts the sessions it works with. Each is
//! a call to the app, which decides; nothing is done here. Listed only to
//! a Hireling session, as the hand over is.
//!
//! The lore tools are answered in this process, which knows neither which
//! folder a project's name means nor whether the human stopped the
//! Hireling: [`lore_args`] asks the app first.

use horadric_core::hireling_reach::{given, role_of, Role};
use serde_json::{json, Map, Value};

use crate::mcp::{text, tool};

fn is_hireling() -> bool {
    horadric_core::hireling_stops::is_hireling(
        std::env::var(crate::hand_over::HIRELING_ENV)
            .ok()
            .as_deref(),
    )
}

/// Which of the Hireling's sessions this process serves.
fn role() -> Role {
    role_of(std::env::var(horadric_hooks::SESSION_ENV).ok().as_deref())
}

/// Whether `tool` is one this process lists: a goal's brain is not given
/// all the Hireling's tools. For the tools listed elsewhere.
pub(crate) fn is_given(tool: &Value) -> bool {
    given(role(), tool["name"].as_str().unwrap_or_default())
}

/// The app's op for tool `name`, None for a tool not of these.
fn op_of(name: &str) -> Option<&'static str> {
    Some(match name {
        "hireling_projects" => "hireling.projects",
        "hireling_sessions" => "hireling.sessions",
        "hireling_show" => "hireling.show",
        "hireling_start" => "hireling.start",
        "hireling_send" => "hireling.send",
        "hireling_quest_add" => "hireling.quest_add",
        "hireling_quest_remove" => "hireling.quest_remove",
        "hireling_word_learn" => "hireling.word_learn",
        "hireling_word_forget" => "hireling.word_forget",
        "hireling_say_learn" => "hireling.say_learn",
        "hireling_say_forget" => "hireling.say_forget",
        "hireling_settings" => "hireling.settings",
        "hireling_set" => "hireling.set",
        "hireling_cli" => "hireling.cli",
        "hireling_actions" => "hireling.actions",
        "hireling_do" => "hireling.do",
        "hireling_clear" => "hireling.clear",
        "hireling_fresh" => "hireling.fresh",
        "hireling_back" => "hireling.back",
        "hireling_goal_start" => "hireling.goal_start",
        "hireling_goal_tell" => "hireling.goal_tell",
        "hireling_goal_stop" => "hireling.goal_stop",
        "hireling_goals" => "hireling.goals",
        "hireling_goal_end" => "hireling.goal_end",
        "hireling_answer" => "hireling.answer",
        "hireling_interrupt" => "hireling.interrupt",
        _ => return None,
    })
}

pub(crate) fn tools() -> Vec<Value> {
    tools_for(is_hireling(), role())
}

fn tools_for(hireling: bool, role: Role) -> Vec<Value> {
    if !cfg!(windows) || !hireling {
        return Vec::new();
    }
    let mut tools = every_tool();
    if role == Role::Brain {
        tools.iter_mut().for_each(in_a_brains_words);
    }
    tools.retain(|t| given(role, t["name"].as_str().unwrap_or_default()));
    tools
}

/// `tool` as a goal's brain is told of it. The human has not seen what a
/// brain writes, so it must not write as them, which is what the talker is
/// told to do; the app puts a head on it that says whose words they are.
fn in_a_brains_words(tool: &mut Value) {
    let (key, about, words) = match tool["name"].as_str() {
        Some("hireling_start") => (
            "prompt",
            "Starts a new session in a project, with the task as its first prompt: how work \
             inside a project's code gets done. Horadric puts a head on it that says it comes \
             from the Hireling, working on the human's goal, and quotes the goal. You are told \
             when the session finishes or asks something. Answers with the session's name and id.",
            "The task with what matters, in your own words as the Hireling working on the \
             human's goal; never as if the human wrote it",
        ),
        Some("hireling_send") => (
            "text",
            "Sends a message to a session: the next step, or what to change. Horadric puts a \
             head on it that says it comes from the Hireling, working on the human's goal, and \
             quotes the goal. You are told when the session finishes or asks something.",
            "What to tell it, in your own words as the Hireling working on the human's goal; \
             never as if the human wrote it",
        ),
        _ => return,
    };
    tool["description"] = json!(about);
    tool["inputSchema"]["properties"][key]["description"] = json!(words);
}

/// Every one of these tools, whoever has it.
fn every_tool() -> Vec<Value> {
    let s = |d: &str| json!({ "type": "string", "description": d });
    let list =
        |d: &str| json!({ "type": "array", "items": { "type": "string" }, "description": d });
    vec![
        tool(
            "hireling_projects",
            "The projects Horadric knows: name, folder, how many sessions run there, and a line \
             of what each is. Reads only.",
            json!({}),
            &[],
        ),
        tool(
            "hireling_sessions",
            "The sessions Horadric runs, or one project's: each one's name, id, project, whether \
             it works, waits or is done, and the start of the last thing it said. Name one \
             session to read all of its last reply, and all of the permission prompt it waits \
             on. Reads only.",
            json!({
                "project": s("A project's name or folder; left out, every project"),
                "session": s("A session's name or id, for all of its last reply"),
            }),
            &[],
        ),
        tool(
            "hireling_show",
            "Shows a project, or one session of it, on Horadric's stage, the window where the \
             human works with sessions. A project with no session gets a new one.",
            json!({
                "project": s("The project's name or folder"),
                "session": s("A session's name or id, to bring that one forward"),
            }),
            &[],
        ),
        tool(
            "hireling_start",
            "Starts a new session in a project, with the task as its first prompt: how work \
             inside a project's code gets done. Its tile shows in that project. Answers with \
             the session's name and id.",
            json!({
                "project": s("The project's name or folder"),
                "prompt": s("The task with what matters, in the human's voice and the first person, \
                 as they would type it: it arrives as their own prompt"),
                "name": s("A short name for the session's tile"),
            }),
            &["project", "prompt"],
        ),
        tool(
            "hireling_send",
            "Sends a message to a session, as if the human typed it there and pressed Enter: it \
             arrives as their own prompt. Turn the human's loose spoken thoughts into a clear, \
             well written message, keep their meaning and every request, invent no decision or \
             answer they did not give, and send it without asking them to repeat or confirm \
             the wording.",
            json!({
                "session": s("The session's name or id, from hireling_sessions"),
                "text": s("What to tell it, in the human's voice and the first person, as they would \
                 type it; never that it comes from you"),
                "project": s("The project, when the name alone could mean two sessions"),
            }),
            &["session", "text"],
        ),
        tool(
            "hireling_quest_add",
            "Adds a quest to a project's quest log, for a session to take up.",
            json!({
                "project": s("The project's name or folder"),
                "title": s("The quest in a line"),
                "notes": s("What the session working on it should know"),
            }),
            &["project", "title"],
        ),
        tool(
            "hireling_quest_remove",
            "Removes a quest from a project's quest log, notes and all. Refused while a \
             session holds the quest: put it back in the log first, with hireling_do.",
            json!({
                "project": s("The project's name or folder"),
                "title": s("The quest's title, or its first words when those name only it"),
            }),
            &["project", "title"],
        ),
        tool(
            "hireling_word_learn",
            "Teaches the human's dictation a word it gets wrong, so it is written right from \
             the next dictation on: when the human says you misheard or misspelled a word, or \
             spells one for you.",
            json!({
                "heard": s("What dictation wrote instead, such as Horetric; left out, only \
                 the spelling of meant is kept whatever case it hears"),
                "meant": s("The word as it should be written, such as Horadric"),
            }),
            &["meant"],
        ),
        tool(
            "hireling_word_forget",
            "Takes a word hireling_word_learn taught back out of the human's dictation words.",
            json!({ "heard": s("The word as learned: what dictation wrote, or the spelling kept") }),
            &["heard"],
        ),
        tool(
            "hireling_say_learn",
            "Teaches your own voice how to say a word, so it is said so from the next sentence \
             on: when the human corrects how you pronounce a word. Give a respelling that \
             sounds right read aloud, such as Hor add rick.",
            json!({
                "written": s("The word as it is written, such as Horadric"),
                "said": s("How to say it, respelled the way it sounds, such as Hor add rick"),
            }),
            &["written", "said"],
        ),
        tool(
            "hireling_say_forget",
            "Takes a pronunciation hireling_say_learn taught back out of your voice.",
            json!({ "written": s("The word as written, as it was taught") }),
            &["written"],
        ),
        tool(
            "hireling_settings",
            "Finds settings of Horadric's and tells what each stands at and takes. Reads only.",
            json!({
                "find": s("A setting's name or a section's; left out, the sections"),
                "project": s("Whose settings, for a project's own; left out, the one on the stage"),
            }),
            &[],
        ),
        tool(
            "hireling_set",
            "Changes a setting of Horadric's at once, or presses its button, by the name the \
             human used, such as default model to newest Opus.",
            json!({
                "setting": s("Its name, near enough"),
                "value": s("A choice by name, on or off, a shortcut's keys, or what a button asks \
                 for; clipboard for a secret the human copied"),
                "answers": list("What else a button asks for, in order"),
                "project": s("Whose setting, for a project's own; left out, the one on the stage"),
            }),
            &["setting"],
        ),
        tool(
            "hireling_cli",
            "Runs any horadric command and gives its output.",
            json!({
                "args": list("The command's words after horadric, such as quest, list; help lists \
                 the commands"),
                "project": s("The project to run it in; left out, the one on the stage"),
            }),
            &["args"],
        ),
        tool(
            "hireling_actions",
            "Finds what can be done in Horadric by name: every menu line, button, shortcut and \
             gesture. Reads only.",
            json!({
                "find": s("Words of an action or a section; left out, the sections"),
                "project": s("Left out, the one on the stage"),
                "session": s("Left out, the one in front"),
                "quest": s("A quest's title"),
                "stone": s("A runestone's name"),
            }),
            &[],
        ),
        tool(
            "hireling_do",
            "Does one of them at once, such as end session, fold project, accept quest or \
             settings, and says what was done or what it needs. A project, session, quest or \
             stone named here keeps the action to that, so name only what it is about.",
            json!({
                "action": s("Its name, near enough"),
                "project": s("Left out, the one on the stage"),
                "session": s("Left out, the one in front"),
                "quest": s("A quest's title"),
                "stone": s("A runestone's name"),
                "text": s("What it asks for: a new name, an address, a path, words; clipboard for \
                 a secret the human copied"),
                "notes": s("A quest's notes"),
                "answers": list("What it asks after that, in order: a line, a button, words"),
            }),
            &["action"],
        ),
        tool(
            "hireling_clear",
            "Starts you over with a fresh context, as /clear would: once this turn ends, your \
             next sentence goes to a fresh session with nothing of this conversation in front \
             of it. Nothing is deleted from your memory: lore_recall still finds what was \
             said. Only when the human asks for it.",
            json!({}),
            &[],
        ),
        tool(
            "hireling_fresh",
            "Marks a change of topic: what the human asks now has nothing to do with this \
             session so far. Do or answer what they asked in this same turn; once it ends, \
             their next sentence goes to a fresh session that starts with your handoff and \
             your last answers. Never on a session's first command or for a follow up.",
            json!({
                "handoff": s("One line: what the thread so far was about and anything still open in it"),
            }),
            &["handoff"],
        ),
        tool(
            "hireling_back",
            "Goes back to the thread before this one: once this turn ends, the human's next \
             sentence goes to the session that held it, with all it knew. One step back only. \
             Only when the human asks to go back.",
            json!({}),
            &[],
        ),
        tool(
            "hireling_goal_start",
            "Starts a goal that is worked on until it is done, by a session of its own that \
             starts, tells and answers project sessions by itself, while you stay with the \
             human. For an aim to be carried through, not a single message to a session. \
             Several goals can run at once. You are told when it is done or blocked.",
            json!({
                "goal": s("The goal in full: what the human means, every condition and limit, and what \
                 counts as done, adding nothing they did not say"),
            }),
            &["goal"],
        ),
        tool(
            "hireling_goal_tell",
            "Passes on what the human adds or changes about a running goal.",
            json!({
                "goal": s("The goal's id or words of it; left out, the only one that runs"),
                "text": s("What the human adds, with all they meant and nothing they did not say"),
            }),
            &["text"],
        ),
        tool(
            "hireling_goal_stop",
            "Ends a running goal for good. Only when the human wants it ended.",
            json!({
                "goal": s("The goal's id or words of it; left out, the only one that runs"),
            }),
            &[],
        ),
        tool(
            "hireling_goals",
            "The goals: each one's id, words, how it goes and its sessions, and those that \
             ended lately. Name one to read every permission prompt it approved or turned down, \
             with the commands. Reads only.",
            json!({
                "goal": s("A goal's id or words of it, for its answers to permission prompts"),
            }),
            &[],
        ),
        tool(
            "hireling_goal_end",
            "Ends your goal, which nothing else does: a turn that merely ends leaves it running. \
             The human is told what you say here.",
            json!({
                "outcome": { "type": "string", "enum": ["done", "blocked"],
                    "description": "done only when everything the goal asks is there and checked; \
                     blocked when only the human can take it further" },
                "said": s("Done: what came of it and what you assumed on the way. Blocked: the one \
                 question or thing you need from the human. A few plain sentences, as they are \
                 read aloud"),
            }),
            &["outcome", "said"],
        ),
        tool(
            "hireling_answer",
            "Answers what a session of your goal waits on: a question, a plan or a permission \
             prompt. A permission prompt you answer yourself, by the id you were told it with, \
             after judging the command itself against the goal; when another prompt shows by \
             then, nothing is answered and you are told that one.",
            json!({
                "session": s("The session's name or id"),
                "text": s("The answer. To a question: one of the choices it gave, or your own words. \
                 To a permission prompt: yes, which allows it this once, or no with your reason, \
                 as in no: use the build folder"),
                "prompt": s("For a permission prompt: its id, as you were told it"),
                "project": s("The project, when the name alone could mean two sessions"),
            }),
            &["session", "text"],
        ),
        tool(
            "hireling_interrupt",
            "Stops what a session is doing now, as Escape would; the session stays. For one that \
             is on the wrong track, before you send it the right one.",
            json!({
                "session": s("The session's name or id"),
                "project": s("The project, when the name alone could mean two sessions"),
            }),
            &["session"],
        ),
    ]
}

/// Answers one of these tools through `app`, None for any other tool.
pub(crate) fn call(
    name: &str,
    args: &Value,
    app: &mut impl FnMut(Value) -> Result<Value, String>,
) -> Option<Result<Vec<Value>, String>> {
    answer(is_hireling(), name, args, app)
}

/// A word a call gave, also where it is a number or a yes: a switch set to
/// `true` is as clear as one set to "on".
fn plain_word(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Bool(_) | Value::Number(_) => Some(v.to_string()),
        _ => None,
    }
}

fn answer(
    hireling: bool,
    name: &str,
    args: &Value,
    app: &mut impl FnMut(Value) -> Result<Value, String>,
) -> Option<Result<Vec<Value>, String>> {
    let op = op_of(name)?;
    Some((|| {
        if !cfg!(windows) || !hireling {
            return Err("Only the Hireling has this tool.".to_string());
        }
        // Only the words it named, as plain strings, reach the app.
        let mut body = Map::new();
        body.insert("op".into(), json!(op));
        for key in [
            "project", "session", "prompt", "name", "text", "title", "notes", "heard", "meant",
            "written", "said", "handoff", "goal", "outcome", "find", "setting", "action", "quest",
            "stone",
        ] {
            if let Some(v) = args.get(key).and_then(Value::as_str) {
                body.insert(key.into(), json!(v));
            }
        }
        if let Some(v) = args.get("value").and_then(plain_word) {
            body.insert("value".into(), json!(v));
        }
        for key in ["args", "answers"] {
            // One word in place of a list of one is what a model gives now
            // and then.
            let list = match args.get(key) {
                Some(Value::Array(l)) => l.iter().filter_map(plain_word).collect(),
                Some(v) => Vec::from_iter(plain_word(v)),
                None => continue,
            };
            body.insert(key.into(), json!(list));
        }
        let said = app(Value::Object(body))?;
        Ok(vec![text(said["text"].as_str().unwrap_or("Done."))])
    })())
}

/// The arguments lore tool `name` is answered with for a Hireling
/// session, None for any other session or tool, whose `args` stand. The
/// Hireling runs in no project and names one: the app says which folder
/// that is. A note asks the app also with none named, since the human may
/// have the Hireling stopped.
pub(crate) fn lore_args(
    name: &str,
    args: &Value,
    app: &mut impl FnMut(Value) -> Result<Value, String>,
) -> Option<Result<Value, String>> {
    vouched(is_hireling(), name, args, app)
}

fn vouched(
    hireling: bool,
    name: &str,
    args: &Value,
    app: &mut impl FnMut(Value) -> Result<Value, String>,
) -> Option<Result<Value, String>> {
    use horadric_core::hireling_talk::{LORE_NOTE, LORE_TOOLS};
    if !hireling || !LORE_TOOLS.contains(&name) {
        return None;
    }
    let mut out = args.as_object().cloned().unwrap_or_default();
    let named = (out.remove("project"))
        .and_then(|p| p.as_str().map(|p| p.trim().to_string()))
        .unwrap_or_default();
    let note = name == LORE_NOTE;
    // Reading its own memory names no folder and changes nothing: the
    // app, and the wait for it, are not needed.
    if !note && named.is_empty() {
        return Some(Ok(Value::Object(out)));
    }
    let op = match note {
        true => "hireling.lore_note",
        false => "hireling.lore_read",
    };
    Some((|| {
        let said = app(json!({ "op": op, "project": named }))?;
        let folder = said["text"]
            .as_str()
            .ok_or("Horadric did not say which project that is, so nothing was done.")?;
        if !folder.is_empty() {
            out.insert("project".into(), json!(folder));
        }
        Ok(Value::Object(out))
    })())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lore_tool_of_the_hirelings_goes_by_the_apps_word() {
        let mut asked = Vec::new();
        let mut app = |body: Value| {
            asked.push(body.clone());
            match body["project"].as_str() {
                Some("website") => Ok(json!({ "text": "C:/work/website" })),
                Some("") => Ok(json!({ "text": "" })),
                _ => Err("no project Horadric knows is called that".to_string()),
            }
        };
        // A name becomes the folder the app knows it by.
        let a = json!({ "query": "footer", "project": " website " });
        let v = vouched(true, "lore_recall", &a, &mut app).unwrap().unwrap();
        assert_eq!(
            v,
            json!({ "query": "footer", "project": "C:/work/website" })
        );
        // A folder the app does not know is refused, whatever is there.
        let a = json!({ "text": "x", "project": "C:/Users/Ann/.ssh" });
        assert!(vouched(true, "lore_note", &a, &mut app).unwrap().is_err());
        assert!(vouched(true, "lore_find", &a, &mut app).unwrap().is_err());
        // A note to its own memory still asks: the human may have stopped it.
        let a = json!({ "text": "likes short answers" });
        let v = vouched(true, "lore_note", &a, &mut app).unwrap().unwrap();
        assert_eq!(v, a);
        let ops: Vec<&str> = asked.iter().filter_map(|b| b["op"].as_str()).collect();
        assert_eq!(
            ops,
            [
                "hireling.lore_read",
                "hireling.lore_note",
                "hireling.lore_read",
                "hireling.lore_note"
            ]
        );
        // The app's no is the answer, and no note is left.
        let mut no = |_: Value| Err("The human stopped the Hireling".to_string());
        let said = vouched(true, "lore_note", &a, &mut no).unwrap();
        assert_eq!(said, Err("The human stopped the Hireling".to_string()));
        // Reading its own memory asks nobody.
        let mut never = |_: Value| -> Result<Value, String> { panic!("asked") };
        let a = json!({ "query": "yesterday" });
        let v = vouched(true, "lore_recall", &a, &mut never)
            .unwrap()
            .unwrap();
        assert_eq!(v, a);
        // Any other session, and any other tool, is left as it is.
        assert!(vouched(false, "lore_note", &a, &mut never).is_none());
        assert!(vouched(true, "hireling_send", &a, &mut never).is_none());
    }

    #[test]
    fn each_tool_asks_the_app_with_its_words_and_only_the_hireling_has_them() {
        if !cfg!(windows) {
            return;
        }
        let mut sent = Value::Null;
        let mut app = |body: Value| {
            sent = body;
            Ok(json!({ "text": "Started fix-1." }))
        };
        let args = json!({ "project": "website", "prompt": "fix the footer", "extra": 3 });
        let a = answer(true, "hireling_start", &args, &mut app)
            .unwrap()
            .unwrap();
        assert_eq!(a[0]["text"], "Started fix-1.");
        assert_eq!(
            sent,
            json!({ "op": "hireling.start", "project": "website", "prompt": "fix the footer" })
        );
        assert!(answer(true, "takeover_click", &args, &mut |_| Ok(json!({}))).is_none());
        assert!(
            answer(false, "hireling_send", &args, &mut |_| Ok(json!({})))
                .unwrap()
                .is_err()
        );
        use horadric_core::hireling_reach::{BRAIN_TOOLS, TOOLS};
        let names = |role| -> Vec<String> {
            (tools_for(true, role).iter())
                .map(|t| t["name"].as_str().unwrap_or_default().to_string())
                .collect()
        };
        assert_eq!(names(Role::Talker), TOOLS);
        let every = names(Role::Unknown);
        assert_eq!(every, [TOOLS, BRAIN_TOOLS].concat());
        assert!(every.iter().all(|n| op_of(n).is_some()));
        assert!(tools_for(false, Role::Talker).is_empty());
    }

    #[test]
    fn a_setting_and_a_command_reach_the_app_as_words() {
        if !cfg!(windows) {
            return;
        }
        let mut sent = Vec::new();
        let mut app = |body: Value| {
            sent.push(body);
            Ok(json!({}))
        };
        let set = json!({ "setting": "voice", "value": true, "answers": ["a", 2] });
        let cli = json!({ "args": ["quest", "list"], "project": "website" });
        for (name, args) in [("hireling_set", &set), ("hireling_cli", &cli)] {
            answer(true, name, args, &mut app).unwrap().unwrap();
        }
        assert_eq!(
            sent,
            [
                json!({ "op": "hireling.set", "setting": "voice", "value": "true", "answers": ["a", "2"] }),
                json!({ "op": "hireling.cli", "args": ["quest", "list"], "project": "website" }),
            ]
        );
    }

    #[test]
    fn a_goals_words_reach_the_app() {
        if !cfg!(windows) {
            return;
        }
        let mut sent = Vec::new();
        let mut app = |body: Value| {
            sent.push(body);
            Ok(json!({}))
        };
        let tell = json!({ "goal": "footer", "text": "and in Danish" });
        let end = json!({ "outcome": "done", "said": "It is live." });
        let yes = json!({ "session": "fix-1", "prompt": "toolu_1", "text": "yes" });
        let all = [
            ("hireling_goal_tell", &tell),
            ("hireling_goal_end", &end),
            ("hireling_answer", &yes),
        ];
        for (name, args) in all {
            answer(true, name, args, &mut app).unwrap().unwrap();
        }
        assert_eq!(
            sent,
            [
                json!({ "op": "hireling.goal_tell", "goal": "footer", "text": "and in Danish" }),
                json!({ "op": "hireling.goal_end", "outcome": "done", "said": "It is live." }),
                json!({ "op": "hireling.answer", "session": "fix-1", "prompt": "toolu_1", "text": "yes" }),
            ]
        );
    }

    #[test]
    fn a_brain_is_not_told_to_write_as_the_human() {
        if !cfg!(windows) {
            return;
        }
        for (name, key) in [("hireling_start", "prompt"), ("hireling_send", "text")] {
            let of = |role| {
                (tools_for(true, role).into_iter())
                    .find(|t| t["name"] == name)
                    .unwrap()
            };
            let as_human = |t: &Value| {
                t.to_string().contains("in the human's voice")
                    || t.to_string().contains("their own prompt")
            };
            let brain = of(Role::Brain);
            assert!(!as_human(&brain), "{brain}");
            let words = &brain["inputSchema"]["properties"][key]["description"];
            assert!(words.as_str().unwrap().contains("never as if the human"));
            assert!(as_human(&of(Role::Talker)) && as_human(&of(Role::Doer)));
        }
    }
}
