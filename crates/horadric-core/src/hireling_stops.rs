//! The Hireling's stops, the parts that are easy to get wrong: whose input
//! an event is, when movement is a touch, when two Esc taps are one stop,
//! and when the engine may send. See docs/plan/skydive.md, step 3.
//!
//! Two things hold the Hireling's input back, and they are not alike
//! (decided 2026-12-21). A stop (Esc twice, the talk chord, a spoken or
//! typed stop) ends the action. A touch of the mouse or the keys only
//! makes it wait: while the human's hand is there the engine sends
//! nothing, and [`HAND_RESTS_US`] after the last touch it goes on by
//! itself, looking at its target anew ([`hand`]). A watch that is gone
//! holds nothing back.
//!
//! Two processes share this. The app's low level hooks (`ghost/touch.rs`)
//! see the human's input and write times into a small piece of named shared
//! memory, [`flag_name`]. The engine (`horadric mcp`, `takeover/touch.rs`)
//! reads it right before every `SendInput` and asks [`may_send`]. Times are
//! microseconds of `QueryPerformanceCounter` ([`ticks_us`]): one counter
//! for the whole machine, so both processes read the same clock, and it
//! never goes back. The wall clock lined up too, but Windows sets it back
//! now and then, and a touch stamped after that reads as older than the
//! yes it came after.

/// Two Esc taps this close together are a stop.
pub const DOUBLE_ESC_US: u64 = 400_000;
/// How long a held Esc may go without a sign before its up counts as
/// missed. Windows repeats a held key after a second at the latest.
pub const ESC_UP_WAIT_US: u64 = 1_500_000;
/// Movement past this many pixels within [`MOVE_WINDOW_US`] is a touch.
pub const MOVE_PX: f32 = 8.0;
pub const MOVE_WINDOW_US: u64 = 100_000;
/// After the human's Yes on the orb, their movement is no touch for this
/// long: the hand that pressed Yes moves away from the orb, and that must
/// not refuse the action it just approved.
pub const ORB_YES_GRACE_US: u64 = 1_000_000;
/// How long after the last touch the human's hand still counts as on the
/// mouse or the keys, so the Hireling's next input waits.
pub const HAND_RESTS_US: u64 = 1_000_000;
/// How often the hook thread writes its beat while the hooks are in.
pub const BEAT_EVERY_MS: u32 = 100;
/// A beat older than this means the hooks may be gone: Windows drops a low
/// level hook that answers slowly, without a word.
pub const BEAT_STALE_US: u64 = 300_000;
/// A run with neither an allowed action, a touch nor an action waiting for
/// this long is over, even unsaid: the turn's end should have said so.
pub const RUN_IDLE_US: u64 = 90_000_000;
/// And over this long after its last allowed or waiting action whatever
/// the hand does: a human at work would otherwise keep a run nobody ended
/// in flight, and their Esc swallowed, for as long as they work.
pub const RUN_MOST_US: u64 = 900_000_000;
/// How long a mouse button held down with the mouse at rest counts as the
/// human's hand when no hook heard who pressed it. One a program left down
/// is held for good, and would otherwise be waited for as long.
pub const HELD_MOST_US: u64 = 10_000_000;

/// What `horadric mcp` carries when its session is the Hireling's.
pub const HIRELING_ENV: &str = "HORADRIC_HIRELING";

/// Whether [`HIRELING_ENV`]'s value marks a Hireling session.
pub fn is_hireling(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim() == "1")
}

/// The shared memory's name. `Local\` keeps it to this logon session, so
/// another user's Hireling never reads this one's touches. A dev instance
/// has its own, so a test beside the installed app reads its own hooks.
pub fn flag_name(dev: bool) -> String {
    if dev {
        "Local\\HoradricHirelingTouch-dev".into()
    } else {
        "Local\\HoradricHirelingTouch".into()
    }
}

/// The memory is this many little endian u64 words, each written whole.
/// An app or engine from before a word was added reads and writes the ones
/// before it: a new word goes last, and reads 0 where nobody writes it.
pub const WORDS: usize = 7;
pub const SIZE: usize = WORDS * 8;
/// Says the memory is laid out as here, so an older app's is not misread:
/// one on another clock as well, whose times are not comparable.
pub const W_MAGIC: usize = 0;
/// The last human touch.
pub const W_TOUCH: usize = 1;
/// The last stop: double Esc or the talk chord.
pub const W_STOP: usize = 2;
/// The hook thread's beat.
pub const W_BEAT: usize = 3;
/// The app's last yes to a Hireling action, written before the answer
/// leaves: a touch during the answer's way or a glide counts too.
pub const W_YES: usize = 4;
/// Since when the human holds a mouse button down, 0 while the hooks heard
/// of none: one pressed before they went in is not here.
pub const W_HELD: usize = 5;
/// Whether the app has a run in flight, [`RUN_ON`] or [`RUN_OFF`], for the
/// elevated helper, whose own idea of a run ends long after it. 0 from an
/// app from before this word, which tells nothing.
pub const W_RUN: usize = 6;
pub const RUN_OFF: u64 = 1;
pub const RUN_ON: u64 = 2;
pub const MAGIC: u64 = u64::from_le_bytes(*b"HRDTCH02");

/// Microseconds from a count of `ticks` of a counter that runs `per_second`
/// ticks a second: `QueryPerformanceCounter` and its frequency, the stops'
/// clock on both sides. 0 for a frequency that is not one.
pub fn ticks_us(ticks: i64, per_second: i64) -> u64 {
    if ticks <= 0 || per_second <= 0 {
        return 0;
    }
    // Wide, since ticks times a million passes u64 after a few days up at
    // a 10 MHz counter.
    (ticks as u128 * 1_000_000 / per_second as u128) as u64
}

/// What the engine read of the memory.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Flag {
    pub magic: u64,
    pub touch: u64,
    pub stop: u64,
    pub beat: u64,
    pub yes: u64,
    pub held: u64,
    pub run: u64,
}

impl Flag {
    pub fn from_words(w: [u64; WORDS]) -> Flag {
        Flag {
            magic: w[W_MAGIC],
            touch: w[W_TOUCH],
            stop: w[W_STOP],
            beat: w[W_BEAT],
            yes: w[W_YES],
            held: w[W_HELD],
            run: w[W_RUN],
        }
    }
}

// The flags Windows sets on input a program sent, from WinUser.h. Here and
// not taken from the windows crate so the filter is tested without it.
pub const LLMHF_INJECTED: u32 = 0x01;
pub const LLMHF_LOWER_IL_INJECTED: u32 = 0x02;
pub const LLKHF_INJECTED: u32 = 0x10;
pub const LLKHF_LOWER_IL_INJECTED: u32 = 0x02;

/// Whether a low level mouse event was sent by a program: the engine's
/// own, or any other's. Never a touch.
pub fn mouse_injected(flags: u32) -> bool {
    flags & (LLMHF_INJECTED | LLMHF_LOWER_IL_INJECTED) != 0
}

/// Whether a low level keyboard event was sent by a program.
pub fn key_injected(flags: u32) -> bool {
    flags & (LLKHF_INJECTED | LLKHF_LOWER_IL_INJECTED) != 0
}

/// Whether a run is over at `now` with nobody having said so: `acted` is
/// its last allowed action, `touched` the human's last touch and `waited`
/// when an action last said it waits for their hand. A wait has no end of
/// its own, and with the run over the hooks would no longer hear the hand
/// it waits for.
pub fn run_over(now: u64, acted: u64, touched: u64, waited: u64) -> bool {
    let wanted = acted.max(waited);
    now.saturating_sub(wanted.max(touched)) > RUN_IDLE_US
        || now.saturating_sub(wanted) > RUN_MOST_US
}

/// The mouse buttons the human holds, as a hook hears them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Buttons {
    down: u8,
    since: u64,
}

impl Buttons {
    pub const NONE: Buttons = Buttons { down: 0, since: 0 };

