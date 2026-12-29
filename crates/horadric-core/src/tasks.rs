//! A project's quest log: `.horadric/quests.md`, a Markdown checklist that
//! agents take items from, one at a time or all the way down by themselves.
//! A list from before the rename, `.horadric/tasks.md`, is still read and
//! written until a quest log sits beside it.
//!
//! The file belongs to the human and the agents. Horadric only ever changes
//! one line at a time, the marker and the session that holds the item, and
//! leaves every other byte as it found it, line endings included. A line it
//! cannot read is left alone.
//!
//! ```text
//! - [x] Rename Glance to Horadric
//! - [/] Fix the login redirect @fix-login-redirect-51234
//!   Happens only after a session expires.
//! - [?] Add dark mode to the settings page @add-dark-mode-51300
//! - [!] Migrate to the new API @migrate-api-51400: needs a key I do not have
//! - [!] Wire the new API in @wire-api-51500: needs it
//!   After: Migrate to the new API
//! - [ ] Show the build time in the footer
//!   After: Add dark mode
//! ```
//!
//! A notes line `After: <title>` names a quest this one waits for, see
//! [`readiness`]. The runner passes a quest whose `After:` quests are not
//! all done, and starts it, or tells its session to go on, once they are.
//! A blocked item that says in braces what it waits on is the runner's to
//! wake too, see [`Wait`]. One that says only why waits on the human.

use serde_json::{Map, Value};

use crate::usage::format_until;

/// Where the list lives, from the project folder.
pub const QUESTS_FILE: &str = ".horadric/quests.md";

/// Where the list lived before it was a quest log.
pub const OLD_FILE: &str = ".horadric/tasks.md";

/// Which file holds a project's list, given which of the two exist. The
/// old one only while it is the only one, so a list that is running keeps
/// its file, and a new list is a quest log.
pub fn list_file(quests: bool, old: bool) -> &'static str {
    if old && !quests {
        OLD_FILE
    } else {
        QUESTS_FILE
    }
}

/// Where the mode lives, from the project folder.
pub const CONFIG_FILE: &str = ".horadric/config.json";

/// What state an item is in, from the character between its brackets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    /// `[ ]`: nobody has it.
    Open,
    /// `[/]`: a session is on it.
    Working,
    /// `[?]`: its agent says it is done, and the human has not looked.
    Review,
    /// `[!]`: its agent can not go on without the human.
    Blocked,
    /// `[x]`: finished.
    Done,
}

impl Mark {
    fn from_char(c: char) -> Option<Mark> {
        match c {
            ' ' => Some(Mark::Open),
            '/' => Some(Mark::Working),
            '?' => Some(Mark::Review),
            '!' => Some(Mark::Blocked),
            'x' | 'X' => Some(Mark::Done),
            _ => None,
        }
    }

    pub fn char(self) -> char {
        match self {
            Mark::Open => ' ',
            Mark::Working => '/',
            Mark::Review => '?',
            Mark::Blocked => '!',
            Mark::Done => 'x',
        }
    }

    /// A session holds an item it is on, or has finished and waits on.
    pub fn held(self) -> bool {
        matches!(self, Mark::Working | Mark::Review | Mark::Blocked)
    }
}

/// One item of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    /// Which line of the file it is on, counting from zero.
    pub line: usize,
    pub mark: Mark,
    pub title: String,
    /// The Horadric id of the session that holds it.
    pub holder: Option<String>,
    /// Why it is blocked, as its agent said.
    pub reason: Option<String>,
    /// What a blocked item waits on, in a form the runner can check.
    pub wait: Option<Wait>,
    /// When it was blocked, in Unix seconds, so the human sees how long a
    /// question has stood. None on a line from before it was written.
    pub since: Option<u64>,
    /// What the human would do to free a quest blocked on them, in one
    /// plain line, as against the why, which may run long.
    pub ask: Option<String>,
    /// The indented lines under it, indent taken off.
    pub notes: Vec<String>,
}

impl Task {
    /// The quests this one waits for, as they are named: its `After:`
    /// notes lines, and a blocked line's `{on quest: ...}` from before
    /// those lines were the way to say it.
    pub fn after(&self) -> Vec<&str> {
        let mut out: Vec<&str> = self.notes.iter().filter_map(|n| after_line(n)).collect();
        if let Some(Wait::Quest(t)) = &self.wait {
            out.push(t);
        }
        out
    }

    /// The model its `Model:` notes line names. A human's line wins over
    /// Warriv's and over an `Escalated:` line, since neither ever changes a
    /// human's choice; of those two, the last written is the one that
    /// stands, so Warriv can still overrule an escalation it has seen.
    /// A human's `Model: local` is the one that gives way to an
    /// escalation, see [`model_of`].
    pub fn model(&self) -> Option<&'static str> {
        model_of(&self.notes)
    }

    /// Its model as Claude Code's `--model` and the cloud take it: none
    /// for [`LOCAL`], which names no model of Claude's, so whoever starts
    /// it on Claude after all uses the default.
    pub fn claude_model(&self) -> Option<&'static str> {
        self.model().filter(|m| *m != LOCAL)
    }

    /// What its session on Claude is started with for its `Model:` line.
    pub fn model_args(&self) -> Vec<String> {
        self.claude_model()
            .map(|m| vec!["--model".into(), m.into()])
            .unwrap_or_default()
    }

    /// The claude.ai connectors its `Connectors:` notes lines ask for, by
    /// name, or `all`. A quest's session starts without the others, since
    /// most quests never call one and each costs every turn.
    pub fn connectors(&self) -> Vec<String> {
        self.notes
            .iter()
            .filter_map(|n| connectors_line(n))
            .flat_map(|l| l.split(','))
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(str::to_string)
            .collect()
    }

    /// What it waited on, for its session told to go on and the toast
    /// that says so. Empty for an item that waits on nothing.
    pub fn over(&self) -> String {
        match &self.wait {
            Some(Wait::After) => match self.after().as_slice() {
                [one] => format!("The quest \"{one}\" is done"),
                many => format!(
                    "The quests {} are done",
                    many.iter()
                        .map(|t| format!("\"{t}\""))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            },
            Some(w) => w.over(),
            None => String::new(),
        }
    }

    /// What a blocked item waits on, by kind. None for any other.
    pub fn waits(&self) -> Option<Waits> {
        if self.mark != Mark::Blocked {
            return None;
        }
        Some(match &self.wait {
            None | Some(Wait::Secret(_) | Wait::Login(_)) => Waits::Human,
            Some(Wait::Until(_)) => Waits::Time,
            Some(Wait::After | Wait::Quest(_)) => Waits::Quest,
            Some(Wait::Main(_) | Wait::File(_) | Wait::Cmd(_)) => Waits::Check,
            Some(Wait::Outside(_)) => Waits::Outside,
        })
    }

    /// Whether it has waited on the human, or on something outside that
    /// nothing checks, for [`STALE`] and nobody has asked them yet whether
    /// it still matters.
    pub fn stale(&self, now: u64) -> bool {
        matches!(self.waits(), Some(Waits::Human | Waits::Outside))
            && self.since.is_some_and(|s| now.saturating_sub(s) >= STALE)
            && !self.notes.iter().any(|n| {
                // An ask from before it was blocked this time is not one.
                n.strip_prefix(ASKED)
                    .is_some_and(|at| parse_utc(at) >= self.since)
            })
    }
}

/// What a blocked quest waits on, by kind, so the human sees at a glance
/// which ones are theirs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Waits {
    /// The human: no wait the runner could check.
    Human,
    /// A time.
    Time,
    /// Another quest in the log.
    Quest,
    /// A file, a command or a commit on main, which the runner checks.
    Check,
    /// Something outside that nothing here can check.
    Outside,
}

impl Waits {
    /// The heading the board groups it under.
    pub fn group(self) -> &'static str {
        match self {
            Waits::Human => "Needs you",
            Waits::Time => "Waiting on time",
            Waits::Quest => "Waiting on another quest",
            Waits::Check => "Waiting on a check",
            Waits::Outside => "Waiting on something outside",
        }
    }
}

/// How long a quest may wait on the human before they are asked, once,
/// whether it still matters: about five days.
pub const STALE: u64 = 5 * 86_400;

/// How the notes line that says the human was asked starts, so they are
/// asked once.
pub const ASKED: &str = "Asked if still relevant:";

/// The notes line written when the human is asked whether a stale quest
/// still matters.
pub fn asked_note(now: u64) -> String {
    format!("{ASKED} {}", utc(now))
}

/// How the notes line of a quest the human dropped starts.
pub const DROPPED: &str = "Dropped:";

/// The blocked quests of a log by index, in the order the human should
/// see them: those that need the human first, then the rest by kind, each
/// group oldest first. A line with no time counts as the oldest, since it
/// was written before blocked lines had one.
pub fn by_need(tasks: &[Task]) -> Vec<usize> {
    let mut out: Vec<usize> = (0..tasks.len())
        .filter(|&i| tasks[i].waits().is_some())
        .collect();
    out.sort_by_key(|&i| (tasks[i].waits(), tasks[i].since.unwrap_or(0), i));
    out
}

/// How long ago `since` was, in its largest unit: `40m`, `5h`, `3d`.
pub fn age(since: u64, now: u64) -> String {
    let secs = now.saturating_sub(since);
    match secs {
        0..3600 => format!("{}m", secs / 60),
        3600..86_400 => format!("{}h", secs / 3600),
        _ => format!("{}d", secs / 86_400),
    }
}

/// The title an `After: <title>` notes line names. The word is read in any
/// case, since a human writes these too.
pub fn after_line(note: &str) -> Option<&str> {
    let head = note.get(..6)?;
    let title = note[6..].trim();
    (head.eq_ignore_ascii_case("after:") && !title.is_empty()).then_some(title)
}

/// The rung below Claude's models: whatever local model the human chose.
/// It is no name `--model` takes, so a launch reads it as "on the local
/// backend" and never passes the word on.
pub const LOCAL: &str = "local";

/// The models a quest's `Model:` line may name, from the cheapest up:
/// [`LOCAL`], then Claude's as Claude Code's `--model` takes them.
pub const MODELS: [&str; 4] = [LOCAL, "haiku", "sonnet", "opus"];

/// The model a `Model: <name>` notes line names, read in any case. A name
/// outside [`MODELS`] is not one, so a typo starts the default model
/// rather than a session that fails at once.
pub fn model_line(note: &str) -> Option<&'static str> {
    let head = note.get(..6)?;
    let name = note[6..].trim();
    if !head.eq_ignore_ascii_case("model:") {
        return None;
    }
    MODELS.into_iter().find(|m| m.eq_ignore_ascii_case(name))
}

/// The model a quest with `notes` starts on, as [`Task::model`] tells it.
/// A human's `Model: local` stands only until an `Escalated:` line: the
/// local model may be switched off or not up to the quest, and a quest
/// held on it then would wait for ever, where one lifted to Claude only
/// costs more.
pub fn model_of(notes: &[String]) -> Option<&'static str> {
    let human = notes.iter().find_map(|n| model_line(n));
    let machine = notes.iter().rev().find_map(|n| {
        n.strip_prefix(crate::warriv::NOTE)
            .and_then(model_line)
            .or_else(|| crate::escalate::escalated_line(n))
    });
    let lifted = human == Some(LOCAL)
        && (notes.iter()).any(|n| crate::escalate::escalated_line(n).is_some());
    match human {
        Some(h) if !lifted => Some(h),
        _ => machine.or(human),
    }
}

/// What a `Part: <what>, in <files>` notes line names: one piece of a
/// quest that its session's agents build side by side.
pub fn part_line(note: &str) -> Option<&str> {
    let head = note.get(..5)?;
    let part = note[5..].trim();
    (head.eq_ignore_ascii_case("part:") && !part.is_empty()).then_some(part)
}

/// What a `Connectors: <names, or all>` notes line names, read in any case.
pub fn connectors_line(note: &str) -> Option<&str> {
    let head = note.get(..11)?;
    let names = note[11..].trim();
    (head.eq_ignore_ascii_case("connectors:") && !names.is_empty()).then_some(names)
}

/// The notes line that says a quest waits for `title`.
pub fn after_note(title: &str) -> String {
    format!("After: {}", one_line(title))
}

/// Whether a quest may start, from the quests it names in `After:` lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ready {
    /// It names none, or every one it names is done.
    Yes,
    /// The first quest it names that is not done, by title.
    After(String),
    /// A name that matches no quest, as written.
    Unknown(String),
    /// A name that matches several quests, as written.
    Several(String),
    /// It waits, by one name or a chain of them, on itself. Only a human
    /// can break that.
    Cycle,
}

impl Ready {
    /// What the quest's row says, in a few words, since the title needs
    /// the room. Nothing for a ready quest.
    pub fn label(&self) -> Option<String> {
        match self {
            Ready::Yes => None,
            Ready::After(t) => Some(format!("after {}", short(t))),
            Ready::Unknown(n) => Some(format!("no quest {}", short(n))),
            Ready::Several(n) => Some(format!("which {}?", short(n))),
            Ready::Cycle => Some("waits on itself".into()),
        }
    }

    /// What is wrong with a tangled quest's `After:` lines, in a sentence
    /// for the human. Empty for any other.
    pub fn why(&self) -> String {
        match self {
            Ready::Unknown(n) => format!("No quest is called \"{n}\"."),
            Ready::Several(n) => format!("\"{n}\" matches more than one quest."),
            Ready::Cycle => "Its After: lines come back round to itself.".into(),
            Ready::Yes | Ready::After(_) => String::new(),
        }
    }

    /// A name that matches nothing or several, or a cycle: no quest
    /// finishing will make it ready, so it needs the human.
    pub fn tangled(&self) -> bool {
        matches!(self, Ready::Unknown(_) | Ready::Several(_) | Ready::Cycle)
    }
}

/// Which quest `name` means: the one whose title it is, or failing that
/// the one whose title starts with it, since titles are long. Case and
/// runs of spaces do not count. Err with how many matched when not one.
pub fn find(tasks: &[Task], name: &str) -> Result<usize, usize> {
    let want = one_line(name).to_lowercase();
    let titles: Vec<String> = tasks
        .iter()
        .map(|t| one_line(&t.title).to_lowercase())
        .collect();
    let exact: Vec<usize> = (0..tasks.len()).filter(|&i| titles[i] == want).collect();
    let found: Vec<usize> = if exact.is_empty() && !want.is_empty() {
        (0..tasks.len())
            .filter(|&i| titles[i].starts_with(&want))
            .collect()
    } else {
        exact
    };
    match found.as_slice() {
        [one] => Ok(*one),
        many => Err(many.len()),
    }
}

/// Whether each quest of the list may start, by index. A quest in a cycle
/// is `Cycle` before anything else, since nothing else will free it.
pub fn readiness(tasks: &[Task]) -> Vec<Ready> {
    let names: Vec<Vec<&str>> = tasks.iter().map(Task::after).collect();
    let edges: Vec<Vec<usize>> = names
        .iter()
        .map(|n| n.iter().filter_map(|n| find(tasks, n).ok()).collect())
        .collect();
    (0..tasks.len())
        .map(|i| {
            if reaches(&edges, i, i) {
                return Ready::Cycle;
            }
            for name in &names[i] {
                match find(tasks, name) {
                    Err(0) => return Ready::Unknown(name.to_string()),
                    Err(_) => return Ready::Several(name.to_string()),
                    Ok(j) if tasks[j].mark != Mark::Done => {
                        return Ready::After(tasks[j].title.clone())
                    }
                    Ok(_) => {}
                }
            }
            Ready::Yes
        })
        .collect()
}

/// Whether following `edges` from `from` comes to `to`, in one step or more.
fn reaches(edges: &[Vec<usize>], from: usize, to: usize) -> bool {
    let mut seen = vec![false; edges.len()];
    let mut stack = edges[from].clone();
    while let Some(i) = stack.pop() {
        if i == to {
            return true;
        }
        if !std::mem::replace(&mut seen[i], true) {
            stack.extend(&edges[i]);
        }
    }
    false
}

/// A name cut to a few words for the right end of a row.
fn short(s: &str) -> String {
    let s = one_line(s);
    if s.chars().count() > 18 {
        format!("{}\u{2026}", s.chars().take(17).collect::<String>())
    } else {
        s
    }
}

/// Every item in the file, top to bottom. Only lines that start a list item
/// at the left edge count; indented lines under one are its notes, and
/// everything else (headings, prose, nested lists) is left out.
pub fn parse(text: &str) -> Vec<Task> {
    let mut tasks: Vec<Task> = Vec::new();
    let mut in_item = false;
    for (i, raw) in text.lines().enumerate() {
        if let Some(t) = parse_item(raw, i) {
            tasks.push(t);
            in_item = true;
            continue;
        }
        let indented = raw.starts_with([' ', '\t']);
        if raw.trim().is_empty() {
            continue;
        }
        match tasks.last_mut() {
            Some(t) if in_item && indented => t.notes.push(raw.trim().to_string()),
            _ => in_item = false,
        }
    }
    tasks
}

/// Reads one line as an item, or None.
fn parse_item(raw: &str, line: usize) -> Option<Task> {
    let rest = raw
        .strip_prefix("- [")
        .or_else(|| raw.strip_prefix("* ["))?;
    let mut chars = rest.chars();
    let mark = Mark::from_char(chars.next()?)?;
    let rest = chars.as_str().strip_prefix(']')?;
    // `- [ ]` alone is an item still to be named.
    let body = match rest.strip_prefix(' ') {
        Some(b) => b,
        None if rest.trim().is_empty() => "",
        None => return None,
    };
    let (body, tags) = split_tags(body.trim_end());
    let (title, holder, reason) = split_holder(body);
    Some(Task {
        line,
        mark,
        title,
        holder,
        reason,
        wait: tags.wait,
        since: tags.since,
        ask: tags.ask,
        notes: Vec::new(),
    })
}

/// What a blocked item waits on before it can go on by itself. Written at
/// the end of its line in braces, `{on file: out/x.txt}`, so the file
/// stays the state and a human can write one too.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wait {
    /// The quests its `After:` lines name are done. Written `{after}`, so a
    /// quest blocked until then is told apart from one blocked on the
    /// human that happens to have `After:` lines from before it started.
    After,
    /// Another quest in the same log, by title, is done. Read from lists
    /// written before `After:` lines, never written any more.
    Quest(String),
    /// A commit or branch is in the main tree's checked out branch.
    Main(String),
    /// A file exists, from the project folder.
    File(String),
    /// A command `cmd.exe` runs in the project folder exits 0.
    Cmd(String),
    /// A time has come, in Unix seconds.
    Until(u64),
    /// Something outside, as said, that nothing here can check: a reply,
    /// a delivery. Only the human or its own session frees it.
    Outside(String),
    /// A secret or web login of the Vault, by name, is kept for the
    /// project and allowed. The app looks; only the human can add one.
    Secret(String),
    /// The project's identity has a login for a tool, `gh`.
    Login(String),
}

