//! The app's side of errands: stones with `"every"`, cast on a clock once
//! the human has armed them, and with `"on"`, cast at an event. When each
//! is due, which one goes and when one has run too long is
//! `horadric_core::runeword::tick`, pure and tested; this reads the clock,
//! hears the events, casts, stops and tells.
//!
//! An errand of only `run` steps is cast sessionless as any such stone.
//! One with steps that need a session starts a fresh session of its own,
//! named after the stone, in the project's main tree, has its steps cast
//! on it turn by turn, and is closed after the last.

use std::collections::BTreeSet;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};

use horadric_core::chronicle::{self, Happened, WakeEnd};
use horadric_core::runeword::{self, Armed, Clocked, Event, Rune, Runeword, Step, Stone, Tick};
use horadric_core::{ship, warriv};

use super::cast_key;
use super::cloud_stones::Ask;
use crate::app::{self, unix_now, App, SessionSpec};
use crate::dialog::{Dialog, Tone};
use crate::quests::{Runner as _, Warriv as _};
use crate::store;
use crate::toast::Kind;
use crate::window::project_name;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// How often, in seconds, the tome is painted again so its errands' rings
/// move on.
const RING_EVERY: u64 = 5;

/// How often, in seconds, a cast of only commands that went well and said
/// nothing is told to the chronicle.
const QUIET_EVERY: u64 = 3600;

/// How long after a start from a reload the app watches `reload.log` for
/// whether the new build came up, which the old one writes once it has.
const SHIP_WATCH: u64 = 120;

/// Whether the clock casts this stone: it says `"every"` or `"on"`.
pub(in crate::app) fn clocked(stone: &Stone) -> bool {
    stone.errand.is_some()
}

impl App {
    /// The errand of this label in the project with this key, as armed,
    /// when it is armed for the steps it has now. A cloud stone is armed
    /// only with the trigger that runs it: without one nothing would.
    pub(in crate::app) fn armed(&self, key: &str, stone: &Stone) -> Option<&Armed> {
        self.tome
            .errands
            .get(&cast_key(key, &stone.label))
            .filter(|a| a.fits(stone) && (!stone.cloud() || a.trigger.is_some()))
    }

    /// Whether the errand of this label is being cast now.
    pub(in crate::app) fn errand_running(&self, key: &str, label: &str) -> bool {
        self.tome
            .errands
            .get(&cast_key(key, label))
            .is_some_and(|a| a.running)
    }

    /// The project key and the label of the errand whose running cast has
    /// the session `id`.
    pub(in crate::app) fn errand_of_session(&self, id: &str) -> Option<(String, String)> {
        self.tome
            .errands
            .iter()
            .find(|(_, a)| a.running && a.session.as_deref() == Some(id))
            .and_then(|(ck, _)| ck.split_once('\n'))
            .map(|(key, label)| (key.to_string(), label.to_string()))
    }

    /// Whether the session `id` is an errand's whose stone says `"mode":
    /// "bypass"`, which the human saw when arming it.
    pub(in crate::app) fn errand_bypasses(&self, id: &str) -> bool {
        self.errand_of_session(id).is_some_and(|(key, label)| {
            self.stone(&key, &label)
                .is_some_and(|s| s.errand.is_some_and(|e| e.bypass))
        })
    }

    /// Whether the session a running errand cast on is still there and
    /// still casting it.
    fn session_casts(&self, id: &str, label: &str) -> bool {
        self.shared.registry.lock().is_ok_and(|r| {
            r.get(id)
                .and_then(|s| s.runeword.as_ref())
                .is_some_and(|w| w.name == label)
        })
    }