    /// Button `which` (a bit) went `down` or up at `now`. What
    /// [`W_HELD`] is from now on.
    pub fn see(&mut self, which: u8, down: bool, now: u64) -> u64 {
        let before = self.down;
        self.down = if down {
            before | which
        } else {
            before & !which
        };
        if self.down == 0 {
            self.since = 0;
        } else if before == 0 {
            self.since = now;
        }
        self.since
    }
}

/// The button a low level mouse hook's message is about, as a bit for
/// [`Buttons::see`], and whether it went down. None for a move or the
/// wheel. `data` is the event's `mouseData`, which tells the two side
/// buttons apart.
pub fn button(message: u32, data: u32) -> Option<(u8, bool)> {
    let side = if data >> 16 == 2 { 16 } else { 8 };
    // WM_LBUTTONDOWN to WM_XBUTTONUP, from WinUser.h.
    match message {
        0x0201 => Some((1, true)),
        0x0202 => Some((1, false)),
        0x0204 => Some((2, true)),
        0x0205 => Some((2, false)),
        0x0207 => Some((4, true)),
        0x0208 => Some((4, false)),
        0x020B => Some((side, true)),
        0x020C => Some((side, false)),
        _ => None,
    }
}

/// Whether a mouse button that is `pressed` counts as the human's hand.
/// `heard` is whether hooks that answer heard the human press it, and then
/// it counts for as long as it is down, however still. Pressed where no
/// hook heard it, it may be one a program left down, and counts until the
/// mouse has been still (`still`) for [`HELD_MOST_US`].
pub fn held_counts(pressed: bool, heard: bool, still: u64) -> bool {
    pressed && (heard || still < HELD_MOST_US)
}

/// Where the hand is when the hooks that heard it have gone silent while
/// an action waits: silence is no word that it is off, so it goes by
/// Windows' own last input, `idle` ago. None when Windows does not say.
pub fn hand_unheard(idle: Option<u64>) -> Hand {
    idle.and_then(|idle| HAND_RESTS_US.checked_sub(idle))
        .filter(|left| *left > 0)
        .map_or(Hand::Off, Hand::On)
}

/// Why the engine may not send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// No yes was heard for an action in this process.
    NoGoAhead,
    /// The human's hand is on the mouse or the keys, or was since the
    /// target was last looked at. Not an end: the action waits for the
    /// hand to be off ([`hand`]) and looks again.
    Touched,
    Stopped,
}

impl Refusal {
    /// What the agent reads, cut into the action's own result.
    pub fn says(self) -> &'static str {
        match self {
            Refusal::NoGoAhead => "Horadric did not allow this action, so nothing was sent",
            Refusal::Touched => {
                "the human was using the mouse or the keyboard at that moment, so this was not \
                 sent; do it again"
            }
            Refusal::Stopped => {
                "the human stopped the Hireling (Esc twice, the talk chord or a stop said or \
                 typed), so nothing more was sent and the rest of this is dropped; do not go on \
                 until they ask"
            }
        }
    }

    /// A word for the trace.
    pub fn word(self) -> &'static str {
        match self {
            Refusal::NoGoAhead => "no_go_ahead",
            Refusal::Touched => "touched",
            Refusal::Stopped => "stopped",
        }
    }
}

/// Whether the hooks behind `flag` still answer. When they do not, the
/// human's touch is not known, and the Hireling acts all the same: a watch
/// that failed must not take its hands (decided 2026-12-21).
pub fn watched(flag: Option<&Flag>, now: u64) -> bool {
    flag.is_some_and(|f| {
        f.magic == MAGIC && f.beat != 0 && now.saturating_sub(f.beat) <= BEAT_STALE_US
    })
}

/// Where the human's hand is, for an action that waits for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hand {
    /// Off the mouse and the keys: go on.
    Off,
    /// On them, and counted as there for this many microseconds more,
    /// unless they are touched again.
    On(u64),
    /// The human stopped the Hireling: do not go on at all.
    Stopped,
}

/// How long the hand still counts as on the mouse or the keys, `touch`
/// being the last one. None when it is off. A touch stamped well after
/// `now` is on no clock of ours, and must not be waited for.
fn hand_left(touch: u64, now: u64) -> Option<u64> {
    if touch == 0 || touch > now.saturating_add(HAND_RESTS_US) {
        return None;
    }
    HAND_RESTS_US
        .checked_sub(now.saturating_sub(touch))
        .filter(|left| *left > 0)
}

/// Where the human's hand is at `now`, for an action begun at `since`: a
/// stop from then on ends it.
pub fn hand(flag: Option<&Flag>, since: u64, now: u64) -> Hand {
    let Some(f) = flag.filter(|f| f.magic == MAGIC) else {
        return Hand::Off;
    };
    if f.stop != 0 && f.stop >= since {
        return Hand::Stopped;
    }
    hand_left(f.touch, now).map_or(Hand::Off, Hand::On)
}

/// Whether the engine may send now. `go_ahead` is when the app's yes to
/// this action was heard (0 when none was): a stop at or after it refuses,
/// the app covers what came before, since a stopped Hireling is refused
/// there. `looked` is when the hand was last found off, before the target
/// was read: a touch since then may have moved the target, however long
/// ago it was, so it is read again.
pub fn may_send(flag: Option<Flag>, go_ahead: u64, looked: u64, now: u64) -> Result<(), Refusal> {
    may_act(flag, go_ahead)?;
    let Some(f) = flag.filter(|f| f.magic == MAGIC) else {
        return Ok(());
    };
    let since = f.touch != 0 && f.touch >= looked && f.touch <= now;
    match since || hand_left(f.touch, now).is_some() {
        true => Err(Refusal::Touched),
        false => Ok(()),
    }
}

/// Whether the engine may do what sends no input and moves no pointer (a
/// box ticked or a row picked through UI Automation), or go on with a
/// stroke whose button is down. The human's touch holds neither: the first
/// takes nothing from them, and the second would drop what it drags.
pub fn may_act(flag: Option<Flag>, go_ahead: u64) -> Result<(), Refusal> {
    if go_ahead == 0 {
        return Err(Refusal::NoGoAhead);
    }
    match flag.is_some_and(|f| stopped_since(&f, go_ahead)) {
        true => Err(Refusal::Stopped),
        false => Ok(()),
    }
}

/// Whether the human stopped the Hireling since the yes heard at
/// `go_ahead`. The yes is the app's own time when it wrote one before
/// ours, so the answer's way here is covered as well.
pub fn stopped_since(f: &Flag, go_ahead: u64) -> bool {
    if f.magic != MAGIC || go_ahead == 0 {
        return false;
    }
    let go_ahead = if f.yes != 0 && f.yes <= go_ahead {
        f.yes
    } else {
        go_ahead
    };
    f.stop != 0 && f.stop >= go_ahead
}

/// The setting that lets the Hireling into programs that run as
/// administrator, in the app's state file. Off unless it says true: there
/// the stops rest on the elevated helper's own hooks, which the human has
/// to have tried first (docs/hireling-testing.md).
pub const ELEVATED_SETTING: &str = "hireling_elevated";

/// Whether the state file `state` turns [`ELEVATED_SETTING`] on. Anything
/// but a plain true, a file that does not parse included, is off.
pub fn elevated_on(state: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(state)
        .ok()
        .and_then(|v| v.get(ELEVATED_SETTING).and_then(serde_json::Value::as_bool))
        == Some(true)
}

// The elevated helper's own memory. A program that runs as administrator
// is reached only through the helper (`takeover_helper.rs`), and a hook in
// the app, which is not elevated, most likely hears nothing while such a
// program is in front. So while the helper acts for the Hireling it hooks
// the mouse and keys itself, and keeps what it hears in memory of its own
// process, where nothing outside it can write. What it heard it also
// publishes here, for the app to end the turn at a stop, and what the
// helper asks the human in its own window, so the app's hooks take neither
// the answer nor the hand moving off it for a touch.
//
// Which way each piece goes is the whole of its safety. The helper runs
// high, the app medium. The helper reads the app's memory, which any
// program of the user can write, but only ever to hold back more: a touch
// there waits, a stop there refuses, and a forged "nothing happened" there
// changes nothing, since its own hooks are asked too ([`helper_may_send`]).
// Its hooks being gone holds nothing back, as in the app. The
// app reads this memory, which the helper labels high, so no program that
// is not elevated can write it: the app may be told to spare the human's
// input here, and only an elevated process can tell it so.

