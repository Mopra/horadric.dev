//! The Hireling at the screen's rim: its second face beside the cube.
//!
//! A hard black band along the middle of the screen's top edge, a few
//! pixels tall at rest so it reads as the monitor's bezel, whose lower
//! outline moves
//! with whoever speaks, as if something lives just outside the screen and
//! looks in. It spans only part of the edge, and its ends run smoothly
//! back up into the edge, so it reads as the edge pushed down and not as
//! a box hung from it. No fog and no wide gradient: only the outline moves, and a
//! thin lit rim traces it, since black alone is lost on a dark program.
//!
//! This is the shape alone: given what the Hireling does, the level heard
//! or spoken and the time, how far down the black reaches at each point
//! along the edge, and how bright its rim is. The window that draws it is
//! `orb/edge.rs` in the UI.

use serde::{Deserialize, Serialize};

use crate::cube::{Mood, Rgb};

/// Which face the Hireling shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Face {
    /// The rune cube floating over the work.
    #[default]
    Cube,
    /// The band at the screen's top edge.
    Edge,
}

impl Face {
    /// For serde, so the default is not written to the state file.
    pub fn is_cube(&self) -> bool {
        *self == Face::Cube
    }
}

/// The share of the monitor's width the band spans, centred.
pub const SHARE: f32 = 0.4;
/// The narrowest the band is, in DIPs, so a small screen still shows
/// the waves; never wider than the monitor.
pub const NARROWEST: f32 = 480.0;
/// The share of the band's width, at each end, over which its depth and
/// its rim taper to nothing. Long, so the ends sink into the edge rather
/// than stop.
pub const TAPER: f32 = 0.38;

/// How wide the band is on a monitor `monitor` DIPs wide.
pub fn span(monitor: f32) -> f32 {
    (monitor * SHARE).max(NARROWEST).min(monitor.max(0.0))
}

/// How much of the depth and the rim's light is kept at `x` along a band
/// `width` wide: none at the ends, all of it past the taper.
/// Smootherstep, so at the tip the value, slope and bend are all nothing
/// and the outline slides out of the edge with no visible start.
pub fn taper(x: f32, width: f32) -> f32 {
    if width <= 0.0 {
        return 1.0;
    }
    let u = (x / width).clamp(0.0, 1.0);
    let s = |v: f32| {
        let v = (v / TAPER).clamp(0.0, 1.0);
        v * v * v * (v * (6.0 * v - 15.0) + 10.0)
    };
    s(u) * s(1.0 - u)
}

/// The band at rest, in DIPs: thin enough to pass for the bezel.
pub const REST: f32 = 5.0;
/// Muted, thinner still and never moving: the one sign it does not hear.
pub const MUTED: f32 = 2.0;
/// How much further the black comes down while the Hireling speaks,
/// before its waves.
pub const SWELL: f32 = 16.0;
/// The Hireling's own waves at a full voice, on top of the swell.
pub const OWN: f32 = 34.0;
/// The human's ripples at a full voice.
pub const HUMAN: f32 = 16.0;
/// The humps that drift along while a task is being worked on.
pub const BUSY: f32 = 9.0;
/// The slow breath while it waits on a yes or no.
pub const ASK: f32 = 9.0;
/// The deepest the black ever reaches, which is the Hireling speaking
/// with a task out. The human's ripples are left out: the two voices
/// only overlap for the moment one fades into the other, and the depth
/// is held to this.
pub const TALLEST: f32 = REST + SWELL + OWN + BUSY;

