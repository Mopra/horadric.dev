//! The conversation's blocks: each built once into a [`Scene`] and kept
//! until it changes, measured from those, and only the ones in view
//! drawn. Over them the selection, what a find matched and the hover;
//! above them the todo list and the find bar.
//!
//! A reply is markdown ([`flow`], [`rich`]); a run of tool steps folds to
//! one line and opens to a line a step, each opening to its command and
//! output, its diff or its subagent's lane; asks, questions and plans are
//! cards ([`cards`]).

use std::cell::{Cell, RefCell};
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use horadric_core::folio::{
    timeline, turn_map, Block, Ending, Lane, ShellRun, Step, StepState, TodoStatus,
};
use windows::core::Interface;
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap, ID2D1SolidColorBrush, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
};
use windows::Win32::UI::WindowsAndMessaging::SetTimer;
use windows_numerics::Vector2;

use super::cards;
use super::flow::{self, Pos, Pos2};
use super::rich::{self, Ctx, Fonts, Item, Scene, F};
use super::view::{self, d2d, text_format, Gfx, Hit, Palette, View, CARET_W, FONT};
use super::Chat;
use crate::field::Field;
use crate::folio_look as look;
use crate::layout::Rect;
use crate::render;
use crate::theme::{self, Color};

const TOP: f32 = 18.0;
const GAP: f32 = 18.0;
pub(super) const LINE_H: f32 = 26.0;
/// The Resume button under an ended session, with the gap above it.
const RESUME_H: f32 = 38.0;
pub(super) const STEP_H: f32 = 26.0;
const FOOTER_H: f32 = 18.0;
/// A prompt's plate: the room around its text, and how much of the
/// column it may take, so the human's turn always sits off to the right.
const PLATE_X: f32 = 20.0;
const PLATE_Y: f32 = 14.0;
const PLATE_SHARE: f32 = 0.72;
/// How far a step's detail and a lane sit in from their line.
pub(super) const NEST: f32 = 22.0;
/// Shell output shows its last lines until "show all".
pub(super) const OUTPUT_LINES: usize = 14;
/// A diff shows its first rows until "show all".
pub(super) const DIFF_ROWS: usize = 40;
/// A prompt's thumbnail fits in this, in DIPs.
pub(super) const THUMB_W: f32 = 180.0;
pub(super) const THUMB_H: f32 = 135.0;
/// What a raw line shows of itself.
const RAW_MAX: usize = 400;
/// The find bar's width.
const FIND_W: f32 = 320.0;
/// About how many blocks a transcript shows, and lays out, at a time; the
/// rest wait behind "Show earlier messages".
pub(super) const SHOWN: usize = 300;
/// How long the column's width must hold before the conversation is laid
/// out at it again.
const SETTLE_AFTER: Duration = Duration::from_millis(120);
/// Room for that line at the top.
const EARLIER_H: f32 = 30.0;
/// How long a Copy button says Copied after its click.
const COPIED_FOR: Duration = Duration::from_millis(1500);
/// The todo list's head, and each of its rows when open.
const TODO_HEAD: f32 = 34.0;
const TODO_ROW: f32 = 22.0;
/// The todo list's progress bar, slim enough to read as a measure.
const TODO_BAR_W: f32 = 72.0;

/// What a click on a part of the transcript does, beyond folding a block
/// and answering an ask once.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Act {
    Copy(String),
    /// A web address, to the project's browser.
    Link(String),
    /// A file named in a reply, to the file viewer.
    Path(String, Option<u32>),
    /// A prompt's image by block and place, to the system's viewer.
    Image(usize, usize),
    /// A step opened or closed, by its tool use id.
    Step(String),
    /// A folded run's agent at work: the run and that step opened.
    Agent(usize, String),
    /// All of a step's output or diff, or back to its end.
    All(String),
    /// Ask: allow, and add its suggested rules.
    Always(String),
    /// Edit ask: open the field holding the text it writes, or let it
    /// land with what the field holds.
    Change(String),
    /// Edit ask: a row of its diff, by its place in the rows, clicked to
    /// comment on (with Shift, stretching the comment being written).
    Line(String, usize),
    /// Edit ask: keep the comment being written.
    Note(String),
    /// Edit ask: drop comment `.1`, or the one being written when None.
    Unnote(String, Option<usize>),
    /// Edit ask: deny it with its comments as the reason.
    SendNotes(String),
    /// Ask: open the reason field, or deny with what it holds.
    Deny(String),
    /// Ask or plan: close the field without answering.
    Cancel(String),
    /// Question: option `.2` of question `.1` picked or unpicked.
    Pick(String, usize, usize),
    Submit(String),
    /// Plan: approved, into a mode when given.
    Approve(String, Option<&'static str>),
    /// Plan: open the feedback field, or send it back with what it holds.
    Keep(String),
    /// A text field takes the keyboard.
    Field(String),
    Todos,
    /// Sign-in card, by its block: log in, open its page, send the code
    /// in its field, close it.
    SignIn(usize),
    SignInPage(usize),
    SignInCode(usize),
    SignInCancel(usize),
    /// On an MCP card or an MCP server's question.
    Mcp(super::mcp::Do),
    /// A table wider than its view, by its slide key: the wheel over it
    /// slides it sideways. A click on it does nothing of its own, so a
    /// selection still starts on its cells.
    Table(String),
    /// A wide table's scroll indicator, by its slide key: its thumb is
    /// dragged, and a press beside it jumps there. The view handles it.
    TableBar(String),
    /// More of the conversation above what shows.
    Earlier,
    FindPrev,
    FindNext,
    FindClose,
    /// An ended session starts again on its conversation.
    Resume,
    /// A prompt, by its block, taken back into the composer to change and
    /// send again as a fork of the conversation there.
    Edit(usize),
    /// The conversation and its files go back to before a prompt, by its
    /// block, which waits in the composer.
    Rewind(usize),
    /// A step on a turn's map: its run and the steps down to it opened,
    /// by the run's block and the path of step ids.
    MapStep(usize, Vec<String>),
    /// A turn's files lit in the Arcane Sanctuary, by the turn's footer.
    Light(usize),
    /// An image a step's result carried, by the step's id and its place.
    StepImage(String, usize),
}

/// A text field on a card or the find bar's, by its id.
pub(super) fn deny_field(id: &str) -> String {
    format!("deny:{id}")
}
pub(super) fn change_field(id: &str) -> String {
    format!("change:{id}")
}
pub(super) fn note_field(id: &str) -> String {
    format!("note:{id}")
}
pub(super) fn keep_field(id: &str) -> String {
    format!("keep:{id}")
}
pub(super) fn other_field(id: &str, q: usize) -> String {
    format!("other{q}:{id}")
}
pub(super) const FIND_FIELD: &str = "find";

/// The find bar: what is looked for and where it was found.
pub(super) struct Find {
    pub(super) field: Field,
    pub(super) hits: Vec<Pos2>,
    /// Which hit is the current one.
    pub(super) at: usize,
    /// The query and the text's size the hits are for, so they are found
    /// again only when either changes.
    pub(super) for_: (String, usize),
}

/// What the human has done to the transcript: steps opened, fields typed
/// in, picks, the selection, the find.
#[derive(Default)]
pub(super) struct State {
    /// Steps opened or closed by a click, against their default: a failed
    /// one opens by itself.
    pub(super) flipped: HashSet<String>,
    /// Steps showing all their output or diff.
    pub(super) all: HashSet<String>,
    pub(super) fields: HashMap<String, Field>,
    /// The field with the keyboard, the composer's when None.
    pub(super) focus: Option<String>,
    /// Whether the pane has the keyboard at all: without it no field
    /// shows a caret or a lit rim, whichever one `focus` names.
    pub(super) keys: bool,
    /// The caret's half of its blink this frame: shown or not.
    pub(super) caret_lit: bool,
    /// Asks whose deny reason is open, plans whose feedback is.
    pub(super) denying: HashSet<String>,
    pub(super) keeping: HashSet<String>,
    /// Edit asks whose text is open to change.
    pub(super) changing: HashSet<String>,
    /// Edit asks' line comments, by request id.
    pub(super) reviews: HashMap<String, super::comments::Review>,
    /// Per question card, per question, the options picked.
    pub(super) picks: HashMap<String, Vec<BTreeSet<usize>>>,
    /// The question card number keys go to this frame, by request id, so
    /// it alone shows its key caps.
    pub(super) keyed: Option<String>,
    pub(super) todos_open: bool,
    /// Every block and step open, each step with when it ran.
    pub(super) verbose: bool,
    pub(super) sel: Option<(Pos, Pos)>,
    pub(super) dragging: bool,
    pub(super) mouse: Option<(f32, f32)>,
    pub(super) find: Option<Find>,
    /// A block to bring to the top of the view once it is measured.
    pub(super) reveal: Option<usize>,
    /// A block folded or opened from near its end, and where on the glass
    /// its bottom was: it is kept there, so what was clicked stays under
    /// the pointer rather than the page jumping by the fold.
    pub(super) anchor: Option<(usize, f32)>,
    /// The first block shown, None until the first frame picks one.
    pub(super) from: Option<usize>,
    /// From the last frame: each block's top in the content, the prompts'
    /// blocks, and the text in view with where it was drawn.
    pub(super) tops: Vec<f32>,
    pub(super) prompts: Vec<usize>,
    pub(super) shown: Vec<(Rect, usize, u32)>,
    pub(super) area: Rect,
    /// The last thing a Copy button copied, so the button can say so.
    pub(super) copied: Option<Copied>,
}

/// What a Copy button copied, from which block, and when.
pub(super) struct Copied {
    key: u64,
    block: Option<usize>,
    at: Instant,
}

impl Copied {
    pub(super) fn new(text: &str, block: Option<usize>, at: Instant) -> Copied {
        Copied {
            key: copy_key(text),
            block,
            at,
        }
    }
}

thread_local! {
    /// The copy whose button still says Copied, by [`copy_key`]. Set by
    /// the transcript before it builds, since a block's scene is built
    /// from its text alone, as code's fold state is.
    static COPIED: Cell<Option<u64>> = const { Cell::new(None) };
}

