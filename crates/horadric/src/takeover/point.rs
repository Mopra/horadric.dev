//! Pointing and numbers: what the engine shows the human on their screen
//! without acting.
//!
//! `takeover_point` answers "where is the export button?" with a frame
//! round the button, drawn by the app. `takeover_numbers` puts a number
//! beside each control of a window that can be pressed, so the human can
//! say one. Neither sends any input or moves the pointer, so each needs
//! only the look at the program that a snapshot needs, and the Hireling's
//! stops have nothing to hold back.
//!
//! The engine finds the elements and where they are; the app draws them
//! and takes them down again (`ghost/pointing.rs` in `horadric-ui`). What
//! is to be drawn rides on an ordinary `desktop.allow` for a look, as its
//! `show`, so the app draws only what it would have let the session read.
//!
//! Where UI Automation names nothing (a canvas, a remote desktop, a
//! toolkit of its own) the window's picture is read instead (`ocr`). What
//! is found that way has a place and no element: it can be framed and
//! numbered, and a click on its number is a click at a point. The app is
//! told what stands there all the same: the word the number stood beside
//! ([`Pictured`]), else what the program says is at the point
//! (`hit::spot`), else that it is a bare point ([`Under`]). A number on
//! the words "Pay now" is a click on "Pay now", and is asked about as one.
//!
//! The numbers and a click at a point are the reflexes' alone
//! ([`reflex_only`]): the app answers a number the human said, and no
//! model's session is listed either, so one calling them is refused.

use std::time::{Duration, Instant};

use horadric_core::hireling_risk;
use serde_json::{json, Value};
use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::UI::Accessibility::UIA_IsOffscreenPropertyId;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
    MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
    MOUSEEVENTF_VIRTUALDESK,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetCursorPos, GetSystemMetrics, GetWindowThreadProcessId, WindowFromPoint,
    GA_ROOT, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

use super::{
    absolute, act_of, actionable, after_action, allow_act, allow_body, allowed, cached_bool,
    came_of, centre, covered, has_place, hwnd, info, is_dialog, looked, mark_here, mouse,
    mouse_let_go, not_named, ocr, report, runtime_id, send, session_risk, short, text, touch,
    tree_diff, wanted, watch, window_rect, Aim, Before, Doing, Kind, Node, Scene, Takeover, Target,
    Window, BLOCKED, TREE_WAIT,
};

/// The screen point a click names in place of an element: `at` as
/// `[x, y]`, when the call names neither a ref nor a name.
pub(super) fn at_of(args: &Value) -> Option<(i32, i32)> {
    if args.get("ref").is_some_and(|v| !v.is_null())
        || args.get("name").is_some_and(|v| !v.is_null())
    {
        return None;
    }
    let at = args.get("at")?.as_array()?;
    let n = |i: usize| at.get(i)?.as_i64().and_then(|n| i32::try_from(n).ok());
    (at.len() == 2).then(|| Some((n(0)?, n(1)?))).flatten()
}

/// What refuses the numbers, or a click at a point, from anything but a
/// reflex: a model's session has refs, names and a drag's points to act
/// by, and these two were made for the number the human says.
pub fn reflex_only(reflex: bool, what: &str) -> Result<(), String> {
    match reflex {
        true => Ok(()),
        false => Err(format!(
            "{what} is not for a session to call: act by a ref from takeover_snapshot or by a \
             name, and where there is neither, by takeover_drag with points read off a \
             takeover_screenshot"
        )),
    }
}

/// How long the words of a numbered window are kept for the click a
/// number leads to. The app takes the numbers down well before this.
const PICTURED_FOR: Duration = Duration::from_secs(45);

/// The words read off a window's picture that the numbers were put
/// beside, kept so a click on such a number can say what it clicks.
pub struct Pictured {
    pub hwnd: isize,
    /// Each word's place on screen and the word itself.
    pub words: Vec<(Rect, String)>,
    pub at: Instant,
}

impl Pictured {
    /// The word at screen point `p` of window `hwnd`, while it is kept.
    pub fn word_at(&self, hwnd: isize, p: (i32, i32), now: Instant) -> Option<&str> {
        if self.hwnd != hwnd || now.duration_since(self.at) > PICTURED_FOR {
            return None;
        }
        word_at(&self.words, p)
    }
}

/// The word of `words` whose place holds point `p`.
pub fn word_at(words: &[(Rect, String)], (x, y): (i32, i32)) -> Option<&str> {
    words
        .iter()
        .find(|(r, _)| x >= r[0] && x < r[2] && y >= r[1] && y < r[3])
        .map(|(_, word)| word.as_str())
}

/// What a click or a drag at a point lands on, as the app is told it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Under {
    pub control: String,
    pub name: String,
    /// How it is known: [`BY_OCR`], [`BY_HIT`] or [`BY_BARE`].
    pub by: &'static str,
}

/// A word read off the window's picture stands at the point.
pub const BY_OCR: &str = "ocr";
/// The program said through UI Automation what is at the point.
pub const BY_HIT: &str = "hit";
/// Nothing could be told of the point.
pub const BY_BARE: &str = "bare";

/// What is at a point: the `word` the picture showed there first, since
/// where it was read UI Automation named next to nothing; else what the
/// program said (`hit`: a control type and a name); else a bare point. A
/// word is told as a text, the control type whose name says what a click
/// on it does.
pub fn under(word: Option<&str>, hit: Option<(&str, &str)>) -> Under {
    match (word.map(str::trim).filter(|w| !w.is_empty()), hit) {
        (Some(word), _) => Under {
            control: "Text".into(),
            name: word.into(),
            by: BY_OCR,
        },
        (None, Some((control, name))) => Under {
            control: control.into(),
            name: name.into(),
            by: BY_HIT,
        },
        (None, None) => Under {
            by: BY_BARE,
            ..Under::default()
        },
    }
}

