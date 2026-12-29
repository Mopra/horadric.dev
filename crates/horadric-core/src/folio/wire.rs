//! A Folio as a phone that knows Folios draws it (0.45, docs/PORTAL.md,
//! "Added in 0.45: a Folio as blocks"): each [`Block`] as JSON with the
//! lines the desktop draws already worked out (`look`), the Folio's state
//! beside them, what changed since the last message to one phone, and the
//! five commands that answer with the Folio's own controls rather than
//! keys. Every string is cut to the caps the protocol names, so a sealed
//! frame stays under the relay's 1 MB.

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use serde_json::{json, Map, Value};

use super::afar::{self, Typed};
use super::look::{
    ask_title, footer_line, run_state, run_summary, step_line, thinking_line, RunState, Tone,
};
use super::{
    AskState, Block, Ending, Folio, ImageData, Notice, Priority, Reply, ResultKind, Step,
    StepState, TodoStatus,
};

/// The newest block format this PC draws, as hello answers it.
pub const FORMAT: u64 = 1;
/// A block's JSON stays under this, cut further when its own caps leave
/// it larger.
pub const BLOCK_MAX: usize = 128 * 1024;
/// The changed blocks of one message stay under this; more go in the next.
pub const MESSAGE_MAX: usize = 512 * 1024;
/// What the first message after a `watch` or `folio_sync` holds at most,
/// and a `folio_more` adds.
pub const PAGE_BYTES: usize = 256 * 1024;
pub const PAGE_BLOCKS: usize = 200;
/// What a `folio_send` may carry: pictures and the text together.
pub const SEND_MAX: usize = 700 * 1024;
pub const SEND_IMAGES: usize = 4;

const KB: usize = 1024;
const STEPS_SHOWN: usize = 50;
const OUT_LINES: usize = 12;
const ASK_LINES: usize = 40;
const QUESTIONS: usize = 8;
const OPTIONS: usize = 12;
const TODOS: usize = 50;
const QUEUED: usize = 10;

/// The errors a command is answered with, as the page knows them.
pub const NOT_WAITING: &str = "not waiting";
pub const NOT_RUNNING: &str = "not running";
pub const BAD_IMAGE: &str = "bad image";
pub const TOO_LARGE: &str = "too large";
/// A command naming a choice the protocol does not have: refused rather
/// than read as the most permissive one.
pub const BAD_COMMAND: &str = "bad command";
/// `folio_more` on a session the phone does not watch as blocks.
pub const NOT_WATCHED: &str = "not watched";
pub const PAUSED: &str = "paused";
/// `folio_more` on a session with no Folio to page through.
pub const NO_FOLIO: &str = "no folio";

/// A Folio as JSON, made once and served to every phone watching it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct View {
    /// Shared with [`Made`], so a view costs a block's JSON only when the
    /// block changed.
    pub blocks: Vec<Arc<Value>>,
    /// Each block's fingerprint and the length of its JSON.
    pub prints: Vec<(u64, usize)>,
    /// The state fields of every `folio` message.
    pub state: Map<String, Value>,
}

/// The Folio `f` as JSON.
pub fn view(f: &Folio) -> View {
    view_with(f, &mut Made::default())
}

/// Each block's JSON as last made, by index, with the [`stamp`] it was
/// made from. A view is asked for several times a second while a phone
/// watches, and remaking a long conversation's every block that often
/// would hold the UI thread.
#[derive(Debug, Default)]
pub struct Made {
    stamps: Vec<u64>,
    blocks: Vec<Arc<Value>>,
    prints: Vec<(u64, usize)>,
}

/// The Folio `f` as JSON, making again only the blocks whose stamp moved
/// since `made` last saw them.
pub fn view_with(f: &Folio, made: &mut Made) -> View {
    let len = f.blocks.len();
    made.stamps.truncate(len);
    made.blocks.truncate(len);
    made.prints.truncate(len);
    for (i, b) in f.blocks.iter().enumerate() {
        let st = stamp(b);
        if made.stamps.get(i) == Some(&st) {
            continue;
        }
        let v = block(b);
        let text = v.to_string();
        let print = (hash(&text), text.len());
        if i < made.stamps.len() {
            made.stamps[i] = st;
            made.blocks[i] = Arc::new(v);
            made.prints[i] = print;
        } else {
            made.stamps.push(st);
            made.blocks.push(Arc::new(v));
            made.prints.push(print);
        }
    }
    View {
        blocks: made.blocks.clone(),
        prints: made.prints.clone(),
        state: state(f),
    }
}

/// What block `b`'s JSON is made from: when this changes, it is made
/// again. Long texts go by their length and end, as the desktop's own
/// stamp takes them: they only grow while they stream, and one settled
/// after an interrupt is a different length.
pub fn stamp(b: &Block) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    std::mem::discriminant(b).hash(&mut h);
    match b {
        Block::Prompt(t) | Block::Reply(t) | Block::Thinking(t) | Block::Raw(t) => {
            hash_text(&mut h, t)
        }
        Block::Images(list) => {
            for im in list {
                (&im.media_type, im.size).hash(&mut h);
            }
        }
        Block::Tools(steps) => {
            for s in steps {
                hash_step(&mut h, s);
            }
        }
        Block::Ask {
            request_id,
            tool,
            summary,
            shown,
            suggestions,
            state,
            ..
        } => {
            (request_id, tool, summary, *state as u8).hash(&mut h);
            hash_text(&mut h, shown);
            suggestions
                .as_array()
                .is_some_and(|a| !a.is_empty())
                .hash(&mut h);
        }
        Block::Question {
            request_id,
            questions,
            answers,
            state,
            ..
        } => (request_id, questions.len(), answers, *state as u8).hash(&mut h),
        Block::Plan {
            request_id,
            plan,
            state,
            feedback,
            ..
        } => {
            (request_id, *state as u8, feedback).hash(&mut h);
            hash_text(&mut h, plan);
        }
        Block::Footer {
            duration_ms,
            ending,
            at,
            ..
        } => (duration_ms, *ending as u8, at).hash(&mut h),
        Block::Aside {
            question,
            answer,
            failed,
            ..
        } => (question, answer, failed).hash(&mut h),
        Block::Shell(r) => {
            (r.code, r.running).hash(&mut h);
            hash_text(&mut h, &r.command);
            hash_text(&mut h, &r.output);
        }
        Block::Notice(_) | Block::SignIn(_) | Block::Mcp(_) | Block::Elicitation(_) => {
            format!("{b:?}").hash(&mut h)
        }
    }
    h.finish()
}

fn hash_text(h: &mut impl Hasher, t: &str) {
    t.len().hash(h);
    let mut end = t.len().saturating_sub(64);
    while !t.is_char_boundary(end) {
        end += 1;
    }
    t[end..].hash(h);
}