/// The rim: a thin line of the runes' colour along the outline, so the
/// band is found on a black screen. Its alpha is 0 to 1; these are the
/// parts it is summed from.
/// At rest, barely there.
pub const RIM_REST: f32 = 0.2;
/// Added at a full voice, the human's or the Hireling's own.
pub const RIM_VOICE: f32 = 0.5;
/// Added while it is the Hireling's turn, between its words too.
pub const RIM_TURN: f32 = 0.08;
/// Added at the top of the slow pulse while a task is worked on.
pub const RIM_BUSY: f32 = 0.25;
/// Added at the top of a question's breath.
pub const RIM_ASK: f32 = 0.3;
/// The brightest the rim ever is.
pub const RIM_MOST: f32 = 0.8;
/// One pulse of the rim while working, in seconds.
pub const RIM_PULSE_S: f32 = 2.6;
/// The line's width, in DIPs.
pub const RIM_LINE: f32 = 1.0;
/// How far under the line its light falls off to nothing, in DIPs. Kept
/// to a few: it is the edge of the dark faintly lit, not a glow over the
/// screen.
pub const RIM_FALL: f32 = 4.0;
/// The falloff's alpha right under the line, as a share of the line's.
pub const RIM_GLOW: f32 = 0.45;
/// The window's height: the deepest black and the falloff under it.
pub const WINDOW: f32 = TALLEST + RIM_FALL + RIM_LINE;

/// How far the rim's hue turns, in degrees, at a full crest: the human's
/// ripples toward cyan, the Hireling's waves toward a pinker violet, so
/// the colour rides each voice and the two still read apart. Near shades
/// of the mood's ink, never another colour.
pub const HUMAN_TURN: f32 = 20.0;
pub const OWN_TURN: f32 = -40.0;

/// The Hireling's waves: long and slow, so they roll.
const OWN_WAVES: [(f32, f32); 2] = [(430.0, 0.42), (270.0, -0.27)];
/// The human's ripples: short and quick, so they tremble. Nine or more of
/// them fit in one of the Hireling's waves, which is what tells the two
/// apart at a glance.
const HUMAN_WAVES: [(f32, f32); 2] = [(46.0, 2.3), (29.0, -3.1)];
/// The drifting humps: how far apart, and how fast they travel, in DIPs
/// and DIPs a second.
const BUSY_APART: f32 = 520.0;
const BUSY_SPEED: f32 = 70.0;
/// One breath of a question, in seconds.
const ASK_S: f32 = 1.8;

/// How quickly each part comes and goes, in seconds to most of the way.
/// The human's ripples follow the voice closely; the Hireling's waves
/// lag, which rounds them further.
const HUMAN_S: f32 = 0.07;
const OWN_S: f32 = 0.16;
const PART_S: f32 = 0.3;
/// Nearer its goal than this, a part is there.
const NEAR: f32 = 0.002;
/// The same for the band's height in DIPs and the rim's colour in parts
/// of 255, which are far coarser than the eye: without these the band
/// would keep drawing for seconds after it looks still.
const NEAR_DIP: f32 = 0.01;
const NEAR_INK: f32 = 0.5;

/// The Hireling leans in at the middle of the band and thins out toward
/// its ends.
fn lean(x: f32, width: f32) -> f32 {
    if width > 0.0 {
        0.35 + 0.65 * (std::f32::consts::PI * (x / width).clamp(0.0, 1.0)).sin()
    } else {
        1.0
    }
}

/// `ink` with its hue turned by `degrees`, its lightness about kept: the
/// usual rotation about the grey axis, as CSS's hue-rotate.
fn hue_turn(ink: Rgb, degrees: f32) -> Rgb {
    let (s, c) = degrees.to_radians().sin_cos();
    let m = [
        [
            0.299 + 0.701 * c + 0.168 * s,
            0.587 - 0.587 * c + 0.330 * s,
            0.114 - 0.114 * c - 0.497 * s,
        ],
        [
            0.299 - 0.299 * c - 0.328 * s,
            0.587 + 0.413 * c + 0.035 * s,
            0.114 - 0.114 * c + 0.292 * s,
        ],
        [
            0.299 - 0.300 * c + 1.250 * s,
            0.587 - 0.588 * c - 1.050 * s,
            0.114 + 0.886 * c - 0.203 * s,
        ],
    ];
    let mut out = [0.0; 3];
    for (o, row) in out.iter_mut().zip(m) {
        *o = (row[0] * ink[0] + row[1] * ink[1] + row[2] * ink[2]).clamp(0.0, 255.0);
    }
    out
}