    /// The event errands with `"on"` are cast at happened, in the project
    /// with this key, or with None in every project. Each armed one that
    /// hears it is due from now until it is cast. A landing reads the
    /// shipping rails too, where Warriv drives.
    pub(in crate::app) fn errand_event(&mut self, key: Option<&str>, event: Event) {
        if let (Event::Landed, Some(k)) = (event, key) {
            if self.drives.contains_key(k) {
                self.ship_rails(k);
            }
        }
        let now = unix_now();
        let armed: Vec<String> = self
            .tome
            .errands
            .keys()
            .filter(|ck| key.is_none_or(|k| ck.split_once('\n').is_some_and(|(p, _)| p == k)))
            .cloned()
            .collect();
        let mut heard = false;
        for ck in armed {
            let Some((project, label)) = ck.split_once('\n') else {
                continue;
            };
            let Some(stone) = self.stone(project, label) else {
                continue;
            };
            if !stone
                .errand
                .as_ref()
                .is_some_and(|e| runeword::hears(e, event))
            {
                continue;
            }
            if let Some(a) = self.tome.errands.get_mut(&ck).filter(|a| a.fits(&stone)) {
                a.fired.get_or_insert(now);
                heard = true;
            }
        }
        if heard {
            self.save();
        }
    }

    /// Hears the events no other part of the app tells: the human leaving
    /// and coming back, and, after a start from a reload, whether it
    /// shipped a project.
    fn hear_events(&mut self, now: u64) {
        let away = self.away.since().is_some();
        if away != self.tome.away {
            self.tome.away = away;
            self.errand_event(None, if away { Event::Away } else { Event::Back });
        }
        let Some(from) = self.tome.ship_watch else {
            return;
        };
        let log = store::dir()
            .and_then(|d| std::fs::read_to_string(d.join("reload.log")).ok())
            .unwrap_or_default();
        match ship::came_up(&log) {
            None if now < from.saturating_add(SHIP_WATCH) => {}
            Some(true) => {
                self.tome.ship_watch = None;
                let keys: BTreeSet<String> = self
                    .tome
                    .errands
                    .keys()
                    .filter_map(|k| k.split_once('\n').map(|(key, _)| key.to_string()))
                    .filter(|key| ship::shipped(key, &log))
                    .collect();
                for key in keys {
                    self.errand_event(Some(&key), Event::Shipped);
                }
            }
            _ => self.tome.ship_watch = None,
        }
    }