impl Wait {
    /// How it is written on the item's line.
    pub fn spell(&self) -> String {
        match self {
            Wait::After => "{after}".into(),
            Wait::Quest(t) => format!("{{on quest: {}}}", one_line(t)),
            Wait::Main(r) => format!("{{on main: {}}}", one_line(r)),
            Wait::File(f) => format!("{{on file: {}}}", one_line(f)),
            Wait::Cmd(c) => format!("{{on cmd: {}}}", one_line(c)),
            Wait::Until(t) => format!("{{until: {}}}", utc(*t)),
            Wait::Outside(o) => format!("{{on outside: {}}}", one_line(o)),
            Wait::Secret(n) => format!("{{on secret: {}}}", one_line(n)),
            Wait::Login(t) => format!("{{on login: {}}}", one_line(t)),
        }
    }

    /// Reads what `spell` wrote, braces included.
    pub fn read(s: &str) -> Option<Wait> {
        let inner = s.strip_prefix('{')?.strip_suffix('}')?;
        if inner.trim() == "after" {
            return Some(Wait::After);
        }
        let (kind, value) = inner.split_once(':')?;
        let value = value.trim();
        if value.is_empty() {
            return None;
        }
        let v = value.to_string();
        match kind.trim() {
            "on quest" => Some(Wait::Quest(v)),
            "on main" => Some(Wait::Main(v)),
            "on file" => Some(Wait::File(v)),
            "on cmd" => Some(Wait::Cmd(v)),
            "until" => parse_utc(value).map(Wait::Until),
            "on outside" => Some(Wait::Outside(v)),
            "on secret" => Some(Wait::Secret(v)),
            "on login" => Some(Wait::Login(v)),
            _ => None,
        }
    }

    /// Whether it is over, for the kinds the clock answers. None for those
    /// that need a look at the disk or a command run. A wait on quests is
    /// over here, since [`readiness`] is what holds those back.
    pub fn met(&self, now: u64) -> Option<bool> {
        match self {
            Wait::After | Wait::Quest(_) => Some(true),
            Wait::Until(at) => Some(now >= *at),
            Wait::Main(_) | Wait::File(_) | Wait::Cmd(_) => None,
            Wait::Secret(_) | Wait::Login(_) => None,
            Wait::Outside(_) => Some(false),
        }
    }

    /// What the row says it waits on: a few words, since the title needs
    /// the room.
    pub fn label(&self, now: u64) -> String {
        match self {
            Wait::After => "after".into(),
            Wait::Quest(t) => format!("after {}", short(t)),
            Wait::Main(r) => format!("on main {}", short(r)),
            Wait::File(f) => format!("for {}", short(f)),
            Wait::Cmd(_) => "on a command".into(),
            Wait::Until(t) if *t > now => format!("in {}", format_until(t - now)),
            Wait::Until(_) => "due".into(),
            Wait::Outside(o) => format!("on {}", short(o)),
            Wait::Secret(n) => format!("needs {}", short(n)),
            Wait::Login(t) => format!("needs {} login", short(t)),
        }
    }

    /// What it waited on, for the session told to go on.
    pub fn over(&self) -> String {
        match self {
            Wait::After => "The quests this one waited for are done".into(),
            Wait::Quest(t) => format!("The quest \"{t}\" is done"),
            Wait::Main(r) => format!("{r} is on the main branch"),
            Wait::File(f) => format!("{f} exists"),
            Wait::Cmd(c) => format!("`{c}` exits 0"),
            Wait::Until(t) => format!("It is past {}", utc(*t)),
            Wait::Outside(o) => format!("{o} is in"),
            Wait::Secret(n) => format!("{n} is kept for this project now"),
            Wait::Login(t) => format!("{t} is logged in for this project's identity now"),
        }
    }
}

/// What an item's line says in braces at its end.
#[derive(Debug, Default)]
struct Tags {
    wait: Option<Wait>,
    since: Option<u64>,
    ask: Option<String>,
}

impl Tags {
    /// Takes one pair of braces as a tag it does not have yet.
    fn take(&mut self, braced: &str) -> bool {
        let Some(inner) = braced.strip_prefix('{').and_then(|t| t.strip_suffix('}')) else {
            return false;
        };
        // One pair, not a run of them read as one: braces inside must
        // close where they open, as a command's own do.
        let mut depth = 0i32;
        for c in inner.chars() {
            depth += match c {
                '{' => 1,
                '}' => -1,
                _ => 0,
            };
            if depth < 0 {
                return false;
            }
        }
        if depth != 0 {
            return false;
        }
        if let Some(s) = inner.strip_prefix("since:") {
            if self.since.is_none() {
                self.since = parse_utc(s);
                return self.since.is_some();
            }
        } else if let Some(a) = inner.strip_prefix("you:").map(str::trim) {
            if self.ask.is_none() && !a.is_empty() {
                self.ask = Some(a.to_string());
                return true;
            }
        } else if self.wait.is_none() {
            self.wait = Wait::read(braced);
            return self.wait.is_some();
        }
        false
    }
}

/// Splits the tags in braces off the end of an item's body, one at a time
/// from the right, in any order. Only braces that read as a tag and come
/// last on the line count, so braces in the title stay there.
fn split_tags(mut body: &str) -> (&str, Tags) {
    let mut tags = Tags::default();
    let mut search = body.len();
    while let Some(at) = body[..search].rfind(" {") {
        search = at;
        if tags.take(&body[at + 1..]) {
            body = body[..at].trim_end();
            search = body.len();
        }
    }
    (body, tags)
}

/// A time as `2026-10-01T14:05Z`, in UTC, with seconds only when it has
/// some.
pub fn utc(secs: u64) -> String {
    let (y, m, d) = civil((secs / 86_400) as i64);
    let rest = secs % 86_400;
    let (h, min, s) = (rest / 3600, rest % 3600 / 60, rest % 60);
    if s == 0 {
        format!("{y:04}-{m:02}-{d:02}T{h:02}:{min:02}Z")
    } else {
        format!("{y:04}-{m:02}-{d:02}T{h:02}:{min:02}:{s:02}Z")
    }
}

/// Reads `2026-10-01T14:05Z`, with seconds or a space for the `T` too. Only
/// UTC, so the file means one moment wherever it is read.
pub fn parse_utc(s: &str) -> Option<u64> {
    let s = s.trim().strip_suffix(['Z', 'z'])?;
    let (date, time) = s.split_once(['T', 't', ' '])?;
    let num = |p: &str, len: usize| {
        (p.len() == len && p.bytes().all(|b| b.is_ascii_digit()))
            .then(|| p.parse::<u64>().ok())
            .flatten()
    };
    let date: Vec<&str> = date.split('-').collect();
    let time: Vec<&str> = time.split(':').collect();
    let ([y, m, d], [h, min, rest @ ..]) = (date.as_slice(), time.as_slice()) else {
        return None;
    };
    let (y, m, d, h, min) = (num(y, 4)?, num(m, 2)?, num(d, 2)?, num(h, 2)?, num(min, 2)?);
    let sec = match rest {
        [] => 0,
        [s] => num(s, 2)?,
        _ => return None,
    };
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || h > 23 || min > 59 || sec > 59 {
        return None;
    }
    let days = u64::try_from(days_from_civil(y as i64, m, d)).ok()?;
    Some(days * 86_400 + h * 3600 + min * 60 + sec)
}

/// What `quest blocked --until` takes: `+30m` (or s, h, d) from `now`,
/// Unix seconds, or a UTC time as `parse_utc` reads it.
pub fn parse_when(s: &str, now: u64) -> Option<u64> {
    let s = s.trim();
    if let Some(rel) = s.strip_prefix('+') {
        let unit = rel.chars().last()?;
        let n: u64 = rel[..rel.len() - unit.len_utf8()].parse().ok()?;
        let each = match unit {
            's' => 1,
            'm' => 60,
            'h' => 3600,
            'd' => 86_400,
            _ => return None,
        };
        return now.checked_add(n.checked_mul(each)?);
    }
    if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) {
        return s.parse().ok();
    }
    parse_utc(s)
}

/// Year, month and day of a day counted from 1970-01-01, after Howard
/// Hinnant's `civil_from_days`.
fn civil(days: i64) -> (i64, u64, u64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u64;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u64;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// The day counted from 1970-01-01, after Hinnant's `days_from_civil`.
fn days_from_civil(y: i64, m: u64, d: u64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = if m > 2 { m - 3 } else { m + 9 } as i64;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Splits `Fix it @fix-it-51234: why` into the title, the holder and the
/// reason. The last ` @` followed by an id and then the end or a colon is
/// the holder, so an `@` in the title itself stays in the title.
fn split_holder(body: &str) -> (String, Option<String>, Option<String>) {
    let mut search = body.len();
    while let Some(at) = body[..search].rfind('@') {
        search = at;
        if at > 0 && !body[..at].ends_with(' ') {
            continue;
        }
        let after = &body[at + 1..];
        let id_len = after.find(|c: char| !is_id_char(c)).unwrap_or(after.len());
        if id_len == 0 {
            continue;
        }
        let tail = &after[id_len..];
        let reason = if tail.is_empty() {
            None
        } else if let Some(r) = tail.strip_prefix(':') {
            Some(r.trim().to_string()).filter(|r| !r.is_empty())
        } else {
            continue;
        };
        let title = body[..at].trim_end().to_string();
        return (title, Some(after[..id_len].to_string()), reason);
    }
    (body.to_string(), None, None)
}

fn is_id_char(c: char) -> bool {
    // Any letter, not only ASCII, so a holder written before ids were
    // ASCII, like `@kør-tests`, still reads as one.
    c.is_alphanumeric() || matches!(c, '-' | '_' | '.')
}

/// An item's line as Horadric writes it back.
pub fn item_line(
    mark: Mark,
    title: &str,
    holder: Option<&str>,
    reason: Option<&str>,
    wait: Option<&Wait>,
) -> String {
    blocked_line(mark, title, holder, reason, wait, None, None)
}

/// An item's line with when it was blocked and what the human would do,
/// which only a blocked line keeps.
pub fn blocked_line(
    mark: Mark,
    title: &str,
    holder: Option<&str>,
    reason: Option<&str>,
    wait: Option<&Wait>,
    since: Option<u64>,
    ask: Option<&str>,
) -> String {
    let mut out = format!("- [{}] {}", mark.char(), title);
    if let Some(h) = holder {
        out.push_str(" @");
        out.push_str(h);
        if let Some(r) = reason.map(one_line).filter(|r| !r.is_empty()) {
            out.push_str(": ");
            out.push_str(&r);
        }
    }
    let blocked = mark == Mark::Blocked;
    if let Some(a) = ask.map(you_line).filter(|a| blocked && !a.is_empty()) {
        out.push_str(&format!(" {{you: {a}}}"));
    }
    if let Some(w) = wait {
        out.push(' ');
        out.push_str(&w.spell());
    }
    if let Some(t) = since.filter(|_| blocked) {
        out.push_str(&format!(" {{since: {}}}", utc(t)));
    }
    out
}

/// What the human would do, on one line and without braces, which would
/// end its tag early.
pub fn you_line(s: &str) -> String {
    one_line(s).replace('{', "(").replace('}', ")")
}

/// `text` with line `line` swapped for `new`, every other byte as it was,
/// the line keeping its own ending. None when there is no such line.
pub fn replace_line(text: &str, line: usize, new: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len() + new.len());
    let mut found = false;
    for (i, part) in text.split_inclusive('\n').enumerate() {
        if i == line {
            let ending = if part.ends_with("\r\n") {
                "\r\n"
            } else if part.ends_with('\n') {
                "\n"
            } else {
                ""
            };
            out.push_str(new);
            out.push_str(ending);
            found = true;
        } else {
            out.push_str(part);
        }
    }
    found.then_some(out)
}

/// `text` with a new open item at the end, in the file's own line endings.
pub fn append(text: &str, title: &str) -> String {
    append_with_notes(text, title, "")
}

/// `text` with a new open item at the end and `notes` indented under it,
/// in the file's own line endings. Blank lines in the notes would end the
/// item, so they are left out.
pub fn append_with_notes(text: &str, title: &str, notes: &str) -> String {
    let ending = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut out = text.to_string();
    if !out.is_empty() && !out.ends_with('\n') {
        out.push_str(ending);
    }
    out.push_str(&new_item(title, notes, ending));
    out
}

/// `text` with a new open item and its notes put in front of line
/// `line`, or at the end when there is no such line.
pub fn insert_with_notes(text: &str, line: usize, title: &str, notes: &str) -> String {
    let (mut lines, ending) = cut(text);
    if line >= lines.len() {
        return append_with_notes(text, title, notes);
    }
    lines.insert(line, new_item(title, notes, ending));
    lines.concat()
}

/// `text` with `note` put as a notes line in front of line `line`, which
/// is right under an item or among its notes, or at the end when there is
/// no such line.
pub fn insert_note(text: &str, line: usize, note: &str) -> String {
    let (mut lines, ending) = cut(text);
    if let Some(last) = lines.last_mut().filter(|l| !l.ends_with('\n')) {
        last.push_str(ending);
    }
    let note = format!("  {}{ending}", one_line(note));
    lines.insert(line.min(lines.len()), note);
    lines.concat()
}

/// The line just past the item on `line` and its notes.
pub fn end_of(text: &str, line: usize) -> usize {
    let (lines, _) = cut(text);
    span(&lines, line).end
}

/// A new open item's line and its notes, each line ended.
fn new_item(title: &str, notes: &str, ending: &str) -> String {
    let mut out = item_line(Mark::Open, &one_line(title), None, None, None);
    out.push_str(ending);
    for line in notes.lines().map(str::trim).filter(|l| !l.is_empty()) {
        out.push_str("  ");
        out.push_str(line);
        out.push_str(ending);
    }
    out
}

/// Blocks the item held by `holder` until the quest named `after` is done:
/// marked blocked with why and `{after}`, and an `After:` line under its
/// notes unless it has one naming that quest already. None when no item
/// is held by it.
pub fn block_after(
    text: &str,
    holder: &str,
    reason: Option<&str>,
    after: &str,
    since: u64,
) -> Option<String> {
    let text = set_held(
        text,
        holder,
        Mark::Blocked,
        reason,
        Some(&Wait::After),
        Some(since),
        None,
    )?;
    let task = parse(&text)
        .into_iter()
        .find(|t| t.holder.as_deref() == Some(holder) && t.mark == Mark::Blocked)?;
    let want = one_line(after).to_lowercase();
    if task
        .after()
        .iter()
        .any(|a| one_line(a).to_lowercase() == want)
    {
        return Some(text);
    }
    let (mut lines, ending) = cut(&text);
    let end = span(&lines, task.line).end;
    // The last line may have had no ending: the note follows it now.
    if let Some(prev) = lines.get_mut(end - 1).filter(|l| !l.ends_with('\n')) {
        prev.push_str(ending);
    }
    lines.insert(end, format!("  {}{ending}", after_note(after)));
    Some(join(lines, ending, text.ends_with('\n')))
}

/// Changes the item held by `holder` to `mark`, keeping the holder, with
/// why it is blocked, what it waits on, since when and what the human
/// would do. None when no item is held by it.
pub fn set_held(
    text: &str,
    holder: &str,
    mark: Mark,
    reason: Option<&str>,
    wait: Option<&Wait>,
    since: Option<u64>,
    ask: Option<&str>,
) -> Option<String> {
    let task = parse(text)
        .into_iter()
        .find(|t| t.holder.as_deref() == Some(holder) && t.mark != Mark::Done)?;
    let line = blocked_line(mark, &task.title, Some(holder), reason, wait, since, ask);
    replace_line(text, task.line, &line)
}

/// Gives the open item on `line` titled `title` to `holder`. None when that
/// line no longer holds that open item, because the file changed under us.
pub fn take(text: &str, line: usize, title: &str, holder: &str) -> Option<String> {
    let task = parse(text).into_iter().find(|t| t.line == line)?;
    if task.mark != Mark::Open || task.title != title {
        return None;
    }
    replace_line(
        text,
        line,
        &item_line(Mark::Working, title, Some(holder), None, None),
    )
}

/// Files a quest that arrived with its session, handed here by a brother,
/// as held by `holder`, that session's id: an open quest of the same title
/// is the same quest (a committed log holds it on both brothers) and is
/// taken, else it is added at the end with its `notes`. `review` keeps a
/// quest its agent already called done waiting for the human. None when
/// the title is held, done or matches several here, which only the human
/// can sort out.
pub fn arrive(
    text: &str,
    title: &str,
    notes: &[String],
    holder: &str,
    review: bool,
) -> Option<String> {
    let mark = if review { Mark::Review } else { Mark::Working };
    let title = one_line(title);
    let title = title.as_str();
    let held = |text: &str, line: usize, title: &str| {
        replace_line(
            text,
            line,
            &item_line(mark, title, Some(holder), None, None),
        )
    };
    let tasks = parse(text);
    let want = one_line(title).to_lowercase();
    let same: Vec<&Task> = tasks
        .iter()
        .filter(|t| one_line(&t.title).to_lowercase() == want)
        .collect();
    match same.as_slice() {
        [] => {
            let added = append_with_notes(text, title, &notes.join("\n"));
            let line = parse(&added).last()?.line;
            held(&added, line, title)
        }
        [t] if t.mark == Mark::Open => held(text, t.line, &t.title),
        [t] if t.holder.as_deref() == Some(holder) && t.mark.held() => Some(text.to_string()),
        _ => None,
    }
}

/// Lets go of the quest held by `holder` here, whose session was handed to
/// brother `to`: blocked on something outside this log, so the runner
/// neither starts it again as orphaned nor counts it done for the quests
/// after it, and the human sees where it went. None when `holder` holds
/// nothing here.
pub fn moved_away(text: &str, holder: &str, to: &str, now: u64) -> Option<String> {
    let task = parse(text)
        .into_iter()
        .find(|t| t.holder.as_deref() == Some(holder) && t.mark.held())?;
    let why = format!("its session went to {to}, whose quest log holds it now");
    let wait = Wait::Outside(format!("{to} finishes it"));
    let line = blocked_line(
        Mark::Blocked,
        &task.title,
        Some(holder),
        Some(&why),
        Some(&wait),
        Some(now),
        None,
    );
    replace_line(text, task.line, &line)
}

/// The reason written on a quest the cyber safeguard refused, and what its
/// `Wait::Outside` marker says it waits on. Kept apart so the runner, the
/// appeal draft and a test name the same strings. See
/// docs/plan/safeguard-refusals.md.
pub const SAFEGUARD_REASON: &str = "refused by the cyber safeguard, needs appeal";
pub const SAFEGUARD_OUTSIDE: &str = "safeguard";

/// The support article a refused request is appealed through, opened in the
/// browser pane for the human.
pub const SAFEGUARD_ARTICLE: &str =
    "https://support.claude.com/en/articles/14604842-real-time-cyber-safeguards-on-claude";

/// Blocks the quest held by `holder` after the cyber safeguard refused its
/// own session's turn: marked blocked with the reason and `{on outside:
/// safeguard}`. A Blocked quest that waits on something outside is not
/// Working, so the runner's orphan sweep (which only looks at Working
/// quests) leaves it, and [`next`] never resumes it, since `Wait::Outside`'s
/// [`Wait::met`] is `Some(false)`. Only the human's appeal frees it. None
/// when no item is held by `holder`. A subagent refusal never reaches here:
/// its orchestrator session is still alive and may recover, so it is
/// surfaced but not blocked.
pub fn safeguard_blocked(text: &str, holder: &str, now: u64) -> Option<String> {
    let task = parse(text)
        .into_iter()
        .find(|t| t.holder.as_deref() == Some(holder) && t.mark.held())?;
    let wait = Wait::Outside(SAFEGUARD_OUTSIDE.to_string());
    let line = blocked_line(
        Mark::Blocked,
        &task.title,
        Some(holder),
        Some(SAFEGUARD_REASON),
        Some(&wait),
        Some(now),
        None,
    );
    replace_line(text, task.line, &line)
}

/// What a safeguard appeal draft is assembled from, so the human files it
/// in one step rather than writing it by hand. Borrowed from the session
/// and the quest at the moment of the refusal.
pub struct Appeal<'a> {
    /// The model the session ran on, when it is known.
    pub model: Option<&'a str>,
    /// The whole refusal text, `[cyber]` marker and all.
    pub text: &'a str,
    /// The `req_` / `msg_` ids found in the text, which may be empty.
    pub ids: &'a [String],
    pub title: &'a str,
    /// The quest's notes, its brief.
    pub notes: &'a [String],
    /// The project folder the quest runs in.
    pub cwd: &'a str,
    /// When the refusal was seen, in Unix seconds.
    pub when: u64,
}