/// What moves the band now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Drive {
    /// The microphone is closed.
    pub muted: bool,
    /// The human's voice, 0 to 1, while it is heard.
    pub human: f32,
    /// The Hireling's own voice, 0 to 1, and whether it speaks at all:
    /// between words the level is nothing and the swell still holds.
    pub own: f32,
    pub speaking: bool,
    /// It thinks, acts, or a task is with the doer.
    pub busy: bool,
    /// It waits on a yes or no.
    pub asking: bool,
    /// The rim's colour: the runes' for the mood.
    pub ink: Rgb,
}

impl Default for Drive {
    /// Nothing moves, and the rim keeps the colour it has at rest.
    fn default() -> Drive {
        Drive {
            muted: false,
            human: 0.0,
            own: 0.0,
            speaking: false,
            busy: false,
            asking: false,
            ink: Mood::Listening.ink(),
        }
    }
}

impl Drive {
    /// The drive for what the cube would show: `mood` as the orb has it,
    /// `level` the microphone's while hearing and the voice's while
    /// speaking, `handed` whether a task is with the doer.
    pub fn of(mood: Mood, level: f32, handed: bool) -> Drive {
        let level = level.clamp(0.0, 1.0);
        Drive {
            muted: mood == Mood::Muted,
            human: if mood == Mood::Hearing { level } else { 0.0 },
            own: if mood == Mood::Speaking { level } else { 0.0 },
            speaking: mood == Mood::Speaking,
            busy: handed || matches!(mood, Mood::Thinking | Mood::Acting),
            asking: mood == Mood::Asking,
            ink: mood.ink(),
        }
    }
}

/// The band, eased from one drive to the next so nothing jumps.
#[derive(Clone, Debug)]
pub struct Edge {
    at: f64,
    base: f32,
    human: f32,
    own: f32,
    swell: f32,
    busy: f32,
    asking: f32,
    ink: Rgb,
    settled: bool,
}

impl Edge {
    pub fn new(t: f64) -> Edge {
        Edge {
            at: t,
            base: REST,
            human: 0.0,
            own: 0.0,
            swell: 0.0,
            busy: 0.0,
            asking: 0.0,
            ink: Mood::Listening.ink(),
            settled: true,
        }
    }

    /// Runs the band on to `t` under `drive`.
    pub fn advance(&mut self, t: f64, drive: &Drive) {
        // A long gap (the band stood still) is not caught up in one leap.
        let dt = ((t - self.at) as f32).clamp(0.0, 0.1);
        self.at = t;
        let on = |b: bool| if b { 1.0 } else { 0.0 };
        let mut settled = true;
        let mut ease = |v: &mut f32, goal: f32, over: f32, near: f32| {
            let next = *v + (goal - *v) * (1.0 - (-dt / over).exp());
            *v = if (goal - next).abs() < near {
                goal
            } else {
                next
            };
            settled &= *v == goal;
        };
        let base = if drive.muted { MUTED } else { REST };
        ease(&mut self.base, base, PART_S, NEAR_DIP);
        ease(&mut self.human, drive.human, HUMAN_S, NEAR);
        ease(&mut self.own, drive.own, OWN_S, NEAR);
        ease(&mut self.swell, on(drive.speaking), PART_S, NEAR);
        ease(&mut self.busy, on(drive.busy && !drive.muted), PART_S, NEAR);
        ease(&mut self.asking, on(drive.asking), PART_S, NEAR);
        for (c, goal) in self.ink.iter_mut().zip(drive.ink) {
            ease(c, goal, PART_S, NEAR_INK);
        }
        self.settled = settled;
    }

    /// Whether the next frame would differ from this one: false at rest,
    /// so a still band costs nothing.
    pub fn moving(&self) -> bool {
        !self.settled || self.human > 0.0 || self.own > 0.0 || self.busy > 0.0 || self.asking > 0.0
    }