fn hash_step(h: &mut impl Hasher, s: &Step) {
    (&s.id, &s.tool, &s.summary, s.state as u8).hash(h);
    hash_text(h, &s.output);
    (s.began, s.ended).hash(h);
    // A result can land without the tail or the state changing.
    if let Some(r) = &s.result {
        (r.text.len(), r.error).hash(h);
    }
    // What the step's line reads from its input besides the summary.
    for k in ["command", "description"] {
        s.input[k].as_str().unwrap_or_default().hash(h);
    }
    if let Some(l) = &s.lane {
        (&l.agent_type, l.steps.len(), l.working, &l.progress).hash(h);
    }
}

fn hash(text: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

/// `s` cut to at most `max` bytes at a char boundary, and whether it was.
fn cut(s: &str, max: usize) -> (String, bool) {
    if s.len() <= max {
        return (s.to_string(), false);
    }
    let mut at = max;
    while !s.is_char_boundary(at) {
        at -= 1;
    }
    (s[..at].to_string(), true)
}

/// The end of `s`: its last `lines` lines, then at most `max` bytes of
/// those.
fn tail(s: &str, lines: usize, max: usize) -> (String, bool) {
    let s = s.trim_end();
    let all: Vec<&str> = s.lines().collect();
    let from = all.len().saturating_sub(lines);
    let kept = all[from..].join("\n");
    let mut cut = from > 0;
    if kept.len() <= max {
        return (kept, cut);
    }
    cut = true;
    let mut at = kept.len() - max;
    while !kept.is_char_boundary(at) {
        at += 1;
    }
    (kept[at..].to_string(), cut)
}

/// Builds one block's fields, noting whether any string was cut.
struct Fields {
    map: Map<String, Value>,
    cut: bool,
}

impl Fields {
    fn new(kind: &str) -> Fields {
        let mut map = Map::new();
        map.insert("type".into(), json!(kind));
        Fields { map, cut: false }
    }

    fn set(&mut self, k: &str, v: Value) -> &mut Self {
        self.map.insert(k.into(), v);
        self
    }

    fn text(&mut self, k: &str, s: &str, max: usize) -> &mut Self {
        let v = self.cut_text(s, max);
        self.set(k, json!(v))
    }

    fn cut_text(&mut self, s: &str, max: usize) -> String {
        let (s, was) = cut(s, max);
        self.cut |= was;
        s
    }

    fn done(self) -> Value {
        let mut map = self.map;
        if self.cut {
            map.insert("cut".into(), json!(true));
        }
        fit(Value::Object(map), BLOCK_MAX)
    }
}

fn asked(state: AskState) -> &'static str {
    match state {
        AskState::Waiting => "waiting",
        AskState::Allowed => "allowed",
        AskState::Denied => "denied",
        AskState::NotNeeded => "not_needed",
    }
}

/// One block as the page draws it, without its `i`.
pub fn block(b: &Block) -> Value {
    match b {
        Block::Prompt(text) => {
            let mut f = Fields::new("prompt");
            f.text("text", text, 16 * KB);
            f.done()
        }
        Block::Images(list) => {
            let list: Vec<Value> = list
                .iter()
                .map(|im| {
                    let (w, h) = im
                        .size
                        .map_or((Value::Null, Value::Null), |(w, h)| (json!(w), json!(h)));
                    // Counts only for now: thumbnails come with a decoder.
                    json!({"media": im.media_type, "w": w, "h": h, "thumb": null})
                })
                .collect();
            let mut f = Fields::new("images");
            f.set("list", json!(list));
            f.done()
        }
        Block::Reply(text) => {
            let mut f = Fields::new("reply");
            f.text("md", text, 64 * KB);
            f.done()
        }
        Block::Thinking(text) => {
            let mut f = Fields::new("thinking");
            f.set("line", json!(thinking_line(text)));
            f.text("text", text, 8 * KB);
            f.done()
        }
        Block::Tools(steps) => tools(steps),
        Block::Ask {
            request_id,
            tool,
            summary,
            shown,
            suggestions,
            state,
            ..
        } => {
            let mut f = Fields::new("ask");
            let lines: Vec<&str> = shown.lines().collect();
            let mut text = lines[..lines.len().min(ASK_LINES)].join("\n");
            f.cut |= lines.len() > ASK_LINES;
            text = f.cut_text(&text, 4 * KB);
            f.set("req", json!(request_id))
                .set("tool", json!(tool))
                .set("title", json!(ask_title(tool)))
                .set("summary", json!(summary))
                .set("shown", json!(text))
                .set(
                    "always",
                    json!(suggestions.as_array().is_some_and(|a| !a.is_empty())),
                )
                .set("state", json!(asked(*state)));
            f.done()
        }
        Block::Question {
            request_id,
            questions,
            answers,
            state,
            ..
        } => {
            let mut f = Fields::new("question");
            f.cut |= questions.len() > QUESTIONS;
            let mut qs = Vec::new();
            for q in questions.iter().take(QUESTIONS) {
                f.cut |= q.options.len() > OPTIONS;
                let options: Vec<Value> = (q.options.iter().take(OPTIONS))
                    .map(|o| {
                        json!({
                            "label": f.cut_text(&o.label, 200),
                            "desc": f.cut_text(&o.description, KB),
                            "preview": f.cut_text(&o.preview, 2 * KB),
                        })
                    })
                    .collect();
                qs.push(json!({
                    "q": f.cut_text(&q.question, 2 * KB),
                    "header": q.header,
                    "multi": q.multi_select,
                    "options": options,
                }));
            }
            let answers: Vec<String> = (0..qs.len())
                .map(|i| answers.get(i).cloned().unwrap_or_default())
                .collect();
            f.set("req", json!(request_id))
                .set("questions", json!(qs))
                .set("answers", json!(answers))
                .set("state", json!(asked(*state)));
            f.done()
        }
        Block::Plan {
            request_id,
            plan,
            state,
            feedback,
            ..
        } => {
            let mut f = Fields::new("plan");
            f.set("req", json!(request_id));
            f.text("md", plan, 64 * KB);
            f.set("state", json!(asked(*state)));
            f.text("feedback", feedback, 2 * KB);
            f.done()
        }
        Block::Footer {
            duration_ms,
            ending,
            at,
            ..
        } => {
            let mut f = Fields::new("footer");
            let how = match ending {
                Ending::Done => "done",
                Ending::Stopped => "stopped",
                Ending::Failed => "failed",
            };
            f.set("line", json!(footer_line(*duration_ms, *ending)))
                .set("ending", json!(how))
                .set("ms", json!(duration_ms))
                .set("at", json!(at));
            f.done()
        }
        Block::Aside {
            question,
            answer,
            failed,
            ..
        } => {
            let mut f = Fields::new("aside");
            f.text("q", question, 16 * KB);
            let a = answer.as_ref().map(|a| f.cut_text(a, 16 * KB));
            f.set("a", json!(a)).set("failed", json!(failed));
            f.done()
        }
        Block::Shell(r) => {
            let mut f = Fields::new("shell");
            f.text("cmd", &r.command, 16 * KB);
            let (out, was) = tail(&r.output, OUT_LINES, 2 * KB);
            f.cut |= was;
            f.set("out", json!(out))
                .set("code", json!(r.code))
                .set("running", json!(r.running));
            f.done()
        }
        Block::Raw(_) => Fields::new("none").done(),
        Block::Notice(_) | Block::SignIn(_) | Block::Mcp(_) | Block::Elicitation(_) => notice(b),
    }
}

