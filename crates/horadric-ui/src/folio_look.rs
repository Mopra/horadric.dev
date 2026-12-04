//! What the Folio's view says and where things go, without a window: the
//! column the conversation is read in, how far it scrolls, and the runes
//! drifting up behind it. The lines it says of a block (a run of steps, a
//! footer, an ask's title) are `horadric_core::folio::look`'s, shared with
//! the Town Portal. The view itself is `folio`, Windows only.

use std::f32::consts::{PI, TAU};
use std::time::Duration;

use horadric_core::folio::{AskState, Lane};

pub use horadric_core::folio::look::{
    ask_title, domain, duration, footer_line, grep_count, mcp_parts, run_state, run_summary,
    step_line, thinking_line, RunState, StepLine, Tone,
};

use crate::layout::Rect;

/// The widest the conversation reads: about 80 characters at the reading
/// size. 600 (about 70) followed the reading research to the letter and
/// felt cramped; much past 80 the eye loses its place on the way back to
/// the next line's start.
pub const COLUMN_MAX: f32 = 680.0;
/// The least room either side of the column.
pub const COLUMN_MARGIN: f32 = 22.0;
/// How much of its strength a rune keeps behind the words. Moving shapes
/// under text slow reading, so the runes stay lively in the margins and
/// quiet where the eye reads.
pub const CALM: f32 = 0.3;
/// How far either side of the column the runes take to calm, so no edge
/// shows where the column is.
const CALM_EDGE: f32 = 60.0;
/// How long the background takes to warm when a turn starts.
pub const WARM: Duration = Duration::from_millis(1200);
/// And to cool after it ends, after which nothing moves and nothing draws.
pub const COOL: Duration = Duration::from_millis(2400);
/// The heat while only background agents work and Claude itself waits for
/// them: the runes keep moving, but calmer than a turn's full burn, so
/// work is seen to go on without reading as Claude at it.
pub const AGENTS_HEAT: f32 = 0.35;
/// One depth of runes behind the conversation. Nearer is bigger, faster,
/// and less sunk into the background, which is what makes the eye read
/// the three as depth and not as runes of three sizes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Layer {
    /// How many drift at rest.
    pub count: usize,
    /// How many more join them while Claude works, so a turn running
    /// reads from across the room.
    pub busy: usize,
    /// Smallest and largest height, in DIPs.
    pub size: (f32, f32),
    /// Slowest and fastest rise, in DIPs a second.
    pub speed: (f32, f32),
    /// Faintest and strongest at rest.
    pub alpha: (f32, f32),
    /// How much stronger at full heat.
    pub burn: f32,
    /// How many times its rest speed it gains at full heat. Near layers
    /// gain far more than far ones, so a turn feels like moving forward.
    pub warp: f32,
    /// How far it swings side to side.
    pub sway: f32,
    /// How far its colour is sunk toward the background, 0 to 1.
    pub sunk: f32,
    /// Its stroke as a share of its height.
    pub stroke: f32,
}

/// The depths, farthest first, the order they are drawn in.
pub const LAYERS: [Layer; 3] = [
    // A field of specks sunk into the background. At rest they still
    // have to read on a bright screen in daylight, so heat adds less on
    // top: more of them and a faster drift tell a turn apart.
    Layer {
        count: 70,
        busy: 26,
        size: (4.0, 7.0),
        speed: (2.0, 4.5),
        alpha: (0.16, 0.26),
        burn: 0.7,
        warp: 0.6,
        sway: 4.0,
        sunk: 0.3,
        stroke: 0.18,
    },
    Layer {
        count: 26,
        busy: 19,
        size: (9.0, 18.0),
        speed: (7.0, 16.0),
        alpha: (0.18, 0.3),
        burn: 0.9,
        warp: 1.5,
        sway: 14.0,
        sunk: 0.1,
        stroke: 0.12,
    },
    // A few drifting past close by, big and faint so they never fight
    // the words.
    Layer {
        count: 6,
        busy: 5,
        size: (30.0, 44.0),
        speed: (24.0, 36.0),
        alpha: (0.08, 0.13),
        burn: 0.8,
        warp: 3.5,
        sway: 26.0,
        sunk: 0.0,
        stroke: 0.07,
    },
];

