//! `horadric cloud`: quests and schedules sent to Claude's cloud, where
//! they run whatever state this machine is in.
//!
//! Every command that asks the cloud costs a whole model turn, since a
//! headless `claude` carries the call. So each one says what it cost, and
//! `look`, which asks only git, is the one to run often.

use std::path::{Path, PathBuf};

use horadric_core::cloud::{self, Sent, Spec, Trigger, When};
use horadric_core::tasks::{self, Mark, Task};
use horadric_hooks::cloud::{self as helper, Cli, Failed, Reply};
use horadric_hooks::listener::TasksChanged;
use horadric_hooks::{tasks as file, TASKS_ENV};
use horadric_pty::headless;

const USAGE: &str = "\
usage: horadric cloud list              The cloud triggers Horadric made, with the next
                                        run and the last
             [--all]                   or every trigger of the account
       horadric cloud send \"title\"      Send that open quest to the cloud now. Its work
                                        comes back as a branch, claude/<title>
             [--env <id>]              in that cloud environment
       horadric cloud look              Look on GitHub for the branches of the quests
                                        that are out, and fetch those that came
       horadric cloud runs \"title\"      The cloud runs of that quest
             [--log]                   with the log of the newest
       horadric cloud stop \"title\"      Stop that quest's trigger from firing
       horadric cloud arm <stone>       Make a stone with \"every\" a cloud schedule
       horadric cloud disarm <stone>    Stop that schedule
       horadric cloud run <stone>       Run that schedule now
       horadric cloud probe             Send a run that changes nothing, to see that
                                        the cloud reaches this repository
       horadric quest add \"title\" --cloud
                                        Add a quest marked to run in the cloud
       Every command but look asks the cloud through a headless claude, which costs
       a model turn. --raw prints what it answered.";

/// What every trigger of Horadric's is named by, so the human can tell
/// them apart in the web list, the one place they can be deleted.
const NAME: &str = "horadric: ";

/// How far ahead a quest sent now is set to fire: the cloud refuses a
/// time that has passed by the time the call arrives.
const AHEAD: u64 = 120;

/// What the probe asks of the cloud: nothing that leaves a trace.
const PROBE: &str = "Reply with the single word ok. Do not change, create, commit or push any \
                     files. Open no pull request.";

pub fn run(args: &[String]) -> Result<(), String> {
    let (raw, args) = switch(args, "--raw");
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let ask = Ask::new(raw);
    let args = &args[..];
    match args.first().map(String::as_str) {
        Some("list") => {
            let (all, rest) = switch(&args[1..], "--all");
            no_more(&rest)?;
            list(&ask?, &place(&cwd), all)
        }
        Some("send") => {
            let (env, rest) = value(&args[1..], "--env")?;
            send(&ask?, &log_of(&cwd)?, &title(&rest, "send")?, env)
        }
        Some("look") => {
            no_more(&args[1..])?;
            look(&log_of(&cwd)?)
        }
        Some("runs") => {
            let (log, rest) = switch(&args[1..], "--log");
            runs(&ask?, &place(&cwd), &title(&rest, "runs")?, log)
        }
        Some("stop") => stop(&ask?, &place(&cwd), &title(&args[1..], "stop")?),
        Some("probe") => {
            let (env, rest) = value(&args[1..], "--env")?;
            no_more(&rest)?;
            probe(&ask?, &place(&cwd), env)
        }
        Some("arm") => arm(&place(&cwd), &title(&args[1..], "arm")?),
        Some("disarm") => disarm(&place(&cwd), &title(&args[1..], "disarm")?),
        Some("run") => run_now(&place(&cwd), &title(&args[1..], "run")?),
        _ => Err(USAGE.into()),
    }
}

/// The installed Claude Code, and whether its answers are printed whole.
struct Ask {
    exe: PathBuf,
    raw: bool,
}

impl Ask {
    fn new(raw: bool) -> Result<Ask, String> {
        let exe = headless::claude_exe().ok_or("Claude Code is not installed")?;
        Ok(Ask { exe, raw })
    }

    fn cli(&self) -> Cli<'_> {
        Cli {
            exe: &self.exe,
            unset: headless::ENV_REMOVE,
        }
    }

    /// What a call gave, after saying what it cost whether it worked or
    /// not: on the error stream, so a list stays a list.
    fn told<T>(&self, what: &str, answer: Result<(T, Reply), Failed>) -> Result<T, String> {
        let (reply, result) = match answer {
            Ok((value, reply)) => (Some(reply), Ok(value)),
            Err(failed) => (failed.reply, Err(failed.why)),
        };
        if let Some(reply) = reply {
            if self.raw {
                println!("{}", reply.stream.trim_end());
            }
            eprintln!("({what}: {:.0} s, {} tokens)", reply.secs, reply.tokens);
        }
        result
    }
}