/// A notice, or what only the PC can show, as the one line the 0.39
/// screen gives it.
fn notice(b: &Block) -> Value {
    let kind = match b {
        Block::Notice(Notice::Compacted { .. }) => "compacted",
        Block::Notice(Notice::Retrying { .. }) => "retrying",
        Block::Notice(Notice::CommandOutput(_)) => "output",
        Block::Notice(Notice::Info(_)) => "info",
        Block::Notice(Notice::Refused(_)) => "refused",
        Block::Notice(Notice::ApiError { .. }) => "api_error",
        _ => "other",
    };
    let mut lines = Vec::new();
    afar::block(b, &mut lines);
    if lines.is_empty() {
        return Fields::new("none").done();
    }
    let mut f = Fields::new("notice");
    let text = match b {
        Block::Notice(Notice::CommandOutput(t) | Notice::Info(t)) => Some(t.as_str()),
        _ => None,
    };
    let line = match text {
        Some(_) => lines[0].clone(),
        None => (lines.iter())
            .map(|l| l.trim_start_matches('\u{2500}').trim())
            .collect::<Vec<_>>()
            .join("; "),
    };
    f.set("kind", json!(kind));
    f.text("line", &line, 2 * KB);
    match text {
        Some(t) => f.text("text", t, 8 * KB),
        None => f.set("text", Value::Null),
    };
    f.done()
}

fn tools(steps: &[Step]) -> Value {
    let mut f = Fields::new("tools");
    let (state, failed) = match run_state(steps) {
        RunState::Running => ("running", None),
        RunState::Stopped => ("stopped", None),
        RunState::Done(n) => ("done", Some(n)),
    };
    let failed = failed.unwrap_or_else(|| {
        (steps.iter())
            .filter(|s| s.state == StepState::Failed)
            .count()
    });
    let more = steps.len().saturating_sub(STEPS_SHOWN);
    let shown: Vec<Value> = steps[more..].iter().map(|s| step(s, &mut f)).collect();
    f.set("summary", json!(run_summary(steps)))
        .set("state", json!(state))
        .set("failed", json!(failed))
        .set("steps", json!(shown))
        .set("more", json!(more));
    f.done()
}

fn step(s: &Step, f: &mut Fields) -> Value {
    let line = step_line(s);
    let state = match s.state {
        StepState::Running => "running",
        StepState::Done => "done",
        StepState::Failed => "failed",
        StepState::Stopped => "stopped",
    };
    let exited = matches!(
        s.result.as_ref().map(|r| &r.kind),
        Some(ResultKind::Shell(r)) if r.exit_code.is_some_and(|c| c != 0)
    );
    let out = (s.state == StepState::Failed || exited).then(|| {
        let (out, was) = tail(&s.output, OUT_LINES, 2 * KB);
        f.cut |= was;
        out
    });
    let pills: Vec<Value> = (line.pills.iter())
        .map(|(text, tone)| json!({"text": text, "error": *tone == Tone::Error}))
        .collect();
    let lane = s.lane.as_ref().map(|l| {
        json!({
            "agent": l.agent_type,
            "steps": l.steps.len(),
            "working": l.working,
            "progress": f.cut_text(&l.progress, 2 * KB),
        })
    });
    json!({
        "tool": s.tool,
        "tag": line.tag,
        "line": f.cut_text(&line.label, 2 * KB),
        "meta": line.meta,
        "pills": pills,
        "state": state,
        "out": out,
        "lane": lane,
    })
}

/// `v` with its longest strings halved until its JSON is under `max`,
/// marked `cut`: the last resort when a block's own caps leave it too big,
/// such as a run of fifty long commands. The size is kept by what each
/// halving takes off rather than by writing the whole block out again.
pub fn fit(mut v: Value, max: usize) -> Value {
    loop {
        let mut size = v.to_string().len();
        if size < max {
            return v;
        }
        while size >= max {
            let Some(s) = longest(&mut v) else {
                return v;
            };
            let before = quoted_len(s);
            let (half, _) = cut(s, s.len() / 2);
            *s = half;
            size -= before - quoted_len(s);
            if v.get("cut").is_none() {
                size += r#","cut":true"#.len();
            }
            v["cut"] = json!(true);
        }
        // Checked whole once more, in case the reckoning was off.
    }
}

/// How long `s` is as a JSON string, quotes and escapes and all.
fn quoted_len(s: &str) -> usize {
    serde_json::to_string(s).map_or(s.len() + 2, |q| q.len())
}

fn longest(v: &mut Value) -> Option<&mut String> {
    let mut best: Option<&mut String> = None;
    let mut stack = vec![v];
    while let Some(v) = stack.pop() {
        match v {
            Value::String(s) if best.as_ref().is_none_or(|b| s.len() > b.len()) => best = Some(s),
            Value::Array(a) => stack.extend(a.iter_mut()),
            Value::Object(o) => stack.extend(o.values_mut()),
            _ => {}
        }
    }
    best.filter(|s| !s.is_empty())
}

/// The Folio's state, sent whole in every message.
pub fn state(f: &Folio) -> Map<String, Value> {
    let todos: Vec<Value> = (f.todos.iter().take(TODOS))
        .map(|t| {
            let state = match t.status {
                TodoStatus::Pending => "pending",
                TodoStatus::InProgress => "doing",
                TodoStatus::Completed => "done",
            };
            json!({
                "text": cut(&t.content, 200).0,
                "active": cut(&t.active_form, 200).0,
                "state": state,
            })
        })
        .collect();
    let queued: Vec<Value> = (f.queued.iter().take(QUEUED))
        .map(|q| json!({"text": cut(&q.text, 200).0, "images": q.images.len()}))
        .collect();
    let mode = match f.permission_mode() {
        "" => "default",
        m => m,
    };
    let context = f
        .context
        .as_ref()
        .map(|c| json!({"used": c.used, "limit": c.limit}));
    let mut m = Map::new();
    m.insert("busy".into(), json!(f.busy));
    m.insert("status".into(), json!(f.status));
    m.insert("model".into(), json!(f.model));
    m.insert("mode".into(), json!(mode));
    m.insert("todos".into(), json!(todos));
    m.insert("context".into(), json!(context));
    m.insert("queued".into(), json!(queued));
    m
}