    /// How far down the black reaches at `x` along an edge `width` wide,
    /// all in DIPs, never past [`TALLEST`].
    pub fn depth(&self, x: f32, width: f32) -> f32 {
        let t = self.at as f32;
        let tau = std::f32::consts::TAU;
        let lean = lean(x, width);
        let (human, own) = self.voices(x, width);
        let hump = 0.5 + 0.5 * (tau * (x - t * BUSY_SPEED) / BUSY_APART).sin();
        let breath = self.breath();
        let depth = self.base
            + lean * self.swell * SWELL
            + own * OWN
            + human * HUMAN
            // Squared, so the humps stand apart with flat edge between.
            + self.busy * BUSY * hump * hump
            + self.asking * ASK * breath;
        (taper(x, width) * depth).clamp(0.0, TALLEST)
    }

    /// How high each voice lifts the outline at `x`, 0 to 1 at a full
    /// crest of a full voice: the human's ripples and the Hireling's
    /// waves, before the taper.
    fn voices(&self, x: f32, width: f32) -> (f32, f32) {
        let t = self.at as f32;
        let tau = std::f32::consts::TAU;
        // Two waves running against each other so no crest repeats.
        let waves = |set: &[(f32, f32); 2]| {
            let w = |(long, hz): (f32, f32)| 0.5 + 0.5 * (tau * (x / long - t * hz)).sin();
            0.6 * w(set[0]) + 0.4 * w(set[1])
        };
        (
            self.human * waves(&HUMAN_WAVES),
            lean(x, width) * self.own * waves(&OWN_WAVES),
        )
    }

    /// The rim's colour at `x` along a band `width` wide: the mood's ink
    /// with its hue turned as far as the voices lift the outline there,
    /// so the colour moves with the sound. Plain ink where the band is
    /// flat and at the tapered tips.
    pub fn shade(&self, x: f32, width: f32) -> Rgb {
        let (human, own) = self.voices(x, width);
        let turn = taper(x, width) * (human * HUMAN_TURN + own * OWN_TURN);
        if turn.abs() < 0.05 {
            return self.ink;
        }
        hue_turn(self.ink, turn)
    }

    /// A question's breath now, 0 to 1.
    fn breath(&self) -> f32 {
        0.5 - 0.5 * (std::f32::consts::TAU * self.at as f32 / ASK_S).cos()
    }

    /// How bright the rim is now, 0 to [`RIM_MOST`]: faint at rest, up
    /// with whichever voice is heard, a slow pulse while working, the
    /// breath of a question, and dark when muted, so muted reads as
    /// asleep.
    pub fn rim(&self) -> f32 {
        let awake = ((self.base - MUTED) / (REST - MUTED)).clamp(0.0, 1.0);
        let pulse = 0.5 - 0.5 * (std::f32::consts::TAU * self.at as f32 / RIM_PULSE_S).cos();
        let lit = RIM_REST
            + RIM_VOICE * self.human.max(self.own)
            + RIM_TURN * self.swell
            + RIM_BUSY * self.busy * pulse
            + RIM_ASK * self.asking * self.breath();
        awake * lit.min(RIM_MOST)
    }

    /// The rim's colour now, each part 0 to 255 as the cube's ink is.
    pub fn ink(&self) -> Rgb {
        self.ink
    }