/// The appeal draft for a safeguard refusal, a Markdown report the human
/// confirms and files. The context line is a stub for them to check, not a
/// claim Horadric can make on its own.
pub fn safeguard_report(a: &Appeal) -> String {
    let ids = if a.ids.is_empty() {
        "none in the error text".to_string()
    } else {
        a.ids.join(", ")
    };
    let mut out = String::new();
    out.push_str("# Cyber safeguard appeal draft\n\n");
    out.push_str(&format!("Quest: {}\n", one_line(a.title)));
    out.push_str(&format!("Project: {}\n", a.cwd));
    out.push_str(&format!("When: {}\n", utc(a.when)));
    out.push_str(&format!("Model: {}\n", a.model.unwrap_or("unknown")));
    out.push_str(&format!("Request ids: {ids}\n"));
    out.push_str(
        "\nContext to confirm: own device, public and permissively licensed code, \
         no third party.\n",
    );
    if !a.notes.is_empty() {
        out.push_str("\n## The quest\n\n");
        for n in a.notes {
            out.push_str(&format!("- {n}\n"));
        }
    }
    out.push_str("\n## The refusal\n\n");
    out.push_str(a.text.trim());
    out.push('\n');
    out.push_str(&format!("\nAppeal at: {SAFEGUARD_ARTICLE}\n"));
    out
}

/// The convention injected into a guided re run so reference work does not
/// trip the safeguard: cite sources, do not reproduce exploit payloads. See
/// docs/plan/safeguard-refusals.md, "The real unblocker". Added to a prompt
/// only when the human asks for the safer re run, never on a normal start.
pub const SAFEGUARD_PREAMBLE: &str = "Cite public sources by URL and commit, and \
     invoke their scripts. Do not reproduce exploit payloads, shellcode, or bootrom \
     sequences verbatim in your messages. If the deliverable genuinely requires \
     authoring such content, say so and stop.";

/// `prompt` with the reference not reproduce preamble in front of it, for a
/// guided re run of a quest the safeguard refused.
pub fn with_safeguard_preamble(prompt: &str) -> String {
    format!("{SAFEGUARD_PREAMBLE}\n\n{prompt}")
}

/// Sets the item on `line` titled `title` to `mark`. `Open` lets go of the
/// holder; every other mark keeps it. Only a blocked item keeps why and
/// what it waits on. None when the line holds something else now.
pub fn set_mark(text: &str, line: usize, title: &str, mark: Mark) -> Option<String> {
    let task = parse(text).into_iter().find(|t| t.line == line)?;
    if task.title != title {
        return None;
    }
    let holder = task.holder.as_deref().filter(|_| mark != Mark::Open);
    let reason = task.reason.as_deref().filter(|_| mark == Mark::Blocked);
    let wait = task.wait.as_ref().filter(|_| mark == Mark::Blocked);
    let new = blocked_line(
        mark,
        title,
        holder,
        reason,
        wait,
        task.since,
        task.ask.as_deref(),
    );
    replace_line(text, line, &new)
}

/// Gives the blocked item on `line` titled `title` the line of what the
/// human would do, keeping all else. None when the line holds something
/// else now or is not blocked.
pub fn set_ask(text: &str, line: usize, title: &str, ask: &str) -> Option<String> {
    let task = found(text, line, title).filter(|t| t.mark == Mark::Blocked)?;
    let new = blocked_line(
        Mark::Blocked,
        title,
        task.holder.as_deref(),
        task.reason.as_deref(),
        task.wait.as_ref(),
        task.since,
        Some(ask),
    );
    replace_line(text, line, &new)
}

/// Closes the item on `line` titled `title` as the human dropped it: done,
/// with a notes line that says so and why. None when the line holds
/// something else now.
pub fn drop_quest(text: &str, line: usize, title: &str, why: &str) -> Option<String> {
    let task = found(text, line, title)?;
    let done = item_line(Mark::Done, title, task.holder.as_deref(), None, None);
    let text = replace_line(text, line, &done)?;
    let note = match one_line(why) {
        w if w.is_empty() => DROPPED.to_string(),
        w => format!("{DROPPED} {w}"),
    };
    Some(insert_note(&text, end_of(&text, line), &note))
}

/// The file cut into lines, each keeping its ending, and the ending the
/// file uses, for lines that move to where one is needed.
fn cut(text: &str) -> (Vec<String>, &'static str) {
    let ending = if text.contains("\r\n") { "\r\n" } else { "\n" };
    (
        text.split_inclusive('\n').map(String::from).collect(),
        ending,
    )
}

/// The lines put back together. A moved last line gains an ending, so it
/// is taken off again when the file had none at its end.
fn join(mut lines: Vec<String>, ending: &str, ended: bool) -> String {
    if let Some(last) = lines.last_mut() {
        if !last.ends_with('\n') {
            last.push_str(ending);
        }
    }
    let mut out = lines.concat();
    if !ended {
        let kept = out.trim_end_matches(['\r', '\n']).len();
        out.truncate(kept);
    }
    out
}

/// Which lines the item on `line` covers: itself and its notes, as
/// `parse` reads them, without the blank lines after the last note.
fn span(lines: &[String], line: usize) -> std::ops::Range<usize> {
    let mut end = line + 1;
    for (i, raw) in lines.iter().enumerate().skip(line + 1) {
        let raw = raw.trim_end_matches(['\r', '\n']);
        if raw.trim().is_empty() {
            continue;
        }
        if parse_item(raw, i).is_some() || !raw.starts_with([' ', '\t']) {
            break;
        }
        end = i + 1;
    }
    line..end
}

/// The item on `line` if it is still titled `title`.
fn found(text: &str, line: usize, title: &str) -> Option<Task> {
    parse(text)
        .into_iter()
        .find(|t| t.line == line && t.title == title)
}

/// Gives the item on `line` titled `title` a new title and notes, keeping
/// its mark and holder. None when the line holds something else now or
/// the new title is empty. Blank lines in the notes would end the item,
/// so they are left out.
pub fn edit(text: &str, line: usize, title: &str, new_title: &str, notes: &str) -> Option<String> {
    let task = found(text, line, title)?;
    let new_title = one_line(new_title);
    if new_title.is_empty() {
        return None;
    }
    let (mut lines, ending) = cut(text);
    let covered = span(&lines, line);
    let mut item = vec![
        blocked_line(
            task.mark,
            &new_title,
            task.holder.as_deref(),
            task.reason.as_deref(),
            task.wait.as_ref(),
            task.since,
            task.ask.as_deref(),
        ) + ending,
    ];
    item.extend(
        notes
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(|l| format!("  {l}{ending}")),
    );
    lines.splice(covered, item);
    Some(join(lines, ending, text.ends_with('\n')))
}

/// The file without the item on `line` titled `title` and its notes. None
/// when the line holds something else now.
pub fn remove(text: &str, line: usize, title: &str) -> Option<String> {
    found(text, line, title)?;
    let (mut lines, ending) = cut(text);
    let covered = span(&lines, line);
    lines.drain(covered);
    Some(join(lines, ending, text.ends_with('\n')))
}

/// Which quest `name` means, if it may come out of the log. Not one a
/// session holds: its work would go on with no quest to land on, so that
/// session is stopped or the quest dropped first. Not one an unfinished
/// quest names in `After:` either, which would then wait on a name that
/// matches nothing; that line goes first.
pub fn removable(tasks: &[Task], name: &str) -> Result<usize, String> {
    let i = named(tasks, name)?;
    let t = &tasks[i];
    if t.mark.held() {
        return Err(format!(
            "a session holds \"{}\"; it is not removed while that session works it",
            t.title
        ));
    }
    let waiting: Vec<String> = tasks
        .iter()
        .enumerate()
        .filter(|&(j, w)| j != i && w.mark != Mark::Done)
        .filter(|(_, w)| w.after().iter().any(|n| find(tasks, n) == Ok(i)))
        .map(|(_, w)| format!("\"{}\"", w.title))
        .collect();
    if !waiting.is_empty() {
        return Err(format!(
            "\"{}\" is not removed: {} wait for it with an After: line",
            t.title,
            waiting.join(", ")
        ));
    }
    Ok(i)
}

/// [`removable`] for the human and for the Hireling, which is their hand:
/// what the quest's own menu lets them delete. Only a quest a session holds
/// is kept, until it is put back in the log; one that others wait for goes.
pub fn removable_by_hand(tasks: &[Task], name: &str) -> Result<usize, String> {
    let i = named(tasks, name)?;
    let t = &tasks[i];
    if t.holder.is_some() && t.mark != Mark::Done {
        return Err(format!(
            "a session holds \"{}\"; pick \"Put back in the log\" in the quest's own menu \
             first, then remove it",
            t.title
        ));
    }
    Ok(i)
}

/// Which quest `name` means.
fn named(tasks: &[Task], name: &str) -> Result<usize, String> {
    match find(tasks, name) {
        Ok(i) => Ok(i),
        Err(0) => Err(format!("no quest is called \"{name}\"")),
        Err(_) => Err(format!("\"{name}\" matches more than one quest")),
    }
}

/// The item on `line` titled `title` swapped with the item above it, or
/// below, notes and all. Whatever lies between the two, a heading say,
/// stays where it is, so an item can move from one section to the next.
/// None at the top or bottom of the list, or when the line holds
/// something else now.
pub fn shift(text: &str, line: usize, title: &str, up: bool) -> Option<String> {
    found(text, line, title)?;
    let list = parse(text);
    let at = list.iter().position(|t| t.line == line)?;
    let other = if up {
        list.get(at.checked_sub(1)?)?
    } else {
        list.get(at + 1)?
    };
    let (first, second) = if up {
        (other.line, line)
    } else {
        (line, other.line)
    };
    let (lines, ending) = cut(text);
    let a = span(&lines, first);
    let b = span(&lines, second);
    let mut out = lines[..a.start].to_vec();
    out.extend_from_slice(&lines[b.clone()]);
    out.extend_from_slice(&lines[a.end..b.start]);
    out.extend_from_slice(&lines[a.clone()]);
    out.extend_from_slice(&lines[b.end..]);
    // The first item's last line may have been the file's last: it needs
    // an ending now that something follows it.
    let last = out.len() - 1;
    for l in &mut out[..last] {
        if !l.ends_with('\n') {
            l.push_str(ending);
        }
    }
    Some(join(out, ending, text.ends_with('\n')))
}

/// The item on `line` and its notes moved to right under the item on
/// `to` and its notes, or right above it when `above`. Whatever lay
/// around either, a heading say, stays where it is. None when either line
/// holds no item or both are the same.
pub fn move_item(text: &str, line: usize, to: usize, above: bool) -> Option<String> {
    let list = parse(text);
    if line == to || !list.iter().any(|t| t.line == line) || !list.iter().any(|t| t.line == to) {
        return None;
    }
    let (mut lines, ending) = cut(text);
    // A moved last line may lack its ending, which it needs once anything
    // follows it.
    if let Some(last) = lines.last_mut().filter(|l| !l.ends_with('\n')) {
        last.push_str(ending);
    }
    let from = span(&lines, line);
    let target = span(&lines, to);
    let at = if above { target.start } else { target.end };
    let moved: Vec<String> = lines.drain(from.clone()).collect();
    let at = if at > from.start { at - from.len() } else { at };
    lines.splice(at..at, moved);
    Some(join(lines, ending, text.ends_with('\n')))
}

/// How long a done quest stays in the log before it moves to the done
/// file, in seconds. The log is read by every agent on every quest, so
/// what is long finished only costs them. A day: three days held a
/// hundred done quests and 83 KB on 2026-10-17, about 21k tokens in the
/// window of every session that opened it.
pub const KEEP_DONE: u64 = 24 * 60 * 60;

/// Where a list's done quests go: `.horadric/quests-done.md` beside
/// `.horadric/quests.md`.
pub fn done_file(list: &str) -> String {
    format!("{}-done.md", list.strip_suffix(".md").unwrap_or(list))
}

/// Takes the done quests that `old` says ended long enough ago out of the
/// log: `text` without them, and them as they were, notes and all, each
/// under the heading it had. None when there is none to take.
///
/// A quest that a quest staying in the log names in `After:` stays too,
/// since that name would match nothing once it left. A heading whose
/// section this empties goes with it.
pub fn sweep(text: &str, old: impl Fn(&Task) -> bool) -> Option<(String, String)> {
    let tasks = parse(text);
    let mut moving: Vec<bool> = tasks
        .iter()
        .map(|t| t.mark == Mark::Done && old(t))
        .collect();
    // Keeping one quest may keep the ones it names in turn.
    loop {
        let mut kept_more = false;
        let staying: Vec<usize> = (0..tasks.len()).filter(|&i| !moving[i]).collect();
        for i in staying {
            for name in tasks[i].after() {
                if let Ok(j) = find(&tasks, name) {
                    kept_more |= std::mem::replace(&mut moving[j], false);
                }
            }
        }
        if !kept_more {
            break;
        }
    }
    if !moving.contains(&true) {
        return None;
    }
    let (lines, ending) = cut(text);
    let heading = |raw: &str| raw.starts_with('#');
    let mut keep = vec![true; lines.len()];
    let mut moved = String::new();
    let mut under: Option<usize> = None;
    for t in tasks
        .iter()
        .zip(&moving)
        .filter(|(_, m)| **m)
        .map(|(t, _)| t)
    {
        let section = (0..t.line).rev().find(|&i| heading(&lines[i]));
        if let Some(s) = section.filter(|_| section != under) {
            if !moved.is_empty() {
                moved.push_str(ending);
            }
            moved.push_str(lines[s].trim_end_matches(['\r', '\n']));
            moved.push_str(ending);
            moved.push_str(ending);
            under = section;
        }
        for i in span(&lines, t.line) {
            keep[i] = false;
            moved.push_str(lines[i].trim_end_matches(['\r', '\n']));
            moved.push_str(ending);
        }
    }
    let blank = |i: usize| lines[i].trim().is_empty();
    let heads: Vec<usize> = (0..lines.len()).filter(|&i| heading(&lines[i])).collect();
    for (n, &h) in heads.iter().enumerate() {
        let end = heads.get(n + 1).copied().unwrap_or(lines.len());
        let body = h + 1..end;
        let emptied = body.clone().any(|i| !keep[i]);
        if !emptied || body.clone().any(|i| keep[i] && !blank(i)) {
            continue;
        }
        keep[h] = false;
        body.for_each(|i| keep[i] = false);
        // A last section taken leaves no blank lines at the end.
        if end == lines.len() {
            (0..h)
                .rev()
                .take_while(|&i| blank(i))
                .for_each(|i| keep[i] = false);
        }
    }
    // Where quests left from between two blank lines, one blank line is
    // enough. Blank lines nothing left from between stay as written.
    let mut last_blank = false;
    let mut taken = false;
    for (i, k) in keep.iter_mut().enumerate() {
        if !*k {
            taken = true;
        } else if blank(i) {
            if last_blank && taken {
                *k = false;
            }
            last_blank = true;
        } else {
            last_blank = false;
            taken = false;
        }
    }
    let rest: Vec<String> = lines
        .into_iter()
        .zip(keep)
        .filter_map(|(l, k)| k.then_some(l))
        .collect();
    Some((join(rest, ending, text.ends_with('\n')), moved))
}

/// The done file with the quests `moved` from the log at its end. A new
/// one starts with a word on what it is.
pub fn append_done(done: &str, moved: &str, list: &str) -> String {
    let ending = if moved.contains("\r\n") { "\r\n" } else { "\n" };
    let mut out = if done.trim().is_empty() {
        format!(
            "# Done quests{ending}{ending}Moved here from {list} a few days after they were \
             done. Horadric's quest log still shows them.{ending}"
        )
    } else {
        done.to_string()
    };
    if !out.ends_with('\n') {
        out.push_str(ending);
    }
    out.push_str(ending);
    out.push_str(moved);
    out
}