/// What one phone was last sent of the Folio it watches.
#[derive(Debug, Default)]
pub struct Sent {
    /// The last message's number, counted from 1 since `watch` or
    /// `folio_sync`.
    seq: u64,
    /// The lowest index the phone holds; None until the first message.
    first: Option<usize>,
    /// Each block's fingerprint as last sent, by index; None where the
    /// phone holds nothing.
    prints: Vec<Option<u64>>,
    /// The length and state last sent.
    len: usize,
    state: u64,
    /// The next message goes even when nothing changed.
    owed: bool,
}

impl Sent {
    /// Starts over, as on `watch` and `folio_sync`.
    pub fn reset(&mut self) {
        *self = Sent::default();
    }

    /// Whether nothing was sent since the last reset, when the next
    /// message goes at once whatever the pace.
    pub fn fresh(&self) -> bool {
        self.first.is_none()
    }

    /// Makes the next [`Sent::messages`] send one even when nothing
    /// changed: a page told the session paused learns it runs again from
    /// the first `folio` after, and a Folio that came back as it was would
    /// otherwise send none.
    pub fn again(&mut self) {
        self.owed = true;
    }

    /// The `folio` messages that bring the phone up to `view`: every
    /// block from the first index that fits a page after a reset, else
    /// only what changed, split so each message stays under
    /// [`MESSAGE_MAX`], every part but the last saying `"more":true`.
    /// Nothing when nothing changed.
    pub fn messages(&mut self, id: &str, view: &View) -> Vec<Value> {
        let len = view.blocks.len();
        let mut first = match self.first {
            // A conversation cleared below what the phone holds starts
            // the phone over too.
            Some(first) if first <= len => first,
            _ => {
                self.prints.clear();
                page_start(&view.prints, len)
            }
        };
        self.prints.resize(len, None);
        let mut changed: Vec<usize> = (first..len)
            .filter(|&i| self.prints[i] != Some(view.prints[i].0))
            .collect();
        // More blocks the phone never had below the newest page than a
        // page holds, as when a cleared conversation fills again or a
        // resume loads its whole history: the phone starts over at the
        // newest page instead, and older blocks come on asking, as after a
        // watch. Blocks it holds that changed are sent whatever their
        // number, since it already shows them. What `folio_more` asked for
        // is never more than a page, so it is sent.
        let page = page_start(&view.prints, len);
        let below: Vec<usize> = (changed.iter().copied())
            .filter(|&i| i < page && self.prints[i].is_none())
            .collect();
        if below.len() > PAGE_BLOCKS
            || below.iter().map(|&i| view.prints[i].1).sum::<usize>() > PAGE_BYTES
        {
            self.prints.iter_mut().for_each(|p| *p = None);
            first = page;
            changed = (first..len).collect();
        }
        let fresh = self.first != Some(first);
        self.first = Some(first);
        let state = hash(&Value::Object(view.state.clone()).to_string());
        let owed = std::mem::take(&mut self.owed);
        if !fresh && !owed && changed.is_empty() && self.len == len && self.state == state {
            return Vec::new();
        }
        self.len = len;
        self.state = state;
        for &i in &changed {
            self.prints[i] = Some(view.prints[i].0);
        }
        let mut chunks: Vec<Vec<usize>> = vec![Vec::new()];
        let mut size = 0;
        for i in changed {
            let n = view.prints[i].1 + 10;
            let last = chunks.last_mut().expect("never empty");
            if !last.is_empty() && size + n >= MESSAGE_MAX - state_room(view) {
                chunks.push(vec![i]);
                size = n;
            } else {
                last.push(i);
                size += n;
            }
        }
        let parts = chunks.len();
        chunks
            .into_iter()
            .enumerate()
            .map(|(n, chunk)| {
                self.seq += 1;
                let blocks: Vec<Value> = chunk
                    .into_iter()
                    .map(|i| {
                        let mut b = (*view.blocks[i]).clone();
                        b["i"] = json!(i);
                        b
                    })
                    .collect();
                let mut m = view.state.clone();
                m.insert("t".into(), json!("folio"));
                m.insert("id".into(), json!(id));
                m.insert("seq".into(), json!(self.seq));
                m.insert("len".into(), json!(len));
                m.insert("first".into(), json!(first));
                m.insert("blocks".into(), json!(blocks));
                // The page holds its gap check until the last part, which
                // alone leaves every index from `first` accounted for.
                if n + 1 < parts {
                    m.insert("more".into(), json!(true));
                }
                Value::Object(m)
            })
            .collect()
    }

    /// `folio_more`: lowers the first index held to take in the older
    /// blocks below `before` that fit a page, so the next
    /// [`Sent::messages`] sends them. False when there are none.
    pub fn more(&mut self, before: usize, view: &View) -> bool {
        let Some(first) = self.first else {
            return false;
        };
        let below = before.min(first).min(view.prints.len());
        if below == 0 {
            return false;
        }
        let from = page_start(&view.prints[..below], below);
        let to = first.min(self.prints.len());
        for p in &mut self.prints[from..to] {
            *p = None;
        }
        self.first = Some(from);
        true
    }
}

/// Room left in a message for its state fields and the rest beside the
/// blocks.
fn state_room(view: &View) -> usize {
    Value::Object(view.state.clone()).to_string().len() + 256
}

/// The lowest index whose blocks up to `end`, newest first, fit a page:
/// [`PAGE_BYTES`] of JSON and [`PAGE_BLOCKS`] blocks. At least one block.
fn page_start(prints: &[(u64, usize)], end: usize) -> usize {
    let mut size = 0;
    let mut from = end;
    while from > 0 && end - from < PAGE_BLOCKS {
        let n = prints[from - 1].1;
        if from < end && size + n > PAGE_BYTES {
            break;
        }
        size += n;
        from -= 1;
    }
    from
}

/// A command from a phone that acts on a Folio.
#[derive(Debug, Clone, PartialEq)]
pub enum Act {
    Answer {
        req: String,
        /// `allow`, `always` or `deny`.
        reply: String,
        text: String,
    },
    Pick {
        req: String,
        answers: Vec<Vec<String>>,
        decline: bool,
    },
    Plan {
        req: String,
        /// `approve`, `approve_edits` or `keep`.
        how: String,
        text: String,
    },
    Send {
        text: String,
        images: Vec<ImageData>,
    },
    Stop,
}

