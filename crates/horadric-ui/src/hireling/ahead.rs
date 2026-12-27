//! Thinking during the pause, the app's side
//! ([`horadric_core::hireling_ahead`] has the rules and why).
//!
//! The open microphone tells a sentence a breath after its last word
//! ([`heard_early`]), while the pause that may end it still runs. When
//! the talker has nothing else to do the sentence goes to it at once
//! ([`App::hireling_ahead_begin`]), so its round trip runs beside the
//! pause and not after it.
//!
//! Until the pause is over that turn is nobody's command:
//!
//! - What the talker says and does is kept unseen ([`keep`]): no line on
//!   the orb, no voice, no memory of it.
//! - What it would do is held: its calls that act are parked before the
//!   app judges them ([`App::hireling_hold_call`]) and judged only once
//!   the pause is over. Looking is let through, so the turn gets further.
//! - The pause ending on the same words confirms it
//!   ([`App::hireling_ahead_confirm`]): what was kept is shown and said,
//!   what was parked is judged, and the turn goes on live.
//! - Anything else cuts it ([`App::hireling_ahead_cut`]): the human went
//!   on speaking ([`early_unsaid`]), other words came, a stop. Its turn is
//!   stopped as the human's second half stops one, what was parked is
//!   refused, and the talker's next prompt says the words were cut short
//!   and are replaced, since its session keeps every prompt it got.
//!
//! The hold is in the way of every keyed call (`App::browser_call`), a
//! look that draws on the screen included: a frame or numbers of words
//! the human did not finish would be seen as much as a click would.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use horadric_core::hireling_ahead as rules;
use horadric_core::hireling_talk::{self as talk, Heard};
use horadric_core::hireling_trace as trace;
use horadric_hooks::listener::BrowserCall;
use serde_json::{json, Value};

use super::super::App;
use super::{inbox, on_it, reflex, with};
use crate::orb::{self, OrbState};

/// A sentence the talker has before its pause is over.
pub(super) struct Ahead {
    /// The words, as they went.
    words: String,
    /// When they were told, for giving up on a pause that never ends.
    since: Instant,
    /// When the prompt went. None while it waits for the talker or for
    /// the read of the window in front.
    pub(super) sent: Option<Instant>,
    /// What the talker said and did since, unseen, each with why its turn
    /// failed when it is the end of one that did.
    kept: Vec<(Heard, Option<String>)>,
    /// Its turn ended already.
    ended: bool,
}

/// What the open microphone tells of a sentence ahead of its pause, in
/// the order told.
pub(super) enum Early {
    /// The words so far and the trace turn of their phrase.
    Heard(String, String),
    /// They are not what the human says.
    Unsaid,
}

thread_local! {
    /// The talker's calls held until its sentence's pause is over.
    static PARKED: RefCell<Vec<BrowserCall>> = const { RefCell::new(Vec::new()) };
}

/// Turns sent ahead this run, and how many of them were cut.
static SENT: AtomicU64 = AtomicU64::new(0);
static WASTED: AtomicU64 = AtomicU64::new(0);

/// A sentence a breath after its last word, from the ear's thread, traced
/// in `turn`: the talker may begin on it once the app is woken.
pub(crate) fn heard_early(text: String, turn: String) {
    inbox(|i| i.early.push(Early::Heard(text, turn)));
    crate::app::wake();
}

/// The sentence [`heard_early`] told is not what the human says, from any
/// thread: they went on, or it came to nothing said.
pub(crate) fn early_unsaid() {
    inbox(|i| i.early.push(Early::Unsaid));
    crate::app::wake();
}

/// Whether the talker's turn now rests on words whose pause is not over:
/// nothing it does may reach the human or the desktop yet.
pub(crate) fn unconfirmed() -> bool {
    with(|s| s.ahead.is_some())
}

/// Keeps `h` of the talker's stream unseen while its sentence waits for
/// the pause, `v` the line it was read from. Gives it back when it is the
/// human's to see.
pub(super) fn keep(h: Heard, v: &Value) -> Option<Heard> {
    with(|s| {
        let turn = s.turn.clone();
        let Some(a) = s.ahead.as_mut() else {
            return Some(h);
        };
        // Not gone yet: whatever streams is another turn's.
        let Some(sent) = a.sent else {
            return Some(h);
        };
        if a.kept.is_empty() {
            if let Some(t) = &turn {
                let ms = sent.elapsed().as_millis() as u64;
                trace::mark(t, trace::AHEAD_FIRST, Some(ms), "");
            }
        }
        let failed = match &h {
            Heard::End { ok: false, .. } => Some(super::why_failed(v)),
            _ => None,
        };
        a.ended |= matches!(h, Heard::End { .. });
        a.kept.push((h, failed));
        None
    })
}

/// Whether a call marked with trace turn `of` is a cut turn's: its turn is
/// among `cut` and is not the turn `now`. The ear gives a phrase one turn
/// however often it is written anew, so a sentence that replaces a cut one
/// can carry the same mark, and then the mark tells nothing. An unmarked
/// call tells nothing either.
fn of_cut_turn(cut: &[String], now: Option<&str>, of: &str) -> bool {
    !of.is_empty() && now != Some(of) && cut.iter().any(|c| c == of)
}

