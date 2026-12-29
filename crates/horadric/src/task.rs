//! `horadric quest`, or `horadric task` from before the rename: how an
//! agent working a quest reports back, and how anyone adds to the quest log
//! from a shell.
//!
//! The command changes the file itself rather than asking the app to, so an
//! agent hears at once whether it worked. It finds its item by the session
//! it runs in, `HORADRIC_SESSION`, which is written beside the item when a
//! session takes it. Then it tells the app, which reads the list again and
//! lets the runner move on.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use horadric_core::chronicle::{self, Command, Happened, Record};
use horadric_core::pack::{self, Touched};
use horadric_core::spend::{uptake, Sitting};
use horadric_core::tasks::{self, Mark, Wait};
use horadric_core::{aim, runeword, scope, warriv};
use horadric_hooks::listener::TasksChanged;
use horadric_hooks::{
    client, lore, tasks as file, transcript, COMMAND_HEADER, OWNER_ENV, SESSION_ENV, STATE_HEADER,
    TASKS_ENV, TASKS_PATH,
};

const USAGE: &str = "\
usage: horadric quest done [\"summary\"]  The quest this session works is completed,
                                        with one line on what it achieved
       horadric quest blocked \"why\" --you \"what the human would do\"
                                        It can not go on without the human, who
                                        reads one plain line of what to do
             [--on \"title\"]           or until another quest is done,
             [--on-main <ref>]         a commit or branch is on main,
             [--on-file <path>]        a file exists,
             [--on-cmd \"command\"]     a command (cmd.exe) exits 0,
             [--until <+30m|UTC time>] or a time comes: then it goes on
             [--on-outside \"what\"]    or something outside nothing here checks
             [--on-secret NAME]        or until the human keeps that secret or
                                        web login for this project
             [--on-login TOOL]         or until the project's identity has a
                                        login for that tool (gh, npm, vercel)
       horadric quest ask \"title\" \"what the human would do\"
                                        Say it for a quest blocked on the human
       horadric quest drop \"title\" \"why\"  The human dropped a blocked quest: it closes
       horadric quest remove \"title\"   Take a quest nobody holds out of the log,
                                        notes and all
       horadric quest add \"title\"       Add a quest to the end of the log
             [--notes \"text\"]          with notes for the agent under it,
             [--after \"title\"]         to start once that quest is done,
             [--below \"title\"]         right under that quest,
             [--cloud]                 to run in Claude's cloud, see `horadric cloud`
       horadric quest move \"title\" --below \"title\"
                                        Move a quest and its notes under another,
             [--above \"title\"]         or above it
       horadric quest note \"title\" \"text\"  Add a notes line under a quest
       horadric quest tell \"title\" \"text\"  Tell the session on a quest, between turns
       horadric quest pass \"title\"      A quest waiting for review is good: it lands
       horadric quest fix \"title\" \"what\"  Send a quest waiting for review back
       horadric quest blocked \"question\" --quest \"title\"
                                        Hand a quest a session holds to the human
       horadric quest aim \"text\"        Say where the work is going: Warriv files
                                        the next quests toward it when the log runs dry
       horadric quest aim done \"text\"   That aim is reached
       horadric quest list              Show the log
       horadric quest add|list|remove --project <name|folder>
                                        Do it in another known project's log
       horadric projects                Every project: folder, sessions, open quests,
                                        last commit
       horadric quest spend             What done quests spent, those started with a
                                        context pack beside those without
       horadric quest pack \"title\"      The context pack and recall that quest
                                        gets when it starts
       horadric quest start             What a session's first call carries, piece
                                        by piece, before it has done anything";

/// What the errors call the list, which may still be the old file.
/// Set to `0`, `quest add` does not ask a model about a quest that reads
/// like another, and says what the words found.
const SCOPE_MODEL_ENV: &str = "HORADRIC_SCOPE_MODEL";

const NO_LOG: &str = "no quest log (.horadric/quests.md or .horadric/tasks.md) above here";

pub fn run(args: &[String]) -> Result<(), String> {
    let (project, args) = project_flag(args)?;
    let args = &args[..];
    let here = std::env::current_dir().map_err(|e| e.to_string())?;
    let elsewhere = project.is_some();
    let cwd = match project {
        Some(p) => PathBuf::from(horadric_ui::town::resolve(
            &p,
            &horadric_ui::town::known_dirs(),
        )?),
        None => here,
    };
    if elsewhere
        && !matches!(
            args.first().map(String::as_str),
            Some("add" | "list" | "remove")
        )
    {
        return Err("--project works with `quest add`, `quest list` and `quest remove`".into());
    }
    match args.first().map(String::as_str) {
        Some("done") => report(&cwd, None, &args[1..].join(" ")),
        Some("blocked") => {
            let (you, rest) = you_flag(&args[1..])?;
            let (quest, rest) = quest_flag(&rest)?;
            let (why, wait) = why_and_wait(&rest, unix_now())?;
            match (quest, &wait, you) {
                (Some(_), _, Some(_)) => {
                    Err("a quest handed on asks its question, so --quest takes no --you".into())
                }
                (Some(title), _, None) => hand_on(&cwd, &title, &why),
                (None, Some(On::Quest(_)), Some(_)) => Err(
                    "a quest waiting on another quest does not wait on the human, so --on \
                     takes no --you"
                        .into(),
                ),
                (None, _, you) => {
                    // A session started before --you was asked for still
                    // blocks; Warriv writes the line when it is missing.
                    let missing = wait.is_none() && you.is_none();
                    report(&cwd, Some((&why, wait, you.as_deref())), "")?;
                    if missing {
                        println!("{NO_YOU}");
                    }
                    Ok(())
                }
            }
        }
        Some("ask") => {
            let (title, text) = title_and_text(&args[1..], "ask")?;
            ask(&cwd, &title, &text)
        }
        Some("drop") => {
            let (title, why) = title_and_text(&args[1..], "drop")?;
            drop_quest(&cwd, &title, &why)
        }
        Some("remove") => {
            let title = tasks::one_line(&args[1..].join(" "));
            if title.is_empty() {
                return Err("say which: horadric quest remove \"title\"".into());
            }
            remove(&cwd, &title, elsewhere)
        }
        Some("add") => {
            let (title, notes, below) = title_and_notes(&args[1..])?;
            if title.is_empty() {
                return Err("say what: horadric quest add \"title\"".into());
            }
            add(&cwd, &title, &notes, below.as_deref(), elsewhere)
        }
        Some("move") => {
            let (title, to, above) = title_and_place(&args[1..])?;
            move_quest(&cwd, &title, &to, above)
        }
        Some("note") => {
            let (title, text) = title_and_text(&args[1..], "note")?;
            note(&cwd, &title, &text)
        }
        Some("tell") => {
            let (title, text) = title_and_text(&args[1..], "tell")?;
            tell(&cwd, &title, &text)
        }
        Some("pass") => {
            let title = tasks::one_line(&args[1..].join(" "));
            if title.trim().is_empty() {
                return Err("say which: horadric quest pass \"title\"".into());
            }
            pass(&cwd, &title)
        }
        Some("fix") => {
            let (title, what) = title_and_text(&args[1..], "fix")?;
            fix(&cwd, &title, &what)
        }
        Some("aim") => match args.get(1).map(String::as_str) {
            Some("done") => aim(&cwd, &args[2..], true),
            _ => aim(&cwd, &args[1..], false),
        },
        Some("list") => list(&cwd, elsewhere),
        Some("spend") => spend(&cwd),
        Some("start") => start(&cwd),
        Some("pack") => show_pack(&cwd, &args[1..].join(" ")),
        _ => Err(USAGE.into()),
    }
}

/// `--project <name or folder>` taken out of the words, wherever it stands.
fn project_flag(args: &[String]) -> Result<(Option<String>, Vec<String>), String> {
    let Some(at) = args.iter().position(|a| a == "--project") else {
        return Ok((None, args.to_vec()));
    };
    let Some(name) = args.get(at + 1).filter(|n| !n.starts_with("--")) else {
        return Err("say which project: --project <name or folder>".into());
    };
    let mut rest = args[..at].to_vec();
    rest.extend_from_slice(&args[at + 2..]);
    Ok((Some(name.clone()), rest))
}

/// `horadric projects`: what goes on in every project at once.
pub fn projects() -> Result<(), String> {
    let saved = horadric_ui::town::saved_sessions();
    let mut all = Vec::new();
    let mut logs = Vec::new();
    for dir in horadric_ui::town::known_dirs() {
        let path = Path::new(&dir);
        let key = horadric_ui::folder_key(&dir);
        let sessions = saved
            .iter()
            .filter(|(cwd, _, _)| horadric_ui::folder_key(cwd) == key)
            .map(|(_, name, up)| (name.clone(), *up))
            .collect();
        let (mut open, mut working) = (0, 0);
        if file::file(path).is_file() {
            let log = tasks::parse(&file::read(path));
            for t in &log {
                match t.mark {
                    Mark::Open => open += 1,
                    Mark::Working => working += 1,
                    _ => {}
                }
            }
            logs.push((horadric_ui::project_name(&key), log));
        }
        all.push(horadric_ui::town::Overview {
            name: horadric_ui::project_name(&key),
            dir: dir.clone(),
            sessions,
            open,
            working,
            last_commit: last_commit(path),
        });
    }
    print!("{}", horadric_ui::town::overview(&all));
    let blocked = horadric_ui::town::needs_you(&logs, unix_now());
    if !blocked.is_empty() {
        print!("\n{blocked}");
    }
    Ok(())
}

/// The newest commit of the repository at `dir` as one line, empty when
/// there is none or git is not there.
fn last_commit(dir: &Path) -> String {
    std::process::Command::new("git")
        .args(["log", "-1", "--format=%h %s (%cr)"])
        .current_dir(dir)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

/// `--quest "title"` taken out of `quest blocked`'s words: the quest to
/// hand to the human, rather than the session's own.
fn quest_flag(args: &[String]) -> Result<(Option<String>, Vec<String>), String> {
    let Some(at) = args.iter().position(|a| a == "--quest") else {
        return Ok((None, args.to_vec()));
    };
    let tail = &args[at + 1..];
    let end = tail
        .iter()
        .position(|a| a.starts_with("--"))
        .unwrap_or(tail.len());
    let title = tasks::one_line(&tail[..end].join(" "));
    if title.is_empty() {
        return Err("say which quest: --quest \"title\"".into());
    }
    let mut rest = args[..at].to_vec();
    rest.extend_from_slice(&tail[end..]);
    if rest.iter().any(|a| a.starts_with("--")) {
        return Err(
            "a quest handed to the human waits on the human, so --quest takes no --on".into(),
        );
    }
    Ok((Some(title), rest))
}

/// What `quest blocked` says when a quest waits on the human and does not
/// say what they would do. The why may run long; this line is what they
/// act on, so it is asked for rather than left for them to work out. A
/// nudge, not a refusal, since sessions started before it still block.
const NO_YOU: &str = "Next time, say what the human would do in one plain line: horadric quest \
     blocked \"why\" --you \"Say go or drop on clip 1 at ~/Downloads/clip-1.mp4\". For this \
     one, run horadric quest ask \"<title>\" \"<that line>\".";

/// `--you "line"` taken out of `quest blocked`'s words: what the human
/// would do to free it.
fn you_flag(args: &[String]) -> Result<(Option<String>, Vec<String>), String> {
    let Some(at) = args.iter().position(|a| a == "--you") else {
        return Ok((None, args.to_vec()));
    };
    let tail = &args[at + 1..];
    let end = tail
        .iter()
        .position(|a| a.starts_with("--"))
        .unwrap_or(tail.len());
    let you = tasks::you_line(&tail[..end].join(" "));
    if you.is_empty() {
        return Err("say what the human would do: --you \"line\"".into());
    }
    let mut rest = args[..at].to_vec();
    rest.extend_from_slice(&tail[end..]);
    Ok((Some(you), rest))
}

/// The quest and the words of `quest note` and `quest tell`.
fn title_and_text(args: &[String], verb: &str) -> Result<(String, String), String> {
    let usage = || format!("usage: horadric quest {verb} \"title\" \"text\"");
    let [title, text @ ..] = args else {
        return Err(usage());
    };
    let text = tasks::one_line(&text.join(" "));
    if text.is_empty() {
        return Err(usage());
    }
    Ok((tasks::one_line(title), text))
}

/// The quest `quest move` moves, the quest it goes next to, and whether
/// above that one rather than below.
fn title_and_place(args: &[String]) -> Result<(String, String, bool), String> {
    let usage =
        || "usage: horadric quest move \"title\" --below \"title\" (or --above)".to_string();
    let at = args
        .iter()
        .position(|a| a == "--below" || a == "--above")
        .ok_or_else(usage)?;
    let title = tasks::one_line(&args[..at].join(" "));
    let to = tasks::one_line(&args[at + 1..].join(" "));
    if title.is_empty() || to.is_empty() || args[at + 1..].iter().any(|a| a.starts_with("--")) {
        return Err(usage());
    }
    Ok((title, to, args[at] == "--above"))
}

/// What `quest blocked` waits on: a quest in the log, written as an
/// `After:` line under it, or something else the runner checks.
#[derive(Debug, PartialEq)]
enum On {
    Quest(String),
    Check(Wait),
}

/// Why `quest blocked` is blocked, and what it waits on when a flag says:
/// the words before the flag are the why, the word after it the wait. A
/// wait is reason enough, so the why may be left out then.
fn why_and_wait(args: &[String], now: u64) -> Result<(String, Option<On>), String> {
    let flag = args.iter().position(|a| a.starts_with("--"));
    let (words, rest) = args.split_at(flag.unwrap_or(args.len()));
    let why = tasks::one_line(&words.join(" "));
    let wait = match rest {
        [] => None,
        [flag, value @ ..] => {
            let value = value.join(" ");
            if value.trim().is_empty() {
                return Err(format!("say what {flag} waits on"));
            }
            // `--on-quest` is the flag from before `After:` lines.
            Some(match flag.as_str() {
                "--on" | "--on-quest" => On::Quest(tasks::one_line(&value)),
                "--on-main" => On::Check(Wait::Main(value)),
                "--on-file" => On::Check(Wait::File(value)),
                "--on-cmd" => On::Check(Wait::Cmd(value)),
                "--on-outside" => On::Check(Wait::Outside(tasks::you_line(&value))),
                "--on-secret" => {
                    let name = value.trim();
                    if !horadric_core::vault::secret::valid_name(name) {
                        return Err(format!(
                            "--on-secret takes a secret's name, upper case letters, digits and _, \
                             a letter first, not {name}"
                        ));
                    }
                    On::Check(Wait::Secret(name.to_string()))
                }
                "--on-login" => {
                    let Some(tool) = horadric_core::vault::identity::Tool::from_name(&value) else {
                        let known: Vec<&str> = horadric_core::vault::identity::Tool::ALL
                            .iter()
                            .map(|t| t.name())
                            .collect();
                        return Err(format!(
                            "--on-login takes a tool Horadric logs in to ({}), not {}",
                            known.join(", "),
                            value.trim()
                        ));
                    };
                    On::Check(Wait::Login(tool.name().to_lowercase()))
                }
                "--until" => On::Check(Wait::Until(tasks::parse_when(&value, now).ok_or(
                    format!(
                        "--until takes +30m (or s, h, d), Unix seconds or a UTC time like \
                         2026-10-01T14:05Z, not {value}"
                    ),
                )?)),
                _ => return Err(USAGE.into()),
            })
        }
    };
    match (why.is_empty(), &wait) {
        (true, None) => Err("say why: horadric quest blocked \"what you need\"".into()),
        (true, Some(_)) => Ok(("waits".into(), wait)),
        (false, _) => Ok((why, wait)),
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// What `quest blocked` reports: why, what it waits on, and what the human
/// would do.
type Blocked<'a> = (&'a str, Option<On>, Option<&'a str>);

/// The agent's item is done, or blocked with why, what it waits on and
/// what the human would do, and what the agent says it achieved, for the
/// chronicle.
fn report(cwd: &Path, blocked: Option<Blocked>, summary: &str) -> Result<(), String> {
    let why = blocked.as_ref().map(|(w, _, _)| *w);
    let you = blocked.as_ref().and_then(|(_, _, y)| *y);
    let wait = blocked.and_then(|(_, w, _)| w);
    let id = session().ok_or("this is not a Horadric session, so there is no item to report on")?;
    let project = held(cwd, &id).ok_or(format!("{NO_LOG} has a quest held by {id}"))?;
    record_summary(&project, &id, summary);
    record_spend(&project, &id, cwd);
    if why.is_none() {
        record_lore(&project, &id, cwd, summary);
    }
    let mode = file::mode(&project);
    let mark = match why {
        Some(_) => Mark::Blocked,
        None => mode.finished(),
    };
    let since = why.map(|_| unix_now());
    let changed = file::update(&project, |text| match &wait {
        Some(On::Quest(title)) => tasks::block_after(text, &id, why, title, unix_now()),
        Some(On::Check(w)) => tasks::set_held(text, &id, mark, why, Some(w), since, you),
        None => tasks::set_held(text, &id, mark, why, None, since, you),
    })
    .map_err(|e| format!("{}: {e}", file::file(&project).display()))?;
    if !changed {
        return Err(format!("the quest held by {id} is already completed"));
    }
    // A wait a session set on this machine is the local agent's own
    // command, so it needs no second consent; only text pulled in from
    // the repo does.
    if let Some(On::Check(Wait::Cmd(c))) = &wait {
        if let Err(e) = file::approve(&project, c) {
            eprintln!("could not approve the wait command: {e}");
        }
    }
    sweep(&project);
    tell_app(&project);
    match (why, wait, mark) {
        (Some(_), Some(_), _) => println!(
            "Marked blocked until then. Horadric tells this session to go on once it \
             holds, so stop here."
        ),
        (Some(_), None, _) => {
            println!("Marked blocked. Say what you need, then wait for the human.")
        }
        (None, _, Mark::Done) => {
            println!("Quest completed. The next one starts once this turn ends.")
        }
        _ => println!("Marked for review. The human looks next; stop here."),
    }
    if why.is_none() {
        if let Some(ask) = notes_to_tend(&project, &id, cwd) {
            println!("{ask}");
        }
        if !noted(&project, &id, cwd) {
            println!("{ASK_FOR_NOTE}");
        }
    }
    Ok(())
}

/// What a quest's session is asked as it ends, when it left no note.
/// Agents seldom stop mid task to leave one (15 notes in 35 sessions over
/// three days, 2026-10-24), and the end is when they know the most.
const ASK_FOR_NOTE: &str = "Before you stop: if you found out something the next session would \
     otherwise have to find out again, leave it with lore_note, naming its files and, in \
     backticks, the functions and types it is about.";

/// Whether any of the quest's conversations, or a subagent of one, left a
/// note with `lore_note`.
fn noted(project: &Path, id: &str, cwd: &Path) -> bool {
    conversations(project, id, cwd)
        .iter()
        .any(|(conversation, cwd)| {
            let Some(path) = transcript::path(cwd, conversation) else {
                return false;
            };
            let read = |p: &Path| std::fs::read_to_string(p).unwrap_or_default();
            let mut subagents = std::fs::read_dir(path.with_extension("").join("subagents"))
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path());
            uptake::left_note(&read(&path)) || subagents.any(|p| uptake::left_note(&read(&p)))
        })
}

/// Moves the log's done quests that last saw anything happen days ago to
/// the done file, so the log every agent reads stays short. A quest the
/// chronicle never heard of is older than it. Tidying, so it can not fail
/// the command.
fn sweep(project: &Path) {
    let key = horadric_ui::folder_key(&project.to_string_lossy());
    let mut last: HashMap<String, u64> = HashMap::new();
    for r in horadric_ui::chronicle_all() {
        if r.project == key && !r.quest.is_empty() {
            let at = last.entry(r.quest.clone()).or_default();
            *at = (*at).max(r.at);
        }
    }
    let before = unix_now().saturating_sub(tasks::KEEP_DONE);
    let _ = file::sweep_done(project, |t| {
        t.holder
            .as_deref()
            .and_then(|h| last.get(h))
            .is_none_or(|&at| at < before)
    });
}

/// The title and the notes of `quest add`: the words before the first flag
/// make the title, on one line, the words after `--notes` the notes, and
/// each `--after` an `After:` line under them. Last, the quest it goes
/// right under, from `--below`. `--cloud` adds the line that asks for the
/// quest to run in Claude's cloud.
fn title_and_notes(args: &[String]) -> Result<(String, String, Option<String>), String> {
    let is_flag = |a: &String| a == "--notes" || a == "--after" || a == "--below" || a == "--cloud";
    let first = args.iter().position(is_flag).unwrap_or(args.len());
    let title = tasks::one_line(&args[..first].join(" "));
    let mut notes = Vec::new();
    let mut after = Vec::new();
    let mut below = None;
    let mut cloud = false;
    let mut rest = &args[first..];
    while let [flag, tail @ ..] = rest {
        let end = tail.iter().position(is_flag).unwrap_or(tail.len());
        let value = tail[..end].join(" ");
        if flag == "--after" {
            if value.trim().is_empty() {
                return Err("say which quest: --after \"title\"".into());
            }
            after.push(tasks::after_note(&value));
        } else if flag == "--below" {
            if value.trim().is_empty() {
                return Err("say which quest: --below \"title\"".into());
            }
            below = Some(tasks::one_line(&value));
        } else if flag == "--cloud" {
            if !value.trim().is_empty() {
                return Err("--cloud takes no words: put the title before the flags".into());
            }
            cloud = true;
        } else {
            notes.push(value);
        }
        rest = &tail[end..];
    }
    notes.extend(cloud.then(|| horadric_core::cloud::MARK.to_string()));
    notes.extend(after);
    Ok((title, notes.join("\n"), below))
}

fn add(
    cwd: &Path,
    title: &str,
    notes: &str,
    below: Option<&str>,
    elsewhere: bool,
) -> Result<(), String> {
    // This session's own main tree is not the log of the project it named.
    let project = if elsewhere {
        file::find_list(cwd).unwrap_or_else(|| cwd.to_path_buf())
    } else {
        session()
            .and_then(|id| held(cwd, &id))
            .or_else(main_list)
            .or_else(|| file::find_list(cwd))
            .unwrap_or_else(|| cwd.to_path_buf())
    };
    let done = file::read_done(&project);
    let mut chain = None;
    let mut found = Vec::new();
    write(&project, |text| {
        let log = tasks::parse(text);
        // An `After:` line naming either of two quests alike would match
        // both, so Warriv files none that is already in the log.
        if session().is_some_and(|id| warriv::is_warriv(&id)) {
            if let Some(t) = log.iter().find(|t| aim::same(&t.title, title)) {
                return Err(format!("\"{}\" is in the log already", t.title));
            }
        }
        let notes = &tasks::drop_done_after(notes, &log, &done);
        chain = tasks::chain_warning(&log, notes);
        found = scope::near(title, notes, &log, &done);
        match below {
            None => Ok(tasks::append_with_notes(text, title, notes)),
            Some(b) => warriv::add_below(text, b, title, notes),
        }
    })?;
    // Inside a session the new quest grows out of whatever that session
    // works, which the quest log draws as a branch: its quest, or else its
    // conversation, which Claude Code names to the commands it runs.
    if let Some(by) = session().filter(|_| !elsewhere) {
        let conversation = std::env::var("CLAUDE_CODE_SESSION_ID").unwrap_or_default();
        record(
            &project,
            String::new(),
            title,
            Happened::Added { by, conversation },
        );
    }
    warriv_ran(&project, Command::Add, title, notes);
    tell_app(&project);
    println!("Added to {}", file::file(&project).display());
    if let Some(chain) = chain {
        println!("{chain}");
    }
    overlap(&project, title, notes, found);
    Ok(())
}

/// Says when the quest just filed covers ground another one covers: to
/// the filer here, and to Warriv as an event unless Warriv filed it,
/// since it reads this. A model weighs what the words found first, so
/// two quests that only touch one area say nothing.
fn overlap(project: &Path, title: &str, notes: &str, found: Vec<scope::Near>) {
    if found.is_empty() {
        return;
    }
    let verdicts = judge(project, title, notes, &found);
    let judged: Vec<(scope::Near, Option<scope::Verdict>)> = match verdicts {
        Some(v) => found.into_iter().zip(v.into_iter().map(Some)).collect(),
        None => found.into_iter().map(|n| (n, None)).collect(),
    };
    let me = std::env::current_exe()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| "horadric".into());
    if let Some(w) = scope::warning(&me, title, &judged) {
        println!("{w}");
    }
    if session().is_some_and(|id| warriv::is_warriv(&id)) {
        return;
    }
    if let Some(detail) = scope::event_detail(&judged) {
        post_app(&TasksChanged {
            dir: project.to_string_lossy().into_owned(),
            quest: Some(title.to_string()),
            overlap: Some(detail),
            by: session(),
            ..TasksChanged::default()
        });
    }
}

/// Asks a small model which of the quests found are the same work: one
/// served locally when it answers, else Haiku. None when none can be
/// asked or answered, and the words alone speak.
fn judge(
    project: &Path,
    title: &str,
    notes: &str,
    found: &[scope::Near],
) -> Option<Vec<scope::Verdict>> {
    if std::env::var(SCOPE_MODEL_ENV).is_ok_and(|v| v == "0") {
        return None;
    }
    let prompt = scope::judge_prompt(title, notes, found);
    let began = std::time::Instant::now();
    let may_ask_claude = judge_may_ask_claude(std::env::var(BACKEND_ENV).ok().as_deref());
    let local = judge_locally(&prompt, !may_ask_claude);
    if let Some(v) = local.and_then(|r| scope::verdicts(&r, found.len())) {
        return Some(v);
    }
    if !may_ask_claude {
        return None;
    }
    let left = JUDGE_LONGEST.saturating_sub(began.elapsed());
    scope::verdicts(&judge_by_haiku(project, &prompt, left)?, found.len())
}

/// The mark the app starts a local session with.
const BACKEND_ENV: &str = "HORADRIC_BACKEND";

/// Whether a quest's title and notes may go to Anthropic. Not from a
/// session on a local model: what is written there stays on this network,
/// and the word match is good enough when no local model answers.
fn judge_may_ask_claude(backend: Option<&str>) -> bool {
    backend != Some("local")
}

/// The most of [`JUDGE_LONGEST`] a local model gets, so Haiku has time
/// left after a slow one.
const JUDGE_LOCAL_LONGEST: std::time::Duration = std::time::Duration::from_secs(20);

/// The prompt says everything; a local model still wants to be told it is
/// not chatting.
const JUDGE_SYSTEM: &str = "You compare tasks in a project's task list. Answer in exactly \
    the format asked for and write nothing else.";

/// `private` is a quest written in a session on a local model: its
/// words go to a local model or nowhere, so it is asked even while the
/// helper jobs are kept off local models.
#[cfg(not(target_os = "linux"))]
fn judge_locally(prompt: &str, private: bool) -> Option<String> {
    use horadric_ui::local_llm;
    match private {
        true => local_llm::ask_private(JUDGE_SYSTEM, prompt, JUDGE_LOCAL_LONGEST),
        false => local_llm::ask(JUDGE_SYSTEM, prompt, JUDGE_LOCAL_LONGEST),
    }
}

/// A node has no UI crate and so nobody to ask locally.
#[cfg(target_os = "linux")]
fn judge_locally(_prompt: &str, _private: bool) -> Option<String> {
    None
}

/// Haiku's answer through `claude`, run with no tools, hooks or MCP
/// servers, so it is no session.
fn judge_by_haiku(project: &Path, prompt: &str, longest: std::time::Duration) -> Option<String> {
    let mut c = std::process::Command::new("claude");
    c.current_dir(project)
        .arg("-p")
        .arg(prompt)
        .args(["--model", "haiku", "--tools", "", "--strict-mcp-config"])
        .arg("--no-session-persistence")
        .args(["--settings", r#"{"disableAllHooks":true}"#])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    // The human's own `ANTHROPIC_*` variables stay: an API key or a
    // gateway is how they reach Claude. A local session's never get
    // here, see `judge_may_ask_claude`.
    for (k, _) in std::env::vars() {
        if k.starts_with("HORADRIC_") {
            c.env_remove(k);
        }
    }
    let mut child = c.spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = std::io::Read::read_to_string(&mut stdout, &mut s);
        s
    });
    let deadline = std::time::Instant::now() + longest;
    while child.try_wait().ok()?.is_none() {
        if std::time::Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    reader.join().ok()
}

/// How long `quest add` waits for the model before the words alone speak.
const JUDGE_LONGEST: std::time::Duration = std::time::Duration::from_secs(60);

/// Changes the log with `change`, which says what is wrong when it can
/// not.
fn write(
    project: &Path,
    change: impl FnOnce(&str) -> Result<String, String>,
) -> Result<(), String> {
    let mut wrong = None;
    file::update(project, |text| {
        change(text).map_err(|e| wrong = Some(e)).ok()
    })
    .map_err(|e| format!("{}: {e}", file::file(project).display()))?;
    wrong.map_or(Ok(()), Err)
}

/// The project whose log a command about any quest works on.
fn log_of(cwd: &Path) -> Result<PathBuf, String> {
    main_list()
        .or_else(|| file::find_list(cwd))
        .ok_or_else(|| NO_LOG.to_string())
}

/// A notes line under a quest, marked as Warriv's when Warriv wrote it.
fn note(cwd: &Path, title: &str, text: &str) -> Result<(), String> {
    let project = log_of(cwd)?;
    let line = match session() {
        Some(id) if warriv::is_warriv(&id) => warriv::note(text),
        _ => text.to_string(),
    };
    write(&project, |log| warriv::add_note(log, title, &line))?;
    warriv_ran(&project, Command::Note, title, text);
    // The away card lists what was assumed, for the human to overrule.
    if let Some(assumed) = tasks::assumed(text) {
        let what = Happened::Assumed {
            text: assumed.to_string(),
        };
        record(&project, String::new(), title, what);
    }
    tell_app(&project);
    println!("Noted under the quest.");
    Ok(())
}

/// Moves a quest and its notes right under another quest, or above it.
fn move_quest(cwd: &Path, title: &str, to: &str, above: bool) -> Result<(), String> {
    let project = log_of(cwd)?;
    write(&project, |log| warriv::move_quest(log, title, to, above))?;
    let place = format!("{} {to}", if above { "above" } else { "below" });
    warriv_ran(&project, Command::Move, title, &place);
    tell_app(&project);
    println!("Moved.");
    Ok(())
}

/// Hands a quest a session holds to the human, with the question.
fn hand_on(cwd: &Path, title: &str, question: &str) -> Result<(), String> {
    let project = log_of(cwd)?;
    write(&project, |log| {
        warriv::hand_on(log, title, question, unix_now())
    })?;
    warriv_ran(&project, Command::Blocked, title, question);
    tell_app(&project);
    println!("Handed to the human. The quest waits for their answer.");
    Ok(())
}

/// The blocked quest `title` in the log, by its line.
fn blocked_quest(log: &str, title: &str) -> Result<tasks::Task, String> {
    let list = tasks::parse(log);
    let t = match tasks::find(&list, title) {
        Ok(i) => list[i].clone(),
        Err(0) => return Err(format!("no quest is called \"{title}\"")),
        Err(_) => return Err(format!("\"{title}\" matches more than one quest")),
    };
    if t.mark != Mark::Blocked {
        return Err(format!("\"{}\" is not blocked", t.title));
    }
    Ok(t)
}

/// Says what the human would do for a quest blocked on them, the one line
/// they act on.
fn ask(cwd: &Path, title: &str, text: &str) -> Result<(), String> {
    let project = log_of(cwd)?;
    write(&project, |log| {
        let t = blocked_quest(log, title)?;
        tasks::set_ask(log, t.line, &t.title, text).ok_or_else(|| "the log changed".to_string())
    })?;
    warriv_ran(&project, Command::Note, title, text);
    tell_app(&project);
    println!("Said what the human would do.");
    Ok(())
}

/// Closes a blocked quest the human no longer wants, with why under it.
fn drop_quest(cwd: &Path, title: &str, why: &str) -> Result<(), String> {
    let project = log_of(cwd)?;
    write(&project, |log| {
        let t = blocked_quest(log, title)?;
        tasks::drop_quest(log, t.line, &t.title, why).ok_or_else(|| "the log changed".to_string())
    })?;
    tell_app(&project);
    println!("Dropped. It is closed with why under it.");
    Ok(())
}

/// Takes a quest out of the log, notes and all, as the quest log's Delete
/// does. In another project, its own log: this session's main tree is not
/// that one's.
fn remove(cwd: &Path, title: &str, elsewhere: bool) -> Result<(), String> {
    let project = match elsewhere {
        true => file::find_list(cwd).ok_or_else(|| NO_LOG.to_string())?,
        false => log_of(cwd)?,
    };
    let mut gone = String::new();
    write(&project, |log| {
        let list = tasks::parse(log);
        // Outside a session it is the human, or the app at the Hireling's
        // word, and the log's own menu is the rule.
        let at = match session().is_none() || crate::mcp::serves_hireling() {
            true => tasks::removable_by_hand(&list, title)?,
            false => tasks::removable(&list, title)?,
        };
        let t = &list[at];
        gone = t.title.clone();
        tasks::remove(log, t.line, &t.title).ok_or_else(|| "the log changed".to_string())
    })?;
    tell_app(&project);
    println!("Removed \"{gone}\" from the log.");
    Ok(())
}

/// Has the app type `text` into the session holding a quest, once it is
/// between turns. A quest nobody holds has no session to hear it.
fn tell(cwd: &Path, title: &str, text: &str) -> Result<(), String> {
    let project = log_of(cwd)?;
    let list = tasks::parse(&file::read(&project));
    let t = match tasks::find(&list, title) {
        Ok(i) => &list[i],
        Err(0) => return Err(format!("no quest is called \"{title}\"")),
        Err(_) => return Err(format!("\"{title}\" matches more than one quest")),
    };
    if t.holder.is_none() || !t.mark.held() {
        return Err(format!(
            "no session holds \"{}\"; add a note to it instead",
            t.title
        ));
    }
    let heard = post_app(&TasksChanged {
        dir: project.to_string_lossy().into_owned(),
        quest: Some(t.title.clone()),
        tell: Some(text.to_string()),
        by: session(),
        ..TasksChanged::default()
    });
    if heard != Some(200) {
        return Err("Horadric did not hear it. Add a note to the quest instead.".into());
    }
    warriv_ran(&project, Command::Tell, &t.title, text);
    println!("Horadric types it into the quest's session once that is between turns.");
    Ok(())
}

/// A quest waiting for review is good: completed, so it lands on main as
/// the human's approval would.
fn pass(cwd: &Path, title: &str) -> Result<(), String> {
    let project = log_of(cwd)?;
    write(&project, |log| warriv::pass(log, title))?;
    tell_app(&project);
    println!("Passed. It lands on main as an approval would; stop here.");
    Ok(())
}

/// Sends a quest waiting for review back: the app tells its session what
/// is wrong, or files a fix-up quest when that session is gone, which only
/// the app knows.
fn fix(cwd: &Path, title: &str, what: &str) -> Result<(), String> {
    let project = log_of(cwd)?;
    let t = warriv::reviewed(&file::read(&project), title)?;
    let heard = post_app(&TasksChanged {
        dir: project.to_string_lossy().into_owned(),
        quest: Some(t.title.clone()),
        fix: Some(what.to_string()),
        by: session(),
        ..TasksChanged::default()
    });
    if heard != Some(200) {
        return Err("Horadric did not hear it. Add a note to the quest instead.".into());
    }
    warriv_ran(&project, Command::Fix, &t.title, what);
    println!("Sent back. Horadric tells its session, or files a fix-up quest; stop here.");
    Ok(())
}

/// Adds an aim to the top of the log, or marks one reached.
fn aim(cwd: &Path, words: &[String], done: bool) -> Result<(), String> {
    let text = tasks::one_line(&words.join(" "));
    if text.is_empty() {
        return Err(USAGE.into());
    }
    // The first aim may come before any quest, so it can start the log.
    let project = main_list()
        .or_else(|| file::find_list(cwd))
        .unwrap_or_else(|| cwd.to_path_buf());
    write(&project, |log| match done {
        true => aim::reach(log, &text),
        false => aim::add(log, &text),
    })?;
    tell_app(&project);
    println!(
        "{}",
        match done {
            true => "Marked reached.",
            false => "Aim added. Warriv files quests toward it when the log runs dry in auto mode.",
        }
    );
    Ok(())
}

fn list(cwd: &Path, elsewhere: bool) -> Result<(), String> {
    let project = if elsewhere {
        file::find_list(cwd)
    } else {
        main_list().or_else(|| file::find_list(cwd))
    }
    .ok_or(NO_LOG)?;
    let text = file::read(&project);
    for a in aim::read(&text) {
        let head = if a.reached { aim::REACHED } else { aim::OPEN };
        println!("{head}{}", a.text);
    }
    for t in tasks::parse(&text) {
        let holder = t.holder.map(|h| format!(" @{h}")).unwrap_or_default();
        println!("[{}] {}{holder}", t.mark.char(), t.title);
    }
    Ok(())
}

/// Lore's yardstick: whether quests started with a context pack spend
/// fewer tokens than those without, and how large a window they carried.
/// Quests done before their spend, files or window were kept get them now
/// from their last conversation, so there is a baseline to compare with
/// and the packs have something to draw on from the start.
fn spend(cwd: &Path) -> Result<(), String> {
    let project = main_list().or_else(|| file::find_list(cwd)).ok_or(NO_LOG)?;
    let key = horadric_ui::folder_key(&project.to_string_lossy());
    let list = tasks::parse(&file::read(&project));
    let quests = chronicle::quests(&horadric_ui::chronicle_all(), &[], &key, &list);
    let mut filled = 0;
    for q in &quests {
        let Some((conversation, cwd)) = &q.conversation else {
            continue;
        };
        let keep = |what| record(&project, q.id.clone(), &q.title, what);
        let before = filled;
        if q.touched.is_none() {
            if let Some(Touched { read, changed }) =
                transcript::touched(cwd, conversation).filter(|t| !t.is_empty())
            {
                keep(Happened::Touched { read, changed });
                filled += 1;
            }
        }
        // A record from before the window was kept is read again, so the
        // window has a baseline as the pack had.
        let no_window = q
            .spend
            .as_ref()
            .is_none_or(|s| s.first_window == 0 || s.results.is_empty());
        if no_window && q.outcome == chronicle::Outcome::Done {
            if let Some(spend) = transcript::spend(cwd, conversation).filter(|s| !s.is_empty()) {
                let conversation = conversation.clone();
                keep(Happened::Spent {
                    sittings: vec![Sitting {
                        conversation,
                        spend,
                    }],
                });
                filled = before + 1;
            }
        }
    }
    if filled > 0 {
        println!("Kept the spend and files of {filled} earlier quests.");
    }
    let quests = chronicle::quests(&horadric_ui::chronicle_all(), &[], &key, &list);
    println!("{}", pack::compare(&quests));
    println!("{}", pack::uptake(&quests).line("Packs as given"));
    println!(
        "{}",
        pack::replay(&quests, &pack::TUNING).line("Packs as drawn now")
    );
    println!("\n{}", recall_uptake(&project, &quests));
    Ok(())
}

/// Whether the memory's hits were used by the done quests they were
/// handed to, and what quests spent with memory put in unasked against
/// without. The hits come from the log of handings and from each quest's
/// transcript (its prompt, the hooks' added context, `lore_recall`), so
/// quests from before the log count too.
fn recall_uptake(project: &Path, quests: &[chronicle::Quest]) -> String {
    let log = horadric_hooks::given::read();
    let lexicon: HashMap<String, String> = lore::Place::of(project)
        .ok()
        .and_then(|place| {
            let dir = horadric_hooks::state_dir()?.join("memory");
            let tongue = horadric_memory::horadrim::Tongue::load(&dir).ok()?;
            let lex = tongue.projects.get(place.key())?.clone();
            Some(lex.sigils.into_iter().map(|s| (s.sigil, s.name)).collect())
        })
        .unwrap_or_default();
    let mut judged = Vec::new();
    for q in quests
        .iter()
        .filter(|q| !q.main && q.outcome == chronicle::Outcome::Done)
    {
        let Some((conversation, cwd)) = &q.conversation else {
            continue;
        };
        let Some(text) =
            transcript::path(cwd, conversation).and_then(|p| std::fs::read_to_string(p).ok())
        else {
            continue;
        };
        let mut session = uptake::read(&text, conversation);
        session.given.extend(
            log.iter()
                .filter(|g| {
                    g.conversation == *conversation
                        || (g.conversation.is_empty() && g.session == q.id)
                })
                .cloned(),
        );
        for g in &mut session.given {
            uptake::resolve(&mut g.hits, &lexicon);
        }
        let spent = q.spend.as_ref().map(|s| (s.tokens.total(), s.calls));
        judged.push((uptake::tally(&session.given, &session.acts), spent));
    }
    uptake::report(&judged)
}

/// What a session's first window is made of: Horadric's own prompts and
/// MCP tools, the instruction files, and the skills every enabled plugin
/// lists in every session, against the median first window of this
/// project's done quests. The pieces Horadric cannot read back (Claude
/// Code's own prompt and built-in tools, the quest's prompt and pack) are
/// the rest.
fn start(cwd: &Path) -> Result<(), String> {
    let project = main_list().or_else(|| file::find_list(cwd)).ok_or(NO_LOG)?;
    let main = main_tree().unwrap_or_else(|| cwd.to_path_buf());
    let key = horadric_ui::folder_key(&project.to_string_lossy());
    let list = tasks::parse(&file::read(&project));
    let quests = chronicle::quests(&horadric_ui::chronicle_all(), &[], &key, &list);
    let mut starts: Vec<u64> = quests
        .iter()
        .filter(|q| q.outcome == chronicle::Outcome::Done)
        .filter_map(|q| q.spend.as_ref())
        .map(|s| s.first_window)
        .filter(|w| *w > 0)
        .collect();
    starts.sort_unstable();
    let median = starts.get(starts.len() / 2).copied().unwrap_or(0);
    let chars = |s: &str| s.len() as u64;
    let horadric = "horadric";
    let rel = file::rel(&main);
    let mut pieces: Vec<(String, u64)> = vec![
        (
            "Horadric's quest prompt (the log, how to end a quest, waits)".into(),
            chars(&tasks::system_prompt(horadric, rel, None)),
        ),
        (
            "Horadric's trunk prompt (commit small, stage by name)".into(),
            chars(&horadric_core::worktree::trunk_prompt(
                &main.to_string_lossy(),
                Some("main"),
            )),
        ),
        (
            "Horadric's heavy prompt".into(),
            chars(&horadric_core::heavy::system_prompt(horadric)),
        ),
    ];
    // The browser pane and the MCP server's tools need the app.
    #[cfg(windows)]
    pieces.extend([
        (
            "Horadric's browser pane prompt".into(),
            chars(horadric_ui::AGENT_PROMPT),
        ),
        (
            "Horadric's MCP server instructions (browser, desk, takeover, lore)".into(),
            chars(&crate::mcp::instructions()) + chars(crate::mcp::LORE),
        ),
        (
            "Horadric's MCP tool list, when not deferred".into(),
            chars(&crate::mcp::tool_list(true).to_string()),
        ),
    ]);
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_default();
    let read = |p: &Path| {
        std::fs::read_to_string(p)
            .map(|s| s.len() as u64)
            .unwrap_or(0)
    };
    pieces.push(("CLAUDE.md (project)".into(), read(&main.join("CLAUDE.md"))));
    pieces.push((
        "CLAUDE.md (global)".into(),
        read(&home.join(".claude").join("CLAUDE.md")),
    ));
    let memory_key: String = main
        .to_string_lossy()
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    pieces.push((
        "Memory index (MEMORY.md)".into(),
        read(
            &home
                .join(".claude")
                .join("projects")
                .join(memory_key)
                .join("memory")
                .join("MEMORY.md"),
        ),
    ));
    pieces.extend(plugin_skills(&home.join(".claude")));
    pieces.retain(|(_, n)| *n > 0);
    print!("{}", horadric_core::spend::start_table(&pieces, median));
    println!(
        "`horadric context` measures each connector, plugin and skill from a real session, \
         says which went unused, and turns them off."
    );
    if median == 0 {
        println!(
            "No quest of this project has a window recorded yet; run `horadric quest spend` first."
        );
    }
    Ok(())
}

/// The skills each enabled plugin lists in every session's prompt, as
/// their names and descriptions, which is what the listing costs: one
/// piece per plugin.
fn plugin_skills(claude: &Path) -> Vec<(String, u64)> {
    let json = |p: PathBuf| -> serde_json::Value {
        std::fs::read_to_string(p)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or(serde_json::Value::Null)
    };
    let settings = json(claude.join("settings.json"));
    let installed = json(claude.join("plugins").join("installed_plugins.json"));
    let Some(enabled) = settings.get("enabledPlugins").and_then(|v| v.as_object()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (name, on) in enabled {
        if on.as_bool() != Some(true) {
            continue;
        }
        let Some(path) = installed
            .get("plugins")
            .and_then(|p| p.get(name))
            .and_then(|v| v.as_array())
            .and_then(|v| v.first())
            .and_then(|v| v.get("installPath"))
            .and_then(|v| v.as_str())
        else {
            continue;
        };
        let mut chars = 0;
        let mut skills = 0;
        for folder in ["skills", "agents"] {
            let Ok(entries) = std::fs::read_dir(Path::new(path).join(folder)) else {
                continue;
            };
            for e in entries.flatten() {
                let p = e.path();
                let md = if p.is_dir() { p.join("SKILL.md") } else { p };
                let Ok(text) = std::fs::read_to_string(&md) else {
                    continue;
                };
                let n = horadric_core::spend::listed_chars(&text);
                if n > 0 {
                    chars += n;
                    skills += 1;
                }
            }
        }
        let short = name.split('@').next().unwrap_or(name);
        out.push((
            format!("Plugin {short}: {skills} skills and agents listed"),
            chars,
        ));
    }
    out
}

/// The done quests of the project `cwd` is in and the files each touched,
/// for the Arcane Sanctuary's quest nodes.
#[cfg(windows)]
pub(crate) fn finished(cwd: &Path) -> Vec<(String, Touched)> {
    let Some(project) = main_list().or_else(|| file::find_list(cwd)) else {
        return Vec::new();
    };
    finished_in(&project, &horadric_ui::chronicle_all())
}

/// The done quests of the project whose log is in `project`, from the
/// chronicle's `records`, read once by a caller that asks of many projects.
#[cfg(windows)]
pub(crate) fn finished_in(project: &Path, records: &[Record]) -> Vec<(String, Touched)> {
    let key = horadric_ui::folder_key(&project.to_string_lossy());
    let list = tasks::parse(&file::read(project));
    chronicle::quests(records, &[], &key, &list)
        .into_iter()
        .filter(|q| q.outcome == chronicle::Outcome::Done)
        .filter_map(|q| Some((q.title, q.touched.filter(|t| !t.is_empty())?)))
        .collect()
}

/// The context pack a quest in the log gets when it starts, so whoever
/// files it can see it and put what it misses in the quest's notes.
fn show_pack(cwd: &Path, title: &str) -> Result<(), String> {
    let project = main_list().or_else(|| file::find_list(cwd)).ok_or(NO_LOG)?;
    let key = horadric_ui::folder_key(&project.to_string_lossy());
    let list = tasks::parse(&file::read(&project));
    let task = list
        .iter()
        .find(|t| t.title == title.trim())
        .ok_or_else(|| format!("no quest \"{title}\" in the log"))?;
    let quests = chronicle::quests(&horadric_ui::chronicle_all(), &[], &key, &list);
    let mut hints = pack::pack(task, &quests);
    hints.retain(|h| project.join(&h.file).exists());
    match pack::render(&hints) {
        t if t.is_empty() => println!("No finished quest is like it."),
        t => println!("{t}"),
    }
    #[cfg(windows)]
    match crate::lore::recall_strong(&project, &tasks::recall_query(task)) {
        Some(Some(recalled)) => println!("\n{}", tasks::recalled(&recalled)),
        Some(None) => println!("\nMemory recalls nothing strong of it."),
        None => println!("\nNo running Horadric answered, so memory was not asked."),
    }
    Ok(())
}

/// Keeps the agent's word on its quest, before the mark that ends it, so
/// the quest log has it however the quest ends up. Said nothing, nothing
/// is kept.
fn record_summary(project: &Path, id: &str, summary: &str) {
    let text = tasks::one_line(summary).trim().to_string();
    if text.is_empty() {
        return;
    }
    let list = tasks::parse(&file::read(project));
    let title = chronicle::worked_by(&list, id)
        .map(|t| t.title.clone())
        .unwrap_or_default();
    record(project, id.to_string(), &title, Happened::Summary { text });
}

/// Keeps what the quest's [`conversations`] spent in tokens and which
/// files they read and changed. The app keeps the spend for a quest
/// marked done any other way.
fn record_spend(project: &Path, id: &str, cwd: &Path) {
    let key = horadric_ui::folder_key(&project.to_string_lossy());
    let seen = conversations(project, id, cwd);
    let mut touched = Touched::default();
    for (conversation, cwd) in &seen {
        if let Some(t) = transcript::touched(cwd, conversation) {
            touched.add(&t);
        }
    }
    let list = tasks::parse(&file::read(project));
    let title = chronicle::worked_by(&list, id)
        .map(|t| t.title.clone())
        .unwrap_or_default();
    let records = horadric_ui::chronicle_all();
    if let Some(r) = horadric_ui::spent(&records, &key, id, &title, seen, unix_now()) {
        horadric_ui::chronicle(&r);
    }
    if !touched.is_empty() {
        let Touched { read, changed } = touched;
        record(
            project,
            id.to_string(),
            &title,
            Happened::Touched { read, changed },
        );
    }
}

/// The conversations of a quest, each with the folder it ran in: this
/// one, whose last turn has not ended yet, and every one the chronicle
/// saw a turn of under this quest.
fn conversations(project: &Path, id: &str, cwd: &Path) -> Vec<(String, String)> {
    let key = horadric_ui::folder_key(&project.to_string_lossy());
    let mut seen: Vec<(String, String)> = Vec::new();
    if let Ok(now) = std::env::var("CLAUDE_CODE_SESSION_ID") {
        seen.push((now, cwd.to_string_lossy().into_owned()));
    }
    for c in chronicle::conversations(&horadric_ui::chronicle_all(), &key, id) {
        if !seen.iter().any(|(s, _)| *s == c.0) {
            seen.push(c);
        }
    }
    seen
}

/// The files a quest changed, relative to the top of `place`. A
/// worktree's branch says exactly what the quest changed. In the main
/// tree other sessions' changes are mixed in, so the files its own
/// conversations wrote are taken instead.
fn quest_files(place: &lore::Place, project: &Path, id: &str, cwd: &Path) -> Vec<String> {
    if let Some(files) = place.branch_changes() {
        return files;
    }
    let mut written = Vec::new();
    for (conversation, cwd) in conversations(project, id, cwd) {
        let text = transcript::path(&cwd, &conversation)
            .and_then(|p| std::fs::read_to_string(p).ok())
            .unwrap_or_default();
        written.extend(horadric_core::lore::edited(&text));
    }
    let rel = written
        .iter()
        .filter_map(|f| place.relative([f.as_str()]).ok())
        .flatten()
        .collect::<Vec<_>>()
        .join("\n");
    horadric_core::lore::changed_paths(&rel)
}

/// What reads a file's symbols, which only the Windows build has (its
/// code index lives with the MCP server); elsewhere files are judged
/// whole.
#[cfg(windows)]
fn code_pieces() -> Option<horadric_memory::parts::PieceSource> {
    Some(crate::code::pieces)
}

#[cfg(not(windows))]
fn code_pieces() -> Option<horadric_memory::parts::PieceSource> {
    None
}

/// What the agent ending a quest is asked of the notes on the files it
/// changed: those maybe stale, and those of a file crowded with notes,
/// to check against the code it just worked on. None when there are
/// none, or the lore can not be read: tending it is no reason to fail.
fn notes_to_tend(project: &Path, id: &str, cwd: &Path) -> Option<String> {
    let place = lore::Place::of(cwd).ok()?;
    let changed = quest_files(&place, project, id, cwd);
    let notes = place.read().ok()?.notes;
    let tree = horadric_memory::parts::Tree::new(&place.top, code_pieces());
    horadric_hooks::tend::ask(&notes, &changed, |n| {
        let c = horadric_memory::recall::Candidate::note(n);
        !horadric_memory::recall::stale(&c, &tree).is_empty()
    })
}

/// Takes a lore note of what the quest achieved, naming the files it
/// changed, so a later session asking about them finds it. An agent mid
/// task rarely stops to take one itself. A quest done again replaces its
/// note. A failure is only said: the quest is done either way.
fn record_lore(project: &Path, id: &str, cwd: &Path, summary: &str) {
    let list = tasks::parse(&file::read(project));
    let Some(title) = chronicle::worked_by(&list, id).map(|t| t.title.clone()) else {
        return;
    };
    let kept = lore::Place::of(cwd).and_then(|place| {
        let files = quest_files(&place, project, id, cwd);
        let text = horadric_core::lore::quest_note(&title, summary);
        let marks = place.marks(files);
        let commit = place.commit();
        place.change(|l| {
            let old = l.of_quest(&title);
            l.add(&text, marks, &commit, lore::now(), &old)
        })
    });
    if let Err(e) = kept {
        eprintln!("horadric: no lore note of this quest: {e}");
    }
}

/// A command Warriv ran, for the chronicle's story of its wake, or an
/// errand's session, for its cast's. Anyone else's command is no part of
/// one.
fn warriv_ran(project: &Path, command: Command, title: &str, text: &str) {
    let Some(wake) = session().filter(|id| warriv::is_warriv(id) || runeword::is_errand(id)) else {
        return;
    };
    record(
        project,
        String::new(),
        title,
        Happened::WarrivRan {
            wake,
            conversation: std::env::var("CLAUDE_CODE_SESSION_ID").unwrap_or_default(),
            command,
            text: text.to_string(),
        },
    );
}

/// Appends to the same chronicle the app writes. It is a record, not the
/// report, so it can not fail the command.
fn record(project: &Path, quest: String, title: &str, what: Happened) {
    horadric_ui::chronicle(&Record {
        at: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
        project: horadric_ui::folder_key(&project.to_string_lossy()),
        quest,
        title: title.to_string(),
        what,
    });
}

/// The project whose list has the session's item: for a session in a
/// worktree of its own, in the main working tree, or else above `cwd`. The
/// main tree goes first because a worktree can hold a committed copy of the
/// log with the same holder line, and marking that copy leaves the real
/// quest unfinished.
fn held(cwd: &Path, id: &str) -> Option<PathBuf> {
    main_tree()
        .and_then(|main| file::find_held(&main, id))
        .or_else(|| file::find_held(cwd, id))
}

/// The list in the main working tree, for a session in a worktree, which
/// has none of its own or an old copy.
fn main_list() -> Option<PathBuf> {
    file::find_list(&main_tree()?)
}

fn main_tree() -> Option<PathBuf> {
    std::env::var_os(TASKS_ENV)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

pub(crate) fn session() -> Option<String> {
    std::env::var(SESSION_ENV).ok().filter(|s| !s.is_empty())
}

/// Asks the Horadric that owns this session, or the one on the usual port,
/// to read the list again. It would notice by itself within a second, so a
/// Horadric that is not listening is no error.
fn tell_app(project: &Path) {
    post_app(&TasksChanged {
        dir: PathBuf::from(project).to_string_lossy().into_owned(),
        by: session(),
        ..TasksChanged::default()
    });
}

/// Posts to the Horadric that owns this session, and says what it answered.
pub(crate) fn post_app(body: &TasksChanged) -> Option<u16> {
    let owner = std::env::var(OWNER_ENV).ok().and_then(|p| p.parse().ok());
    // A session's owner is the one Horadric it may mean. Only a port this
    // caller chose itself could be another instance's.
    let state = match owner {
        Some(_) => String::new(),
        None => horadric_hooks::state_header(),
    };
    let (status, reply) = client::ask(
        owner.unwrap_or_else(horadric_hooks::port),
        TASKS_PATH,
        &[(COMMAND_HEADER, "tasks"), (STATE_HEADER, &state)],
        &body.to_json(),
        std::time::Duration::from_secs(2),
    )
    .ok()?;
    if status == client::REFUSED {
        eprintln!("{}", client::reason(&reply));
    }
    Some(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_local_session_keeps_the_judge_off_claude() {
        assert!(judge_may_ask_claude(None));
        assert!(judge_may_ask_claude(Some("claude")));
        assert!(!judge_may_ask_claude(Some("local")));
    }

    fn words(s: &[&str]) -> Vec<String> {
        s.iter().map(|w| w.to_string()).collect()
    }

    #[test]
    fn blocked_takes_why_then_what_it_waits_on() {
        let w = |a: &[&str]| why_and_wait(&words(a), 1000);
        let check = |w: Wait| Some(On::Check(w));
        assert_eq!(w(&["needs", "a key"]), Ok(("needs a key".into(), None)));
        assert_eq!(
            w(&["needs B", "--on", "Build", "B"]),
            Ok(("needs B".into(), Some(On::Quest("Build B".into()))))
        );
        // The flag from before After: lines still works, and writes one.
        assert_eq!(
            w(&["needs B", "--on-quest", "Build B"]),
            Ok(("needs B".into(), Some(On::Quest("Build B".into()))))
        );
        assert_eq!(
            w(&["--on-file", "out/x"]),
            Ok(("waits".into(), check(Wait::File("out/x".into()))))
        );
        assert_eq!(
            w(&["later", "--until", "+1m"]),
            Ok(("later".into(), check(Wait::Until(1060))))
        );
        assert_eq!(
            w(&["x", "--on-cmd", "git diff --quiet"]),
            Ok(("x".into(), check(Wait::Cmd("git diff --quiet".into()))))
        );
        assert_eq!(
            w(&["x", "--on-main", "abc"]),
            Ok(("x".into(), check(Wait::Main("abc".into()))))
        );
        assert!(w(&[]).is_err());
        assert!(w(&["x", "--on"]).is_err());
        assert!(w(&["x", "--until", "soon"]).is_err());
        assert!(w(&["x", "--on-moon", "y"]).is_err());
        assert_eq!(
            w(&["x", "--on-outside", "the", "reply"]),
            Ok(("x".into(), check(Wait::Outside("the reply".into()))))
        );
        assert_eq!(
            w(&["x", "--on-secret", "GITHUB_TOKEN"]),
            Ok(("x".into(), check(Wait::Secret("GITHUB_TOKEN".into()))))
        );
        assert_eq!(
            w(&["--on-login", "Gh"]),
            Ok(("waits".into(), check(Wait::Login("gh".into()))))
        );
        assert!(w(&["x", "--on-secret", "github_token"]).is_err());
        assert!(w(&["x", "--on-secret", "MY", "TOKEN"]).is_err());
        assert!(w(&["x", "--on-login", "gitlab"]).is_err());
    }

    #[test]
    fn you_takes_its_words_up_to_the_next_flag() {
        assert_eq!(
            you_flag(&words(&[
                "why",
                "--you",
                "Say go",
                "{or} drop",
                "--on",
                "B"
            ])),
            Ok((
                Some("Say go (or) drop".into()),
                words(&["why", "--on", "B"])
            ))
        );
        assert_eq!(you_flag(&words(&["why"])), Ok((None, words(&["why"]))));
        assert!(you_flag(&words(&["why", "--you"])).is_err());
    }

    #[test]
    fn a_quest_takes_its_notes_after_the_flag() {
        assert_eq!(
            title_and_notes(&words(&[
                "Fix the",
                "login",
                "--notes",
                "Only after\nexpiry"
            ])),
            Ok(("Fix the login".into(), "Only after\nexpiry".into(), None))
        );
        assert_eq!(
            title_and_notes(&words(&["Fix", "the login"])),
            Ok(("Fix the login".into(), String::new(), None))
        );
        assert_eq!(
            title_and_notes(&words(&["--notes", "why"])),
            Ok((String::new(), "why".into(), None))
        );
    }

    #[test]
    fn each_after_flag_becomes_an_after_line_under_the_notes() {
        assert_eq!(
            title_and_notes(&words(&[
                "Wire it", "--after", "Build", "it", "--notes", "Why.", "--after", "Test it"
            ])),
            Ok((
                "Wire it".into(),
                "Why.\nAfter: Build it\nAfter: Test it".into(),
                None
            ))
        );
        assert_eq!(
            title_and_notes(&words(&["Wire it", "--after", "Build"])),
            Ok(("Wire it".into(), "After: Build".into(), None))
        );
        assert!(title_and_notes(&words(&["Wire it", "--after"])).is_err());
    }

    #[test]
    fn below_names_the_quest_it_goes_under() {
        assert_eq!(
            title_and_notes(&words(&[
                "Half", "--below", "Big", "one", "--after", "Big one"
            ])),
            Ok((
                "Half".into(),
                "After: Big one".into(),
                Some("Big one".into())
            ))
        );
        assert!(title_and_notes(&words(&["Half", "--below"])).is_err());
    }

    #[test]
    fn blocked_with_quest_hands_that_quest_on() {
        assert_eq!(
            quest_flag(&words(&["Which", "card?", "--quest", "Pay", "for it"])),
            Ok((Some("Pay for it".into()), words(&["Which", "card?"])))
        );
        assert_eq!(
            quest_flag(&words(&["needs", "--on", "B"])),
            Ok((None, words(&["needs", "--on", "B"])))
        );
        assert!(quest_flag(&words(&["x", "--quest"])).is_err());
        assert!(quest_flag(&words(&["x", "--quest", "A", "--on", "B"])).is_err());
    }

    #[test]
    fn move_takes_a_quest_then_where_it_goes() {
        assert_eq!(
            title_and_place(&words(&["Ship", "it", "--below", "Build", "it"])),
            Ok(("Ship it".into(), "Build it".into(), false))
        );
        assert_eq!(
            title_and_place(&words(&["Ship it", "--above", "Build it"])),
            Ok(("Ship it".into(), "Build it".into(), true))
        );
        assert!(title_and_place(&words(&["Ship it", "Build it"])).is_err());
        assert!(title_and_place(&words(&["--below", "Build it"])).is_err());
        assert!(title_and_place(&words(&["Ship it", "--below"])).is_err());
        assert!(title_and_place(&words(&["Ship", "--below", "A", "--above", "B"])).is_err());
    }

    #[test]
    fn note_and_tell_take_a_quest_then_the_words() {
        assert_eq!(
            title_and_text(&words(&["Serve the API", "Use", "port 4100."]), "tell"),
            Ok(("Serve the API".into(), "Use port 4100.".into()))
        );
        assert!(title_and_text(&words(&["Serve the API"]), "tell").is_err());
        assert!(title_and_text(&words(&["Serve", " "]), "note").is_err());
        assert!(title_and_text(&[], "note").is_err());
        assert_eq!(
            title_and_text(&words(&["Serve", "No", "tests."]), "fix"),
            Ok(("Serve".into(), "No tests.".into()))
        );
    }
}