    /// Once a second: hears the events errands wait for, disarms the
    /// errands whose steps changed, then per project casts the one that
    /// is due, skips the due ones while the account is near its limit, and
    /// stops one that ran too long.
    pub(in crate::app) fn tick_errands(&mut self) {
        if self.frozen || self.reload.is_some() {
            return;
        }
        let now = unix_now();
        self.hear_events(now);
        // Before the armed errands are looked at: a stone the cloud has
        // just taken is armed here, and may be the first.
        self.cloud_tick();
        if self.tome.errands.is_empty() {
            return;
        }
        let before = self.cloud_before();
        let offset = crate::questlog::utc_offset(now);
        let too_full = self.too_full(now).is_some();
        let keys: BTreeSet<String> = self
            .tome
            .errands
            .keys()
            .filter_map(|k| k.split_once('\n').map(|(key, _)| key.to_string()))
            .collect();
        // An agent that quit mid cast sends no hook to say so, so its
        // runeword would wait until the cast ran past its `"for"`.
        let quit: Vec<String> = self
            .tome
            .errands
            .values()
            .filter_map(|a| a.session.clone().filter(|_| a.running))
            .filter(|id| {
                let chat_ended = self.folios.contains_key(id) && !crate::folio::running(id);
                chat_ended
                    || self
                        .consoles
                        .get(id)
                        .is_some_and(|c| c.exit_code().is_some())
            })
            .collect();
        for id in quit {
            self.stop_runeword(&id);
            self.errand_session_ended(&id, Some("its agent quit"));
        }
        let mut changed = false;
        for key in keys {
            // One read for the stones and for how their files read: a
            // stone missing from a file that is not there, or is half
            // written, is not a stone taken away.
            let (stones, files) = self.stones_read(&key);
            changed |= self.cloud_watch(&key, &stones, files, now);
            let casting = self.project_runewords(&key);
            let mut clock = Vec::new();
            for stone in stones.iter().filter(|s| clocked(s)) {
                let ck = cast_key(&key, &stone.label);
                let Some(armed) = self.tome.errands.get_mut(&ck) else {
                    continue;
                };
                if !armed.fits(stone) {
                    // One the cloud runs is disarmed by `cloud_watch`,
                    // once the change has settled: switching its schedule
                    // off cannot be taken back, and the cloud runs the
                    // steps it was armed with whatever the file says.
                    if armed.trigger.is_none() {
                        self.tome.errands.remove(&ck);
                        changed = true;
                    }
                    continue;
                }
                // Stopped by hand, or lost with the app: it is not running.
                let still = match armed.session.clone() {
                    Some(id) => self.session_casts(&id, &stone.label),
                    None => casting.iter().any(|w| w.name == stone.label),
                };
                let armed = self.tome.errands.get_mut(&ck).expect("armed");
                let mut lost = None;
                if armed.running && !still {
                    lost = Some(armed.clone());
                    armed.running = false;
                    armed.session = None;
                    changed = true;
                }
                clock.push(Clocked {
                    label: stone.label.clone(),
                    errand: stone.errand.clone().expect("clocked"),
                    armed: armed.clone(),
                });
                if let Some(was) = lost {
                    self.chronicle_end(&key, &stone.label, &was, WakeEnd::CutShort, "");
                }
            }
            let full = too_full.then(|| warriv::when_full(self.drives.contains_key(&key)));
            for t in runeword::tick(&clock, now, offset, full) {
                changed = true;
                match t {
                    Tick::Cast(label) => self.cast_errand(&key, &label, now),
                    Tick::Skip(label) => {
                        if let Some(a) = self.tome.errands.get_mut(&cast_key(&key, &label)) {
                            a.last = now;
                            a.fired = None;
                        }
                        eprintln!(
                            "horadric: errand {label} skipped, the account is near its limit"
                        );
                    }
                    Tick::Overdue(label) => self.overdue(&key, &label),
                }
            }
        }
        // A cloud stone disarmed above, by a change to its steps or its
        // clock or because it is gone, has its schedule switched off.
        self.cloud_disarmed(before);
        if changed {
            self.save();
            self.redraw_tiles();
        } else if now.is_multiple_of(RING_EVERY) {
            // The rings fill with time alone, which nothing else repaints.
            let keys: BTreeSet<&str> = self
                .tome
                .errands
                .keys()
                .filter_map(|k| k.split_once('\n').map(|(key, _)| key))
                .collect();
            for c in self
                .clusters
                .iter()
                .filter(|c| keys.contains(c.key.as_str()))
            {
                c.invalidate();
            }
        }
    }

    fn cast_errand(&mut self, key: &str, label: &str, now: u64) {
        let Some(runes) = self
            .stones_of(key)
            .into_iter()
            .find(|s| s.label == label)
            .and_then(|s| s.steps.ok())
        else {
            return;
        };
        let Some(a) = self.tome.errands.get_mut(&cast_key(key, label)) else {
            return;
        };
        let runes = runeword::since(&runes, a.since());
        a.last = now;
        a.cast = Some(now);
        a.fired = None;
        a.running = true;
        a.session = None;
        // One of only commands is told to the chronicle once it ends, so
        // one that went well and said nothing can be left out.
        if runeword::sessionless(&runes) {
            return self.cast_on_project(key, label, runes);
        }
        let started = self.start_errand(key, label, runes);
        let wake = self
            .tome
            .errands
            .get(&cast_key(key, label))
            .and_then(|a| a.session.clone())
            .unwrap_or_else(|| label.to_string());
        self.chronicle_cast(key, &wake, label, now);
        if let Err(e) = started {
            let why = format!("its session could not start: {e}");
            self.errand_ended(key, label, Some(&why));
        }
    }

    /// The chronicle's line for a cast that began at `at`, which puts it
    /// on Warriv's lane in the quest log.
    fn chronicle_cast(&self, key: &str, wake: &str, label: &str, at: u64) {
        store::chronicle(&chronicle::Record {
            at,
            project: key.to_string(),
            quest: String::new(),
            title: String::new(),
            what: Happened::ErrandCast {
                wake: wake.to_string(),
                label: label.to_string(),
            },
        });
    }