/// The calls held, taken.
fn parked() -> Vec<BrowserCall> {
    PARKED.with(|p| std::mem::take(&mut *p.borrow_mut()))
}

/// Forgets a sentence gone ahead with a talker that is no more: nothing
/// is left to stop or to tell, and a held call is answered so its caller
/// does not hang.
pub(super) fn forget() {
    with(|s| {
        s.ahead = None;
        s.cut_out = false;
        s.cut_calls = false;
        s.cut_short.clear();
    });
    for call in parked() {
        call.reply.send(json!({ "error": rules::CUT_CALL }));
    }
}

impl App {
    /// Holds `call` when it is the talker's, would act or draw, and the
    /// talker's sentence still waits for its pause: None, and the call is
    /// judged once the pause is over, or refused if the human goes on.
    /// Every other call comes straight back. In the way of every keyed
    /// call, before anything is judged (`App::browser_call`).
    pub(crate) fn hireling_hold_call(&mut self, call: BrowserCall) -> Option<BrowserCall> {
        let word = |key: &str| call.body.get(key).and_then(Value::as_str).unwrap_or("");
        let (talker, waits, cut) = with(|s| {
            // A cut turn's call can come after the next prompt went, when
            // `cut_calls` no longer says so: the turn it is marked with
            // still does, where the mark is not also the turn now.
            let late = of_cut_turn(&s.cut_turns, s.turn.as_deref(), word("trace"));
            (
                s.talker.as_deref() == Some(call.session.as_str()),
                s.ahead.as_ref().is_some_and(|a| a.sent.is_some()),
                s.cut_calls || late,
            )
        });
        if !talker || !(waits || cut) {
            return Some(call);
        }
        let by_reflex = call.body.get("reflex") == Some(&json!(true));
        // A look that asks for a frame or the numbers draws on the screen.
        let draws = !by_reflex && call.body.get("show").is_some_and(|s| !s.is_null());
        if !(draws || rules::holds(word("op"), word("action"), by_reflex)) {
            return Some(call);
        }
        if cut {
            // A call of a turn already cut, still on its way: never
            // parked, or the next sentence's pause would let it through.
            call.reply.send(json!({ "error": rules::CUT_CALL }));
            return None;
        }
        if let Some(t) = with(|s| s.turn.clone()) {
            trace::mark(&t, "ahead.held", None, word("op"));
        }
        PARKED.with(|p| p.borrow_mut().push(call));
        None
    }

    /// Once per wake and per tick: what the ear told ahead of a pause,
    /// and a sentence whose pause never came.
    pub(super) fn hireling_ahead_tend(&mut self) {
        for told in inbox(|i| std::mem::take(&mut i.early)) {
            match told {
                Early::Heard(text, turn) => self.hireling_ahead_begin(text, turn),
                Early::Unsaid => self.hireling_ahead_cut("the human went on"),
            }
        }
        let longest = Duration::from_millis(rules::LONGEST_MS);
        if with(|s| {
            s.ahead
                .as_ref()
                .is_some_and(|a| a.since.elapsed() >= longest)
        }) {
            self.hireling_ahead_cut("no pause came");
        }
    }

    /// Sends `text` to the talker ahead of its pause, traced in `turn`,
    /// when the talker has nothing else to do.
    fn hireling_ahead_begin(&mut self, text: String, turn: String) {
        // The ear wrote the same phrase again: the same words keep their
        // turn, other words replace it.
        if let Some(same) = with(|s| s.ahead.as_ref().map(|a| rules::same(&a.words, &text))) {
            if same {
                return;
            }
            self.hireling_ahead_cut("written anew");
        }
        let Some(id) = with(|s| s.talker.clone()) else {
            return;
        };
        let ready = crate::folio::ready(&id);
        let acting = self.hireling_doer_acting().is_some() || reflex::busy();
        // Stopped, the app refuses the talker's every call, a look too,
        // until the human's next sentence: a turn before that would only
        // hear that it is stopped.
        let refused = super::paused();
        let standing = with(|s| {
            let quiet = s.last_turn.map_or(0, |t| t.elapsed().as_secs());
            rules::Standing {
                // The hold is in `App::browser_call` for good.
                wired: true,
                ready,
                // A cut turn still ending is no one's: the next waits for
                // its end as a second half does.
                turn_out: s.turn_out && !s.cut_out,
                waiting: !s.waiting.is_empty() || s.held.is_some(),
                acting,
                refused,
                rotates: talk::rotate(s.reply.context_percent(), quiet),
            }
        });
        if let Some(why) = rules::why_not(&standing) {
            trace::mark(&turn, "ahead.not", None, why);
            return;
        }
        // The talker's own marks go to the turn its file names.
        if let Some(file) = super::talker::turn_file() {
            let _ = trace::roll(&file, &turn);
        }
        trace::set_current(Some(turn.clone()));
        trace::mark(&turn, trace::AHEAD_SENT, Some(text.len() as u64), "");
        SENT.fetch_add(1, Ordering::Relaxed);
        with(|s| {
            s.ahead = Some(Ahead {
                words: text.clone(),
                since: Instant::now(),
                sent: None,
                kept: Vec::new(),
                ended: false,
            });
            s.waiting.push(text);
            s.waiting_since = Some(Instant::now());
            s.turn = Some(turn);
        });
        self.hireling_send();
    }

