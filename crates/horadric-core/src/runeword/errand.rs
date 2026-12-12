//! Errands: stones cast on a clock, or at an event. A stone with
//! `"every"`, or `"on"` and an event, is cast unattended once the human
//! has armed it, at most one a project at a time, and stopped when it
//! runs past `"for"`. When each is due and which one goes now is decided
//! here, from Unix seconds and the local clock's offset, so the app only
//! reads the clock, hears the events and carries it out.
//!
//! A stone that also says `"cloud": true` is the same errand run by
//! Claude's cloud, so it goes on while this machine is off. Arming is
//! still the consent, and keeps the id of the cloud trigger that runs it.
//! The clock here never casts one.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{Rune, Stone};
use crate::cloud::{Trigger, When};
use crate::warriv::Full;

/// How often an errand is cast.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Every {
    /// So many seconds after the last cast began.
    Span(u64),
    /// Each day at this minute of the local day.
    Day(u32),
    /// Monday to Friday at this minute.
    Weekday(u32),
    /// One day a week, 0 for Monday, at this minute.
    Week(u8, u32),
    /// Not on a clock: each time this happens.
    On(Event),
}

/// What an errand with `"on"` is cast at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// A quest of the project landed on its main branch.
    Landed,
    /// A build of the project came up as the installed Horadric.
    Shipped,
    /// The human left the machine.
    Away,
    /// The human came back to it.
    Back,
}

impl Event {
    /// What `"on"` says: `landed`, `shipped`, `away` or `back`.
    pub fn parse(text: &str) -> Result<Event, String> {
        Ok(match text.trim().to_lowercase().as_str() {
            "landed" => Event::Landed,
            "shipped" => Event::Shipped,
            "away" => Event::Away,
            "back" => Event::Back,
            _ => return Err(format!("\"{text}\" is not landed, shipped, away or back")),
        })
    }
}

/// Whether an errand is cast at `event`.
pub fn hears(errand: &Errand, event: Event) -> bool {
    errand.every == Every::On(event)
}

/// A stone's clock: how often, and how long a cast may run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Errand {
    pub every: Every,
    /// Seconds a cast may run before it is stopped. Nothing reads it for
    /// a cloud stone: this machine never casts it, so it has no cast to
    /// stop.
    pub most: u64,
    /// `"mode": "bypass"`: its session skips every permission prompt
    /// rather than stop at one as the project's sessions do.
    pub bypass: bool,
    /// `"cloud": true`: Claude's cloud runs it, not this machine.
    pub cloud: bool,
}

impl Errand {
    /// Whether Claude's cloud runs it, not this machine: `"cloud": true`.
    pub fn cloud(&self) -> bool {
        self.cloud
    }
}

/// What an errand session's id starts with.
pub const ID: &str = "errand";

/// Whether the session `id` is one an errand started for itself.
pub fn is_errand(id: &str) -> bool {
    crate::session::made_from(id, ID)
}

/// The steps of a cast with `{since}` put as `at`, the last cast that
/// finished, in UTC, so an errand reads only what came after it.
pub fn since(runes: &[Rune], at: u64) -> Vec<Rune> {
    let when = crate::tasks::utc(at);
    let put = |t: &str| t.replace("{since}", &when);
    runes
        .iter()
        .map(|r| match r {
            Rune::Say(t) => Rune::Say(put(t)),
            Rune::Keys(t) => Rune::Keys(put(t)),
            Rune::Run { command, show } => Rune::Run {
                command: put(command),
                show: *show,
            },
            other => other.clone(),
        })
        .collect()
}

/// How long a cast may run when the stone does not say `"for"`.
pub const FOR_DEFAULT: u64 = 30 * 60;

/// The shortest span an errand may be cast at, so a slip of the pen does
/// not start something every second.
const SHORTEST: u64 = 60;

const DAYS: [&str; 7] = [
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
    "sunday",
];

/// A length of time as a stone writes it: a number and `s`, `m` or `h`,
/// one or several (`1h30m`). In seconds.
pub fn span(text: &str) -> Result<u64, String> {
    let t = text.trim().to_lowercase();
    let wrong = || format!("\"{text}\" is not a time like 30m, 1h or 1h30m");
    let mut total = 0u64;
    let mut number = String::new();
    for c in t.chars() {
        if c.is_ascii_digit() {
            number.push(c);
            continue;
        }
        let unit = match c {
            's' => 1,
            'm' => 60,
            'h' => 3600,
            _ => return Err(wrong()),
        };
        let n: u64 = number.parse().map_err(|_| wrong())?;
        total = total.saturating_add(n.saturating_mul(unit));
        number.clear();
    }
    if !number.is_empty() || total == 0 {
        return Err(wrong());
    }
    Ok(total)
}

/// What `"every"` says: a span (`30m`, `1h`), or `day`, `weekday` or a
/// day's name (`sunday`, `sun`) and a time on the 24 hour clock.
pub fn every(text: &str) -> Result<Every, String> {
    let words: Vec<String> = text.split_whitespace().map(str::to_lowercase).collect();
    match words.as_slice() {
        [one] => {
            let s = span(one)?;
            if s < SHORTEST {
                return Err(format!("\"{text}\" is too often: once a minute at most"));
            }
            Ok(Every::Span(s))
        }
        [day, time] => {
            let at = clock(time)?;
            Ok(match day.as_str() {
                "day" | "daily" => Every::Day(at),
                "weekday" | "weekdays" => Every::Weekday(at),
                d => {
                    let d = d
                        .strip_suffix('s')
                        .filter(|d| d.ends_with("day"))
                        .unwrap_or(d);
                    let n = DAYS
                        .iter()
                        .position(|name| *name == d || (d.len() == 3 && name.starts_with(d)))
                        .ok_or_else(|| {
                            format!("\"{day}\" is not day, weekday or the name of a day")
                        })?;
                    Every::Week(n as u8, at)
                }
            })
        }
        _ => Err(format!(
            "\"{text}\" is not like 30m, 1h, day 09:00, weekday 08:30 or sunday 12:00"
        )),
    }
}

/// A time of day, `9:00` or `09:00`, as minutes since midnight.
fn clock(text: &str) -> Result<u32, String> {
    let wrong = || format!("\"{text}\" is not a time of day like 09:00");
    let (h, m) = text.split_once(':').ok_or_else(wrong)?;
    let (h, m): (u32, u32) = (
        h.parse().map_err(|_| wrong())?,
        m.parse().map_err(|_| wrong())?,
    );
    if h > 23 || m > 59 || text.len() > 5 {
        return Err(wrong());
    }
    Ok(h * 60 + m)
}