    /// The chronicle's lines for the cast `armed` had going, as it was
    /// before it ended: its end, with its conversation while the session
    /// is still known. One of only commands has its start told here too,
    /// and when it went well, which is all a quiet one does, only once an
    /// hour, so one cast each minute does not grow the chronicle by a line
    /// a minute for good.
    fn chronicle_end(&mut self, key: &str, label: &str, armed: &Armed, end: WakeEnd, why: &str) {
        let wake = match &armed.session {
            Some(id) => id.clone(),
            None => {
                let now = unix_now();
                let ck = cast_key(key, label);
                if end == WakeEnd::Settled {
                    let told = self.tome.quiet.get(&ck).copied().unwrap_or(0);
                    if now < told.saturating_add(QUIET_EVERY) {
                        return;
                    }
                    self.tome.quiet.insert(ck, now);
                }
                let at = armed.cast.unwrap_or(armed.last);
                self.chronicle_cast(key, label, label, at);
                label.to_string()
            }
        };
        let wake = wake.as_str();
        let conversation = self
            .shared
            .registry
            .lock()
            .ok()
            .and_then(|r| r.get(wake)?.claude_session_id.clone())
            .unwrap_or_default();
        store::chronicle(&chronicle::Record {
            at: unix_now(),
            project: key.to_string(),
            quest: String::new(),
            title: String::new(),
            what: Happened::ErrandEnded {
                wake: wake.to_string(),
                conversation,
                end,
                why: why.to_string(),
            },
        });
    }

    /// A fresh session for an errand's cast, in the project's main tree,
    /// given its steps. A first step that is said goes in as the session's
    /// first prompt, so nothing is typed into an agent still starting.
    fn start_errand(&mut self, key: &str, label: &str, runes: Vec<Rune>) -> Result<(), String> {
        let dir = self.project_dir(key).ok_or("the project has no folder")?;
        let id = self.unique_id(runeword::ERRAND_ID);
        // Known as the errand's before it starts, since its flags and its
        // prompt are read from the errand as it launches.
        if let Some(a) = self.tome.errands.get_mut(&cast_key(key, label)) {
            a.session = Some(id.clone());
        }
        self.launch_cast(&id, dir, label, runes)
    }

    /// Starts the session `id` in `dir`, named `label`, casting `runes`
    /// on it. A first step that is said goes in as the session's first
    /// prompt, so nothing is typed into an agent still starting.
    pub(in crate::app) fn launch_cast(
        &mut self,
        id: &str,
        dir: std::path::PathBuf,
        label: &str,
        runes: Vec<Rune>,
    ) -> Result<(), String> {
        // Keys only a terminal takes, an arrow or a Tab, keep it one.
        let chat = self.chat_sessions && !runeword::needs_terminal(&runes);
        let mut word = Runeword::new(label, runes);
        let mut prompt = None;
        if let Some(Rune::Say(first)) = word.runes.first() {
            prompt = Some(first.clone());
            word.step = Step::Told {
                at: std::time::SystemTime::now(),
                heard: None,
            };
        }
        let spec = SessionSpec {
            id: Some(id.to_string()),
            name: Some(label.to_string()),
            prompt,
            quiet: true,
            ..SessionSpec::new(dir, chat)
        };
        self.start_session(spec)?;
        self.set_runeword(id, Some(word));
        Ok(())
    }

    /// The runeword on an errand's session ended, well with `failed`
    /// None. Its session closes once every step is cast, and stays when
    /// one stopped it, so the human can read why. False when the session
    /// is no errand's.
    pub(in crate::app) fn errand_session_ended(&mut self, id: &str, failed: Option<&str>) -> bool {
        let Some((key, label)) = self.errand_of_session(id) else {
            return false;
        };
        // Told first, while the session still names its conversation.
        let told = self.errand_ended(&key, &label, failed);
        if failed.is_none() {
            self.end(id);
        }
        told
    }