impl Under {
    /// As it stands in the question: nothing for a bare point.
    pub fn said(&self) -> String {
        match (self.by, self.name.trim()) {
            (BY_BARE, _) => String::new(),
            (BY_OCR, name) => format!(" (on the words {:?})", short(name, 40)),
            (_, "") => format!(" (on a {})", self.control),
            (_, name) => format!(" (on {} {:?})", self.control, short(name, 40)),
        }
    }

    /// Whether what the program says is there now is still what the
    /// human was asked about. Only what the program itself said can be
    /// asked again; a word off the picture and a bare point stand.
    pub fn still(&self, now: &Under) -> bool {
        self.by != BY_HIT
            || (now.by == BY_HIT && now.control == self.control && now.name == self.name)
    }
}

/// What refuses a click or a drag whose point holds something else than
/// the human was asked about.
pub fn moved_under(was: &Under, now: &Under) -> String {
    format!(
        "what is at that point changed since it was asked about{} (now{}), so nothing was sent; \
         look again and act on what is there",
        was.said(),
        match now.said() {
            s if s.is_empty() => " nothing that can be told".to_string(),
            s => s,
        }
    )
}

/// How long asking the program what stands at a drag's points may take
/// in all. A drawing of many strokes is many points, and each is a call.
pub const ENDS_BUDGET: Duration = Duration::from_millis(1500);

/// The points of a drag where the button goes down or comes up: each
/// stroke's first point and its last, in order, a point given twice in a
/// row once. Where both of a stroke are on one control, the stroke is a
/// click on it.
pub fn stroke_ends(strokes: &[Vec<(i32, i32)>]) -> Vec<(i32, i32)> {
    let mut ends: Vec<(i32, i32)> = Vec::new();
    for stroke in strokes {
        for p in [stroke.first(), stroke.last()].into_iter().flatten() {
            if ends.last() != Some(p) {
                ends.push(*p);
            }
        }
    }
    ends
}

/// Which of a drag's `ends` the act is told by, in its control type and
/// name: the first one a click on which is `risky` or that is named by a
/// word that sends, deletes or pays, so the question is about what calls
/// for it. The first end otherwise.
pub fn telling<'a>(ends: &[&'a Under], risky: impl Fn(&Under) -> bool) -> Option<&'a Under> {
    let calls = |u: &&&Under| risky(u) || hireling_risk::commit_word(&u.name).is_some();
    ends.iter().find(calls).or(ends.first()).copied()
}

/// The most frames one question puts up. More than a handful round as
/// many controls answers nothing.
pub const MOST_FRAMES: usize = 5;

/// The most numbers put up at once.
pub const MOST_NUMBERS: usize = 48;

/// How long the picture of a window may take to read.
const OCR_WAIT: Duration = Duration::from_millis(2500);

/// Fewer controls than this in a window, and its picture is read too: UI
/// Automation is likely blind to what it shows.
const FEW: usize = 3;

/// Screen pixels: left, top, right, bottom.
pub type Rect = [i32; 4];

/// One thing to show: where it is, what it is called, and how a click on
/// it is aimed.
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub rect: Rect,
    pub name: String,
    /// The element's ref, none for what only the picture showed.
    pub r: Option<String>,
}

impl Mark {
    /// How the answer names it.
    fn said(&self) -> String {
        match &self.r {
            Some(r) => format!("{} [{r}]", self.name),
            None => self.name.clone(),
        }
    }
}

fn rect_of(r: RECT) -> Rect {
    [r.left, r.top, r.right, r.bottom]
}

fn overlap(a: Rect, b: Rect) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

fn inside(a: Rect, b: Rect) -> bool {
    a[0] >= b[0] && a[1] >= b[1] && a[2] <= b[2] && a[3] <= b[3]
}

/// Every element `wanted` names, by its name or its automation id, among
/// those `apt` marks as on screen: all the whole matches when there are
/// any, else all that hold it in their name, else in their id. The same
/// steps as `pick_name`, which takes the first of them for a click; a
/// question about where something is gets them all.
pub fn pick_all(names: &[String], ids: &[String], apt: &[bool], wanted: &str) -> Vec<usize> {
    let w = wanted.trim().to_lowercase();
    if w.is_empty() {
        return Vec::new();
    }
    let low = |v: &[String]| -> Vec<String> { v.iter().map(|n| n.trim().to_lowercase()).collect() };
    let (names, ids) = (low(names), low(ids));
    let id = |i: usize| ids.get(i).map(String::as_str).unwrap_or("");
    let fit = |i: usize| apt.get(i).copied().unwrap_or(false);
    let steps: [&dyn Fn(usize) -> bool; 3] = [
        &|i| names[i] == w || id(i) == w,
        &|i| names[i].contains(&w),
        &|i| id(i).contains(&w),
    ];
    steps
        .iter()
        .map(|step| (0..names.len()).filter(|&i| fit(i) && step(i)).collect())
        .find(|hits: &Vec<usize>| !hits.is_empty())
        .unwrap_or_default()
}