fn copy_key(text: &str) -> u64 {
    let mut h = DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

/// How much longer a copy made `at` is shown as made, None once it is not.
fn copy_left(at: Instant, now: Instant) -> Option<Duration> {
    COPIED_FOR
        .checked_sub(now.saturating_duration_since(at))
        .filter(|d| !d.is_zero())
}

/// Whether a Copy button for `text` should say Copied now. Only the block
/// the copy was made in is built again when it starts and stops, so this
/// is read while building.
pub(super) fn copied(text: &str) -> bool {
    COPIED.get() == Some(copy_key(text))
}

impl State {
    pub(super) fn field(&mut self, id: &str) -> &mut Field {
        self.fields
            .entry(id.to_string())
            .or_insert_with(|| Field::new("", true, 4000))
    }

    pub(super) fn text(&self, id: &str) -> &str {
        self.fields.get(id).map_or("", |f| f.text.as_str())
    }
}

/// A block built, and what it was built from.
struct Built {
    stamp: u64,
    scene: Scene,
    /// A reply's paragraphs, each with its scene, so a streaming reply
    /// lays out only the paragraph that changed.
    paras: Vec<(flow::Para, Scene)>,
    /// The code blocks open when it was built: its paragraphs are not
    /// kept once that changes, a code block's fold being in its scene.
    code_open: u64,
    /// Built while a Copy button in it said Copied.
    copy: bool,
    /// The folders that did not answer for a picture in it. It is built
    /// again once one does, and not before: a dead one would have it built
    /// on every paint.
    late: Vec<PathBuf>,
    /// Its runes that turn while what they stand for runs, taken out of
    /// the scene: the view turns them on its clock, where the scene would
    /// only move on when content arrived.
    live: Vec<view::LiveRune>,
}

impl Built {
    fn picture_came(&self) -> bool {
        self.late.iter().any(|dir| crate::folders::answers(dir))
    }
}

/// Marks a rune for [`live_runes`] to take out of its scene: its number
/// with the top bit set, a bit no rune's own number reaches.
pub(super) const LIVE: usize = 1 << (usize::BITS - 1);

/// Takes the runes marked [`LIVE`] out of `s`, their numbers unmarked.
fn live_runes(s: &mut Scene) -> Vec<view::LiveRune> {
    let mut live = Vec::new();
    s.items.retain(|item| match *item {
        Item::Rune(n, x, y, size, c, w) if n & LIVE != 0 => {
            live.push((n & !LIVE, x, y, size, c, w));
            false
        }
        _ => true,
    });
    live
}

/// Decoded thumbnails by block and image, None where one would not decode.
type Thumbs = HashMap<(usize, usize), Option<(ID2D1Bitmap, u32, u32)>>;

/// What is kept between frames for drawing.
#[derive(Default)]
pub(super) struct Cache {
    /// The render target and colours the scenes were built for.
    made_for: (usize, [u32; 2], String),
    /// The column width and the room beside it the scenes were built at
    /// (a wide table runs out into that room), and the last pair asked
    /// for with when it changed, to tell a drag from a settled size.
    built_w: (f32, f32),
    asked_w: (f32, f32),
    asked_at: Option<Instant>,
    fonts: Option<Fonts>,
    brushes: RefCell<HashMap<u32, ID2D1SolidColorBrush>>,
    blocks: Vec<Option<Built>>,
    /// Decoded thumbnails by block and image.
    thumbs: Thumbs,
    /// A step's result images, decoded, by step id and place.
    step_thumbs: rich::StepThumbs,
}

impl Cache {
    /// The folders its pictures still wait for.
    pub(super) fn late(&self) -> impl Iterator<Item = &PathBuf> {
        self.blocks.iter().flatten().flat_map(|b| &b.late)
    }

    /// Whether a picture that was missing can be shown now.
    pub(super) fn picture_came(&self) -> bool {
        self.blocks.iter().flatten().any(Built::picture_came)
    }

    /// How tall block `block` was last built, None when it is not built.
    pub(super) fn height(&self, block: usize) -> Option<f32> {
        Some(self.blocks.get(block)?.as_ref()?.scene.h)
    }

    pub(super) fn unit(&self, block: usize, unit: u32) -> Option<&rich::Unit> {
        let b = self.blocks.get(block)?.as_ref()?;
        b.scene.units.get(unit as usize)
    }

    /// Every piece of text in the transcript, in order.
    pub(super) fn texts(&self) -> Vec<flow::Text<'_>> {
        (self.blocks.iter().enumerate())
            .filter_map(|(i, b)| Some((i, b.as_ref()?)))
            .flat_map(|(i, b)| {
                (b.scene.units.iter().enumerate()).map(move |(k, u)| flow::Text {
                    block: i,
                    unit: k as u32,
                    text: &u.text,
                })
            })
            .collect()
    }
}

/// The transcript's state and cache, kept with its chat.
#[derive(Default)]
pub(super) struct Ui {
    pub(super) state: State,
    pub(super) cache: Cache,
}

impl Ui {
    /// The conversation was emptied: nothing kept by block, step or field
    /// applies to what comes next.
    pub(super) fn forget(&mut self) {
        let st = &self.state;
        self.state = State {
            keys: st.keys,
            caret_lit: st.caret_lit,
            mouse: st.mouse,
            area: st.area,
            todos_open: st.todos_open,
            verbose: st.verbose,
            ..State::default()
        };
        self.cache.blocks.clear();
        self.cache.thumbs.clear();
    }
}

fn key_of(c: Color) -> u32 {
    let k = |v: f32| (v.clamp(0.0, 1.0) * 255.0) as u32;
    k(c.r) << 24 | k(c.g) << 16 | k(c.b) << 8 | k(c.a)
}

fn hash_str(h: &mut DefaultHasher, s: &str) {
    s.hash(h);
}

fn hash_step(h: &mut DefaultHasher, s: &Step, st: &State) {
    hash_str(h, &s.id);
    hash_str(h, &s.summary);
    (s.state as u8).hash(h);
    s.output.len().hash(h);
    s.images.len().hash(h);
    (s.began, s.ended).hash(h);
    // A result can land without the tail or the state changing.
    if let Some(r) = &s.result {
        (r.text.len(), r.error).hash(h);
    }
    hash_str(h, s.input["command"].as_str().unwrap_or_default());
    if let Some(e) = &s.edit {
        (e.added, e.removed, e.hunks.len(), e.changes.len()).hash(h);
    }
    st.flipped.contains(&s.id).hash(h);
    st.all.contains(&s.id).hash(h);
    if let Some(l) = &s.lane {
        hash_lane(h, l, st);
    }
}

fn hash_lane(h: &mut DefaultHasher, l: &Lane, st: &State) {
    hash_str(h, &l.agent_type);
    l.text.len().hash(h);
    hash_str(h, &l.progress);
    (l.tokens, l.tool_uses, l.working).hash(h);
    for s in &l.steps {
        hash_step(h, s, st);
    }
}

fn hash_field(h: &mut DefaultHasher, st: &State, id: &str) {
    if let Some(f) = st.fields.get(id) {
        hash_str(h, &f.text);
        (f.caret, f.anchor).hash(h);
    }
    let focused = st.keys && st.focus.as_deref() == Some(id);
    (focused, focused && st.caret_lit).hash(h);
}

/// What block `b` is built from: when this changes, it is built again.
fn stamp(i: usize, b: &Block, open: bool, live: bool, copy: bool, st: &State) -> u64 {
    let mut h = DefaultHasher::new();
    (open, copy).hash(&mut h);
    if matches!(b, Block::Thinking(_)) {
        live.hash(&mut h);
    }
    st.verbose.hash(&mut h);
    std::mem::discriminant(b).hash(&mut h);
    match b {
        // These only grow while they stream, and a reply settled after
        // an interrupt is a different length.
        Block::Prompt(t) | Block::Reply(t) | Block::Thinking(t) | Block::Raw(t) => {
            // Both lay out code blocks, whose fold is in their scene.
            if matches!(b, Block::Reply(_) | Block::Thinking(_)) {
                super::code::open_print(&st.all).hash(&mut h);
                super::table::slide_print().hash(&mut h);
            }
            t.len().hash(&mut h);
            let mut end = t.len().saturating_sub(64);
            while !t.is_char_boundary(end) {
                end += 1;
            }
            hash_str(&mut h, &t[end..]);
        }
        Block::Images(v) => v.len().hash(&mut h),
        Block::Tools(steps) => {
            for s in steps {
                hash_step(&mut h, s, st);
            }
        }
        Block::Ask {
            request_id, state, ..
        } => {
            (*state as u8).hash(&mut h);
            st.denying.contains(request_id).hash(&mut h);
            st.changing.contains(request_id).hash(&mut h);
            st.all.contains(request_id).hash(&mut h);
            hash_field(&mut h, st, &deny_field(request_id));
            hash_field(&mut h, st, &change_field(request_id));
            st.reviews.get(request_id).hash(&mut h);
            hash_field(&mut h, st, &note_field(request_id));
        }
        Block::Question {
            request_id,
            state,
            answers,
            questions,
            ..
        } => {
            (*state as u8).hash(&mut h);
            answers.hash(&mut h);
            st.picks.get(request_id).hash(&mut h);
            (st.keyed.as_ref() == Some(request_id)).hash(&mut h);
            for q in 0..questions.len() {
                hash_field(&mut h, st, &other_field(request_id, q));
            }
        }
        Block::Plan {
            request_id,
            state,
            plan,
            feedback,
            ..
        } => {
            (*state as u8).hash(&mut h);
            plan.len().hash(&mut h);
            hash_str(&mut h, feedback);
            st.keeping.contains(request_id).hash(&mut h);
            hash_field(&mut h, st, &keep_field(request_id));
        }
        Block::Footer {
            duration_ms,
            ending,
            at,
            ..
        } => (*duration_ms, *ending as u8, *at, i).hash(&mut h),
        Block::Aside {
            question,
            answer,
            failed,
            ..
        } => (question, answer, failed).hash(&mut h),
        Block::Shell(r) => (r.output.len(), r.running, r.code, r.sent).hash(&mut h),
        Block::Notice(n) => format!("{n:?}").hash(&mut h),
        Block::SignIn(card) => {
            card.hash(&mut h);
            hash_field(&mut h, st, &cards::code_field(i));
        }
        Block::Mcp(card) => format!("{card:?}").hash(&mut h),
        Block::Elicitation(e) => {
            format!("{:?}{:?}{}", e.state, e.said, e.complete).hash(&mut h);
            for id in super::mcp::field_ids(e) {
                hash_field(&mut h, st, &id);
            }
        }
    }
    h.finish()
}

