//! Sessions on a brother, as this PC sees them: the client's half of
//! Town Portal protocol v3 (`docs/PORTAL.md`). A brother's sessions join
//! the registry under ids of their own, in clusters of their own, and
//! their panes are drawn from the raw output the brother streams. Pure:
//! the link, the grid and the clock are the caller's.
//!
//! Where the key comes from is not this file's business: a phone's
//! pairing ticket now, the key two joined brothers share later. Either
//! way the link is sealed the same and speaks the same messages.

use std::collections::HashMap;
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::agent::Agent;
use crate::bot;
use crate::session::{Phase, Session, WaitReason};

/// What a cluster key of a brother's project starts with. A local key is
/// a folder, so it never does.
const KEY_PREFIX: &str = "brother:";

/// The protocol this client speaks.
pub const VERSION: u64 = 3;

/// The cluster key of `project` on the brother keyed `brother` (see
/// [`OnBrother::id`]). Its own key even for a repository this PC has too:
/// they are two working trees.
pub fn key(brother: &str, project: &str) -> String {
    format!("{KEY_PREFIX}{}/{project}", brother.replace('/', " "))
}

/// The brother and project of a cluster key, None for a local one.
pub fn split_key(key: &str) -> Option<(&str, &str)> {
    key.strip_prefix(KEY_PREFIX)?.split_once('/')
}

/// What a brother's cluster is titled: the project, then where it lives.
pub fn title(brother: &str, project: &str) -> String {
    format!("{project} \u{b7} {brother}")
}

/// The id a brother's session has here. Its own id may be one a local
/// session has too, so the brother's key is part of it.
pub fn local_id(brother: &str, id: &str) -> String {
    format!("{id}@{brother}")
}

/// The id on the brother of a session shown here, given whose it is.
pub fn remote_id<'a>(local: &'a str, brother: &str) -> Option<&'a str> {
    local.strip_suffix(brother)?.strip_suffix('@')
}

/// A pairing link, the ticket a phone trades for its key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ticket {
    pub relay: String,
    pub id: String,
    pub key: String,
    /// Unix seconds it is good until.
    pub until: u64,
    pub name: String,
}

/// Reads `https://.../#r=<relay>&id=<id>&p=<ticket>&x=<until>&n=<name>`.
pub fn ticket(link: &str) -> Option<Ticket> {
    let (_, fragment) = link.split_once('#')?;
    let mut fields: HashMap<&str, String> = HashMap::new();
    for part in fragment.split('&') {
        let (k, v) = part.split_once('=')?;
        fields.insert(k, uri_decode(v)?);
    }
    let field = |k: &str| fields.get(k).cloned().filter(|v| !v.is_empty());
    Some(Ticket {
        relay: field("r")?,
        id: field("id")?,
        key: field("p")?,
        until: field("x")?.parse().ok()?,
        name: field("n").unwrap_or_default(),
    })
}

fn uri_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

/// The key a Linux node goes by here: its name, which `nodes.json` keeps
/// unique, marked so it is never a PC's relay id, and without the `@` and
/// `/` that ids and cluster keys are split at.
pub fn node_key(name: &str) -> String {
    format!("node-{}", name.replace(['@', '/'], "-"))
}

/// The brother a Linux node reached over `ssh` is, by what its hello says
/// of itself: its relay id, when this machine holds that brother under the
/// very key the hello names (`held`, id to public key). Then the node and
/// that brother are one machine, shown once. A hello naming an id held
/// under another key is no one this machine knows.
pub fn folds_into(
    hello: &Value,
    held: &std::collections::BTreeMap<String, String>,
) -> Option<String> {
    let id = hello.get("id")?.as_str()?;
    let key = hello.get("key")?.as_str()?;
    (!key.is_empty() && held.get(id).map(String::as_str) == Some(key)).then(|| id.to_string())
}

/// What brother `peer` lists that is its to show: a session the roster says
/// another brother owns now (taken over or handed on while `peer` was
/// silent, its last list still kept) is shown there and not here too, but
/// one another brother made up under the same id never hides `peer`'s.
/// `relay` says `peer` is a brother of the roster at all; a node reached
/// only over `ssh` is not, and its list stands as it is.
pub fn shown_list(
    list: &[Entry],
    peer: &str,
    roster: &crate::brotherhood::Roster,
    relay: bool,
) -> Vec<Entry> {
    list.iter()
        .filter(|e| !relay || !crate::mesh::shown_elsewhere(roster, &e.id, peer))
        .cloned()
        .collect()
}

/// The names to show for brothers, `(key, name)`, so two that share a name
/// are told apart: each of those gets the start of its key beside it.
pub fn distinct_names(named: &[(String, String)]) -> Vec<(String, String)> {
    named
        .iter()
        .map(|(key, name)| {
            let shared = named.iter().any(|(k, n)| k != key && n == name);
            let shown = if shared {
                let tag: String = key.trim_start_matches("node-").chars().take(4).collect();
                format!("{name} ({tag})")
            } else {
                name.clone()
            };
            (key.clone(), shown)
        })
        .collect()
}

/// The URL a client dials for the PC with this id.
pub fn phone_url(relay: &str, id: &str) -> String {
    format!("{}/phone?id={id}", relay.trim_end_matches('/'))
}

/// One session in a brother's `sessions` list.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub project: String,
    pub phase: Phase,
    pub line: String,
    pub paused: bool,
    /// When it took its phase there, Unix seconds. None from a brother
    /// older than the field.
    pub since: Option<u64>,
    /// The agent it runs, None for a plain shell or another agent's
    /// session, which cannot be handed off. Claude Code from a brother
    /// older than the field.
    pub agent: Option<Agent>,
    /// Whether it has a conversation to carry on, which handing it off
    /// needs. True from a brother older than the field.
    pub talked: bool,
    /// It works in a worktree of its own there, so what it changed is its
    /// own to show on its tile. False from a brother older than the field.
    pub worktree: bool,
}

/// What one message from a brother says.
#[derive(Debug, Clone, PartialEq)]
pub enum Heard {
    /// The answer to hello: its name, whether this PC may type into it,
    /// and the version it speaks.
    Hello {
        name: String,
        control: bool,
        v: u64,
    },
    Sessions(Vec<Entry>),
    /// Its projects, (path, name), in its tiles' order.
    Projects(Vec<(String, String)>),
    Out {
        id: String,
        seq: u64,
        bytes: Vec<u8>,
        reset: bool,
    },
    Size {
        id: String,
        cols: u16,
        rows: u16,
    },
    Started {
        project: String,
        id: String,
    },
    Error {
        id: Option<String>,
        text: String,
    },
    /// What it says it is doing: awake, about to sleep, or leaving.
    State(crate::brotherhood::Said),
    /// Lore this PC lacks for `project`, the repository this PC named in
    /// its own `lore`: packed entries, b64url.
    Entries {
        project: Value,
        b64: String,
    },
    /// What it holds of the lore of `project`, its repository, by
    /// writing brother: said after hello by a node, which links to no one
    /// itself, so this PC sends it what it lacks.
    Lore {
        project: Value,
        have: Value,
    },
    /// Its accounts' limits, see [`crate::usage::usage_message`].
    Usage(Vec<crate::usage::Told>),
    /// It forgot this PC: the key opens nothing any more.
    Unpaired,
    Other,
}

/// Reads one message, opened.
pub fn hear(msg: &Value) -> Heard {
    let text = |k: &str| msg.get(k).and_then(Value::as_str).map(str::to_string);
    let num = |k: &str| msg.get(k).and_then(Value::as_u64);
    match msg.get("t").and_then(Value::as_str) {
        Some("hello") => Heard::Hello {
            name: text("brother").or_else(|| text("pc")).unwrap_or_default(),
            control: msg.get("control").and_then(Value::as_bool).unwrap_or(false),
            v: num("v").unwrap_or(1),
        },
        Some("sessions") => Heard::Sessions(
            msg.get("list")
                .and_then(Value::as_array)
                .map(|l| l.iter().filter_map(entry).collect())
                .unwrap_or_default(),
        ),
        Some("projects") => Heard::Projects(
            msg.get("list")
                .and_then(Value::as_array)
                .map(|l| {
                    l.iter()
                        .filter_map(|p| {
                            let path = p.get("path")?.as_str()?;
                            let name = p.get("name")?.as_str()?;
                            Some((path.to_string(), name.to_string()))
                        })
                        .collect()
                })
                .unwrap_or_default(),
        ),
        Some("out") => match (text("id"), num("seq")) {
            (Some(id), Some(seq)) => Heard::Out {
                id,
                seq,
                bytes: text("b64")
                    .and_then(|b| crate::portal::unb64url(&b))
                    .unwrap_or_default(),
                reset: msg.get("reset").and_then(Value::as_bool).unwrap_or(false),
            },
            _ => Heard::Other,
        },
        Some("size") => match (text("id"), num("cols"), num("rows")) {
            (Some(id), Some(cols), Some(rows)) if cols > 0 && rows > 0 => Heard::Size {
                id,
                cols: cols.min(u16::MAX as u64) as u16,
                rows: rows.min(u16::MAX as u64) as u16,
            },
            _ => Heard::Other,
        },
        Some("started") => match (text("project"), text("id")) {
            (Some(project), Some(id)) => Heard::Started { project, id },
            _ => Heard::Other,
        },
        Some("error") => Heard::Error {
            id: text("id"),
            text: text("text").unwrap_or_default(),
        },
        Some("usage") => Heard::Usage(crate::usage::told(msg)),
        Some("state") => match msg.get("state").cloned().map(serde_json::from_value) {
            Some(Ok(said)) => Heard::State(said),
            _ => Heard::Other,
        },
        Some("entries") => match (msg.get("project"), text("b64")) {
            (Some(project), Some(b64)) if !project.is_null() && !b64.is_empty() => Heard::Entries {
                project: project.clone(),
                b64,
            },
            _ => Heard::Other,
        },
        Some("lore") => match msg.get("project") {
            Some(project) if !project.is_null() => Heard::Lore {
                project: project.clone(),
                have: msg.get("have").cloned().unwrap_or(Value::Null),
            },
            _ => Heard::Other,
        },
        Some("unpaired") => Heard::Unpaired,
        _ => Heard::Other,
    }
}