/// The controls of a lean read that a number goes beside: what can be
/// pressed, enabled, on screen inside `window`, in reading order. A
/// document is left out, since a number beside a page of text says
/// nothing, and so is an element drawn at the very place of one taken
/// already (a row and the link that fills it).
pub fn pressable(nodes: &[Node], refs: &[String], window: Rect) -> Vec<Mark> {
    let area = |r: Rect| i64::from(r[2] - r[0]) * i64::from(r[3] - r[1]);
    let mut out: Vec<Mark> = Vec::new();
    for (n, r) in nodes.iter().zip(refs) {
        let [x, y, w, h] = n.rect;
        let rect = [
            window[0] + x,
            window[1] + y,
            window[0] + x + w,
            window[1] + y + h,
        ];
        let fits = w >= 6 && h >= 6 && inside(rect, window) && area(rect) * 2 < area(window);
        if !actionable(n) || !n.enabled || n.control == "Document" || !fits {
            continue;
        }
        // A cell that does nothing of its own is its row's.
        if n.cell && n.actions.is_empty() {
            continue;
        }
        let same = |m: &Mark| (0..4).all(|k| (m.rect[k] - rect[k]).abs() <= 2);
        if out.iter().any(same) {
            continue;
        }
        let name = match n.name.trim() {
            "" => n.control.to_string(),
            name => format!("{} {:?}", n.control, short(name, 40)),
        };
        out.push(Mark {
            rect,
            name,
            r: Some(r.clone()),
        });
    }
    reading_order(&mut out);
    out
}

/// Top to bottom, then left to right, with what stands on one line (tops
/// within half a line of each other) read as a line.
fn reading_order(marks: &mut [Mark]) {
    marks.sort_by_key(|m| (m.rect[1], m.rect[0]));
    let mut line_top = i32::MIN;
    let mut line = 0i32;
    let mut keyed: Vec<(i32, i32, usize)> = Vec::with_capacity(marks.len());
    for (i, m) in marks.iter().enumerate() {
        let half = ((m.rect[3] - m.rect[1]) / 2).max(4);
        if line_top == i32::MIN || m.rect[1] - line_top > half {
            line += 1;
            line_top = m.rect[1];
        }
        keyed.push((line, m.rect[0], i));
    }
    keyed.sort();
    let sorted: Vec<Mark> = keyed.iter().map(|&(_, _, i)| marks[i].clone()).collect();
    marks.clone_from_slice(&sorted);
}

/// A badge's size in pixels for number `n` at `scale`: room for its
/// digits, as tall as a line of small text.
pub fn badge_size(n: usize, scale: f32) -> (i32, i32) {
    let digits = if n >= 10 { 2.0 } else { 1.0 };
    (
        ((10.0 + 7.0 * digits) * scale).round() as i32,
        (16.0 * scale).round() as i32,
    )
}

/// Where each control's number goes: beside it and not over it, inside
/// `window`, over no other control and no other badge. Left of the
/// control first, where a reader looks for a number, then above, below
/// and right of it. A control with no such place free gets its number on
/// its own top left corner, half over it, when no other badge is there,
/// and none otherwise. At most `most` are placed, numbered from 1 in the
/// order given; each is (the control's index, the badge's rectangle).
pub fn place_badges(
    controls: &[Rect],
    window: Rect,
    scale: f32,
    most: usize,
) -> Vec<(usize, Rect)> {
    let gap = (2.0 * scale).round() as i32;
    let mut placed: Vec<(usize, Rect)> = Vec::new();
    for (i, c) in controls.iter().enumerate() {
        if placed.len() >= most {
            break;
        }
        let (w, h) = badge_size(placed.len() + 1, scale);
        let mid = (c[1] + c[3] - h) / 2;
        let at = |x: i32, y: i32| [x, y, x + w, y + h];
        let beside = [
            at(c[0] - gap - w, mid),
            at(c[0], c[1] - gap - h),
            at(c[0], c[3] + gap),
            at(c[2] + gap, mid),
        ];
        let free = |b: &Rect| inside(*b, window) && !placed.iter().any(|(_, p)| overlap(*b, *p));
        let clear = |b: &Rect| !controls.iter().any(|o| overlap(*b, *o));
        let corner = at(c[0] - w / 2, c[1] - h / 2);
        let spot = beside
            .iter()
            .find(|b| free(b) && clear(b))
            .or(Some(&corner).filter(|b| free(b)));
        if let Some(b) = spot {
            placed.push((i, *b));
        }
    }
    placed
}

/// What the app is handed to draw, as the `show` of a look. `hwnd` is the
/// window the items were read from, which for a dialog is not the window
/// the look is asked for (its owner, by which the grant is kept): the
/// marks belong to the dialog, and go when it moves or closes.
pub fn show_json(kind: &str, hwnd: isize, items: Vec<Value>, of: usize) -> Value {
    json!({ "kind": kind, "hwnd": hwnd, "items": items, "of": of })
}

/// What a point's answer says: what was framed, and that nothing was
/// done to it. `of` is how many answered to the name, `by_text` that
/// they were read off the window's picture.
pub fn point_said(title: &str, asked: &str, marks: &[Mark], of: usize, by_text: bool) -> String {
    let names = marks.iter().map(Mark::said).collect::<Vec<_>>().join(", ");
    let mut said = match (by_text, of) {
        (true, 1) => format!(
            "UI Automation names nothing like {asked:?} in {title:?}, so its picture was read: \
             framed the one place it says so."
        ),
        (true, _) => format!(
            "UI Automation names nothing like {asked:?} in {title:?}, so its picture was read: \
             it says so in {of} places, and {} of them are framed.",
            marks.len()
        ),
        (false, 1) => format!("Framed {names} on screen in {title:?}."),
        (false, _) if of > marks.len() => format!(
            "{of} elements of {title:?} answer to {asked}. Framed the first {}: {names}.",
            marks.len()
        ),
        (false, _) => {
            format!("{of} elements of {title:?} answer to {asked}. Framed them: {names}.")
        }
    };
    said.push_str(
        " The human sees the frame for a few seconds; nothing was clicked. Say in a few words \
         where it is.",
    );
    if by_text {
        said.push_str(
            " What a picture shows has no ref: act on it by takeover_screenshot's points.",
        );
    }
    said
}