/// The room left under a block before the next.
fn gap_after(b: &Block, next: Option<&Block>) -> f32 {
    match b {
        // A prompt's images belong to it, so they sit close under its plate.
        Block::Prompt(_) if matches!(next, Some(Block::Images(_))) => 6.0,
        Block::Footer { .. } => GAP + 16.0,
        Block::Thinking(_)
        | Block::Tools(_)
        | Block::Notice(_)
        | Block::Raw(_)
        | Block::Shell(_) => GAP / 2.0,
        // The full gap, so the reply reads as a new voice.
        _ => GAP,
    }
}

fn raw_text(t: &str) -> String {
    if t.chars().count() <= RAW_MAX {
        return t.to_string();
    }
    let mut s: String = t.chars().take(RAW_MAX).collect();
    s.push('\u{2026}');
    s
}

/// Every colour in `s` at `k` of its strength, so a scene built as a reply
/// sits back as an aside.
fn hush(s: &mut Scene, k: f32) {
    let quiet = |c: &mut Color| *c = c.with_alpha(c.a * k);
    for item in s.items.iter_mut().chain(s.hover.iter_mut()) {
        match item {
            Item::Fill(_, _, c)
            | Item::Stroke(_, _, c, _)
            | Item::Text(_, _, _, c)
            | Item::Line(_, _, _, c)
            | Item::Rune(_, _, _, _, c, _) => quiet(c),
            Item::Image(..) | Item::Clip(_) | Item::Unclip => {}
        }
    }
}

/// A thought folded to a line. Thinking carries no times of its own, so
/// a finished one is measured in words.
fn thought_line(t: &str, live: bool) -> String {
    if live {
        return "Thinking\u{2026}".to_string();
    }
    match t.split_whitespace().count() {
        0 => "Thought".to_string(),
        1 => "Thought \u{b7} 1 word".to_string(),
        n if n < 1000 => format!("Thought \u{b7} {n} words"),
        n => format!("Thought \u{b7} {} words", flow::tokens(n as u64)),
    }
}

/// A glimpse of a thought beside its folded line: where it began, or while
/// it streams, the line it is on now. Markdown's marks are left off.
fn thought_glimpse(t: &str, live: bool) -> &str {
    let mut lines = t
        .lines()
        .map(|l| l.trim_matches(|c: char| c.is_whitespace() || matches!(c, '*' | '#' | '_' | '>')))
        .filter(|l| !l.is_empty());
    let line = if live {
        lines.next_back()
    } else {
        lines.next()
    };
    line.unwrap_or("")
}

/// What a lane's head says on its right: the model when the call named
/// one, how many tools it used, the tokens, and how long it took once done.
fn lane_meta(model: &str, uses: u64, tokens: u64, took_ms: Option<u64>) -> String {
    let mut parts = Vec::new();
    let mut m = model.trim().chars();
    if let Some(first) = m.next() {
        parts.push(first.to_uppercase().chain(m).collect::<String>());
    }
    if uses > 0 {
        parts.push(format!(
            "{uses} tool {}",
            if uses == 1 { "use" } else { "uses" }
        ));
    }
    if tokens > 0 {
        parts.push(format!("{} tokens", flow::tokens(tokens)));
    }
    if let Some(ms) = took_ms {
        parts.push(look::footer_line(ms, Ending::Done));
    }
    parts.join(" \u{b7} ")
}

/// The todo list's progress: how many are done, of how many, and what is
/// being done now (its active form when it has one).
fn todo_progress(todos: &[horadric_core::folio::Todo]) -> (usize, usize, Option<&str>) {
    let done = (todos.iter())
        .filter(|t| t.status == TodoStatus::Completed)
        .count();
    let now = (todos.iter())
        .find(|t| t.status == TodoStatus::InProgress)
        .map(|t| {
            if t.active_form.trim().is_empty() {
                t.content.as_str()
            } else {
                t.active_form.as_str()
            }
        });
    (done, todos.len(), now)
}

/// Whether a step opens to more than its line.
pub(super) fn has_detail(s: &Step) -> bool {
    s.edit.is_some()
        || !s.images.is_empty()
        || s.lane.is_some()
        || !s.output.trim().is_empty()
        || is_shell(&s.tool) && s.input["command"].is_string()
}

pub(super) fn is_shell(tool: &str) -> bool {
    matches!(tool, "Bash" | "PowerShell" | "BashOutput")
}

/// Opens the steps of `path` in `steps`, each in the lane of the one
/// before, leaving open what already is.
pub(super) fn open_path(st: &mut State, steps: &[Step], path: &[String]) {
    let mut level = steps;
    for id in path {
        let Some(s) = level.iter().find(|s| &s.id == id) else {
            return;
        };
        if !step_open(s, st) && !st.flipped.remove(id) {
            st.flipped.insert(id.clone());
        }
        let Some(lane) = &s.lane else {
            return;
        };
        level = &lane.steps;
    }
}

/// Whether a subagent still works: its step runs, or its task, which goes
/// on after a background agent's step is done.
pub(super) fn at_work(step: &Step, lane: &Lane) -> bool {
    step.state == StepState::Running || lane.working
}

/// Whether a step shows its detail: a failed one does until closed.
pub(super) fn step_open(s: &Step, st: &State) -> bool {
    let by_default = st.verbose || s.state == StepState::Failed;
    by_default != st.flipped.contains(&s.id)
}

/// The step with tool use id `id`, in any run or lane.
pub(super) fn find_step<'a>(blocks: &'a [Block], id: &str) -> Option<&'a Step> {
    fn within<'a>(steps: &'a [Step], id: &str) -> Option<&'a Step> {
        steps.iter().find_map(|s| {
            if s.id == id {
                return Some(s);
            }
            within(&s.lane.as_ref()?.steps, id)
        })
    }
    blocks.iter().rev().find_map(|b| match b {
        Block::Tools(steps) => within(steps, id),
        _ => None,
    })
}

/// A clock time for a Unix time in milliseconds, in local time.
pub(super) fn clock(ms: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default();
    flow::clock(ms, crate::questlog::utc_offset(now))
}