/// A flag with no value taken out of the words.
fn switch(args: &[String], flag: &str) -> (bool, Vec<String>) {
    let rest: Vec<String> = args.iter().filter(|a| *a != flag).cloned().collect();
    (rest.len() != args.len(), rest)
}

/// A flag and the word after it taken out of the words.
fn value(args: &[String], flag: &str) -> Result<(Option<String>, Vec<String>), String> {
    let Some(at) = args.iter().position(|a| a == flag) else {
        return Ok((None, args.to_vec()));
    };
    let Some(v) = args.get(at + 1).filter(|v| !v.starts_with("--")) else {
        return Err(format!("{flag} needs a value"));
    };
    let mut rest = args[..at].to_vec();
    rest.extend_from_slice(&args[at + 2..]);
    Ok((Some(v.clone()), rest))
}

fn no_more(args: &[String]) -> Result<(), String> {
    match args.first() {
        Some(word) => Err(format!("unknown word `{word}`\n{USAGE}")),
        None => Ok(()),
    }
}

/// The title a command names, on one line.
fn title(args: &[String], verb: &str) -> Result<String, String> {
    if let Some(flag) = args.iter().find(|a| a.starts_with("--")) {
        return Err(format!("unknown flag `{flag}`\n{USAGE}"));
    }
    let title = tasks::one_line(&args.join(" "));
    if title.is_empty() {
        return Err(format!("say which: horadric cloud {verb} \"title\""));
    }
    Ok(title)
}

/// The project whose quest log a command works on: the main working tree
/// for a session in a worktree of its own, else the log above here.
fn log_above(cwd: &Path) -> Option<PathBuf> {
    std::env::var_os(TASKS_ENV)
        .filter(|s| !s.is_empty())
        .and_then(|main| file::find_list(Path::new(&main)))
        .or_else(|| file::find_list(cwd))
}

fn log_of(cwd: &Path) -> Result<PathBuf, String> {
    log_above(cwd).ok_or_else(|| "no quest log (.horadric/quests.md) above here".to_string())
}

/// Where a command that needs no quest log runs: the project when there
/// is one, else here.
fn place(cwd: &Path) -> PathBuf {
    log_above(cwd).unwrap_or_else(|| cwd.to_path_buf())
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn tell_app(project: &Path) {
    crate::task::post_app(&TasksChanged {
        dir: project.to_string_lossy().into_owned(),
        by: crate::task::session(),
        ..TasksChanged::default()
    });
}

/// The quest a command names: by its title as written, else in any case
/// when only one reads so.
fn quest<'a>(log: &'a [Task], title: &str) -> Option<&'a Task> {
    log.iter().find(|t| t.title == title).or_else(|| {
        let mut alike = log.iter().filter(|t| t.title.eq_ignore_ascii_case(title));
        alike.next().filter(|_| alike.next().is_none())
    })
}

fn at(time: Option<u64>) -> String {
    time.map_or_else(|| "never".to_string(), tasks::utc)
}

fn show(t: &Trigger) {
    let state = match (&t.ended, t.enabled) {
        (Some(why), _) => format!("ended ({why})"),
        (None, true) => "on".to_string(),
        (None, false) => "off".to_string(),
    };
    let when = match &t.when {
        Some(When::Cron(line)) => format!("cron {line} UTC"),
        Some(When::Once(_)) => "once".to_string(),
        None => "no clock".to_string(),
    };
    // A trigger that ended still carries a next run, which never comes.
    let next = match t.ended.is_none() && t.enabled {
        true => at(t.next_run),
        false => "none".to_string(),
    };
    println!("{}", t.name);
    println!(
        "  {}  {state}  {when}  next {next}  last {}",
        t.id,
        at(t.last_fired)
    );
}

fn list(ask: &Ask, project: &Path, all: bool) -> Result<(), String> {
    let triggers = ask.told("list", helper::list(ask.cli(), project))?;
    let shown: Vec<&Trigger> = triggers
        .iter()
        .filter(|t| all || t.name.starts_with(NAME))
        .collect();
    for t in &shown {
        show(t);
    }
    if shown.is_empty() {
        match triggers.len() {
            0 => println!("No cloud triggers."),
            n => println!("No cloud triggers of Horadric's. {n} others: horadric cloud list --all"),
        }
    }
    Ok(())
}