    /// The lower outline from left to right, a point every `step` DIPs
    /// and one at the far end.
    pub fn outline(&self, width: f32, step: f32) -> Vec<[f32; 2]> {
        let step = step.max(0.5);
        let n = (width / step).ceil().max(1.0) as usize;
        (0..=n)
            .map(|i| {
                let x = (i as f32 * step).min(width);
                [x, self.depth(x, width)]
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: f32 = 1920.0;

    /// The band after two seconds of `drive`, drawn at 60 frames a second.
    fn after(drive: Drive) -> Edge {
        let mut e = Edge::new(0.0);
        for i in 1..=120 {
            e.advance(i as f64 / 60.0, &drive);
        }
        e
    }

    fn crests(e: &Edge) -> usize {
        let d: Vec<f32> = e.outline(W, 2.0).iter().map(|p| p[1]).collect();
        d.windows(3).filter(|w| w[1] > w[0] && w[1] >= w[2]).count()
    }

    #[test]
    fn at_rest_the_band_is_a_flat_still_bezel() {
        let rest = after(Drive::of(Mood::Listening, 0.9, false));
        assert!(!rest.moving());
        let middle = |e: &Edge| {
            e.outline(W, 4.0)
                .into_iter()
                .filter(|p| p[0] >= W * TAPER && p[0] <= W * (1.0 - TAPER))
                .all(|p| (p[1] - e.base).abs() < 1e-4)
        };
        assert!(rest.base == REST && middle(&rest));
        // Muted, thinner and as still, even with a task out.
        let muted = after(Drive::of(Mood::Muted, 0.0, true));
        assert!(!muted.moving());
        assert!(muted.base == MUTED && middle(&muted));
    }

    #[test]
    fn the_rims_colour_rides_the_voice_and_rests_plain() {
        let rest = after(Drive::of(Mood::Listening, 0.0, false));
        let plain = |e: &Edge| (0..=96).all(|i| e.shade(i as f32 * W / 96.0, W) == e.ink());
        assert!(plain(&rest));

        // Hearing: the crests turn toward cyan (more green, less red),
        // and the shades move along as the ripples do.
        let hearing = after(Drive::of(Mood::Hearing, 1.0, false));
        let ink = hearing.ink();
        let crest = (0..W as usize)
            .map(|x| x as f32)
            .filter(|x| (W * TAPER..W * (1.0 - TAPER)).contains(x))
            .max_by(|a, b| hearing.depth(*a, W).total_cmp(&hearing.depth(*b, W)))
            .unwrap();
        let c = hearing.shade(crest, W);
        assert!(c[1] > ink[1] && c[0] <= ink[0], "{c:?} {ink:?}");
        let mut later = hearing.clone();
        later.advance(2.0 + 0.1, &Drive::of(Mood::Hearing, 1.0, false));
        assert_ne!(later.shade(crest, W), c);

        // Speaking: the waves turn toward a pinker violet (more red).
        let speaking = after(Drive::of(Mood::Speaking, 1.0, false));
        let c = speaking.shade(W / 2.0, W);
        assert!(c[0] > speaking.ink()[0], "{c:?}");

        // Never at the tips.
        for e in [&hearing, &speaking] {
            assert_eq!(e.shade(0.0, W), e.ink());
            assert_eq!(e.shade(W, W), e.ink());
        }
    }

    #[test]
    fn the_band_spans_part_of_the_edge_and_its_ends_meet_it() {
        assert_eq!(span(1920.0), 1920.0 * SHARE);
        assert_eq!(span(1000.0), NARROWEST);
        assert_eq!(span(300.0), 300.0);
        let own = after(Drive::of(Mood::Speaking, 1.0, true));
        let o = own.outline(W, 2.0);
        assert_eq!(o.first().unwrap()[1], 0.0);
        assert_eq!(o.last().unwrap()[1], 0.0);
        // Rising from the ends without a step, and the rim with them.
        assert!(o[1][1] < 0.01 && o[o.len() - 2][1] < 0.01);
        assert_eq!(taper(0.0, W), 0.0);
        assert_eq!(taper(W, W), 0.0);
        assert_eq!(taper(W / 2.0, W), 1.0);
        assert!(taper(W * 0.01, W) < 0.001);
    }

    #[test]
    fn the_humans_ripples_and_the_hirelings_waves_are_told_apart() {
        let human = after(Drive::of(Mood::Hearing, 1.0, false));
        let own = after(Drive::of(Mood::Speaking, 1.0, false));
        assert!(human.moving() && own.moving());
        // Many small quick ripples against a few large round waves.
        assert!(
            crests(&human) > 4 * crests(&own),
            "{} {}",
            crests(&human),
            crests(&own)
        );
        let deepest = |e: &Edge| e.outline(W, 2.0).iter().map(|p| p[1]).fold(0.0, f32::max);
        assert!(deepest(&own) > deepest(&human) + SWELL);
        assert!(deepest(&human) <= REST + HUMAN + 0.01);
        // Between words the swell holds, flat, so it is still its turn.
        let pause = after(Drive::of(Mood::Speaking, 0.0, false));
        assert!((pause.depth(W / 2.0, W) - (REST + SWELL)).abs() < 0.05);
    }

    #[test]
    fn nothing_reaches_past_the_window_and_work_drifts_along() {
        let all = after(Drive {
            muted: false,
            human: 1.0,
            own: 1.0,
            speaking: true,
            busy: true,
            asking: true,
            ink: Mood::Speaking.ink(),
        });
        assert!(all.outline(W, 1.0).iter().all(|p| p[1] <= TALLEST));

        let busy = Drive::of(Mood::Listening, 0.0, true);
        let mut e = after(busy);
        assert!(e.moving());
        let peak = |e: &Edge| {
            // A hump's top, within one spacing past the left taper of a
            // band wide enough to hold a whole spacing untapered.
            let wide = 4.0 * W;
            let from = (wide * TAPER).ceil() as usize;
            (from..from + BUSY_APART as usize)
                .map(|x| (x, e.depth(x as f32, wide)))
                .fold((0, 0.0), |a, b| if b.1 > a.1 { b } else { a })
                .0 as f32
        };
        let before = peak(&e);
        e.advance(3.0, &busy);
        let moved = (peak(&e) - before).rem_euclid(BUSY_APART);
        assert!((moved - BUSY_SPEED).abs() < 3.0, "{moved}");
        // Handed back, it settles to the bezel again.
        for i in 1..=120 {
            e.advance(3.0 + i as f64 / 60.0, &Drive::default());
        }
        assert!(!e.moving());
    }

    #[test]
    fn the_rim_is_faint_at_rest_brighter_with_a_voice_and_dark_when_muted() {
        let rest = after(Drive::of(Mood::Listening, 0.9, false));
        assert_eq!(rest.rim(), RIM_REST);
        assert_eq!(rest.ink(), Mood::Listening.ink());
        assert_eq!(after(Drive::of(Mood::Muted, 0.0, true)).rim(), 0.0);

        let quiet = after(Drive::of(Mood::Hearing, 0.2, false)).rim();
        let loud = after(Drive::of(Mood::Hearing, 1.0, false)).rim();
        assert!(rest.rim() < quiet && quiet < loud && loud <= RIM_MOST);
        // Between its words the Hireling's rim stays a little up, and
        // has taken the colour of its voice.
        let pause = after(Drive::of(Mood::Speaking, 0.0, false));
        assert!((pause.rim() - (RIM_REST + RIM_TURN)).abs() < 0.01);
        assert_eq!(pause.ink(), Mood::Speaking.ink());

        // Working, it pulses between rest and a little over.
        let busy = Drive::of(Mood::Listening, 0.0, true);
        let mut e = after(busy);
        let (mut low, mut high) = (1.0f32, 0.0f32);
        for i in 1..=240 {
            e.advance(2.0 + i as f64 / 60.0, &busy);
            low = low.min(e.rim());
            high = high.max(e.rim());
        }
        assert!((low - RIM_REST).abs() < 0.01, "{low}");
        assert!((high - (RIM_REST + RIM_BUSY)).abs() < 0.01, "{high}");

        // Everything at once is still held under the cap.
        let all = after(Drive {
            human: 1.0,
            own: 1.0,
            speaking: true,
            busy: true,
            asking: true,
            ..Drive::default()
        });
        assert!(all.rim() <= RIM_MOST);
    }
}