impl Takeover {
    /// `takeover_point`: frames what `args` names, by ref or by name, and
    /// does nothing to it.
    pub(super) fn point<A: FnMut(Value) -> Result<Value, String>>(
        &mut self,
        app: &mut A,
        w: &Window,
        root: &Window,
        args: &Value,
        reason: &str,
    ) -> Result<Vec<Value>, String> {
        let s = |k: &str| args.get(k).and_then(Value::as_str).map(str::trim);
        if s("ref").is_none() && s("name").is_none_or(str::is_empty) {
            return Err(
                "say what to point at: its name, or a ref from takeover_snapshot".to_string(),
            );
        }
        let asked_for = wanted(args);
        let first = format!("point at {asked_for} in {:?}", w.title);
        let asked = self.ask_first(app, w, root, false, first, reason)?;
        let found = self.pointed(w, args);
        let (marks, of, by_text) = looked(app, root, asked, found)?;
        let what = format!("show the human where {asked_for} is in {:?}", w.title);
        let items = marks
            .iter()
            .map(|m| json!({ "rect": m.rect, "name": m.name }))
            .collect();
        let answer = show(
            app,
            root,
            &what,
            reason,
            show_json("point", w.hwnd, items, of),
        );
        self.heard(w, false, answer)?;
        let said = point_said(&w.title, &asked_for, &marks, of, by_text);
        let result = Ok((vec![text(said)], "Framed it on screen.".to_string()));
        report(app, root, &what, result)
    }

    /// What `args` names in `w` that has a place on screen: at most
    /// [`MOST_FRAMES`] of them, how many there were, and whether they were
    /// read off the window's picture.
    fn pointed(&mut self, w: &Window, args: &Value) -> Result<(Vec<Mark>, usize, bool), String> {
        let window = rect_of(window_rect(w.hwnd));
        let seen = |a: &Aim| {
            has_place(a.rect)
                && overlap(rect_of(a.rect), window)
                && !cached_bool(&a.el, UIA_IsOffscreenPropertyId)
        };
        let mark = |a: &Aim| Mark {
            rect: rect_of(a.rect),
            name: a.what(),
            r: runtime_id(&a.el)
                .filter(|id| !id.is_empty())
                .map(|id| tree_diff::ref_of(&id)),
        };
        if let Some(r) = args.get("ref").and_then(Value::as_str) {
            let aim = self.by_ref(w, r)?;
            if !seen(&aim) {
                return Err(format!(
                    "{} has no place on screen (scrolled out of view or hidden), so there is \
                     nothing to frame; scroll to it first",
                    aim.what()
                ));
            }
            return Ok((vec![mark(&aim)], 1, false));
        }
        let name = args.get("name").and_then(Value::as_str).unwrap_or_default();
        let found = self.all(w)?;
        let names: Vec<String> = found.iter().map(|a| a.name.clone()).collect();
        let ids: Vec<String> = found.iter().map(|a| a.automation_id.clone()).collect();
        let apt: Vec<bool> = found.iter().map(seen).collect();
        let hits = pick_all(&names, &ids, &apt, name);
        if !hits.is_empty() {
            let marks = hits
                .iter()
                .take(MOST_FRAMES)
                .map(|&i| mark(&found[i]))
                .collect();
            return Ok((marks, hits.len(), false));
        }
        let read = read_picture(w).map(|words| ocr::find(&words, name));
        match read {
            Ok(places) if !places.is_empty() => {
                let marks = places
                    .iter()
                    .take(MOST_FRAMES)
                    .map(|&(l, t, r, b)| Mark {
                        rect: [l, t, r, b],
                        name: short(name, 40),
                        r: None,
                    })
                    .collect();
                Ok((marks, places.len(), true))
            }
            Ok(_) => Err(format!(
                "{}, and its picture does not read {name:?} either. Nothing was framed",
                not_named(&w.title, &found, name)
            )),
            Err(why) => Err(format!(
                "{}. Its picture was not read ({why}). Nothing was framed",
                not_named(&w.title, &found, name)
            )),
        }
    }

    /// `takeover_numbers`: a number beside each control of `w` that can be
    /// pressed, for the human to say.
    pub(super) fn numbers<A: FnMut(Value) -> Result<Value, String>>(
        &mut self,
        app: &mut A,
        w: &Window,
        root: &Window,
        reason: &str,
    ) -> Result<Vec<Value>, String> {
        reflex_only(touch::in_reflex(), "takeover_numbers")?;
        let first = format!("number the controls of {:?}", w.title);
        let asked = self.ask_first(app, w, root, false, first, reason)?;
        let read = self.numbered(w);
        let (marks, by_text) = looked(app, root, asked, read)?;
        let window = rect_of(window_rect(w.hwnd));
        // The window's own scale, so a badge is as large as the text
        // beside it on that screen.
        let scale = unsafe { GetDpiForWindow(hwnd(w.hwnd)) }.max(96) as f32 / 96.0;
        let controls: Vec<Rect> = marks.iter().map(|m| m.rect).collect();
        let placed = place_badges(&controls, window, scale, MOST_NUMBERS);
        if placed.is_empty() {
            return Err(format!(
                "nothing in {:?} can be pressed that UI Automation or its picture shows, so \
                 there is nothing to number",
                w.title
            ));
        }
        let items: Vec<Value> = placed
            .iter()
            .enumerate()
            .map(|(n, (i, badge))| {
                let m = &marks[*i];
                let mut item = json!({
                    "n": n + 1,
                    "rect": m.rect,
                    "badge": badge,
                    "name": m.name,
                });
                match (&m.r, centre(m.rect[0], m.rect[1], m.rect[2], m.rect[3])) {
                    (Some(r), _) => item["ref"] = json!(r),
                    (None, Some((x, y))) => item["at"] = json!([x, y]),
                    (None, None) => {}
                }
                item
            })
            .collect();
        let what = format!("number the controls of {:?} for the human", w.title);
        let of = marks.len();
        let answer = show(
            app,
            root,
            &what,
            reason,
            show_json("numbers", w.hwnd, items, of),
        );
        self.heard(w, false, answer)?;
        let listed = placed
            .iter()
            .enumerate()
            .map(|(n, (i, _))| format!("{} {}", n + 1, marks[*i].said()))
            .collect::<Vec<_>>()
            .join("\n");
        let mut said = format!(
            "Put {} numbers on screen in {:?}; the human can say one to click it.{}\n{listed}",
            placed.len(),
            w.title,
            if by_text {
                " Some were read off the window's picture and have no ref."
            } else {
                ""
            }
        );
        if of > placed.len() {
            said.push_str(&format!(
                "\n({} more controls got no number, for want of room)",
                of - placed.len()
            ));
        }
        let result = Ok((vec![text(said)], "Numbered its controls.".to_string()));
        report(app, root, &what, result)
    }