/// The helper's memory's name, beside [`flag_name`].
pub fn helper_flag_name(dev: bool) -> String {
    if dev {
        "Local\\HoradricHirelingHelper-dev".into()
    } else {
        "Local\\HoradricHirelingHelper".into()
    }
}

/// The helper's memory: little endian u64 words, each written whole.
pub const HELPER_WORDS: usize = 6;
pub const HELPER_SIZE: usize = HELPER_WORDS * 8;
pub const H_MAGIC: usize = 0;
/// The last human touch the helper's hooks heard.
pub const H_TOUCH: usize = 1;
/// The last double Esc they heard.
pub const H_STOP: usize = 2;
/// The helper's beat, while it serves the Hireling: the app spares
/// nothing on the word of a helper that is gone.
pub const H_BEAT: usize = 3;
/// Since when the helper's own question is on screen, 0 when none is.
pub const H_ASKING: usize = 4;
/// When the human last said yes in the helper's own question.
pub const H_YES: usize = 5;
pub const HELPER_MAGIC: u64 = u64::from_le_bytes(*b"HRDHLP01");

/// The longest the helper's question counts as up, past its own longest
/// wait (`ASKING_MOST`, 135 s): a helper stuck in it must not leave the
/// app's hooks sparing the human's input for good.
pub const ASKING_MOST_US: u64 = 150_000_000;

/// What the app read of the helper's memory.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HelperFlag {
    pub magic: u64,
    pub touch: u64,
    pub stop: u64,
    pub beat: u64,
    pub asking: u64,
    pub yes: u64,
}

impl HelperFlag {
    pub fn from_words(w: [u64; HELPER_WORDS]) -> HelperFlag {
        HelperFlag {
            magic: w[H_MAGIC],
            touch: w[H_TOUCH],
            stop: w[H_STOP],
            beat: w[H_BEAT],
            asking: w[H_ASKING],
            yes: w[H_YES],
        }
    }
}

/// When the helper counts the human's stop from for an action: the app's
/// yes `app_at`, which covers the answer's way to it, but never later than
/// `received`, when the helper had it. The app's time comes through the
/// session, which is not elevated and could say a later one to hide a
/// stop; the helper's own clock it can not move.
pub fn helper_go_ahead(app_at: u64, received: u64) -> u64 {
    match app_at {
        0 => received,
        at => at.min(received),
    }
}

/// Its own words as [`may_send`] reads them: they never left the helper,
/// so they carry no stamp.
fn stamped(own: &Flag) -> Flag {
    Flag {
        magic: MAGIC,
        yes: 0,
        ..*own
    }
}

/// Whether the elevated helper may send, for the Hireling. `own` is what
/// its own hooks heard, from memory of its own process; `app` the app's
/// memory, `app_at` the app's yes, `received` when the helper had it and
/// `looked` as in [`may_send`]. A stop or a touch on either side counts: a
/// program that writes the app's memory can add one, never hide one.
pub fn helper_may_send(
    own: &Flag,
    app: Option<Flag>,
    app_at: u64,
    received: u64,
    looked: u64,
    now: u64,
) -> Result<(), Refusal> {
    // A stop is named over a touch, whichever side heard it.
    helper_may_act(own, app, app_at, received)?;
    may_send(
        Some(stamped(own)),
        helper_go_ahead(app_at, received),
        looked,
        now,
    )?;
    may_send(app, app_at, looked, now)
}

/// [`may_act`] in the elevated helper.
pub fn helper_may_act(
    own: &Flag,
    app: Option<Flag>,
    app_at: u64,
    received: u64,
) -> Result<(), Refusal> {
    may_act(Some(stamped(own)), helper_go_ahead(app_at, received))?;
    may_act(app, app_at)
}

/// [`hand`] in the elevated helper: the hand is off when neither side's
/// hooks have it on.
pub fn helper_hand(own: &Flag, app: Option<&Flag>, since: u64, now: u64) -> Hand {
    match (hand(Some(&stamped(own)), since, now), hand(app, since, now)) {
        (Hand::Stopped, _) | (_, Hand::Stopped) => Hand::Stopped,
        (Hand::On(a), Hand::On(b)) => Hand::On(a.max(b)),
        (Hand::On(left), Hand::Off) | (Hand::Off, Hand::On(left)) => Hand::On(left),
        (Hand::Off, Hand::Off) => Hand::Off,
    }
}

/// Whether Esc in the program in front is the elevated helper's to count,
/// `plain` when that program is known not to run as administrator. One
/// that does, or may, is where only the helper hears the human, so nothing
/// the app's memory says is asked: any program of the user can write it.
/// Elsewhere the app's hooks hear the same Esc and know whose it is, so
/// the helper leaves it to them while they answer, and to the program when
/// the app has no run in flight. An app that died in a run, or never said,
/// leaves the stop to the helper.
pub fn helper_esc_counts(plain: bool, app: Option<&Flag>, now: u64) -> bool {
    let heard = |f: &Flag| f.magic == MAGIC && (f.run == RUN_OFF || watched(Some(f), now));
    !(plain && app.is_some_and(heard))
}

/// What is new in the helper's memory since the app last looked.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HelperNews {
    /// A touch, kept for the engine to wait for.
    pub touch: bool,
    /// A stop, kept so the engine refuses what was allowed before it.
    pub stop: bool,
    /// The stop ends the Hireling's turn, as one of the app's own hooks.
    /// Not with no run in flight: Esc then means nothing to the Hireling,
    /// and the helper hears it long after a run.
    pub ends: bool,
}

/// [`HelperNews`] of `h`, `seen` being the touch and stop looked at last
/// and `acting` whether the app has a run in flight.
pub fn helper_news(seen: (u64, u64), h: &HelperFlag, acting: bool) -> HelperNews {
    if h.magic != HELPER_MAGIC {
        return HelperNews::default();
    }
    let stop = h.stop > seen.1;
    HelperNews {
        touch: h.touch > seen.0,
        stop,
        ends: stop && acting,
    }
}

/// Whether the app's hooks spare the human's `input` at `at`, by the
/// helper's word: while the helper's own question is up the human is
/// answering it, and in the second after their yes there the hand moving
/// off it is no touch either, as after a yes on the orb. Only a live
/// helper is heard, and only for so long: `trusted` says its memory is
/// labelled so that nothing but an elevated process could have written it.
pub fn helper_spares(h: &HelperFlag, trusted: bool, input: Input, at: u64) -> bool {
    if !trusted || h.magic != HELPER_MAGIC {
        return false;
    }
    if h.beat == 0 || at.saturating_sub(h.beat) > BEAT_STALE_US {
        return false;
    }
    let asking = h.asking != 0 && at >= h.asking && at - h.asking < ASKING_MOST_US;
    asking || !is_touch(input, at, h.yes)
}

/// The mandatory label Windows needs on the helper's memory before the
/// app takes its word: high or above (`rid`, the label's last part), and
/// not writable from below (`policy`). A program that is not elevated can
/// not label anything above itself, so such a label says an elevated
/// process made it.
pub fn labelled_high(rid: u32, policy: u32) -> bool {
    const HIGH_RID: u32 = 0x3000;
    const NO_WRITE_UP: u32 = 0x1;
    rid >= HIGH_RID && policy & NO_WRITE_UP != 0
}

/// Whether the desktop that takes input now is the one this process draws
/// on. When Windows asks for administrator rights on its secure desktop,
/// or the PC is locked, input goes to Windows' own desktop, which a
/// program is not even let open (`input` None). `mine` None is a desktop
/// this process could not name, which tells nothing either way.
pub fn input_desktop_ours(input: Option<&str>, mine: Option<&str>) -> bool {
    match (input, mine) {
        (_, None) => true,
        (None, Some(_)) => false,
        (Some(i), Some(m)) => i.eq_ignore_ascii_case(m),
    }
}