/// The share of the screen a pane takes that still shows every rune: one
/// of two side by side. Smaller panes show fewer, so a grid of four or six
/// fields of runes reads as calm as one or two do, not as a swarm.
const ROOMY: f32 = 0.4;

/// Which embers of `l` a pane taking `share` of its screen shows, the
/// first ones of the rest and the busy alike so a pane growing or
/// shrinking only adds or drops a few.
pub fn shown(l: &Layer, share: f32) -> impl Iterator<Item = usize> {
    let k = (share / ROOMY).clamp(0.0, 1.0);
    let n = |c: usize| (c as f32 * k).ceil() as usize;
    (0..n(l.count)).chain(l.count..l.count + n(l.busy))
}

/// Where the column starts and how wide it is, in a view `width` wide.
pub fn column(width: f32) -> (f32, f32) {
    let w = (width - 2.0 * COLUMN_MARGIN).clamp(0.0, COLUMN_MAX);
    ((width - w) / 2.0, w)
}

/// How much of its strength a rune centred at `x` keeps, with the column
/// at `cx` and `cw` wide: [`CALM`] over it, all of it well clear of it.
pub fn calm(x: f32, (cx, cw): (f32, f32)) -> f32 {
    let out = (cx - x).max(x - (cx + cw)).max(0.0);
    let k = (out / CALM_EDGE).min(1.0);
    let smooth = k * k * (3.0 - 2.0 * k);
    CALM + (1.0 - CALM) * smooth
}

/// A subagent's folded line with its model after its type, as the open
/// lane's header names it: "Explore · haiku · 4 tool uses".
pub fn with_model(line: String, lane: &Lane, model: &str) -> String {
    let model = model.trim();
    if model.is_empty() {
        return line;
    }
    let who = if lane.agent_type.is_empty() {
        "Agent"
    } else {
        &lane.agent_type
    };
    match line.strip_prefix(who) {
        Some(rest) => format!("{who} \u{b7} {model}{rest}"),
        None => format!("{line} \u{b7} {model}"),
    }
}

/// Whether fetched text reads as markdown rather than plain words: a
/// heading, a list, a fence, a quote or a link among its first lines.
pub fn looks_like_markdown(text: &str) -> bool {
    let mut marks = 0;
    for l in text.lines().take(60) {
        let t = l.trim_start();
        let digits = t.bytes().take_while(u8::is_ascii_digit).count();
        let listed = t.starts_with("- ")
            || t.starts_with("* ")
            || digits > 0 && digits < 4 && t[digits..].starts_with(". ");
        let heading = t.starts_with('#') && t.trim_start_matches('#').starts_with(' ');
        let fenced = t.starts_with("```") || t.starts_with("> ");
        if heading || fenced || listed || t.contains("](") || t.contains("**") {
            marks += 1;
        }
    }
    marks >= 2
}

/// What an answered or lapsed ask's card says where its buttons were.
pub fn ask_said(state: AskState) -> &'static str {
    match state {
        AskState::Waiting => "",
        AskState::Allowed => "Allowed",
        AskState::Denied => "Denied",
        AskState::NotNeeded => "Not needed",
    }
}

/// An option's label without the "(Recommended)" Claude marks its pick
/// with, and whether it had it: the card shows a badge in its place, and
/// the answer sent back keeps the label whole.
pub fn recommended(label: &str) -> (&str, bool) {
    const MARK: &str = "(recommended)";
    let t = label.trim_end();
    let cut = t
        .len()
        .checked_sub(MARK.len())
        .filter(|&at| t.is_char_boundary(at) && t[at..].eq_ignore_ascii_case(MARK));
    match cut {
        Some(at) if !t[..at].trim().is_empty() => (t[..at].trim_end(), true),
        _ => (label, false),
    }
}

/// An answer as the card shows it once given: each pick without its
/// "(Recommended)", since the badge is gone by then.
pub fn answer_shown(said: &str) -> String {
    said.split(", ")
        .map(|p| recommended(p).0)
        .collect::<Vec<_>>()
        .join(", ")
}