fn entry(v: &Value) -> Option<Entry> {
    let text = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let id = text("id");
    if id.is_empty() {
        return None;
    }
    let paused = v.get("paused").and_then(Value::as_bool).unwrap_or(false);
    let ask = v
        .get("ask")
        .and_then(|a| a.get("kind"))
        .and_then(Value::as_str);
    let phase = match (paused, text("phase").as_str()) {
        (true, _) => Phase::Paused,
        (_, "working") => Phase::Working,
        (_, "waiting") if ask == Some("permission") => Phase::Waiting(WaitReason::Permission),
        (_, "waiting") => Phase::Waiting(WaitReason::Input),
        (_, "ended") => Phase::Ended,
        _ => Phase::Idle,
    };
    Some(Entry {
        id,
        name: text("name"),
        project: text("project"),
        phase,
        line: text("line"),
        paused,
        since: v.get("since").and_then(Value::as_u64).filter(|s| *s > 0),
        // An older brother may still run another agent's session, which
        // cannot be handed to Claude, so it is taken like a shell's.
        agent: match (
            v.get("shell").and_then(Value::as_bool),
            v.get("agent").and_then(Value::as_str),
        ) {
            (Some(true), _) => None,
            (_, None | Some("claude")) => Some(Agent::Claude),
            _ => None,
        },
        talked: v.get("talked").and_then(Value::as_bool).unwrap_or(true),
        worktree: v.get("worktree").and_then(Value::as_bool).unwrap_or(false),
    })
}

/// Where a brother's session lives, on its tile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnBrother {
    /// The brother, by the key this PC knows it by: a PC's relay id, or a
    /// node's [`node_key`]. Two brothers may share a name, never a key, so
    /// ids and clusters go by this.
    pub id: String,
    /// The brother's name, as shown.
    pub name: String,
    /// The project's name there, which is its cluster.
    pub project: String,
    /// Whether the brother answers now. Out of reach, its tiles keep
    /// their last phase, dimmed.
    pub reach: bool,
    /// The cluster the tile keeps its place in when the session was handed
    /// to this brother from where it was shown before: None for one shown
    /// in the brother's own cluster.
    pub home: Option<String>,
}

impl OnBrother {
    /// The cluster the tile is in.
    pub fn cluster(&self) -> String {
        self.home
            .clone()
            .unwrap_or_else(|| key(&self.id, &self.project))
    }
}

/// A tile that went, kept a while so the same session arriving on
/// another brother takes its place rather than a new one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Left {
    /// Its cluster.
    pub home: String,
    /// Its place in that cluster's order.
    pub slot: Option<usize>,
    pub created: SystemTime,
    /// When it went.
    pub at: SystemTime,
}

/// How long a tile that went holds its place for the session to arrive
/// elsewhere, and how long one that arrived waits for the tile it was to
/// go: a handoff's two lists cross within its own 180 second limit.
pub const LEFT_FOR: Duration = Duration::from_secs(180);

/// The place the session `remote`, new on a brother, takes: that of the
/// tile it had until a moment ago, when one went within [`LEFT_FOR`]. Not
/// by name as well: a handoff renames it (the receiver names it after its
/// folder), and ids are only shared by sessions started in folders of one
/// name in the same second, which then also have to go and come together.
pub fn place_of<'a>(
    left: &'a HashMap<String, Left>,
    remote: &str,
    now: SystemTime,
) -> Option<&'a Left> {
    left.get(remote)
        .filter(|l| now.duration_since(l.at).is_ok_and(|d| d < LEFT_FOR))
}

/// Moves brother's tile `s`, which arrived a moment before the tile it
/// was went, into that tile's place. Nothing for one back in its own
/// brother's cluster.
pub fn take_place(s: &mut Session, left: &Left) {
    let Some(b) = s.brother.as_mut() else {
        return;
    };
    if left.home == key(&b.id, &b.project) || b.home.is_some() {
        return;
    }
    b.home = Some(left.home.clone());
    s.last_line = placed_line(&b.name, &s.last_line);
    s.created = left.created;
}

/// What a tile that kept its place says under its name: where the
/// session runs now, then what it does.
pub fn placed_line(name: &str, line: &str) -> String {
    if line.is_empty() {
        format!("on {name}")
    } else {
        format!("on {name}: {line}")
    }
}

/// The session a brother's entry is, here. `brother` is where it lives,
/// its `home` the place a tile that came from elsewhere keeps. `was` is
/// the tile as it stood, so a phase that did not change keeps its age and
/// its unread mark.
pub fn session(brother: &OnBrother, e: &Entry, was: Option<&Session>, now: SystemTime) -> Session {
    // The brother's clock says when, so a tile keeps its age when this
    // client starts again. Never later than now: the clocks may differ.
    let since = e
        .since
        .map(|secs| (SystemTime::UNIX_EPOCH + Duration::from_secs(secs)).min(now))
        .unwrap_or(now);
    let mut s = was.cloned().unwrap_or_else(|| {
        let mut s = Session::new(local_id(&brother.id, &e.id), e.name.clone(), "");
        s.since = since;
        s.created = since;
        s
    });
    s.name = e.name.clone();
    s.renamed = true;
    s.shell = e.agent.is_none();
    s.prompted = e.talked;
    // A phone hears a finished turn as idle, so done here is idle there.
    let same = s.phase == e.phase || (s.phase == Phase::Done && e.phase == Phase::Idle);
    if !same {
        // A turn that ended there is unread here too, as a local one is.
        s.unseen = e.phase == Phase::Idle && s.phase.mid_turn();
        s.phase = if s.unseen {
            Phase::Done
        } else {
            e.phase.clone()
        };
        s.since = since;
    } else if e.since.is_some() {
        s.since = since;
    }
    let home = was
        .and_then(|w| w.brother.as_ref())
        .and_then(|b| b.home.clone())
        .or_else(|| brother.home.clone())
        // Back where it was first shown, it is the brother's own again.
        .filter(|h| *h != key(&brother.id, &e.project));
    s.last_line = match home {
        Some(_) => placed_line(&brother.name, &e.line),
        None => e.line.clone(),
    };
    s.brother = Some(OnBrother {
        project: e.project.clone(),
        reach: true,
        home,
        ..brother.clone()
    });
    s
}

/// The project folder on the brother a name stands for, when its
/// projects list names one folder so. A name two folders share is not
/// guessed between.
pub fn project_path<'a>(projects: &'a [(String, String)], name: &str) -> Option<&'a str> {
    let mut found = projects.iter().filter(|(_, n)| n == name);
    let first = found.next()?;
    found.next().is_none().then_some(first.0.as_str())
}

/// The client's side of one link: the connection id the brother gave
/// and the count every message after hello carries, so the relay cannot
/// play one back.
#[derive(Debug, Default, Clone)]
pub struct Client {
    s: Option<String>,
    n: u64,
}

impl Client {
    /// The first message on a connection. It starts a new count.
    pub fn hello(&mut self) -> Value {
        self.s = None;
        self.n = 0;
        json!({"t": "hello", "v": VERSION, "kind": "brother"})
    }

    /// Takes the answer to hello's connection id.
    pub fn heard_hello(&mut self, answer: &Value) {
        self.s = answer.get("s").and_then(Value::as_str).map(str::to_string);
    }

    /// Whether hello has been answered on this connection.
    pub fn ready(&self) -> bool {
        self.s.is_some()
    }

    /// `msg` with the connection id and the next count, as every message
    /// after hello must be.
    pub fn stamp(&mut self, mut msg: Value) -> Value {
        if let (Some(s), Some(o)) = (&self.s, msg.as_object_mut()) {
            self.n += 1;
            o.insert("s".into(), json!(s));
            o.insert("n".into(), json!(self.n));
        }
        msg
    }
}

/// How an `out` fits the stream as drawn so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    /// Start a fresh terminal, then draw it.
    Reset,
    /// Draw it.
    Next,
    /// Already drawn: a repeat.
    Old,
    /// Something between was lost: ask for the stream again.
    Gap,
}