    /// What a number goes beside in `w`, from one lean read kept by ref,
    /// so the click a number leads to aims at the very element. Where
    /// that finds next to nothing, the short phrases of the window's
    /// picture are added, which the second value says.
    fn numbered(&mut self, w: &Window) -> Result<(Vec<Mark>, bool), String> {
        let window = rect_of(window_rect(w.hwnd));
        let t = self.read_tree(w, true, TREE_WAIT)?;
        let mut marks = pressable(&t.nodes, &t.refs, window);
        self.snap.keep(w.hwnd, t.refs, t.elements, &t.nodes);
        let mut by_text = false;
        // Whatever an earlier numbering read is of a picture gone since.
        self.snap.pictured = None;
        if marks.len() < FEW {
            if let Ok(words) = read_picture(w) {
                let mut kept = Vec::new();
                for (name, (l, t, r, b)) in ocr::pressable(&words) {
                    let rect = [l, t, r, b];
                    if inside(rect, window) && !marks.iter().any(|m| overlap(m.rect, rect)) {
                        by_text = true;
                        kept.push((rect, name.clone()));
                        marks.push(Mark {
                            rect,
                            name: format!("{:?}", short(&name, 40)),
                            r: None,
                        });
                    }
                }
                self.snap.pictured = Some(Pictured {
                    hwnd: w.hwnd,
                    words: kept,
                    at: Instant::now(),
                });
            }
        }
        Ok((marks, by_text))
    }

    /// What a click at screen point `at` of `w` lands on: the word a
    /// number stood beside there, else what the program says is there.
    pub(super) fn under_point(&mut self, w: &Window, at: (i32, i32)) -> Under {
        let pictured = self.snap.pictured.as_ref();
        let word = pictured.and_then(|p| p.word_at(w.hwnd, at, Instant::now()));
        if word.is_some() {
            return under(word, None);
        }
        let begun = Instant::now();
        let spot = self
            .com()
            .ok()
            .and_then(|com| super::hit::spot(&com.uia, &com.one, at, w.pid));
        mark_here(
            "point.hit",
            Some(begun.elapsed().as_millis() as u64),
            spot.as_ref().map_or("no answer", |s| s.control),
        );
        under(None, spot.as_ref().map(|s| (s.control, s.name.as_str())))
    }