/// The environment a new trigger runs in: the one named, else one learnt
/// from the account's triggers, which costs a list.
fn environment(
    ask: &Ask,
    project: &Path,
    named: Option<String>,
    repo: &str,
) -> Result<String, String> {
    if let Some(named) = named {
        return Ok(named);
    }
    let triggers = ask.told(
        "list, for the environment",
        helper::list(ask.cli(), project),
    )?;
    helper::environment(&triggers, repo).ok_or_else(|| {
        "No cloud environment is known: the account has no cloud task to learn one from. \
         Make one at https://claude.ai/code/routines, or name it with --env <id>."
            .to_string()
    })
}

fn send(ask: &Ask, project: &Path, title: &str, env: Option<String>) -> Result<(), String> {
    let log = tasks::parse(&file::read(project));
    let task = quest(&log, title).ok_or_else(|| format!("no quest \"{title}\" in the log"))?;
    if task.mark != Mark::Open {
        return Err(format!(
            "\"{}\" is not open, and only an open quest is sent",
            task.title
        ));
    }
    let facts = helper::facts(Some(&ask.exe), project);
    cloud::ready(&facts).map_err(|why| why.why())?;
    let repo = facts.repo.unwrap_or_default();
    let branch = cloud::branch(&task.title);
    if cloud::claimed(&log).contains(&branch) {
        return Err(format!(
            "Another quest's work already comes back on {branch}. Give this one a title \
             that shortens to other words."
        ));
    }
    // A branch that is there already would read as this quest's work.
    let known = Sent {
        id: String::new(),
        at: 0,
        branch: branch.clone(),
    };
    if cloud::landed(&known, &helper::heads(project)?) {
        return Err(format!(
            "{branch} is on GitHub already. Delete it there, or give the quest another title."
        ));
    }
    let now = unix_now();
    let spec = Spec {
        name: format!("{NAME}{}", task.title),
        when: When::Once(now + AHEAD),
        prompt: cloud::prompt(task, &branch),
        environment: environment(ask, project, env, &repo)?,
        repo,
        model: helper::model(task.model()).to_string(),
    };
    let trigger = ask.told("create", helper::create(ask.cli(), project, &spec))?;
    let sent = Sent {
        id: trigger.id.clone(),
        at: now,
        branch: branch.clone(),
    };
    let title = task.title.clone();
    let mut written = false;
    let wrote = file::update(project, |text| {
        // The log may have moved while the cloud was asked.
        let line = tasks::parse(text)
            .into_iter()
            .find(|t| t.title == title && t.mark == Mark::Open)?
            .line;
        let new = cloud::send_line(text, line, &title, &sent)?;
        written = true;
        Some(new)
    });
    if !matches!(wrote, Ok(true)) || !written {
        return Err(format!(
            "The cloud took the quest as {}, but the log could not be marked: the quest is \
             no longer open there. Stop it with: horadric cloud stop {}",
            trigger.id, trigger.id
        ));
    }
    tell_app(project);
    println!("Sent \"{title}\" to the cloud as {}.", trigger.id);
    println!("It fires at {} and answers on {branch}.", tasks::utc(now + AHEAD));
    println!("{}", cloud::link(&trigger.id));
    Ok(())
}

fn look(project: &Path) -> Result<(), String> {
    let log = tasks::parse(&file::read(project));
    let out: Vec<(&Task, Sent)> = log
        .iter()
        .filter_map(|t| Some((t, cloud::sent_of(t)?)))
        .collect();
    let heads = helper::heads(project)?;
    let now = unix_now();
    let mut changed = false;
    for (task, sent) in &out {
        if !cloud::landed(sent, &heads) {
            let hours = now.saturating_sub(sent.at) / 3600;
            let quiet = match now.saturating_sub(sent.at) > cloud::QUIET {
                true => format!(", {hours} hours now: horadric cloud runs \"{}\"", task.title),
                false => String::new(),
            };
            println!("Out: \"{}\" has no {} yet{quiet}", task.title, sent.branch);
            continue;
        }
        helper::fetch(project, &sent.branch)?;
        let mut marked = false;
        let wrote = file::update(project, |text| {
            let line = tasks::parse(text)
                .into_iter()
                .find(|t| t.title == task.title && cloud::sent_of(t).as_ref() == Some(sent))?
                .line;
            let new = cloud::landed_line(text, line, &task.title, Mark::Review)?;
            marked = true;
            Some(new)
        });
        wrote.map_err(|e| format!("{}: {e}", file::file(project).display()))?;
        match marked {
            true => println!(
                "Came back: \"{}\" on origin/{}, now waiting for review",
                task.title, sent.branch
            ),
            false => println!(
                "Came back: \"{}\" on origin/{}, but the log changed and was left as it is",
                task.title, sent.branch
            ),
        }
        changed |= marked;
    }
    for branch in cloud::news(&cloud::claimed(&log), &heads) {
        println!("No quest's: {branch}");
    }
    if out.is_empty() {
        println!("No quest is out in the cloud.");
    }
    if changed {
        tell_app(project);
    }
    Ok(())
}