/// Whether a window is Windows asking for administrator rights on the
/// ordinary desktop, as it does when the secure desktop is turned off: by
/// its class, which any program may read, or its program's file when
/// Windows says it.
pub fn consent_window(class: &str, exe: &str) -> bool {
    const CLASSES: &[&str] = &[
        "Credential Dialog Xaml Host",
        "$$$Secure UAP Dummy Window Class For Interim Dialog",
    ];
    let file = exe.rsplit(['\\', '/']).next().unwrap_or(exe);
    CLASSES.contains(&class) || file.eq_ignore_ascii_case("consent.exe")
}

/// What every session is told while Windows asks for administrator rights
/// or the PC is locked. Nothing is ever clicked or typed there: that
/// question is the human's alone, and saying so is the session's to do.
pub const UAC_PROMPT: &str = "Windows is asking for administrator rights (or the screen is \
    locked), and only the human may answer that. Nothing was sent: no session ever clicks or \
    types in Windows' own question. Tell the human plainly that Windows is waiting for their \
    answer, and go on only once they have given it";

/// The human's movement of the pointer, for telling a touch from a hand
/// resting on the mouse. Each move counts by its own distance from where
/// the pointer was just before it, so the engine's jump to a target and
/// back (sent, so not counted) moves where the next human move is measured
/// from but adds nothing.
#[derive(Debug, Clone, Default)]
pub struct Movement {
    last: Option<(i32, i32)>,
    /// The latest human moves, when and how far. Pixels are whole, so
    /// every counted move is at least one, and nine always pass
    /// [`MOVE_PX`]: more than sixteen are never needed.
    ring: [(u64, f32); 16],
    next: usize,
}

impl Movement {
    /// A move to `x, y` at `at`. True when it makes a touch.
    pub fn see(&mut self, at: u64, x: i32, y: i32, injected: bool) -> bool {
        let Some((lx, ly)) = self.last.replace((x, y)) else {
            return false;
        };
        if injected {
            return false;
        }
        let d = ((x - lx) as f32).hypot((y - ly) as f32);
        if d == 0.0 {
            return false;
        }
        self.ring[self.next] = (at, d);
        self.next = (self.next + 1) % self.ring.len();
        let since = at.saturating_sub(MOVE_WINDOW_US);
        let moved: f32 = self
            .ring
            .iter()
            .filter(|(t, d)| *d > 0.0 && *t >= since && *t <= at)
            .map(|(_, d)| d)
            .sum();
        if moved > MOVE_PX {
            // One touch per gesture's start; the next counts afresh.
            self.ring = Default::default();
            return true;
        }
        false
    }

    /// Forgets where the pointer was, for a new run of the hooks.
    pub fn reset(&mut self) {
        *self = Movement::default();
    }
}

/// What kind of human input a hook saw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    /// Movement past [`MOVE_PX`], as [`Movement::see`] tells it.
    Move,
    /// A button down or the wheel.
    Button,
    Key,
}

/// Whether the human's `input` at `at` is a touch, `orb_yes` being when
/// they last said Yes on the orb (0 for never). Only movement is spared,
/// and only within [`ORB_YES_GRACE_US`] of that Yes, counted from the Yes
/// and never from the movement, so a hand that keeps moving is a touch
/// again once the second is up. A click or a key is a choice, not a hand
/// on its way somewhere, so it still counts.
pub fn is_touch(input: Input, at: u64, orb_yes: u64) -> bool {
    let spared = orb_yes != 0 && at >= orb_yes && at - orb_yes < ORB_YES_GRACE_US;
    !(input == Input::Move && spared)
}

/// What an Esc down was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tap {
    /// The key repeating while held: nothing new.
    Repeat,
    /// A first tap: a touch.
    First,
    /// The second within [`DOUBLE_ESC_US`]: a stop.
    Second,
}

/// The human's Esc taps, and which of them are kept from the program in
/// front. While the Hireling acts there ([`Fronts::esc_counts`]) both taps
/// are swallowed, so the stop does not close or discard anything; otherwise
/// Esc is the program's, and Claude Code's own interrupt key in Horadric's
/// terminals.
#[derive(Debug, Clone, Default)]
pub struct EscTaps {
    down: bool,
    /// The last down heard, its repeats while held included.
    down_at: u64,
    first: Option<u64>,
    /// The down was swallowed, so its up is too: a program that sees an
    /// up with no down may still act on it.
    swallowed: bool,
}

impl EscTaps {
    /// Esc went down at `at`, `acting` while the Hireling has a run in
    /// flight that Esc is for. Says what it was and whether to swallow it.
    pub fn down(&mut self, at: u64, acting: bool) -> (Tap, bool) {
        // An up can go unheard, with the hooks out or on another desktop.
        // Taken for a held key, the next run's first Esc would be lost.
        let held = self.down && at.saturating_sub(self.down_at) <= ESC_UP_WAIT_US;
        self.down_at = at;
        if held {
            return (Tap::Repeat, self.swallowed);
        }
        self.down = true;
        // The run may end between the taps, so the second can come when
        // it no longer acts: it is still swallowed, being half of a stop
        // begun in flight.
        let pending = self.pending(at);
        let tap = if pending {
            self.first = None;
            Tap::Second
        } else {
            self.first = acting.then_some(at);
            Tap::First
        };
        self.swallowed = acting || pending;
        (tap, self.swallowed)
    }

    /// Esc came up. Whether to swallow it.
    pub fn up(&mut self) -> bool {
        self.down = false;
        std::mem::take(&mut self.swallowed)
    }

    /// Whether a first tap made in flight still waits for its second.
    pub fn pending(&self, at: u64) -> bool {
        self.first
            .is_some_and(|f| at >= f && at - f <= DOUBLE_ESC_US)
    }

    /// How long the hooks must stay in for Esc once a run is over, in
    /// microseconds: until a waiting first tap can no longer be doubled,
    /// and until the up of a swallowed down has come, or is given up on. 0
    /// when nothing waits.
    pub fn left(&self, at: u64) -> u64 {
        let second = match self.first {
            Some(f) if self.pending(at) => DOUBLE_ESC_US - (at - f),
            _ => 0,
        };
        let up = match self.swallowed {
            true => ESC_UP_WAIT_US.saturating_sub(at.saturating_sub(self.down_at)),
            false => 0,
        };
        second.max(up)
    }
}

/// Whose the program in front is during a run, by process id, for whether
/// Esc is the Hireling's stop or that program's own key: a game's human
/// presses Esc all the time, and none of it is about the Hireling.
#[derive(Debug, Clone, Default)]
pub struct Fronts {
    /// The programs the run was let act in.
    driven: Vec<u32>,
    /// The programs known to be the human's own.
    theirs: Vec<u32>,
    /// The run was let act somewhere that could not be told.
    unsure: bool,
}

impl Fronts {
    pub const fn new() -> Fronts {
        Fronts {
            driven: Vec::new(),
            theirs: Vec::new(),
            unsure: false,
        }
    }

    /// A run begins with `front` in front, which the human had up before
    /// the Hireling did anything.
    pub fn begin(&mut self, front: Option<u32>) {
        *self = Fronts::new();
        self.human_in(front);
    }

    /// The run was let act in `program`, None when it is not known.
    pub fn drives(&mut self, program: Option<u32>) {
        match program {
            Some(p) if !self.driven.contains(&p) => self.driven.push(p),
            Some(_) => {}
            None => self.unsure = true,
        }
    }

    /// The human's own programs, for [`Fronts::drives`] on those that may
    /// handle something the run opens: they come up with no new process.
    pub fn theirs(&self) -> &[u32] {
        &self.theirs
    }

    /// The human pressed a key ([`key_places`]) or a button in `front`, so
    /// they are at work there.
    pub fn human_in(&mut self, front: Option<u32>) {
        if let Some(p) = front.filter(|p| !self.theirs.contains(p)) {
            self.theirs.push(p);
        }
    }