/// `notes` without the `After:` lines that name a quest only the done file
/// still has: it is done, so there is nothing to wait for, and the log
/// would find no quest by that name.
pub fn drop_done_after(notes: &str, log: &[Task], done: &[Task]) -> String {
    notes
        .lines()
        .filter(|n| {
            after_line(n).is_none_or(|name| find(log, name) != Err(0) || find(done, name).is_err())
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// How a project's list gets worked through.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// Nothing starts by itself. A click takes an item.
    #[default]
    Manual,
    /// The next item starts once the human approves the last one.
    Review,
    /// The next item starts as soon as the last one is done.
    Auto,
    /// As review, but Warriv reads each finished item first and lands it
    /// or sends it back, so the human hears only what it can not settle.
    Warriv,
}

impl Mode {
    pub const ALL: [Mode; 4] = [Mode::Manual, Mode::Review, Mode::Warriv, Mode::Auto];

    pub fn name(self) -> &'static str {
        match self {
            Mode::Manual => "manual",
            Mode::Review => "review",
            Mode::Auto => "auto",
            Mode::Warriv => "warriv",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Mode::Manual => "Manual",
            Mode::Review => "Review",
            Mode::Auto => "Auto",
            Mode::Warriv => "Warriv reviews",
        }
    }

    /// What a menu says about it.
    pub fn explain(self) -> &'static str {
        match self {
            Mode::Manual => "Manual: click an item to start it",
            Mode::Review => "Review: the next item starts when you approve the last",
            Mode::Auto => "Auto: work down the list until it is done",
            Mode::Warriv => {
                "Warriv reviews: Warriv reads each finished item, lands it or sends it back"
            }
        }
    }

    fn from_name(s: &str) -> Option<Mode> {
        Mode::ALL.into_iter().find(|m| m.name() == s)
    }

    /// Items start by themselves.
    pub fn runs(self) -> bool {
        self != Mode::Manual
    }

    /// What an agent's "done" makes of its item.
    pub fn finished(self) -> Mark {
        match self {
            Mode::Auto => Mark::Done,
            Mode::Manual | Mode::Review | Mode::Warriv => Mark::Review,
        }
    }

    /// A completed item's branch lands by itself: rebased, checked and
    /// fast forwarded, rather than offered to the human's click.
    pub fn lands(self) -> bool {
        matches!(self, Mode::Auto | Mode::Warriv)
    }
}

/// The mode in a `config.json`. Anything unreadable is manual, the mode
/// that starts nothing.
pub fn mode(config: &str) -> Mode {
    serde_json::from_str::<Value>(config)
        .ok()
        .and_then(|v| {
            let name = v.get("tasks")?.get("mode")?.as_str()?.to_string();
            Mode::from_name(&name)
        })
        .unwrap_or_default()
}

/// `config` with the mode set, everything else in it kept.
pub fn with_mode(config: &str, mode: Mode) -> String {
    with_setting(config, "mode", Value::String(mode.name().into()))
}

/// `config` with how many items the runner holds at once, everything
/// else in it kept. One takes the key out, since one is what no key means.
pub fn with_parallel(config: &str, n: usize) -> String {
    let n = n.clamp(1, MOST_PARALLEL);
    if n == 1 {
        return with_setting(config, "parallel", Value::Null);
    }
    with_setting(config, "parallel", Value::from(n))
}

/// `config` with one key under `"tasks"` set, or taken out for null. A
/// file that is not a JSON object is started afresh rather than lost in
/// part.
fn with_setting(config: &str, key: &str, value: Value) -> String {
    let mut root = match serde_json::from_str::<Value>(config) {
        Ok(Value::Object(m)) => m,
        _ => Map::new(),
    };
    let tasks = root
        .entry("tasks")
        .or_insert_with(|| Value::Object(Map::new()));
    if !tasks.is_object() {
        *tasks = Value::Object(Map::new());
    }
    if let Some(t) = tasks.as_object_mut() {
        if value.is_null() {
            t.remove(key);
        } else {
            t.insert(key.into(), value);
        }
    }
    let mut out = serde_json::to_string_pretty(&Value::Object(root)).unwrap_or_default();
    out.push('\n');
    out
}

/// At most this many items in hand at once, so a typo in the config can
/// not start a crowd of agents.
pub const MOST_PARALLEL: usize = 16;

/// How many items the runner holds at once, from `"tasks": {"parallel":
/// 3}` in a `config.json`. One when it says nothing or nonsense.
pub fn parallel(config: &str) -> usize {
    serde_json::from_str::<Value>(config)
        .ok()
        .and_then(|v| v.get("tasks")?.get("parallel")?.as_u64())
        .map_or(1, |n| (n as usize).clamp(1, MOST_PARALLEL))
}

// The settings that let the runner act by itself (its mode, how many
// quests at once, Warriv's orchestrator) and the commands it may run
// live on this machine, one entry per project in the app's state folder.
// A repository's `config.json` is anyone's to commit, so what it says of
// them is a suggestion: a clone must not start agents that skip their
// permission prompts, or run its commands, before its human said so here.
// An entry has a config's shape, so `mode`, `parallel` and `warriv::on`
// read it as they read one, plus `"approved"`, the exact command texts the
// human allowed for the project.

/// A project's entry in the local store, by its key. None when the project
/// was never seen, which is when its old settings may move in.
pub fn local_entry(store: &str, key: &str) -> Option<String> {
    let v = serde_json::from_str::<Value>(store).ok()?;
    let entry = v.get(key)?;
    entry.is_object().then(|| entry.to_string())
}

/// `store` with the entry of `key` set to `entry`. A store that is not a
/// JSON object starts afresh.
pub fn with_local_entry(store: &str, key: &str, entry: &str) -> String {
    let mut root = match serde_json::from_str::<Value>(store) {
        Ok(Value::Object(m)) => m,
        _ => Map::new(),
    };
    let entry = match serde_json::from_str::<Value>(entry) {
        Ok(v @ Value::Object(_)) => v,
        _ => Value::Object(Map::new()),
    };
    root.insert(key.into(), entry);
    let mut out = serde_json::to_string_pretty(&Value::Object(root)).unwrap_or_default();
    out.push('\n');
    out
}

/// The command texts the human approved in a local entry.
pub fn approved(entry: &str) -> Vec<String> {
    serde_json::from_str::<Value>(entry)
        .ok()
        .and_then(|v| {
            v.get("approved")?.as_array().map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.trim().to_string())
                    .collect()
            })
        })
        .unwrap_or_default()
}

/// `entry` with `command` approved, once.
pub fn with_approved(entry: &str, command: &str) -> String {
    let mut root = match serde_json::from_str::<Value>(entry) {
        Ok(Value::Object(m)) => m,
        _ => Map::new(),
    };
    let mut list = approved(entry);
    let command = command.trim().to_string();
    if !command.is_empty() && !list.contains(&command) {
        list.push(command);
    }
    root.insert("approved".into(), Value::from(list));
    Value::Object(root).to_string()
}

/// `entry` with Warriv's orchestrator on or off. Off takes the key out,
/// since off is what no key means.
pub fn with_orchestrator(entry: &str, on: bool) -> String {
    let mut root = match serde_json::from_str::<Value>(entry) {
        Ok(Value::Object(m)) => m,
        _ => Map::new(),
    };
    if on {
        root.insert("orchestrator".into(), Value::Bool(true));
    } else {
        root.remove("orchestrator");
    }
    Value::Object(root).to_string()
}

/// Of `commands`, those `entry` has not approved, in order. Matched on the
/// whole text, so a check edited in the repository after it was approved
/// is a new one.
pub fn unapproved(commands: &[String], entry: &str) -> Vec<String> {
    let ok = approved(entry);
    commands
        .iter()
        .filter(|c| !ok.iter().any(|a| a == c.trim()))
        .cloned()
        .collect()
}

/// The entry a project starts with, from its `config.json` as it is in the
/// working tree and as `committed` holds it in HEAD. Only what this machine
/// changed carries over: a setting the commit holds as it stands came from
/// whoever made the commit, and stays a suggestion. Before settings moved
/// here the app wrote them into that file, so a value that differs from the
/// commit is the human's own.
pub fn local_from(config: &str, committed: &str) -> String {
    let now = serde_json::from_str::<Value>(config).unwrap_or(Value::Null);
    let then = serde_json::from_str::<Value>(committed).unwrap_or(Value::Null);
    let own = |path: &[&str]| -> Option<Value> {
        let at = |v: &Value| path.iter().try_fold(v.clone(), |v, k| v.get(*k).cloned());
        let mine = at(&now)?;
        (at(&then).as_ref() != Some(&mine)).then_some(mine)
    };
    let mut root = Map::new();
    let mut tasks = Map::new();
    for key in ["mode", "parallel"] {
        if let Some(v) = own(&["tasks", key]) {
            tasks.insert(key.into(), v);
        }
    }
    if !tasks.is_empty() {
        root.insert("tasks".into(), Value::Object(tasks));
    }
    if let Some(v) = own(&["orchestrator"]) {
        root.insert("orchestrator".into(), v);
    }
    let mut entry = Value::Object(root).to_string();
    if own(&["checks"]).is_some() {
        for c in crate::merge::checks(config) {
            entry = with_approved(&entry, &c);
        }
    }
    entry
}

/// Whether the list still has work in it, which keeps its project's
/// tile up with no session running. A list of done items is history.
pub fn unfinished(tasks: &[Task]) -> bool {
    tasks
        .iter()
        .any(|t| t.mark != Mark::Done && !t.title.trim().is_empty())
}

/// What the runner does next for a project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// Manual mode: nothing.
    Off,
    /// Start the item at this index.
    Start(usize),
    /// As many items are in hand as the project lets run at once, or one
    /// of them waits for a click to resume.
    Wait,
    /// The item at this index is in the way: held by a session that is
    /// gone, or in a cycle of `After:` lines. The order is the order, so
    /// the runner stops there.
    Stuck(usize),
    /// The blocked item at this index waited on something that is over:
    /// its session goes on, or it starts again when that is gone.
    Resume(usize),
    /// Nothing left to do.
    Finished,
}

/// What became of the session holding an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Holder {
    Gone,
    /// Brought back after a restart. Only a click resumes it, and until
    /// then the runner starts nothing beside it either.
    Paused,
    Live,
}

/// The runner's decision, given the list, the mode, how many items may be
/// in hand at once, what became of each holder, and whether what a
/// blocked item waits on is over. It takes the first ready open item,
/// passing those whose `After:` quests are not done. A blocked item is
/// passed by as well, whether it waits on the human or on something the
/// runner can check: one question must not leave the other places empty,
/// and what needs its answer says so with `After:`. An item waiting for
/// review takes a place only in review mode, where the human's approval
/// is the gate on purpose. A cycle always stops the list.
pub fn next(
    tasks: &[Task],
    mode: Mode,
    parallel: usize,
    holder: impl Fn(&str) -> Holder,
    met: impl Fn(&Task) -> bool,
) -> Next {
    if !mode.runs() {
        return Next::Off;
    }
    let of = |t: &Task| t.holder.as_deref().map_or(Holder::Gone, &holder);
    let takes_place = |m: Mark| m == Mark::Working || (m == Mark::Review && mode == Mode::Review);
    let held: Vec<(Mark, Holder)> = tasks
        .iter()
        .filter(|t| matches!(t.mark, Mark::Working | Mark::Review))
        .map(|t| (t.mark, of(t)))
        .filter(|(_, h)| *h != Holder::Gone)
        .collect();
    let in_hand = held.iter().filter(|(m, _)| takes_place(*m)).count();
    if held.iter().any(|(_, h)| *h == Holder::Paused) || in_hand >= parallel.max(1) {
        return Next::Wait;
    }
    let ready = readiness(tasks);
    let mut waits = !held.is_empty();
    for (i, t) in tasks.iter().enumerate() {
        match (t.mark, &ready[i]) {
            (Mark::Done, _) => {}
            (Mark::Open, _) if t.title.trim().is_empty() => {}
            (Mark::Working | Mark::Review, _) if of(t) == Holder::Live => {}
            (Mark::Working | Mark::Review, _) => return Next::Stuck(i),
            (Mark::Blocked, _) if t.wait.is_none() => waits = true,
            // Only a human breaks a cycle, so the list stops there.
            (Mark::Open | Mark::Blocked, Ready::Cycle) => return Next::Stuck(i),
            (Mark::Open, Ready::Yes) => return Next::Start(i),
            // A paused session comes back only by a click.
            (Mark::Blocked, Ready::Yes) if met(t) && of(t) != Holder::Paused => {
                return Next::Resume(i)
            }
            (Mark::Open | Mark::Blocked, _) => waits = true,
        }
    }
    if waits {
        Next::Wait
    } else {
        Next::Finished
    }
}

/// A session name from an item's title: lower case ASCII words joined by
/// hyphens, short enough for a tile. ASCII because the name becomes the
/// session's id, which goes into headers, branch names and the list's
/// `@holder`, and `kør` must not lose its quest there.
pub fn slug(title: &str) -> String {
    let mut out = String::new();
    let ascii: String = title
        .chars()
        .flat_map(char::to_lowercase)
        .map(ascii)
        .collect();
    for word in ascii
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
    {
        if out.len() + word.len() > 40 {
            break;
        }
        if !out.is_empty() {
            out.push('-');
        }
        out.push_str(word);
    }
    if out.is_empty() {
        out.push_str("task");
    }
    out
}

/// The ASCII spelling of a lower case letter: the Danish and German ones
/// as they are written without them, accents dropped, anything else a
/// space so it splits words.
fn ascii(c: char) -> &'static str {
    const PLAIN: &str = "abcdefghijklmnopqrstuvwxyz0123456789";
    let plain = |i: usize| &PLAIN[i..i + 1];
    match c {
        'æ' => "ae",
        'ø' => "oe",
        'å' => "aa",
        'ß' => "ss",
        'ä' | 'à' | 'á' | 'â' | 'ã' => "a",
        'ö' | 'ò' | 'ó' | 'ô' | 'õ' => "o",
        'ü' | 'ù' | 'ú' | 'û' => "u",
        'é' | 'è' | 'ê' | 'ë' => "e",
        'í' | 'ì' | 'î' | 'ï' => "i",
        'ç' => "c",
        'ñ' => "n",
        'ý' | 'ÿ' => "y",
        c => match PLAIN.find(c) {
            Some(i) if c.is_ascii() => plain(i),
            _ => " ",
        },
    }
}

/// The first prompt of a session that takes `task`: the item, its notes,
/// its context pack (see [`crate::pack`]), and how to report back. The
/// system prompt says so too, but an agent follows its prompt more surely,
/// and the human sees what it was asked.
pub fn prompt(task: &Task, pack: &str, horadric: &str, file: &str) -> String {
    let mut out = task.title.clone();
    if !task.notes.is_empty() {
        out.push_str("\n\n");
        out.push_str(&task.notes.join("\n"));
    }
    if !pack.is_empty() {
        out.push_str("\n\n");
        out.push_str(pack);
    }
    out.push_str("\n\n");
    out.push_str(&split(task));
    out.push_str(&format!(
        "\n\n(A quest from {file}. When it is finished, run \
         `{horadric} quest done \"<one short line on what you achieved>\"`.)"
    ));
    out
}

/// How a quest's first prompt has its session split the work. Sessions
/// told in the system prompt to use agents mostly did not, so the order
/// comes as the first thing to do, and with the parts the planner chose
/// when it named them.
pub fn split(task: &Task) -> String {
    let parts = task.notes.iter().filter_map(|n| part_line(n)).count();
    if parts > 1 {
        format!(
            "Start with the {parts} parts: one agent for each `Part:` line, all \
             in one message so they run at once, each told its part and the files \
             it may change. Do the glue between them yourself, then have a fresh \
             agent review the whole diff."
        )
    } else {
        "Start by splitting it: name the parts that do not wait on each other \
         and start an agent for each in one message, with the files it may \
         change. Do it yourself only when it is one small or tightly linked step."
            .to_string()
    }
}

/// What memory is asked of a quest as it starts: its title and its
/// notes, without the `After:`, `Model:`, `Connectors:`, `Escalated:` and
/// `Outcome:` lines, which say how it is run and not what it is about.
pub fn recall_query(task: &Task) -> String {
    let mut out = task.title.clone();
    for n in &task.notes {
        if after_line(n).is_none()
            && model_line(n).is_none()
            && connectors_line(n).is_none()
            && crate::escalate::escalated_line(n).is_none()
            && crate::escalate::Run::read(n).is_none()
        {
            out.push('\n');
            out.push_str(n);
        }
    }
    out
}

/// What memory recalled of a quest, as its prompt shows it.
pub fn recalled(answer: &str) -> String {
    format!(
        "Memory: what the lore recalls of this quest, the strong hits only. \
         Ask lore_recall for more, or to unroll one word for word.\n{answer}"
    )
}

/// Whether a session runs with permission prompts bypassed: only when it
/// holds a quest in a worktree of its own. In the main tree a wrong
/// command touches what the human and other agents work in, so a quest
/// there, the quest giver and any session holding none keep the
/// project's mode.
pub fn bypasses_prompts(holds_quest: bool, own_tree: bool) -> bool {
    holds_quest && own_tree
}

/// What the agent is told beside its first prompt, every time it starts or
/// resumes: that it works one item of the list, and how to report back.
/// `horadric` is how to run this Horadric from the agent's shell, `file`
/// the list's path from the project folder. `list`
/// is where the list is when the agent works in a worktree of its own,
/// which has no list or an old copy of it.
pub fn system_prompt(horadric: &str, file: &str, list: Option<&str>) -> String {
    let mut out = format!(
        "You are working on one quest of this project's quest log, {file}. \
         {FAN_OUT} \
         Horadric started you on it and does not know you are finished until you \
         tell it, so your last step is always a command in your shell. Do only this \
         item. When it is finished, commit your work if you changed files, then run \
         `{horadric} quest done \"<one short line on what you achieved>\"` with your \
         Bash tool; that line is kept as the quest's record. If you can not go on \
         without the human, run `{horadric} quest blocked \"<why>\" --you \"<what \
         the human would do>\"` instead and say what you need. The why may run long; \
         --you is one plain line the human acts on without reading it, naming the \
         thing to look at, like `--you \"Say go or drop on clip 1 at \
         ~/Downloads/clip-1.mp4\"`. When what you wait on is something Horadric can check, say so and it \
         wakes you itself once that holds: add `--on \"<title>\"` for another \
         quest in the log being done, `--on-main <commit or branch>` for one being on \
         the main branch, `--on-file <path>` for a file existing, `--on-cmd \
         \"<command>\"` for a command cmd.exe runs in the project folder exiting 0, \
         or `--until <+30m or 2026-10-01T14:05Z>` for a time. For something \
         outside that nothing here can check (a reply, a delivery), add \
         `--on-outside \"<what>\"`: nothing wakes you, but the human sees it is \
         not theirs to act on. Use one whenever it \
         fits: the list goes on past a quest that waits on one, and stops at one that \
         waits on the human. If you find other work worth doing outside your \
         item, add it to the list with `{horadric} quest add \"<title>\"` instead \
         of doing it now, adding `--after \"<other title>\"` when it can only start \
         once another quest is done. Quests in {file} are lines like `- [ ] Title`, in the order they \
         should be done, with notes indented under them; a notes line `After: \
         <title>` holds a quest back until that one is done, and a quest's session \
         starts without the claude.ai connectors unless a notes line `Connectors: \
         <names, or all>` asks for them. When your item is to \
         plan work, write the items you decide on into the file below your own \
         line: {PLAN_WIDE}"
    );
    if let Some(list) = list {
        out.push_str(&format!(
            " Other items run beside yours, each in a worktree of its own. The list \
             lives only in the main working tree, at {list}: read and write it \
             there, the one file in the main tree you may change, and never a \
             copy in your worktree. `{horadric} quest` finds it from anywhere."
        ));
    }
    out
}