    /// `takeover_click` with `at`, a screen point, in place of an
    /// element: the click a number leads to when it stands on what only
    /// the window's picture showed. No element is named, so the app is
    /// told what stands at the point instead ([`Under`]) and judges the
    /// click by that, as it judges a click on an element by its name.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn click_bare<A: FnMut(Value) -> Result<Value, String>>(
        &mut self,
        app: &mut A,
        w: &Window,
        root: &Window,
        at: (i32, i32),
        (button, double): (&str, bool),
        risky: bool,
        reason: &str,
        settle: Duration,
    ) -> Result<Vec<Value>, String> {
        reflex_only(touch::in_reflex(), "A click at a point (at)")?;
        let o = window_rect(w.hwnd);
        let how = match (button, double) {
            ("left", false) => "click".to_string(),
            ("left", true) => "double click".to_string(),
            (b, false) => format!("{b} click"),
            (b, true) => format!("{b} double click"),
        };
        let place = format!("{},{}", at.0 - o.left, at.1 - o.top);
        let first = format!("{how} at {place} in {:?}", w.title);
        let asked = self.ask_first(app, w, root, true, first, reason)?;
        let said = self.said(w);
        let on = self.under_point(w, at);
        looked(app, root, asked, Ok(()))?;
        let what = format!("{how} at {place}{} in {:?}", on.said(), w.title);
        let scene = Scene {
            title: &w.title,
            dialog: is_dialog(w),
            elevated: self.part,
            said: &said,
            target: Target {
                control: &on.control,
                name: &on.name,
                automation_id: "",
            },
        };
        let risky = risky || session_risk(Doing::Click, &scene).is_some();
        let act = act_of(Kind::Click, w, &said, &on.control, &on.name, "");
        let answer = allow_act(app, root, &what, risky, &act, Some(at), reason, false);
        self.heard(w, true, answer)?;
        watch::follow(root);
        let mut before = Before::now();
        self.snap.acting(w);
        mark_here("input.start", None, "click");
        let acted = self.hands_free(app, w, root, &mut before, |me| {
            me.still_under(w, at, &on)?;
            me.click_at(w, at, button, double)
        });
        mark_here("input.sent", None, "click");
        let back = after_action(before.front.as_ref(), w, settle, acted.is_ok(), before.mark);
        let result = acted.map(|mut said| {
            said.push_str(&came_of(&before.windows, w, before.mark));
            said.push_str(&back);
            (vec![text(said.clone())], said)
        });
        report(app, root, &what, result)
    }

    /// Refuses when what the program says is at `at` is no longer what
    /// the human was asked about (`was`): they may have taken a minute
    /// and a half to answer, and the click lands on whatever is there
    /// now.
    pub(super) fn still_under(
        &mut self,
        w: &Window,
        at: (i32, i32),
        was: &Under,
    ) -> Result<(), String> {
        if was.by != BY_HIT {
            return Ok(());
        }
        let now = self.under_point(w, at);
        match was.still(&now) {
            true => Ok(()),
            false => Err(moved_under(was, &now)),
        }
    }

    /// A click at screen point `at` in `w`. No element answers for the
    /// point, so nothing is looked up: the click lands on whatever of the
    /// program is there, as a drag's first point does.
    fn click_at(
        &mut self,
        w: &Window,
        at: (i32, i32),
        button: &str,
        double: bool,
    ) -> Result<String, String> {
        super::bring_forward(w)?;
        let o = window_rect(w.hwnd);
        let (x, y) = at;
        if x < o.left || x >= o.right || y < o.top || y >= o.bottom {
            return Err(format!(
                "{x},{y} is outside {:?} now (the window moved or changed size), so nothing was \
                 clicked",
                w.title
            ));
        }
        let thing = format!("the point {},{} of the window", x - o.left, y - o.top);
        uncovered(w, &thing, at)?;
        real_click(at, button, double)?;
        Ok(format!(
            "Clicked {thing} with a real {}{button} click. No element was named, so look at what \
             it did.",
            if double { "double " } else { "" },
        ))
    }
}

/// The words of `w` read off its picture. For no session but the Hireling's
/// of a window the companion never reads (a password manager, a private
/// window).
fn read_picture(w: &Window) -> Result<Vec<ocr::Word>, String> {
    if !touch::hireling() && horadric_ui::companion::front::never_read(w.hwnd) {
        return Err("this window is among those never read".into());
    }
    ocr::words(w.hwnd, OCR_WAIT)
}

/// Asks the app for a look at `window` that carries `show`, which it
/// draws when the look is allowed.
fn show<A: FnMut(Value) -> Result<Value, String>>(
    app: &mut A,
    window: &Window,
    what: &str,
    reason: &str,
    show: Value,
) -> Result<(), String> {
    let mut body = allow_body(window, "see", what, false, None, reason);
    body["show"] = show;
    let answer = app(body)?;
    touch::told(&answer);
    allowed(answer, what)
}

/// Refuses a click at `at` that would drop what the human drags, or land
/// on another program lying over `w` there. The top window found at the
/// point otherwise, which is `w` or a popup of its program.
pub(super) fn uncovered(w: &Window, thing: &str, (x, y): (i32, i32)) -> Result<isize, String> {
    if !mouse_let_go() {
        return Err(format!(
            "the user is holding a mouse button (dragging something), and a click now would \
             drop it, so {thing} was not clicked; try again in a moment"
        ));
    }
    // Horadric's overlay lets the mouse through, so Windows does not name
    // it here.
    unsafe {
        let under = WindowFromPoint(POINT { x, y });
        let top = GetAncestor(under, GA_ROOT);
        let mut pid = 0;
        GetWindowThreadProcessId(top, Some(&mut pid));
        if covered(!under.is_invalid(), pid, w.pid) {
            let c = info(top.0 as isize);
            return Err(format!(
                "{thing} is covered there by {:?} ({}), so a click would land on that; nothing \
                 was clicked",
                c.title, c.exe
            ));
        }
        Ok(top.0 as isize)
    }
}