impl Ctx<'_> {
    /// A folded block's one line: its icon, its text, and a chevron saying
    /// a click opens it.
    pub(super) fn fold_row(
        &self,
        s: &mut Scene,
        (icon, mark): (char, Color),
        text: &str,
        open: bool,
        r: Rect,
        ink: Color,
    ) {
        s.line(
            icon.to_string(),
            F::Icon,
            Rect::new(r.x, r.y, 16.0, r.h),
            mark,
        );
        s.line(
            text,
            F::Line,
            Rect::new(r.x + 22.0, r.y, r.w - 44.0, r.h),
            ink,
        );
        let chevron = if open { '\u{E70D}' } else { '\u{E76C}' };
        s.line(
            chevron.to_string(),
            F::Icon,
            Rect::new(r.right() - 16.0, r.y, 16.0, r.h),
            self.pal.faint.with_alpha(0.4),
        );
    }

    /// The human's turn, cut into the glass rather than floating on it.
    /// It keeps the chat convention, off to the right where position alone
    /// tells it from the reply, but square, a shade darker than the glass,
    /// shadowed under its top edge with a catch of light along its bottom.
    /// Ansuz (the spoken word) is cut in at its left, and the text is the
    /// reply's type, a little toward the accent.
    unsafe fn prompt(&self, i: usize, t: &str, cw: f32) -> Scene {
        const RUNE_W: f32 = 20.0;
        let mut s = Scene::default();
        let max = cw * PLATE_SHARE - 2.0 * PLATE_X - RUNE_W;
        let Some(l) = self.layout(&self.fonts.body, t, max) else {
            return s;
        };
        let (tw, th) = render::text_size(&l);
        let pw = tw.min(max) + 2.0 * PLATE_X + RUNE_W;
        let r = Rect::new(cw - pw, 0.0, pw, th + 2.0 * PLATE_Y + 2.0);
        let black = Color::rgb(0);
        s.fill(r, 2.0, self.pal.bg.mix(black, 0.18));
        for i in 0..5 {
            let band = Rect::new(r.x, r.y + i as f32, r.w, 1.0);
            s.fill(band, 0.0, black.with_alpha(0.28 * (1.0 - i as f32 / 5.0)));
        }
        let lip = Rect::new(r.x, r.bottom() - 1.0, r.w, 1.0);
        s.fill(lip, 0.0, self.pal.fg.with_alpha(0.08));
        let ink = self.pal.accent.mix(self.pal.fg, 0.5);
        let top = PLATE_Y + 2.0;
        (s.items).push(Item::Rune(
            3,
            r.x + PLATE_X + 4.0,
            top + 5.0,
            15.0,
            ink.with_alpha(0.75),
            1.5,
        ));
        let text = self.pal.fg.mix(self.pal.accent, 0.18).with_alpha(0.95);
        s.unit(&l, r.x + PLATE_X + RUNE_W, top, text, t);
        // Off the plate's left, where the column is always free.
        let mut x = r.x - 8.0;
        for (icon, label, w, act) in [
            ('\u{E7A7}', "Rewind", 78.0, Act::Rewind(i)),
            ('\u{E70F}', "Edit", 58.0, Act::Edit(i)),
        ] {
            x -= w;
            let b = Rect::new(x, 4.0, w, 22.0);
            s.hover.push(Item::Line(
                icon.to_string(),
                F::Icon,
                Rect::new(b.x + 6.0, b.y, 16.0, b.h),
                self.pal.faint,
            ));
            s.hover.push(Item::Line(
                label.into(),
                F::Small,
                Rect::new(b.x + 26.0, b.y, w - 28.0, b.h),
                self.pal.faint,
            ));
            s.hover_hits.push((b, Hit::Tr(act)));
        }
        s.h = r.h;
        s
    }

    unsafe fn images(
        &self,
        i: usize,
        images: &[horadric_core::folio::PromptImage],
        thumbs: &mut Thumbs,
        cw: f32,
    ) -> Scene {
        let mut s = Scene::default();
        let sizes: Vec<(f32, f32, Option<ID2D1Bitmap>)> = (images.iter().enumerate())
            .map(|(k, img)| {
                let got = thumbs
                    .entry((i, k))
                    .or_insert_with(|| rich::thumbnail(self.gfx, &img.base64));
                match got {
                    Some((b, w, h)) => {
                        let k = (THUMB_W / *w as f32).min(THUMB_H / *h as f32).min(0.5);
                        (*w as f32 * k, *h as f32 * k, Some(b.clone()))
                    }
                    None => (THUMB_H, THUMB_H * 0.75, None),
                }
            })
            .collect();
        // Right aligned under the prompt's plate, in rows.
        let mut rows: Vec<Vec<usize>> = vec![Vec::new()];
        let mut used = 0.0;
        for (k, (w, _, _)) in sizes.iter().enumerate() {
            if used + w > cw && !rows.last().is_some_and(Vec::is_empty) {
                rows.push(Vec::new());
                used = 0.0;
            }
            if let Some(r) = rows.last_mut() {
                r.push(k);
            }
            used += w + 8.0;
        }
        let mut y = 0.0;
        for row in rows {
            let width: f32 = row.iter().map(|&k| sizes[k].0 + 8.0).sum::<f32>() - 8.0;
            let mut x = cw - width;
            let mut rh: f32 = 0.0;
            for k in row {
                let (w, h, b) = &sizes[k];
                let r = Rect::new(x, y, *w, *h);
                match b {
                    Some(b) => s.items.push(rich::Item::Image(b.clone(), r)),
                    None => {
                        s.fill(r, 8.0, self.pal.fg.with_alpha(0.06));
                        s.line("Image", F::Centre, r, self.pal.faint);
                    }
                }
                s.stroke(r, 6.0, self.pal.fg.with_alpha(0.15), 1.0);
                s.hit(r, Hit::Tr(Act::Image(i, k)));
                x += w + 8.0;
                rh = rh.max(*h);
            }
            y += rh + 8.0;
        }
        s.h = y - 8.0;
        s
    }

    /// A reply as markdown, with a copy button under it on hover. Each
    /// paragraph's scene from before is kept while it is unchanged.
    unsafe fn reply(
        &self,
        t: &str,
        cw: f32,
        old: Vec<(flow::Para, Scene)>,
    ) -> (Scene, Vec<(flow::Para, Scene)>) {
        let mut s = Scene::default();
        let mut old = old.into_iter();
        let mut paras = Vec::new();
        let mut y = 0.0;
        for p in flow::paras_folding(t) {
            let ps = match old.next() {
                Some((was, scene)) if was == p && !super::table::stale(&p) => scene,
                _ => self.para(&p, cw),
            };
            y += p.gap;
            s.append(&ps, 0.0, y);
            y += ps.h;
            paras.push((p, ps));
        }
        let copy = Rect::new(-6.0, y + 4.0, 76.0, 22.0);
        let face = self.copy_face(copy, t, self.pal.faint);
        // Said while it lasts even once the pointer has moved off.
        if copied(t) {
            s.items.extend(face);
        } else {
            s.hover.extend(face);
        }
        s.hover_hits.push((copy, Hit::Tr(Act::Copy(t.to_string()))));
        s.h = y + 26.0;
        (s, paras)
    }

    /// A Copy button's face in `r`: its icon and word, or a check and
    /// "Copied" for a moment after it copied `what`.
    pub(super) fn copy_face(&self, r: Rect, what: &str, ink: Color) -> Vec<Item> {
        let (icon, word, ink) = if copied(what) {
            ('\u{E73E}', "Copied", theme::done().mix(self.pal.fg, 0.25))
        } else {
            ('\u{E8C8}', "Copy", ink)
        };
        vec![
            Item::Line(
                icon.to_string(),
                F::Icon,
                Rect::new(r.x + 6.0, r.y, 16.0, r.h),
                ink,
            ),
            Item::Line(
                word.into(),
                F::Small,
                Rect::new(r.x + 26.0, r.y, (r.w - 28.0).max(0.0), r.h),
                ink,
            ),
        ]
    }

    /// Claude's thinking. Folded, one quiet line: how much it thought, or
    /// while it streams a rune that turns over as the thought grows, with
    /// the line it is on. Open, the thought as markdown, set back behind a
    /// rule and hushed so it never reads as the reply.
    unsafe fn thinking(
        &self,
        i: usize,
        t: &str,
        open: bool,
        live: bool,
        cw: f32,
        old: Vec<(flow::Para, Scene)>,
    ) -> (Scene, Vec<(flow::Para, Scene)>) {
        let mut s = Scene::default();
        let r = Rect::new(0.0, 0.0, cw, LINE_H);
        if live {
            // Each piece that streams in moves it on to another rune.
            let rune = t.len() / 48;
            let ink = self.pal.accent.mix(self.pal.fg, 0.35);
            (s.items).push(Item::Rune(
                LIVE | rune,
                r.x + 8.0,
                r.y + 7.0,
                12.0,
                ink,
                1.4,
            ));
        } else {
            s.line(
                '\u{E82F}'.to_string(),
                F::Icon,
                Rect::new(r.x, r.y, 16.0, r.h),
                self.pal.faint,
            );
        }
        let label = thought_line(t, live);
        let mut x = r.x + 22.0;
        let room = r.w - 44.0;
        let lw = (self.one_line(&self.gfx.line, &label))
            .map_or(room, |l| render::text_size(&l).0)
            .min(room);
        s.line(
            label,
            F::Line,
            Rect::new(x, r.y, lw + 2.0, r.h),
            self.pal.dim,
        );
        x += lw + 12.0;
        let glimpse = thought_glimpse(t, live);
        if !open && !glimpse.is_empty() && x + 40.0 < r.x + 22.0 + room {
            let w = r.x + 22.0 + room - x;
            let ink = self.pal.faint.with_alpha(0.7);
            s.line(glimpse, F::Small, Rect::new(x, r.y + 1.0, w, r.h), ink);
        }
        let chevron = if open { '\u{E70D}' } else { '\u{E76C}' };
        s.line(
            chevron.to_string(),
            F::Icon,
            Rect::new(r.right() - 16.0, r.y, 16.0, r.h),
            self.pal.faint.with_alpha(0.4),
        );
        s.hit(r, Hit::Fold(i));
        s.h = LINE_H;
        let mut paras = Vec::new();
        if !open {
            return (s, paras);
        }
        // Narrower than a reply, so it reads as set aside.
        let w = (cw - NEST - 12.0).max(1.0);
        let mut old = old.into_iter();
        let mut y = LINE_H + 2.0;
        for p in flow::paras_folding(t) {
            let ps = match old.next() {
                Some((was, scene)) if was == p && !super::table::stale(&p) => scene,
                _ => {
                    let mut ps = self.para(&p, w);
                    hush(&mut ps, 0.62);
                    ps
                }
            };
            y += p.gap;
            s.append(&ps, NEST, y);
            y += ps.h;
            paras.push((p, ps));
        }
        s.fill(
            Rect::new(7.0, LINE_H + 2.0, 1.5, (y - LINE_H).max(0.0)),
            0.0,
            self.pal.faint.with_alpha(0.25),
        );
        s.h = y + 6.0;
        (s, paras)
    }

    /// A question put aside with `/btw`, and its answer, under a quiet
    /// rule so it reads as outside the conversation.
    unsafe fn aside(&self, b: &Block, cw: f32) -> Scene {
        let mut s = Scene::default();
        let Block::Aside {
            question,
            answer,
            failed,
            ..
        } = b
        else {
            return s;
        };
        let head = format!("By the way: {question}");
        let mut y = 0.0;
        if let Some(l) = self.layout(&self.gfx.small, &head, cw - NEST) {
            s.unit(&l, NEST, 2.0, self.pal.faint, &head);
            y = 6.0 + render::text_size(&l).1;
        }
        match answer {
            None => {
                s.line(
                    "\u{2026}",
                    F::Small,
                    Rect::new(NEST, y, 40.0, 18.0),
                    self.pal.faint,
                );
                y += 18.0;
            }
            Some(t) if *failed => {
                if let Some(l) = self.layout(&self.gfx.small, t, cw - NEST) {
                    s.unit(&l, NEST, y, theme::error(), t);
                    y += render::text_size(&l).1;
                }
            }
            Some(t) => {
                let (r, _) = self.reply(t, cw - NEST, Vec::new());
                s.append(&r, NEST, y);
                y += r.h;
            }
        }
        s.fill(
            Rect::new(7.0, 2.0, 1.5, y - 2.0),
            0.0,
            self.pal.accent.with_alpha(0.3),
        );
        s.h = y;
        s
    }

    /// A `!` command the human ran, with what it printed, in mono on a
    /// dark plate like a shell step's.
    unsafe fn shell(&self, r: &ShellRun, cw: f32) -> Scene {
        let mut s = Scene::default();
        let (tail, _) = flow::last_lines(&r.output, OUTPUT_LINES);
        let mut text = format!("! {}", r.command.trim_end().replace('\n', "\n  "));
        let cmd_len = text.encode_utf16().count() as u32;
        if !tail.is_empty() {
            text.push('\n');
            text.push_str(&tail);
        }
        let Some(l) = self.layout(&self.fonts.rows, &text, cw - 20.0) else {
            return s;
        };
        let failed = r.code.is_some_and(|c| c != 0) || (!r.running && r.code.is_none());
        let out_ink = if failed {
            theme::error().mix(self.pal.fg, 0.35)
        } else {
            self.pal.fg.with_alpha(0.62)
        };
        self.paint(&l, cmd_len..text.encode_utf16().count() as u32, out_ink);
        let (_, th) = render::text_size(&l);
        let plate = Rect::new(0.0, 0.0, cw, th + 16.0);
        s.fill(plate, 6.0, Color::rgb(0).with_alpha(0.3));
        s.items.push(rich::Item::Clip(plate));
        s.unit(&l, 10.0, 8.0, self.pal.fg.with_alpha(0.9), &text);
        s.items.push(rich::Item::Unclip);
        let said = if r.running {
            "Running\u{2026}".to_string()
        } else {
            let code = match r.code {
                Some(0) => String::new(),
                Some(c) => format!("Exit code {c}. "),
                None => "It did not run. ".to_string(),
            };
            let goes = if r.sent {
                "Claude has read it."
            } else {
                "Goes to Claude with your next prompt."
            };
            format!("{code}{goes}")
        };
        let row = Rect::new(4.0, plate.bottom() + 2.0, cw - 4.0, 18.0);
        s.line(said, F::Small, row, self.pal.faint);
        s.h = row.bottom();
        s
    }

    /// A subagent's lane: its type and progress, its steps folded the
    /// same way, and what it reported.
    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn lane(
        &self,
        s: &mut Scene,
        step: &Step,
        lane: &Lane,
        x: f32,
        y: f32,
        cw: f32,
        st: &State,
    ) -> f32 {
        const HEAD_H: f32 = 22.0;
        let top = y;
        let running = at_work(step, lane);
        let w = cw - x;
        let hx = x + 12.0;

        // Tied back to its step's dot, an elbow into the lane's rail, so a
        // lane reads as the step's own and not the next thing said.
        let tie = self.pal.fg.with_alpha(0.14);
        let dot_x = x - NEST + 8.0;
        let elbow = top + HEAD_H / 2.0;
        s.fill(
            Rect::new(
                dot_x,
                top - STEP_H / 2.0 + 5.0,
                1.0,
                elbow - top + STEP_H / 2.0 - 5.0,
            ),
            0.0,
            tie,
        );
        s.fill(Rect::new(dot_x, elbow, x + 2.0 - dot_x, 1.0), 0.0, tie);

        // Its head: the agent's type and what it was sent to do, and on
        // the right what it used and how long it took.
        let mut tx = hx;
        if running {
            // A rune that turns over with each tool it uses.
            let ink = self.pal.accent.mix(self.pal.fg, 0.35);
            let rune = lane.tool_uses.max(lane.steps.len() as u64) as usize;
            (s.items).push(Item::Rune(LIVE | rune, tx + 5.0, top + 5.0, 11.0, ink, 1.3));
            tx += 16.0;
        }
        let model = step.input["model"].as_str().unwrap_or_default();
        let uses = lane.tool_uses.max(lane.steps.len() as u64);
        let took = (step.began.zip(step.ended))
            .filter(|_| !running)
            .map(|(a, b)| b.saturating_sub(a));
        let meta = lane_meta(model, uses, lane.tokens, took);
        let meta_w = (self.one_line(&self.gfx.small, &meta))
            .map_or(0.0, |l| render::text_size(&l).0 + 4.0)
            .min(w * 0.5);
        if meta_w > 0.0 {
            let r = Rect::new(x + w - meta_w, top, meta_w, HEAD_H);
            s.line(meta, F::Right, r, self.pal.faint);
        }
        let room = (x + w - meta_w - 12.0 - tx).max(0.0);
        let who = if lane.agent_type.is_empty() {
            "Agent"
        } else {
            &lane.agent_type
        };
        let who_w = (self.one_line(&self.gfx.small, who))
            .map_or(room, |l| render::text_size(&l).0 + 2.0)
            .min(room);
        s.line(
            who,
            F::Small,
            Rect::new(tx, top, who_w, HEAD_H),
            self.pal.dim,
        );
        let about = step.input["description"]
            .as_str()
            .unwrap_or_default()
            .trim();
        if !about.is_empty() && room - who_w > 40.0 {
            let r = Rect::new(tx + who_w + 8.0, top, room - who_w - 8.0, HEAD_H);
            s.line(about, F::Small, r, self.pal.faint);
        }
        let mut y = top + HEAD_H;
        let progress = lane.progress.trim();
        // In italics, as what it says of itself rather than what it did.
        if let Some(l) = (running && !progress.is_empty())
            .then(|| self.layout(&self.gfx.italic, progress, w - 12.0))
            .flatten()
        {
            s.unit(&l, hx, y - 2.0, self.pal.faint.with_alpha(0.8), progress);
            y += render::text_size(&l).1;
        }
        for ls in &lane.steps {
            y = self.step(s, ls, x + 12.0, y, cw, st);
        }
        let report = lane.text.trim();
        if !report.is_empty() {
            y += 4.0;
            let mut paras = Scene::default();
            let mut py = 0.0;
            for p in flow::paras(report) {
                let ps = self.para(&p, w - 12.0);
                py += p.gap;
                paras.append(&ps, 0.0, py);
                py += ps.h;
            }
            s.append(&paras, x + 12.0, y);
            y += py;
        }
        let rail = if running { 0.4 } else { 0.22 };
        s.fill(
            Rect::new(x + 1.5, top + 4.0, 1.5, (y - top - 4.0).max(0.0)),
            0.75,
            self.pal.accent.with_alpha(rail),
        );
        y + 4.0
    }

    unsafe fn notice(&self, n: &horadric_core::folio::Notice, local: bool, cw: f32) -> Scene {
        if let horadric_core::folio::Notice::ApiError { text, .. } = n {
            return self.api_error(&flow::notice(n, local), text, cw);
        }
        let mut s = Scene::default();
        let text = flow::notice(n, local);
        let Some(l) = self.one_line(&self.gfx.small, &text) else {
            return s;
        };
        let (tw, _) = render::text_size(&l);
        let tw = tw.min(cw - 80.0);
        let _ = l.SetMaxWidth(tw);
        let x = (cw - tw) / 2.0;
        let ink = self.pal.faint;
        s.fill(
            Rect::new(0.0, 11.0, x - 12.0, 1.0),
            0.0,
            self.pal.fg.with_alpha(0.08),
        );
        s.fill(
            Rect::new(x + tw + 12.0, 11.0, cw - x - tw - 12.0, 1.0),
            0.0,
            self.pal.fg.with_alpha(0.08),
        );
        s.unit(&l, x, 3.0, ink, &text);
        s.h = 22.0;
        s
    }

    /// A refused turn, in the error's colour where the reply would be: what
    /// went wrong as its title, the CLI's words under it, since they say
    /// when a limit resets or what to do.
    unsafe fn api_error(&self, title: &str, said: &str, cw: f32) -> Scene {
        let mut s = Scene::default();
        let ink = theme::error().with_alpha(0.9);
        s.line(
            '\u{E783}'.to_string(),
            F::Icon,
            Rect::new(0.0, 0.0, 16.0, LINE_H),
            ink,
        );
        s.line(title, F::Line, Rect::new(22.0, 0.0, cw - 22.0, LINE_H), ink);
        let mut h = LINE_H;
        if let Some(l) = (!said.is_empty())
            .then(|| self.layout(&self.gfx.small, said, cw - 22.0))
            .flatten()
        {
            s.unit(&l, 22.0, LINE_H, self.pal.dim, said);
            h += render::text_size(&l).1 + 2.0;
        }
        s.fill(
            Rect::new(7.0, LINE_H, 1.5, h - LINE_H),
            0.0,
            ink.with_alpha(0.3),
        );
        s.h = h;
        s
    }

    /// A turn's end: how long it took and what it used, and, opened, the
    /// turn's map: its steps on a timeline and the files it touched.
    #[allow(clippy::too_many_arguments)]
    fn footer(
        &self,
        i: usize,
        b: &Block,
        open: bool,
        blocks: &[Block],
        verbose: bool,
        cw: f32,
    ) -> Scene {
        let mut s = Scene::default();
        let Block::Footer {
            duration_ms,
            ending,
            usage,
            at,
        } = b
        else {
            return s;
        };
        let ink = match ending {
            Ending::Failed => theme::error().with_alpha(0.8),
            Ending::Done | Ending::Stopped => self.pal.faint,
        };
        let mut line = flow::footer(*duration_ms, *ending, usage);
        if let Some(at) = at.filter(|_| verbose) {
            line = format!("{} \u{b7} {line}", clock(at));
        }
        let map = turn_map(blocks, i);
        let mapped = !map.steps.is_empty();
        let row = Rect::new(0.0, 0.0, cw, FOOTER_H);
        s.line(
            line,
            F::Small,
            Rect::new(0.0, 0.0, cw - 60.0, FOOTER_H),
            ink,
        );
        if mapped {
            let chevron = if open { '\u{E70D}' } else { '\u{E76C}' };
            s.line(
                "Map",
                F::Right,
                Rect::new(cw - 60.0, 0.0, 40.0, FOOTER_H),
                self.pal.faint,
            );
            s.line(
                chevron.to_string(),
                F::Icon,
                Rect::new(cw - 16.0, 0.0, 16.0, FOOTER_H),
                self.pal.faint.with_alpha(0.5),
            );
            s.hit(row, Hit::Fold(i));
        }
        let mut y = FOOTER_H;
        if open && mapped {
            y = self.map(&mut s, i, &map, y + 10.0, cw);
        }
        // A short rule under the turn, in the project's colour.
        s.fill(
            Rect::new(0.0, y + 8.0, 28.0, 1.0),
            0.0,
            self.pal.accent.with_alpha(0.35),
        );
        s.h = y;
        s
    }

    /// The turn's map from `y`: a bar a step where and how long it ran,
    /// steps at the same time on rows of their own, then the files it read
    /// and changed. Returns where it ends.
    fn map(
        &self,
        s: &mut Scene,
        footer: usize,
        map: &horadric_core::folio::TurnMap,
        y: f32,
        cw: f32,
    ) -> f32 {
        const ROW: f32 = 12.0;
        const BAR: f32 = 8.0;
        let bars = timeline(map);
        let rows = bars.iter().map(|b| b.row + 1).max().unwrap_or(1) as f32;
        let track = Rect::new(0.0, y, cw, rows * ROW + 4.0);
        s.fill(track, 4.0, self.pal.fg.with_alpha(0.035));
        for (step, bar) in map.steps.iter().zip(&bars) {
            let w = ((bar.to - bar.from) * cw - 1.0).max(3.0);
            let r = Rect::new(bar.from * cw, y + 2.0 + bar.row as f32 * ROW, w, BAR);
            s.fill(r, 2.0, self.kind_ink(step.kind, step.state));
            let hit = Rect::new(r.x, r.y - 2.0, r.w.max(6.0), ROW);
            s.hit(hit, Hit::Tr(Act::MapStep(step.block, step.path.clone())));
        }
        let mut y = track.bottom() + 4.0;
        let files = map.files.len();
        let mut said = format!(
            "{} step{}",
            map.steps.len(),
            if map.steps.len() == 1 { "" } else { "s" }
        );
        if files > 0 {
            said.push_str(&format!(
                " \u{b7} {files} file{}",
                if files == 1 { "" } else { "s" }
            ));
        }
        s.line(
            said,
            F::Small,
            Rect::new(0.0, y, cw / 2.0, 18.0),
            self.pal.faint,
        );
        if let (Some(a), Some(b)) = (map.began, map.ended) {
            let took = crate::folio_look::footer_line(b.saturating_sub(a), Ending::Done);
            s.line(
                took,
                F::Right,
                Rect::new(cw / 2.0, y, cw / 2.0, 18.0),
                self.pal.faint,
            );
        }
        y += 22.0;
        for f in &map.files {
            let r = Rect::new(0.0, y, cw, 22.0);
            let (icon, ink) = if f.edits > 0 {
                ('\u{E70F}', theme::done().with_alpha(0.85))
            } else {
                ('\u{E8A5}', self.pal.faint)
            };
            s.line(
                icon.to_string(),
                F::Icon,
                Rect::new(4.0, y, 16.0, 22.0),
                ink,
            );
            let name = flow::project_path(self.dir, &f.path).unwrap_or_else(|| f.path.clone());
            s.line(
                name.replace('\\', "/"),
                F::Small,
                Rect::new(26.0, y, cw - 140.0, 22.0),
                self.link_ink(),
            );
            let mut detail = Vec::new();
            if f.reads > 0 {
                detail.push(format!("read {}", f.reads));
            }
            if f.edits > 0 {
                detail.push(format!("+{} -{}", f.added, f.removed));
            }
            s.line(
                detail.join(" \u{b7} "),
                F::Right,
                Rect::new(cw - 110.0, y, 110.0, 22.0),
                self.pal.faint,
            );
            s.hit(r, Hit::Tr(Act::Path(f.path.clone(), None)));
            y += 22.0;
        }
        if files > 0 {
            let r = Rect::new(0.0, y + 2.0, 200.0, 20.0);
            s.line(
                "Light them in the Arcane Sanctuary",
                F::Small,
                Rect::new(4.0, y + 2.0, 196.0, 20.0),
                self.link_ink(),
            );
            s.hit(r, Hit::Tr(Act::Light(footer)));
            y += 24.0;
        }
        y
    }

    /// A line the model did not know, kept: folded to what kind it is,
    /// open to the line itself.
    unsafe fn raw(&self, i: usize, t: &str, open: bool, cw: f32) -> Scene {
        let mut s = Scene::default();
        let r = Rect::new(0.0, 0.0, cw, LINE_H);
        let label = flow::raw_label(t);
        self.fold_row(
            &mut s,
            ('\u{E9CE}', self.pal.faint),
            &label,
            open,
            r,
            self.pal.faint,
        );
        s.hit(r, Hit::Fold(i));
        s.h = LINE_H;
        if open {
            let t = raw_text(t);
            if let Some(l) = self.layout(&self.fonts.code, &t, cw - NEST) {
                s.unit(&l, NEST, LINE_H + 2.0, self.pal.faint, &t);
                s.h = LINE_H + 6.0 + render::text_size(&l).1;
            }
        }
        s
    }
}