/// Where each attached stream has got to, by the brother's session id.
#[derive(Debug, Default, Clone)]
pub struct Streams {
    next: HashMap<String, u64>,
}

impl Streams {
    pub fn fit(&mut self, id: &str, seq: u64, len: usize, reset: bool) -> Fit {
        let end = seq + len as u64;
        if reset {
            self.next.insert(id.to_string(), end);
            return Fit::Reset;
        }
        match self.next.get_mut(id) {
            None => Fit::Gap,
            Some(next) if seq == *next => {
                *next = end;
                Fit::Next
            }
            Some(next) if end <= *next => Fit::Old,
            Some(_) => Fit::Gap,
        }
    }

    /// The stream stopped, or is asked for again from its start.
    pub fn forget(&mut self, id: &str) {
        self.next.remove(id);
    }

    pub fn clear(&mut self) {
        self.next.clear();
    }
}

/// Whether this machine takes in the lore entries a brother sent its
/// client. Entries are written into this machine's lore, which its agents
/// read with full rights, so taking them is acting on this machine, not
/// watching it: the rule is this machine's own control switch for that
/// brother, the one that lets it type here. A relay brother this machine
/// holds a key for counts only while it may control this machine, `held`
/// and `controls`; one it holds no key for (a PC through the phone door)
/// never does. A node reached over `ssh` and nothing else is the human's
/// own machine by their own ssh key, as trusted as a viewer is over its
/// own socket, and has no switch to read.
pub fn takes_entries(over_ssh: bool, held: bool, controls: bool) -> bool {
    if held {
        controls
    } else {
        over_ssh
    }
}

// The bot: a brother that takes tasks while its human is away
// (`docs/PORTAL.md`, "Protocol v3: the bot"). What the node decides is
// `crate::bot`; this is what a PC hears of it and says to it.

/// Whether a hello answer is a bot's. Nothing of the bot is sent to or
/// offered for a brother that did not say so: one that does not know the
/// messages ignores them without a word.
pub fn is_bot(hello: &Value) -> bool {
    hello
        .get(bot::HELLO)
        .and_then(Value::as_u64)
        .is_some_and(|v| v >= 1)
}

/// What a home task's project is called, since it has none.
pub const HOME: &str = "Me";

/// One task in a bot's `tasks`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub intent: String,
    /// Its session's id there, empty while it has none.
    pub id: String,
    pub state: bot::State,
    /// A path there, empty for a home task.
    pub project: String,
    pub title: String,
    pub branch: String,
    pub kind: bot::Kind,
    pub files: Vec<bot::File>,
    pub reply: String,
    pub reply_cut: bool,
    pub turn: u32,
    pub by: String,
    /// When it took its state, Unix seconds by the bot's clock.
    pub at: u64,
    /// Its session is gone: nothing more can be said to it.
    pub ended: bool,
}

/// A bot's `tasks` as last heard.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Tasks {
    pub hold: bool,
    pub usage: bool,
    pub list: Vec<Task>,
}

impl Tasks {
    /// Whether the bot takes nothing new now.
    pub fn held(&self) -> bool {
        self.hold || self.usage
    }
}

/// What a bot says that is the bot's own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotHeard {
    Tasks(Tasks),
    /// A `task`, `task_say` or `task_stop` was taken.
    Tasked {
        intent: String,
        id: String,
        kind: bot::Kind,
        branch: String,
    },
    /// One of the bot's messages was not taken. `what` is its `t`, and
    /// `intent` is missing when the link may only watch.
    Refused {
        what: String,
        intent: Option<String>,
        text: String,
    },
    /// The whole of a session's last reply, asked for with `reply`.
    Reply { id: String, text: String },
}

/// The messages a bot answers a controller's with.
const BOT_ASKS: [&str; 4] = ["task", "task_say", "task_stop", "bot_hold"];

/// Reads a bot's own message, None for any other. A task a newer bot
/// tells in a way this build does not read is left out, not guessed at.
pub fn hear_bot(msg: &Value) -> Option<BotHeard> {
    let text = |k: &str| msg.get(k).and_then(Value::as_str).map(str::to_string);
    let flag = |k: &str| msg.get(k).and_then(Value::as_bool).unwrap_or(false);
    match msg.get("t").and_then(Value::as_str)? {
        "tasks" => Some(BotHeard::Tasks(Tasks {
            hold: flag("hold"),
            usage: flag("usage"),
            list: msg
                .get("list")
                .and_then(Value::as_array)
                .map(|l| l.iter().filter_map(task).collect())
                .unwrap_or_default(),
        })),
        "tasked" => Some(BotHeard::Tasked {
            intent: text("intent").filter(|i| !i.is_empty())?,
            id: text("id").unwrap_or_default(),
            kind: kind(msg),
            branch: text("branch").unwrap_or_default(),
        }),
        "error" => {
            let what = text("for").filter(|w| BOT_ASKS.contains(&w.as_str()))?;
            Some(BotHeard::Refused {
                what,
                intent: text("intent").filter(|i| !i.is_empty()),
                text: text("text").unwrap_or_default(),
            })
        }
        "reply" => Some(BotHeard::Reply {
            id: text("id").filter(|i| !i.is_empty())?,
            text: text("text")?,
        }),
        _ => None,
    }
}

fn kind(v: &Value) -> bot::Kind {
    v.get("kind")
        .cloned()
        .and_then(|k| serde_json::from_value(k).ok())
        .unwrap_or(bot::Kind::None)
}

fn task(v: &Value) -> Option<Task> {
    let text = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let flag = |k: &str| v.get(k).and_then(Value::as_bool).unwrap_or(false);
    let intent = text("intent");
    if intent.is_empty() {
        return None;
    }
    Some(Task {
        intent,
        id: text("id"),
        state: serde_json::from_value(v.get("state")?.clone()).ok()?,
        project: text("project"),
        title: text("title"),
        branch: text("branch"),
        kind: kind(v),
        files: v
            .get("files")
            .cloned()
            .and_then(|f| serde_json::from_value(f).ok())
            .unwrap_or_default(),
        reply: text("reply"),
        reply_cut: flag("reply_cut"),
        turn: v.get("turn").and_then(Value::as_u64).unwrap_or(0) as u32,
        by: text("by"),
        at: v.get("at").and_then(Value::as_u64).unwrap_or(0),
        ended: flag("ended"),
    })
}

/// An intent for one press of the human's: the moment and a count the
/// caller keeps, so two presses in one millisecond still differ.
pub fn intent(millis: u64, count: u64) -> String {
    format!("pc-{millis:x}-{count:x}")
}

/// `task`: a home task when `project` is None or empty.
pub fn task_message(intent: &str, project: Option<&str>, prompt: &str, model: Option<&str>) -> Value {
    told(bot::Heard::Task(bot::Ask {
        intent: intent.to_string(),
        project: project.unwrap_or("").to_string(),
        prompt: prompt.to_string(),
        model: model.map(str::to_string).filter(|m| !m.trim().is_empty()),
    }))
}

/// `task_say`: more words for the task of `intent`, its own intent.
pub fn say_message(intent: &str, text: &str) -> Value {
    told(bot::Heard::TaskSay(bot::SayAsk {
        intent: intent.to_string(),
        text: text.to_string(),
    }))
}

/// `task_stop`.
pub fn stop_message(intent: &str) -> Value {
    told(bot::Heard::TaskStop(bot::StopAsk {
        intent: intent.to_string(),
    }))
}

/// `bot_hold`.
pub fn hold_message(on: bool) -> Value {
    told(bot::Heard::BotHold(bot::HoldAsk { on }))
}

fn told(msg: bot::Heard) -> Value {
    serde_json::to_value(msg).unwrap_or(Value::Null)
}

/// How long a `task` not answered waits before it is sent again on a
/// link that stayed up, in seconds. The bot answers a repeat of an intent
/// with what it has for it and starts nothing.
pub const ASK_AGAIN: u64 = 30;

/// How long a `task` is sent again for, in seconds. One held for a bot
/// out of reach all night would start work its human gave up on.
pub const ASK_FOR: u64 = 600;

/// A `task` sent and not answered yet.
#[derive(Debug, Clone, PartialEq)]
pub struct Asked {
    pub intent: String,
    /// The message as first sent: a resend is this, unchanged.
    pub msg: Value,
    /// When the human pressed, Unix seconds.
    pub at: u64,
    /// When it was last sent.
    pub sent: u64,
}

/// The tasks one bot was sent and has not answered: each is sent again
/// with its intent unchanged, so one press never becomes two sessions,
/// until `tasked`, a refusal or the task in `tasks` settles it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Asks {
    open: Vec<Asked>,
}

impl Asks {
    /// Keeps a `task` message until it is answered. The caller sends it.
    pub fn ask(&mut self, msg: &Value, now: u64) {
        let intent = msg["intent"].as_str().unwrap_or("").to_string();
        if intent.is_empty() || self.open.iter().any(|a| a.intent == intent) {
            return;
        }
        self.open.push(Asked {
            intent,
            msg: msg.clone(),
            at: now,
            sent: now,
        });
    }