    /// Whether Esc with `front` in front is for the Hireling. It is unless
    /// the program is plainly the human's own and the run does not act in
    /// it. One that is neither counts: the run may have just brought it up,
    /// by a link or a start, and the emergency stop must work there.
    pub fn esc_counts(&self, front: Option<u32>) -> bool {
        match front {
            Some(p) => self.unsure || self.driven.contains(&p) || !self.theirs.contains(&p),
            None => true,
        }
    }
}

/// Whether the human's key `vk` says they are at work in the program in
/// front. A modifier or one held with Alt or Win may be on the way out of
/// it (Alt+Tab), and would mark the program they leave as their own.
pub fn key_places(vk: u32, alt: bool, win: bool) -> bool {
    let modifier = matches!(vk, 0x10..=0x12 | 0xA0..=0xA5 | 0x5B | 0x5C);
    !(modifier || alt || win)
}

/// What the run opens, for whether a program that runs already may be the
/// one to handle it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Opens {
    /// A program, by its path.
    Program(String),
    /// A document or an address, by the path of what Windows opens it with.
    With(String),
    /// A packaged app, whose path is not known.
    Packaged,
    /// Nobody can say.
    Unknown,
}

impl Opens {
    /// From a start's `path` and `app_id`. `command` says it runs what its
    /// arguments say, which may open anything. `with` is asked for what
    /// Windows opens an extension (`.txt`) or a scheme (`https`) with.
    pub fn of(
        path: &str,
        app_id: &str,
        command: bool,
        with: impl FnOnce(&str) -> Option<String>,
    ) -> Opens {
        if command {
            return Opens::Unknown;
        }
        if !app_id.trim().is_empty() {
            return Opens::Packaged;
        }
        let path = path.trim();
        let scheme = path.split_once(':').map(|(s, _)| s).filter(|s| s.len() > 1);
        let name = path.rsplit(['\\', '/']).next().unwrap_or(path);
        let ext = name.rfind('.').map(|i| name[i..].to_lowercase());
        let kind = match (scheme, ext.as_deref()) {
            (Some(s), _) if s.eq_ignore_ascii_case("file") => return Opens::Unknown,
            (Some(s), _) => s.to_string(),
            (None, Some(".exe")) => return Opens::Program(path.to_string()),
            // Shortcuts, which open something else again.
            (None, None | Some(".lnk" | ".url")) => return Opens::Unknown,
            (None, Some(e)) => e.to_string(),
        };
        // What Windows itself hands it on with says nothing of who gets it.
        with(&kind)
            .filter(|p| p.to_lowercase().ends_with(".exe") && !in_windows(p))
            .map_or(Opens::Unknown, Opens::With)
    }

    /// Whether the program at `running` may be what handles this, None
    /// when Windows would not say its path. A doubt is a yes: Esc then
    /// stays the Hireling's stop there.
    pub fn may_be(&self, running: Option<&str>) -> bool {
        let Some(running) = running else {
            return true;
        };
        // One that shows other programs' windows as its own.
        if crate::takeover_programs::is_host(running) {
            return true;
        }
        let packaged = running.to_lowercase().contains("\\windowsapps\\");
        match self {
            Opens::Unknown => true,
            Opens::Packaged => packaged || in_windows(running),
            Opens::Program(p) => related(p, running),
            // A packaged app can take addresses of its own site.
            Opens::With(p) => packaged || related(p, running),
        }
    }
}

fn in_windows(path: &str) -> bool {
    path.to_lowercase()
        .get(1..)
        .is_some_and(|p| p.starts_with(":\\windows\\"))
}

/// Whether two programs' files are of one name, or one lies in or under
/// the other's folder, as a launcher beside the program it starts.
fn related(a: &str, b: &str) -> bool {
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    let split = |p: &str| {
        p.rfind('\\')
            .map(|i| (p[..=i].to_string(), p[i + 1..].to_string()))
    };
    let (Some((a_in, a_name)), Some((b_in, b_name))) = (split(&a), split(&b)) else {
        return true;
    };
    // Windows' own folder holds programs that have nothing in common.
    let near = !in_windows(&a) && (a_in.starts_with(&b_in) || b_in.starts_with(&a_in));
    a_name == b_name || near
}

/// What the human can see of the Hireling at work, for whether a press of
/// theirs (the talk chord, its shortcut, a click on the cube) stops it rather
/// than doing what it does at rest.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Busy {
    /// A talker turn is out: the orb thinks, acts or streams its reply.
    pub turn_out: bool,
    /// Sentences wait for the talker: the orb shows "On it.".
    pub waiting: bool,
    /// The doer works on a task handed over.
    pub doer: bool,
    /// A reflex is under way.
    pub reflex: bool,
    /// The voice says something, or is about to.
    pub speaking: bool,
    /// The human stopped it already and has not spoken since.
    pub paused: bool,
}