/// When an errand cast last at `last` (Unix seconds) is due again, the
/// local clock being `offset` seconds ahead of UTC. A clock time is the
/// first such moment after `last`, so a cast missed while the app was off
/// is due at once, and only once. One cast at an event is never due by
/// the clock.
pub fn due(every: Every, last: u64, offset: i64) -> u64 {
    let (minute, on): (u32, Box<dyn Fn(u8) -> bool>) = match every {
        Every::Span(s) => return last.saturating_add(s),
        Every::On(_) => return u64::MAX,
        Every::Day(m) => (m, Box::new(|_| true)),
        Every::Weekday(m) => (m, Box::new(|day| day < 5)),
        Every::Week(d, m) => (m, Box::new(move |day| day == d)),
    };
    let today = (last as i64 + offset).div_euclid(86_400);
    // A week and a day always holds the next one.
    (today..today + 9)
        .filter(|&day| on(weekday(day)))
        .map(|day| day * 86_400 + i64::from(minute) * 60 - offset)
        .find(|&t| t > last as i64)
        .unwrap_or(last as i64 + 86_400) as u64
}

/// The day of the week of a day counted from 1 January 1970, a Thursday,
/// 0 for Monday.
fn weekday(day: i64) -> u8 {
    (day + 3).rem_euclid(7) as u8
}

/// How a schedule reads to the human: "every 1h", "every day at 09:00".
pub fn describe(every: Every) -> String {
    let at = |m: u32| format!("{:02}:{:02}", m / 60, m % 60);
    match every {
        Every::Span(s) => format!("every {}", length(s)),
        Every::Day(m) => format!("every day at {}", at(m)),
        Every::Weekday(m) => format!("every weekday at {}", at(m)),
        Every::Week(d, m) => {
            let name = DAYS[usize::from(d.min(6))];
            let mut name = name.to_string();
            name[..1].make_ascii_uppercase();
            format!("every {name} at {}", at(m))
        }
        Every::On(Event::Landed) => "on each landing".into(),
        Every::On(Event::Shipped) => "after each ship".into(),
        Every::On(Event::Away) => "when you leave".into(),
        Every::On(Event::Back) => "when you come back".into(),
    }
}

/// A span in the fewest words: "90s", "30m", "1h", "1h30m".
pub fn length(secs: u64) -> String {
    let (h, m, s) = (secs / 3600, secs % 3600 / 60, secs % 60);
    let mut out = String::new();
    if h > 0 {
        out.push_str(&format!("{h}h"));
    }
    if m > 0 {
        out.push_str(&format!("{m}m"));
    }
    if s > 0 || out.is_empty() {
        out.push_str(&format!("{s}s"));
    }
    out
}

/// A stone's `"every"` or `"on"`, and its `"for"`, when it has one of
/// the two. A stone with it whose steps need a quest's session (test,
/// review, merge) cannot be an errand, which has no quest. One with
/// `"cloud": true` runs in the cloud: it needs `"every"`, since nothing
/// that happens here is seen there, and takes no `"for"` or `"mode"`,
/// which are about a cast on this machine.
pub(super) fn errand_of(
    value: &serde_json::Value,
    runes: &[Rune],
) -> Result<Option<Errand>, String> {
    let cloud = match value.get("cloud") {
        None => false,
        Some(v) => v
            .as_bool()
            .ok_or("\"cloud\" is true, or left out to run on this machine")?,
    };
    let every = match (value.get("every"), value.get("on")) {
        // Not left a stone for clicking: the human meant a schedule.
        (None, None) if cloud => {
            return Err("a cloud stone says \"every\": the cloud runs it on a clock".into());
        }
        (None, None) => return Ok(None),
        (Some(_), Some(_)) => {
            return Err("a stone says \"every\" or \"on\", not both".into());
        }
        (Some(e), None) => every(
            e.as_str()
                .ok_or("\"every\" is text like \"1h\" or \"day 09:00\"")?,
        )?,
        (None, Some(on)) => Every::On(Event::parse(
            on.as_str()
                .ok_or("\"on\" is landed, shipped, away or back")?,
        )?),
    };
    if cloud {
        if let Every::On(_) = every {
            return Err(
                "a cloud stone says \"every\", not \"on\": the cloud does not see what \
                 happens on this machine"
                    .into(),
            );
        }
        if value.get("for").is_some() || value.get("mode").is_some() {
            return Err(
                "\"for\" and \"mode\" are for a cast on this machine, which a cloud stone \
                 has none of"
                    .into(),
            );
        }
    }
    let most = match value.get("for") {
        None => FOR_DEFAULT,
        Some(v) => span(v.as_str().ok_or("\"for\" is text like \"30m\"")?)?,
    };
    let bypass = match value.get("mode").map(|m| m.as_str()) {
        None => false,
        Some(Some("bypass")) => true,
        Some(_) => return Err("\"mode\" is \"bypass\", or left out for the project's".into()),
    };
    if runes
        .iter()
        .any(|r| matches!(r, Rune::Test | Rune::Review | Rune::Merge))
    {
        return Err(
            "test, review and merge need a quest's session, which an errand has none of".into(),
        );
    }
    Ok(Some(Errand {
        every,
        most,
        bypass,
        cloud,
    }))
}

/// What the app keeps of an armed errand, by project and label.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Armed {
    /// The steps it was armed with, and whether it bypasses prompts, as
    /// [`Armed::print`] makes it. Steps or a mode that are not these
    /// disarm it.
    pub steps: u64,
    /// When its last cast began, or it was armed, in Unix seconds: when
    /// it is next due is counted from this.
    pub last: u64,
    /// When the event it is cast at last happened, while it waits for
    /// its cast: the clock treats it as due since then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fired: Option<u64>,
    /// When its last cast finished well, for `{since}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished: Option<u64>,
    /// Its last cast failed: the stone shows red until one succeeds, and
    /// a failure again is not told again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub failed: bool,
    /// The clock cast it and it has not ended yet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub running: bool,
    /// The session the running cast has, for steps that need one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// When its last cast began, None until one has. Unlike `last` it does
    /// not move when a cast is skipped or the errand armed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cast: Option<u64>,
    /// Why its last cast failed, while `failed`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub why: String,
    /// The cloud trigger that runs it, `trig_...`, for a cloud stone armed
    /// once the trigger was made. None for an errand cast here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<String>,
}