/// A real click at screen point `at`, the human's pointer put back after.
pub(super) fn real_click((x, y): (i32, i32), button: &str, double: bool) -> Result<(), String> {
    let desk = unsafe {
        [
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        ]
    };
    let (ax, ay) = absolute(x, y, desk);
    let at = MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK | MOUSEEVENTF_MOVE;
    let (down, up) = match button {
        "right" => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
        "middle" => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
        _ => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
    };
    let mut inputs = vec![mouse(ax, ay, at)];
    for _ in 0..if double { 2 } else { 1 } {
        inputs.push(mouse(ax, ay, at | down));
        inputs.push(mouse(ax, ay, at | up));
    }
    let mut was = POINT::default();
    let had = unsafe { GetCursorPos(&mut was) }.is_ok();
    let sent = send(&inputs);
    std::thread::sleep(Duration::from_millis(60));
    if had {
        touch::put_back(was.x, was.y, desk);
    }
    match sent {
        true => Ok(()),
        false => Err(BLOCKED.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_question_gets_every_whole_match_before_any_part() {
        let names = strings(&["Save", "Save as", "save", "Autosave", ""]);
        let ids = strings(&["", "", "", "", "btnSave"]);
        let all = vec![true; 5];
        assert_eq!(pick_all(&names, &ids, &all, "Save"), vec![0, 2]);
        assert_eq!(pick_all(&names, &ids, &all, "save a"), vec![1]);
        assert_eq!(pick_all(&names, &ids, &all, "auto"), vec![3]);
        // Only an id holds it.
        assert_eq!(pick_all(&names, &ids, &all, "btnsave"), vec![4]);
        assert_eq!(pick_all(&names, &ids, &all, "print"), Vec::<usize>::new());
        assert_eq!(pick_all(&names, &ids, &all, "  "), Vec::<usize>::new());
    }

    #[test]
    fn what_is_off_screen_answers_no_question() {
        let names = strings(&["Save", "Save", "Save as"]);
        let ids = strings(&["", "", ""]);
        // The whole match off screen leaves the one on screen.
        assert_eq!(
            pick_all(&names, &ids, &[false, true, true], "save"),
            vec![1]
        );
        // None on screen by the whole name: the part on screen answers.
        assert_eq!(
            pick_all(&names, &ids, &[false, false, true], "save"),
            vec![2]
        );
    }

    fn node(control: &'static str, name: &str, rect: [i32; 4]) -> Node {
        Node {
            control,
            name: name.into(),
            enabled: true,
            rect,
            actions: vec!["invoke"],
            ..Node::default()
        }
    }

    #[test]
    fn a_point_is_told_by_the_word_there_then_the_program_then_as_bare() {
        // A number on the words "Pay now", which only the picture showed.
        let pay = under(Some("Pay now"), Some(("Pane", "Shop")));
        assert_eq!(
            (pay.control.as_str(), pay.name.as_str(), pay.by),
            ("Text", "Pay now", "ocr")
        );
        assert_eq!(pay.said(), " (on the words \"Pay now\")");
        // What the program says is there.
        let send = under(None, Some(("Button", "Send")));
        assert_eq!(
            (send.control.as_str(), send.name.as_str(), send.by),
            ("Button", "Send", "hit")
        );
        assert_eq!(send.said(), " (on Button \"Send\")");
        assert_eq!(under(Some("  "), Some(("Pane", ""))).said(), " (on a Pane)");
        // Nothing told: a bare point, as before.
        let bare = under(None, None);
        assert_eq!(
            (bare.control.as_str(), bare.name.as_str(), bare.by),
            ("", "", "bare")
        );
        assert_eq!(bare.said(), "");
    }

    #[test]
    fn a_click_is_not_sent_on_something_else_than_was_asked_about() {
        let send = under(None, Some(("Button", "Send")));
        assert!(send.still(&under(None, Some(("Button", "Send")))));
        assert!(!send.still(&under(None, Some(("Button", "Delete")))));
        assert!(!send.still(&under(None, Some(("Hyperlink", "Send")))));
        // The program no longer says: not what was asked about either.
        assert!(!send.still(&under(None, None)));
        // A word off the picture and a bare point can not be asked again.
        assert!(under(Some("Pay now"), None).still(&under(None, None)));
        assert!(under(None, None).still(&under(None, Some(("Button", "Send")))));
        let no = moved_under(&send, &under(None, Some(("Button", "Delete"))));
        assert!(
            no.contains("Button \"Send\"") && no.contains("Button \"Delete\""),
            "{no}"
        );
        assert!(no.contains("nothing was sent"));
    }

    #[test]
    fn a_drag_is_told_by_the_end_that_calls_for_a_question() {
        // Each stroke's first and last point, a tiny stroke's once.
        let strokes = vec![
            vec![(1, 1), (5, 5), (9, 9)],
            vec![(9, 9), (9, 9)],
            vec![(3, 3)],
        ];
        assert_eq!(stroke_ends(&strokes), [(1, 1), (9, 9), (3, 3)]);
        assert!(stroke_ends(&[]).is_empty());
        let canvas = under(None, Some(("Pane", "Canvas")));
        let send = under(None, Some(("Button", "Send")));
        let bare = under(None, None);
        // A short drag that starts on a canvas and ends on Send.
        let calm = |_: &Under| false;
        assert_eq!(telling(&[&canvas, &send], calm), Some(&send));
        assert_eq!(telling(&[&send, &canvas], calm), Some(&send));
        // Nothing that calls for a question: the first end.
        assert_eq!(telling(&[&canvas, &bare], calm), Some(&canvas));
        assert_eq!(telling(&[&bare], calm), Some(&bare));
        assert_eq!(telling(&[], calm), None);
        // A word off the picture counts as a name.
        let pay = under(Some("Pay now"), None);
        assert_eq!(telling(&[&bare, &pay], calm), Some(&pay));
        // The window makes a plain name risky.
        let ok = under(None, Some(("Button", "OK")));
        let dialog = |u: &Under| u.name == "OK";
        assert_eq!(telling(&[&canvas, &ok], dialog), Some(&ok));
    }

    #[test]
    fn a_number_s_word_is_found_by_its_place_while_it_is_kept() {
        let at = Instant::now();
        let kept = Pictured {
            hwnd: 5,
            words: vec![
                ([10, 10, 90, 30], "Pay now".into()),
                ([10, 40, 90, 60], "Back".into()),
            ],
            at,
        };
        assert_eq!(kept.word_at(5, (50, 20), at), Some("Pay now"));
        assert_eq!(kept.word_at(5, (50, 45), at), Some("Back"));
        assert_eq!(kept.word_at(5, (50, 35), at), None);
        // Another window, or long after the numbers went down.
        assert_eq!(kept.word_at(6, (50, 20), at), None);
        assert_eq!(
            kept.word_at(5, (50, 20), at + PICTURED_FOR + Duration::from_secs(1)),
            None
        );
    }

    #[test]
    fn the_numbers_and_a_click_at_a_point_are_the_reflexes_alone() {
        assert_eq!(reflex_only(true, "takeover_numbers"), Ok(()));
        let no = reflex_only(false, "takeover_numbers").unwrap_err();
        assert!(
            no.starts_with("takeover_numbers is not for a session to call"),
            "{no}"
        );
    }

    #[test]
    fn what_is_shown_names_the_window_it_was_read_from() {
        let show = show_json("numbers", 77, vec![json!({ "n": 1 })], 3);
        assert_eq!(
            show,
            json!({ "kind": "numbers", "hwnd": 77, "items": [{ "n": 1 }], "of": 3 })
        );
    }

    #[test]
    fn numbers_go_to_what_can_be_pressed_on_screen_in_reading_order() {
        let window = [100, 100, 900, 700];
        let mut gone = node("Button", "Hidden", [10, 300, 80, 24]);
        gone.state = vec!["offscreen"];
        let mut off = node("Button", "Greyed", [10, 340, 80, 24]);
        off.enabled = false;
        let mut label = node("Text", "Just words", [10, 380, 80, 24]);
        label.actions = Vec::new();
        let nodes = vec![
            node("Button", "Second", [200, 12, 80, 24]),
            node("Button", "", [10, 10, 24, 24]),
            node("Hyperlink", "Below", [10, 60, 80, 20]),
            gone,
            off,
            label,
            node("Document", "Page", [10, 100, 300, 200]),
            // Larger than half the window: a surface, not a control.
            node("ListItem", "Everything", [0, 0, 800, 590]),
            // Past the window's edge.
            node("Button", "Outside", [790, 10, 80, 24]),
            // Drawn where the link is: the link has the number.
            node("ListItem", "Row", [10, 61, 80, 20]),
        ];
        let refs: Vec<String> = (0..nodes.len()).map(|i| format!("e{i}")).collect();
        let marks = pressable(&nodes, &refs, window);
        let said: Vec<String> = marks.iter().map(Mark::said).collect();
        assert_eq!(
            said,
            [
                "Button [e1]",
                "Button \"Second\" [e0]",
                "Hyperlink \"Below\" [e2]"
            ]
        );
        assert_eq!(marks[0].rect, [110, 110, 134, 134]);
    }

    #[test]
    fn a_badge_stands_beside_its_control_and_over_no_other() {
        let window = [0, 0, 400, 300];
        // Alone with room on its left.
        let placed = place_badges(&[[100, 100, 180, 124]], window, 1.0, 48);
        assert_eq!(placed, vec![(0, [81, 104, 98, 120])]);
        // At the window's left edge: above it.
        let placed = place_badges(&[[4, 100, 84, 124]], window, 1.0, 48);
        assert_eq!(placed, vec![(0, [4, 82, 21, 98])]);
        // A toolbar's buttons side by side under the top edge: each number
        // below its button, none over a neighbour.
        let bar: Vec<Rect> = (0..4).map(|i| [10 + i * 30, 4, 38 + i * 30, 32]).collect();
        let placed = place_badges(&bar, window, 1.0, 48);
        assert_eq!(placed.len(), 4);
        for (i, badge) in &placed {
            assert!(!bar.iter().any(|c| overlap(*badge, *c)), "{badge:?}");
            assert_eq!(badge[1], 34, "below button {i}");
        }
        for (a, (_, x)) in placed.iter().enumerate() {
            for (_, y) in &placed[a + 1..] {
                assert!(!overlap(*x, *y));
            }
        }
    }

    #[test]
    fn a_control_hemmed_in_gets_its_number_on_its_corner_or_none() {
        let window = [0, 0, 300, 300];
        // A grid with no room between its cells or round it.
        let grid: Vec<Rect> = (0..9)
            .map(|i| {
                let (c, r) = (i % 3, i / 3);
                [c * 100, r * 100, c * 100 + 100, r * 100 + 100]
            })
            .collect();
        let placed = place_badges(&grid, window, 1.0, 48);
        // Only the cells whose corner is inside the window have room, and
        // every badge is clear of every other.
        assert_eq!(
            placed.iter().map(|(i, _)| *i).collect::<Vec<_>>(),
            [4, 5, 7, 8]
        );
        for (a, (_, x)) in placed.iter().enumerate() {
            for (_, y) in &placed[a + 1..] {
                assert!(!overlap(*x, *y));
            }
        }
    }

    #[test]
    fn no_more_numbers_than_asked_and_two_digits_are_wider() {
        let window = [0, 0, 2000, 2000];
        let many: Vec<Rect> = (0..60)
            .map(|i| [100, 10 + i * 30, 180, 30 + i * 30])
            .collect();
        let placed = place_badges(&many, window, 1.0, 48);
        assert_eq!(placed.len(), 48);
        let width = |b: Rect| b[2] - b[0];
        assert!(width(placed[9].1) > width(placed[0].1));
        assert_eq!(badge_size(1, 2.0), (34, 32));
    }

    #[test]
    fn the_answer_says_what_was_framed_and_that_nothing_was_clicked() {
        let save = Mark {
            rect: [0, 0, 10, 10],
            name: "Button \"Save\"".into(),
            r: Some("e4k2m9q".into()),
        };
        let one = point_said(
            "Report",
            "the element named \"save\"",
            std::slice::from_ref(&save),
            1,
            false,
        );
        assert!(one.starts_with("Framed Button \"Save\" [e4k2m9q] on screen in \"Report\"."));
        assert!(one.contains("nothing was clicked"));
        let many = point_said(
            "Report",
            "the element named \"save\"",
            &[save.clone(), save.clone()],
            7,
            false,
        );
        assert!(
            many.starts_with("7 elements of \"Report\" answer to"),
            "{many}"
        );
        assert!(many.contains("Framed the first 2"));
        let read = point_said("Report", "save", &[save], 1, true);
        assert!(read.contains("picture was read") && read.contains("no ref"));
    }
}
