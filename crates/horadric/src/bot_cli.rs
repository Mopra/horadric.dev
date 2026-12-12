//! `horadric bot`: hand the bot work from a terminal. The bot is a
//! brother of the running app, which holds the link to it, so this
//! leaves a wish in the state folder for the app to carry out at its
//! next check and waits there for the answer (`horadric_core::afar`,
//! [`Wish`]). `list` reads the board the app keeps of every bot's tasks.

use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use horadric_core::afar::{self, BoardBot, Granted, Wish};
use horadric_core::bot::State;

const USAGE: &str = "\
usage: horadric bot task \"<prompt>\" [--project <p>] [--on <machine>] [--model <m>]
       horadric bot list [--on <machine>]
       horadric bot say <intent or title> \"<text>\" [--on <machine>]
       horadric bot stop <intent or title> [--on <machine>]
       horadric bot hold on|off [--on <machine>]";

/// How long the app is waited on: it looks every two seconds, and the
/// bot's answer comes over a link that may cross the relay.
const WAIT: Duration = Duration::from_secs(20);

/// How long the human on the PC has to say yes to a wish, as the app
/// (`bot_view.rs`, `ASK_FOR`) gives them.
const ASK_FOR: Duration = Duration::from_secs(600);

/// Whether the app puts `wish` to the human before sending it, the rule
/// of `asks_first` in `bot_view.rs`: only a hold, which stops work, goes
/// unasked.
fn asks_first(wish: &Wish) -> bool {
    !matches!(wish, Wish::Hold { hold: true, .. })
}

/// What was typed after `horadric bot`, the options taken out.
#[derive(Debug, PartialEq, Eq)]
struct Typed {
    words: Vec<String>,
    on: Option<String>,
    project: Option<String>,
    model: Option<String>,
}

fn typed(args: &[String]) -> Result<Typed, String> {
    let mut t = Typed {
        words: Vec::new(),
        on: None,
        project: None,
        model: None,
    };
    let mut args = args.iter();
    while let Some(a) = args.next() {
        let slot = match a.as_str() {
            "--on" => &mut t.on,
            "--project" => &mut t.project,
            "--model" => &mut t.model,
            _ => {
                t.words.push(a.clone());
                continue;
            }
        };
        *slot = Some(args.next().ok_or(format!("{a} needs a value\n{USAGE}"))?.clone());
    }
    Ok(t)
}

/// The wish a command line asks for, None for `list`.
fn wish(t: Typed) -> Result<Option<Wish>, String> {
    let words: Vec<&str> = t.words.iter().map(String::as_str).collect();
    let on = t.on;
    Ok(Some(match words.as_slice() {
        ["list"] => return Ok(None),
        ["task", prompt @ ..] if !prompt.is_empty() => Wish::Task {
            on,
            project: t.project,
            // Unquoted words are one prompt too.
            prompt: prompt.join(" "),
            model: t.model,
        },
        ["say", task, text @ ..] if !text.is_empty() => Wish::Say {
            on,
            task: task.to_string(),
            text: text.join(" "),
        },
        ["stop", task] => Wish::Stop {
            on,
            task: task.to_string(),
        },
        ["hold", "on"] => Wish::Hold { on, hold: true },
        ["hold", "off"] => Wish::Hold { on, hold: false },
        _ => return Err(USAGE.into()),
    }))
}

pub fn run(args: &[String]) -> Result<(), String> {
    let typed = typed(args)?;
    let on = typed.on.clone();
    let dir = horadric_hooks::state_dir().ok_or("there is no state folder")?;
    if !crate::running() {
        return Err("Horadric is not running, and it holds the link to the bot".into());
    }
    match wish(typed)? {
        None => list(&dir, on.as_deref()),
        Some(wish) => ask(&dir, &wish),
    }
}

/// Leaves `wish` for the app and waits for its answer.
fn ask(dir: &Path, wish: &Wish) -> Result<(), String> {
    let inbox = dir.join(afar::INBOX);
    std::fs::create_dir_all(&inbox).map_err(|e| format!("{}: {e}", inbox.display()))?;
    let millis = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let id = format!("cli-{millis:x}-{:x}", std::process::id());
    let body = serde_json::to_string(wish).map_err(|e| e.to_string())?;
    // Written whole under another name first, so the app never reads
    // half a wish.
    let partial = inbox.join(format!("{id}.part"));
    let path = inbox.join(format!("{id}.json"));
    std::fs::write(&partial, body)
        .and_then(|_| std::fs::rename(&partial, &path))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let answer = inbox.join(format!("{id}{}", afar::ANSWER));
    let wait = if asks_first(wish) {
        println!("The wish waits for a yes on the PC (up to 10 minutes).");
        ASK_FOR + WAIT
    } else {
        WAIT
    };
    let start = Instant::now();
    let until = start + wait;
    while Instant::now() < until {
        std::thread::sleep(Duration::from_millis(200));
        let Ok(text) = std::fs::read_to_string(&answer) else {
            // An app that never took it is not waited on for the human.
            if start.elapsed() > WAIT && std::fs::remove_file(&path).is_ok() {
                return Err("Horadric did not take the wish. Is it a build that knows the bot?".into());
            }
            continue;
        };
        // Half written: read again at the next look.
        let Ok(granted) = serde_json::from_str::<Granted>(&text) else {
            continue;
        };
        let _ = std::fs::remove_file(&answer);
        return if granted.ok {
            println!("{}", granted.text);
            Ok(())
        } else {
            Err(granted.text)
        };
    }
    // Not taken yet, so it never will be: a late app must not act on it.
    let taken = std::fs::remove_file(&path).is_err();
    Err(if taken {
        "the bot has not answered yet. `horadric bot list` shows the task once it is taken".into()
    } else {
        "Horadric did not take the wish. Is it a build that knows the bot?".into()
    })
}