    /// The pause ended on `text`. True when that is the sentence that
    /// went ahead: it is the human's command from here, what the talker
    /// said meanwhile is shown and said, and what it would do is judged.
    /// False leaves the sentence to [`super::say`], which cuts the turn.
    /// `from` is where the words came from.
    pub(super) fn hireling_ahead_confirm(
        &mut self,
        text: &str,
        from: horadric_core::hireling_said::Said,
    ) -> bool {
        let fits = with(|s| {
            s.ahead
                .as_ref()
                .is_some_and(|a| rules::same(&a.words, text))
        });
        if !fits {
            return false;
        }
        let Some(a) = with(|s| s.ahead.take()) else {
            return false;
        };
        super::doer::human_spoke();
        let turn = with(|s| {
            // What `say` sets for a sentence of the human's.
            s.sentence = text.to_string();
            s.said = Some(from);
            super::resume(s);
            s.handed = false;
            s.asked = false;
            s.held = None;
            s.chord_turn = None;
            s.turn.clone()
        });
        if let Some(t) = &turn {
            let note = format!("hireling, {}", horadric_core::hireling_said::word(from));
            trace::mark(t, "text.final", Some(text.len() as u64), &note);
            let ran = a.sent.map(|at| at.elapsed().as_millis() as u64);
            let note = match (a.sent.is_some(), a.kept.is_empty(), a.ended) {
                (false, ..) => "not gone yet",
                (true, true, _) => "still thinking",
                (true, false, false) => "answering",
                (true, false, true) => "answered",
            };
            trace::mark(t, trace::AHEAD_CONFIRMED, ran, note);
            orb::trace_shown(t);
        }
        orb::set_heard(text);
        if a.kept.is_empty() {
            orb::set_state(OrbState::Thinking);
            orb::set_line(&on_it());
        }
        self.hireling_mark_limits();
        for (h, failed) in a.kept {
            super::show(h, failed, false);
        }
        // Judged now, with the sentence that is the human's command.
        for call in parked() {
            if call.reply.wanted() {
                self.browser_call(call);
            }
        }
        true
    }

    /// Cuts the sentence that went ahead, if one did: its turn is stopped
    /// and never shown, what it would do is refused, and the talker's
    /// next prompt says the words were cut short. `why` for the trace.
    pub(super) fn hireling_ahead_cut(&mut self, why: &str) {
        let Some(a) = with(|s| s.ahead.take()) else {
            return;
        };
        for call in parked() {
            call.reply.send(json!({ "error": rules::CUT_CALL }));
        }
        let turn = with(|s| s.turn.clone());
        let Some(sent) = a.sent else {
            // Never gone: taken back out of what waits, and no turn lost.
            with(|s| {
                s.waiting.retain(|w| *w != a.words);
                if s.waiting.is_empty() {
                    s.waiting_since = None;
                }
            });
            if let Some(t) = &turn {
                trace::mark(t, "ahead.not", None, why);
                trace::end_current(t);
            }
            return;
        };
        let id = with(|s| s.talker.clone());
        // A turn that will not stop still ends unseen, as a stopped one.
        let out = !a.ended
            && id
                .as_deref()
                .is_some_and(|id| crate::folio::stop(id) || crate::folio::busy(id));
        with(|s| {
            // Not the human's command: no memory of it, and its words do
            // not go again.
            s.current = None;
            s.cut_short.push(a.words.clone());
            s.cut_calls = true;
            if let Some(t) = &turn {
                if s.cut_turns.len() >= super::CUT_TURNS_MOST {
                    s.cut_turns.remove(0);
                }
                s.cut_turns.push(t.clone());
            }
            if out {
                s.superseded = true;
                s.cut_out = true;
            } else {
                s.turn_out = false;
                s.last_turn = Some(Instant::now());
            }
        });
        let wasted = WASTED.fetch_add(1, Ordering::Relaxed) + 1;
        if let Some(t) = &turn {
            let note = format!(
                "{why}, {wasted} of {} this run",
                SENT.load(Ordering::Relaxed)
            );
            let ran = sent.elapsed().as_millis() as u64;
            trace::mark(t, trace::AHEAD_WASTED, Some(ran), &note);
            trace::end_current(t);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_call_is_a_cut_turn_s_only_by_a_mark_of_its_own() {
        let cut = vec!["app-1".to_string(), "app-2".to_string()];
        assert!(of_cut_turn(&cut, Some("app-3"), "app-1"));
        assert!(of_cut_turn(&cut, None, "app-2"));
        // The same phrase written anew keeps its turn: not told apart.
        assert!(!of_cut_turn(&cut, Some("app-2"), "app-2"));
        assert!(!of_cut_turn(&cut, Some("app-3"), "app-3"));
        assert!(!of_cut_turn(&cut, Some("app-3"), ""));
    }
}