    /// Stops an errand that ran past its `"for"`, the command it is
    /// running with it, and tells it as a failure.
    fn overdue(&mut self, key: &str, label: &str) {
        self.halt_errand(key, label);
        let most = self
            .stones_of(key)
            .into_iter()
            .find(|s| s.label == label)
            .and_then(|s| s.errand)
            .map_or(runeword::FOR_DEFAULT, |e| e.most);
        let why = format!("it ran past {}", runeword::length(most));
        self.errand_ended(key, label, Some(&why));
    }

    /// The stop key: every errand the clock cast in this project stops
    /// now, with its command's tree. Not a failure, and still armed, so
    /// it goes again at its next time.
    pub(in crate::app) fn halt_errands(&mut self, key: &str) {
        let running: Vec<String> = self
            .tome
            .errands
            .iter()
            .filter(|(_, a)| a.running)
            .filter_map(|(k, _)| k.split_once('\n'))
            .filter(|(project, _)| *project == key)
            .map(|(_, label)| label.to_string())
            .collect();
        for label in running {
            if let Some(was) = self.tome.errands.get(&cast_key(key, &label)).cloned() {
                self.chronicle_end(key, &label, &was, WakeEnd::CutShort, "");
            }
            self.halt_errand(key, &label);
            if let Some(a) = self.tome.errands.get_mut(&cast_key(key, &label)) {
                a.running = false;
                a.session = None;
            }
        }
    }

    /// Stops the errand of this label: its session, or the command it is
    /// running on its project.
    fn halt_errand(&mut self, key: &str, label: &str) {
        let session = self
            .tome
            .errands
            .get(&cast_key(key, label))
            .and_then(|a| a.session.clone());
        if let Some(id) = session {
            self.stop_runeword(&id);
            self.end(&id);
        }
        let word = self
            .tome
            .projects
            .iter()
            .find(|p| p.project == key && p.word.name == label)
            .map(|p| p.word.clone());
        if let Some(Step::Running { file, pane }) = word.as_ref().map(|w| &w.step) {
            if let Some(child) = self.tome.children.remove(file) {
                // Its command runs under `cmd`, so the whole tree goes.
                let _ = Command::new("taskkill")
                    .args(["/T", "/F", "/PID", &child.id().to_string()])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .creation_flags(CREATE_NO_WINDOW)
                    .status();
            }
            if let Some(pane) = pane {
                self.end(pane);
            }
            super::forget_files(file);
        }
        self.stop_project_runeword(key, label);
    }

    /// An errand's cast ended: well with `failed` None, otherwise why
    /// not. A failure is told once and marks the stone until a cast
    /// succeeds. False when the clock did not cast it, so it is told as
    /// any runeword is.
    pub(in crate::app) fn errand_ended(
        &mut self,
        key: &str,
        label: &str,
        failed: Option<&str>,
    ) -> bool {
        let Some(a) = self
            .tome
            .errands
            .get_mut(&cast_key(key, label))
            .filter(|a| a.running)
        else {
            return false;
        };
        let was = a.clone();
        a.running = false;
        a.session = None;
        let told = a.failed;
        match failed {
            None => {
                a.failed = false;
                a.why.clear();
                a.finished = Some(unix_now());
            }
            Some(why) => {
                a.failed = true;
                a.why = why.to_string();
                if !told {
                    self.toasts.show(
                        Kind::Failed,
                        &format!("Errand {label} failed"),
                        &format!(
                            "{}: {why}. It stays armed and is told again only once one succeeds.",
                            project_name(key)
                        ),
                    );
                }
            }
        }
        match failed {
            None => self.chronicle_end(key, label, &was, WakeEnd::Settled, ""),
            Some(why) => self.chronicle_end(key, label, &was, WakeEnd::Failed, why),
        }
        // A cast with a session may have written Warriv's memory.
        self.keep_memory(key);
        self.save();
        self.redraw_tiles();
        true
    }