    /// The messages to send again now: all of them when the link just
    /// came up, `relinked`, since what was sent on the last one may be
    /// lost, else those unanswered for [`ASK_AGAIN`]. Then those given up
    /// on, [`ASK_FOR`] after their press, which are forgotten.
    pub fn again(&mut self, now: u64, relinked: bool) -> (Vec<Value>, Vec<Asked>) {
        let (kept, lapsed): (Vec<Asked>, Vec<Asked>) = std::mem::take(&mut self.open)
            .into_iter()
            .partition(|a| now.saturating_sub(a.at) < ASK_FOR);
        self.open = kept;
        let mut send = Vec::new();
        for a in &mut self.open {
            if relinked || now.saturating_sub(a.sent) >= ASK_AGAIN {
                a.sent = now;
                send.push(a.msg.clone());
            }
        }
        (send, lapsed)
    }

    /// The task of `intent` was answered. True when it was open.
    pub fn settle(&mut self, intent: &str) -> bool {
        let before = self.open.len();
        self.open.retain(|a| a.intent != intent);
        self.open.len() != before
    }

    /// A task the bot lists was taken, whether or not its `tasked` got
    /// through. Gives the intents this settled.
    pub fn listed(&mut self, tasks: &Tasks) -> Vec<String> {
        let (taken, open): (Vec<Asked>, Vec<Asked>) = std::mem::take(&mut self.open)
            .into_iter()
            .partition(|a| tasks.list.iter().any(|t| t.intent == a.intent));
        self.open = open;
        taken.into_iter().map(|a| a.intent).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.open.is_empty()
    }
}

/// What the tile of a task with no session of its own goes by among its
/// bot's sessions. No session id there starts so: those are hex or a
/// folder's name with a time.
const TASK_TILE: &str = "bot-task:";

/// The id, on the bot, of the tile of the task of `intent`.
pub fn task_tile(intent: &str) -> String {
    format!("{TASK_TILE}{intent}")
}

/// Whether a session id on a bot is a task's own tile, not a session.
pub fn is_task_tile(remote: &str) -> bool {
    remote.starts_with(TASK_TILE)
}

/// The task the tile `remote` stands for: its own tile, or its session's.
pub fn tile_task<'a>(tasks: &'a [Task], remote: &str) -> Option<&'a Task> {
    match remote.strip_prefix(TASK_TILE) {
        Some(intent) => tasks.iter().find(|t| t.intent == intent),
        None => tasks
            .iter()
            .rev()
            .find(|t| !t.id.is_empty() && t.id == remote),
    }
}

/// How long the tile of a task that is over, and has no session left to
/// show it, stays: a bot keeps forty of them, and yesterday's are not
/// what the human looks for among today's work.
pub const SHOWN_FOR: u64 = 24 * 60 * 60;

/// How much of a reply a tile's line shows, in characters.
const LINE_MOST: usize = 160;

/// The start of a reply, on one line.
pub fn reply_start(reply: &str) -> String {
    let line = reply.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= LINE_MOST {
        return line;
    }
    let mut cut: String = line.chars().take(LINE_MOST - 1).collect();
    cut.push('\u{2026}');
    cut
}

/// What a task's tile says under its title, given what its session's own
/// line is (empty for a task with no session listed).
pub fn task_line(t: &Task, line: &str) -> String {
    let said = reply_start(&t.reply);
    let or = |word: &str| {
        if line.is_empty() {
            word.to_string()
        } else {
            line.to_string()
        }
    };
    match t.state {
        bot::State::Queued => "Queued".into(),
        bot::State::Starting => or("Starting"),
        bot::State::Working => or("Working"),
        bot::State::Waiting => or("Waits for you"),
        bot::State::Done if said.is_empty() => or("Done"),
        bot::State::Done => said,
        bot::State::Failed if said.is_empty() => "Failed".into(),
        bot::State::Failed => format!("Failed: {said}"),
        bot::State::Stopped => or("Stopped"),
    }
}

/// How the tile of a task with no session listed stands, in the tiles'
/// own states: working shows its runes, waiting lights, done is a turn
/// that ended, and failed is the turn that will not go on by itself.
/// None for one that shows no tile: its human stopped it.
pub fn task_phase(t: &Task) -> Option<Phase> {
    Some(match t.state {
        bot::State::Queued => Phase::Idle,
        bot::State::Starting | bot::State::Working => Phase::Working,
        bot::State::Waiting => Phase::Waiting(WaitReason::Input),
        bot::State::Done => Phase::Done,
        bot::State::Failed => Phase::Waiting(WaitReason::Error(reply_start(&t.reply))),
        bot::State::Stopped => return None,
    })
}

/// A bot's sessions with its tasks worked in, as its tiles show them. A
/// task whose session is listed is that session's tile, under the task's
/// title with how the task stands: never a second tile. Any other gets a
/// tile of its own ([`task_tile`]) in its project's cluster, [`HOME`] for
/// a home task, unless it was stopped or has been over for [`SHOWN_FOR`].
/// `name_of` gives the name of the bot's project at a path.
pub fn with_tasks(
    list: &[Entry],
    tasks: &[Task],
    name_of: &dyn Fn(&str) -> Option<String>,
    now: u64,
) -> Vec<Entry> {
    let mut out: Vec<Entry> = list
        .iter()
        .map(|e| match tile_task(tasks, &e.id) {
            Some(t) => Entry {
                name: t.title.clone(),
                line: task_line(t, &e.line),
                ..e.clone()
            },
            None => e.clone(),
        })
        .collect();
    for t in tasks {
        if list.iter().any(|e| !t.id.is_empty() && e.id == t.id) {
            continue;
        }
        let Some(phase) = task_phase(t) else {
            continue;
        };
        if t.state.ended() && now.saturating_sub(t.at) >= SHOWN_FOR {
            continue;
        }
        out.push(Entry {
            id: task_tile(&t.intent),
            name: t.title.clone(),
            project: task_project(&t.project, name_of),
            phase,
            line: task_line(t, ""),
            paused: false,
            since: Some(t.at).filter(|at| *at > 0),
            // Nothing here can be handed off or resumed: it is a tile,
            // not a session.
            agent: None,
            talked: false,
            worktree: false,
        });
    }
    out
}

/// The cluster a task's own tile is in: its project's name there, the
/// folder's name for a path the bot's `projects` does not list, and
/// [`HOME`] for a home task.
pub fn task_project(path: &str, name_of: &dyn Fn(&str) -> Option<String>) -> String {
    if path.is_empty() {
        return HOME.to_string();
    }
    name_of(path).unwrap_or_else(|| {
        let folder = path.trim_end_matches(['/', '\\']);
        let name = folder.rsplit(['/', '\\']).next().unwrap_or(folder);
        if name.is_empty() { path } else { name }.to_string()
    })
}