/// Whether the human sees the Hireling at work now, so their press is a
/// stop. The voice counts even once stopped: a line the app says after a
/// stop is heard, and must be as easy to cut. The rest does not once
/// stopped: a cut turn still ending shows nothing, and the press is the
/// orb's own again.
pub fn busy(b: Busy) -> bool {
    b.speaking || (!b.paused && (b.turn_out || b.waiting || b.doer || b.reflex))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flag(touch: u64, stop: u64, beat: u64) -> Option<Flag> {
        Some(Flag {
            magic: MAGIC,
            touch,
            stop,
            beat,
            yes: 0,
            held: 0,
            run: 0,
        })
    }

    #[test]
    fn a_run_is_not_over_while_an_action_waits() {
        let acted = 1000 * S;
        // Nobody did anything for a while.
        assert!(!run_over(acted + RUN_IDLE_US, acted, 0, 0));
        assert!(run_over(acted + RUN_IDLE_US + 1, acted, 0, 0));
        // The human works on, and nothing of the Hireling's waits for it.
        let now = acted + RUN_MOST_US + 1;
        assert!(run_over(now, acted, now, 0));
        // An hour in, with an action waiting for their hand all along.
        let now = acted + 3600 * S;
        assert!(!run_over(now, acted, now, now - 20 * S));
        assert!(run_over(now, acted, 0, now - RUN_IDLE_US - 1));
    }

    #[test]
    fn a_button_the_human_holds_still_goes_on_counting() {
        let mut b = Buttons::default();
        assert_eq!(b.see(1, true, 5 * S), 5 * S);
        // A second button joins and leaves: held since the first.
        assert_eq!(b.see(2, true, 6 * S), 5 * S);
        assert_eq!(b.see(2, false, 7 * S), 5 * S);
        assert_eq!(b.see(1, false, 8 * S), 0);
        // The up of one pressed before the hooks went in.
        assert_eq!(b.see(4, false, 9 * S), 0);

        let long = HELD_MOST_US * 6;
        assert!(held_counts(true, true, long), "the hook heard the press");
        assert!(!held_counts(true, false, long), "a program may have");
        assert!(held_counts(true, false, HELD_MOST_US - 1));
        assert!(!held_counts(false, true, 0), "its up went unheard");
    }

    #[test]
    fn hooks_gone_silent_are_no_word_that_the_hand_is_off() {
        assert_eq!(hand_unheard(Some(0)), Hand::On(HAND_RESTS_US));
        assert_eq!(hand_unheard(Some(HAND_RESTS_US)), Hand::Off);
        assert_eq!(hand_unheard(None), Hand::Off);
    }

    #[test]
    fn injected_input_is_never_a_touch() {
        assert!(mouse_injected(LLMHF_INJECTED));
        assert!(mouse_injected(LLMHF_LOWER_IL_INJECTED));
        assert!(!mouse_injected(0));
        assert!(key_injected(LLKHF_INJECTED));
        assert!(key_injected(LLKHF_LOWER_IL_INJECTED | 0x01));
        // Extended (0x01) and alt (0x20) are not a program's mark.
        assert!(!key_injected(0x01 | 0x20));
    }

    #[test]
    fn only_a_one_marks_the_hireling() {
        assert!(is_hireling(Some("1")));
        assert!(!is_hireling(Some("0")));
        assert!(!is_hireling(Some("")));
        assert!(!is_hireling(None));
    }

    const S: u64 = 1_000_000;

    #[test]
    fn input_waits_while_the_hand_is_on_and_goes_on_a_second_after() {
        let (yes, touch) = (100 * S, 101 * S);
        let f = flag(touch, 0, touch);
        // On: held back, and for how much longer.
        assert_eq!(hand(f.as_ref(), yes, touch), Hand::On(S));
        assert_eq!(hand(f.as_ref(), yes, touch + S / 4), Hand::On(S * 3 / 4));
        // Touched again: the second begins anew.
        let again = flag(touch + S / 2, 0, touch);
        assert_eq!(hand(again.as_ref(), yes, touch + S), Hand::On(S / 2));
        // Off a second after the last one, with nothing said by anybody.
        assert_eq!(hand(f.as_ref(), yes, touch + S), Hand::Off);
        assert_eq!(hand(flag(0, 0, touch).as_ref(), yes, touch), Hand::Off);
        assert_eq!(hand(None, yes, touch), Hand::Off);
        // A touch on another clock is not waited for without end.
        assert_eq!(hand(flag(900 * S, 0, 0).as_ref(), yes, touch), Hand::Off);
    }

    #[test]
    fn a_stop_ends_the_wait_and_one_from_before_the_action_does_not() {
        let yes = 100 * S;
        let now = yes + S;
        assert_eq!(
            hand(flag(0, yes + 1, now).as_ref(), yes, now),
            Hand::Stopped
        );
        // With a hand on as well, as Esc twice is.
        assert_eq!(
            hand(flag(yes + 1, yes + 1, now).as_ref(), yes, now),
            Hand::Stopped
        );
        // Ended by the sentence this action came of.
        assert_eq!(hand(flag(0, yes - 1, now).as_ref(), yes, now), Hand::Off);
    }

    #[test]
    fn a_touch_since_the_target_was_read_has_it_read_again() {
        let (yes, looked) = (100 * S, 101 * S);
        // The program took seconds, and the touch in them is long over.
        let now = looked + 5 * S;
        let send = |touch| may_send(flag(touch, 0, now), yes, looked, now);
        assert_eq!(send(looked + 1), Err(Refusal::Touched));
        // One from before the look is behind it.
        assert_eq!(send(looked - 1), Ok(()));
        assert_eq!(send(0), Ok(()));
        // A hand on it now, whenever the target was read.
        let on = may_send(flag(now - 1, 0, now), yes, now, now);
        assert_eq!(on, Err(Refusal::Touched));
    }

    #[test]
    fn a_stop_refuses_what_was_allowed_before_it() {
        let now = 100 * S;
        let yes = now - 2000;
        for touch in [0, yes + 5] {
            let f = flag(touch, yes + 1, now);
            assert_eq!(may_send(f, yes, yes, now), Err(Refusal::Stopped));
            assert_eq!(may_act(f, yes), Err(Refusal::Stopped));
        }
        // Stopped while the app's yes was on its way.
        let f = Some(Flag {
            yes: yes - 500,
            ..flag(0, yes - 100, now).unwrap()
        });
        assert_eq!(may_act(f, yes), Err(Refusal::Stopped));
        // A yes the app wrote after ours is another action's.
        let f = Some(Flag {
            yes: now,
            ..flag(0, yes + 1, now).unwrap()
        });
        assert_eq!(may_act(f, yes), Err(Refusal::Stopped));
        // And nothing without a yes at all.
        assert_eq!(may_act(flag(0, 0, now), 0), Err(Refusal::NoGoAhead));
    }

    #[test]
    fn an_action_without_input_goes_on_through_a_touch() {
        let now = 100 * S;
        assert_eq!(may_act(flag(now, 0, now), now - 2000), Ok(()));
    }

    #[test]
    fn a_watch_that_is_gone_holds_nothing_back_but_a_stop_still_counts() {
        let now = 100 * S;
        let old = now - BEAT_STALE_US - 1;
        assert!(!watched(None, now));
        assert!(!watched(flag(0, 0, old).as_ref(), now));
        assert!(watched(flag(0, 0, old + 1).as_ref(), now));
        assert_eq!(may_send(None, now, now, now), Ok(()));
        assert_eq!(may_send(flag(0, 0, 0), now, now, now), Ok(()));
        // Said or typed, a stop needs no hooks to be written down.
        assert_eq!(
            may_send(flag(0, now, old), now, now, now),
            Err(Refusal::Stopped)
        );
    }

    #[test]
    fn the_helper_hears_a_touch_and_a_stop_from_either_side() {
        let now = 100 * S;
        let yes = now - 2000;
        let send = |own: Flag, app| helper_may_send(&own, app, yes, yes, yes, now);
        assert_eq!(send(own(0, 0, now), flag(0, 0, now)), Ok(()));
        assert_eq!(
            send(own(now, 0, now), flag(0, 0, now)),
            Err(Refusal::Touched)
        );
        assert_eq!(
            send(own(0, 0, now), flag(now, 0, now)),
            Err(Refusal::Touched)
        );
        // A stop the app heard is not hidden behind the helper's touch.
        assert_eq!(
            send(own(now, 0, now), flag(0, now, now)),
            Err(Refusal::Stopped)
        );
        assert_eq!(
            helper_may_act(&own(0, now, now), flag(0, 0, now), yes, yes),
            Err(Refusal::Stopped)
        );
        // Neither side's watch being gone holds it back.
        assert_eq!(send(own(0, 0, 0), None), Ok(()));
        let on = helper_hand(
            &own(now - S / 2, 0, now),
            flag(now, 0, now).as_ref(),
            yes,
            now,
        );
        assert_eq!(on, Hand::On(S));
        let stopped = helper_hand(&own(now, 0, now), flag(0, now, now).as_ref(), yes, now);
        assert_eq!(stopped, Hand::Stopped);
    }

    #[test]
    fn a_later_yes_said_through_the_session_hides_no_stop_from_the_helper() {
        let now = 100 * S;
        let got = now - 5000;
        let stop = got + 100;
        let forged = stop + 100;
        assert_eq!(helper_go_ahead(forged, got), got);
        assert_eq!(
            helper_may_act(&own(0, stop, now), flag(0, 0, now), forged, got),
            Err(Refusal::Stopped)
        );
        assert_eq!(helper_go_ahead(got - 400, got), got - 400);
        assert_eq!(helper_go_ahead(0, got), got);
    }

    #[test]
    fn ticks_turn_into_microseconds_without_overflow() {
        assert_eq!(ticks_us(10_000_000, 10_000_000), 1_000_000);
        assert_eq!(ticks_us(15, 10_000_000), 1);
        // Thirty days up at 10 MHz: ticks times a million passes u64.
        let month = 30 * 24 * 3600 * 10_000_000i64;
        assert_eq!(ticks_us(month, 10_000_000), 30 * 24 * 3600 * 1_000_000);
        // A 3 GHz counter, a year up.
        let year = 365 * 24 * 3600 * 3_000_000_000i64;
        assert_eq!(ticks_us(year, 3_000_000_000), 365 * 24 * 3600 * 1_000_000);
        assert_eq!(ticks_us(5, 0), 0);
        assert_eq!(ticks_us(-5, 10), 0);
    }

    #[test]
    fn small_moves_add_up_within_the_window() {
        let mut m = Movement::default();
        assert!(!m.see(0, 100, 100, false));
        // 3 + 3 = 6 pixels: a hand on the mouse.
        assert!(!m.see(10_000, 103, 100, false));
        assert!(!m.see(20_000, 106, 100, false));
        // 9 pixels within 100 ms.
        assert!(m.see(30_000, 109, 100, false));
    }

    #[test]
    fn moves_spread_past_the_window_do_not_add_up() {
        let mut m = Movement::default();
        m.see(0, 0, 0, false);
        let mut x = 0;
        for i in 1..=10 {
            x += 3;
            // 3 pixels every 60 ms: never more than 6 in 100 ms.
            assert!(!m.see(i * 60_000, x, 0, false), "move {i}");
        }
    }

    #[test]
    fn the_engines_jump_and_put_back_add_nothing() {
        let mut m = Movement::default();
        m.see(0, 100, 100, false);
        // The engine jumps to a target far away and back: sent input.
        assert!(!m.see(1000, 900, 700, true));
        assert!(!m.see(62_000, 100, 100, true));
        // A human twitch of 2 pixels after the put back is measured from
        // the put back, not from the target.
        assert!(!m.see(63_000, 102, 100, false));
    }

    #[test]
    fn one_long_move_is_a_touch() {
        let mut m = Movement::default();
        m.see(0, 0, 0, false);
        assert!(m.see(8000, 6, 7, false));
    }

    #[test]
    fn movement_just_after_a_yes_on_the_orb_is_no_touch() {
        let yes = 10_000_000;
        assert!(!is_touch(Input::Move, yes, yes));
        assert!(!is_touch(Input::Move, yes + 500_000, yes));
        assert!(!is_touch(Input::Move, yes + ORB_YES_GRACE_US - 1, yes));
        // With no Yes on the orb, movement is a touch as ever.
        assert!(is_touch(Input::Move, yes, 0));
    }

    #[test]
    fn a_click_or_key_just_after_a_yes_on_the_orb_is_still_a_touch() {
        let yes = 10_000_000;
        assert!(is_touch(Input::Button, yes + 1000, yes));
        assert!(is_touch(Input::Key, yes + 1000, yes));
    }

    #[test]
    fn movement_after_the_grace_is_a_touch_again() {
        let yes = 10_000_000;
        assert!(is_touch(Input::Move, yes + ORB_YES_GRACE_US, yes));
        assert!(is_touch(Input::Move, yes + 5 * ORB_YES_GRACE_US, yes));
    }

    #[test]
    fn moving_on_does_not_stretch_the_grace() {
        let yes = 10_000_000;
        let mut m = Movement::default();
        m.see(yes, 0, 0, false);
        // A hand moving 20 pixels every 50 ms from the Yes on: each move
        // passes the threshold, and none of them pushes the end out.
        let mut first_touch = None;
        for i in 1..=30u64 {
            let at = yes + i * 50_000;
            let moved = m.see(at, (i * 20) as i32, 0, false);
            if moved && is_touch(Input::Move, at, yes) && first_touch.is_none() {
                first_touch = Some(at);
            }
        }
        assert_eq!(first_touch, Some(yes + ORB_YES_GRACE_US));
    }

    #[test]
    fn two_taps_in_flight_stop_and_are_swallowed() {
        let mut e = EscTaps::default();
        assert_eq!(e.down(0, true), (Tap::First, true));
        assert!(e.up());
        // The run ended between the taps.
        assert_eq!(e.down(300_000, false), (Tap::Second, true));
        assert!(e.up());
        // A third is a fresh first, and with no run the program's.
        assert_eq!(e.down(350_000, false), (Tap::First, false));
        assert!(!e.up());
    }

    #[test]
    fn a_swallowed_esc_waits_for_its_up_after_the_run() {
        let mut e = EscTaps::default();
        e.down(0, true);
        e.up();
        assert_eq!(e.down(100_000, true), (Tap::Second, true));
        // The stop ended the run with the key still down.
        assert_eq!(e.left(100_000), ESC_UP_WAIT_US);
        // Held, its repeats keep the wait going.
        assert_eq!(e.down(1_000_000, false), (Tap::Repeat, true));
        assert_eq!(e.left(1_000_000), ESC_UP_WAIT_US);
        assert!(e.up());
        assert_eq!(e.left(1_000_001), 0);
    }

    #[test]
    fn an_up_nobody_heard_does_not_eat_the_next_tap() {
        let mut e = EscTaps::default();
        e.down(0, true);
        let later = ESC_UP_WAIT_US + 1;
        assert_eq!(e.left(later), 0);
        assert_eq!(e.down(later, true), (Tap::First, true));
    }

    #[test]
    fn esc_is_the_humans_programs_unless_the_run_acts_in_it() {
        const GAME: Option<u32> = Some(1);
        const NOTEPAD: Option<u32> = Some(2);
        let mut f = Fronts::new();
        f.begin(GAME);
        f.drives(NOTEPAD);
        assert!(!f.esc_counts(GAME));
        assert!(f.esc_counts(NOTEPAD));
        // The human's hand in a driven program does not take it back.
        f.human_in(NOTEPAD);
        assert!(f.esc_counts(NOTEPAD));
        // The run turns to the game itself.
        f.drives(GAME);
        assert!(f.esc_counts(GAME));
    }

    #[test]
    fn esc_counts_wherever_it_can_not_be_told() {
        let mut f = Fronts::new();
        f.begin(Some(1));
        f.drives(Some(2));
        assert!(f.esc_counts(None));
        // Come up since, perhaps by the run's own click.
        assert!(f.esc_counts(Some(3)));
        f.human_in(Some(3));
        assert!(!f.esc_counts(Some(3)));
        // Acting in a program nobody could name, it may be any of them.
        f.drives(None);
        assert!(f.esc_counts(Some(1)));
        // The next run starts with nothing known of the last one.
        f.begin(Some(2));
        assert!(!f.esc_counts(Some(2)));
        assert!(f.esc_counts(Some(1)));
    }

    #[test]
    fn taps_too_far_apart_are_two_touches() {
        let mut e = EscTaps::default();
        assert_eq!(e.down(0, true).0, Tap::First);
        e.up();
        assert_eq!(e.down(DOUBLE_ESC_US + 1, true).0, Tap::First);
    }

    #[test]
    fn a_held_esc_repeats_without_a_second_tap() {
        let mut e = EscTaps::default();
        assert_eq!(e.down(0, true), (Tap::First, true));
        assert_eq!(e.down(30_000, true), (Tap::Repeat, true));
        assert_eq!(e.down(60_000, true), (Tap::Repeat, true));
        assert!(e.up());
    }

    #[test]
    fn esc_with_no_run_is_the_programs() {
        let mut e = EscTaps::default();
        assert_eq!(e.down(0, false), (Tap::First, false));
        assert!(!e.up());
        // Not a first tap in flight, so no stop waits on it.
        assert_eq!(e.down(100_000, false), (Tap::First, false));
        assert!(!e.pending(100_000));
    }

    #[test]
    fn only_a_plain_true_lets_the_hireling_into_elevated_programs() {
        assert!(elevated_on(br#"{"version":1,"hireling_elevated":true}"#));
        assert!(!elevated_on(br#"{"version":1,"hireling_elevated":false}"#));
        assert!(!elevated_on(br#"{"version":1,"hireling_elevated":"true"}"#));
        assert!(!elevated_on(br#"{"version":1}"#));
        assert!(!elevated_on(b"not json"));
        assert!(!elevated_on(b""));
    }

    fn own(touch: u64, stop: u64, beat: u64) -> Flag {
        // Not stamped: the helper's own words carry no magic.
        Flag {
            magic: 0,
            touch,
            stop,
            beat,
            yes: 0,
            held: 0,
            run: 0,
        }
    }

    fn helper(beat: u64, asking: u64, yes: u64) -> HelperFlag {
        HelperFlag {
            magic: HELPER_MAGIC,
            touch: 0,
            stop: 0,
            beat,
            asking,
            yes,
        }
    }

    #[test]
    fn the_app_hears_what_is_new_in_the_helpers_memory() {
        let h = HelperFlag {
            touch: 50,
            stop: 40,
            ..helper(60, 0, 0)
        };
        let news = |touch, stop, ends| HelperNews { touch, stop, ends };
        assert_eq!(helper_news((0, 0), &h, true), news(true, true, true));
        // With no run in flight the stop is kept and ends nothing.
        assert_eq!(helper_news((0, 0), &h, false), news(true, true, false));
        assert_eq!(helper_news((50, 0), &h, true), news(false, true, true));
        assert_eq!(helper_news((50, 40), &h, true), HelperNews::default());
        let other = HelperFlag { magic: 9, ..h };
        assert_eq!(helper_news((0, 0), &other, true), HelperNews::default());
    }

    #[test]
    fn the_helper_leaves_esc_to_the_app_only_in_plain_programs() {
        let now = 1_000_000_000;
        let app = |run, beat| {
            Some(Flag {
                magic: MAGIC,
                run,
                beat,
                ..Flag::default()
            })
        };
        // The app's hooks answer, or it has no run in flight.
        assert!(!helper_esc_counts(true, app(RUN_ON, now).as_ref(), now));
        assert!(!helper_esc_counts(true, app(RUN_OFF, 0).as_ref(), now));
        // A program that runs as administrator: whatever the memory says.
        assert!(helper_esc_counts(false, app(RUN_ON, now).as_ref(), now));
        assert!(helper_esc_counts(false, app(RUN_OFF, 0).as_ref(), now));
        // An app that died in a run, one from before the word, and none.
        let stale = now - BEAT_STALE_US - 1;
        assert!(helper_esc_counts(true, app(RUN_ON, stale).as_ref(), now));
        assert!(helper_esc_counts(true, app(0, 0).as_ref(), now));
        assert!(helper_esc_counts(true, None, now));
        let other = Flag {
            magic: 9,
            run: RUN_OFF,
            ..Flag::default()
        };
        assert!(helper_esc_counts(true, Some(&other), now));
    }

    #[test]
    fn a_key_on_the_way_out_of_a_program_is_not_work_in_it() {
        assert!(key_places(0x57, false, false));
        assert!(!key_places(0xA4, false, false));
        assert!(!key_places(0x09, true, false));
        assert!(!key_places(0x44, false, true));
    }

    const CHROME: &str = r"C:\Program Files\Google\Chrome\Application\chrome.exe";
    const GAME: &str = r"D:\Games\Quest\Quest.exe";

    #[test]
    fn what_is_opened_is_told_by_what_windows_opens_it_with() {
        let with = |p: &'static str| move |_: &str| Some(p.to_string());
        let page = "https://example.com/setup.exe";
        assert_eq!(
            Opens::of(page, "", false, |kind| {
                assert_eq!(kind, "https");
                Some(CHROME.into())
            }),
            Opens::With(CHROME.into())
        );
        assert_eq!(
            Opens::of(r"C:\x\Cats.TXT", "", false, |kind| {
                assert_eq!(kind, ".txt");
                None
            }),
            Opens::Unknown
        );
        let handed_on = with(r"C:\Windows\System32\OpenWith.exe");
        assert_eq!(Opens::of(page, "", false, handed_on), Opens::Unknown);
        assert_eq!(
            Opens::of(r"C:\x\folder", "", false, with(CHROME)),
            Opens::Unknown
        );
        assert_eq!(Opens::of(GAME, "", true, with(CHROME)), Opens::Unknown);
        assert_eq!(
            Opens::of(GAME, "", false, with(CHROME)),
            Opens::Program(GAME.into())
        );
        assert_eq!(
            Opens::of("", "Acme.App_1!App", false, with(CHROME)),
            Opens::Packaged
        );
    }

    #[test]
    fn a_program_in_front_may_handle_what_is_opened() {
        let page = Opens::With(CHROME.into());
        assert!(page.may_be(Some(CHROME)));
        assert!(!page.may_be(Some(GAME)));
        assert!(page.may_be(Some(r"C:\Windows\explorer.exe")));
        assert!(page.may_be(None));
        assert!(Opens::Unknown.may_be(Some(GAME)));
        assert!(!Opens::Packaged.may_be(Some(GAME)));
        assert!(Opens::Packaged.may_be(Some(r"C:\Program Files\WindowsApps\Acme\a.exe")));
        // A launcher above the program it starts.
        let acme = Opens::Program(r"C:\Apps\Acme\Update.exe".into());
        assert!(acme.may_be(Some(r"C:\Apps\Acme\app-4\acme.exe")));
        assert!(!acme.may_be(Some(GAME)));
    }

    #[test]
    fn the_app_spares_the_answer_to_the_helpers_question() {
        let now = 10_000_000;
        let up = helper(now - 50_000, now - 2_000_000, 0);
        assert!(helper_spares(&up, true, Input::Button, now));
        assert!(helper_spares(&up, true, Input::Key, now));
        // The hand moving off the helper's yes, but not a click after it.
        let said = helper(now - 50_000, 0, now - 300_000);
        assert!(helper_spares(&said, true, Input::Move, now));
        assert!(!helper_spares(&said, true, Input::Button, now));
        assert!(!helper_spares(
            &said,
            true,
            Input::Move,
            now - 300_000 + ORB_YES_GRACE_US
        ));
        assert!(!helper_spares(&helper(now, 0, 0), true, Input::Move, now));
    }

    #[test]
    fn the_app_spares_nothing_on_a_word_it_can_not_trust() {
        let now = 1_000_000_000;
        let up = helper(now - 50_000, now - 1000, 0);
        // Memory a program that is not elevated could have written.
        assert!(!helper_spares(&up, false, Input::Key, now));
        // A helper that went quiet.
        let gone = helper(now - BEAT_STALE_US - 1, now - 1000, 0);
        assert!(!helper_spares(&gone, true, Input::Key, now));
        // A question up past any the helper asks.
        let stuck = helper(now, now - ASKING_MOST_US, 0);
        assert!(!helper_spares(&stuck, true, Input::Key, now));
        let wrong = HelperFlag { magic: 1, ..up };
        assert!(!helper_spares(&wrong, true, Input::Key, now));
    }

    #[test]
    fn only_a_high_label_not_writable_from_below_is_trusted() {
        assert!(labelled_high(0x3000, 0x1));
        assert!(labelled_high(0x4000, 0x3));
        assert!(!labelled_high(0x2000, 0x1));
        assert!(!labelled_high(0x3000, 0x0));
        assert!(!labelled_high(0, 0x1));
    }

    #[test]
    fn input_on_windows_own_desktop_is_not_ours() {
        assert!(input_desktop_ours(Some("Default"), Some("Default")));
        assert!(input_desktop_ours(Some("default"), Some("Default")));
        assert!(!input_desktop_ours(Some("Winlogon"), Some("Default")));
        // Not let open: the secure desktop.
        assert!(!input_desktop_ours(None, Some("Default")));
        assert!(input_desktop_ours(None, None));
    }

    #[test]
    fn windows_question_for_administrator_rights_is_known() {
        assert!(consent_window("Credential Dialog Xaml Host", ""));
        assert!(consent_window(
            "$$$Secure UAP Dummy Window Class For Interim Dialog",
            ""
        ));
        assert!(consent_window(
            "Whatever",
            r"C:\Windows\System32\consent.exe"
        ));
        assert!(consent_window(
            "Whatever",
            r"C:\WINDOWS\system32\Consent.EXE"
        ));
        assert!(!consent_window(
            "Notepad",
            r"C:\Windows\System32\notepad.exe"
        ));
        assert!(!consent_window("Notepad", "notconsent.exe"));
    }

    #[test]
    fn the_wait_for_a_second_tap_runs_out() {
        let mut e = EscTaps::default();
        e.down(1000, true);
        e.up();
        assert_eq!(e.left(1000), DOUBLE_ESC_US);
        assert_eq!(e.left(101_000), DOUBLE_ESC_US - 100_000);
        assert_eq!(e.left(1000 + DOUBLE_ESC_US + 1), 0);
    }

    #[test]
    fn a_press_stops_only_what_is_seen_at_work() {
        assert!(!busy(Busy::default()));
        let thinking = Busy {
            turn_out: true,
            ..Busy::default()
        };
        assert!(busy(thinking));
        // Stopped, the turn that is still ending is nobody's to stop again.
        assert!(!busy(Busy {
            paused: true,
            ..thinking
        }));
        // The voice is cut whenever it speaks, stopped or not.
        assert!(busy(Busy {
            speaking: true,
            paused: true,
            ..Busy::default()
        }));
        assert!(busy(Busy {
            waiting: true,
            ..Busy::default()
        }));
        assert!(busy(Busy {
            doer: true,
            ..Busy::default()
        }));
    }
}