    /// Arms an errand for the steps it has now, its clock counted from
    /// now, or with `arm` false disarms it. A cloud stone is armed once
    /// the cloud has made its schedule, and disarming one switches its
    /// schedule off.
    pub(in crate::app) fn arm(&mut self, key: &str, label: &str, arm: bool) {
        let ck = cast_key(key, label);
        if !arm {
            let before = self.cloud_before();
            self.tome.errands.remove(&ck);
            self.cloud_disarmed(before);
        } else if let Some(stone) = self
            .stones_of(key)
            .into_iter()
            .find(|s| s.label == label && s.steps.is_ok())
        {
            if stone.cloud() {
                return self.arm_cloud(key, label);
            }
            // Moved from the cloud to this PC and armed here before its
            // old schedule was switched off: that one goes now.
            let before = self.cloud_before();
            self.tome.errands.insert(ck, Armed::new(&stone, unix_now()));
            self.cloud_disarmed(before);
        }
        self.save();
        self.redraw_tiles();
    }

    /// Whether the stone of this label is an errand the clock casts but
    /// is not armed for its steps, so a click arms it rather than casts.
    pub(in crate::app) fn unarmed(&self, key: &str, label: &str) -> Option<Stone> {
        let stone = self.stone(key, label).filter(clocked)?;
        self.armed(key, &stone).is_none().then_some(stone)
    }

    fn arm_question(&self, key: &str, stone: &Stone) -> (String, String) {
        let on = format!("the project {}", project_name(key));
        (
            format!("Run {} unattended?", stone.label),
            runeword::arm_text(stone, &on),
        )
    }
}

/// Asks before an errand is armed, showing its steps and its schedule,
/// and arms it on a yes. Outside the app's borrow, since a dialog runs a
/// loop of its own.
pub(in crate::app) fn ask_to_arm(key: &str, label: &str) {
    if app::with_app(|a| a.unarmed(key, label).is_some_and(|s| s.cloud())).unwrap_or(false) {
        return ask_to_arm_cloud(key, label);
    }
    let Some((title, text)) = app::with_app(|a| {
        a.unarmed(key, label)
            .map(|stone| a.arm_question(key, &stone))
    })
    .flatten() else {
        return;
    };
    // Arming one that skips prompts is said in red.
    let bypass = app::with_app(|a| {
        a.stone(key, label)
            .is_some_and(|s| !s.sessionless() && s.errand.is_some_and(|e| e.bypass))
    })
    .unwrap_or(false);
    let pressed = app::ask(&Dialog {
        tone: if bypass { Tone::Error } else { Tone::Warning },
        title: &title,
        text: &text,
        buttons: &["Not now", "Arm"],
        default: 0,
        check: None,
    });
    if pressed == Some(1) {
        app::with_app(|a| a.arm(key, label, true));
    }
}

/// Asks before a cloud stone is armed: the yes lets Claude's cloud run it
/// under the human's account for as long as it stays armed. One that the
/// cloud could not run says why and asks nothing, and where a schedule of
/// its name already runs there, the question is whether to take that one.
fn ask_to_arm_cloud(key: &str, label: &str) {
    let Some(question) = app::with_app(|a| {
        a.unarmed(key, label)
            .map(|stone| a.cloud_question(key, &stone))
    })
    .flatten() else {
        return;
    };
    let (title, text, adopt) = match question {
        Ok(Ask::Arm { title, text }) => (title, text, None),
        Ok(Ask::Adopt { title, text, id }) => (title, text, Some(id)),
        Err(why) => {
            app::with_app(|a| {
                a.toasts
                    .show(Kind::Failed, &format!("Cannot arm {label}"), &why)
            });
            return;
        }
    };
    let yes = match adopt {
        Some(_) => "Take it",
        None => "Arm in the cloud",
    };
    let pressed = app::ask(&Dialog {
        tone: Tone::Warning,
        title: &title,
        text: &text,
        buttons: &["Not now", yes],
        default: 0,
        check: None,
    });
    if pressed == Some(1) {
        app::with_app(|a| match &adopt {
            // No second schedule beside the one that already runs.
            Some(id) => a.cloud_adopt(key, label, id),
            None => a.arm_cloud(key, label),
        });
    }
}