/// What a session that holds no quest is told about the log, so a human
/// who speaks of quests in a new project, where no log exists yet, is
/// understood. Short, since every such session carries it.
pub fn log_prompt(horadric: &str, file: &str, local: bool) -> String {
    // Only where the human lets automation pick a local model and one
    // is there to run it, as Warriv is told: elsewhere the line would
    // open a rung the human left closed, or only send the quest round by
    // an escalation.
    let local = match local {
        true => LOCAL_LINE,
        false => "",
    };
    format!(
        "Horadric keeps this project's quest log at {file}, a list of work for \
         agent sessions that Horadric starts one per quest; it may not exist yet. \
         When the human speaks of quests, they mean this log. Read it with \
         `{horadric} quest list`. Add one with `{horadric} quest add \"<title>\"`, \
         adding `--notes \"<what to do and why>\"` and `--after \"<other title>\"` \
         when it can only start once another quest is done; the first add creates \
         the log.{local} `{horadric} quest` with no arguments shows every command. A quest \
         you add is done by a session of its own, not by you. {FAN_OUT}"
    )
}

/// The clause that tells a session of the local rung, see [`log_prompt`].
const LOCAL_LINE: &str = " A notes line `Model: local` runs a small, mechanical \
     quest on this machine's own model, which costs no Claude tokens.";

/// How every session Horadric starts is told to get work done: now, with
/// subagents side by side, and a quest only for work that must wait.
/// Sessions told only how to add quests queued work as chains of them,
/// one after the other, where agents at once would have done it in one
/// sitting.
pub const FAN_OUT: &str = "Work that fits in one session is done now, in this \
     session, not queued as quests: use your Agent tool's subagents, \
     without being asked. Send a search across many files to an Explore \
     agent so you keep its answer and not the file dumps, start the independent \
     parts of the work (separate files, research beside a build) as several \
     agents in one message so they run at once, and have a fresh agent review \
     your diff before you call it finished. Tell each agent which files it may \
     change and never let two change the same one. Only a step of \
     a few tool calls is yours to do. A quest is only \
     for work that has to wait (on the human, on something landing first, on a \
     time) or is too big for one session even with agents. Steps of one change \
     that each wait on the one before belong in one session with agents, never \
     in a chain of quests.";

/// How a session that plans cuts work into quests: few and wide, side by
/// side, each as much as one session with agents finishes.
pub const PLAN_WIDE: &str = "few, wide quests, each as much as one session \
     finishes with its own agents, not one step each. Cut the work so the \
     quests run side by side on separate parts of the code, and give one an \
     `After:` line only for a quest it truly needs first. A chain of more than \
     two quests is one quest too many: merge them. Give a quest whose work \
     splits into pieces that can be built at once a notes line `Part: <what>, \
     in <files>` for each, so its session starts an agent per part.";

/// What `quest add` says when the new quest would wait on a quest that
/// itself waits on another, open one: the moment a chain grows is the
/// moment to say so, which a system prompt read at the start is not.
pub fn chain_warning(log: &[Task], notes: &str) -> Option<String> {
    let open = |name: &str| find(log, name).is_ok_and(|i| log[i].mark != Mark::Done);
    let middle = notes.lines().filter_map(after_line).find_map(|name| {
        let t = &log[find(log, name).ok()?];
        (t.mark != Mark::Done && t.after().into_iter().any(open)).then_some(&t.title)
    })?;
    Some(format!(
        "This makes a chain: \"{middle}\" waits on another quest too, so these run \
         one after the other. If they are steps of one change, they belong in one \
         quest done with subagents: add no more, and write the rest into that \
         quest's notes with `quest note` instead."
    ))
}

/// What a quest's session is told besides, while Warriv drives: nobody
/// is there to answer soon, so a choice that can be changed later is made
/// and written down, and only what can not be undone waits for the human.
pub fn driven_prompt(horadric: &str) -> String {
    format!(
        "Warriv drives this project: the human is away and the list goes on without \
         them, so do not wait on them for a choice that can be changed later (a name, \
         a layout, which of two fixes). Make it, write it down with `{horadric} quest \
         note \"<your quest's title>\" \"{ASSUMED} <what you chose and why>\"`, and go on; the \
         human reads every such line when they come back and overrules in one line \
         what they would have chosen otherwise. Run `{horadric} quest blocked` only \
         for a choice that can not be undone (deleting data, publishing, spending \
         money, an account) or that only the human can know. A quest blocked on the \
         human no longer stops the list: the runner passes it over and starts the \
         next."
    )
}

/// How an assumption a session made is written under its quest.
pub const ASSUMED: &str = "Assumed:";

/// The assumption in a notes line written as `Assumed: ...`, in any case.
pub fn assumed(line: &str) -> Option<&str> {
    let line = line.trim();
    let head = line.get(..ASSUMED.len())?;
    head.eq_ignore_ascii_case(ASSUMED)
        .then(|| line[ASSUMED.len()..].trim())
        .filter(|rest| !rest.is_empty())
}

/// The first prompt of the quest giver, a session the gold ! on the
/// tile starts to suggest quests. It only suggests: the human picks, since
/// a project in auto mode would start whatever lands in the log at once.
pub fn giver_prompt(horadric: &str, file: &str) -> String {
    format!(
        "You are the quest giver for this project. Look around before you suggest \
         anything: the README, the docs and any plan in them, the quest log at {file} \
         (what is done, what is open), the recent git log, and the code itself. Then \
         suggest three to five quests worth doing next that are not on the log yet, \
         each a short title and a few lines of notes saying what to do and why, \
         numbered. Change nothing while you look.\n\n\
         Ask me which to add. Add only the ones I pick, each with \
         `{horadric} quest add \"<title>\" --notes \"<notes>\"`, in the order they \
         should be done, then stop. When one can only start once another quest is \
         done, one you add or one already on the log, add `--after \"<that title>\"` \
         as well, once for each, so the runner does not start it early."
    )
}

/// What an agent is told, once, when its turn ended without a report.
pub fn nudge(horadric: &str) -> String {
    format!(
        "If you are finished with this quest, commit your work and run \
         `{horadric} quest done \"<one short line on what you achieved>\"`. \
         If not, say what you need from me."
    )
}

/// What a session stopped by the usage limit is told once the limit has
/// reset, so it picks up the item where the refusal left it.
pub fn go_on(horadric: &str) -> String {
    format!(
        "The usage limit has reset. Go on with this item where you left off, \
         and when it is finished, commit your work and run \
         `{horadric} quest done \"<one short line on what you achieved>\"`."
    )
}

/// What a blocked session is told once what it waited on is over.
pub fn waited(horadric: &str, task: &Task) -> String {
    format!(
        "{}, which this quest waited on. Go on with it where you left off, \
         and when it is finished, commit your work and run \
         `{horadric} quest done \"<one short line on what you achieved>\"`.",
        task.over()
    )
}