/// The task `word` names: its intent, else its title, else the one task
/// whose title holds the word. Err says why none is named.
pub fn find_task<'a>(list: &'a [Task], word: &str) -> Result<&'a Task, String> {
    let word = word.trim();
    if let Some(t) = list.iter().find(|t| t.intent == word) {
        return Ok(t);
    }
    let lower = word.to_lowercase();
    let titled: Vec<&Task> = list
        .iter()
        .filter(|t| t.title.to_lowercase() == lower)
        .collect();
    let found = if titled.is_empty() && !lower.is_empty() {
        list.iter()
            .filter(|t| t.title.to_lowercase().contains(&lower))
            .collect()
    } else {
        titled
    };
    match found.as_slice() {
        [] => Err(format!("No task is called `{word}`.")),
        [t] => Ok(t),
        many => Err(format!(
            "{} tasks are called so. Say which by its intent: {}.",
            many.len(),
            many.iter()
                .map(|t| t.intent.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

// What `horadric bot` asks of the running app, and what the app keeps
// for it to read. Files in the state folder, since the app already reads
// that folder at every check and a command line has no link of its own.

/// The folder `horadric bot` leaves its wishes in, one file each, named
/// by an id of its own with `.json`. The app answers in a file of the
/// same id ending [`ANSWER`].
pub const INBOX: &str = "bot-inbox";

/// What an answer's file ends with, after the wish's id.
pub const ANSWER: &str = ".answer.json";

/// The file the app keeps every bot and its tasks in, as last heard.
pub const BOARD: &str = "bot-tasks.json";

/// How long a wish waits for the app before it is too old to act on, in
/// seconds: one left while no app ran must not fire hours later.
pub const WISH_FOR: u64 = 60;

/// One thing `horadric bot` asks for. `on` names the bot, by name or
/// key, and may be left out while there is only one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Wish {
    Task {
        #[serde(default)]
        on: Option<String>,
        /// A project there by name or path, None for a home task.
        #[serde(default)]
        project: Option<String>,
        prompt: String,
        #[serde(default)]
        model: Option<String>,
    },
    Say {
        #[serde(default)]
        on: Option<String>,
        /// The task, as [`find_task`] takes it.
        task: String,
        text: String,
    },
    Stop {
        #[serde(default)]
        on: Option<String>,
        task: String,
    },
    Hold {
        #[serde(default)]
        on: Option<String>,
        hold: bool,
    },
}

impl Wish {
    pub fn on(&self) -> Option<&str> {
        match self {
            Wish::Task { on, .. }
            | Wish::Say { on, .. }
            | Wish::Stop { on, .. }
            | Wish::Hold { on, .. } => on.as_deref(),
        }
    }
}

/// The app's answer to a wish.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Granted {
    pub ok: bool,
    pub text: String,
}

/// One bot on the board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardBot {
    pub key: String,
    pub name: String,
    /// It answers now.
    pub linked: bool,
    /// This PC may give it tasks, not only watch.
    pub control: bool,
    pub tasks: Tasks,
}

/// The bot a wish is for among `bots`, (key, name): the one named, by
/// key or by a name only one has, or the only one there is.
pub fn wished_bot(bots: &[(String, String)], on: Option<&str>) -> Result<String, String> {
    let names = || {
        bots.iter()
            .map(|(_, n)| n.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    match on.map(str::trim).filter(|o| !o.is_empty()) {
        Some(on) => {
            if let Some((key, _)) = bots.iter().find(|(k, _)| k == on) {
                return Ok(key.clone());
            }
            let named: Vec<&(String, String)> = bots
                .iter()
                .filter(|(_, n)| n.eq_ignore_ascii_case(on))
                .collect();
            match named.as_slice() {
                [(key, _)] => Ok(key.clone()),
                [] if bots.is_empty() => Err("No bot is joined to this PC.".into()),
                [] => Err(format!("No bot is called `{on}`. There is: {}.", names())),
                _ => Err(format!("Several bots are called `{on}`. Say which by its key.")),
            }
        }
        None => match bots {
            [] => Err("No bot is joined to this PC.".into()),
            [(key, _)] => Ok(key.clone()),
            _ => Err(format!("Say which bot with --on: {}.", names())),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lore_is_taken_only_from_a_brother_that_may_control_this_machine() {
        // A relay brother, held, with control and without.
        assert!(takes_entries(false, true, true));
        assert!(!takes_entries(false, true, false));
        // The same brother reached over ssh too is still its switch.
        assert!(!takes_entries(true, true, false));
        // Through the phone door, held by nobody here.
        assert!(!takes_entries(false, false, true));
        // A node over ssh alone.
        assert!(takes_entries(true, false, false));
    }

    #[test]
    fn a_brothers_project_has_a_key_of_its_own() {
        let k = key("vps", "horadric.dev");
        assert_eq!(split_key(&k), Some(("vps", "horadric.dev")));
        assert_ne!(k, "c:/users/me/horadric.dev");
        assert_eq!(split_key("c:/users/me/horadric.dev"), None);
        assert_eq!(title("vps", "horadric.dev"), "horadric.dev \u{b7} vps");
        // A slash in a name cannot move the split.
        assert_eq!(split_key(&key("a/b", "p")), Some(("a b", "p")));
    }

    #[test]
    fn a_node_over_ssh_folds_into_the_brother_it_says_it_is() {
        let held = std::collections::BTreeMap::from([("r1".to_string(), "K1".to_string())]);
        let hello = |id: &str, key: &str| json!({"t": "hello", "v": 3, "id": id, "key": key});
        assert_eq!(folds_into(&hello("r1", "K1"), &held), Some("r1".into()));
        // Another key under that id, an id not held, or no word at all:
        // it stays a node of its own.
        assert_eq!(folds_into(&hello("r1", "K2"), &held), None);
        assert_eq!(folds_into(&hello("r2", "K1"), &held), None);
        assert_eq!(folds_into(&hello("r1", ""), &held), None);
        assert_eq!(folds_into(&json!({"t": "hello"}), &held), None);
    }

    #[test]
    fn a_session_another_brother_owns_now_is_shown_there_alone() {
        let entry = |id: &str| Entry {
            id: id.into(),
            name: id.into(),
            project: "p".into(),
            phase: Phase::Idle,
            line: String::new(),
            paused: false,
            since: None,
            agent: None,
            talked: true,
            worktree: false,
        };
        let list = vec![entry("s1"), entry("s2"), entry("s3")];
        let owner = |b: &str| crate::brotherhood::Owner {
            n: 2,
            brother: b.into(),
            since: 0,
        };
        let roster = crate::brotherhood::Roster {
            sessions: crate::brotherhood::Owners::from([
                ("lap/s1".to_string(), owner("vps")),
                ("lap/s2".to_string(), owner("lap")),
                // Another brother made up s2 too: lap's own still shows.
                ("vps/s2".to_string(), owner("vps")),
            ]),
            ..Default::default()
        };
        let ids = |l: Vec<Entry>| l.into_iter().map(|e| e.id).collect::<Vec<_>>();
        assert_eq!(ids(shown_list(&list, "lap", &roster, true)), ["s2", "s3"]);
        // A node over ssh alone is no brother of the roster: all of it.
        assert_eq!(ids(shown_list(&list, "node-x", &roster, false)).len(), 3);
    }

    #[test]
    fn two_brothers_of_one_name_are_shown_apart() {
        let named = vec![
            ("a1b2c3".to_string(), "vps".to_string()),
            ("node-vps".to_string(), "vps".to_string()),
            ("ffee".to_string(), "Desk".to_string()),
        ];
        let shown = distinct_names(&named);
        assert_eq!(shown[0].1, "vps (a1b2)");
        assert_eq!(shown[1].1, "vps (vps)");
        assert_eq!(shown[2].1, "Desk");
        assert_ne!(shown[0].1, shown[1].1);
    }

    fn on(id: &str) -> OnBrother {
        OnBrother {
            id: id.into(),
            name: id.to_uppercase(),
            project: String::new(),
            reach: true,
            home: None,
        }
    }

    #[test]
    fn a_node_key_is_never_split() {
        let k = node_key("agent@exit1/eu");
        assert_eq!(k, "node-agent-exit1-eu");
        let id = local_id(&k, "x-1");
        assert_eq!(remote_id(&id, &k), Some("x-1"));
        assert_eq!(split_key(&key(&k, "p")), Some((k.as_str(), "p")));
    }

    #[test]
    fn two_brothers_of_one_name_keep_apart() {
        let a = OnBrother {
            name: "Alpha".into(),
            ..on("a1")
        };
        let b = OnBrother {
            name: "Alpha".into(),
            ..on("b2")
        };
        let e = Entry {
            id: "demo-1".into(),
            name: "x".into(),
            project: "demo".into(),
            phase: Phase::Idle,
            line: String::new(),
            paused: false,
            since: None,
            agent: Some(Agent::Claude),
            talked: true,
            worktree: false,
        };
        let t = SystemTime::UNIX_EPOCH;
        let (sa, sb) = (session(&a, &e, None, t), session(&b, &e, None, t));
        assert_ne!(sa.id, sb.id);
        assert_ne!(sa.brother.unwrap().cluster(), sb.brother.unwrap().cluster());
    }

    fn e0() -> Entry {
        Entry {
            id: "s1".into(),
            name: "fix".into(),
            project: "p".into(),
            phase: Phase::Working,
            line: "Bash".into(),
            paused: false,
            since: None,
            agent: Some(Agent::Claude),
            talked: true,
            worktree: false,
        }
    }

    #[test]
    fn a_handed_off_tile_keeps_its_place() {
        let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        let mut left = HashMap::new();
        left.insert(
            "s1".to_string(),
            Left {
                home: "c:/work/app".into(),
                slot: Some(2),
                created: SystemTime::UNIX_EPOCH,
                at: t0,
            },
        );
        assert_eq!(
            place_of(&left, "s1", t0 + Duration::from_secs(5))
                .unwrap()
                .slot,
            Some(2)
        );
        assert!(place_of(&left, "s1", t0 + LEFT_FOR).is_none());
        assert!(place_of(&left, "s2", t0).is_none());
        // Arrived before the tile it was went: it moves into its place.
        let mut early = session(
            &on("d1"),
            &Entry {
                project: "app".into(),
                ..e0()
            },
            None,
            t0,
        );
        take_place(&mut early, &left["s1"]);
        assert_eq!(early.brother.as_ref().unwrap().cluster(), "c:/work/app");
        assert_eq!(
            (early.last_line.as_str(), early.created),
            ("on D1: Bash", SystemTime::UNIX_EPOCH)
        );
        // Not when the place was its own brother's cluster.
        let mut own = session(
            &on("d1"),
            &Entry {
                project: "app".into(),
                ..e0()
            },
            None,
            t0,
        );
        let back = Left {
            home: key("d1", "app"),
            ..left["s1"].clone()
        };
        take_place(&mut own, &back);
        assert_eq!(own.brother.unwrap().home, None);
        let desk = OnBrother {
            name: "Desktop".into(),
            home: Some("c:/work/app".into()),
            ..on("d1")
        };
        let e = Entry {
            id: "s1".into(),
            name: "fix".into(),
            project: "app".into(),
            phase: Phase::Working,
            line: "Bash".into(),
            paused: false,
            since: None,
            agent: Some(Agent::Claude),
            talked: true,
            worktree: false,
        };
        let s = session(&desk, &e, None, t0);
        let b = s.brother.clone().unwrap();
        assert_eq!(b.cluster(), "c:/work/app");
        assert_eq!(s.last_line, "on Desktop: Bash");
        // The place stays with the tile while it lists, whatever the
        // caller passes next time.
        let again = session(&on("d1"), &e, Some(&s), t0);
        assert_eq!(again.brother.unwrap().cluster(), "c:/work/app");
        // One that never moved is in its brother's own cluster.
        let own = session(&on("d1"), &e, None, t0);
        assert_eq!(own.brother.unwrap().cluster(), key("d1", "app"));
        assert_eq!(own.last_line, "Bash");
        assert_eq!(placed_line("vps", ""), "on vps");
        // Handed back to the brother whose cluster it kept, it is its own.
        let back = OnBrother {
            home: Some(key("d1", "app")),
            ..on("d1")
        };
        let home = session(&back, &e, None, t0);
        assert_eq!(
            (home.brother.unwrap().home, home.last_line.as_str()),
            (None, "Bash")
        );
    }

    #[test]
    fn a_brothers_session_id_names_the_brother() {
        let id = local_id("vps", "x-2");
        assert_eq!(id, "x-2@vps");
        assert_eq!(remote_id(&id, "vps"), Some("x-2"));
        assert_eq!(remote_id(&id, "laptop"), None);
        assert_eq!(remote_id("x-2", "vps"), None);
    }

    #[test]
    fn a_pairing_link_reads() {
        let link = "https://portal.horadric.dev/#r=wss%3A%2F%2Fportal.horadric.dev\
                    &id=abc&p=KEY_x-y&x=1760000300&n=My%20PC";
        let t = ticket(link).unwrap();
        assert_eq!(t.relay, "wss://portal.horadric.dev");
        assert_eq!(t.id, "abc");
        assert_eq!(t.key, "KEY_x-y");
        assert_eq!(t.until, 1_760_000_300);
        assert_eq!(t.name, "My PC");
        assert_eq!(ticket("https://portal.horadric.dev/"), None);
        assert_eq!(ticket("https://x/#r=a&id=b&x=1"), None);
        assert_eq!(
            phone_url("wss://portal.horadric.dev/", "abc"),
            "wss://portal.horadric.dev/phone?id=abc"
        );
    }

    #[test]
    fn a_brother_is_heard() {
        let hello = json!({"t":"hello","v":3,"pc":"PC","brother":"Alpha","control":true,"s":"S"});
        assert_eq!(
            hear(&hello),
            Heard::Hello {
                name: "Alpha".into(),
                control: true,
                v: 3
            }
        );
        let list = json!({"t":"sessions","list":[
            {"id":"a","name":"A","project":"p","phase":"working","line":"Bash","paused":false},
            {"id":"b","name":"B","project":"p","phase":"waiting","line":"ok?","paused":false,
             "ask":{"kind":"permission"}},
            {"id":"c","name":"C","project":"q","phase":"idle","line":"","paused":true},
            {"name":"no id"}
        ]});
        let Heard::Sessions(l) = hear(&list) else {
            panic!("not sessions");
        };
        assert_eq!(l.len(), 3);
        assert_eq!(l[0].phase, Phase::Working);
        assert_eq!(l[1].phase, Phase::Waiting(WaitReason::Permission));
        assert_eq!(l[2].phase, Phase::Paused);
        assert_eq!(l[0].since, None);
        let timed = json!({"t":"sessions","list":[{"id":"a","since":1700000000}]});
        let Heard::Sessions(l) = hear(&timed) else {
            panic!("not sessions");
        };
        assert_eq!(l[0].since, Some(1_700_000_000));
        let out = json!({"t":"out","id":"a","seq":5,"b64":"aGk","reset":true});
        assert_eq!(
            hear(&out),
            Heard::Out {
                id: "a".into(),
                seq: 5,
                bytes: b"hi".to_vec(),
                reset: true
            }
        );
        assert_eq!(
            hear(&json!({"t":"size","id":"a","cols":80,"rows":0})),
            Heard::Other
        );
        assert_eq!(
            hear(&json!({"t":"state","state":"sleeping"})),
            Heard::State(crate::brotherhood::Said::Sleeping)
        );
        assert_eq!(
            hear(&json!({"t":"state","state":"awake"})),
            Heard::State(crate::brotherhood::Said::Awake)
        );
        assert_eq!(hear(&json!({"t":"state","state":"dreaming"})), Heard::Other);
        let repo = json!({"remotes": ["git@x:r.git"], "roots": []});
        assert_eq!(
            hear(&json!({"t":"entries","project":repo,"b64":"eA","from":1})),
            Heard::Entries {
                project: repo.clone(),
                b64: "eA".into()
            }
        );
        // A catch up with nothing in it carries no entries to take.
        assert_eq!(
            hear(&json!({"t":"entries","project":repo,"b64":""})),
            Heard::Other
        );
        assert_eq!(
            hear(&json!({"t":"lore","project":repo,"have":{"a":3}})),
            Heard::Lore {
                project: repo.clone(),
                have: json!({"a": 3})
            }
        );
        assert_eq!(hear(&json!({"t":"lore","have":{}})), Heard::Other);
        assert_eq!(
            hear(&json!({"t":"projects","list":[{"path":"C:/p","name":"p"}]})),
            Heard::Projects(vec![("C:/p".into(), "p".into())])
        );
        assert_eq!(
            hear(&json!({"t":"error","id":"a","text":"paused"})),
            Heard::Error {
                id: Some("a".into()),
                text: "paused".into()
            }
        );
    }

    #[test]
    fn every_message_after_hello_is_stamped() {
        let mut c = Client::default();
        assert_eq!(c.hello()["kind"], "brother");
        assert!(!c.ready());
        assert_eq!(c.stamp(json!({"t":"x"})), json!({"t":"x"}));
        c.heard_hello(&json!({"t":"hello","s":"S"}));
        assert!(c.ready());
        assert_eq!(c.stamp(json!({"t":"x"}))["n"], 1);
        let second = c.stamp(json!({"t":"y"}));
        assert_eq!(
            (second["s"].as_str(), second["n"].as_u64()),
            (Some("S"), Some(2))
        );
        // A new connection counts again.
        c.hello();
        assert!(!c.ready());
    }

    #[test]
    fn a_stream_is_drawn_in_order() {
        let mut s = Streams::default();
        assert_eq!(s.fit("a", 10, 3, false), Fit::Gap);
        assert_eq!(s.fit("a", 10, 3, true), Fit::Reset);
        assert_eq!(s.fit("a", 13, 2, false), Fit::Next);
        assert_eq!(s.fit("a", 13, 2, false), Fit::Old);
        assert_eq!(s.fit("a", 20, 1, false), Fit::Gap);
        s.forget("a");
        assert_eq!(s.fit("a", 15, 1, false), Fit::Gap);
    }

    #[test]
    fn a_brothers_entry_becomes_a_tile() {
        let t0 = SystemTime::UNIX_EPOCH;
        let t1 = t0 + std::time::Duration::from_secs(60);
        let e = Entry {
            id: "a".into(),
            name: "A".into(),
            project: "p".into(),
            phase: Phase::Working,
            line: "Bash".into(),
            paused: false,
            since: None,
            agent: Some(Agent::Claude),
            talked: true,
            worktree: false,
        };
        let s = session(&on("vps"), &e, None, t0);
        assert_eq!(s.id, "a@vps");
        assert_eq!(s.cwd, "", "no folder here: it is the brother's");
        assert_eq!(s.label(), "A");
        assert_eq!(s.brother.as_ref().unwrap().project, "p");
        // The same phase keeps its age.
        let again = session(&on("vps"), &e, Some(&s), t1);
        assert_eq!(again.since, t0);
        // A turn that ended there is unread here.
        let idle = Entry {
            phase: Phase::Idle,
            ..e.clone()
        };
        let done = session(&on("vps"), &idle, Some(&again), t1);
        assert_eq!(
            (done.phase.clone(), done.unseen, done.since),
            (Phase::Done, true, t1)
        );
        // And stays so while the brother says idle.
        let later = t1 + std::time::Duration::from_secs(5);
        let still = session(&on("vps"), &idle, Some(&done), later);
        assert_eq!((still.phase, still.since), (Phase::Done, t1));
    }

    #[test]
    fn a_tile_takes_its_age_from_the_brother() {
        let t0 = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000);
        let e = Entry {
            id: "a".into(),
            name: "A".into(),
            project: "p".into(),
            phase: Phase::Working,
            line: String::new(),
            paused: false,
            since: Some(400),
            agent: Some(Agent::Claude),
            talked: true,
            worktree: false,
        };
        // A client that just started still shows when the phase began.
        let s = session(&on("vps"), &e, None, t0);
        let at = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(400);
        assert_eq!((s.since, s.created), (at, at));
        // A brother clock ahead of this one is held to now.
        let ahead = Entry {
            since: Some(5_000),
            agent: Some(Agent::Claude),
            talked: true,
            worktree: false,
            ..e.clone()
        };
        assert_eq!(session(&on("vps"), &ahead, None, t0).since, t0);
        // A phase that changed there takes the brother's time too.
        let idle = Entry {
            phase: Phase::Idle,
            since: Some(900),
            agent: Some(Agent::Claude),
            talked: true,
            worktree: false,
            ..e.clone()
        };
        let done = session(&on("vps"), &idle, Some(&s), t0);
        let at = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(900);
        assert_eq!((done.phase, done.since), (Phase::Done, at));
    }

    #[test]
    fn a_project_is_found_by_a_name_only_one_folder_has() {
        let p = vec![
            ("C:/a/x".to_string(), "x".to_string()),
            ("C:/a/y".to_string(), "y".to_string()),
            ("D:/y".to_string(), "y".to_string()),
        ];
        assert_eq!(project_path(&p, "x"), Some("C:/a/x"));
        assert_eq!(project_path(&p, "y"), None);
        assert_eq!(project_path(&p, "z"), None);
    }

    #[test]
    fn a_brother_says_which_tiles_run_claude_code() {
        let list = json!({"t":"sessions","list":[
            {"id":"a"},
            {"id":"b","agent":"claude","shell":false},
            {"id":"c","agent":"codex","shell":false},
            {"id":"d","agent":"claude","shell":true},
            {"id":"e","agent":"claude","shell":false,"talked":false}
        ]});
        let Heard::Sessions(l) = hear(&list) else {
            panic!("not sessions");
        };
        let agents: Vec<_> = l.iter().map(|e| e.agent).collect();
        assert_eq!(
            agents,
            [
                Some(Agent::Claude),
                Some(Agent::Claude),
                None,
                None,
                Some(Agent::Claude)
            ]
        );
        assert!(l[0].talked && !l[4].talked);
        let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        let shell = session(&on("b"), &l[3], None, t0);
        assert!(shell.shell);
        assert!(session(&on("b"), &l[2], None, t0).shell);
        assert!(!session(&on("b"), &l[4], None, t0).prompted);
    }

    /// The `tasks` example of `docs/PORTAL.md`.
    fn told_tasks() -> Value {
        json!({"t":"tasks","hold":false,"usage":false,"list":[
          {"intent":"7f3a9c","id":"0b6e","state":"done","project":"/home/me/widgets",
           "title":"Fix the login redirect","branch":"bot/fix-the-login-redirect",
           "kind":"branch","files":[],"reply":"I fixed it.","reply_cut":false,
           "turn":1,"by":"phone-1","at":1800000000u64,"ended":false},
          {"intent":"7f3a9d","id":"41c2","state":"done","project":"",
           "title":"Find three dentists near home and compare them","branch":"",
           "kind":"files","files":[{"name":"dentists.md","size":2140}],
           "reply":"Three compared, see dentists.md.","reply_cut":false,
           "turn":2,"by":"pc","at":1800000300u64,"ended":false}]})
    }

    fn tasks() -> Tasks {
        match hear_bot(&told_tasks()) {
            Some(BotHeard::Tasks(t)) => t,
            other => panic!("not tasks: {other:?}"),
        }
    }

    #[test]
    fn a_bot_says_so_in_its_hello() {
        assert!(is_bot(&json!({"t":"hello","v":3,"control":true,"s":"S","bot":1})));
        assert!(!is_bot(&json!({"t":"hello","v":3,"control":true,"s":"S"})));
        assert!(!is_bot(&json!({"t":"hello","v":3,"bot":0})));
        assert!(!is_bot(&json!({"t":"hello","v":3,"bot":"yes"})));
    }

    #[test]
    fn a_bots_tasks_are_heard_as_the_protocol_tells_them() {
        let t = tasks();
        assert!(!t.hold && !t.usage && !t.held());
        assert_eq!(t.list.len(), 2);
        let repo = &t.list[0];
        assert_eq!(repo.intent, "7f3a9c");
        assert_eq!(repo.id, "0b6e");
        assert_eq!(repo.state, bot::State::Done);
        assert_eq!(repo.project, "/home/me/widgets");
        assert_eq!(repo.title, "Fix the login redirect");
        assert_eq!(repo.branch, "bot/fix-the-login-redirect");
        assert_eq!(repo.kind, bot::Kind::Branch);
        assert_eq!((repo.turn, repo.at, repo.ended), (1, 1_800_000_000, false));
        assert_eq!(repo.by, "phone-1");
        let home = &t.list[1];
        assert_eq!((home.project.as_str(), home.kind), ("", bot::Kind::Files));
        assert_eq!(
            home.files,
            [bot::File {
                name: "dentists.md".into(),
                size: 2140
            }]
        );
        assert_eq!(home.reply, "Three compared, see dentists.md.");
        // What the node's own types say reads the same.
        let node = bot::Told::Tasks(bot::Tasks {
            hold: true,
            usage: true,
            list: Vec::new(),
        });
        assert_eq!(
            hear_bot(&node.message()),
            Some(BotHeard::Tasks(Tasks {
                hold: true,
                usage: true,
                list: Vec::new()
            }))
        );
        // A task without an intent, or in a state a newer bot made up, is
        // left out and the rest stands.
        let odd = json!({"t":"tasks","hold":true,"list":[
            {"id":"a","state":"done"},
            {"intent":"i1","state":"pondering"},
            {"intent":"i2","state":"queued"}]});
        let Some(BotHeard::Tasks(t)) = hear_bot(&odd) else {
            panic!("not tasks");
        };
        assert!(t.held());
        assert_eq!(t.list.len(), 1);
        assert_eq!((t.list[0].intent.as_str(), t.list[0].state), ("i2", bot::State::Queued));
        assert_eq!(t.list[0].kind, bot::Kind::None);
    }

    #[test]
    fn a_bots_answers_name_the_intent_they_are_for() {
        let tasked = json!({"t":"tasked","intent":"7f3a9c","id":"","kind":"branch",
            "branch":"bot/fix-the-login-redirect"});
        assert_eq!(
            hear_bot(&tasked),
            Some(BotHeard::Tasked {
                intent: "7f3a9c".into(),
                id: String::new(),
                kind: bot::Kind::Branch,
                branch: "bot/fix-the-login-redirect".into()
            })
        );
        let refused = bot::refused_message("task", "7f3a9c", "The bot is on hold.");
        assert_eq!(
            hear_bot(&refused),
            Some(BotHeard::Refused {
                what: "task".into(),
                intent: Some("7f3a9c".into()),
                text: "The bot is on hold.".into()
            })
        );
        assert_eq!(
            hear_bot(&json!({"t":"error","text":"view only","for":"bot_hold"})),
            Some(BotHeard::Refused {
                what: "bot_hold".into(),
                intent: None,
                text: "view only".into()
            })
        );
        // Any other error is the session client's to hear.
        assert_eq!(hear_bot(&json!({"t":"error","id":"a","text":"paused"})), None);
        assert_eq!(hear_bot(&json!({"t":"error","text":"view only","for":"start"})), None);
        assert_eq!(hear_bot(&json!({"t":"tasked","id":"a"})), None);
        assert_eq!(hear_bot(&json!({"t":"sessions","list":[]})), None);
        assert_eq!(
            hear_bot(&json!({"t":"reply","id":"0b6e","text":"All of it."})),
            Some(BotHeard::Reply {
                id: "0b6e".into(),
                text: "All of it.".into()
            })
        );
    }

    #[test]
    fn what_is_said_to_a_bot_is_as_the_protocol_says() {
        assert_eq!(
            task_message("7f3a9c", Some("/home/me/widgets"), "Fix the login redirect", Some("opus")),
            json!({"t":"task","intent":"7f3a9c","project":"/home/me/widgets",
                "prompt":"Fix the login redirect","model":"opus"})
        );
        // A home task names no project at all.
        let home = "Find three dentists near home and compare them";
        assert_eq!(
            task_message("7f3a9d", None, home, None),
            json!({"t":"task","intent":"7f3a9d","prompt":home})
        );
        assert_eq!(task_message("i", Some(""), "x", Some(" ")), json!({"t":"task","intent":"i","prompt":"x"}));
        assert_eq!(
            say_message("7f3a9c", "Also fix the logout"),
            json!({"t":"task_say","intent":"7f3a9c","text":"Also fix the logout"})
        );
        assert_eq!(stop_message("7f3a9c"), json!({"t":"task_stop","intent":"7f3a9c"}));
        assert_eq!(hold_message(true), json!({"t":"bot_hold","on":true}));
        // The node reads each of them as its own.
        assert!(matches!(
            bot::Heard::read(&task_message("i", None, "x", None)),
            Some(bot::Heard::Task(a)) if a.project.is_empty()
        ));
        assert!(bot::Heard::read(&say_message("i", "x")).is_some());
        assert!(bot::Heard::read(&stop_message("i")).is_some());
        assert!(bot::Heard::read(&hold_message(false)).is_some());
        let i = intent(1_800_000_000_000, 3);
        assert!(!i.is_empty() && i.len() <= bot::INTENT_MOST);
        assert_ne!(i, intent(1_800_000_000_000, 4));
    }

    #[test]
    fn a_task_is_sent_again_with_its_intent_until_it_is_answered() {
        let mut asks = Asks::default();
        let first = task_message("i1", None, "One", None);
        asks.ask(&first, 100);
        asks.ask(&task_message("i2", None, "Two", None), 100);
        // The same press kept twice is still one.
        asks.ask(&first, 101);
        // Nothing to send while the link holds and the answer is young.
        assert_eq!(asks.again(110, false), (Vec::new(), Vec::new()));
        // The link dropped and came back: both go again, unchanged.
        let (send, lapsed) = asks.again(112, true);
        assert_eq!(send[0], first);
        assert_eq!(send.len(), 2);
        assert!(lapsed.is_empty());
        assert!(asks.settle("i1"));
        assert!(!asks.settle("i1"));
        // No answer on a link that held: sent again after a while.
        assert!(asks.again(112 + ASK_AGAIN - 1, false).0.is_empty());
        let (send, _) = asks.again(112 + ASK_AGAIN, false);
        assert_eq!(send.len(), 1);
        assert_eq!(send[0]["intent"], "i2");
        // A refusal settles it as an answer does, and it is never sent again.
        assert!(asks.settle("i2"));
        assert!(asks.is_empty());
        assert!(asks.again(10_000, true).0.is_empty());
    }

    #[test]
    fn a_task_the_bot_lists_is_answered_and_one_never_answered_is_given_up() {
        let mut asks = Asks::default();
        asks.ask(&task_message("7f3a9c", None, "Fix the login redirect", None), 100);
        asks.ask(&task_message("lost", None, "Lost", None), 100);
        // Its `tasked` was lost with the link, but the list shows it.
        assert_eq!(asks.listed(&tasks()), ["7f3a9c"]);
        let (send, lapsed) = asks.again(100 + ASK_FOR, true);
        assert!(send.is_empty());
        assert_eq!(lapsed.len(), 1);
        assert_eq!(lapsed[0].intent, "lost");
        assert!(asks.is_empty());
    }

    fn listed(id: &str, phase: Phase, line: &str) -> Entry {
        Entry {
            id: id.into(),
            name: "widgets".into(),
            project: "widgets".into(),
            phase,
            line: line.into(),
            paused: false,
            since: None,
            agent: Some(Agent::Claude),
            talked: true,
            worktree: true,
        }
    }

    fn names(path: &str) -> Option<String> {
        (path == "/home/me/widgets").then(|| "widgets".to_string())
    }

    #[test]
    fn a_task_with_a_session_is_that_sessions_tile_and_never_a_second() {
        let t = tasks();
        let now = 1_800_000_400;
        let list = [
            listed("0b6e", Phase::Idle, ""),
            listed("other", Phase::Working, "Bash"),
        ];
        let shown = with_tasks(&list, &t.list, &names, now);
        assert_eq!(shown.len(), 3);
        // The session's tile, under the task's title, with its reply.
        assert_eq!(shown[0].id, "0b6e");
        assert_eq!(shown[0].name, "Fix the login redirect");
        assert_eq!(shown[0].line, "I fixed it.");
        assert_eq!(shown[0].phase, Phase::Idle);
        assert_eq!(shown[0].agent, Some(Agent::Claude));
        // A session no task is about is left as it is.
        assert_eq!(shown[1], list[1]);
        // The home task's session is gone: a tile of its own, under Me.
        let home = &shown[2];
        assert_eq!(home.id, task_tile("7f3a9d"));
        assert!(is_task_tile(&home.id) && !is_task_tile("0b6e"));
        assert_eq!(home.project, HOME);
        assert_eq!(home.name, "Find three dentists near home and compare them");
        assert_eq!(home.phase, Phase::Done);
        assert_eq!(home.line, "Three compared, see dentists.md.");
        assert_eq!(home.since, Some(1_800_000_300));
        assert_eq!(home.agent, None);
        // Each tile leads back to its task.
        assert_eq!(tile_task(&t.list, "0b6e").map(|t| t.intent.as_str()), Some("7f3a9c"));
        assert_eq!(tile_task(&t.list, &home.id).map(|t| t.intent.as_str()), Some("7f3a9d"));
        assert_eq!(tile_task(&t.list, "other"), None);
        assert_eq!(tile_task(&t.list, ""), None);
    }

    #[test]
    fn a_tasks_tile_stands_as_the_task_does() {
        let task = |state: bot::State, reply: &str| Task {
            state,
            reply: reply.into(),
            ..tasks().list.remove(0)
        };
        use bot::State::*;
        let phase = |s| task_phase(&task(s, "It broke."));
        assert_eq!(phase(Queued), Some(Phase::Idle));
        assert_eq!(phase(Starting), Some(Phase::Working));
        assert_eq!(phase(Working), Some(Phase::Working));
        assert_eq!(phase(Waiting), Some(Phase::Waiting(WaitReason::Input)));
        assert_eq!(phase(Done), Some(Phase::Done));
        assert_eq!(
            phase(Failed),
            Some(Phase::Waiting(WaitReason::Error("It broke.".into())))
        );
        assert_eq!(phase(Stopped), None);
        assert_eq!(task_line(&task(Queued, ""), ""), "Queued");
        assert_eq!(task_line(&task(Working, ""), ""), "Working");
        // A session at work says more than the word does.
        assert_eq!(task_line(&task(Working, "old reply"), "Bash"), "Bash");
        assert_eq!(task_line(&task(Waiting, ""), "Allow Bash?"), "Allow Bash?");
        assert_eq!(task_line(&task(Waiting, ""), ""), "Waits for you");
        assert_eq!(task_line(&task(Done, "All\n\n  done   now."), "idle"), "All done now.");
        assert_eq!(task_line(&task(Done, ""), ""), "Done");
        assert_eq!(task_line(&task(Failed, "No route."), "x"), "Failed: No route.");
        let long = task_line(&task(Done, &"word ".repeat(200)), "");
        assert_eq!(long.chars().count(), LINE_MOST);
        assert!(long.ends_with('\u{2026}'));
    }

    #[test]
    fn a_stopped_task_and_one_long_over_show_no_tile() {
        let mut t = tasks().list;
        t[0].id = String::new();
        t[1].state = bot::State::Stopped;
        let at = t[0].at;
        let shown = with_tasks(&[], &t, &names, at + 60);
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].id, task_tile("7f3a9c"));
        assert_eq!(shown[0].project, "widgets");
        assert!(with_tasks(&[], &t, &names, at + SHOWN_FOR).is_empty());
        // One still at work is shown however long it takes.
        t[0].state = bot::State::Working;
        assert_eq!(with_tasks(&[], &t, &names, at + SHOWN_FOR * 3).len(), 1);
        // A project the bot does not list goes by its folder's name.
        assert_eq!(task_project("/srv/shop/", &names), "shop");
        assert_eq!(task_project("C:\\work\\app", &names), "app");
        assert_eq!(task_project("", &names), HOME);
    }

    #[test]
    fn a_task_is_found_by_its_intent_or_its_title() {
        let t = tasks().list;
        let found = |w: &str| find_task(&t, w).map(|t| t.intent.clone());
        assert_eq!(found("7f3a9d"), Ok("7f3a9d".into()));
        assert_eq!(found("fix the login redirect"), Ok("7f3a9c".into()));
        assert_eq!(found("dentists"), Ok("7f3a9d".into()));
        assert!(found("nothing like it").unwrap_err().contains("No task"));
        // A word two titles hold names neither.
        let both = found("e").unwrap_err();
        assert!(both.contains("7f3a9c") && both.contains("7f3a9d"));
        assert!(found("").is_err());
    }

    #[test]
    fn a_wish_reads_back_and_finds_its_bot() {
        let wish = Wish::Task {
            on: None,
            project: Some("widgets".into()),
            prompt: "Fix it".into(),
            model: None,
        };
        let text = serde_json::to_string(&wish).unwrap();
        assert!(text.contains("\"do\":\"task\""));
        assert_eq!(serde_json::from_str::<Wish>(&text).unwrap(), wish);
        let bare: Wish = serde_json::from_str(r#"{"do":"hold","hold":true}"#).unwrap();
        assert_eq!(bare, Wish::Hold { on: None, hold: true });
        assert_eq!(bare.on(), None);
        let one = [("node-vps".to_string(), "vps".to_string())];
        let two = [one[0].clone(), ("abc".to_string(), "Desk".to_string())];
        assert_eq!(wished_bot(&one, None), Ok("node-vps".into()));
        assert_eq!(wished_bot(&two, Some("desk")), Ok("abc".into()));
        assert_eq!(wished_bot(&two, Some("node-vps")), Ok("node-vps".into()));
        assert!(wished_bot(&two, None).unwrap_err().contains("--on"));
        assert!(wished_bot(&two, Some("laptop")).unwrap_err().contains("vps, Desk"));
        assert!(wished_bot(&[], None).unwrap_err().contains("No bot"));
    }
}