/// How an armed cloud stone and the cloud's triggers stand to each other,
/// as [`Armed::reconcile`] finds them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Reconciled {
    /// The armed stones whose trigger is there and fires, by the key they
    /// are armed under.
    pub fine: Vec<String>,
    /// The armed stones whose trigger is gone, switched off or ended, by
    /// key: they look armed here and run nowhere.
    pub lost: Vec<String>,
}

impl Armed {
    /// Armed at `now` with the steps and the mode the stone has.
    pub fn new(stone: &Stone, now: u64) -> Armed {
        Armed {
            steps: Armed::print(stone),
            last: now,
            fired: None,
            finished: None,
            failed: false,
            running: false,
            session: None,
            cast: None,
            why: String::new(),
            trigger: None,
        }
    }

    /// A cloud stone armed at `now`, run by the trigger with this id.
    pub fn cloud(stone: &Stone, now: u64, trigger: &str) -> Armed {
        Armed {
            trigger: Some(trigger.to_string()),
            ..Armed::new(stone, now)
        }
    }

    /// A cloud stone taken as armed at `now` by a trigger found in the
    /// cloud, for the `steps` it was being armed with when the answer to
    /// its create was lost. A stone that has changed since does not fit
    /// it, and is disarmed as any other.
    pub fn adopted(steps: u64, now: u64, trigger: &str) -> Armed {
        Armed {
            steps,
            last: now,
            fired: None,
            finished: None,
            failed: false,
            running: false,
            session: None,
            cast: None,
            why: String::new(),
            trigger: Some(trigger.to_string()),
        }
    }

    /// What Horadric's cloud triggers are named: this, then the stone's
    /// label. The name alone makes no schedule a project's own: every
    /// project of the account names its schedules so, see
    /// [`crate::cloud::ours`].
    pub const NAMED: &'static str = crate::cloud::PREFIX;

    /// The triggers to switch off after the armed errands went from
    /// `before` to `after`: each one a stone held that none holds now,
    /// because it was disarmed by hand or by a change to its steps. One
    /// armed again under a new trigger gives its old one.
    pub fn disarmed(
        before: &BTreeMap<String, Armed>,
        after: &BTreeMap<String, Armed>,
    ) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for id in before.values().filter_map(|a| a.trigger.as_ref()) {
            let held = after.values().any(|a| a.trigger.as_ref() == Some(id));
            if !held && !out.contains(id) {
                out.push(id.clone());
            }
        }
        out
    }

    /// Whether a trigger is a schedule of the project whose repository is
    /// `repo` that fires: Horadric's own for that repository, on a cron,
    /// switched on and not ended. A quest sent to the cloud is named the
    /// same way and fires once, and a schedule of another project of the
    /// account is named the same way too: neither is one.
    pub fn schedule(t: &Trigger, repo: &str) -> bool {
        t.enabled
            && t.ended.is_none()
            && matches!(t.when, Some(When::Cron(_)))
            && crate::cloud::ours(t, repo)
    }

    /// The ids of the schedules of the project whose repository is `repo`
    /// that fire and no armed stone holds: they run with nothing here that
    /// shows them. A trigger switched off that no stone holds is what a
    /// disarmed stone leaves behind, the cloud having no delete, and is
    /// passed over.
    pub fn unclaimed(
        armed: &BTreeMap<String, Armed>,
        triggers: &[Trigger],
        repo: &str,
    ) -> Vec<String> {
        triggers
            .iter()
            .filter(|t| Armed::schedule(t, repo))
            .filter(|t| !armed.values().any(|a| a.trigger.as_ref() == Some(&t.id)))
            .map(|t| t.id.clone())
            .collect()
    }

    /// Sets the armed cloud stones against the triggers the cloud lists,
    /// which must be the whole list, since one missing from it is taken
    /// for lost. Only an errand armed with a trigger is looked at, and by
    /// the trigger's id alone, never by its name.
    pub fn reconcile(armed: &BTreeMap<String, Armed>, triggers: &[Trigger]) -> Reconciled {
        let live = |t: &Trigger| t.enabled && t.ended.is_none();
        let mut out = Reconciled::default();
        for (key, id) in armed
            .iter()
            .filter_map(|(key, a)| Some((key, a.trigger.as_ref()?)))
        {
            match triggers.iter().find(|t| t.id == *id) {
                Some(t) if live(t) => out.fine.push(key.clone()),
                _ => out.lost.push(key.clone()),
            }
        }
        out
    }

    /// Whether it is armed for the steps and the mode the stone has now.
    pub fn fits(&self, stone: &Stone) -> bool {
        stone.runes().is_some() && self.steps == Armed::print(stone)
    }

    /// What arming keeps of a stone: its steps, and whether it bypasses
    /// prompts, so one turned to bypass after it was armed is not the one
    /// that was. One that does not is its steps' fingerprint alone, as
    /// arming was before modes. A cloud stone is its clock as well: the
    /// trigger holds the clock it was armed with, so one whose `"every"`
    /// changed, or that was moved to the cloud or back, is not the one
    /// that was either.
    fn print(stone: &Stone) -> u64 {
        let steps = super::fingerprint(stone.runes().unwrap_or_default());
        match &stone.errand {
            Some(e) if e.cloud() => {
                let clock = format!("{:?}", e.every);
                clock
                    .bytes()
                    .fold(steps.rotate_left(2) ^ 0x63_6c6f_7564, |h, b| {
                        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
                    })
            }
            Some(e) if e.bypass => steps.rotate_left(1) ^ 0x6279_7061_7373,
            _ => steps,
        }
    }

    /// What `{since}` is for its next cast: its last good finish, or, when
    /// none has finished well yet, when it was armed or last cast.
    pub fn since(&self) -> u64 {
        self.finished.unwrap_or(self.last)
    }
}

/// One of a project's armed errands as the clock looks at it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Clocked {
    pub label: String,
    pub errand: Errand,
    pub armed: Armed,
}

/// What the clock does with an errand now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tick {
    /// Cast it.
    Cast(String),
    /// It is due while the account is too near its limit: it is passed
    /// over until its next time, not held to run later.
    Skip(String),
    /// It ran past its `"for"`: stop it.
    Overdue(String),
}