fn list(dir: &Path, on: Option<&str>) -> Result<(), String> {
    let text = std::fs::read_to_string(dir.join(afar::BOARD)).unwrap_or_default();
    let bots: Vec<BoardBot> = if text.trim().is_empty() {
        Vec::new()
    } else {
        serde_json::from_str(&text).map_err(|e| format!("{} does not read: {e}", afar::BOARD))?
    };
    let named: Vec<(String, String)> = bots
        .iter()
        .map(|b| (b.key.clone(), b.name.clone()))
        .collect();
    let only = match on {
        Some(_) => Some(afar::wished_bot(&named, on)?),
        None => None,
    };
    if bots.is_empty() {
        println!("No bot is joined to this PC.");
    }
    for b in bots.iter().filter(|b| only.as_ref().is_none_or(|k| k == &b.key)) {
        print!("{}", board(b));
    }
    Ok(())
}

/// One bot on the board, as `list` prints it.
fn board(b: &BoardBot) -> String {
    let mut says = vec![if b.linked { "linked" } else { "out of reach" }];
    if !b.control {
        says.push("view only");
    }
    if b.tasks.usage {
        says.push("on hold: a session stopped on a usage limit");
    } else if b.tasks.hold {
        says.push("on hold");
    }
    let mut out = format!("{} ({})\n", b.name, says.join(", "));
    if b.tasks.list.is_empty() {
        out.push_str("  no tasks\n");
    }
    for t in &b.tasks.list {
        let state = match t.state {
            State::Queued => "queued",
            State::Starting => "starting",
            State::Working => "working",
            State::Waiting => "waiting",
            State::Done => "done",
            State::Failed => "failed",
            State::Stopped => "stopped",
        };
        let project = if t.project.is_empty() {
            afar::HOME
        } else {
            &t.project
        };
        out.push_str(&format!(
            "  {state:<8} {}  [{project}]  {}\n",
            t.title, t.intent
        ));
        let said = afar::reply_start(&t.reply);
        if !said.is_empty() {
            out.push_str(&format!("           {said}\n"));
        }
        if !t.branch.is_empty() {
            out.push_str(&format!("           branch {}\n", t.branch));
        }
        for f in &t.files {
            out.push_str(&format!("           file {} ({} bytes)\n", f.name, f.size));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &[&str]) -> Result<Option<Wish>, String> {
        let args: Vec<String> = text.iter().map(|a| a.to_string()).collect();
        wish(typed(&args)?)
    }

    #[test]
    fn a_task_is_typed_with_where_it_goes() {
        assert_eq!(
            line(&["task", "Fix the login", "--project", "widgets", "--on", "vps"]),
            Ok(Some(Wish::Task {
                on: Some("vps".into()),
                project: Some("widgets".into()),
                prompt: "Fix the login".into(),
                model: None,
            }))
        );
        // Options may stand first, and unquoted words are one prompt.
        assert_eq!(
            line(&["--model", "opus", "task", "Find", "three", "dentists"]),
            Ok(Some(Wish::Task {
                on: None,
                project: None,
                prompt: "Find three dentists".into(),
                model: Some("opus".into()),
            }))
        );
        assert!(line(&["task"]).is_err());
        assert!(line(&["task", "x", "--on"]).unwrap_err().contains("--on needs"));
    }

    #[test]
    fn the_other_commands_read() {
        assert_eq!(line(&["list"]), Ok(None));
        assert_eq!(
            line(&["say", "7f3a9c", "Also fix the logout"]),
            Ok(Some(Wish::Say {
                on: None,
                task: "7f3a9c".into(),
                text: "Also fix the logout".into(),
            }))
        );
        assert_eq!(
            line(&["stop", "Fix the login", "--on", "vps"]),
            Ok(Some(Wish::Stop {
                on: Some("vps".into()),
                task: "Fix the login".into(),
            }))
        );
        assert_eq!(
            line(&["hold", "off"]),
            Ok(Some(Wish::Hold {
                on: None,
                hold: false
            }))
        );
        for bad in [&["say", "7f3a9c"][..], &["hold"], &["hold", "maybe"], &[], &["dance"]] {
            assert!(line(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_board_lists_each_task_with_its_state() {
        let bot = BoardBot {
            key: "node-vps".into(),
            name: "vps".into(),
            linked: true,
            control: false,
            tasks: afar::Tasks {
                hold: true,
                usage: false,
                list: vec![afar::Task {
                    intent: "7f3a9d".into(),
                    id: String::new(),
                    state: State::Done,
                    project: String::new(),
                    title: "Find three dentists".into(),
                    branch: String::new(),
                    kind: horadric_core::bot::Kind::Files,
                    files: vec![horadric_core::bot::File {
                        name: "dentists.md".into(),
                        size: 2140,
                    }],
                    reply: "Three compared,\nsee dentists.md.".into(),
                    reply_cut: false,
                    turn: 1,
                    by: "pc".into(),
                    at: 1_800_000_300,
                    ended: true,
                }],
            },
        };
        let text = board(&bot);
        assert!(text.starts_with("vps (linked, view only, on hold)\n"));
        assert!(text.contains("  done     Find three dentists  [Me]  7f3a9d\n"));
        assert!(text.contains("Three compared, see dentists.md.\n"));
        assert!(text.contains("file dentists.md (2140 bytes)\n"));
    }
}