/// What a question card says beside Submit while it waits: how to answer
/// one question, or how far along several are.
pub fn question_progress(answered: usize, total: usize, multi: bool) -> String {
    match total {
        0 | 1 if multi => "Pick any that apply".to_string(),
        0 | 1 => "Pick one, or type your own".to_string(),
        _ => format!("{answered} of {total} answered"),
    }
}

/// The part of `r` inside `to`, or None when none of it is.
pub fn clip(r: &Rect, to: &Rect) -> Option<Rect> {
    let (x, y) = (r.x.max(to.x), r.y.max(to.y));
    let (right, bottom) = (r.right().min(to.right()), r.bottom().min(to.bottom()));
    (right > x && bottom > y).then(|| Rect::new(x, y, right - x, bottom - y))
}

/// What the composer holds, as a prompt to send, or None when it says
/// nothing.
pub fn prompt_of(text: &str) -> Option<String> {
    let t = text.trim();
    (!t.is_empty()).then(|| t.to_string())
}

/// The scroll kept inside what there is: from the top to where the last
/// of the content meets the bottom of the view.
pub fn clamp_scroll(scroll: f32, content: f32, view: f32) -> f32 {
    scroll.clamp(0.0, (content - view).max(0.0))
}

/// Whether the view shows the end, so it keeps following what streams in.
pub fn at_bottom(scroll: f32, content: f32, view: f32) -> bool {
    scroll >= (content - view).max(0.0) - 2.0
}

/// The shortest the scroll bar's thumb gets, so a long session's is still
/// there to grab.
const THUMB_MIN: f32 = 28.0;

fn thumb_len(content: f32, view: f32, track: f32) -> f32 {
    (track * view / content).clamp(THUMB_MIN.min(track), track)
}

/// The scroll bar's thumb along a track `track` long: where it starts and
/// how long it is. None when everything fits and there is no bar.
pub fn thumb(scroll: f32, content: f32, view: f32, track: f32) -> Option<(f32, f32)> {
    let most = content - view;
    if most <= 1.0 || track <= 0.0 {
        return None;
    }
    let len = thumb_len(content, view, track);
    Some(((track - len) * scroll.clamp(0.0, most) / most, len))
}

/// The scroll that puts the thumb's start `at` along the track.
pub fn scroll_at(at: f32, content: f32, view: f32, track: f32) -> f32 {
    let room = track - thumb_len(content, view, track);
    if room <= 0.0 {
        return 0.0;
    }
    clamp_scroll(at / room * (content - view), content, view)
}

/// How warm the background is, from 0 at rest to 1 while a turn runs,
/// on its way from `from` to `to` for `since`: warming takes [`WARM`],
/// cooling [`COOL`].
pub fn heat(from: f32, to: f32, since: Duration) -> f32 {
    let span = if to > from { WARM } else { COOL };
    let k = (since.as_secs_f32() / span.as_secs_f32()).min(1.0);
    from + (to - from) * k
}

/// One rune drifting up behind the conversation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ember {
    pub x: f32,
    pub y: f32,
    /// Its height, in DIPs.
    pub size: f32,
    pub alpha: f32,
    /// Which of the `runes` it is.
    pub rune: usize,
    /// How far its colour is sunk toward the background.
    pub sunk: f32,
    /// Its stroke width, in DIPs.
    pub stroke: f32,
}

/// FNV-1a over the words, stable across runs and builds.
fn hash(words: &[u64]) -> u64 {
    words.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &w| {
        w.to_le_bytes()
            .iter()
            .fold(h, |h, &b| (h ^ b as u64).wrapping_mul(0x0100_0000_01b3))
    })
}