/// The commands, by their `t`.
pub const ACTS: [&str; 5] = [
    "folio_answer",
    "folio_pick",
    "folio_plan",
    "folio_send",
    "folio_stop",
];

/// What `folio_answer`'s `reply` and `folio_plan`'s `do` may be.
const REPLIES: [&str; 3] = ["allow", "always", "deny"];
const PLANS: [&str; 3] = ["approve", "approve_edits", "keep"];

/// Reads one of [`ACTS`]. Err with what to answer for a picture that is
/// not what it says, a send too large or a choice the protocol does not
/// have; None for a message that is not one at all.
pub fn act(msg: &Value) -> Option<Result<Act, &'static str>> {
    let s = |k: &str| msg[k].as_str().unwrap_or_default().to_string();
    let act = match msg["t"].as_str()? {
        "folio_answer" => {
            let reply = s("reply");
            if !REPLIES.contains(&reply.as_str()) {
                return Some(Err(BAD_COMMAND));
            }
            Act::Answer {
                req: s("req"),
                reply,
                text: s("text"),
            }
        }
        "folio_pick" => Act::Pick {
            req: s("req"),
            answers: (msg["answers"].as_array().into_iter().flatten())
                .map(|a| {
                    (a.as_array().into_iter().flatten())
                        .filter_map(|p| p.as_str().map(str::to_string))
                        .collect()
                })
                .collect(),
            decline: msg["decline"].as_bool().unwrap_or(false),
        },
        "folio_plan" => {
            let how = s("do");
            if !PLANS.contains(&how.as_str()) {
                return Some(Err(BAD_COMMAND));
            }
            Act::Plan {
                req: s("req"),
                how,
                text: s("text"),
            }
        }
        "folio_send" => match images(&msg["images"], s("text").len()) {
            Ok(images) => Act::Send {
                text: s("text"),
                images,
            },
            Err(e) => return Some(Err(e)),
        },
        "folio_stop" => Act::Stop,
        _ => return None,
    };
    Some(Ok(act))
}

/// The pictures of a `folio_send`, each checked to be what it says.
fn images(list: &Value, text: usize) -> Result<Vec<ImageData>, &'static str> {
    let list = list.as_array().map(Vec::as_slice).unwrap_or_default();
    if list.len() > SEND_IMAGES {
        return Err(TOO_LARGE);
    }
    let mut size = text;
    let mut out = Vec::new();
    for im in list {
        let (Some(media), Some(data)) = (im["media"].as_str(), im["data"].as_str()) else {
            return Err(BAD_IMAGE);
        };
        size += data.len();
        if size > SEND_MAX {
            return Err(TOO_LARGE);
        }
        let bytes = crate::release::base64_decode(data).ok_or(BAD_IMAGE)?;
        if super::image_type(&bytes) != Some(media) {
            return Err(BAD_IMAGE);
        }
        out.push(ImageData {
            media_type: media.to_string(),
            base64: data.trim().to_string(),
        });
    }
    Ok(out)
}

/// Carries out `act` on the Folio: what to write to the CLI, as typing
/// from afar does, or why not.
pub fn apply(f: &mut Folio, act: &Act) -> Result<Vec<Typed>, &'static str> {
    let waits = |f: &Folio, req: &str| f.pending_asks().contains(&req);
    let line = match act {
        Act::Answer { req, reply, text } => {
            if !waits(f, req) {
                return Err(NOT_WAITING);
            }
            let always = f.blocks.iter().any(|b| {
                matches!(b, Block::Ask { request_id, suggestions, .. }
                    if request_id == req && suggestions.as_array().is_some_and(|a| !a.is_empty()))
            });
            let reply = match reply.as_str() {
                "always" if always => Reply::Always,
                "allow" | "always" => Reply::Allow,
                "deny" => Reply::Deny(text),
                _ => return Err(BAD_COMMAND),
            };
            f.reply(req, reply)
        }
        Act::Pick {
            req,
            answers,
            decline,
        } => {
            if !waits(f, req) {
                return Err(NOT_WAITING);
            }
            if *decline {
                decline_question(f, req)
            } else {
                f.answer_question(req, answers)
            }
        }
        Act::Plan { req, how, text } => {
            if !waits(f, req) {
                return Err(NOT_WAITING);
            }
            match how.as_str() {
                "approve" => f.approve_plan(req, None),
                "approve_edits" => f.approve_plan(req, Some("acceptEdits")),
                "keep" => f.keep_planning(req, text),
                _ => return Err(BAD_COMMAND),
            }
        }
        Act::Send { text, images } => {
            let text = text.trim();
            if text.is_empty() && images.is_empty() {
                return Ok(Vec::new());
            }
            // With pictures it is a message about them, not a command.
            let pick = if images.is_empty() {
                afar::model_pick(f, text)
            } else {
                None
            };
            if let Some(line) = pick {
                return Ok(vec![Typed::Write(line)]);
            }
            if f.busy {
                return Ok(vec![Typed::Write(f.queue_prompt(
                    text,
                    images,
                    Priority::Next,
                ))]);
            }
            return Ok(vec![Typed::Start(f.push_prompt_with_images(text, images))]);
        }
        Act::Stop => {
            return Ok(if f.busy {
                vec![Typed::Interrupt]
            } else {
                Vec::new()
            })
        }
    };
    // Waiting, yet not the kind of request the command answers.
    line.map(|l| vec![Typed::Write(l)]).ok_or(NOT_WAITING)
}

