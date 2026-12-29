//! `horadric cloud`: quests and schedules sent to Claude's cloud, where
//! they run whatever state this machine is in.
//!
//! Every command that asks the cloud costs a whole model turn, since a
//! headless `claude` carries the call. So each one says what it cost, and
//! `look`, which asks only git, is the one to run often.
//!
//! A send writes the quest down as being sent before it asks the cloud,
//! so a quest whose answer was lost is never sent a second time. Such a
//! quest waits for `adopt` or `unsend`, which only a person can choose
//! between. `adopt` takes only a trigger that is this project's own one
//! off from when the quest was sent, and `stop` only the trigger this
//! project's own log names: every project of the account names its
//! triggers alike, and a match by name could turn off another's.

use std::path::{Path, PathBuf};

use horadric_core::cloud::{self, Listed, Sent, Spec, Trigger, Unadopted, When};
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
       horadric cloud stop \"title\"      Stop the trigger this project's log keeps for
                                        that quest from firing
       horadric cloud stop <trig id>    or that trigger, whatever it is
       horadric cloud adopt \"title\" <trig id>
                                        A quest left as sending did reach the cloud:
                                        that trigger is its own. Checked against the
                                        cloud's list
             [--force]                 or taken on your word, unchecked
       horadric cloud unsend \"title\"    It did not: open the quest again
             [--force]                 even while its send may still be at work
       horadric cloud probe             Send a run that changes nothing, to see that
                                        the cloud reaches this repository
       horadric quest add \"title\" --cloud
                                        Add a quest marked to run in the cloud
       Every command but look, unsend and adopt --force asks the cloud through a
       headless claude, which costs a model turn. --raw prints what it answered.";

const NAME: &str = cloud::PREFIX;

/// Where the human sees every cloud task of the account, the ones a list
/// that is not whole left out among them.
const ROUTINES: &str = "https://claude.ai/code/routines";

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
        Some("adopt") => {
            let (force, rest) = switch(&args[1..], "--force");
            let (id, words) = match rest.split_last() {
                Some((id, words)) if id.starts_with("trig_") => (id, words),
                _ => return Err("say which: horadric cloud adopt \"title\" <trig id>".into()),
            };
            // On the human's word alone the cloud is not asked, so it
            // works with no Claude Code to ask through.
            let ask = match force {
                true => None,
                false => Some(ask?),
            };
            adopt(ask.as_ref(), &log_of(&cwd)?, &title(words, "adopt")?, id)
        }
        Some("unsend") => {
            let (force, rest) = switch(&args[1..], "--force");
            unsend(&log_of(&cwd)?, &title(&rest, "unsend")?, force)
        }
        Some("probe") => {
            let (env, rest) = value(&args[1..], "--env")?;
            no_more(&rest)?;
            probe(&ask?, &place(&cwd), env)
        }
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

/// What a person does about a quest left as being sent: nothing here can
/// tell whether the cloud has it, and a guess either way costs a second
/// run or a lost one.
fn by_hand(title: &str) -> String {
    format!(
        "  Look for a trigger named \"{NAME}{title}\": horadric cloud list, or {ROUTINES}\n  \
         It is there:  horadric cloud adopt \"{title}\" <trig id>\n  \
         It is not:    horadric cloud unsend \"{title}\""
    )
}