/// Ember `i` of `layer` at `t` seconds of the background's own clock,
/// with `warp` the seconds of it spent warm (each weighed by the heat), in
/// a view `w` by `h`, with `runes` to pick from. A function of the time
/// alone, so the view keeps no particles. Its speed never changes: the
/// heat moves it along through `warp`, which only ever grows smoothly, so
/// no rune jumps when a turn starts or ends. Those past the layer's count
/// show only while warm.
pub fn ember(
    layer: usize,
    i: usize,
    (t, warp): (f32, f32),
    (w, h): (f32, f32),
    heat: f32,
    runes: usize,
) -> Ember {
    let l = &LAYERS[layer];
    let unit = |words: &[u64]| (hash(words) % 10_000) as f32 / 10_000.0;
    let u = |salt: u64| unit(&[i as u64, salt, layer as u64]);
    let share = if i < l.count { 1.0 } else { heat };
    let span = |(lo, hi): (f32, f32), k: f32| lo + (hi - lo) * k;
    // The speed is the ember's for good: changing it between passes
    // would make the position jump when the heat has moved it along.
    let speed = span(l.speed, u(1));
    let margin = margin(l);
    let travel = h + 2.0 * margin;
    // Each pass is a life of its own, a new rune somewhere else after a
    // rest of its own length, so no column repeats a rune on a beat.
    let lap = travel * (1.0 + REST);
    let run = u(2) * lap + (t + l.warp * warp) * speed;
    let n = (run / lap).floor().max(0.0) as u64;
    let v = |salt: u64| unit(&[i as u64, salt, layer as u64, n]);
    let p = run - n as f32 * lap - v(9) * REST * travel;
    let born = (0.0..travel).contains(&p);
    let p = if born { p } else { 0.0 };
    let size = span(l.size, v(6));
    let rate = 0.12 + 0.3 * v(3);
    let sway = (t * rate + v(4) * TAU).sin() * l.sway * (0.4 + 0.6 * v(10));
    let lean = (v(11) - 0.5) * l.sway * (p / travel - 0.5);
    let life = if born { (PI * p / travel).sin() } else { 0.0 };
    Ember {
        x: v(5) * w + sway + lean - size / 2.0,
        y: h + margin - p,
        size,
        alpha: life * span(l.alpha, v(7)) * (1.0 + l.burn * heat) * share,
        rune: (hash(&[i as u64, 8, layer as u64, n]) % runes.max(1) as u64) as usize,
        sunk: l.sunk,
        stroke: (size * l.stroke).max(0.8),
    }
}

/// The longest rest an ember takes between passes, as a share of a pass.
/// The counts are raised to match, so as many show at once as before.
const REST: f32 = 0.6;