impl View {
    /// The width to lay the conversation out at. A new width lays out
    /// every block shown again, which on a long chat takes far longer than
    /// a frame, and a seam or window edge being dragged asks for a new one
    /// at every step. So while the width keeps changing the blocks keep
    /// the one they were built at, and are built again once it holds: the
    /// wait for that comes back with it, in milliseconds.
    fn layout_width(&self, cache: &mut Cache, cw: (f32, f32)) -> ((f32, f32), Option<u32>) {
        let now = Instant::now();
        if cache.asked_w != cw {
            cache.asked_w = cw;
            cache.asked_at = Some(now);
        }
        if cache.built_w == cw {
            return (cw, None);
        }
        let built = cache.blocks.iter().any(Option::is_some);
        let held = cache
            .asked_at
            .map_or(SETTLE_AFTER, |t| now.duration_since(t));
        if built && held < SETTLE_AFTER {
            let wait = (SETTLE_AFTER - held).as_millis() as u32 + 1;
            return (cache.built_w, Some(wait));
        }
        cache.blocks.clear();
        cache.built_w = cw;
        (cw, None)
    }

    /// The conversation in `area`, above the composer: built where it
    /// changed, measured, scrolled to follow the end or kept in bounds,
    /// then drawn where it is in view.
    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn transcript(
        &self,
        gfx: &Gfx,
        pal: &Palette,
        chat: &mut Chat,
        cx: f32,
        cw: f32,
        area: &Rect,
        hits: &mut Vec<(Rect, Hit)>,
    ) {
        let rt = &gfx.rt;
        let keyed = match super::select::keyed_card(chat) {
            Some(Block::Question { request_id, .. }) if chat.tr.state.keys => {
                Some(request_id.clone())
            }
            _ => None,
        };
        chat.tr.state.keyed = keyed;
        let Ui { state: st, cache } = &mut chat.tr;
        super::select::refind_in(st, cache);
        let made_for = (
            gfx.win.as_raw() as usize,
            [key_of(pal.fg), key_of(pal.accent)],
            gfx.family.clone(),
        );
        if cache.made_for != made_for {
            // Brushes and bitmaps belong to a render target, and the
            // formats to the family code is set in.
            let refont = cache.made_for.2 != made_for.2;
            let fonts = cache.fonts.take().filter(|_| !refont);
            *cache = Cache {
                made_for,
                fonts,
                ..Cache::default()
            };
        }
        let room = (cx - area.x - look::COLUMN_MARGIN).max(0.0);
        let ((lw, room), settle) = self.layout_width(cache, (cw, room));
        // A Copy button says Copied for a moment; the frame after it is
        // over says Copy again. One timer serves both waits, so the sooner.
        let now = Instant::now();
        let fresh = (st.copied.as_ref()).and_then(|c| Some((c, copy_left(c.at, now)?)));
        COPIED.set(fresh.map(|(c, _)| c.key));
        let copy_block = fresh.and_then(|(c, _)| c.block);
        let copy_wait = fresh.map(|(_, left)| left.as_millis() as u32 + 1);
        if let Some(wait) = settle.into_iter().chain(copy_wait).min() {
            SetTimer(Some(self.hwnd()), view::SETTLE, wait, None);
        }
        if cache.fonts.is_none() {
            cache.fonts = Fonts::new(&self.shared.gpu, &gfx.family).ok();
        }
        let Cache {
            fonts,
            brushes,
            blocks,
            thumbs,
            step_thumbs,
            ..
        } = cache;
        let Some(fonts) = fonts.as_ref() else {
            return;
        };
        let late = RefCell::default();
        let ctx = Ctx {
            gfx,
            gpu: &self.shared.gpu,
            pal,
            fonts,
            brushes,
            dir: &chat.dir,
            thumbs: step_thumbs,
            late: &late,
            room,
        };

        // The todo list stays at the top, the conversation scrolling under.
        let mut area = *area;
        let todo_h = if chat.folio.todos.is_empty() {
            0.0
        } else if st.todos_open {
            TODO_HEAD + chat.folio.todos.len() as f32 * TODO_ROW + 8.0
        } else {
            TODO_HEAD
        };
        let todo_r = Rect::new(cx - 8.0, area.y + 10.0, cw + 16.0, todo_h);
        if todo_h > 0.0 {
            area.y += todo_h + 14.0;
            area.h -= todo_h + 14.0;
        }

        // Build what changed, of what shows.
        let folio = &chat.folio;
        let len = folio.blocks.len();
        let turns: Vec<usize> = (folio.blocks.iter().enumerate())
            .filter(|(_, b)| matches!(b, Block::Prompt(_)))
            .map(|(i, _)| i)
            .collect();
        let mut from =
            (st.from).map_or_else(|| flow::shown_from(&turns, len, SHOWN), |f| f.min(len));
        // Following a long session, what scrolled far up folds away, so
        // what is kept laid out stays bounded.
        if chat.follow && len - from > 2 * SHOWN {
            from = flow::shown_from(&turns, len, SHOWN);
        }
        st.from = Some(from);
        blocks.truncate(len);
        blocks.resize_with(len, || None);
        for b in &mut blocks[..from] {
            *b = None;
        }
        super::code::set_open(&st.all);
        let code_open = super::code::open_print(&st.all);
        for (i, b) in folio.blocks.iter().enumerate().skip(from) {
            // Verbose opens every block but a turn's map.
            let every = st.verbose && !matches!(b, Block::Footer { .. });
            let open = every != chat.open.contains(&i);
            // Thinking still coming in shows it is, as the last block of a
            // busy turn.
            let live = folio.busy && i + 1 == len;
            let copy = copy_block == Some(i);
            let stamp = stamp(i, b, open, live, copy, st);
            if (blocks[i].as_ref()).is_some_and(|x| x.stamp == stamp && !x.picture_came()) {
                continue;
            }
            // A paragraph holding the Copy button that changed is built
            // again, so none are kept across a copy's start or end, nor one
            // without its picture.
            let old = (blocks[i].take())
                .filter(|b| b.code_open == code_open && !b.copy && !copy && b.late.is_empty())
                .map(|b| b.paras)
                .unwrap_or_default();
            let mut paras = Vec::new();
            let mut scene = match b {
                Block::Prompt(t) => ctx.prompt(i, t, lw),
                Block::Images(v) => ctx.images(i, v, thumbs, lw),
                Block::Reply(t) if t.trim().is_empty() => Scene::default(),
                Block::Reply(t) => {
                    let (s, p) = ctx.reply(t, lw, old);
                    paras = p;
                    s
                }
                Block::Thinking(t) => {
                    let (s, p) = ctx.thinking(i, t, open, live, lw, old);
                    paras = p;
                    s
                }
                Block::Tools(steps) => ctx.tools(i, steps, open, st, lw),
                Block::Ask { .. } => cards::ask(&ctx, b, st, lw),
                Block::Question { .. } => cards::question(&ctx, b, st, lw),
                Block::Plan { .. } => cards::plan(&ctx, b, st, lw),
                Block::SignIn(_) => cards::sign_in(&ctx, i, b, st, lw),
                Block::Mcp(card) => super::mcp::card(&ctx, i, card, lw),
                Block::Elicitation(e) => super::mcp::elicitation(&ctx, e, st, lw),
                Block::Footer { .. } => ctx.footer(i, b, open, &folio.blocks, st.verbose, lw),
                Block::Aside { .. } => ctx.aside(b, lw),
                Block::Shell(r) => ctx.shell(r, lw),
                Block::Notice(n) => ctx.notice(n, folio.local, lw),
                Block::Raw(t) => ctx.raw(i, t, open, lw),
            };
            let live = live_runes(&mut scene);
            blocks[i] = Some(Built {
                stamp,
                scene,
                paras,
                code_open,
                copy,
                late: late.take(),
                live,
            });
        }
        // Every table that slid is now drawn where it is.
        super::table::settle();

        // Measure, then follow the end or keep the scroll in bounds.
        let tail = if chat.folio.busy { 28.0 } else { 0.0 }
            + if chat.ended || chat.error.is_some() {
                LINE_H + GAP
            } else {
                0.0
            }
            + if chat.ended { RESUME_H } else { 0.0 };
        st.tops.clear();
        st.prompts.clear();
        let earlier = from > 0;
        let mut y = TOP + if earlier { EARLIER_H } else { 0.0 };
        for (i, b) in chat.folio.blocks.iter().enumerate() {
            st.tops.push(y);
            let h = blocks[i].as_ref().map_or(0.0, |b| b.scene.h);
            if h > 0.0 {
                if matches!(b, Block::Prompt(_)) {
                    st.prompts.push(i);
                }
                y += h + gap_after(b, chat.folio.blocks.get(i + 1));
            }
        }
        let content = y + tail + 8.0;
        chat.content_h = content;
        chat.view_h = area.h;
        chat.scroll = if chat.follow {
            (content - area.h).max(0.0)
        } else {
            look::clamp_scroll(chat.scroll, content, area.h)
        };
        if let Some(top) = st.reveal.take().and_then(|i| st.tops.get(i)) {
            chat.scroll = look::clamp_scroll(top - 12.0, content, area.h);
            chat.follow = false;
        }
        if let Some((i, was)) = st.anchor.take() {
            if let (Some(top), Some(Some(b))) = (st.tops.get(i), blocks.get(i)) {
                let bottom = top + b.scene.h;
                chat.scroll = look::clamp_scroll(area.y + bottom - was, content, area.h);
                chat.follow = false;
            }
        }
        st.area = area;

        rt.PushAxisAlignedClip(&d2d(&area), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        let waits = chat.pending.is_some();
        if chat.loading.is_some() {
            let r = Rect::new(cx, area.y + TOP, cw, LINE_H);
            gfx.text_in("Reading the conversation\u{2026}", &gfx.line, &r, pal.dim);
        } else if chat.folio.blocks.is_empty() && chat.error.is_none() && !chat.ended && !waits {
            self.empty(gfx, pal, &chat.dir, &area);
        }
        let origin = area.y - chat.scroll;
        let mouse = st.mouse;
        st.shown.clear();
        // The trust card covers the conversation, and a rune turning over
        // it would show through.
        let mut live = Vec::new();
        if earlier {
            let r = Rect::new(cx, origin + TOP, cw, EARLIER_H - 8.0);
            if r.bottom() >= area.y {
                let say = format!("Show earlier messages ({from} more)");
                let ink = pal.accent.mix(pal.fg, 0.45);
                gfx.text_in(&say, &gfx.small, &r, ink);
                if let Some(r) = look::clip(&r, &area) {
                    hits.push((r, Hit::Tr(Act::Earlier)));
                }
            }
        }
        for (i, b) in chat.folio.blocks.iter().enumerate() {
            let Some(built) = blocks[i].as_ref() else {
                continue;
            };
            let s = &built.scene;
            let top = origin + st.tops[i];
            if s.h <= 0.0 || top + s.h + 30.0 < area.y || top > area.bottom() {
                continue;
            }
            let gap = gap_after(b, chat.folio.blocks.get(i + 1));
            // As wide as the room a table may run out into, so its Copy
            // button shows over a table that has.
            let whole = Rect::new(cx - 8.0 - room, top, cw + 16.0 + 2.0 * room, s.h + gap);
            let hovered = mouse.is_some_and(|(mx, my)| whole.contains(mx, my));
            rich::draw(gfx, fonts, s, cx, top, hovered);
            if !waits {
                let at = (built.live.iter())
                    .map(|&(n, x, y, size, c, w)| (n, cx + x, top + y, size, c, w));
                live.extend(at.filter(|r| r.2 + r.3 >= area.y && r.2 <= area.bottom()));
            }
            let mine = s.hits.iter().chain(s.hover_hits.iter().filter(|_| hovered));
            // Drawing is clipped to the area; what is hidden must not take
            // clicks either.
            hits.extend(mine.filter_map(|(r, h)| {
                let r = Rect::new(r.x + cx, r.y + top, r.w, r.h);
                Some((look::clip(&r, &area)?, h.clone()))
            }));
            for (k, u) in s.units.iter().enumerate() {
                let r = Rect::new(cx + u.x, top + u.y, u.w, u.h);
                if r.bottom() >= area.y && r.y <= area.bottom() {
                    st.shown.push((r, i, k as u32));
                }
            }
        }
        self.marks(gfx, pal, st, cache_units(blocks), &area);
        *self.live.borrow_mut() = (area, live);
        let mut y = origin + content - tail - 8.0;
        if chat.folio.busy {
            let at = Vector2 {
                X: cx + 6.0,
                Y: y + 10.0,
            };
            self.dots.set(Some((at, area)));
            y += 28.0;
        }
        if let Some(e) = &chat.error {
            gfx.text_in(e, &gfx.line, &Rect::new(cx, y, cw, LINE_H), theme::error());
        } else if chat.ended {
            let r = Rect::new(cx, y, cw, LINE_H);
            gfx.text_in(
                "The session ended. Resume carries on the conversation.",
                &gfx.line,
                &r,
                pal.dim,
            );
        }
        // One that never started can be tried again just the same.
        if chat.ended {
            let b = Rect::new(cx, y + LINE_H + 8.0, 108.0, RESUME_H - 8.0);
            gfx.stroke_round(&b, 8.0, pal.fg.with_alpha(0.32), 1.0);
            let icon = Rect::new(b.x + 14.0, b.y + 2.0, 16.0, LINE_H);
            gfx.text_in("\u{E768}", &gfx.icon, &icon, pal.accent.mix(pal.fg, 0.4));
            let label = Rect::new(b.x + 38.0, b.y + 2.0, b.w - 42.0, LINE_H);
            gfx.text_in("Resume", &gfx.line, &label, pal.fg);
            hits.push((b, Hit::Tr(Act::Resume)));
        }
        rt.PopAxisAlignedClip();

        if todo_h > 0.0 {
            self.todos(gfx, pal, &chat.folio.todos, st.todos_open, &todo_r, hits);
        }
        if st.find.is_some() {
            self.find_bar(gfx, pal, st, cx, cw, &area, hits);
        }
        // Whatever button the pointer is on lights up.
        if let Some((mx, my)) = mouse {
            let lit = (hits.iter().rev()).find(|(r, _)| r.contains(mx, my));
            // A table's indicator lights its own way, by thickening.
            let lit = lit.filter(|(_, h)| !matches!(h, Hit::Tr(Act::Table(_) | Act::TableBar(_))));
            if let Some((r, h)) = lit {
                let text_link = matches!(h, Hit::Tr(Act::Link(_) | Act::Path(..) | Act::Field(_)));
                if matches!(h, Hit::Tr(Act::Pick(..))) {
                    // An option row is a rounded card of its own: lit to its
                    // shape, in the accent it takes once picked.
                    gfx.fill_round(r, 8.0, pal.accent.with_alpha(0.07));
                } else if !text_link {
                    gfx.fill_round(r, 6.0, pal.fg.with_alpha(0.06));
                }
            }
        }
    }

    /// The selection and what a find matched, over the text in view.
    unsafe fn marks(
        &self,
        gfx: &Gfx,
        pal: &Palette,
        st: &State,
        units: impl Fn(
            usize,
            u32,
        ) -> Option<(
            windows::Win32::Graphics::DirectWrite::IDWriteTextLayout,
            u32,
        )>,
        area: &Rect,
    ) {
        let _ = area;
        let current = st.find.as_ref().and_then(|f| f.hits.get(f.at));
        for (r, block, unit) in &st.shown {
            let Some((layout, len)) = units(*block, *unit) else {
                continue;
            };
            let paint = |range: std::ops::Range<u32>, c: Color| {
                for b in render::range_rects(&layout, range.start, range.end - range.start) {
                    gfx.fill(&Rect::new(r.x + b.x, r.y + b.y, b.w.max(3.0), b.h), c);
                }
            };
            if let Some(f) = &st.find {
                for h in f
                    .hits
                    .iter()
                    .filter(|h| h.block == *block && h.unit == *unit)
                {
                    let now = current == Some(h);
                    let c = if now {
                        Color::rgb(0xF2A33A).with_alpha(0.55)
                    } else {
                        Color::rgb(0xE8C547).with_alpha(0.28)
                    };
                    paint(h.range.clone(), c);
                }
            }
            if let Some((a, b)) = st.sel {
                if let Some(range) = flow::unit_range(a, b, *block, *unit, len) {
                    paint(range, pal.accent.mix(pal.fg, 0.3).with_alpha(0.38));
                }
            }
        }
    }

    /// The todo list, pinned over the top of the conversation: how far it
    /// has come as "3 of 7" over a slim bar, and what is being done now.
    /// Open, a row a todo: done ones struck through and dimmed, the one in
    /// hand lit with a rune and its active form, the rest plain.
    unsafe fn todos(
        &self,
        gfx: &Gfx,
        pal: &Palette,
        todos: &[horadric_core::folio::Todo],
        open: bool,
        r: &Rect,
        hits: &mut Vec<(Rect, Hit)>,
    ) {
        let gpu = &self.shared.gpu;
        let width_of = |f, s: &str| {
            render::wrapped(gpu, f, s, 10_000.0).map_or(0.0, |l| render::text_size(&l).0)
        };
        gfx.fill_round(r, 10.0, pal.bg.mix(pal.fg, 0.05));
        gfx.stroke_round(r, 10.0, pal.fg.with_alpha(0.09), 1.0);
        let head = Rect::new(r.x + 14.0, r.y, r.w - 28.0, TODO_HEAD);
        let (done, total, now) = todo_progress(todos);
        let all_done = total > 0 && done == total;
        let mark = if all_done {
            theme::done().with_alpha(0.85)
        } else {
            pal.accent.mix(pal.fg, 0.4)
        };
        gfx.text_in(
            "\u{E9D5}",
            &gfx.icon,
            &Rect::new(head.x, head.y, 16.0, head.h),
            mark,
        );
        let count = format!("{done} of {total}");
        let mut x = head.x + 24.0;
        let cw = width_of(&gfx.line, &count) + 2.0;
        gfx.text_in(
            &count,
            &gfx.line,
            &Rect::new(x, head.y, cw, head.h),
            pal.fg.with_alpha(0.85),
        );
        x += cw + 10.0;
        let bar_w = TODO_BAR_W.min((head.right() - 24.0 - x).max(0.0));
        if bar_w > 12.0 {
            let track = Rect::new(x, head.y + head.h / 2.0 - 1.5, bar_w, 3.0);
            gfx.fill_round(&track, 1.5, pal.fg.with_alpha(0.08));
            let k = if total == 0 {
                0.0
            } else {
                done as f32 / total as f32
            };
            if k > 0.0 {
                let fill = Rect::new(track.x, track.y, (track.w * k).max(3.0), track.h);
                gfx.fill_round(&fill, 1.5, mark.with_alpha(0.85));
            }
            x += bar_w + 14.0;
        }
        // Folded, what is in hand rides along on the head.
        if let Some(now) = now.filter(|_| !open) {
            let w = head.right() - 24.0 - x;
            if w > 40.0 {
                gfx.text_in(now, &gfx.small, &Rect::new(x, head.y, w, head.h), pal.dim);
            }
        }
        let chevron = if open { "\u{E70E}" } else { "\u{E70D}" };
        gfx.text_in(
            chevron,
            &gfx.icon,
            &Rect::new(head.right() - 16.0, head.y, 16.0, head.h),
            pal.faint,
        );
        hits.push((Rect::new(r.x, r.y, r.w, TODO_HEAD), Hit::Tr(Act::Todos)));
        if !open {
            return;
        }
        for (k, t) in todos.iter().enumerate() {
            let y = r.y + TODO_HEAD + k as f32 * TODO_ROW;
            let text_r = Rect::new(head.x + 24.0, y, head.w - 24.0, TODO_ROW);
            match t.status {
                TodoStatus::Completed => {
                    let ink = pal.faint.with_alpha(0.6);
                    gfx.text_in(
                        "\u{E73E}",
                        &gfx.icon,
                        &Rect::new(head.x, y, 16.0, TODO_ROW),
                        theme::done().with_alpha(0.55),
                    );
                    gfx.text_in(&t.content, &gfx.small, &text_r, ink);
                    let tw = width_of(&gfx.small, &t.content).min(text_r.w);
                    let strike = Rect::new(text_r.x, y + TODO_ROW / 2.0, tw, 1.0);
                    gfx.fill(&strike, ink);
                }
                TodoStatus::InProgress => {
                    let row = Rect::new(head.x - 6.0, y + 1.0, head.w + 12.0, TODO_ROW - 2.0);
                    gfx.fill_round(&row, 5.0, pal.accent.with_alpha(0.08));
                    let ink = pal.accent.mix(pal.fg, 0.35);
                    gfx.rune(k, head.x + 8.0, y + 5.0, 12.0, ink, 1.4);
                    let what = if t.active_form.trim().is_empty() {
                        &t.content
                    } else {
                        &t.active_form
                    };
                    gfx.text_in(what, &gfx.small, &text_r, pal.fg);
                }
                TodoStatus::Pending => {
                    let ring = Rect::new(head.x + 3.5, y + TODO_ROW / 2.0 - 4.5, 9.0, 9.0);
                    gfx.stroke_round(&ring, 4.5, pal.faint.with_alpha(0.6), 1.2);
                    gfx.text_in(&t.content, &gfx.small, &text_r, pal.dim);
                }
            }
        }
    }

    /// The find bar over the top right of the conversation.
    #[allow(clippy::too_many_arguments)]
    unsafe fn find_bar(
        &self,
        gfx: &Gfx,
        pal: &Palette,
        st: &State,
        cx: f32,
        cw: f32,
        area: &Rect,
        hits: &mut Vec<(Rect, Hit)>,
    ) {
        let Some(f) = &st.find else {
            return;
        };
        let w = FIND_W.min(cw);
        let r = Rect::new(cx + cw - w, area.y + 14.0, w, 34.0);
        gfx.fill_round(&r, 10.0, pal.bg.mix(pal.fg, 0.1));
        let focused = st.keys && st.focus.as_deref() == Some(FIND_FIELD);
        gfx.stroke_round(&r, 10.0, pal.fg.with_alpha(0.15), 1.0);
        let count = if f.field.text.is_empty() {
            String::new()
        } else if f.hits.is_empty() {
            "None".to_string()
        } else {
            format!("{} of {}", f.at + 1, f.hits.len())
        };
        let buttons = 3.0 * 26.0 + 6.0;
        let count_w = 64.0;
        let text_r = Rect::new(r.x + 12.0, r.y, r.w - buttons - count_w - 16.0, r.h);
        hits.push((text_r, Hit::Tr(Act::Field(FIND_FIELD.to_string()))));
        if f.field.text.is_empty() {
            gfx.text_in(
                "Find in the conversation. Enter steps, Esc closes",
                &gfx.line,
                &text_r,
                pal.faint,
            );
        } else {
            gfx.text_in(&f.field.text, &gfx.line, &text_r, pal.fg);
        }
        if focused && st.caret_lit {
            if let Ok(l) = render::wrapped(&self.shared.gpu, &gfx.line, &f.field.text, 10_000.0) {
                let at = crate::field::utf16_at(&f.field.text, f.field.caret);
                let c = render::caret_at(&l, at);
                let (_, lh) = render::text_size(&l);
                let x = text_r.x + c.x.min(text_r.w);
                gfx.fill(
                    &Rect::new(x, r.y + (r.h - lh) / 2.0, CARET_W, lh),
                    pal.caret(),
                );
            }
        }
        let cr = Rect::new(text_r.right() + 4.0, r.y, count_w, r.h);
        gfx.text_in(&count, &gfx.small, &cr, pal.faint);
        let mut bx = r.right() - buttons;
        for (icon, act) in [
            ("\u{E70E}", Act::FindPrev),
            ("\u{E70D}", Act::FindNext),
            ("\u{E711}", Act::FindClose),
        ] {
            let b = Rect::new(bx, r.y + 4.0, 26.0, 26.0);
            gfx.text_in(icon, &gfx.icon, &b, pal.dim);
            hits.push((b, Hit::Tr(act)));
            bx += 26.0;
        }
    }

    /// What an empty Folio says, in the middle of the glass.
    pub(super) unsafe fn empty(
        &self,
        gfx: &Gfx,
        pal: &Palette,
        dir: &std::path::Path,
        area: &Rect,
    ) {
        let mid = area.y + area.h / 2.0;
        let x = area.x + area.w / 2.0;
        gfx.rune(3, x, mid - 70.0, 34.0, pal.accent.with_alpha(0.55), 2.0);
        let name = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let title = format!("Ask about {name}");
        let r = Rect::new(area.x + 20.0, mid - 22.0, area.w - 40.0, 30.0);
        gfx.text_in(&title, &gfx.big, &r, pal.fg.with_alpha(0.85));
        let r = Rect::new(area.x + 20.0, mid + 10.0, area.w - 40.0, 20.0);
        let note = "Drawn by Horadric.";
        let mut centred = gfx.button.clone();
        if let Ok(f) = text_format(
            &self.shared.gpu,
            FONT,
            12.5,
            windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT_NORMAL,
            false,
            true,
        ) {
            let _ = f.SetTextAlignment(
                windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT_CENTER,
            );
            centred = f;
        }
        gfx.text_in(note, &centred, &r, pal.faint);
    }
}

fn cache_units(
    blocks: &[Option<Built>],
) -> impl Fn(
    usize,
    u32,
) -> Option<(
    windows::Win32::Graphics::DirectWrite::IDWriteTextLayout,
    u32,
)> + '_ {
    move |b, u| {
        let unit = blocks.get(b)?.as_ref()?.scene.units.get(u as usize)?;
        Some((unit.layout.clone(), unit.text.encode_utf16().count() as u32))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horadric_core::folio::Todo;

    #[test]
    fn thought_line_counts_words_once_done() {
        assert_eq!(thought_line("", false), "Thought");
        assert_eq!(thought_line("hmm", false), "Thought \u{b7} 1 word");
        assert_eq!(thought_line("a b\nc", false), "Thought \u{b7} 3 words");
        assert_eq!(
            thought_line(&"w ".repeat(1500), false),
            "Thought \u{b7} 1.5k words"
        );
        assert_eq!(thought_line("a b", true), "Thinking\u{2026}");
    }

    #[test]
    fn thought_glimpse_is_the_first_line_or_the_newest() {
        let t = "\n**Plan** \n\nread the file\n- then edit it\n";
        assert_eq!(thought_glimpse(t, false), "Plan");
        assert_eq!(thought_glimpse(t, true), "- then edit it");
        assert_eq!(thought_glimpse("  \n", true), "");
    }

    #[test]
    fn lane_meta_says_only_what_is_known() {
        assert_eq!(lane_meta("", 0, 0, None), "");
        assert_eq!(
            lane_meta("sonnet", 1, 950, Some(2_000)),
            "Sonnet \u{b7} 1 tool use \u{b7} 950 tokens \u{b7} 2.0 s"
        );
        assert_eq!(
            lane_meta(" ", 3, 12_300, None),
            "3 tool uses \u{b7} 12.3k tokens"
        );
    }

    #[test]
    fn todo_progress_counts_and_names_the_one_in_hand() {
        let todo = |content: &str, active: &str, status| Todo {
            content: content.into(),
            active_form: active.into(),
            status,
        };
        let list = [
            todo("Read", "Reading", TodoStatus::Completed),
            todo("Test", "Testing", TodoStatus::InProgress),
            todo("Ship", "", TodoStatus::Pending),
        ];
        assert_eq!(todo_progress(&list), (1, 3, Some("Testing")));
        let list = [todo("Test", " ", TodoStatus::InProgress)];
        assert_eq!(todo_progress(&list), (0, 1, Some("Test")));
        assert_eq!(todo_progress(&[]), (0, 0, None));
    }

    #[test]
    fn a_copy_shows_for_a_moment() {
        let at = Instant::now();
        assert_eq!(copy_left(at, at), Some(COPIED_FOR));
        let later = at + Duration::from_millis(1000);
        assert_eq!(copy_left(at, later), Some(Duration::from_millis(500)));
        assert_eq!(copy_left(at, at + COPIED_FOR), None);
        assert_eq!(copy_left(at, at + Duration::from_secs(5)), None);
    }

    #[test]
    fn copied_names_only_what_was_copied() {
        COPIED.set(Some(copy_key("fn main() {}")));
        assert!(copied("fn main() {}"));
        assert!(!copied("fn main() { }"));
        COPIED.set(None);
        assert!(!copied("fn main() {}"));
    }
}