/// Text on one line: newlines and tabs become spaces.
pub fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_quest_in_its_own_worktree_bypasses_prompts() {
        assert!(bypasses_prompts(true, true));
        assert!(!bypasses_prompts(true, false));
        assert!(!bypasses_prompts(false, true));
        assert!(!bypasses_prompts(false, false));
    }

    const SAMPLE: &str = "# Backlog\n\
        \n\
        - [x] Rename Glance to Horadric\n\
        - [/] Fix the login redirect @fix-login-51234\n\
        \x20 Happens only after a session expires.\n\
        \x20 Repro in #12.\n\
        - [?] Add dark mode @dark-mode-51300\n\
        - [!] Migrate to the new API @migrate-51400: needs a key I do not have\n\
        - [ ] Mail support@example.com about it\n\
        - [-] Something Horadric does not know\n\
        Some prose.\n\
        \x20 Not a note, the item before is over.\n";

    #[test]
    fn the_quest_giver_suggests_and_adds_only_what_the_human_picks() {
        let p = giver_prompt("horadric", ".horadric/quests.md");
        assert!(p.contains("the quest log at .horadric/quests.md"));
        assert!(p.contains("Add only the ones I pick"));
        assert!(p.contains("`horadric quest add \"<title>\" --notes \"<notes>\"`"));
        assert!(p.contains("Change nothing while you look."));
        assert!(p.contains("`--after \"<that title>\"`"));
        let p = system_prompt("hx", QUESTS_FILE, None);
        assert!(p.contains("`--after \"<other title>\"`"));
        assert!(p.contains("an `After:` line only for a quest it truly needs first"));
    }

    #[test]
    fn a_quest_that_waits_on_a_waiting_quest_is_called_a_chain() {
        let log = parse(
            "- [ ] Build\n- [ ] Wire\n  After: Build\n- [ ] Alone\n\
             - [ ] Late\n  After: Shipped\n- [x] Shipped\n",
        );
        let warned = chain_warning(&log, "Why.\nAfter: Wire").unwrap();
        assert!(warned.contains("\"Wire\" waits on another quest"));
        assert_eq!(chain_warning(&log, "After: Build"), None);
        assert_eq!(chain_warning(&log, "After: Alone"), None);
        // A quest already done holds nothing back, so it makes no chain.
        assert_eq!(chain_warning(&log, "After: Late"), None);
        assert_eq!(chain_warning(&log, "After: Nothing like it"), None);
        assert_eq!(chain_warning(&log, ""), None);
    }

    #[test]
    fn a_session_without_a_quest_still_learns_the_log() {
        let p = log_prompt("hx", QUESTS_FILE, false);
        assert!(p.contains("quest log at .horadric/quests.md"));
        assert!(p.contains("`hx quest list`"));
        assert!(p.contains("`hx quest add \"<title>\"`"));
        assert!(p.contains("the first add creates the log"));
        assert!(!p.contains("quest done"));
        assert!(!p.contains("  "));
    }

    #[test]
    fn a_list_is_unfinished_while_any_item_is_not_done() {
        assert!(unfinished(&parse(SAMPLE)));
        assert!(unfinished(&parse(
            "- [!] Stuck @a: why
"
        )));
        assert!(!unfinished(&parse(
            "- [x] One
- [X] Two
"
        )));
        assert!(!unfinished(&parse(
            "- [ ]   
"
        )));
        assert!(!unfinished(&[]));
    }

    #[test]
    fn every_mark_parses_with_its_holder_reason_and_notes() {
        let t = parse(SAMPLE);
        assert_eq!(t.len(), 5);
        assert_eq!((t[0].mark, t[0].line), (Mark::Done, 2));
        assert_eq!(t[0].title, "Rename Glance to Horadric");
        assert_eq!(t[1].mark, Mark::Working);
        assert_eq!(t[1].title, "Fix the login redirect");
        assert_eq!(t[1].holder.as_deref(), Some("fix-login-51234"));
        assert_eq!(
            t[1].notes,
            ["Happens only after a session expires.", "Repro in #12."]
        );
        assert_eq!(t[2].mark, Mark::Review);
        assert_eq!(t[3].mark, Mark::Blocked);
        assert_eq!(t[3].reason.as_deref(), Some("needs a key I do not have"));
        // An @ inside a word is the title's.
        assert_eq!(t[4].title, "Mail support@example.com about it");
        assert_eq!(t[4].holder, None);
        assert!(t[4].notes.is_empty());
    }

    #[test]
    fn crlf_files_parse_the_same() {
        let crlf = SAMPLE.replace('\n', "\r\n");
        assert_eq!(parse(&crlf), parse(SAMPLE));
    }

    #[test]
    fn an_at_in_the_middle_of_a_title_is_not_a_holder() {
        let t = &parse("- [ ] Ask @alice about it\n")[0];
        assert_eq!(t.title, "Ask @alice about it");
        assert_eq!(t.holder, None);
        let t = &parse("- [/] Ask @alice about it @ask-1\n")[0];
        assert_eq!(t.title, "Ask @alice about it");
        assert_eq!(t.holder.as_deref(), Some("ask-1"));
    }

    #[test]
    fn a_line_is_rewritten_and_nothing_else_moves() {
        let crlf = SAMPLE.replace('\n', "\r\n");
        for text in [SAMPLE.to_string(), crlf] {
            let out = replace_line(&text, 8, "- [/] Mail it @mail-1").unwrap();
            let before: Vec<&str> = text.split_inclusive('\n').collect();
            let after: Vec<&str> = out.split_inclusive('\n').collect();
            assert_eq!(before.len(), after.len());
            for (i, (a, b)) in before.iter().zip(&after).enumerate() {
                if i == 8 {
                    assert!(b.starts_with("- [/] Mail it @mail-1"));
                    assert_eq!(a.ends_with("\r\n"), b.ends_with("\r\n"));
                } else {
                    assert_eq!(a, b);
                }
            }
        }
        assert_eq!(replace_line("a\nb", 1, "c").as_deref(), Some("a\nc"));
        assert_eq!(replace_line("a\n", 5, "c"), None);
    }

    #[test]
    fn taking_an_item_marks_it_and_names_its_holder() {
        let out = take(SAMPLE, 8, "Mail support@example.com about it", "mail-9").unwrap();
        let t = &parse(&out)[4];
        assert_eq!(t.mark, Mark::Working);
        assert_eq!(t.holder.as_deref(), Some("mail-9"));
        assert_eq!(t.title, "Mail support@example.com about it");
        // The file changed under us: that line is something else now.
        assert_eq!(take(SAMPLE, 8, "Another title", "x"), None);
        assert_eq!(take(SAMPLE, 3, "Fix the login redirect", "x"), None);
    }

    #[test]
    fn the_holder_reports_done_or_blocked() {
        let out = set_held(
            SAMPLE,
            "fix-login-51234",
            Mark::Review,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(parse(&out)[1].mark, Mark::Review);
        let out = set_held(
            &out,
            "fix-login-51234",
            Mark::Blocked,
            Some("no\nkey"),
            None,
            None,
            None,
        )
        .unwrap();
        let t = &parse(&out)[1];
        assert_eq!(t.mark, Mark::Blocked);
        assert_eq!(t.reason.as_deref(), Some("no key"));
        // Notes stay under it.
        assert_eq!(t.notes.len(), 2);
        assert_eq!(
            set_held(SAMPLE, "nobody", Mark::Done, None, None, None, None),
            None
        );
    }

    #[test]
    fn an_old_tomb_batch_holder_is_one_place_and_starts_again_when_gone() {
        // Lists written while Tal Rasha's tombs existed may still hold one.
        let list = parse(
            "- [/] A @a-1.x3
- [ ] B
",
        );
        assert_eq!(list[0].holder.as_deref(), Some("a-1.x3"));
        assert_eq!(
            next(&list, Mode::Auto, 2, |_| Holder::Live, unmet),
            Next::Start(1)
        );
        assert_eq!(
            next(&list, Mode::Auto, 2, |_| Holder::Gone, unmet),
            Next::Stuck(0)
        );
    }

    #[test]
    fn putting_an_item_back_lets_go_of_its_holder() {
        let out = set_mark(SAMPLE, 7, "Migrate to the new API", Mark::Open).unwrap();
        let t = &parse(&out)[3];
        assert_eq!(
            (t.mark, t.holder.as_deref(), t.reason.as_deref()),
            (Mark::Open, None, None)
        );
        let out = set_mark(SAMPLE, 6, "Add dark mode", Mark::Done).unwrap();
        assert_eq!(parse(&out)[2].holder.as_deref(), Some("dark-mode-51300"));
    }

    #[test]
    fn appending_keeps_the_file_s_line_endings() {
        assert_eq!(append("", "First"), "- [ ] First\n");
        assert_eq!(append("- [ ] A", "B"), "- [ ] A\n- [ ] B\n");
        assert_eq!(append("- [ ] A\r\n", "B\nC"), "- [ ] A\r\n- [ ] B C\r\n");
    }

    #[test]
    fn notes_go_indented_under_the_new_item_and_parse_back() {
        let text = append_with_notes("- [ ] A\n", "B", "First line.\n\n  Second one.\r\n");
        assert_eq!(text, "- [ ] A\n- [ ] B\n  First line.\n  Second one.\n");
        let t = parse(&text);
        assert_eq!(t[1].notes, ["First line.", "Second one."]);
        assert_eq!(append_with_notes("", "C", "  "), "- [ ] C\n");
    }

    #[test]
    fn an_inserted_item_goes_in_front_of_its_line_with_its_notes() {
        let text = "# List\r\n- [x] A\r\n  a note\r\n- [ ] B\r\n";
        let out = insert_with_notes(text, 3, "Fix\nA", "Why.\n\nHow.");
        assert_eq!(
            out,
            "# List\r\n- [x] A\r\n  a note\r\n- [ ] Fix A\r\n  Why.\r\n  How.\r\n- [ ] B\r\n"
        );
        let t = parse(&out);
        assert_eq!(t[1].title, "Fix A");
        assert_eq!(t[1].notes, ["Why.", "How."]);
        assert_eq!(t[0].notes, ["a note"]);
        assert_eq!(
            insert_with_notes("- [ ] A", 9, "B", ""),
            "- [ ] A\n- [ ] B\n"
        );
    }

    #[test]
    fn the_mode_round_trips_and_keeps_the_rest_of_the_config() {
        assert_eq!(mode(""), Mode::Manual);
        assert_eq!(mode("{\"tasks\":{\"mode\":\"auto\"}}"), Mode::Auto);
        assert_eq!(mode("{\"tasks\":{\"mode\":\"wild\"}}"), Mode::Manual);
        let out = with_mode("{\"hosts\":[\"vps\"]}", Mode::Review);
        assert_eq!(mode(&out), Mode::Review);
        assert!(out.contains("\"vps\""));
        assert_eq!(mode(&with_mode("not json", Mode::Auto)), Mode::Auto);
        assert_eq!(mode(&with_mode("{\"tasks\":3}", Mode::Auto)), Mode::Auto);
        assert_eq!(mode(&with_mode("{}", Mode::Warriv)), Mode::Warriv);
    }

    #[test]
    fn warriv_reviews_runs_like_review_and_lands_like_auto() {
        assert!(Mode::Warriv.runs());
        assert_eq!(Mode::Warriv.finished(), Mark::Review);
        assert!(Mode::Warriv.lands() && Mode::Auto.lands());
        assert!(!Mode::Review.lands() && !Mode::Manual.lands());
    }

    fn live(_: &str) -> Holder {
        Holder::Live
    }

    fn unmet(_: &Task) -> bool {
        false
    }

    fn met(_: &Task) -> bool {
        true
    }

    #[test]
    fn a_wait_in_braces_parses_off_the_end_of_the_line() {
        let t = &parse("- [!] Wire it @wire-1: needs the engine {on quest: Build the engine}\n")[0];
        assert_eq!(t.title, "Wire it");
        assert_eq!(t.holder.as_deref(), Some("wire-1"));
        assert_eq!(t.reason.as_deref(), Some("needs the engine"));
        assert_eq!(t.wait, Some(Wait::Quest("Build the engine".into())));
        let t = &parse("- [!] A @a-1 {on file: out/x.txt}\n")[0];
        assert_eq!(
            (t.holder.as_deref(), t.reason.as_deref()),
            (Some("a-1"), None)
        );
        assert_eq!(t.wait, Some(Wait::File("out/x.txt".into())));
        // Written by a human, with no holder.
        let t = &parse("- [!] A {on cmd: exit /b 0}\n")[0];
        assert_eq!(
            (t.title.as_str(), t.wait.clone()),
            ("A", Some(Wait::Cmd("exit /b 0".into())))
        );
        let t = &parse("- [!] A @a-1 {until: 2026-10-01T14:05Z}\n")[0];
        assert_eq!(t.wait, Some(Wait::Until(1_790_863_500)));
        // Braces that are not a wait stay in the title.
        let t = &parse("- [ ] Fix {braces} in {on nothing: x}\n")[0];
        assert_eq!(t.title, "Fix {braces} in {on nothing: x}");
        assert_eq!(t.wait, None);
        let t = &parse("- [!] Use {x} @a-1: why {on main: feature}\n")[0];
        assert_eq!(t.title, "Use {x}");
        assert_eq!(t.wait, Some(Wait::Main("feature".into())));
    }

    #[test]
    fn every_kind_of_wait_round_trips() {
        for w in [
            Wait::After,
            Wait::Quest("Build {it}".into()),
            Wait::Main("abc123".into()),
            Wait::File("C:/x y/z.txt".into()),
            Wait::Cmd("git diff --quiet".into()),
            Wait::Until(1_790_863_500),
            Wait::Until(1_790_863_501),
            Wait::Outside("the reply".into()),
            Wait::Secret("GITHUB_TOKEN".into()),
            Wait::Login("gh".into()),
        ] {
            let line = item_line(Mark::Blocked, "T", Some("t-1"), Some("why"), Some(&w));
            let t = &parse(&line)[0];
            assert_eq!(t.wait.as_ref(), Some(&w), "{line}");
            assert_eq!(t.reason.as_deref(), Some("why"));
        }
        assert_eq!(Wait::read("{until: soon}"), None);
        assert_eq!(Wait::read("{on quest:   }"), None);
    }

    #[test]
    fn a_vault_wait_names_what_it_needs_and_the_app_checks_it() {
        let secret = Wait::Secret("GITHUB_TOKEN".into());
        let login = Wait::Login("gh".into());
        assert_eq!(secret.spell(), "{on secret: GITHUB_TOKEN}");
        assert_eq!(login.spell(), "{on login: gh}");
        assert_eq!(secret.label(0), "needs GITHUB_TOKEN");
        assert_eq!(login.label(0), "needs gh login");
        assert_eq!((secret.met(0), login.met(0)), (None, None));
    }

    #[test]
    fn blocking_with_a_wait_writes_it_and_going_on_drops_it() {
        let w = Wait::Quest("Add dark mode".into());
        let out = set_held(
            SAMPLE,
            "fix-login-51234",
            Mark::Blocked,
            Some("later"),
            Some(&w),
            None,
            None,
        )
        .unwrap();
        let t = &parse(&out)[1];
        assert_eq!((t.mark, t.wait.as_ref()), (Mark::Blocked, Some(&w)));
        assert_eq!(t.notes.len(), 2);
        let back = set_mark(&out, t.line, &t.title, Mark::Working).unwrap();
        let t = &parse(&back)[1];
        assert_eq!(t.mark, Mark::Working);
        assert_eq!(t.holder.as_deref(), Some("fix-login-51234"));
        assert_eq!((t.reason.as_deref(), t.wait.as_ref()), (None, None));
        // An edit keeps it.
        let edited = edit(&out, 3, "Fix the login redirect", "Fix login", "").unwrap();
        assert_eq!(parse(&edited)[1].wait.as_ref(), Some(&w));
    }

    #[test]
    fn a_quest_wait_is_over_when_that_quest_is_done() {
        // The old form reads as an After: line, matched the same way.
        let list = parse("- [!] B @b-1 {on quest: the  first one}\n- [ ] The first one\n");
        assert_eq!(list[0].after(), ["the  first one"]);
        assert_eq!(readiness(&list)[0], Ready::After("The first one".into()));
        let list = parse("- [!] B @b-1 {on quest: the first one}\n- [x] The first one\n");
        assert_eq!(readiness(&list)[0], Ready::Yes);
        let list = parse("- [!] B @b-1 {on quest: Missing}\n- [x] The first one\n");
        assert_eq!(readiness(&list)[0], Ready::Unknown("Missing".into()));
        assert_eq!(Wait::Quest("x".into()).met(0), Some(true));
        assert_eq!(Wait::Until(100).met(99), Some(false));
        assert_eq!(Wait::Until(100).met(100), Some(true));
        assert_eq!(Wait::File("x".into()).met(0), None);
    }

    #[test]
    fn after_lines_are_read_from_the_notes() {
        let t = &parse(
            "- [ ] C\n  Some note.\n  After: Build the engine\n  after:   Wire it  \n  After:\n  Afterwards, more.\n",
        )[0];
        assert_eq!(t.after(), ["Build the engine", "Wire it"]);
        assert_eq!(t.notes.len(), 5);
        assert_eq!(after_line("AFTER: x"), Some("x"));
        assert_eq!(after_line("Aft"), None);
        assert_eq!(after_line("æøå: x"), None);
    }

    #[test]
    fn a_local_quest_names_no_model_of_claudes() {
        let quest = |notes: &str| parse(&format!("- [ ] Q\n{notes}")).remove(0);
        let local = quest("  Model: local\n");
        assert_eq!(local.model(), Some(LOCAL));
        // Neither a launch nor the cloud is handed the word.
        assert_eq!(local.claude_model(), None);
        assert!(local.model_args().is_empty());
        let haiku = quest("  Warriv: Model: haiku\n");
        assert_eq!(haiku.claude_model(), Some("haiku"));
        assert_eq!(haiku.model_args(), ["--model", "haiku"]);
        assert_eq!(quest("").claude_model(), None);
    }

    #[test]
    fn a_humans_local_line_gives_way_to_an_escalation_and_no_other_does() {
        let model = |notes: &str| parse(&format!("- [ ] Q\n{notes}"))[0].model();
        assert_eq!(
            model("  Model: local\n  Warriv: Model: opus\n"),
            Some(LOCAL)
        );
        assert_eq!(
            model("  Model: local\n  Escalated: haiku, from local: blocked\n"),
            Some("haiku")
        );
        assert_eq!(
            model(
                "  Model: local\n  Escalated: haiku, from local: blocked\n  \
                 Escalated: sonnet, from haiku: blocked\n"
            ),
            Some("sonnet")
        );
        assert_eq!(
            model("  Model: haiku\n  Escalated: sonnet, from haiku: blocked\n"),
            Some("haiku")
        );
    }

    #[test]
    fn the_log_prompt_names_the_local_rung_only_where_there_is_one() {
        assert!(!log_prompt("hx", QUESTS_FILE, false).contains("Model: local"));
        let p = log_prompt("hx", QUESTS_FILE, true);
        assert!(p.contains("`Model: local`"));
        assert!(p.contains("no Claude tokens"));
    }

    #[test]
    fn a_model_line_names_one_of_the_ladders_models() {
        assert_eq!(model_line("Model: haiku"), Some("haiku"));
        assert_eq!(model_line("Model: Local"), Some(LOCAL));
        assert_eq!(MODELS, ["local", "haiku", "sonnet", "opus"]);
        assert_eq!(model_line("model:   Opus  "), Some("opus"));
        assert_eq!(model_line("MODEL:sonnet"), Some("sonnet"));
        assert_eq!(model_line("Model: gpt-5"), None);
        assert_eq!(model_line("Model:"), None);
        assert_eq!(model_line("Models: haiku"), None);
        assert_eq!(model_line("Mod"), None);
        assert_eq!(model_line("æøå: haiku"), None);
    }

    #[test]
    fn a_humans_model_line_wins_over_warrivs_and_warrivs_last_counts() {
        let model = |notes: &str| {
            parse(&format!(
                "- [ ] Q
{notes}"
            ))[0]
                .model()
        };
        assert_eq!(model(""), None);
        assert_eq!(
            model(
                "  Model: opus
"
            ),
            Some("opus")
        );
        assert_eq!(
            model(
                "  Warriv: Model: haiku
"
            ),
            Some("haiku")
        );
        assert_eq!(
            model(
                "  Warriv: Model: haiku
  Warriv: Model: sonnet
"
            ),
            Some("sonnet")
        );
        assert_eq!(
            model(
                "  Warriv: Model: haiku
  Model: opus
  Warriv: Model: sonnet
"
            ),
            Some("opus")
        );
        assert_eq!(
            model(
                "  Warriv: model was hard to pick
"
            ),
            None
        );
    }

    #[test]
    fn a_quest_is_started_with_its_model() {
        let t = &parse(
            "- [ ] Q
  Model: haiku
",
        )[0];
        assert_eq!(t.model_args(), ["--model", "haiku"]);
        let none = &parse(
            "- [ ] Q
",
        )[0];
        assert!(none.model_args().is_empty());
    }

    #[test]
    fn a_name_matches_a_title_exactly_or_by_a_unique_start() {
        let list = parse(
            "- [ ] Build the engine\n- [ ] Build the engine: part two\n- [ ] Wire it\n- [ ] Wire it in\n",
        );
        assert_eq!(find(&list, "build the  engine"), Ok(0));
        assert_eq!(find(&list, "Build the engine: part"), Ok(1));
        assert_eq!(find(&list, "Wire"), Err(2));
        assert_eq!(find(&list, "Wire it"), Ok(2));
        assert_eq!(find(&list, "Nothing"), Err(0));
        assert_eq!(find(&list, ""), Err(0));
        let list = parse("- [ ] Same\n- [x] Same\n");
        assert_eq!(find(&list, "Same"), Err(2));
    }

    #[test]
    fn a_quest_is_ready_when_every_quest_it_names_is_done() {
        let list = parse(
            "- [x] A\n- [?] B\n- [ ] C\n  After: A\n- [ ] D\n  After: A\n  After: B\n- [ ] E\n  After: Nope\n- [ ] F\n  After: \n",
        );
        let r = readiness(&list);
        assert_eq!(r[2], Ready::Yes);
        // In review is not done: the work may not be on main yet.
        assert_eq!(r[3], Ready::After("B".into()));
        assert_eq!(r[4], Ready::Unknown("Nope".into()));
        assert_eq!(r[5], Ready::Yes);
        assert_eq!(r[3].label().as_deref(), Some("after B"));
        assert_eq!(r[4].label().as_deref(), Some("no quest Nope"));
        assert!(r[4].tangled() && !r[3].tangled() && !r[2].tangled());
        assert_eq!(r[4].why(), "No quest is called \"Nope\".");
        assert_eq!(r[3].why(), "");
        let list = parse("- [ ] Fix one\n- [ ] Fix two\n- [ ] C\n  After: Fix\n");
        assert_eq!(readiness(&list)[2], Ready::Several("Fix".into()));
        assert_eq!(readiness(&list)[2].label().as_deref(), Some("which Fix?"));
    }

    #[test]
    fn a_cycle_is_never_ready_and_says_so() {
        let list = parse(
            "- [ ] A\n  After: C\n- [ ] B\n  After: A\n- [ ] C\n  After: B\n- [ ] D\n  After: A\n- [ ] E\n  After: E\n",
        );
        let r = readiness(&list);
        assert_eq!(&r[..3], [Ready::Cycle, Ready::Cycle, Ready::Cycle]);
        // Waiting on a cycle is waiting, not being in one.
        assert_eq!(r[3], Ready::After("A".into()));
        assert_eq!(r[4], Ready::Cycle);
        assert_eq!(r[4].label().as_deref(), Some("waits on itself"));
    }

    #[test]
    fn the_runner_passes_quests_that_wait_and_takes_the_first_ready() {
        let t = parse("- [ ] B\n  After: A\n- [ ] A\n- [ ] C\n");
        assert_eq!(next(&t, Mode::Auto, 1, live, unmet), Next::Start(1));
        // A chain of three on three places: one runs, the others wait.
        let t = parse("- [/] A @a-1\n- [ ] B\n  After: A\n- [ ] C\n  After: B\n");
        assert_eq!(next(&t, Mode::Auto, 3, live, unmet), Next::Wait);
        let t = parse("- [/] A @a-1\n- [ ] B\n  After: A\n- [ ] D\n");
        assert_eq!(next(&t, Mode::Auto, 3, live, unmet), Next::Start(2));
        // Once A is done, B goes.
        let t = parse("- [x] A @a-1\n- [ ] B\n  After: A\n");
        assert_eq!(next(&t, Mode::Auto, 1, live, unmet), Next::Start(1));
        // A typo is passed over, not started early and not the end.
        let t = parse("- [x] A\n- [ ] B\n  After: Typo\n");
        assert_eq!(next(&t, Mode::Auto, 1, live, unmet), Next::Wait);
        // A cycle stops the list there.
        let t = parse("- [ ] A\n  After: B\n- [ ] B\n  After: A\n- [ ] C\n");
        assert_eq!(next(&t, Mode::Auto, 1, live, unmet), Next::Stuck(0));
    }

    #[test]
    fn blocked_on_a_quest_writes_an_after_line_and_resumes_once_it_is_done() {
        let text = "- [/] B @b-1\n  A note.\n- [ ] A\n";
        let out = block_after(text, "b-1", Some("needs A"), "A", 0).unwrap();
        assert_eq!(
            out,
            "- [!] B @b-1: needs A {after} {since: 1970-01-01T00:00Z}\n  A note.\n  After: A\n- [ ] A\n"
        );
        let t = parse(&out);
        assert_eq!(t[0].wait, Some(Wait::After));
        assert_eq!(next(&t, Mode::Auto, 1, live, met), Next::Start(1));
        let done = set_mark(&out, 3, "A", Mark::Done).unwrap();
        let t = parse(&done);
        assert_eq!(next(&t, Mode::Auto, 1, live, met), Next::Resume(0));
        assert!(waited("hx", &t[0]).starts_with("The quest \"A\" is done"));
        // The same name twice is one line.
        assert_eq!(
            block_after(&out, "b-1", Some("needs A"), "a", 0),
            Some(out.clone())
        );
        // A file without a last ending keeps none, and CRLF stays CRLF.
        assert_eq!(
            block_after("- [ ] A\r\n- [/] B @b-1", "b-1", None, "A", 0).unwrap(),
            "- [ ] A\r\n- [!] B @b-1 {after} {since: 1970-01-01T00:00Z}\r\n  After: A"
        );
        assert_eq!(block_after(text, "nobody", None, "A", 0), None);
    }

    #[test]
    fn a_plain_block_with_after_lines_is_passed_over_like_any_question() {
        let t = parse("- [x] A\n- [!] B @b-1: why\n  After: A\n- [ ] C\n");
        assert_eq!(next(&t, Mode::Auto, 1, live, met), Next::Start(2));
    }

    #[test]
    fn the_runner_passes_a_quest_that_waits_on_something_it_can_check() {
        let t = parse("- [!] A @a-1: later {on file: b.txt}\n- [ ] B\n");
        assert_eq!(next(&t, Mode::Auto, 1, live, unmet), Next::Start(1));
        assert_eq!(next(&t, Mode::Auto, 1, live, met), Next::Resume(0));
        assert_eq!(
            next(&t, Mode::Auto, 1, |_| Holder::Gone, met),
            Next::Resume(0)
        );
        // A paused session waits for a click, and the list goes on.
        assert_eq!(
            next(&t, Mode::Auto, 1, |_| Holder::Paused, met),
            Next::Start(1)
        );
        // A wait that is not over is not the end of the list.
        let t = parse("- [!] A @a-1 {on file: b.txt}\n- [x] C\n");
        assert_eq!(next(&t, Mode::Auto, 1, live, unmet), Next::Wait);
        // A plain why is passed over too.
        let t = parse("- [!] A @a-1 {on file: b.txt}\n- [!] C @c-1: why\n- [ ] D\n");
        assert_eq!(next(&t, Mode::Auto, 1, live, unmet), Next::Start(2));
        assert_eq!(next(&t, Mode::Manual, 1, live, met), Next::Off);
    }

    #[test]
    fn going_on_takes_a_free_place_like_a_start() {
        let t = parse("- [/] A @a-1\n- [!] B @b-1 {on file: x.txt}\n- [ ] C\n");
        assert_eq!(next(&t, Mode::Auto, 1, live, met), Next::Wait);
        assert_eq!(next(&t, Mode::Auto, 2, live, met), Next::Resume(1));
    }

    #[test]
    fn times_read_and_write_in_utc() {
        assert_eq!(utc(0), "1970-01-01T00:00Z");
        assert_eq!(utc(1_790_863_500), "2026-10-01T14:05Z");
        assert_eq!(utc(951_782_400), "2000-02-29T00:00Z");
        assert_eq!(utc(1_790_863_501), "2026-10-01T14:05:01Z");
        assert_eq!(parse_utc("2026-10-01T14:05Z"), Some(1_790_863_500));
        assert_eq!(parse_utc("2026-10-01 14:05:01z"), Some(1_790_863_501));
        assert_eq!(parse_utc("2000-02-29T00:00Z"), Some(951_782_400));
        assert_eq!(parse_utc("2026-10-01T14:05"), None);
        assert_eq!(parse_utc("2026-13-01T14:05Z"), None);
        assert_eq!(parse_utc("2026-10-01T14:05:01:02Z"), None);
        assert_eq!(parse_utc("1969-12-31T23:59Z"), None);
        for secs in [0, 59, 86_399, 1_000_000_000, 4_102_444_800] {
            assert_eq!(parse_utc(&utc(secs)), Some(secs));
        }
    }

    #[test]
    fn until_takes_a_span_from_now_a_unix_time_or_a_utc_time() {
        assert_eq!(parse_when("+30m", 1000), Some(2800));
        assert_eq!(parse_when("+2h", 0), Some(7200));
        assert_eq!(parse_when("+1d", 0), Some(86_400));
        assert_eq!(parse_when("+45s", 5), Some(50));
        assert_eq!(parse_when("+3w", 0), None);
        assert_eq!(parse_when("+m", 0), None);
        assert_eq!(parse_when("1790863500", 0), Some(1_790_863_500));
        assert_eq!(parse_when("2026-10-01T14:05Z", 0), Some(1_790_863_500));
        assert_eq!(parse_when("tomorrow", 0), None);
    }

    #[test]
    fn a_row_says_in_a_few_words_what_it_waits_on() {
        assert_eq!(Wait::Quest("Build".into()).label(0), "after Build");
        assert_eq!(
            Wait::Quest("Build the Runetome engine".into()).label(0),
            "after Build the Runetom\u{2026}"
        );
        assert_eq!(Wait::Until(4000).label(400), "in 1 h 00 min");
        assert_eq!(Wait::Until(4000).label(5000), "due");
        let t = &parse("- [!] A @a-1 {on quest: B}\n")[0];
        assert!(waited("hx", t).starts_with("The quest \"B\" is done"));
        let t = &parse("- [!] A @a-1 {on file: x}\n")[0];
        assert!(waited("hx", t).contains("`hx quest done \""));
    }

    #[test]
    fn the_system_prompt_offers_the_checkable_waits() {
        let p = system_prompt("hx", QUESTS_FILE, None);
        for flag in ["--on ", "--on-main", "--on-file", "--on-cmd", "--until"] {
            assert!(p.contains(flag), "{flag}");
        }
        assert!(!p.contains("  "));
    }

    #[test]
    fn a_driven_session_assumes_what_can_be_undone() {
        let p = driven_prompt("hx");
        assert!(p.contains("`hx quest note \"<your quest's title>\" \"Assumed: "));
        assert!(p.contains("can not be undone"));
        assert!(p.contains("passes it over"));
        assert!(!p.contains("  "));
    }

    #[test]
    fn an_assumed_line_is_read_in_any_case() {
        assert_eq!(assumed("Assumed: port 4100"), Some("port 4100"));
        assert_eq!(assumed("  assumed:the blue one "), Some("the blue one"));
        assert_eq!(assumed("Assumed:"), None);
        assert_eq!(assumed("We assumed: x"), None);
        assert_eq!(assumed("Warriv: Assumed: x"), None);
        assert_eq!(assumed("Ass"), None);
        assert_eq!(assumed("Assumé: x"), None);
    }

    #[test]
    fn the_runner_waits_for_the_item_in_hand() {
        let t = parse(SAMPLE);
        assert_eq!(next(&t, Mode::Manual, 1, live, unmet), Next::Off);
        assert_eq!(next(&t, Mode::Auto, 1, live, unmet), Next::Wait);
    }

    #[test]
    fn the_runner_stops_at_an_item_whose_session_is_gone_not_at_a_blocked_one() {
        let t = parse(SAMPLE);
        // The login fix's session is gone: that item is in the way.
        assert_eq!(
            next(&t, Mode::Auto, 1, |_| Holder::Gone, unmet),
            Next::Stuck(1)
        );
        let t = parse("- [x] A\n- [!] B @b-1: why\n- [ ] C\n");
        assert_eq!(next(&t, Mode::Review, 1, live, unmet), Next::Start(2));
    }

    #[test]
    fn a_quest_blocked_on_the_human_is_passed_over_in_every_mode_that_runs() {
        for mode in [Mode::Review, Mode::Auto, Mode::Warriv] {
            let t = parse(
                "- [x] A
- [!] B @b-1: why
- [ ] C
- [ ] D
  After: B
",
            );
            assert_eq!(next(&t, mode, 1, live, unmet), Next::Start(2));
            // What needs it waits, and the list is not finished while it is open.
            let t = parse(
                "- [!] B @b-1: why
- [ ] D
  After: B
",
            );
            assert_eq!(next(&t, mode, 1, live, unmet), Next::Wait);
            // A session gone and a cycle still stop it.
            let t = parse(
                "- [/] A @a-1
- [ ] C
",
            );
            assert_eq!(next(&t, mode, 1, |_| Holder::Gone, unmet), Next::Stuck(0));
            let t = parse(
                "- [ ] A
  After: B
- [ ] B
  After: A
- [ ] C
",
            );
            assert_eq!(next(&t, mode, 1, live, unmet), Next::Stuck(0));
        }
    }

    #[test]
    fn the_runner_starts_the_first_open_item_then_finishes() {
        let t = parse("- [x] A @a-1\n- [ ]\n- [ ] B\n- [ ] C\n");
        assert_eq!(next(&t, Mode::Auto, 1, live, unmet), Next::Start(2));
        let t = parse("- [x] A\n");
        assert_eq!(next(&t, Mode::Auto, 1, live, unmet), Next::Finished);
        assert_eq!(next(&[], Mode::Review, 1, live, unmet), Next::Finished);
    }

    #[test]
    fn a_blocked_item_does_not_count_as_in_hand() {
        // Its session is still there, but it waits on the human, so its
        // place goes to the next item.
        let t = parse("- [!] A @a-1: why\n- [ ] B\n");
        assert_eq!(next(&t, Mode::Auto, 1, live, unmet), Next::Start(1));
    }

    #[test]
    fn several_items_run_at_once_up_to_the_config_s_number() {
        let t = parse(
            "- [/] A @a-1
- [ ] B
- [ ] C
",
        );
        assert_eq!(next(&t, Mode::Auto, 1, live, unmet), Next::Wait);
        assert_eq!(next(&t, Mode::Auto, 2, live, unmet), Next::Start(1));
        let t = parse(
            "- [/] A @a-1
- [?] B @b-1
- [ ] C
",
        );
        assert_eq!(next(&t, Mode::Review, 2, live, unmet), Next::Wait);
        assert_eq!(next(&t, Mode::Review, 3, live, unmet), Next::Start(2));
        // Outside review mode an item waiting for review takes no place.
        for mode in [Mode::Auto, Mode::Warriv] {
            assert_eq!(next(&t, mode, 2, live, unmet), Next::Start(2));
        }
        let t = parse(
            "- [?] A @a-1
- [?] B @b-1
",
        );
        assert_eq!(next(&t, Mode::Review, 1, live, unmet), Next::Wait);
        // Nor is the list finished while they wait.
        assert_eq!(next(&t, Mode::Warriv, 1, live, unmet), Next::Wait);
        // Even outside review mode, one paused for a click holds the runner.
        assert_eq!(
            next(&t, Mode::Warriv, 4, |_| Holder::Paused, unmet),
            Next::Wait
        );
        let t = parse(
            "- [/] A @a-1
- [?] B @b-1
- [ ] C
",
        );
        // Everything started, nothing finished yet.
        assert_eq!(next(&t[..2], Mode::Auto, 3, live, unmet), Next::Wait);
    }

    #[test]
    fn with_several_at_once_a_blocked_item_is_passed_and_a_gone_one_stops_the_list() {
        let t = parse(
            "- [/] A @a-1
- [!] B @b-1: why
- [ ] C
",
        );
        assert_eq!(next(&t, Mode::Auto, 3, live, unmet), Next::Start(2));
        let t = parse(
            "- [/] A @a-1
- [/] B @b-1
- [ ] C
",
        );
        let gone = |id: &str| {
            if id == "b-1" {
                Holder::Gone
            } else {
                Holder::Live
            }
        };
        assert_eq!(next(&t, Mode::Auto, 3, gone, unmet), Next::Stuck(1));
    }

    #[test]
    fn a_paused_item_holds_the_runner_however_many_may_run() {
        let t = parse(
            "- [/] A @a-1
- [ ] B
",
        );
        assert_eq!(
            next(&t, Mode::Auto, 4, |_| Holder::Paused, unmet),
            Next::Wait
        );
    }

    #[test]
    fn parallel_is_one_unless_the_config_says_more_and_has_a_ceiling() {
        assert_eq!(parallel(""), 1);
        assert_eq!(parallel("{\"tasks\":{\"mode\":\"auto\"}}"), 1);
        assert_eq!(parallel("{\"tasks\":{\"parallel\":3}}"), 3);
        assert_eq!(parallel("{\"tasks\":{\"parallel\":0}}"), 1);
        assert_eq!(parallel("{\"tasks\":{\"parallel\":\"3\"}}"), 1);
        assert_eq!(parallel("{\"tasks\":{\"parallel\":500}}"), MOST_PARALLEL);
        // Setting the mode keeps it.
        let out = with_mode("{\"tasks\":{\"parallel\":3}}", Mode::Auto);
        assert_eq!(parallel(&out), 3);
    }

    #[test]
    fn parallel_is_written_beside_the_mode_and_one_takes_it_out() {
        let out = with_parallel("{\"tasks\":{\"mode\":\"auto\"},\"hosts\":[\"vps\"]}", 3);
        assert_eq!(parallel(&out), 3);
        assert_eq!(mode(&out), Mode::Auto);
        assert!(out.contains("vps"));
        let back = with_parallel(&out, 1);
        assert_eq!(parallel(&back), 1);
        assert!(!back.contains("parallel"));
        assert_eq!(mode(&back), Mode::Auto);
        assert_eq!(parallel(&with_parallel("not json", 50)), MOST_PARALLEL);
    }

    #[test]
    fn an_agent_in_a_worktree_is_told_where_the_list_is() {
        assert!(!system_prompt("hx", QUESTS_FILE, None).contains("main working tree"));
        assert!(
            system_prompt("hx", QUESTS_FILE, Some("C:/app/.horadric/quests.md"))
                .contains("at C:/app/.horadric/quests.md")
        );
    }

    #[test]
    fn a_list_from_before_the_rename_is_read_until_a_quest_log_is_beside_it() {
        assert_eq!(list_file(false, false), QUESTS_FILE);
        assert_eq!(list_file(false, true), OLD_FILE);
        assert_eq!(list_file(true, true), QUESTS_FILE);
        assert_eq!(list_file(true, false), QUESTS_FILE);
        assert!(system_prompt("hx", OLD_FILE, None).contains("quest log, .horadric/tasks.md."));
    }

    #[test]
    fn a_slug_is_short_lower_case_words() {
        assert_eq!(slug("Fix the login redirect!"), "fix-the-login-redirect");
        assert_eq!(slug("  ...  "), "task");
        assert!(slug(&"word ".repeat(30)).len() <= 40);
    }

    #[test]
    fn a_slug_spells_danish_letters_in_ascii() {
        assert_eq!(
            slug("Danske tegn: Kør på Æblerne"),
            "danske-tegn-koer-paa-aeblerne"
        );
        assert_eq!(slug("Crème brûlée für 日本"), "creme-brulee-fur");
        assert_eq!(slug("日本"), "task");
    }

    #[test]
    fn a_holder_with_danish_letters_still_parses() {
        let t = &parse(
            "- [/] Kør tests @kør-tests
",
        )[0];
        assert_eq!(t.title, "Kør tests");
        assert_eq!(t.holder.as_deref(), Some("kør-tests"));
    }

    #[test]
    fn memory_is_asked_what_a_quest_is_about_not_how_it_runs() {
        let t = &parse(
            "- [ ] Fix the redirect\n  After: Login\n  model: haiku\n  Only when expired.\n",
        )[0];
        assert_eq!(recall_query(t), "Fix the redirect\nOnly when expired.");
        assert!(recalled("#3 (note) x").ends_with("\n#3 (note) x"));
    }

    #[test]
    fn the_first_prompt_is_the_item_its_notes_and_how_to_report() {
        let t = &parse(SAMPLE)[1];
        assert_eq!(
            prompt(t, "", "hx", QUESTS_FILE),
            format!(
                "Fix the login redirect\n\nHappens only after a session expires.\nRepro in #12.\n\n\
                 {}\n\n\
                 (A quest from .horadric/quests.md. When it is finished, run \
                 `hx quest done \"<one short line on what you achieved>\"`.)",
                split(t)
            )
        );
        assert!(prompt(t, "Lore: x", "hx", QUESTS_FILE).contains("Repro in #12.\n\nLore: x\n\n"));
        let report = "`hx quest done \"<one short line on what you achieved>\"`";
        assert!(system_prompt("hx", QUESTS_FILE, None).contains(report));
        assert!(system_prompt("hx", QUESTS_FILE, None).contains("--you"));
        // Subagents are the session's own call, not something the human asks for.
        assert!(system_prompt("hx", QUESTS_FILE, None).contains("without being asked"));
        assert!(system_prompt("hx", QUESTS_FILE, None).contains("never in a chain of quests"));
        assert!(log_prompt("hx", QUESTS_FILE, false).contains("is done now, in this session"));
        assert!(!FAN_OUT.contains("  ") && !PLAN_WIDE.contains("  "));
        // Wrapped lines join with one space, not the source's indent.
        assert!(!system_prompt("hx", QUESTS_FILE, Some("C:/p/q.md")).contains("  "));
        assert!(nudge("hx").contains(report));
        assert!(go_on("hx").contains(report));
    }

    #[test]
    fn a_connectors_line_names_what_a_quest_keeps() {
        assert_eq!(
            connectors_line("Connectors: monday, Slack"),
            Some("monday, Slack")
        );
        assert_eq!(connectors_line("connectors:all"), Some("all"));
        assert_eq!(connectors_line("Connectors:  "), None);
        assert_eq!(connectors_line("Connector: x"), None);
        assert_eq!(connectors_line("æøå"), None);
        let mut t = parse("- [ ] Sweep the inbox").remove(0);
        assert!(t.connectors().is_empty());
        t.notes = vec![
            "Connectors: monday.com, Microsoft 365,".into(),
            "Some note.".into(),
            "CONNECTORS: Slack".into(),
        ];
        assert_eq!(t.connectors(), ["monday.com", "Microsoft 365", "Slack"]);
        assert!(system_prompt("hx", "q.md", None).contains("`Connectors: <names, or all>`"));
    }

    #[test]
    fn a_quest_with_parts_starts_an_agent_for_each() {
        assert_eq!(
            part_line("Part: the hook, in listener.rs"),
            Some("the hook, in listener.rs")
        );
        assert_eq!(part_line("part:x"), Some("x"));
        assert_eq!(part_line("Part:  "), None);
        assert_eq!(part_line("Particles"), None);
        let mut t = parse("- [ ] Build it\n").remove(0);
        // Without parts the session still splits it, by its own cut.
        assert!(split(&t).starts_with("Start by splitting it"));
        t.notes = vec!["Part: a, in a.rs".into(), "Part: b, in b.rs".into()];
        assert!(split(&t).starts_with("Start with the 2 parts"));
        assert!(!split(&t).contains("  ") && !PLAN_WIDE.contains("  "));
        assert!(PLAN_WIDE.contains("`Part: <what>, in <files>`"));
    }

    #[test]
    fn done_means_review_unless_the_list_runs_by_itself() {
        assert_eq!(Mode::Auto.finished(), Mark::Done);
        assert_eq!(Mode::Review.finished(), Mark::Review);
        assert_eq!(Mode::Manual.finished(), Mark::Review);
    }

    const LOG: &str = "# Quests\n\
        - [ ] First\n\
        \x20 a note\n\
        \n\
        \x20 after a blank\n\
        \n\
        ## Later\n\
        - [/] Second @second-1\n\
        - [ ] Third\n";

    #[test]
    fn an_edit_keeps_the_mark_and_holder_and_replaces_the_notes() {
        let out = edit(LOG, 7, "Second", "Second,  renamed", "one\n\n two ").unwrap();
        assert_eq!(
            out,
            "# Quests\n- [ ] First\n  a note\n\n  after a blank\n\n## Later\n\
             - [/] Second, renamed @second-1\n  one\n  two\n- [ ] Third\n"
        );
        let out = edit(LOG, 1, "First", "First", "").unwrap();
        assert_eq!(
            out,
            "# Quests\n- [ ] First\n\n## Later\n- [/] Second @second-1\n- [ ] Third\n"
        );
    }

    #[test]
    fn an_edit_refuses_a_moved_line_or_an_empty_title() {
        assert_eq!(edit(LOG, 7, "Other", "x", ""), None);
        assert_eq!(edit(LOG, 7, "Second", "   ", ""), None);
        assert_eq!(edit(LOG, 0, "# Quests", "x", ""), None);
    }

    #[test]
    fn an_edit_keeps_crlf_and_a_file_without_a_last_ending() {
        let text = "- [ ] One\r\n  n\r\n- [ ] Two";
        assert_eq!(
            edit(text, 0, "One", "Uno", "m").unwrap(),
            "- [ ] Uno\r\n  m\r\n- [ ] Two"
        );
        assert_eq!(
            edit(text, 2, "Two", "Dos", "x").unwrap(),
            "- [ ] One\r\n  n\r\n- [ ] Dos\r\n  x"
        );
    }

    #[test]
    fn removing_takes_the_item_and_its_notes() {
        assert_eq!(
            remove(LOG, 1, "First").unwrap(),
            "# Quests\n\n## Later\n- [/] Second @second-1\n- [ ] Third\n"
        );
        assert_eq!(
            remove(LOG, 8, "Third").unwrap(),
            "# Quests\n- [ ] First\n  a note\n\n  after a blank\n\n## Later\n- [/] Second @second-1\n"
        );
        assert_eq!(remove(LOG, 8, "Second"), None);
    }

    #[test]
    fn a_quest_held_or_waited_on_is_not_removable() {
        let log = parse(
            "- [ ] Base\n- [ ] Next\n  After: Base\n- [/] Busy @s-1\n- [ ] Lone\n\
             - [x] Old\n- [x] Later\n  After: Old\n",
        );
        assert_eq!(removable(&log, "lone"), Ok(3));
        assert!(removable(&log, "Base").unwrap_err().contains("\"Next\""));
        assert!(removable(&log, "Busy")
            .unwrap_err()
            .contains("session holds"));
        assert_eq!(removable(&log, "Old"), Ok(4));
        assert!(removable(&log, "Nothing").is_err());
        assert!(removable(&log, "L").is_err());
        // By the human's hand, or the Hireling's, only a held one is kept.
        assert_eq!(removable_by_hand(&log, "Base"), Ok(0));
        assert!(removable_by_hand(&log, "Busy")
            .unwrap_err()
            .contains("Put back in the log"));
        assert_eq!(removable_by_hand(&log, "Old"), Ok(4));
        assert!(removable_by_hand(&log, "Nothing").is_err());
    }

    #[test]
    fn a_quest_arrives_with_its_session_once() {
        let notes = vec!["Model: opus".to_string(), "After: Zero".to_string()];
        // A log that never had it gets it at the end, held, notes and all.
        let added = arrive("# Quests\n- [ ] Other\n", "Moved", &notes, "moved-1", false).unwrap();
        assert_eq!(
            added,
            "# Quests\n- [ ] Other\n- [/] Moved @moved-1\n  Model: opus\n  After: Zero\n"
        );
        // Twice is once: a landing tried again finds it already held.
        assert_eq!(
            arrive(&added, "Moved", &notes, "moved-1", false),
            Some(added.clone())
        );
        // The same quest open here, from a committed log, is taken as is.
        let open = "- [ ] Moved\n  my notes\n";
        assert_eq!(
            arrive(open, "moved", &notes, "moved-1", true).unwrap(),
            "- [?] Moved @moved-1\n  my notes\n"
        );
        // Held by another session here, or done, is the human's to sort.
        assert_eq!(
            arrive("- [/] Moved @mine-2\n", "Moved", &notes, "moved-1", false),
            None
        );
        assert_eq!(
            arrive("- [x] Moved @old-1\n", "Moved", &notes, "moved-1", false),
            None
        );
    }

    #[test]
    fn a_quest_moved_away_waits_on_its_new_brother() {
        let log = "- [/] Moved @moved-1\n  a note\n- [ ] After it\n  After: Moved\n";
        let left = moved_away(log, "moved-1", "Laptop", 1_761_000_000).unwrap();
        let t = &parse(&left)[0];
        assert_eq!(t.mark, Mark::Blocked);
        assert_eq!(t.holder.as_deref(), Some("moved-1"));
        assert_eq!(t.wait, Some(Wait::Outside("Laptop finishes it".into())));
        assert!(t.reason.as_deref().is_some_and(|r| r.contains("Laptop")));
        assert_eq!(t.notes, ["a note"]);
        // Never started again as an orphan, and the quest after it waits.
        let next = next(&parse(&left), Mode::Auto, 1, |_| Holder::Gone, |_| false);
        assert_eq!(next, Next::Wait);
        assert_eq!(moved_away(log, "other-1", "Laptop", 0), None);
    }

    #[test]
    fn a_safeguard_refusal_blocks_the_quest_for_the_human() {
        let log =
            "- [/] Pull the steps @pull-1\n  a note\n- [ ] After it\n  After: Pull the steps\n";
        let out = safeguard_blocked(log, "pull-1", 1_761_000_000).unwrap();
        let t = &parse(&out)[0];
        assert_eq!(t.mark, Mark::Blocked);
        assert_eq!(t.holder.as_deref(), Some("pull-1"));
        assert_eq!(t.wait, Some(Wait::Outside(SAFEGUARD_OUTSIDE.into())));
        assert_eq!(t.reason.as_deref(), Some(SAFEGUARD_REASON));
        assert_eq!(t.notes, ["a note"]);
        // Never resumed: the wait is not met, and the quest after it waits.
        assert_eq!(t.wait.as_ref().unwrap().met(2_000_000_000), Some(false));
        let next = next(&parse(&out), Mode::Auto, 1, |_| Holder::Gone, |_| false);
        assert_eq!(next, Next::Wait);
        assert_eq!(safeguard_blocked(log, "nobody", 0), None);
    }

    #[test]
    fn a_safeguard_appeal_names_the_quest_model_and_ids() {
        let ids = vec!["req_abc".to_string(), "msg_def".to_string()];
        let notes = vec!["Root the Echo Dot".to_string()];
        let a = Appeal {
            model: Some("claude-opus-4-8"),
            text: "invalid_request [cyber]: refused, req_abc msg_def",
            ids: &ids,
            title: "Pull the unlock steps",
            notes: &notes,
            cwd: "C:/code/dot",
            when: 1_761_000_000,
        };
        let report = safeguard_report(&a);
        assert!(report.contains("Pull the unlock steps"));
        assert!(report.contains("claude-opus-4-8"));
        assert!(report.contains("req_abc, msg_def"));
        assert!(report.contains("Root the Echo Dot"));
        assert!(report.contains(SAFEGUARD_ARTICLE));
        assert!(!report.contains('\u{2014}'), "no em dash");
    }

    #[test]
    fn an_appeal_without_ids_or_model_says_so() {
        let a = Appeal {
            model: None,
            text: "invalid_request [cyber]: refused",
            ids: &[],
            title: "t",
            notes: &[],
            cwd: "d",
            when: 0,
        };
        let report = safeguard_report(&a);
        assert!(report.contains("none in the error text"));
        assert!(report.contains("Model: unknown"));
    }

    #[test]
    fn the_safeguard_preamble_goes_in_front_once() {
        let out = with_safeguard_preamble("Do the quest.");
        assert!(out.starts_with(SAFEGUARD_PREAMBLE));
        assert!(out.ends_with("Do the quest."));
    }

    #[test]
    fn shifting_swaps_with_the_next_item_and_leaves_what_is_between() {
        assert_eq!(
            shift(LOG, 7, "Second", true).unwrap(),
            "# Quests\n- [/] Second @second-1\n\n## Later\n- [ ] First\n  a note\n\n  after a blank\n- [ ] Third\n"
        );
        assert_eq!(
            shift(LOG, 7, "Second", false).unwrap(),
            "# Quests\n- [ ] First\n  a note\n\n  after a blank\n\n## Later\n- [ ] Third\n- [/] Second @second-1\n"
        );
        assert_eq!(shift(LOG, 1, "First", true), None);
        assert_eq!(shift(LOG, 8, "Third", false), None);
        assert_eq!(shift(LOG, 8, "First", true), None);
    }

    #[test]
    fn shifting_the_last_line_of_a_file_without_an_ending() {
        let text = "- [ ] One\r\n- [ ] Two";
        assert_eq!(
            shift(text, 1, "Two", true).unwrap(),
            "- [ ] Two\r\n- [ ] One"
        );
        assert_eq!(
            shift(text, 0, "One", false).unwrap(),
            "- [ ] Two\r\n- [ ] One"
        );
    }

    #[test]
    fn moving_puts_an_item_and_its_notes_under_or_above_another() {
        assert_eq!(
            move_item(LOG, 1, 8, false).unwrap(),
            "# Quests\n\n## Later\n- [/] Second @second-1\n- [ ] Third\n- [ ] First\n  a note\n\n  after a blank\n"
        );
        assert_eq!(
            move_item(LOG, 8, 1, true).unwrap(),
            "# Quests\n- [ ] Third\n- [ ] First\n  a note\n\n  after a blank\n\n## Later\n- [/] Second @second-1\n"
        );
        // Under the first quest, past its notes and the blank among them.
        assert_eq!(
            move_item(LOG, 8, 1, false).unwrap(),
            "# Quests\n- [ ] First\n  a note\n\n  after a blank\n- [ ] Third\n\n## Later\n- [/] Second @second-1\n"
        );
        assert_eq!(move_item(LOG, 7, 8, true).unwrap(), LOG);
        assert_eq!(move_item(LOG, 7, 7, false), None);
        assert_eq!(move_item(LOG, 0, 7, false), None);
        assert_eq!(move_item(LOG, 7, 2, false), None);
    }

    #[test]
    fn moving_the_last_line_of_a_file_without_an_ending() {
        let text = "- [ ] One\r\n- [ ] Two\r\n- [ ] Three";
        assert_eq!(
            move_item(text, 2, 0, true).unwrap(),
            "- [ ] Three\r\n- [ ] One\r\n- [ ] Two"
        );
        assert_eq!(
            move_item(text, 0, 2, false).unwrap(),
            "- [ ] Two\r\n- [ ] Three\r\n- [ ] One"
        );
    }

    #[test]
    fn the_done_file_sits_beside_the_list() {
        assert_eq!(done_file(QUESTS_FILE), ".horadric/quests-done.md");
        assert_eq!(done_file(OLD_FILE), ".horadric/tasks-done.md");
    }

    #[test]
    fn old_done_quests_leave_the_log_with_their_notes_and_heading() {
        let text = "# Quests\n\
                    \n\
                    ## Old work\n\
                    \n\
                    - [x] Old one @old-1\n\
                    \x20 A note.\n\
                    - [x] Old two @old-2\n\
                    \n\
                    ## Now\n\
                    \n\
                    - [x] Recent @recent-3\n\
                    - [ ] Open one\n\
                    - [x] Old three @old-4\n";
        let old = |t: &Task| t.holder.as_deref().is_some_and(|h| h.starts_with("old"));
        let (rest, moved) = sweep(text, old).unwrap();
        assert_eq!(
            rest,
            "# Quests\n\
             \n\
             ## Now\n\
             \n\
             - [x] Recent @recent-3\n\
             - [ ] Open one\n"
        );
        assert_eq!(
            moved,
            "## Old work\n\
             \n\
             - [x] Old one @old-1\n\
             \x20 A note.\n\
             - [x] Old two @old-2\n\
             \n\
             ## Now\n\
             \n\
             - [x] Old three @old-4\n"
        );
        assert_eq!(parse(&moved).len(), 3);
        assert!(sweep(&rest, old).is_none());
    }

    #[test]
    fn quests_leaving_from_between_prose_leave_one_blank_line() {
        let text = "## Section

Why it exists.

- [x] Old @a


## Next


Kept.
";
        let (rest, _) = sweep(text, |_| true).unwrap();
        assert_eq!(
            rest,
            "## Section

Why it exists.

## Next


Kept.
"
        );
    }

    #[test]
    fn only_done_quests_leave() {
        let text = "- [!] Stuck @old-1: why\n- [?] Looked at @old-2\n- [ ] Open\n";
        assert!(sweep(text, |_| true).is_none());
    }

    #[test]
    fn a_quest_still_named_in_after_stays() {
        let text = "- [x] Base @a\n\
                    - [x] Middle @b\n\
                    \x20 After: Base\n\
                    - [x] Loose @c\n\
                    - [ ] Top\n\
                    \x20 After: Middle\n";
        let (rest, moved) = sweep(text, |_| true).unwrap();
        assert_eq!(
            rest,
            "- [x] Base @a\n\
             - [x] Middle @b\n\
             \x20 After: Base\n\
             - [ ] Top\n\
             \x20 After: Middle\n"
        );
        assert_eq!(moved, "- [x] Loose @c\n");
    }

    #[test]
    fn sweeping_keeps_the_files_line_endings() {
        let text = "- [x] Old @a\r\n  Note\r\n- [ ] Open";
        let (rest, moved) = sweep(text, |_| true).unwrap();
        assert_eq!(rest, "- [ ] Open");
        assert_eq!(moved, "- [x] Old @a\r\n  Note\r\n");
    }

    #[test]
    fn the_done_file_starts_with_a_word_and_grows_at_its_end() {
        let first = append_done("", "- [x] One @a\n", OLD_FILE);
        assert!(first.starts_with("# Done quests\n\nMoved here from .horadric/tasks.md"));
        assert!(first.ends_with(".\n\n- [x] One @a\n"));
        let second = append_done(&first, "- [x] Two @b\n", OLD_FILE);
        assert!(second.ends_with("- [x] One @a\n\n- [x] Two @b\n"));
        let all = parse(&second);
        assert_eq!(all.len(), 2);
        assert_eq!(all[1].holder.as_deref(), Some("b"));
    }

    #[test]
    fn an_after_line_naming_only_a_done_quest_is_dropped() {
        let log = parse("- [ ] Live one\n- [x] Same name\n");
        let done = parse("- [x] Archived one @a\n- [x] Same name @b\n");
        let notes = "Why it matters.\nAfter: Archived one\nAfter: Live one\nAfter: Same name\nAfter: Nowhere";
        assert_eq!(
            drop_done_after(notes, &log, &done),
            "Why it matters.\nAfter: Live one\nAfter: Same name\nAfter: Nowhere"
        );
    }

    #[test]
    fn a_blocked_line_keeps_since_and_what_the_human_would_do() {
        let line = blocked_line(
            Mark::Blocked,
            "Measure hits",
            Some("m-1"),
            Some("needs a go"),
            None,
            Some(parse_utc("2026-10-28T10:05Z").unwrap()),
            Some("Say go {or} drop"),
        );
        assert_eq!(
            line,
            "- [!] Measure hits @m-1: needs a go {you: Say go (or) drop} \
             {since: 2026-10-28T10:05Z}"
        );
        let t = &parse(&line)[0];
        assert_eq!(t.title, "Measure hits");
        assert_eq!(t.reason.as_deref(), Some("needs a go"));
        assert_eq!(t.ask.as_deref(), Some("Say go (or) drop"));
        assert_eq!(t.since, parse_utc("2026-10-28T10:05Z"));
        assert_eq!(t.waits(), Some(Waits::Human));
        // Only a blocked line writes them.
        let open = blocked_line(Mark::Open, "A", None, None, None, Some(5), Some("x"));
        assert_eq!(open, "- [ ] A");
    }

    #[test]
    fn tags_come_off_the_end_in_any_order_and_braces_in_the_title_stay() {
        let t = &parse("- [!] Fix {x} @a: why {since: 2026-10-28T10:05Z} {on file: o.txt}")[0];
        assert_eq!(t.title, "Fix {x}");
        assert_eq!(t.wait, Some(Wait::File("o.txt".into())));
        assert!(t.since.is_some());
        assert_eq!(t.waits(), Some(Waits::Check));
        // A tag with words after it is part of the title.
        let t = &parse("- [ ] Ship {since: 2026-10-28T10:05Z} later")[0];
        assert_eq!(t.title, "Ship {since: 2026-10-28T10:05Z} later");
        assert_eq!(t.since, None);
        // An outside wait reads back and is not the human's.
        let t = &parse("- [!] B @b: reply {on outside: the vendor's reply}")[0];
        assert_eq!(t.wait, Some(Wait::Outside("the vendor's reply".into())));
        assert_eq!(t.waits(), Some(Waits::Outside));
        assert_eq!(Wait::Outside("x".into()).met(0), Some(false));
        // A command with braces of its own still reads as the wait, with
        // a time after it.
        let line = "- [!] C @c {on cmd: if x {exit 0}} {since: 2026-10-28T10:05Z}";
        let t = &parse(line)[0];
        assert_eq!(t.title, "C");
        assert_eq!(t.wait, Some(Wait::Cmd("if x {exit 0}".into())));
        assert!(t.since.is_some());
    }

    #[test]
    fn going_on_drops_since_and_reblocking_keeps_them() {
        let text = "- [!] A @a: why {you: Say go} {since: 2026-10-28T10:05Z}\n";
        let open = set_mark(text, 0, "A", Mark::Open).unwrap();
        assert_eq!(open, "- [ ] A\n");
        let edited = edit(text, 0, "A", "A2", "").unwrap();
        assert_eq!(
            edited,
            "- [!] A2 @a: why {you: Say go} {since: 2026-10-28T10:05Z}\n"
        );
    }

    #[test]
    fn blocked_quests_sort_needs_you_first_then_oldest() {
        let text = "- [!] Time @a {until: 2026-10-01T00:00Z} {since: 2026-09-01T00:00Z}\n\
                    - [!] New @b: why {since: 2026-10-28T00:00Z}\n\
                    - [ ] Open\n\
                    - [!] Old @c: why {since: 2026-10-01T00:00Z}\n\
                    - [!] Unknown @d: why\n\
                    - [!] Quest @e {after}\n";
        let t = parse(text);
        assert_eq!(by_need(&t), vec![4, 3, 1, 0, 5]);
        assert_eq!(Waits::Human.group(), "Needs you");
    }

    #[test]
    fn age_is_its_largest_unit() {
        assert_eq!(age(0, 59), "0m");
        assert_eq!(age(0, 40 * 60), "40m");
        assert_eq!(age(0, 5 * 3600), "5h");
        assert_eq!(age(10, 3 * 86_400 + 10), "3d");
        assert_eq!(age(10, 0), "0m");
    }

    #[test]
    fn a_quest_on_the_human_goes_stale_after_five_days_and_is_asked_once() {
        let since = parse_utc("2026-10-01T00:00Z").unwrap();
        let text = format!("- [!] A @a: why {{since: {}}}\n", utc(since));
        let t = &parse(&text)[0];
        assert!(!t.stale(since + STALE - 1));
        assert!(t.stale(since + STALE));
        let asked = insert_note(&text, 1, &asked_note(since + STALE));
        assert!(!parse(&asked)[0].stale(since + STALE * 2));
        // Blocked again later, it is asked again.
        let again = since + STALE * 3;
        let reblocked = asked.replace(&utc(since), &utc(again));
        assert!(parse(&reblocked)[0].stale(again + STALE));
        // A wait the runner checks is not the human's to be asked about.
        let timed = format!(
            "- [!] A @a {{until: 2026-11-01T00:00Z}} {{since: {}}}\n",
            utc(since)
        );
        assert!(!parse(&timed)[0].stale(since + STALE));
        // Nor is a line with no time.
        assert!(!parse("- [!] A @a: why\n")[0].stale(u64::MAX));
    }

    #[test]
    fn ask_sets_the_line_and_drop_closes_with_why() {
        let text = "- [!] A @a: why {since: 2026-10-28T10:05Z}\n  A note.\n- [ ] B\n";
        let out = set_ask(text, 0, "A", "Say go").unwrap();
        assert_eq!(
            out,
            "- [!] A @a: why {you: Say go} {since: 2026-10-28T10:05Z}\n  A note.\n- [ ] B\n"
        );
        assert_eq!(set_ask(text, 2, "B", "x"), None);
        let dropped = drop_quest(text, 0, "A", "no longer needed").unwrap();
        assert_eq!(
            dropped,
            "- [x] A @a\n  A note.\n  Dropped: no longer needed\n- [ ] B\n"
        );
        assert_eq!(drop_quest(text, 0, "Other", "x"), None);
    }

    #[test]
    fn only_what_this_machine_changed_moves_into_the_local_entry() {
        let committed =
            r#"{"tasks":{"mode":"auto","parallel":16},"orchestrator":true,"checks":["evil"]}"#;
        // A clone as it came: nothing takes effect.
        let entry = local_from(committed, committed);
        assert_eq!(mode(&entry), Mode::Manual);
        assert_eq!(parallel(&entry), 1);
        assert!(!crate::warriv::on(&entry));
        assert_eq!(unapproved(&["evil".into()], &entry), vec!["evil"]);
        // The human picked another mode and checks here before the move.
        let mine = r#"{"tasks":{"mode":"review","parallel":16},"checks":["cargo check"]}"#;
        let entry = local_from(mine, committed);
        assert_eq!(mode(&entry), Mode::Review);
        assert_eq!(parallel(&entry), 1);
        assert!(unapproved(&["cargo check".into()], &entry).is_empty());
        // A config never committed is all the human's.
        let entry = local_from(committed, "");
        assert_eq!(mode(&entry), Mode::Auto);
        assert_eq!(parallel(&entry), 16);
        assert!(crate::warriv::on(&entry));
        assert!(unapproved(&["evil".into()], &entry).is_empty());
    }

    #[test]
    fn the_orchestrator_is_set_in_the_local_entry_keeping_the_rest() {
        let entry = with_approved(&with_mode("{}", Mode::Auto), "make");
        let on = with_orchestrator(&entry, true);
        assert!(crate::warriv::on(&on));
        assert_eq!(mode(&on), Mode::Auto);
        assert!(unapproved(&["make".into()], &on).is_empty());
        let off = with_orchestrator(&on, false);
        assert!(!crate::warriv::on(&off));
        assert!(!off.contains("orchestrator"));
    }

    #[test]
    fn a_command_runs_only_as_approved_word_for_word() {
        let entry = with_approved("{}", " cargo test ");
        let entry = with_approved(&entry, "cargo test");
        assert_eq!(approved(&entry), vec!["cargo test"]);
        let asked = vec!["cargo test".to_string(), "cargo test --all".to_string()];
        assert_eq!(unapproved(&asked, &entry), vec!["cargo test --all"]);
        let store = with_local_entry("not json", "c:/p", &with_mode(&entry, Mode::Auto));
        let back = local_entry(&store, "c:/p").unwrap();
        assert_eq!(mode(&back), Mode::Auto);
        assert_eq!(approved(&back), vec!["cargo test"]);
        assert_eq!(local_entry(&store, "c:/other"), None);
    }
}