/// Room above and below the glass an ember of `l` is born and dies in, so
/// it never pops in or out where it can be seen.
fn margin(l: &Layer) -> f32 {
    l.size.1 + 12.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hit_is_cut_to_what_shows_and_gone_when_hidden() {
        let area = Rect::new(0.0, 0.0, 400.0, 300.0);
        let half = clip(&Rect::new(10.0, 280.0, 80.0, 30.0), &area).unwrap();
        assert_eq!((half.y, half.h), (280.0, 20.0));
        assert!(clip(&Rect::new(10.0, 300.0, 80.0, 30.0), &area).is_none());
        assert!(clip(&Rect::new(10.0, -40.0, 80.0, 30.0), &area).is_none());
        let inside = Rect::new(10.0, 10.0, 80.0, 30.0);
        assert_eq!(clip(&inside, &area), Some(inside));
    }

    #[test]
    fn a_lapsed_ask_says_it_is_not_needed() {
        assert_eq!(ask_said(AskState::NotNeeded), "Not needed");
        assert_eq!(ask_said(AskState::Allowed), "Allowed");
    }

    #[test]
    fn only_a_prompt_with_words_is_sent() {
        assert_eq!(prompt_of("  hi there\n"), Some("hi there".to_string()));
        assert_eq!(prompt_of(" \n\t"), None);
    }

    #[test]
    fn the_column_is_centred_and_never_wider_than_reads_well() {
        assert_eq!(column(400.0), (22.0, 356.0));
        let (x, w) = column(2000.0);
        assert_eq!(w, COLUMN_MAX);
        assert_eq!(x * 2.0 + w, 2000.0);
        assert_eq!(column(10.0).1, 0.0);
    }

    #[test]
    fn runes_are_quiet_behind_the_words_and_whole_in_the_margins() {
        let col = (200.0, 600.0);
        assert_eq!(calm(500.0, col), CALM);
        assert_eq!(calm(200.0, col), CALM);
        assert_eq!(calm(800.0, col), CALM);
        assert_eq!(calm(100.0, col), 1.0);
        assert_eq!(calm(900.0, col), 1.0);
        let near = calm(170.0, col);
        assert!(near > CALM && near < 1.0);
    }

    #[test]
    fn the_scroll_stays_inside_the_content_and_knows_the_bottom() {
        assert_eq!(clamp_scroll(-5.0, 1000.0, 400.0), 0.0);
        assert_eq!(clamp_scroll(900.0, 1000.0, 400.0), 600.0);
        assert_eq!(clamp_scroll(50.0, 300.0, 400.0), 0.0);
        assert!(at_bottom(600.0, 1000.0, 400.0));
        assert!(!at_bottom(500.0, 1000.0, 400.0));
        assert!(at_bottom(0.0, 300.0, 400.0));
    }

    #[test]
    fn the_thumb_shows_the_view_and_dragging_it_scrolls_back() {
        assert_eq!(thumb(0.0, 300.0, 400.0, 400.0), None);
        assert_eq!(thumb(0.0, 1000.0, 400.0, 400.0), Some((0.0, 160.0)));
        assert_eq!(thumb(600.0, 1000.0, 400.0, 400.0), Some((240.0, 160.0)));
        // A long session's thumb stays big enough to grab.
        assert_eq!(thumb(0.0, 100_000.0, 400.0, 400.0).unwrap().1, THUMB_MIN);
        assert_eq!(scroll_at(240.0, 1000.0, 400.0, 400.0), 600.0);
        assert_eq!(scroll_at(120.0, 1000.0, 400.0, 400.0), 300.0);
        assert_eq!(scroll_at(-50.0, 1000.0, 400.0, 400.0), 0.0);
        assert_eq!(scroll_at(999.0, 1000.0, 400.0, 400.0), 600.0);
    }

    #[test]
    fn the_background_warms_with_a_turn_and_cools_to_rest() {
        assert_eq!(heat(0.0, 1.0, Duration::ZERO), 0.0);
        assert_eq!(heat(0.0, 1.0, WARM * 2), 1.0);
        assert_eq!(heat(1.0, 0.0, Duration::ZERO), 1.0);
        assert_eq!(heat(1.0, 0.0, COOL), 0.0);
        assert!(heat(1.0, 0.0, COOL / 2) > 0.0);
        // A turn's end with agents still at work settles calmer, not cold.
        assert!((heat(1.0, AGENTS_HEAT, COOL * 2) - AGENTS_HEAT).abs() < 1e-6);
    }

    #[test]
    fn embers_rise_within_the_glass_and_burn_brighter_while_warm() {
        let view = (600.0, 400.0);
        for (k, l) in LAYERS.iter().enumerate() {
            let m = margin(l);
            for i in 0..l.count {
                for t in [0.0, 3.3, 47.0, 1234.5] {
                    let e = ember(k, i, (t, 0.0), view, 0.0, 12);
                    assert!(e.y >= -m && e.y <= view.1 + m);
                    assert!(e.x >= -m && e.x <= view.0 + m);
                    assert!(e.alpha >= 0.0 && e.alpha <= l.alpha.1);
                    assert!(e.rune < 12);
                    let warm = ember(k, i, (t, 0.0), view, 1.0, 12);
                    assert!(warm.alpha >= e.alpha);
                    assert_eq!((warm.x, warm.y), (e.x, e.y));
                }
                // Later, it is higher up, unless it went round.
                let a = ember(k, i, (10.0, 0.0), view, 0.0, 12);
                let b = ember(k, i, (10.5, 0.0), view, 0.0, 12);
                assert!(b.y < a.y || b.y > view.1);
            }
        }
    }

    #[test]
    fn small_panes_show_fewer_runes() {
        let l = &LAYERS[0];
        assert_eq!(shown(l, 0.9).count(), l.count + l.busy);
        assert_eq!(shown(l, ROOMY).count(), l.count + l.busy);
        let quarter: Vec<_> = shown(l, 0.2).collect();
        assert_eq!(quarter.len(), l.count / 2 + l.busy / 2);
        assert!(quarter.contains(&l.count), "the busy ones still join");
    }

    #[test]
    fn more_runes_join_only_while_warm() {
        let view = (600.0, 400.0);
        for (k, l) in LAYERS.iter().enumerate() {
            for i in l.count..l.count + l.busy {
                for t in [0.0, 3.3, 47.0, 1234.5] {
                    assert_eq!(ember(k, i, (t, 0.0), view, 0.0, 12).alpha, 0.0);
                }
                let lit = (0..400).any(|t| ember(k, i, (t as f32, 0.0), view, 1.0, 12).alpha > 0.0);
                assert!(lit);
            }
        }
    }

    #[test]
    fn each_pass_is_a_new_rune_somewhere_else() {
        let view = (600.0, 400.0);
        let lit: Vec<_> = (0..4000)
            .map(|t| ember(1, 0, (t as f32, 0.0), view, 0.0, 12))
            .filter(|e| e.alpha > 0.0)
            .collect();
        let differs = |f: fn(&Ember) -> f32| lit.iter().any(|e| (f(e) - f(&lit[0])).abs() > 20.0);
        assert!(differs(|e| e.x));
        assert!(lit.iter().any(|e| e.rune != lit[0].rune));
    }

    #[test]
    fn nearer_is_bigger_faster_and_less_sunk() {
        for pair in LAYERS.windows(2) {
            let (far, near) = (pair[0], pair[1]);
            assert!(near.size.0 > far.size.1);
            assert!(near.speed.0 > far.speed.1);
            assert!(near.warp > far.warp);
            assert!(near.sunk < far.sunk);
        }
    }

    #[test]
    fn warmth_carries_near_runes_further_than_far_ones() {
        let view = (600.0, 400.0);
        let moved = |k: usize| {
            let a = ember(k, 0, (10.0, 0.0), view, 1.0, 12).y;
            let b = ember(k, 0, (10.0, 0.1), view, 1.0, 12).y;
            (a - b).rem_euclid(view.1 + 2.0 * margin(&LAYERS[k]))
        };
        assert!(moved(2) > moved(1) && moved(1) > moved(0));
    }

    #[test]
    fn the_recommended_mark_becomes_a_badge() {
        assert_eq!(recommended("Grid (Recommended)"), ("Grid", true));
        assert_eq!(recommended("Grid (recommended) "), ("Grid", true));
        assert_eq!(recommended("Grid"), ("Grid", false));
        assert_eq!(recommended("(Recommended)"), ("(Recommended)", false));
        assert_eq!(recommended("Ægir"), ("Ægir", false));
        assert_eq!(answer_shown("Grid (Recommended), List"), "Grid, List");
    }

    #[test]
    fn question_progress_counts_only_when_there_are_several() {
        assert_eq!(question_progress(0, 1, true), "Pick any that apply");
        assert_eq!(question_progress(1, 3, false), "1 of 3 answered");
    }

    #[test]
    fn a_folded_lane_names_its_model_after_its_type() {
        let lane = Lane {
            agent_type: "Explore".into(),
            ..Lane::default()
        };
        let line = "Explore \u{b7} 4 tool uses".to_string();
        let said = with_model(line.clone(), &lane, "haiku");
        assert_eq!(said, "Explore \u{b7} haiku \u{b7} 4 tool uses");
        assert_eq!(with_model(line.clone(), &lane, ""), line);
        assert_eq!(
            with_model("Agent".into(), &Lane::default(), "opus"),
            "Agent \u{b7} opus"
        );
    }

    #[test]
    fn markdown_is_told_from_plain_words() {
        assert!(looks_like_markdown("# Title\n\nSome text.\n\n- one\n- two"));
        assert!(looks_like_markdown(
            "See [docs](https://x.y).\n\nAnd **this**."
        ));
        assert!(!looks_like_markdown("Just a plain answer.\nOn two lines."));
        assert!(!looks_like_markdown("#hashtag\n2024. A year."));
    }
}