/// The trigger a command means: an id as it is, else the one the quest's
/// log line keeps, else the newest of that name in the cloud, which costs
/// a list.
fn trigger_of(ask: &Ask, project: &Path, named: &str) -> Result<String, String> {
    if named.starts_with("trig_") {
        return Ok(named.to_string());
    }
    let log = tasks::parse(&file::read(project));
    let kept = quest(&log, named).and_then(|t| {
        // A quest that came back keeps its note, and its runs can still
        // be asked for.
        t.notes.iter().rev().find_map(|n| {
            let id = n.strip_prefix(cloud::NOTE)?.split_whitespace().next()?;
            id.starts_with("trig_").then(|| id.to_string())
        })
    });
    if let Some(id) = kept {
        return Ok(id);
    }
    let triggers = ask.told("list, for the trigger", helper::list(ask.cli(), project))?;
    let name = format!("{NAME}{named}");
    triggers
        .into_iter()
        .find(|t| t.name.eq_ignore_ascii_case(&name))
        .map(|t| t.id)
        .ok_or_else(|| format!("no trigger named \"{name}\" in the cloud"))
}

fn runs(ask: &Ask, project: &Path, named: &str, log: bool) -> Result<(), String> {
    let id = trigger_of(ask, project, named)?;
    let (found, _) = ask.told("list_runs", helper::runs(ask.cli(), project, &id))?;
    if found.is_empty() {
        println!("{id} has not run yet.");
        return Ok(());
    }
    for r in &found {
        println!(
            "{}  {}  {}  {}",
            r.id,
            r.worker.as_deref().or(r.status.as_deref()).unwrap_or("?"),
            at(r.at),
            r.url.as_deref().unwrap_or("")
        );
    }
    if log {
        let said = ask.told(
            "get_run_log",
            helper::run_log(ask.cli(), project, &found[0].id),
        )?;
        println!("{said}");
    }
    Ok(())
}

fn stop(ask: &Ask, project: &Path, named: &str) -> Result<(), String> {
    let id = trigger_of(ask, project, named)?;
    ask.told("update", helper::disable(ask.cli(), project, &id))?;
    println!("{id} is off. It can be deleted at {}", cloud::link(&id));
    Ok(())
}

/// Sends a run that is told to change nothing, with no quest behind it
/// and no line in the log: what shows whether the cloud takes a trigger
/// for this repository at all.
fn probe(ask: &Ask, project: &Path, env: Option<String>) -> Result<(), String> {
    let facts = helper::facts(Some(&ask.exe), project);
    let repo = facts
        .repo
        .ok_or_else(|| cloud::Unready::NoGitHub.why())?;
    let at = unix_now() + AHEAD;
    let spec = Spec {
        name: format!("{NAME}probe"),
        when: When::Once(at),
        prompt: PROBE.to_string(),
        environment: environment(ask, project, env, &repo)?,
        repo,
        model: helper::model(None).to_string(),
    };
    let trigger = ask.told("create", helper::create(ask.cli(), project, &spec))?;
    println!("The probe is {} and fires at {}.", trigger.id, tasks::utc(at));
    println!("Then: horadric cloud runs {} --log", trigger.id);
    println!("{}", cloud::link(&trigger.id));
    Ok(())
}

// The schedule side waits on stones that can say `"cloud": true`. Each of
// these will read the stone, ask `cloud::schedulable` and call the helper
// (`create` with a cron line, `disable`, `run`), keeping the trigger's id
// with the stone.

const NOT_BUILT: &str = "not built yet: cloud schedules wait on stones that can be marked for \
                         the cloud";

fn arm(_project: &Path, _stone: &str) -> Result<(), String> {
    Err(NOT_BUILT.into())
}

fn disarm(_project: &Path, _stone: &str) -> Result<(), String> {
    Err(NOT_BUILT.into())
}

fn run_now(_project: &Path, _stone: &str) -> Result<(), String> {
    Err(NOT_BUILT.into())
}