/// The quest a send names. Of several with that title the one marked for
/// the cloud, since the title alone once picked the wrong one.
fn to_send<'a>(log: &'a [Task], title: &str) -> Result<&'a Task, String> {
    let mut named: Vec<&Task> = log.iter().filter(|t| t.title == title).collect();
    if named.is_empty() {
        named = log
            .iter()
            .filter(|t| t.title.eq_ignore_ascii_case(title))
            .collect();
        if named.len() > 1 {
            named.clear();
        }
    }
    if named.is_empty() {
        return Err(format!("no quest \"{title}\" in the log"));
    }
    if let Some(wanted) = named.iter().find(|t| cloud::wanted(t)) {
        return Ok(wanted);
    }
    let open: Vec<&Task> = named
        .iter()
        .copied()
        .filter(|t| t.mark == Mark::Open)
        .collect();
    let title = &named[0].title;
    match open.as_slice() {
        [one] => Ok(one),
        [] if named.iter().any(|t| cloud::sending(t)) => Err(format!(
            "\"{title}\" is being sent already, or was and no answer came.\n{}",
            by_hand(title)
        )),
        [] => Err(format!(
            "\"{title}\" is not open, and only an open quest is sent"
        )),
        many => Err(format!(
            "{} open quests are titled \"{title}\" and none has the line `{}`. Give one \
             the line, or another title.",
            many.len(),
            cloud::MARK
        )),
    }
}

/// The quest left as being sent that a command names.
fn left_sending(project: &Path, title: &str) -> Result<Task, String> {
    let log = tasks::parse(&file::read(project));
    let sending: Vec<&Task> = log.iter().filter(|t| cloud::sending(t)).collect();
    let found = sending.iter().find(|t| t.title == title).or_else(|| {
        let mut alike = sending
            .iter()
            .filter(|t| t.title.eq_ignore_ascii_case(title));
        alike.next().filter(|_| alike.next().is_none())
    });
    found
        .map(|t| (*t).clone())
        .ok_or_else(|| format!("no quest \"{title}\" is left as being sent"))
}

/// What `list` says under a stuck quest, from what the cloud's list
/// holds for it. That it was not made, and may be opened again, is said
/// only of a list that is whole: a trigger on a page that was not read is
/// there all the same, and opening its quest would send it twice.
fn stuck_advice(found: Result<&Trigger, Unadopted>, title: &str) -> Vec<String> {
    let none = match found {
        Ok(t) => {
            return vec![format!(
                "{} is its trigger: horadric cloud adopt \"{title}\" {}",
                t.id, t.id
            )]
        }
        Err(none) => none,
    };
    let mut out: Vec<String> = none
        .near
        .iter()
        .map(|(id, why)| format!("{id} has its name, but {why}."))
        .collect();
    if !none.several.is_empty() {
        out.push(format!(
            "{} triggers of this project fit it: {}. Pick one: horadric cloud adopt \"{title}\" \
             <trig id>",
            none.several.len(),
            none.several.join(", ")
        ));
    } else if none.whole {
        out.push(format!(
            "No trigger of this project was made for it: horadric cloud unsend \"{title}\""
        ));
    } else {
        out.push(format!(
            "The cloud has more triggers than it listed, and none of those listed is its own. \
             The list is too long to be sure whether it was sent: look at {ROUTINES}"
        ));
    }
    out
}

/// Why a trigger is not adopted for a quest without `--force`, from what
/// the cloud's list says of it. None when it is the quest's own.
fn adopt_refusal(
    listed: &Listed,
    id: &str,
    title: &str,
    repo: &str,
    sending: u64,
) -> Option<String> {
    let force = format!("To adopt it all the same: horadric cloud adopt \"{title}\" {id} --force");
    let Some(t) = listed.triggers.iter().find(|t| t.id == id) else {
        return Some(match listed.whole {
            true => format!("The cloud lists no trigger {id}.\n{force}"),
            false => format!(
                "{id} is not among the triggers the cloud listed, and it has more than it \
                 listed, so the list is too long to be sure. Look at {}\n{force}",
                cloud::link(id)
            ),
        });
    };
    let wrong = cloud::misfits(t, title, repo, sending);
    if wrong.is_empty() {
        return None;
    }
    Some(format!(
        "{id} is not this quest's trigger: {}.\n{force}",
        wrong.join(", ")
    ))
}