/// What the clock does with one project's armed errands at `now`. One
/// runs at a time: while one does, the others wait, and it is stopped
/// once it runs past its `"for"`. One cast at an event is due from when
/// it last happened until it is cast or skipped, so an event while it
/// runs casts it once more after. Otherwise the one due longest is cast,
/// unless `full` says the account's fullest limit is at 90 % or more:
/// then every due one is skipped, or with `Full::Wait` they all stay due
/// and the one due longest is cast once the limit has reset. A cloud
/// stone is none of this clock's: the cloud casts it.
pub fn tick(errands: &[Clocked], now: u64, offset: i64, full: Option<Full>) -> Vec<Tick> {
    let errands: Vec<&Clocked> = errands.iter().filter(|e| !e.errand.cloud()).collect();
    let running: Vec<&Clocked> = errands.iter().copied().filter(|e| e.armed.running).collect();
    if !running.is_empty() {
        return running
            .into_iter()
            .filter(|e| now >= e.armed.last.saturating_add(e.errand.most))
            .map(|e| Tick::Overdue(e.label.clone()))
            .collect();
    }
    let mut due: Vec<(u64, &Clocked)> = errands
        .iter()
        .copied()
        .filter_map(|e| match e.errand.every {
            Every::On(_) => e.armed.fired.map(|at| (at, e)),
            every => Some((due(every, e.armed.last, offset), e)),
        })
        .filter(|(at, _)| *at <= now)
        .collect();
    due.sort_by_key(|(at, _)| *at);
    match full {
        None => {}
        Some(Full::Wait) => return Vec::new(),
        Some(Full::Skip) => {
            return due
                .into_iter()
                .map(|(_, e)| Tick::Skip(e.label.clone()))
                .collect();
        }
    }
    due.first()
        .map(|(_, e)| Tick::Cast(e.label.clone()))
        .into_iter()
        .collect()
}

/// How far an errand is toward its next cast, 0 just cast and 1 due, for
/// the ring round its stone. `next` is [`due`] from `last`.
pub fn toward(last: u64, next: u64, now: u64) -> f32 {
    if next <= last {
        return 1.0;
    }
    (now.saturating_sub(last) as f64 / (next - last) as f64).clamp(0.0, 1.0) as f32
}

/// What hovering an armed errand says of its casts: the last one and how
/// it ended, then the next, in the local time `offset` seconds ahead of
/// UTC.
pub fn cast_lines(armed: &Armed, every: Every, now: u64, offset: i64) -> Vec<String> {
    let last = match armed.cast {
        None => "Not cast yet".to_string(),
        Some(at) if armed.running => format!("Casting, begun {}", moment(at, now, offset)),
        Some(at) if armed.failed && !armed.why.is_empty() => {
            format!(
                "Last cast {}: failed, {}",
                moment(at, now, offset),
                armed.why
            )
        }
        Some(at) if armed.failed => format!("Last cast {}: failed", moment(at, now, offset)),
        Some(at) => format!("Last cast {}: ended well", moment(at, now, offset)),
    };
    let next = due(every, armed.last, offset);
    let next = if armed.running {
        "Next once this one ends".to_string()
    } else if let Every::On(_) = every {
        format!("Next {}", describe(every))
    } else if next <= now {
        "Next now".to_string()
    } else {
        format!("Next {}", moment(next, now, offset))
    };
    vec![last, next]
}

/// A moment near `now` in the fewest words: "at 14:05" today, "yesterday
/// at 14:05", "Sunday at 12:00" within the week, else "on 2026-10-01 at
/// 14:05".
fn moment(at: u64, now: u64, offset: i64) -> String {
    let local = at as i64 + offset;
    let (day, today) = (
        local.div_euclid(86_400),
        (now as i64 + offset).div_euclid(86_400),
    );
    let secs = local.rem_euclid(86_400);
    let time = format!("{:02}:{:02}", secs / 3600, secs % 3600 / 60);
    match day - today {
        0 => format!("at {time}"),
        -1 => format!("yesterday at {time}"),
        1 => format!("tomorrow at {time}"),
        2..=6 => {
            let mut name = DAYS[usize::from(weekday(day))].to_string();
            name[..1].make_ascii_uppercase();
            format!("{name} at {time}")
        }
        _ => {
            let date = crate::tasks::utc(day.max(0) as u64 * 86_400);
            format!("on {} at {time}", &date[..10])
        }
    }
}