fn decline_question(f: &mut Folio, req: &str) -> Option<String> {
    let state = f.blocks.iter_mut().find_map(|b| match b {
        Block::Question {
            request_id, state, ..
        } if request_id == req && *state == AskState::Waiting => Some(state),
        _ => None,
    })?;
    *state = AskState::Denied;
    let input = f.input_of_request(req).unwrap_or_else(|| json!({}));
    Some(super::control_response(req, false, input))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::folio::{PromptImage, Question, QuestionOption, ShellRun, Todo};

    fn some_step(tool: &str, state: StepState, output: &str) -> Step {
        Step {
            id: tool.into(),
            tool: tool.into(),
            summary: "x".into(),
            state,
            input: json!({}),
            edit: None,
            lane: None,
            output: output.into(),
            result: None,
            images: Vec::new(),
            began: None,
            ended: None,
        }
    }

    fn of(f: &Folio) -> View {
        view(f)
    }

    #[test]
    fn each_block_type_goes_as_its_json() {
        let mut f = Folio::new();
        f.push_prompt("hello");
        f.blocks.push(Block::Images(vec![PromptImage {
            media_type: "image/png".into(),
            base64: String::new(),
            size: Some((4, 3)),
        }]));
        f.blocks.push(Block::Thinking("\nweigh it\nmore".into()));
        f.blocks.push(Block::Reply("**hi**".into()));
        f.blocks.push(Block::Tools(vec![
            some_step("Read", StepState::Done, ""),
            some_step("Bash", StepState::Failed, "a\nb\nboom"),
        ]));
        f.blocks.push(Block::Ask {
            request_id: "r1".into(),
            tool: "Bash".into(),
            summary: "ls".into(),
            shown: "ls -la".into(),
            input: json!({}),
            suggestions: json!([{"type": "addRules"}]),
            state: AskState::Waiting,
        });
        f.blocks.push(Block::Question {
            request_id: "q1".into(),
            tool_use_id: "t".into(),
            questions: vec![Question {
                question: "Which?".into(),
                options: vec![QuestionOption {
                    label: "red".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            answers: Vec::new(),
            state: AskState::NotNeeded,
        });
        f.blocks.push(Block::Plan {
            request_id: "p1".into(),
            tool_use_id: "t".into(),
            plan: "1. go".into(),
            state: AskState::Denied,
            feedback: "smaller".into(),
        });
        f.blocks.push(Block::Footer {
            duration_ms: 4321,
            ending: Ending::Done,
            usage: Default::default(),
            at: Some(9),
        });
        f.blocks.push(Block::Aside {
            request_id: "a".into(),
            question: "why?".into(),
            answer: None,
            failed: false,
        });
        f.blocks.push(Block::Shell(ShellRun {
            command: "ls".into(),
            output: "one\ntwo".into(),
            code: Some(0),
            running: false,
            sent: false,
        }));
        f.blocks.push(Block::Notice(Notice::Compacted {
            trigger: "auto".into(),
            pre_tokens: 1,
            post_tokens: None,
        }));
        f.blocks
            .push(Block::Notice(Notice::Info("Heads up\nmore".into())));
        f.blocks.push(Block::Raw("?".into()));
        let v = of(&f).blocks;
        let types: Vec<&str> = v.iter().map(|b| b["type"].as_str().unwrap()).collect();
        assert_eq!(
            types,
            [
                "prompt", "images", "thinking", "reply", "tools", "ask", "question", "plan",
                "footer", "aside", "shell", "notice", "notice", "none"
            ]
        );
        assert_eq!(v[0]["text"], "hello");
        assert!(v[0].get("cut").is_none());
        assert_eq!(
            v[1]["list"][0],
            json!({"media": "image/png", "w": 4, "h": 3, "thumb": null})
        );
        assert_eq!(v[2]["line"], "Thinking \u{b7} weigh it");
        assert_eq!(v[3]["md"], "**hi**");
        assert_eq!(v[4]["state"], "done");
        assert_eq!(v[4]["failed"], 1);
        assert_eq!(v[4]["more"], 0);
        assert_eq!(v[4]["steps"][0]["out"], Value::Null);
        assert_eq!(v[4]["steps"][1]["out"], "a\nb\nboom");
        assert_eq!(v[5]["title"], "Run a command?");
        assert_eq!(v[5]["always"], true);
        assert_eq!(v[5]["state"], "waiting");
        assert_eq!(v[6]["state"], "not_needed");
        assert_eq!(v[6]["answers"], json!([""]));
        assert_eq!(v[6]["questions"][0]["options"][0]["label"], "red");
        assert_eq!(v[7]["feedback"], "smaller");
        assert_eq!(v[8]["line"], "4.3 s");
        assert_eq!(v[8]["at"], 9);
        assert_eq!(v[9]["a"], Value::Null);
        assert_eq!(v[10]["out"], "one\ntwo");
        assert_eq!(v[11]["kind"], "compacted");
        assert_eq!(v[11]["line"], "conversation compacted (auto)");
        assert_eq!(v[11]["text"], Value::Null);
        assert_eq!(v[12]["kind"], "info");
        assert_eq!(v[12]["line"], "Heads up");
        assert_eq!(v[12]["text"], "Heads up\nmore");
    }

    #[test]
    fn long_strings_are_cut_at_a_char_boundary_and_say_so() {
        let reply = "\u{e6}".repeat(40 * KB);
        let b = block(&Block::Reply(reply));
        let md = b["md"].as_str().unwrap();
        assert!(md.len() <= 64 * KB && md.len() > 64 * KB - 2);
        assert_eq!(b["cut"], true);
        let steps: Vec<Step> = (0..80)
            .map(|_| some_step("Read", StepState::Done, ""))
            .collect();
        let b = block(&Block::Tools(steps));
        assert_eq!(b["steps"].as_array().unwrap().len(), 50);
        assert_eq!(b["more"], 30);
    }

    #[test]
    fn a_block_too_big_for_its_caps_is_cut_under_the_block_max() {
        let q = Question {
            question: "q".into(),
            options: (0..12)
                .map(|i| QuestionOption {
                    label: format!("{i}"),
                    description: "d".repeat(KB),
                    preview: "p".repeat(2 * KB),
                })
                .collect(),
            ..Default::default()
        };
        let b = block(&Block::Question {
            request_id: "q".into(),
            tool_use_id: "t".into(),
            questions: vec![q; 8],
            answers: Vec::new(),
            state: AskState::Waiting,
        });
        assert!(b.to_string().len() < BLOCK_MAX);
        assert_eq!(b["cut"], true);
        assert_eq!(b["questions"].as_array().unwrap().len(), 8);
    }

    #[test]
    fn the_state_goes_whole_and_capped() {
        let mut f = Folio::new();
        f.busy = true;
        f.todos = (0..60)
            .map(|_| Todo {
                content: "t".repeat(300),
                active_form: "a".into(),
                status: TodoStatus::InProgress,
            })
            .collect();
        let s = state(&f);
        assert_eq!(s["busy"], true);
        assert_eq!(s["mode"], "default");
        assert_eq!(s["context"], Value::Null);
        assert_eq!(s["todos"].as_array().unwrap().len(), 50);
        assert_eq!(s["todos"][0]["text"].as_str().unwrap().len(), 200);
        assert_eq!(s["todos"][0]["state"], "doing");
    }

    fn talk(n: usize, size: usize) -> Folio {
        let mut f = Folio::new();
        for i in 0..n {
            f.blocks
                .push(Block::Reply(format!("{i} {}", "x".repeat(size))));
        }
        f
    }

    fn indices(m: &Value) -> Vec<u64> {
        (m["blocks"].as_array().unwrap().iter())
            .map(|b| b["i"].as_u64().unwrap())
            .collect()
    }

    #[test]
    fn only_what_changed_is_sent_again() {
        let mut f = talk(3, 10);
        let mut sent = Sent::default();
        let ms = sent.messages("s", &of(&f));
        assert_eq!(ms.len(), 1);
        assert_eq!(
            (ms[0]["seq"].as_u64(), ms[0]["len"].as_u64()),
            (Some(1), Some(3))
        );
        assert_eq!(ms[0]["first"], 0);
        assert_eq!(indices(&ms[0]), [0, 1, 2]);
        assert!(sent.messages("s", &of(&f)).is_empty());
        f.blocks[1] = Block::Reply("changed".into());
        f.blocks.push(Block::Reply("new".into()));
        let ms = sent.messages("s", &of(&f));
        assert_eq!(indices(&ms[0]), [1, 3]);
        assert_eq!(ms[0]["seq"], 2);
        // The state alone changing sends a message with no blocks.
        f.busy = true;
        let ms = sent.messages("s", &of(&f));
        assert_eq!(indices(&ms[0]), Vec::<u64>::new());
        assert_eq!(ms[0]["busy"], true);
        // One removed from the middle shifts the rest, sent again.
        f.blocks.remove(0);
        let ms = sent.messages("s", &of(&f));
        assert_eq!(ms[0]["len"], 3);
        assert_eq!(indices(&ms[0]), [0, 1, 2]);
        sent.reset();
        assert_eq!(sent.messages("s", &of(&f))[0]["seq"], 1);
    }

    #[test]
    fn a_long_conversations_first_message_fits_a_page() {
        let f = talk(1000, 100);
        let mut sent = Sent::default();
        let ms = sent.messages("s", &of(&f));
        assert_eq!(ms.len(), 1);
        assert_eq!(ms[0]["first"], 800);
        assert!(ms[0].to_string().len() < PAGE_BYTES + 4 * KB);
        let f = talk(100, 10 * KB);
        let mut sent = Sent::default();
        let ms = sent.messages("s", &of(&f));
        let first = ms[0]["first"].as_u64().unwrap();
        assert!(first > 70 && first < 80, "{first}");
        assert!(ms[0].to_string().len() <= PAGE_BYTES + 4 * KB);
        // Older blocks come on asking, from below what the phone holds.
        assert!(sent.more(first as usize, &of(&f)));
        let ms = sent.messages("s", &of(&f));
        let lower = ms[0]["first"].as_u64().unwrap();
        assert!(lower < first);
        assert_eq!(indices(&ms[0]), (lower..first).collect::<Vec<_>>());
        assert!(sent.more(lower as usize, &of(&f)));
        sent.messages("s", &of(&f));
        assert!(!sent.more(0, &of(&f)));
    }

    #[test]
    fn many_changed_blocks_are_split_into_messages_under_the_max() {
        let f = talk(12, 60 * KB);
        let mut sent = Sent::default();
        // A page holds four of these; the rest come on asking.
        assert_eq!(sent.messages("s", &of(&f))[0]["first"], 8);
        let mut seq = 1;
        while sent.more(12, &of(&f)) {
            seq = sent.messages("s", &of(&f))[0]["seq"].as_u64().unwrap();
        }
        let mut g = talk(12, 60 * KB);
        for b in &mut g.blocks {
            if let Block::Reply(t) = b {
                t.insert(0, '!');
            }
        }
        let ms = sent.messages("s", &of(&g));
        assert!(ms.len() >= 2);
        let mut all = Vec::new();
        for (n, m) in ms.iter().enumerate() {
            assert!(m.to_string().len() < MESSAGE_MAX);
            // Every part but the last says more follow.
            let last = n + 1 == ms.len();
            assert_eq!(m.get("more"), (!last).then_some(&json!(true)));
            assert_eq!(
                (m["len"].as_u64(), m["first"].as_u64()),
                (Some(12), Some(0))
            );
            assert_eq!(m["seq"].as_u64(), Some(seq + 1 + n as u64));
            all.extend(indices(m));
        }
        assert_eq!(all, (0..12).collect::<Vec<u64>>());
    }

    #[test]
    fn a_cleared_conversation_starts_the_phone_over() {
        let f = talk(1000, 100);
        let mut sent = Sent::default();
        sent.messages("s", &of(&f));
        let f = talk(2, 10);
        let ms = sent.messages("s", &of(&f));
        assert_eq!(ms[0]["first"], 0);
        assert_eq!(indices(&ms[0]), [0, 1]);
    }

    #[test]
    fn a_conversation_refilled_past_a_page_starts_the_phone_at_the_newest_page() {
        let mut sent = Sent::default();
        sent.messages("s", &of(&talk(1000, 100)));
        // Cleared, then its history loaded again in one go.
        let ms = sent.messages("s", &of(&talk(0, 0)));
        assert_eq!(
            (ms[0]["first"].as_u64(), ms[0]["len"].as_u64()),
            (Some(0), Some(0))
        );
        let ms = sent.messages("s", &of(&talk(1000, 100)));
        assert_eq!(ms.len(), 1);
        assert_eq!(ms[0]["first"], 800);
        assert_eq!(indices(&ms[0]), (800..1000).collect::<Vec<_>>());
        assert!(ms[0].get("more").is_none());
        // A watch of a Folio still loading is the same.
        let mut sent = Sent::default();
        sent.messages("s", &of(&talk(0, 0)));
        assert_eq!(sent.messages("s", &of(&talk(1000, 100)))[0]["first"], 800);
        // A few new blocks are only appended.
        let mut sent = Sent::default();
        sent.messages("s", &of(&talk(0, 0)));
        let ms = sent.messages("s", &of(&talk(3, 10)));
        assert_eq!(
            (ms[0]["first"].as_u64(), indices(&ms[0])),
            (Some(0), vec![0, 1, 2])
        );
    }

    #[test]
    fn a_message_owed_goes_when_nothing_changed() {
        let f = talk(3, 10);
        let mut sent = Sent::default();
        sent.messages("s", &of(&f));
        assert!(sent.messages("s", &of(&f)).is_empty());
        sent.again();
        let ms = sent.messages("s", &of(&f));
        assert_eq!((ms.len(), ms[0]["seq"].as_u64()), (1, Some(2)));
        assert_eq!(indices(&ms[0]), Vec::<u64>::new());
        assert!(sent.messages("s", &of(&f)).is_empty());
    }

    #[test]
    fn only_the_blocks_that_changed_are_made_again() {
        let mut f = talk(3, 10);
        let mut made = Made::default();
        let a = view_with(&f, &mut made);
        f.blocks[1] = Block::Reply("changed".into());
        f.blocks.push(Block::Reply("new".into()));
        let b = view_with(&f, &mut made);
        assert!(Arc::ptr_eq(&a.blocks[0], &b.blocks[0]));
        assert!(Arc::ptr_eq(&a.blocks[2], &b.blocks[2]));
        assert!(!Arc::ptr_eq(&a.blocks[1], &b.blocks[1]));
        assert_eq!(b, view(&f));
        f.blocks.truncate(1);
        assert_eq!(view_with(&f, &mut made), view(&f));
    }

    fn asking() -> Folio {
        let mut f = Folio::new();
        f.push_prompt("go");
        f.blocks.push(Block::Ask {
            request_id: "r1".into(),
            tool: "Bash".into(),
            summary: "ls".into(),
            shown: "ls".into(),
            input: json!({"command": "ls"}),
            suggestions: Value::Null,
            state: AskState::Waiting,
        });
        f
    }

    #[test]
    fn an_answer_names_its_request_and_one_no_longer_waiting_is_refused() {
        let mut f = asking();
        let a = act(&json!({"t": "folio_answer", "req": "r1", "reply": "deny", "text": "use dir"}))
            .unwrap()
            .unwrap();
        let acts = apply(&mut f, &a).unwrap();
        assert!(matches!(&acts[..], [Typed::Write(l)] if l.contains("use dir")));
        assert_eq!(apply(&mut f, &a), Err(NOT_WAITING));
        // Always with no rules to add is allow.
        let mut f = asking();
        let a = act(&json!({"t": "folio_answer", "req": "r1", "reply": "always"}))
            .unwrap()
            .unwrap();
        let acts = apply(&mut f, &a).unwrap();
        assert!(
            matches!(&acts[..], [Typed::Write(l)] if l.contains("allow") && !l.contains("updatedPermissions"))
        );
    }

    #[test]
    fn an_answer_or_plan_with_no_known_choice_is_refused_not_allowed() {
        for reply in [json!(null), json!("yes"), json!("Allow")] {
            let msg = json!({"t": "folio_answer", "req": "r1", "reply": reply});
            assert_eq!(act(&msg), Some(Err(BAD_COMMAND)));
        }
        for how in [json!(null), json!("approved")] {
            let msg = json!({"t": "folio_plan", "req": "p", "do": how});
            assert_eq!(act(&msg), Some(Err(BAD_COMMAND)));
        }
        // Made some other way than from a message, still refused.
        let mut f = asking();
        let odd = Act::Answer {
            req: "r1".into(),
            reply: String::new(),
            text: String::new(),
        };
        assert_eq!(apply(&mut f, &odd), Err(BAD_COMMAND));
        assert_eq!(f.pending_asks(), ["r1"]);
        let mut f = asking();
        let allow = act(&json!({"t": "folio_answer", "req": "r1", "reply": "allow"}));
        assert!(apply(&mut f, &allow.unwrap().unwrap()).is_ok());
    }

    #[test]
    fn a_send_starts_a_turn_or_folds_into_the_one_running_and_stop_interrupts() {
        let mut f = Folio::new();
        let send = act(&json!({"t": "folio_send", "text": "fix it"}))
            .unwrap()
            .unwrap();
        assert!(matches!(
            &apply(&mut f, &send).unwrap()[..],
            [Typed::Start(_)]
        ));
        assert!(f.busy);
        assert!(
            matches!(&apply(&mut f, &send).unwrap()[..], [Typed::Write(l)] if l.contains("next"))
        );
        assert_eq!(f.queued.len(), 1);
        let stop = act(&json!({"t": "folio_stop"})).unwrap().unwrap();
        assert_eq!(apply(&mut f, &stop).unwrap(), [Typed::Interrupt]);
    }

    #[test]
    fn a_model_sent_from_a_phone_is_the_sessions_pick() {
        let mut f = Folio::new();
        let send = Act::Send {
            text: "/model opus".into(),
            images: Vec::new(),
        };
        let acts = apply(&mut f, &send).unwrap();
        let [Typed::Write(line)] = &acts[..] else {
            panic!("a pick is a request, not a prompt: {acts:?}");
        };
        let asked: Value = serde_json::from_str(line).unwrap();
        assert_eq!(asked["request"]["subtype"], "set_model");
        f.feed(
            &json!({"type": "control_response", "response": {
                "subtype": "success", "request_id": asked["request_id"],
                "response": {"model": "claude-opus-5-5"}}})
            .to_string(),
        );
        assert_eq!(f.picked.as_deref(), Some("opus"));
        assert!(!f.busy);
    }

    #[test]
    fn pictures_must_be_what_they_say_and_fit() {
        let png = crate::release::base64_encode(b"\x89PNG\r\n\x1a\nrest");
        let ok = json!({"t": "folio_send", "text": "see", "images": [{"media": "image/png", "data": png}]});
        let Some(Ok(Act::Send { images, .. })) = act(&ok) else {
            panic!("a png is taken");
        };
        assert_eq!(images[0].media_type, "image/png");
        let liar = json!({"t": "folio_send", "images": [{"media": "image/jpeg", "data": png}]});
        assert_eq!(act(&liar), Some(Err(BAD_IMAGE)));
        let junk = json!({"t": "folio_send", "images": [{"media": "image/png", "data": "!!"}]});
        assert_eq!(act(&junk), Some(Err(BAD_IMAGE)));
        let five = json!({"t": "folio_send", "images": vec![json!({"media": "image/png", "data": png}); 5]});
        assert_eq!(act(&five), Some(Err(TOO_LARGE)));
        let big = crate::release::base64_encode(&vec![0x89; 600 * KB]);
        let big = json!({"t": "folio_send", "images": [{"media": "image/png", "data": big}]});
        assert_eq!(act(&big), Some(Err(TOO_LARGE)));
    }

    #[test]
    fn a_plan_is_approved_with_edits_and_a_question_declined() {
        let mut f = Folio::new();
        f.blocks.push(Block::Plan {
            request_id: "p".into(),
            tool_use_id: "t".into(),
            plan: "1.".into(),
            state: AskState::Waiting,
            feedback: String::new(),
        });
        let a = act(&json!({"t": "folio_plan", "req": "p", "do": "approve_edits"}))
            .unwrap()
            .unwrap();
        assert!(
            matches!(&apply(&mut f, &a).unwrap()[..], [Typed::Write(l)] if l.contains("acceptEdits"))
        );
        let mut f = Folio::new();
        f.blocks.push(Block::Question {
            request_id: "q".into(),
            tool_use_id: "t".into(),
            questions: vec![Question::default()],
            answers: Vec::new(),
            state: AskState::Waiting,
        });
        let pick = act(&json!({"t": "folio_pick", "req": "q", "answers": [["red"]]}))
            .unwrap()
            .unwrap();
        let no = act(&json!({"t": "folio_pick", "req": "q", "decline": true}))
            .unwrap()
            .unwrap();
        assert!(
            matches!(&apply(&mut f, &no).unwrap()[..], [Typed::Write(l)] if l.contains("deny"))
        );
        assert_eq!(apply(&mut f, &pick), Err(NOT_WAITING));
    }
}