/// Why a quest left as being sent is not opened again without `--force`:
/// its send may still be at work, here or in the app, and its create may
/// yet land. Opened now, the next send would make a second run.
fn unsend_refusal(task: &Task, now: u64) -> Option<String> {
    if cloud::stuck(task, now) {
        return None;
    }
    Some(format!(
        "\"{}\" was written down as being sent less than {} minutes ago, and its send may \
         still be at work. Wait, or open it all the same: horadric cloud unsend \"{}\" --force",
        task.title,
        cloud::STUCK / 60,
        task.title
    ))
}

/// The trigger this project's own log keeps for the quest a command
/// names. A quest that came back keeps its note, so its runs can still be
/// asked for.
fn kept_trigger(log: &[Task], named: &str) -> Option<String> {
    quest(log, named)?.notes.iter().rev().find_map(|n| {
        let id = n.strip_prefix(cloud::NOTE)?.split_whitespace().next()?;
        id.starts_with("trig_").then(|| id.to_string())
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
    let listed = ask.told("list", helper::list_all(ask.cli(), project))?;
    let triggers = &listed.triggers;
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
    if !listed.whole {
        println!();
        println!("The cloud has more triggers than it listed here. All of them: {ROUTINES}");
    }
    // The list is what settles a quest left as being sent, so it says so.
    let now = unix_now();
    let log = tasks::parse(&file::read(project));
    let repo = helper::repo(project);
    for task in log.iter().filter(|t| cloud::stuck(t, now)) {
        let Some(sent) = cloud::sent_of(task) else {
            continue;
        };
        println!();
        println!(
            "Stuck: \"{}\" was being sent and no answer was written down.",
            task.title
        );
        let Some(repo) = &repo else {
            println!("  {}", cloud::Unready::NoGitHub.why());
            continue;
        };
        let found = cloud::adoptable(&listed, &task.title, repo, sent.at);
        for line in stuck_advice(found, &task.title) {
            println!("  {line}");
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

/// Writes the quest down as being sent, before the cloud is asked. Under
/// the log's lock, so of two senders one finds the quest taken, and the
/// count of those out and the branches held are read there too. An error
/// says nothing was sent.
fn claim(project: &Path, title: &str, branch: &str, unmarked: bool) -> Result<(), String> {
    let now = unix_now();
    let mut refused = None;
    let wrote = file::update(project, |text| {
        let log = tasks::parse(text);
        if cloud::out(&log) >= cloud::MOST {
            refused = Some(cloud::Unready::Full.why());
            return None;
        }
        if cloud::claimed(&log).iter().any(|b| b == branch) {
            refused = Some(format!(
                "Another quest's work already comes back on {branch}. Give this one a title \
                 that shortens to other words."
            ));
            return None;
        }
        if !unmarked {
            let line = cloud::line_of(text, title, cloud::wanted)?;
            return cloud::sending_line(text, line, title, branch, now);
        }
        // Sent by name without the mark: the command is the human's word
        // that it is for the cloud, and the mark is taken off again if
        // nothing comes of it.
        let line = log
            .iter()
            .find(|t| t.title == title && t.mark == Mark::Open && !cloud::marked(t))?
            .line;
        let marked = tasks::insert_note(text, line + 1, cloud::MARK);
        cloud::sending_line(&marked, line, title, branch, now)
    });
    if let Some(why) = refused {
        return Err(why);
    }
    // Believed only when the file itself says so: no create is made for
    // a quest that is not written down as being sent.
    let there = cloud::line_of(&file::read(project), title, cloud::sending).is_some();
    match wrote {
        Ok(true) if there => Ok(()),
        Ok(_) => Err(format!(
            "\"{title}\" could not be written down as being sent: the log changed. Nothing \
             was sent."
        )),
        Err(e) => Err(format!(
            "{}: {e}. Nothing was sent.",
            file::file(project).display()
        )),
    }
}

/// Opens a quest again whose create certainly did not happen. False when
/// the log could not be put back.
fn release(project: &Path, title: &str, unmarked: bool) -> bool {
    let wrote = file::update(project, |text| {
        let line = cloud::line_of(text, title, cloud::sending)?;
        let open = cloud::unsent(text, line, title)?;
        match unmarked {
            true => cloud::take_back(&open, line, title),
            false => Some(open),
        }
    });
    matches!(wrote, Ok(true))
}

/// Asks the cloud for the trigger of a quest that is written down as
/// being sent. The error says why not, and whether it is certain that
/// nothing was made.
fn create_for(
    ask: &Ask,
    project: &Path,
    task: &Task,
    branch: &str,
    env: Option<String>,
) -> Result<(Trigger, u64), (String, bool)> {
    let unmade = |why: String| (why, true);
    let mut facts = helper::facts(Some(&ask.exe), project);
    // This quest is among those out since it was written down.
    facts.out = facts.out.saturating_sub(1);
    cloud::ready(&facts).map_err(|why| unmade(why.why()))?;
    let repo = facts.repo.unwrap_or_default();
    // A branch that is there already would read as this quest's work.
    let known = Sent {
        id: String::new(),
        at: 0,
        branch: branch.to_string(),
    };
    if cloud::landed(&known, &helper::heads(project).map_err(unmade)?) {
        return Err(unmade(format!(
            "{branch} is on GitHub already. Delete it there, or give the quest another title."
        )));
    }
    let spec = Spec {
        name: format!("{NAME}{}", task.title),
        // The helper sets the time itself, right before it asks.
        when: When::Once(unix_now() + helper::AHEAD),
        prompt: cloud::prompt(task, branch),
        environment: environment(ask, project, env, &repo).map_err(unmade)?,
        repo,
        // The local rung names no model of Claude's, and the cloud has
        // no model server: such a quest runs there on the default.
        model: helper::model(task.claude_model()).to_string(),
    };
    let answer = helper::create_soon(ask.cli(), project, &spec);
    let sure = answer.as_ref().err().is_some_and(|f| f.unmade);
    ask.told("create", answer).map_err(|why| (why, sure))
}

fn send(ask: &Ask, project: &Path, title: &str, env: Option<String>) -> Result<(), String> {
    let log = tasks::parse(&file::read(project));
    let task = to_send(&log, title)?;
    let title = task.title.clone();
    let branch = cloud::branch(&title);
    let unmarked = !cloud::marked(task);
    claim(project, &title, &branch, unmarked)?;
    let (trigger, fires) = match create_for(ask, project, task, &branch, env) {
        Ok(made) => made,
        Err((why, true)) => {
            let back = release(project, &title, unmarked);
            tell_app(project);
            return Err(match back {
                true => why,
                false => format!(
                    "{why}\nNothing was sent, but the log could not be put back. Do it with: \
                     horadric cloud unsend \"{title}\""
                ),
            });
        }
        Err((why, false)) => {
            tell_app(project);
            return Err(format!(
                "{why}\nThe cloud may have taken \"{title}\" all the same, so it is left as \
                 being sent and is not sent again.\n{}",
                by_hand(&title)
            ));
        }
    };
    let sent = Sent {
        id: trigger.id.clone(),
        at: unix_now(),
        branch: branch.clone(),
    };
    // On the quest being sent, or on the open one where it was opened
    // again meanwhile: left open, it would be sent a second time.
    let wrote = file::update(project, |text| cloud::made_line(text, &title, &sent));
    tell_app(project);
    match wrote {
        Ok(true) => {}
        // The log holds the quest neither as being sent nor open, so
        // nothing would ever look for this run's branch. It is stopped:
        // the one trigger this create's own answer named, and no other.
        Ok(false) => {
            let id = &trigger.id;
            let off = ask.told("update", helper::disable(ask.cli(), project, id));
            return Err(match off {
                Ok(()) => format!(
                    "The cloud took the quest as {id}, but \"{title}\" was taken back or \
                     removed meanwhile, so {id} was turned off and fires no more."
                ),
                Err(why) => format!(
                    "The cloud took the quest as {id}, but \"{title}\" was taken back or \
                     removed meanwhile, and {id} could not be turned off: {why}\nStop it \
                     with: horadric cloud stop {id}, or at {}",
                    cloud::link(id)
                ),
            });
        }
        Err(e) => {
            return Err(format!(
                "The cloud took the quest as {}, but the log could not be written: {e}. The \
                 quest stays as being sent. Mark it with: horadric cloud adopt \"{title}\" {} \
                 --force, or stop the trigger with: horadric cloud stop {}",
                trigger.id, trigger.id, trigger.id
            ))
        }
    }
    println!("Sent \"{title}\" to the cloud as {}.", trigger.id);
    println!("It fires at {} and answers on {branch}.", tasks::utc(fires));
    println!("{}", cloud::link(&trigger.id));
    Ok(())
}

/// Writes down that a quest left as being sent is the trigger `id`, which
/// a person found in the cloud's list. With `ask`, the cloud's list must
/// say the same: that the trigger is this project's own one off, of the
/// quest's name, from when the quest was sent. An id mistyped or copied
/// from another project would else be written down here, and taking the
/// quest back would turn that trigger off. Without `ask` it is taken on
/// the human's word.
fn adopt(ask: Option<&Ask>, project: &Path, title: &str, id: &str) -> Result<(), String> {
    let plain = id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !plain {
        return Err(format!("`{id}` is no trigger id"));
    }
    let task = left_sending(project, title)?;
    let title = task.title.clone();
    if let Some(ask) = ask {
        let repo = helper::repo(project).ok_or_else(|| cloud::Unready::NoGitHub.why())?;
        let sending = cloud::sent_of(&task).map_or(0, |s| s.at);
        let listed = ask.told(
            "list, to check the trigger",
            helper::list_all(ask.cli(), project),
        )?;
        if let Some(why) = adopt_refusal(&listed, id, &title, &repo, sending) {
            return Err(why);
        }
    }
    let wrote = file::update(project, |text| {
        let line = cloud::line_of(text, &title, cloud::sending)?;
        let task = tasks::parse(text).into_iter().find(|t| t.line == line)?;
        let was = cloud::sent_of(&task)?;
        let sent = Sent {
            id: id.to_string(),
            ..was
        };
        cloud::send_line(text, line, &title, &sent)
    });
    match wrote {
        Ok(true) => {
            tell_app(project);
            println!("\"{title}\" is out in the cloud as {id}.");
            Ok(())
        }
        Ok(false) => Err(format!("\"{title}\" is no longer left as being sent")),
        Err(e) => Err(format!("{}: {e}", file::file(project).display())),
    }
}

/// Opens a quest left as being sent, on a person's word that the cloud
/// has no trigger for it.
fn unsend(project: &Path, title: &str, force: bool) -> Result<(), String> {
    let task = left_sending(project, title)?;
    if let Some(why) = unsend_refusal(&task, unix_now()).filter(|_| !force) {
        return Err(why);
    }
    let title = task.title;
    let wrote = file::update(project, |text| {
        let line = cloud::line_of(text, &title, cloud::sending)?;
        cloud::unsent(text, line, &title)
    });
    match wrote {
        Ok(true) => {
            tell_app(project);
            println!("\"{title}\" is open again, and will be sent when its turn comes.");
            Ok(())
        }
        Ok(false) => Err(format!("\"{title}\" is no longer left as being sent")),
        Err(e) => Err(format!("{}: {e}", file::file(project).display())),
    }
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
            // Being sent, it has no trigger to ask about. Its branch
            // would still say that the cloud took it.
            if cloud::stuck(task, now) {
                println!(
                    "Stuck: \"{}\" was being sent and no answer was written down, so the \
                     cloud may have it or not, and it is not sent again.\n{}",
                    task.title,
                    by_hand(&task.title)
                );
                continue;
            }
            if cloud::sending(task) {
                println!("Being sent: \"{}\"", task.title);
                continue;
            }
            let hours = now.saturating_sub(sent.at) / 3600;
            let quiet = match now.saturating_sub(sent.at) > cloud::QUIET {
                true => format!(
                    ", {hours} hours now: horadric cloud runs \"{}\"",
                    task.title
                ),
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

/// The trigger a command means: an id as it is, else the one this
/// project's own log keeps for the quest. Never one looked up by name in
/// the cloud: the name is the same in every project of the account, and
/// `stop` would turn off another project's trigger of that title.
fn trigger_of(project: &Path, named: &str) -> Result<String, String> {
    if named.starts_with("trig_") {
        return Ok(named.to_string());
    }
    let log = tasks::parse(&file::read(project));
    kept_trigger(&log, named).ok_or_else(|| {
        format!(
            "This project's quest log keeps no trigger for \"{named}\". Find its id with \
             horadric cloud list, or at {ROUTINES}, and name it: trig_..."
        )
    })
}

fn runs(ask: &Ask, project: &Path, named: &str, log: bool) -> Result<(), String> {
    let id = trigger_of(project, named)?;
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
    let id = trigger_of(project, named)?;
    ask.told("update", helper::disable(ask.cli(), project, &id))?;
    println!("{id} is off. It can be deleted at {}", cloud::link(&id));
    Ok(())
}

/// Sends a run that is told to change nothing, with no quest behind it
/// and no line in the log: what shows whether the cloud takes a trigger
/// for this repository at all.
fn probe(ask: &Ask, project: &Path, env: Option<String>) -> Result<(), String> {
    let facts = helper::facts(Some(&ask.exe), project);
    let repo = facts.repo.ok_or_else(|| cloud::Unready::NoGitHub.why())?;
    let spec = Spec {
        name: format!("{NAME}probe"),
        // The helper sets the time itself, right before it asks.
        when: When::Once(unix_now() + helper::AHEAD),
        prompt: PROBE.to_string(),
        environment: environment(ask, project, env, &repo)?,
        repo,
        model: helper::model(None).to_string(),
    };
    let (trigger, at) = ask.told("create", helper::create_soon(ask.cli(), project, &spec))?;
    println!(
        "The probe is {} and fires at {}.",
        trigger.id,
        tasks::utc(at)
    );
    println!("Then: horadric cloud runs {} --log", trigger.id);
    println!("{}", cloud::link(&trigger.id));
    Ok(())
}

// No command arms a cloud stone, disarms it or runs it now. The armed
// errands are the running app's: it holds them in memory and writes its
// state file whole, so one changed from here would be overwritten, and
// nothing the app listens for arms an errand. Arming is also the human's
// yes to an unattended run, which the tome asks for with the steps shown.

#[cfg(test)]
mod tests {
    use super::*;

    const HERE: &str = "https://github.com/acme/widgets";
    const TITLE: &str = "Daily check";
    const AT: u64 = 1_800_000_000;

    /// The log with the quest written down as being sent at [`AT`].
    fn sending_log() -> String {
        let log = format!("- [ ] {TITLE}\n  Runs: cloud\n");
        cloud::sending_line(&log, 0, TITLE, &cloud::branch(TITLE), AT).unwrap()
    }

    /// A one off named for the quest in the repository `repo`, made a
    /// minute after the quest was written down.
    fn trigger(id: &str, repo: &str) -> Trigger {
        Trigger {
            id: id.into(),
            name: format!("{NAME}{TITLE}"),
            when: Some(When::Once(AT + 360)),
            enabled: true,
            ended: None,
            last_fired: None,
            next_run: None,
            created: Some(AT + 60),
            repo: Some(repo.into()),
            model: None,
            prompt: None,
            environment: None,
        }
    }

    fn listed(triggers: Vec<Trigger>, whole: bool) -> Listed {
        Listed { triggers, whole }
    }

    #[test]
    fn adopt_refuses_a_trigger_that_is_not_the_quests_own() {
        let gears = "https://github.com/acme/gears";
        let schedule = Trigger {
            when: Some(When::Cron("0 7 * * *".into())),
            ..trigger("trig_0GEXAMPLE", gears)
        };
        let all = listed(vec![schedule, trigger("trig_0WEXAMPLE", HERE)], true);
        let refusal = |id: &str| adopt_refusal(&all, id, TITLE, HERE, AT);
        assert_eq!(refusal("trig_0WEXAMPLE"), None);
        // Another project's schedule of the same name, and what is wrong.
        let theirs = refusal("trig_0GEXAMPLE").unwrap();
        assert!(theirs.contains("it clones https://github.com/acme/gears"));
        assert!(theirs.contains("it is a schedule"));
        assert!(theirs.ends_with("trig_0GEXAMPLE --force"));
        let missing = refusal("trig_0XEXAMPLE").unwrap();
        assert!(missing.starts_with("The cloud lists no trigger trig_0XEXAMPLE."));
        // Missing from a list that is not whole, it may still be there.
        let part = listed(Vec::new(), false);
        let unsure = adopt_refusal(&part, "trig_0XEXAMPLE", TITLE, HERE, AT).unwrap();
        assert!(unsure.contains("too long to be sure") && unsure.contains("--force"));
        assert!(!unsure.contains("lists no trigger"));
    }

    #[test]
    fn a_stuck_quest_is_said_to_be_unmade_only_by_a_whole_list() {
        let advice =
            |l: &Listed| stuck_advice(cloud::adoptable(l, TITLE, HERE, AT), TITLE).join("\n");
        let theirs = trigger("trig_0GEXAMPLE", "https://github.com/acme/gears");
        let whole = advice(&listed(vec![theirs.clone()], true));
        assert!(whole.contains("trig_0GEXAMPLE has its name, but it clones"));
        assert!(whole.contains("horadric cloud unsend"));
        assert!(!whole.contains("adopt"));
        let part = advice(&listed(vec![theirs], false));
        assert!(part.contains("too long to be sure") && part.contains(ROUTINES));
        assert!(!part.contains("unsend") && !part.contains("No trigger"));
        let mine = advice(&listed(vec![trigger("trig_0WEXAMPLE", HERE)], false));
        assert!(mine.ends_with("horadric cloud adopt \"Daily check\" trig_0WEXAMPLE"));
        let two = vec![trigger("trig_1", HERE), trigger("trig_2", HERE)];
        assert!(advice(&listed(two, true)).contains("trig_1, trig_2"));
    }

    #[test]
    fn a_quest_is_stopped_only_by_the_trigger_its_own_log_keeps() {
        let text = sending_log();
        // Being sent, the log names no trigger, and none is looked up by
        // the quest's name among the account's.
        assert_eq!(kept_trigger(&tasks::parse(&text), TITLE), None);
        assert_eq!(kept_trigger(&tasks::parse(&text), "Another quest"), None);
        let sent = Sent {
            id: "trig_0WEXAMPLE".into(),
            at: AT + 60,
            branch: cloud::branch(TITLE),
        };
        let out = cloud::made_line(&text, TITLE, &sent).unwrap();
        let log = tasks::parse(&out);
        assert_eq!(kept_trigger(&log, TITLE).as_deref(), Some("trig_0WEXAMPLE"));
        assert_eq!(
            kept_trigger(&log, "daily CHECK").as_deref(),
            Some("trig_0WEXAMPLE")
        );
    }

    #[test]
    fn a_quest_whose_send_may_be_at_work_is_not_opened_without_force() {
        let text = sending_log();
        let task = &tasks::parse(&text)[0];
        let early = unsend_refusal(task, AT + cloud::STUCK - 1).unwrap();
        assert!(early.contains("may still be at work") && early.ends_with("--force"));
        assert_eq!(unsend_refusal(task, AT + cloud::STUCK), None);
    }
}