/// What the human reads before arming an errand: what it is for, when it
/// runs and for how long at most, on what, and every step.
pub fn arm_text(stone: &Stone, on: &str) -> String {
    let mut out = String::new();
    if !stone.about.is_empty() {
        out.push_str(&stone.about);
        out.push_str("\n\n");
    }
    if let Some(e) = stone.errand.as_ref().filter(|e| e.cloud()) {
        out.push_str(&format!(
            "Runs {} in Claude's cloud without asking, whether this machine is on or not. \
             It works on GitHub's copy of the project and hands its work back as a branch. \
             Its time is kept in UTC, so it moves an hour when the clocks change.\n\n",
            describe(e.every)
        ));
    } else if let Some(e) = &stone.errand {
        let missed = match e.every {
            Every::On(_) => "",
            _ => " A cast it misses while Horadric is off runs once when it starts.",
        };
        out.push_str(&format!(
            "Runs {} without asking, stopped after {}.{missed}\n\n",
            describe(e.every),
            length(e.most)
        ));
        if e.bypass && !stone.sessionless() {
            out.push_str(
                "It skips every permission prompt: its session runs any command and edits any file without asking.\n\n",
            );
        }
    }
    out.push_str(&super::stone::ask_text(stone, on, false));
    out.push_str(match stone.cloud() {
        true => {
            "\n\nIf its steps or its schedule change it is disarmed, and its cloud schedule \
             switched off, until you arm it again."
        }
        false => "\n\nIf its steps or its mode change it is disarmed until you arm it again.",
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-10-05 00:00 UTC, a Monday.
    const MONDAY: u64 = 1_791_158_400;
    const HOUR: u64 = 3600;

    #[test]
    fn a_span_reads_seconds_minutes_and_hours() {
        assert_eq!(span("30m"), Ok(1800));
        assert_eq!(span("1h"), Ok(3600));
        assert_eq!(span("1h30m"), Ok(5400));
        assert_eq!(span(" 90S "), Ok(90));
        for bad in ["", "m", "30", "1x", "0m", "1.5h"] {
            assert!(span(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn every_reads_a_span_a_day_a_weekday_and_a_day_name() {
        assert_eq!(every("30m"), Ok(Every::Span(1800)));
        assert_eq!(every("1h"), Ok(Every::Span(3600)));
        assert_eq!(every("day 09:00"), Ok(Every::Day(540)));
        assert_eq!(every("Weekday 8:30"), Ok(Every::Weekday(510)));
        assert_eq!(every("sunday 12:00"), Ok(Every::Week(6, 720)));
        assert_eq!(every("Sundays 12:00"), Ok(Every::Week(6, 720)));
        assert_eq!(every("tue 07:05"), Ok(Every::Week(1, 425)));
        assert!(every("30s").unwrap_err().contains("once a minute"));
        assert!(every("someday 09:00").is_err());
        assert!(every("day 24:00").is_err());
        assert!(every("day 9").is_err());
        assert!(every("day 09:00 sharp").is_err());
    }

    #[test]
    fn a_span_is_due_that_long_after_the_last_cast() {
        assert_eq!(due(Every::Span(3600), 1000, 7200), 4600);
    }

    #[test]
    fn a_day_is_due_at_the_next_local_time_after_the_last_cast() {
        // Two hours ahead of UTC: 09:00 local is 07:00 UTC.
        let nine = MONDAY + 7 * HOUR;
        assert_eq!(due(Every::Day(540), MONDAY, 2 * HOUR as i64), nine);
        // Cast at nine, the next is tomorrow at nine.
        assert_eq!(
            due(Every::Day(540), nine, 2 * HOUR as i64),
            nine + 24 * HOUR
        );
        // Behind UTC the local day starts later.
        assert_eq!(
            due(Every::Day(540), MONDAY, -5 * HOUR as i64),
            MONDAY + 14 * HOUR
        );
    }

    #[test]
    fn a_weekday_skips_the_weekend_and_a_day_name_waits_for_its_day() {
        let friday_ten = MONDAY + 4 * 24 * HOUR + 10 * HOUR;
        let monday_next = MONDAY + 7 * 24 * HOUR + 8 * HOUR;
        assert_eq!(due(Every::Weekday(480), friday_ten, 0), monday_next);
        assert_eq!(
            due(Every::Week(6, 720), MONDAY, 0),
            MONDAY + 6 * 24 * HOUR + 12 * HOUR
        );
        let sunday_noon = MONDAY + 6 * 24 * HOUR + 12 * HOUR;
        assert_eq!(
            due(Every::Week(6, 720), sunday_noon, 0),
            sunday_noon + 7 * 24 * HOUR
        );
    }

    #[test]
    fn a_cast_missed_for_days_is_due_once_and_then_from_now() {
        let last = MONDAY + 9 * HOUR;
        let now = last + 3 * 24 * HOUR;
        let e = clocked("Nightly", Every::Day(540), last);
        assert_eq!(
            tick(std::slice::from_ref(&e), now, 0, None),
            [Tick::Cast("Nightly".into())]
        );
        // Cast now, it is due tomorrow at nine, not three more times.
        assert_eq!(due(Every::Day(540), now + 60, 0), now + 24 * HOUR);
    }

    fn clocked(label: &str, every: Every, last: u64) -> Clocked {
        Clocked {
            label: label.into(),
            errand: Errand {
                every,
                most: FOR_DEFAULT,
                bypass: false,
                cloud: false,
            },
            armed: Armed {
                steps: 0,
                last,
                fired: None,
                finished: None,
                failed: false,
                running: false,
                session: None,
                cast: None,
                why: String::new(),
                trigger: None,
            },
        }
    }

    #[test]
    fn one_runs_at_a_time_the_one_due_longest_first() {
        let a = clocked("A", Every::Span(600), 1000);
        let b = clocked("B", Every::Span(600), 500);
        let c = clocked("C", Every::Span(6000), 1000);
        assert_eq!(
            tick(&[a.clone(), b.clone(), c.clone()], 2000, 0, None),
            [Tick::Cast("B".into())]
        );
        assert_eq!(tick(&[a.clone(), c.clone()], 1500, 0, None), []);
        let mut running = b;
        running.armed.running = true;
        running.armed.last = 1900;
        assert_eq!(tick(&[a, running, c], 2000, 0, None), []);
    }

    #[test]
    fn near_the_limit_every_due_errand_is_skipped() {
        let a = clocked("A", Every::Span(600), 1000);
        let b = clocked("B", Every::Span(600), 500);
        let c = clocked("C", Every::Span(6000), 1000);
        assert_eq!(
            tick(&[a, b, c], 2000, 0, Some(Full::Skip)),
            [Tick::Skip("B".into()), Tick::Skip("A".into())]
        );
    }

    #[test]
    fn while_warriv_drives_a_due_errand_waits_out_the_hold() {
        let a = clocked("A", Every::Span(600), 1000);
        let b = clocked("B", Every::Span(600), 500);
        assert_eq!(tick(&[a.clone(), b.clone()], 2000, 0, Some(Full::Wait)), []);
        // Its clock did not move, so the reset finds it due at once.
        assert_eq!(tick(&[a, b], 2100, 0, None), [Tick::Cast("B".into())]);
    }

    #[test]
    fn a_cast_running_past_its_for_is_overdue() {
        let mut e = clocked("A", Every::Span(600), 1000);
        e.armed.running = true;
        assert_eq!(
            tick(std::slice::from_ref(&e), 1000 + FOR_DEFAULT - 1, 0, None),
            []
        );
        assert_eq!(
            tick(&[e], 1000 + FOR_DEFAULT, 0, Some(Full::Skip)),
            [Tick::Overdue("A".into())]
        );
    }

    #[test]
    fn on_reads_the_four_events_and_nothing_else() {
        assert_eq!(Event::parse("landed"), Ok(Event::Landed));
        assert_eq!(Event::parse(" Shipped "), Ok(Event::Shipped));
        assert_eq!(Event::parse("AWAY"), Ok(Event::Away));
        assert_eq!(Event::parse("back"), Ok(Event::Back));
        assert!(Event::parse("merged")
            .unwrap_err()
            .contains("landed, shipped"));
        let steps = [Rune::Say("Look".into())];
        let of = |v: &str| errand_of(&serde_json::from_str(v).unwrap(), &steps);
        let e = of(r#"{"on":"landed","for":"5m"}"#).unwrap().unwrap();
        assert_eq!(e.every, Every::On(Event::Landed));
        assert_eq!(e.most, 300);
        assert!(hears(&e, Event::Landed));
        assert!(!hears(&e, Event::Shipped));
        assert!(of(r#"{"on":"landed","every":"1h"}"#)
            .unwrap_err()
            .contains("not both"));
        assert!(of(r#"{"on":3}"#).is_err());
        assert!(of(r#"{"on":"sometimes"}"#).is_err());
    }

    #[test]
    fn an_event_errand_waits_for_its_event_and_goes_once() {
        let mut e = clocked("Post", Every::On(Event::Landed), 1000);
        // No clock makes it due, however long it waits.
        assert_eq!(tick(std::slice::from_ref(&e), u64::MAX - 1, 0, None), []);
        e.armed.fired = Some(5000);
        let span = clocked("Span", Every::Span(600), 1000);
        // Due since the event, so a clock errand due longer goes first.
        assert_eq!(
            tick(&[e.clone(), span], 5000, 0, None),
            [Tick::Cast("Span".into())]
        );
        assert_eq!(
            tick(std::slice::from_ref(&e), 5000, 0, None),
            [Tick::Cast("Post".into())]
        );
        assert_eq!(
            tick(std::slice::from_ref(&e), 5000, 0, Some(Full::Skip)),
            [Tick::Skip("Post".into())]
        );
        assert_eq!(tick(&[e], 5000, 0, Some(Full::Wait)), []);
    }

    #[test]
    fn a_schedule_reads_in_words() {
        assert_eq!(describe(Every::Span(3600)), "every 1h");
        assert_eq!(describe(Every::Span(5400)), "every 1h30m");
        assert_eq!(describe(Every::Day(540)), "every day at 09:00");
        assert_eq!(describe(Every::Weekday(510)), "every weekday at 08:30");
        assert_eq!(describe(Every::Week(6, 720)), "every Sunday at 12:00");
        assert_eq!(length(90), "1m30s");
        assert_eq!(describe(Every::On(Event::Landed)), "on each landing");
        assert_eq!(describe(Every::On(Event::Shipped)), "after each ship");
        assert_eq!(describe(Every::On(Event::Away)), "when you leave");
        assert_eq!(describe(Every::On(Event::Back)), "when you come back");
    }

    fn stone(steps: Vec<Rune>, bypass: bool) -> Stone {
        Stone {
            label: "Errand".into(),
            steps: Ok(steps),
            source: super::super::Source::Project,
            about: String::new(),
            errand: Some(Errand {
                every: Every::Span(3600),
                most: FOR_DEFAULT,
                bypass,
                cloud: false,
            }),
        }
    }

    #[test]
    fn arming_follows_the_steps_and_the_mode() {
        let clean = || Rune::Run {
            command: "cargo clean".into(),
            show: false,
        };
        let armed = Armed::new(&stone(vec![clean()], false), 10);
        assert!(armed.fits(&stone(vec![clean()], false)));
        // Armed before modes, a stone keeps its arming.
        assert_eq!(armed.steps, super::super::fingerprint(&[clean()]));
        let doc = Rune::Run {
            command: "cargo clean --doc".into(),
            show: false,
        };
        assert!(!armed.fits(&stone(vec![doc], false)));
        // Turned to bypass after arming, it is not what was armed.
        assert!(!armed.fits(&stone(vec![clean()], true)));
        let bypassing = Armed::new(&stone(vec![clean()], true), 10);
        assert!(bypassing.fits(&stone(vec![clean()], true)));
        assert!(!bypassing.fits(&stone(vec![clean()], false)));
    }

    #[test]
    fn a_mode_reads_bypass_or_nothing() {
        let steps = [Rune::Say("Look".into())];
        let of = |v: &str| errand_of(&serde_json::from_str(v).unwrap(), &steps);
        assert!(!of(r#"{"every":"1h"}"#).unwrap().unwrap().bypass);
        assert!(
            of(r#"{"every":"1h","mode":"bypass"}"#)
                .unwrap()
                .unwrap()
                .bypass
        );
        assert!(of(r#"{"every":"1h","mode":"auto"}"#)
            .unwrap_err()
            .contains("bypass"));
    }

    #[test]
    fn arming_an_event_errand_says_when_without_a_missed_cast() {
        let mut s = stone(vec![Rune::Say("Post it".into())], false);
        s.errand.as_mut().unwrap().every = Every::On(Event::Shipped);
        let text = arm_text(&s, "x");
        assert!(
            text.starts_with("Runs after each ship without asking, stopped after 30m.\n"),
            "{text}"
        );
        assert!(!text.contains("misses"));
    }

    #[test]
    fn arming_a_bypassing_session_errand_says_so() {
        let say = vec![Rune::Say("Look".into())];
        let skips = "skips every permission prompt";
        assert!(arm_text(&stone(say.clone(), true), "x").contains(skips));
        assert!(!arm_text(&stone(say, false), "x").contains(skips));
    }

    fn cloud_stone(steps: Vec<Rune>, every: Every) -> Stone {
        let mut s = stone(steps, false);
        s.errand = Some(Errand {
            every,
            most: FOR_DEFAULT,
            bypass: false,
            cloud: true,
        });
        s
    }

    #[test]
    fn a_stone_reads_cloud_and_a_cloud_stone_wants_a_clock_alone() {
        let steps = [Rune::Say("Look".into())];
        let of = |v: &str| errand_of(&serde_json::from_str(v).unwrap(), &steps);
        let e = of(r#"{"every":"day 09:00","cloud":true}"#).unwrap().unwrap();
        assert!(e.cloud());
        // Not a mark in another field: it reads as any errand's does.
        assert_eq!(e.most, FOR_DEFAULT);
        assert_eq!(e.every, Every::Day(540));
        assert!(!e.bypass);
        // Left out or false, it is cast here as it always was.
        assert!(!of(r#"{"every":"day 09:00"}"#).unwrap().unwrap().cloud());
        let here = of(r#"{"every":"1h","cloud":false,"for":"5m"}"#).unwrap().unwrap();
        assert!(!here.cloud());
        assert_eq!(here.most, 300);
        assert_eq!(of(r#"{"cloud":false}"#), Ok(None));
        assert!(of(r#"{"on":"landed","cloud":true}"#)
            .unwrap_err()
            .contains("not \"on\""));
        assert!(of(r#"{"cloud":true}"#).unwrap_err().contains("\"every\""));
        assert!(of(r#"{"every":"1h","cloud":"yes"}"#)
            .unwrap_err()
            .contains("\"cloud\" is true"));
        assert!(of(r#"{"every":"1h","cloud":true,"for":"5m"}"#).is_err());
        assert!(of(r#"{"every":"1h","cloud":true,"mode":"bypass"}"#).is_err());
        let merge = [Rune::Merge];
        assert!(errand_of(
            &serde_json::from_str(r#"{"every":"1h","cloud":true}"#).unwrap(),
            &merge
        )
        .is_err());
    }

    #[test]
    fn the_clock_here_never_casts_a_cloud_stone() {
        let mut cloud = clocked("Cloud", Every::Span(3600), 500);
        cloud.errand.cloud = true;
        let here = clocked("Here", Every::Span(3600), 1000);
        assert_eq!(tick(std::slice::from_ref(&cloud), u64::MAX - 1, 0, None), []);
        assert_eq!(
            tick(std::slice::from_ref(&cloud), 9000, 0, Some(Full::Skip)),
            []
        );
        // Due longer than the one cast here, and still passed over.
        assert_eq!(
            tick(&[cloud.clone(), here.clone()], 9000, 0, None),
            [Tick::Cast("Here".into())]
        );
        // Marked running by a state file gone wrong, it neither holds the
        // others back nor is stopped as one that ran too long.
        cloud.armed.running = true;
        assert_eq!(
            tick(&[cloud, here], 9000, 0, None),
            [Tick::Cast("Here".into())]
        );
    }

    #[test]
    fn a_cloud_stone_is_armed_for_its_steps_its_clock_and_the_cloud() {
        let say = || vec![Rune::Say("Check the dependencies".into())];
        let daily = Every::Day(540);
        let armed = Armed::cloud(&cloud_stone(say(), daily), 10, "trig_01");
        assert_eq!(armed.trigger.as_deref(), Some("trig_01"));
        assert_eq!(armed.last, 10);
        assert!(armed.fits(&cloud_stone(say(), daily)));
        let other = vec![Rune::Say("Check the licences".into())];
        assert!(!armed.fits(&cloud_stone(other, daily)));
        // The trigger holds the clock it was made with.
        assert!(!armed.fits(&cloud_stone(say(), Every::Day(600))));
        // Moved back to this machine, or to the cloud after arming.
        let mut here = cloud_stone(say(), daily);
        here.errand.as_mut().unwrap().cloud = false;
        assert!(!armed.fits(&here));
        assert!(!Armed::new(&here, 10).fits(&cloud_stone(say(), daily)));
        // One cast here is still armed for any clock, as before.
        let mut later = here.clone();
        later.errand.as_mut().unwrap().every = Every::Day(600);
        assert!(Armed::new(&here, 10).fits(&later));
    }

    #[test]
    fn an_old_state_file_reads_and_a_trigger_is_kept_only_where_there_is_one() {
        let old: Armed = serde_json::from_str(r#"{"steps":7,"last":1000,"running":true}"#).unwrap();
        assert_eq!(old.trigger, None);
        assert!(old.running);
        assert!(!serde_json::to_string(&old).unwrap().contains("trigger"));
        let mut cloud = old.clone();
        cloud.trigger = Some("trig_01".into());
        let text = serde_json::to_string(&cloud).unwrap();
        assert!(text.contains(r#""trigger":"trig_01""#), "{text}");
        assert_eq!(serde_json::from_str::<Armed>(&text).unwrap(), cloud);
    }

    fn held(list: &[(&str, Option<&str>)]) -> BTreeMap<String, Armed> {
        list.iter()
            .map(|(key, trigger)| {
                let mut a = clocked(key, Every::Day(540), 1000).armed;
                a.trigger = trigger.map(str::to_string);
                (key.to_string(), a)
            })
            .collect()
    }

    #[test]
    fn a_disarmed_cloud_stone_gives_its_trigger_to_switch_off() {
        let before = held(&[
            ("p\nDaily", Some("trig_1")),
            ("p\nWeekly", Some("trig_2")),
            ("p\nHere", None),
            ("q\nDaily", Some("trig_3")),
        ]);
        assert_eq!(Armed::disarmed(&before, &before), Vec::<String>::new());
        // One disarmed, one armed again under a new trigger, one cast here
        // disarmed, which has nothing in the cloud.
        let after = held(&[("p\nWeekly", Some("trig_9")), ("q\nDaily", Some("trig_3"))]);
        assert_eq!(Armed::disarmed(&before, &after), ["trig_1", "trig_2"]);
        assert_eq!(
            Armed::disarmed(&before, &BTreeMap::new()),
            ["trig_1", "trig_2", "trig_3"]
        );
        // Arming switches nothing off.
        assert_eq!(Armed::disarmed(&after, &before), ["trig_9"]);
        assert_eq!(
            Armed::disarmed(&BTreeMap::new(), &before),
            Vec::<String>::new()
        );
    }

    const WIDGETS: &str = "https://github.com/acme/widgets";

    fn trigger(id: &str, name: &str, cron: bool, enabled: bool) -> Trigger {
        Trigger {
            id: id.into(),
            name: name.into(),
            when: Some(match cron {
                true => When::Cron("0 8 * * *".into()),
                false => When::Once(MONDAY),
            }),
            enabled,
            ended: None,
            last_fired: None,
            next_run: None,
            created: None,
            repo: Some(WIDGETS.into()),
            model: None,
            prompt: None,
            environment: None,
        }
    }

    #[test]
    fn armed_cloud_stones_are_set_against_the_clouds_triggers() {
        let armed = held(&[
            ("p\nDaily", Some("trig_1")),
            ("p\nGone", Some("trig_2")),
            ("p\nHere", None),
            ("p\nOff", Some("trig_3")),
            ("p\nOver", Some("trig_4")),
        ]);
        let mut ended = trigger("trig_4", "horadric: Over", true, true);
        ended.ended = Some("expired".into());
        let triggers = [
            trigger("trig_1", "horadric: Daily", true, true),
            trigger("trig_3", "horadric: Off", true, false),
            ended,
            // Disarmed long ago, which the cloud keeps for good.
            trigger("trig_5", "horadric: Old", true, false),
            trigger("trig_6", "horadric: Stray", true, true),
            // A quest out in the cloud, and the human's own schedule.
            trigger("trig_7", "horadric: Fix the login redirect", false, true),
            trigger("trig_8", "Widgets build check", true, true),
        ];
        assert_eq!(
            Armed::reconcile(&armed, &triggers),
            Reconciled {
                fine: vec!["p\nDaily".into()],
                lost: vec!["p\nGone".into(), "p\nOff".into(), "p\nOver".into()],
            }
        );
        assert_eq!(
            Armed::reconcile(&BTreeMap::new(), &[]),
            Reconciled::default()
        );
        // What fires with no stone: not one switched off or ended, not a
        // quest, not the human's own schedule.
        assert_eq!(Armed::unclaimed(&armed, &triggers, WIDGETS), ["trig_6"]);
        assert_eq!(
            Armed::unclaimed(&BTreeMap::new(), &triggers, "git@github.com:Acme/Widgets.git"),
            ["trig_1", "trig_6"]
        );
    }

    #[test]
    fn a_schedule_of_another_project_is_never_this_projects() {
        // Two projects of one account, each with a stone named Daily.
        let mut theirs = trigger("trig_2", "horadric: Daily", true, true);
        theirs.repo = Some("https://github.com/acme/gadgets".into());
        // One that names no repository is nobody's.
        let mut nowhere = trigger("trig_3", "horadric: Daily", true, true);
        nowhere.repo = None;
        let triggers = [
            trigger("trig_1", "horadric: Daily", true, true),
            theirs,
            nowhere,
        ];
        let none = BTreeMap::new();
        assert_eq!(Armed::unclaimed(&none, &triggers, WIDGETS), ["trig_1"]);
        assert_eq!(
            Armed::unclaimed(&none, &triggers, "https://github.com/acme/gadgets"),
            ["trig_2"]
        );
        assert!(Armed::unclaimed(&none, &triggers, "https://github.com/acme/other").is_empty());
        assert!(Armed::unclaimed(&none, &triggers, "").is_empty());
        assert!(Armed::schedule(&triggers[0], WIDGETS));
        assert!(!Armed::schedule(&triggers[1], WIDGETS));
        assert!(!Armed::schedule(&triggers[2], WIDGETS));
    }

    #[test]
    fn a_stone_adopted_from_the_cloud_is_armed_for_the_steps_it_was_made_with() {
        let say = || vec![Rune::Say("Check the dependencies".into())];
        let stone = cloud_stone(say(), Every::Day(540));
        let made = Armed::cloud(&stone, 10, "trig_01");
        let adopted = Armed::adopted(made.steps, 500, "trig_01");
        assert_eq!(adopted.trigger.as_deref(), Some("trig_01"));
        assert_eq!(adopted.last, 500);
        assert!(adopted.fits(&stone));
        // Changed while the answer was lost: not the stone that was armed.
        assert!(!adopted.fits(&cloud_stone(say(), Every::Day(600))));
    }

    #[test]
    fn arming_a_cloud_stone_says_where_it_runs_and_what_disarms_it() {
        let s = cloud_stone(vec![Rune::Say("Check it".into())], Every::Day(540));
        let text = arm_text(&s, "the project x");
        assert!(
            text.starts_with("Runs every day at 09:00 in Claude's cloud without asking,"),
            "{text}"
        );
        assert!(text.contains("On the project x:\n1. say \"Check it\""));
        assert!(text.contains("its cloud schedule switched off"));
        assert!(!text.contains("stopped after"));
    }

    #[test]
    fn an_errand_session_is_known_by_its_id() {
        assert!(is_errand("errand"));
        assert!(is_errand("errand-51234"));
        assert!(!is_errand("errands-1"));
        assert!(!is_errand("fix-errand-1"));
        assert!(!is_errand("errand-for-the-mail-1200"));
    }

    #[test]
    fn since_is_put_in_every_step_that_has_it() {
        let runes = [
            Rune::Say("Read mail since {since}.".into()),
            Rune::Run {
                command: "log --since {since}".into(),
                show: true,
            },
            Rune::Keys("{Enter}".into()),
        ];
        assert_eq!(
            since(&runes, MONDAY + 9 * HOUR),
            [
                Rune::Say("Read mail since 2026-10-05T09:00Z.".into()),
                Rune::Run {
                    command: "log --since 2026-10-05T09:00Z".into(),
                    show: true,
                },
                Rune::Keys("{Enter}".into()),
            ]
        );
    }

    #[test]
    fn since_is_the_last_good_finish_or_the_last_start() {
        let mut a = clocked("A", Every::Span(600), 1000).armed;
        assert_eq!(a.since(), 1000);
        a.finished = Some(900);
        a.last = 2000;
        assert_eq!(a.since(), 900);
    }

    #[test]
    fn the_ring_fills_from_the_last_cast_to_the_next() {
        assert_eq!(toward(1000, 2000, 1000), 0.0);
        assert_eq!(toward(1000, 2000, 1500), 0.5);
        assert_eq!(toward(1000, 2000, 9000), 1.0);
        assert_eq!(toward(1000, 2000, 10), 0.0);
        assert_eq!(toward(1000, 1000, 1000), 1.0);
    }

    #[test]
    fn hovering_says_the_last_cast_how_it_ended_and_the_next() {
        let now = MONDAY + 10 * HOUR;
        let mut a = clocked("A", Every::Span(HOUR), now - 20 * 60).armed;
        let lines = |a: &Armed| cast_lines(a, Every::Span(HOUR), now, 0);
        assert_eq!(lines(&a), ["Not cast yet", "Next at 10:40"]);
        a.cast = Some(now - 20 * 60);
        assert_eq!(
            lines(&a),
            ["Last cast at 09:40: ended well", "Next at 10:40"]
        );
        a.failed = true;
        a.why = "it ran past 30m".into();
        assert_eq!(lines(&a)[0], "Last cast at 09:40: failed, it ran past 30m");
        a.running = true;
        assert_eq!(
            lines(&a),
            ["Casting, begun at 09:40", "Next once this one ends"]
        );
        a.running = false;
        a.last = now - 2 * HOUR;
        assert_eq!(lines(&a)[1], "Next now");
        assert_eq!(
            cast_lines(&a, Every::On(Event::Landed), now, 0)[1],
            "Next on each landing"
        );
    }

    #[test]
    fn a_moment_reads_as_today_a_near_day_or_a_date() {
        let now = MONDAY + 10 * HOUR;
        assert_eq!(moment(now + HOUR, now, 0), "at 11:00");
        // Two hours ahead, 23:00 UTC is already tomorrow.
        assert_eq!(
            moment(now + 13 * HOUR, now, 2 * HOUR as i64),
            "tomorrow at 01:00"
        );
        assert_eq!(moment(now - 24 * HOUR, now, 0), "yesterday at 10:00");
        assert_eq!(
            moment(MONDAY + 6 * 24 * HOUR + 12 * HOUR, now, 0),
            "Sunday at 12:00"
        );
        assert_eq!(
            moment(MONDAY + 9 * 24 * HOUR, now, 0),
            "on 2026-10-14 at 00:00"
        );
    }
}
