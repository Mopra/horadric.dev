//! The app's side of runewords: giving one to a session or casting one on
//! a project, and carrying out its steps one after another. What comes
//! next is decided by `horadric_core::runeword`, pure and tested; this
//! types to the session, writes its keystrokes, runs commands, starts its
//! reviewer and merges its branch.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use horadric_core::chronicle::{self, Happened};
use horadric_core::runeword::{
    self, Act, OnProject, Ran, Rune, Runeword, Seen, Source, Step, Stone, Subject,
};
use horadric_core::saved::SavedState;
use horadric_core::ship;
use horadric_core::tasks::one_line;
use horadric_core::Session;
use windows::Win32::Foundation::POINT;

use crate::app::{self, unix_now, App, Input, Run, SessionSpec};
use crate::console;
use crate::dialog::{Dialog, Tone};
use crate::menu::{self, Item};
use crate::quests::{Merge, Runner as _};
use crate::render::{ErrandRing, TomeStone};
use crate::store;
use crate::toast::Kind;
use crate::window::{folder_key, project_key, project_name};

/// How long apart the pieces of a `keys` step are written, so the agent
/// takes each as typed rather than as one paste.
const KEYS_APART: Duration = Duration::from_millis(400);

#[path = "errand.rs"]
mod errand;
#[path = "cloud_stones.rs"]
mod cloud_stones;
use cloud_stones::{Click, Odd};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;

/// What the app keeps for runewords beyond the sessions' own.
#[derive(Default)]
pub(in crate::app) struct Tome {
    /// Runewords cast on a project rather than on a session.
    pub(in crate::app) projects: Vec<OnProject>,
    /// The steps each project or global stone had when last cast, by project key
    /// and label, as `runeword::fingerprint`.
    pub(in crate::app) cast: BTreeMap<String, u64>,
    /// Whether a click asks before it casts. A stone whose steps changed
    /// since it was last cast asks anyway.
    pub(in crate::app) ask: bool,
    /// The built in stones put away, by label.
    pub(in crate::app) hidden: Vec<String>,
    /// The order each project's stones were dragged to, by project key.
    pub(in crate::app) order: BTreeMap<String, Vec<String>>,
    /// The errands armed, by project key and label.
    pub(in crate::app) errands: BTreeMap<String, runeword::Armed>,
    /// When a quiet cast of each errand was last told to the chronicle,
    /// by project key and label.
    quiet: HashMap<String, u64>,
    /// What the cloud runs of the stones, and what it last said of them.
    cloud: cloud_stones::State,
    /// Whether errands last heard the human leave rather than come back.
    away: bool,
    /// When the app started from a reload, while it watches whether the
    /// reload shipped a project.
    ship_watch: Option<u64>,
    /// Keystrokes still to be written, by session, each when it is due.
    typing: Vec<(String, Vec<u8>, Instant)>,
    /// The hidden commands this run of the app started, by file, to tell
    /// one that died without writing its exit code.
    children: HashMap<String, Child>,
    /// The files stones are read from, as last read, so a stone an agent
    /// adds shows without a restart and an unchanged file is not parsed
    /// again.
    files: RefCell<HashMap<PathBuf, Read>>,
}

/// A file of stones as last read: when it changed, its text, and how that
/// text read.
struct Read {
    stamp: Option<(SystemTime, u64)>,
    text: Rc<String>,
    file: cloud_stones::File,
}

impl Tome {
    pub(in crate::app) fn new(saved: &SavedState, reload: bool) -> Tome {
        Tome {
            projects: saved.runewords.clone(),
            cast: saved.stones_cast.clone(),
            ask: !saved.cast_without_asking,
            hidden: saved.stones_hidden.clone(),
            order: saved.stones_order.clone(),
            errands: saved.errands.clone(),
            ship_watch: reload.then(crate::app::unix_now),
            cloud: cloud_stones::State::load(),
            ..Tome::default()
        }
    }

    /// A file's text, read again only once it changed, and how it read:
    /// missing, not JSON, or whole. Both are of the one read, so what is
    /// concluded from a stone missing in the text is concluded from the
    /// file the text came from, not from a second look at the disk.
    fn read(&self, path: &Path) -> (Rc<String>, cloud_stones::File) {
        let meta = std::fs::metadata(path).ok();
        let stamp = meta.and_then(|m| Some((m.modified().ok()?, m.len())));
        let mut files = self.files.borrow_mut();
        if let Some(r) = files.get(path).filter(|r| r.stamp == stamp) {
            return (Rc::clone(&r.text), r.file);
        }
        let text = Rc::new(
            stamp
                .and_then(|_| std::fs::read_to_string(path).ok())
                .map(|t| t.trim_start_matches('\u{feff}').to_string())
                .unwrap_or_default(),
        );
        // Gone between the look and the read, it reads as there and not
        // whole, which decides nothing.
        let file = cloud_stones::File::of(stamp.is_some(), &text);
        files.insert(
            path.to_path_buf(),
            Read {
                stamp,
                text: Rc::clone(&text),
                file,
            },
        );
        (text, file)
    }

    /// Every stone a project in `dir` has, as the Runetome lays them out,
    /// and how the two files they were read from read.
    pub(in crate::app) fn stones_read(
        &self,
        dir: Option<&Path>,
    ) -> (Vec<Stone>, cloud_stones::Files) {
        let (project, in_project) = dir
            .map(|d| self.read(&horadric_hooks::tasks::config_file(d)))
            .unwrap_or_default();
        let (global, in_global) = horadric_hooks::tasks::runewords_file()
            .map(|f| self.read(&f))
            .unwrap_or_default();
        let stones = runeword::stones(&project, &global)
            .into_iter()
            .filter(|s| s.source != Source::BuiltIn || !self.hidden.contains(&s.label))
            .collect();
        let files = cloud_stones::Files {
            project: in_project,
            global: in_global,
        };
        (stones, files)
    }

    /// Every stone a project in `dir` has, as the Runetome lays them out.
    pub(in crate::app) fn stones(&self, dir: Option<&Path>) -> Vec<Stone> {
        self.stones_read(dir).0
    }

    fn typing(&self, id: &str) -> bool {
        self.typing.iter().any(|(i, _, _)| i == id)
    }
}

fn seen(s: &Session, tome: &Tome) -> Seen {
    Seen {
        phase: s.phase.clone(),
        since: s.since,
        prompted: s.prompted_at,
        typing: tome.typing(&s.id),
    }
}

/// Who a runeword is cast on: a session by id, or a project by key.
#[derive(Debug, Clone, PartialEq, Eq)]
enum On {
    Session(String),
    Project(String),
}

impl App {
    /// Every stone the project with this key has.
    pub(in crate::app) fn stones_of(&self, key: &str) -> Vec<Stone> {
        self.tome.stones(self.project_dir(key).as_deref())
    }

    /// Every stone the project with this key has, and how the files they
    /// were read from read.
    fn stones_read(&self, key: &str) -> (Vec<Stone>, cloud_stones::Files) {
        self.tome.stones_read(self.project_dir(key).as_deref())
    }

    /// The runewords cast on the project with this key, rather than on one
    /// of its sessions.
    pub(in crate::app) fn project_runewords(&self, key: &str) -> Vec<Runeword> {
        self.tome
            .projects
            .iter()
            .filter(|p| p.project == key)
            .map(|p| p.word.clone())
            .collect()
    }

    /// The runeword a session has.
    pub(in crate::app) fn runeword_of(&self, id: &str) -> Option<Runeword> {
        let r = self.shared.registry.lock().ok()?;
        r.get(id)?.runeword.clone()
    }

    /// Gives a session a runeword. Its first rune is cast at once if the
    /// session is at rest, or when its turn ends. A runeword of only
    /// commands is cast on the session's project instead, which it needs
    /// no session for.
    pub(in crate::app) fn give_runeword(&mut self, id: &str, name: &str, runes: Vec<Rune>) {
        if runeword::sessionless(&runes) {
            if let Some(key) = self.project_of(id) {
                self.cast_on_project(&key, name, runes);
            }
            return;
        }
        self.set_runeword(id, Some(Runeword::new(name, runes)));
        self.tick_runewords();
    }

    /// Casts a runeword of only commands on the project with this key,
    /// unless it is being cast there already.
    pub(in crate::app) fn cast_on_project(&mut self, key: &str, name: &str, runes: Vec<Rune>) {
        if self.project_runewords(key).iter().any(|w| w.name == name) {
            return;
        }
        self.tome.projects.push(OnProject {
            project: key.to_string(),
            word: Runeword::new(name, runes),
        });
        self.save();
        self.tick_runewords();
    }

    /// Takes a session's runeword away where it stands. A reviewer it
    /// started keeps going, on its own, and so does a command.
    pub(in crate::app) fn stop_runeword(&mut self, id: &str) {
        self.set_runeword(id, None);
        self.tome.typing.retain(|(i, _, _)| i != id);
    }

    /// Stops the runeword of this name cast on a project.
    pub(in crate::app) fn stop_project_runeword(&mut self, key: &str, name: &str) {
        self.tome
            .projects
            .retain(|p| p.project != key || p.word.name != name);
        self.save();
        self.redraw_tiles();
    }

    fn set_runeword(&mut self, id: &str, word: Option<Runeword>) {
        if let Ok(mut r) = self.shared.registry.lock() {
            if let Some(s) = r.get_mut(id) {
                s.runeword = word;
            }
        }
        self.save();
        self.redraw_tiles();
    }

    fn set_on(&mut self, on: &On, name: &str, word: Option<Runeword>) {
        match on {
            On::Session(id) => self.set_runeword(id, word),
            On::Project(key) => {
                let at = self
                    .tome
                    .projects
                    .iter()
                    .position(|p| &p.project == key && p.word.name == name);
                match (at, word) {
                    (Some(i), Some(w)) => self.tome.projects[i].word = w,
                    (Some(i), None) => {
                        self.tome.projects.remove(i);
                    }
                    _ => {}
                }
                self.save();
                self.redraw_tiles();
            }
        }
    }

    fn change_on(&mut self, on: &On, name: &str, change: impl FnOnce(&mut Runeword)) {
        match on {
            On::Session(id) => {
                if let Ok(mut r) = self.shared.registry.lock() {
                    if let Some(w) = r.get_mut(id).and_then(|s| s.runeword.as_mut()) {
                        change(w);
                    }
                }
            }
            On::Project(key) => {
                if let Some(p) = self
                    .tome
                    .projects
                    .iter_mut()
                    .find(|p| &p.project == key && p.word.name == name)
                {
                    change(&mut p.word);
                }
            }
        }
        self.save();
        self.redraw_tiles();
    }

    /// Once a second, and when one is given: the keystrokes that are due,
    /// then the next step of every runeword whose session, reviewer or
    /// command moved on.
    pub(in crate::app) fn tick_runewords(&mut self) {
        self.type_due();
        let mut words: Vec<(On, Option<Session>, Runeword, Act)> = {
            let Ok(r) = self.shared.registry.lock() else {
                return;
            };
            r.all()
                .filter_map(|s| {
                    let w = s.runeword.clone()?;
                    let reviewer = match &w.step {
                        Step::Reviewing { reviewer, .. } => {
                            r.get(reviewer).map(|r| seen(r, &self.tome))
                        }
                        _ => None,
                    };
                    let ran = self.ran(&w.step, |p| r.get(p).is_some());
                    let act = runeword::act(
                        &w,
                        Some(&seen(s, &self.tome)),
                        reviewer.as_ref(),
                        ran.as_ref(),
                    );
                    (act != Act::Wait).then(|| (On::Session(s.id.clone()), Some(s.clone()), w, act))
                })
                .collect()
        };
        for p in &self.tome.projects {
            let ran = {
                let r = self.shared.registry.lock().ok();
                self.ran(&p.word.step, |id| {
                    r.as_ref().is_some_and(|r| r.get(id).is_some())
                })
            };
            let act = runeword::act(&p.word, None, None, ran.as_ref());
            if act != Act::Wait {
                words.push((On::Project(p.project.clone()), None, p.word.clone(), act));
            }
        }
        for (on, s, w, act) in words {
            match act {
                Act::Wait => {}
                Act::Cast(rune) => self.cast(&on, s.as_ref(), &w, rune),
                Act::Heard(p) => self.change_on(&on, &w.name, |w| {
                    if let Step::Told { heard, .. } = &mut w.step {
                        *heard = Some(p);
                    }
                }),
                Act::Next => {
                    if let Step::Running { file, .. } = &w.step {
                        self.tome.children.remove(file);
                        forget_files(file);
                    }
                    self.change_on(&on, &w.name, Runeword::advance);
                    // A command that is done should not hold up the next
                    // step for a second.
                    if matches!(on, On::Project(_)) {
                        self.tick_runewords();
                        return;
                    }
                }
                Act::Answer => {
                    let (Some(s), Step::Reviewing { reviewer, file, .. }) = (&s, &w.step) else {
                        continue;
                    };
                    if self.tell(&s.id, &runeword::answer_prompt(file)) {
                        let reviewer = reviewer.clone();
                        self.change_on(&on, &w.name, |w| {
                            w.step = Step::Told {
                                at: SystemTime::now(),
                                heard: None,
                            }
                        });
                        // Its review is in the file, which is all it was for.
                        self.end(&reviewer);
                    }
                }
                Act::Complete => {
                    self.set_on(&on, &w.name, None);
                    // An errand that did its work says nothing.
                    let errand = match &on {
                        On::Project(key) => self.errand_ended(key, &w.name, None),
                        On::Session(id) => self.errand_session_ended(id, None),
                    };
                    if errand {
                        continue;
                    }
                    self.toasts.show(
                        Kind::Done,
                        &format!("{} is complete", w.name),
                        &format!("Every rune is cast on {}.", self.on_label(&on, s.as_ref())),
                    );
                }
                Act::Stop(why) => {
                    if let Step::Running { file, .. } = &w.step {
                        self.tome.children.remove(file);
                        forget_files(file);
                    }
                    self.set_on(&on, &w.name, None);
                    let errand = match &on {
                        On::Project(key) => self.errand_ended(key, &w.name, Some(&why)),
                        On::Session(id) => self.errand_session_ended(id, Some(&why)),
                    };
                    if !errand {
                        self.stopped(&on, s.as_ref(), &w, &why);
                    }
                }
            }
        }
    }

    /// How the command of a `run` step went, once that is known. `live`
    /// says whether a session is still there, for the pane a shown one
    /// runs in.
    fn ran(&self, step: &Step, live: impl Fn(&str) -> bool) -> Option<Ran> {
        let Step::Running { file, pane } = step else {
            return None;
        };
        let read = |ext: &str| std::fs::read_to_string(format!("{file}.{ext}")).unwrap_or_default();
        if let Some(code) = runeword::exit_code(&read("exit")) {
            return Some(Ran::Exited {
                code,
                last: runeword::last_line(&read("log")),
            });
        }
        if pane
            .as_deref()
            .is_some_and(|p| !live(p) && !self.consoles.contains_key(p))
        {
            return Some(Ran::Gone);
        }
        None
    }

    /// Writes the keystrokes that are due, each to its session.
    fn type_due(&mut self) {
        let now = Instant::now();
        let (due, later): (Vec<_>, Vec<_>) = std::mem::take(&mut self.tome.typing)
            .into_iter()
            .partition(|(_, _, at)| *at <= now);
        self.tome.typing = later;
        for (id, bytes, _) in due {
            if bytes.is_empty() {
                continue;
            }
            if let Some(c) = self.consoles.get(&id).filter(|c| c.exit_code().is_none()) {
                c.write(bytes);
            }
        }
        // The hidden commands that ended, so their children are not kept.
        self.tome
            .children
            .retain(|_, c| !matches!(c.try_wait(), Ok(Some(_))));
    }

    /// Casts the rune a runeword is at, on its session or its project.
    fn cast(&mut self, on: &On, s: Option<&Session>, w: &Runeword, rune: Rune) {
        let told = |app: &mut App| {
            app.change_on(on, &w.name, |w| {
                w.step = Step::Told {
                    at: SystemTime::now(),
                    heard: None,
                }
            })
        };
        let stop = |app: &mut App, why: &str| {
            app.set_on(on, &w.name, None);
            app.stopped(on, s, w, why);
        };
        if let Rune::Run { command, show } = &rune {
            match self.run_command(on, s, command, *show) {
                Ok(step) => self.change_on(on, &w.name, |w| w.step = step),
                Err(e) => stop(self, &e),
            }
            return;
        }
        let Some(s) = s else {
            return stop(self, &format!("{} needs a session", rune.word()));
        };
        match rune {
            Rune::Test => {
                if self.tell(&s.id, &runeword::test_prompt()) {
                    told(self);
                }
            }
            Rune::Say(text) => {
                if self.tell(&s.id, &text) {
                    told(self);
                }
            }
            Rune::Keys(spec) => match runeword::keys(&spec) {
                // Lost on a Folio, so said rather than skipped.
                Ok(p) if self.folios.contains_key(&s.id) && !runeword::folio_takes(&p) => {
                    let why = format!("a chat cannot take the keys \"{spec}\", only a terminal");
                    stop(self, &why)
                }
                Ok(pieces) => {
                    if self.type_keys(&s.id, pieces) {
                        self.change_on(on, &w.name, |w| w.step = Step::Typing)
                    } else {
                        stop(self, "its terminal is not running")
                    }
                }
                Err(e) => stop(self, &e),
            },
            Rune::Review => match self.start_review(s, w.at) {
                Some((reviewer, file)) => self.change_on(on, &w.name, |w| {
                    w.step = Step::Reviewing {
                        reviewer,
                        file,
                        at: SystemTime::now(),
                    }
                }),
                None => stop(self, "the reviewer could not start"),
            },
            // Without a branch of its own its commits are already in the
            // main tree, so there is nothing to merge.
            Rune::Merge => match self.merge_session(s) {
                Some(false) => stop(self, "the merge failed"),
                _ => self.change_on(on, &w.name, Runeword::advance),
            },
            Rune::Run { .. } => {}
        }
    }

    /// Writes the first piece of a `keys` step now and the rest a moment
    /// apart, and a last moment after them, so a step after it lands once
    /// the agent has taken them. False without a terminal to write to.
    fn type_keys(&mut self, id: &str, pieces: Vec<Vec<u8>>) -> bool {
        let now = Instant::now();
        // A Folio takes them at once; the last moment still lets it start
        // on them before the next step.
        if self.keys_to_folio(id, &pieces) {
            (self.tome.typing).push((id.to_string(), Vec::new(), now + KEYS_APART));
            return true;
        }
        let Some(c) = self.consoles.get(id).filter(|c| c.exit_code().is_none()) else {
            return false;
        };
        let mut pieces = pieces.into_iter();
        if let Some(first) = pieces.next() {
            c.write(first);
        }
        let mut at = now;
        for piece in pieces.chain([Vec::new()]) {
            at += KEYS_APART;
            self.tome.typing.push((id.to_string(), piece, at));
        }
        true
    }

    /// Starts a `run` step's command through `horadric runestep`, in the
    /// session's worktree or the project's folder: hidden, or in a pane
    /// on the stage with `show`. The step that follows it.
    fn run_command(
        &mut self,
        on: &On,
        s: Option<&Session>,
        command: &str,
        show: bool,
    ) -> Result<Step, String> {
        let key = match on {
            On::Project(key) => key.clone(),
            On::Session(_) => s.map(project_key).unwrap_or_default(),
        };
        let dir = s
            .and_then(|s| s.worktree.as_ref())
            .map(|w| PathBuf::from(&w.path))
            .filter(|d| d.is_dir())
            .or_else(|| self.project_dir(&key))
            .filter(|d| d.is_dir())
            .ok_or("the project's folder is gone")?;
        let runes = store::dir()
            .ok_or("no folder for the app's files")?
            .join("runes");
        std::fs::create_dir_all(&runes).map_err(|e| e.to_string())?;
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let file = runes
            .join(format!("{stamp}"))
            .to_string_lossy()
            .into_owned();
        let exe = console::host_program();
        if show {
            let id = self.unique_id("rune");
            let args = vec![
                "runestep".to_string(),
                file.clone(),
                "--show".into(),
                command.to_string(),
            ];
            let name = one_line(command);
            self.launch(&id, &name, dir, args, Run::Program(exe), false)?;
            if self.fill_stage(&key) {
                if let Some(stage) = &self.stage {
                    stage.focus_session(&id);
                }
            }
            return Ok(Step::Running {
                file,
                pane: Some(id),
            });
        }
        let spawn = |flags: u32| {
            Command::new(&exe)
                .arg("runestep")
                .arg(&file)
                .arg(command)
                .current_dir(&dir)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(flags)
                .spawn()
        };
        // Out of the app's job, so a reload does not take the command with
        // it. A job that does not allow leaving refuses the whole start.
        let child = spawn(CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB)
            .or_else(|_| spawn(CREATE_NO_WINDOW))
            .map_err(|e| format!("cannot run `{command}`: {e}"))?;
        self.tome.children.insert(file.clone(), child);
        Ok(Step::Running { file, pane: None })
    }

    /// Starts a reviewer of one session's work that writes its review to
    /// a file of its own. The reviewer's id and the file.
    fn start_review(&mut self, s: &Session, at: usize) -> Option<(String, String)> {
        let dir = store::dir()?.join("reviews");
        std::fs::create_dir_all(&dir).ok()?;
        let path = dir.join(format!("{}-{}.md", s.id, at + 1));
        let _ = std::fs::remove_file(&path);
        // Forward slashes read as a path in every shell the agent may use.
        let file = path.to_string_lossy().replace('\\', "/");
        let main = self.main_tree(s);
        let base = crate::worktree::checked_out(&main).unwrap_or_else(|| "main".into());
        let prompt = runeword::review_prompt(&subject(s), &base, &file);
        let name = format!("Review: {}", s.label());
        let reviewer = self.start_reviewer(&name, main, prompt)?;
        Some((reviewer, file))
    }

    /// Says one line to a live session, as though typed and Enter pressed.
    /// False when nothing here takes it.
    fn tell(&mut self, id: &str, text: &str) -> bool {
        self.send_prompt(id, &one_line(text))
    }

    /// What a toast calls what a runeword was cast on.
    fn on_label(&self, on: &On, s: Option<&Session>) -> String {
        if let Some(s) = s {
            return s.label().to_string();
        }
        match on {
            On::Session(id) => self
                .shared
                .registry
                .lock()
                .ok()
                .and_then(|r| r.get(id).map(|s| s.label().to_string()))
                .unwrap_or_else(|| id.clone()),
            On::Project(key) => project_name(key),
        }
    }

    fn stopped(&mut self, on: &On, s: Option<&Session>, w: &Runeword, why: &str) {
        let label = self.on_label(on, s);
        self.toasts.show(
            Kind::Failed,
            &format!("{} stopped", w.name),
            &format!("{label} at {}: {why}.", w.progress()),
        );
    }

    fn redraw_tiles(&self) {
        self.refresh_tomes();
        for c in &self.clusters {
            c.invalidate();
        }
    }

    /// Reads every project's stones again and hands the tome what changed:
    /// a stone an agent wrote, one being cast, one cast at last.
    pub(in crate::app) fn refresh_tomes(&self) {
        let mut resized = false;
        for c in &self.clusters {
            let Some(dir) = self.project_dir(&c.key) else {
                continue;
            };
            let stones = self.tome_of(&c.key, &dir);
            let same = self.shared.tomes.borrow().get(&c.key) == Some(&stones);
            if !same {
                self.shared.tomes.borrow_mut().insert(c.key.clone(), stones);
                resized |= c.update();
            }
        }
        if resized {
            app::push(Input::Arrange);
        }
    }

    /// The stones of the project with this key as its tome draws them,
    /// with where each is while it is cast, and the empty stone last.
    fn tome_of(&self, key: &str, dir: &Path) -> Vec<TomeStone> {
        let casting: Vec<Runeword> = {
            let mut words = self.project_runewords(key);
            if let Ok(r) = self.shared.registry.lock() {
                words.extend(
                    r.all()
                        .filter(|s| project_key(s) == key)
                        .filter_map(|s| s.runeword.clone()),
                );
            }
            words
        };
        let order = self.tome.order.get(key).map_or(&[][..], Vec::as_slice);
        let now = unix_now();
        let offset = crate::questlog::utc_offset(now);
        let mut out: Vec<TomeStone> = runeword::arrange(self.tome.stones(Some(dir)), order)
            .into_iter()
            .map(|stone| {
                // An errand's mark is that it is not armed for its steps.
                let armed = self.armed(key, &stone);
                // A cloud stone shows what the cloud said of it: this
                // machine's clock knows nothing of when it runs.
                let cloud = self.cloud_face(key, &stone, now, offset);
                let marked = match (&cloud, errand::clocked(&stone)) {
                    (Some(face), _) => face.marked,
                    (None, true) => armed.is_none(),
                    (None, false) => self.changed(key, &stone),
                };
                let failed = armed.is_some_and(|a| a.failed);
                let ring = stone.errand.as_ref().map(|e| ErrandRing {
                    span: match &cloud {
                        Some(face) => face.span,
                        None => armed.map(|a| (a.last, runeword::due(e.every, a.last, offset))),
                    },
                    running: armed.is_some_and(|a| a.running),
                });
                let mut tip = runeword::tip(&stone, marked);
                let lines = match (&cloud, &stone.errand, armed) {
                    (Some(face), _, _) => face.lines.clone(),
                    (None, Some(e), Some(a)) => runeword::cast_lines(a, e.every, now, offset),
                    _ => Vec::new(),
                };
                for line in lines {
                    tip.push('\n');
                    tip.push_str(&line);
                }
                let progress = casting
                    .iter()
                    .find(|w| w.name == stone.label)
                    .map(|w| format!("{}/{}", (w.at + 1).min(w.runes.len()), w.runes.len()))
                    .or_else(|| cloud.and_then(|face| face.progress));
                TomeStone {
                    carving: runeword::carve(&stone.label),
                    tip,
                    cracked: stone.steps.is_err(),
                    label: Some(stone.label),
                    progress,
                    marked,
                    failed,
                    ring,
                }
            })
            .collect();
        out.push(TomeStone {
            label: None,
            carving: runeword::carve(""),
            tip: runeword::EMPTY_TIP.to_string(),
            cracked: false,
            progress: None,
            marked: false,
            failed: false,
            ring: None,
        });
        out
    }

    /// Whether a stone came with the project and its steps are not the
    /// ones last cast, so a pull that changed a command is seen before it
    /// runs. Built in and global stones are the app's and the human's own.
    fn changed(&self, key: &str, stone: &Stone) -> bool {
        let Some(runes) = stone.runes().filter(|_| stone.source == Source::Project) else {
            return false;
        };
        self.tome.cast.get(&cast_key(key, &stone.label)) != Some(&runeword::fingerprint(runes))
    }

    /// Why a shell may not cast this stone: it is written in a file and
    /// the human has neither cast nor armed it with the steps it has now.
    /// A click asks first for a changed project stone; a shell has nobody
    /// to ask, and a session that edited the project's config or the
    /// shared runewords.json could otherwise run what it wrote.
    fn unproven(&self, key: &str, label: &str) -> Option<String> {
        let stone = self.stone(key, label)?;
        let last = self.tome.cast.get(&cast_key(key, label));
        let unproven = match (stone.source, stone.runes()) {
            (Source::BuiltIn, _) | (_, None) => false,
            (_, Some(runes)) => last != Some(&runeword::fingerprint(runes)),
        };
        (unproven && self.armed(key, &stone).is_none()).then(|| {
            "its steps are not the ones last cast from the tile; cast it there once first".into()
        })
    }

    /// The stone of this label the project with this key has, when it
    /// parses.
    fn stone(&self, key: &str, label: &str) -> Option<Stone> {
        self.any_stone(key, label).filter(|s| s.steps.is_ok())
    }

    /// Whether the project with this key has a stone of this label that
    /// parses.
    pub(in crate::app) fn has_stone(&self, key: &str, label: &str) -> bool {
        self.stone(key, label).is_some()
    }

    /// The stone of this label, cracked or not.
    fn any_stone(&self, key: &str, label: &str) -> Option<Stone> {
        self.stones_of(key).into_iter().find(|s| s.label == label)
    }

    /// The file a stone is written in. None for a built in one.
    fn stone_file(&self, key: &str, stone: &Stone) -> Option<PathBuf> {
        match stone.source {
            Source::BuiltIn => None,
            Source::Project => self
                .project_dir(key)
                .map(|d| horadric_hooks::tasks::config_file(&d)),
            Source::Global => horadric_hooks::tasks::runewords_file(),
        }
    }

    /// Takes the stone of this label out of the file it is written in,
    /// leaving the rest of the file as it was.
    fn remove_stone(&mut self, key: &str, label: &str) -> Result<(), String> {
        let stone = self.any_stone(key, label).ok_or("it is gone already")?;
        let file = self
            .stone_file(key, &stone)
            .ok_or("a built in stone is in no file")?;
        let text = std::fs::read_to_string(&file)
            .map_err(|e| format!("cannot read {}: {e}", file.display()))?;
        let bom = if text.starts_with('\u{feff}') {
            "\u{feff}"
        } else {
            ""
        };
        let out = runeword::unwrite(text.trim_start_matches('\u{feff}'), label)?;
        std::fs::write(&file, format!("{bom}{out}"))
            .map_err(|e| format!("cannot write {}: {e}", file.display()))?;
        let before = self.cloud_before();
        let armed = self.tome.errands.remove(&cast_key(key, label)).is_some();
        // Taken out of its file, a cloud stone stops running there too.
        self.cloud_disarmed(before);
        if self.tome.cast.remove(&cast_key(key, label)).is_some() || armed {
            self.save();
        }
        self.redraw_tiles();
        Ok(())
    }

    /// Moves the stone at place `from` in the project's tome to place
    /// `to`, as the tome now shows them, and keeps the order. The empty
    /// stone stays last.
    pub(in crate::app) fn move_stone(&mut self, key: &str, from: usize, to: usize) {
        let labels: Vec<String> = self
            .shared
            .tomes
            .borrow()
            .get(key)
            .map(|t| t.iter().filter_map(|s| s.label.clone()).collect())
            .unwrap_or_default();
        if from >= labels.len() || from == to {
            return;
        }
        self.tome
            .order
            .insert(key.to_string(), runeword::moved(&labels, from, to));
        self.save();
        self.redraw_tiles();
    }

    /// Puts a built in stone away, or with None brings every one back.
    pub(in crate::app) fn hide_stone(&mut self, label: Option<&str>) {
        match label {
            Some(l) if !self.tome.hidden.iter().any(|h| h == l) => {
                self.tome.hidden.push(l.to_string())
            }
            Some(_) => {}
            None => self.tome.hidden.clear(),
        }
        self.save();
        self.redraw_tiles();
        self.refresh_settings();
    }

    /// What a click asks before it casts the stone of this label on `on`,
    /// a session, or the project with None. None when it casts without
    /// asking: the human said not to, and its steps are the ones they cast
    /// before.
    fn cast_question(&self, key: &str, label: &str, on: Option<&str>) -> Option<Question> {
        let stone = self.stone(key, label)?;
        let changed = self.changed(key, &stone);
        if !self.tome.ask && !changed {
            return None;
        }
        let who = match on {
            Some(id) => self.on_label(&On::Session(id.to_string()), None),
            None => format!("the project {}", project_name(key)),
        };
        let commands = stone
            .runes()
            .is_some_and(|r| r.iter().any(|r| matches!(r, Rune::Run { .. })));
        Some(Question {
            title: format!("Cast {label}?"),
            text: runeword::ask_text(&stone, &who, changed),
            commands,
        })
    }

    /// Who is casting the stone of this label in the project with this
    /// key: each session by id with where it is, and None for the project
    /// itself.
    fn casting(&self, key: &str, label: &str) -> Vec<(Option<String>, String)> {
        let mut out: Vec<(Option<String>, String)> = self
            .project_runewords(key)
            .into_iter()
            .filter(|w| w.name == label)
            .map(|w| (None, w.progress()))
            .collect();
        if let Ok(r) = self.shared.registry.lock() {
            for s in r.all().filter(|s| project_key(s) == key) {
                if let Some(w) = s.runeword.as_ref().filter(|w| w.name == label) {
                    out.push((
                        Some(s.id.clone()),
                        format!("{}, {}", s.label(), w.progress()),
                    ));
                }
            }
        }
        out
    }

    /// Why a ship stone of this label may not be cast in the project with
    /// this key now: another ship session of it is open, other than `on`.
    /// Warriv, a toast and a click on the stone all come through here, so
    /// one ship at a time holds whoever asks.
    fn ship_refused(&self, key: &str, label: &str, on: Option<&str>) -> Option<String> {
        if label != ship::STONE && label != ship::PUBLIC {
            return None;
        }
        let r = self.shared.registry.lock().ok()?;
        let open = r.all().find(|s| {
            project_key(s) == key
                && Some(s.id.as_str()) != on
                && (ship::is_ship_session(&s.id)
                    || s.runeword
                        .as_ref()
                        .is_some_and(|w| w.name == ship::STONE || w.name == ship::PUBLIC))
        })?;
        Some(format!(
            "{} is open already, and its build carries all of main. Close it to ship again.",
            open.label()
        ))
    }

    /// Whether a stone can be cast on this session: one Horadric runs, not
    /// a plain terminal, a background session or a paused one.
    fn castable(&self, id: &str) -> bool {
        let fit = self.shared.registry.lock().is_ok_and(|r| {
            r.get(id)
                .is_some_and(|s| !s.shell && s.background.is_none())
        });
        fit && !self.paused.contains_key(id) && self.runs_here(id)
    }

    /// The project's sessions a stone can be cast on, with their labels,
    /// in the order the tiles show them.
    fn castable_in(&self, key: &str) -> Vec<(String, String)> {
        let mut sessions: Vec<(String, String)> = self
            .shared
            .registry
            .lock()
            .map(|r| {
                r.all()
                    .filter(|s| project_key(s) == key)
                    .map(|s| (s.id.clone(), s.label().to_string()))
                    .collect()
            })
            .unwrap_or_default();
        sessions.retain(|(id, _)| self.castable(id));
        if let Some(order) = self.shared.orders.borrow().get(key) {
            sessions.sort_by_key(|(id, _)| crate::layout::rank(order, id));
        }
        sessions
    }

    /// Where a click on a stone casts it without asking: on the project
    /// for a stone of only commands, or on the session with the keyboard
    /// on the stage when that is one of this project's.
    fn cast_at_once(&self, key: &str, stone: &Stone) -> Option<Option<String>> {
        if stone.sessionless() {
            return Some(None);
        }
        let stage = self.stage.as_ref().filter(|s| s.project() == key)?;
        let id = stage.active().filter(|id| self.castable(id))?;
        (self.project_of(&id).as_deref() == Some(key)).then_some(Some(id))
    }

    /// Casts the stone of this label on a session, or with none on the
    /// project, and notes the steps it was cast with.
    pub(in crate::app) fn cast_stone(&mut self, key: &str, label: &str, on: Option<&str>) {
        let Some(stone) = self.stone(key, label) else {
            return;
        };
        if let Some(why) = self.ship_refused(key, label, on) {
            self.toasts
                .show(Kind::Failed, &format!("Cannot cast {label}"), &why);
            return;
        }
        let runes = stone.runes().map(<[Rune]>::to_vec).unwrap_or_default();
        match on {
            Some(id) if self.runeword_of(id).is_some() && runeword::only_keys(&runes) => {
                if !self.slip_keys(id, label, &runes) {
                    return;
                }
            }
            Some(id) => {
                if let Some(w) = self.runeword_of(id) {
                    let who = self.on_label(&On::Session(id.to_string()), None);
                    self.toasts.show(
                        Kind::Failed,
                        &format!("Cannot cast {label}"),
                        &format!("{who} is casting {} already. Stop it first.", w.name),
                    );
                    return;
                }
                self.give_runeword(id, label, runes.clone());
            }
            None => self.cast_on_project(key, label, runes.clone()),
        }
        if label == ship::STONE || label == ship::PUBLIC {
            store::chronicle(&chronicle::Record {
                at: unix_now(),
                project: key.to_string(),
                quest: String::new(),
                title: String::new(),
                what: Happened::Shipped,
            });
        }
        // Global stones too, though a click never asks for them: the
        // fingerprint is what lets a shell cast them after, see `unproven`.
        if stone.source != Source::BuiltIn {
            self.tome
                .cast
                .insert(cast_key(key, label), runeword::fingerprint(&runes));
            self.save();
        }
        self.redraw_tiles();
    }

    /// `horadric runeword cast` heard from the project in `dir`: the stone
    /// cast unattended, on the project when it needs no session, else in
    /// a fresh session of its own in the main tree, named after it. What
    /// a Warriv may cast is `warriv::may_cast`.
    pub(in crate::app) fn cast_from_shell(&mut self, dir: &str, label: &str, by: Option<&str>) {
        let key = folder_key(dir);
        let by_warriv = by.is_some_and(horadric_core::warriv::is_warriv);
        let drive = self.drives.get(&key);
        let refused = horadric_core::warriv::may_cast(by_warriv, drive, label)
            .err()
            .or_else(|| {
                (!self.has_stone(&key, label)).then(|| "the project has no such stone".into())
            })
            .or_else(|| self.ship_refused(&key, label, None))
            .or_else(|| self.unproven(&key, label));
        if let Some(why) = refused {
            eprintln!("horadric: not casting \"{label}\": {why}");
            self.toasts
                .show(Kind::Failed, &format!("Cannot cast {label}"), &why);
            return;
        }
        let Some(stone) = self.stone(&key, label) else {
            return;
        };
        let runes = stone.runes().map(<[Rune]>::to_vec).unwrap_or_default();
        if stone.sessionless() {
            self.cast_on_project(&key, label, runes);
        } else {
            let started = self
                .project_dir(&key)
                .ok_or_else(|| "the project has no folder".to_string())
                .and_then(|dir| {
                    let slug = horadric_core::tasks::slug(label);
                    let id = self.unique_id(if slug.is_empty() { "cast" } else { &slug });
                    self.launch_cast(&id, dir, label, runes)
                });
            if let Err(e) = started {
                self.toasts
                    .show(Kind::Failed, &format!("Cannot cast {label}"), &e);
                return;
            }
        }
        if label == ship::STONE || label == ship::PUBLIC {
            store::chronicle(&chronicle::Record {
                at: unix_now(),
                project: key.clone(),
                quest: String::new(),
                title: String::new(),
                what: Happened::Shipped,
            });
        }
        self.redraw_tiles();
    }

    /// Types a stone of only keys into a session casting another
    /// runeword, leaving that one where it is: keys wait for no turn, so
    /// they answer a prompt the other runeword is held up on.
    /// False, with a toast, when they could not be typed.
    fn slip_keys(&mut self, id: &str, label: &str, runes: &[Rune]) -> bool {
        let pieces: Result<Vec<Vec<u8>>, String> = runes
            .iter()
            .filter_map(|r| match r {
                Rune::Keys(spec) => Some(runeword::keys(spec)),
                _ => None,
            })
            .collect::<Result<Vec<_>, _>>()
            .map(|p| p.into_iter().flatten().collect());
        let why = match pieces {
            Ok(pieces) => {
                if self.type_keys(id, pieces) {
                    return true;
                }
                "its terminal is not running".to_string()
            }
            Err(e) => e,
        };
        let who = self.on_label(&On::Session(id.to_string()), None);
        self.toasts.show(
            Kind::Failed,
            &format!("Cannot cast {label}"),
            &format!("{who}: {why}"),
        );
        false
    }

    /// A stone let go of over the screen: cast on the tile or pane there.
    /// A stone of only commands needs no session, so it casts on its
    /// project wherever it lands.
    pub(in crate::app) fn stone_dropped(&mut self, key: &str, label: &str, at: POINT) {
        let Some(stone) = self.stone(key, label) else {
            return;
        };
        if stone.sessionless() {
            return self.cast_stone(key, label, None);
        }
        let on = self
            .clusters
            .iter()
            .find_map(|c| c.session_at(at))
            .or_else(|| self.stage.as_ref().and_then(|s| s.session_at(at)));
        match on {
            Some(id) if self.castable(&id) => self.cast_stone(key, label, Some(&id)),
            Some(id) => {
                let who = self.on_label(&On::Session(id), None);
                self.toasts.show(
                    Kind::Failed,
                    &format!("Cannot cast {label}"),
                    &format!("{who} is not a session Horadric runs."),
                );
            }
            None => {}
        }
    }

    /// The empty stone: starts a session in the project that asks what a
    /// new stone should do and writes it, and puts it on the stage, since
    /// it asks.
    /// With `change`, the label of a stone written in a file, it changes
    /// that one instead.
    pub(in crate::app) fn start_runesmith(&mut self, key: &str, change: Option<&str>) {
        let Some(dir) = self.project_dir(key) else {
            return;
        };
        // Forward slashes read as a path in every shell the agent may use.
        let slashed = |p: &Path| p.to_string_lossy().replace('\\', "/");
        let global = horadric_hooks::tasks::runewords_file()
            .map(|f| slashed(&f))
            .unwrap_or_else(|| "runewords.json beside Horadric's state".into());
        let (horadric, config) = (
            crate::quests::runner::horadric_command(),
            horadric_core::tasks::CONFIG_FILE,
        );
        let file = change.and_then(|label| {
            let stone = self.any_stone(key, label)?;
            Some((label, slashed(&self.stone_file(key, &stone)?)))
        });
        let prompt = match &file {
            Some((label, file)) => {
                runeword::reforge_prompt(&horadric, config, &global, label, file)
            }
            None => runeword::smith_prompt(&horadric, config, &global),
        };
        let spec = SessionSpec {
            id: Some(self.unique_id("runesmith")),
            name: Some("Runesmith".into()),
            prompt: Some(prompt),
            show: true,
            quiet: true,
            ..SessionSpec::new(dir, self.chat_sessions)
        };
        if let Err(e) = self.start_session(spec) {
            eprintln!("horadric: cannot start the Runesmith: {e}");
            self.toasts
                .show(Kind::Failed, "Cannot start the Runesmith", &e);
        }
    }
}

/// How a project stone's last cast steps are filed.
fn cast_key(key: &str, label: &str) -> String {
    format!("{key}\n{label}")
}

/// What a click on a stone does: offers Stop while it is cast, otherwise
/// casts it where it can without asking, or asks which session. A cloud
/// stone is never cast by a click, see [`cloud_stones::click`]. Outside
/// the app's borrow, since a menu runs a loop of its own.
pub(in crate::app) fn stone_clicked(key: &str, label: &str) {
    const STOP: usize = 1;
    let casting = app::with_app(|a| a.casting(key, label)).unwrap_or_default();
    let (cloud, unarmed) = app::with_app(|a| {
        let stone = a.any_stone(key, label).filter(|s| s.cloud());
        // One that is neither armed nor plainly not has nothing to ask
        // before arming: its menu says what it waits for.
        let odd = stone.as_ref().is_some_and(|s| a.cloud_odd(key, s).is_some());
        (stone.is_some(), a.unarmed(key, label).is_some() && !odd)
    })
    .unwrap_or_default();
    let click = cloud_stones::click(!casting.is_empty(), cloud, unarmed);
    if click == Click::Stop {
        let items: Vec<Item> = casting
            .iter()
            .enumerate()
            .map(|(i, (_, at))| Item::action(STOP + i, format!("Stop {label} ({at})")))
            .collect();
        let picked = menu::popup(&items).and_then(|p| p.checked_sub(STOP));
        if let Some((on, _)) = picked.and_then(|i| casting.get(i)) {
            app::with_app(|a| match on {
                Some(id) => a.stop_runeword(id),
                None => a.stop_project_runeword(key, label),
            });
        }
        return;
    }
    match click {
        Click::Arm => errand::ask_to_arm(key, label),
        Click::Menu => stone_menu(key, Some(label)),
        Click::Cast => cast_by_hand(key, label),
        Click::Stop => {}
    }
}

/// Casts a stone where it can without asking, or asks which session.
fn cast_by_hand(key: &str, label: &str) {
    const SESSION: usize = 100;
    let plan = app::with_app(|a| {
        a.stone(key, label)
            .map(|s| (a.cast_at_once(key, &s), a.castable_in(key)))
    })
    .flatten();
    let Some((at_once, sessions)) = plan else {
        return;
    };
    if let Some(on) = at_once {
        if confirmed(key, label, on.as_deref()) {
            app::with_app(|a| a.cast_stone(key, label, on.as_deref()));
        }
        return;
    }
    let mut items = vec![Item::Disabled("Cast on which session?".into())];
    if sessions.is_empty() {
        items.push(Item::Disabled(
            "No session of this project is running".into(),
        ));
    }
    items.extend(
        sessions
            .iter()
            .enumerate()
            .map(|(i, (_, name))| Item::action(SESSION + i, name.clone())),
    );
    let picked = menu::popup(&items).and_then(|p| p.checked_sub(SESSION));
    if let Some((id, _)) = picked.and_then(|i| sessions.get(i)) {
        app::with_app(|a| a.cast_stone(key, label, Some(id)));
    }
}

/// What a click asks before it casts a stone.
struct Question {
    title: String,
    text: String,
    /// It runs a command, which may be anything.
    commands: bool,
}

/// Asks before a click casts a stone, unless the human said not to. A
/// pick from "Cast on which session?" or a drag is asked already, by what
/// the human did. True to cast.
fn confirmed(key: &str, label: &str, on: Option<&str>) -> bool {
    let Some(q) = app::with_app(|a| a.cast_question(key, label, on)).flatten() else {
        return true;
    };
    let quiet = Cell::new(app::with_app(|a| !a.tome.ask).unwrap_or(false));
    let pressed = app::ask(&Dialog {
        tone: if q.commands {
            Tone::Warning
        } else {
            Tone::Question
        },
        title: &q.title,
        text: &q.text,
        buttons: &["Not now", "Cast"],
        default: 1,
        check: Some(("Do not ask again", &quiet)),
    });
    if pressed != Some(1) {
        return false;
    }
    app::with_app(|a| {
        if a.tome.ask == quiet.get() {
            a.tome.ask = !quiet.get();
            a.save();
            a.refresh_settings();
        }
    });
    true
}

/// What a right click on a stone offers: casting or stopping it, changing
/// or removing a stone written in a file, and putting a built in one away.
/// `label` is None for the empty stone and the tome's header, which offer
/// making a new one. The tome's settings are in the Settings window.
pub(in crate::app) fn stone_menu(key: &str, label: Option<&str>) {
    const CAST: usize = 1;
    const NEW: usize = 2;
    const REFORGE: usize = 3;
    const REMOVE: usize = 4;
    const HIDE: usize = 5;
    const ARM: usize = 8;
    const DISARM: usize = 9;
    const RUN: usize = 10;
    const LOOK: usize = 11;
    const UNSURE_OFF: usize = 12;
    const RETRY: usize = 13;
    const OWN_WORD: usize = 14;
    const STOP: usize = 100;
    // Plus its place among the strays, so each has an id of its own.
    const STRAY: usize = 1000;
    // Plus its place among those still to be switched off.
    const OWED: usize = 2000;
    // Plus its place among them, for the human's word that it is off.
    const OWED_SELF: usize = 3000;
    // Plus its place among the armed stones of projects with no tile.
    const UNSEEN: usize = 4000;
    let Some((stone, casting, armed, cloud)) = app::with_app(|a| {
        let stone = label.and_then(|l| a.any_stone(key, l));
        let casting = label.map(|l| a.casting(key, l)).unwrap_or_default();
        let armed = stone
            .as_ref()
            .filter(|s| errand::clocked(s))
            .map(|s| a.armed(key, s).is_some());
        let of_cloud = stone.as_ref().filter(|s| s.cloud());
        let cloud = CloudMenu {
            stone: of_cloud.is_some(),
            odd: of_cloud.and_then(|s| a.cloud_odd(key, s)),
            left: label.and_then(|l| a.cloud_owed_of(key, l)),
            strays: a.cloud_strays(key),
            owed: a.cloud_owed(),
            unseen: a.cloud_unseen(),
            as_of: a.cloud_as_of(),
            shown: a.cloud_relevant(key),
        };
        (stone, casting, armed, cloud)
    }) else {
        return;
    };
    let mut items = Vec::new();
    match &stone {
        Some(s) => {
            items.push(Item::Disabled(format!(
                "{}\t{}",
                s.label,
                runeword::name(&s.label)
            )));
            if !casting.is_empty() {
                items.extend(casting.iter().enumerate().map(|(i, (_, at))| {
                    Item::action(STOP + i, format!("Stop {} ({at})", s.label))
                }));
            } else if s.steps.is_ok() {
                // Said in full on a cloud stone: its menu is what a click
                // opens, and its work is otherwise the cloud's.
                let cast = if cloud.stone { "Cast once on this PC" } else { "Cast" };
                items.push(Item::action(CAST, cast));
            }
            match (cloud.odd, armed) {
                (Some(Odd::Arming), _) => {
                    items.push(Item::Disabled("Being armed in the cloud".into()));
                }
                (Some(Odd::Unsure), _) => {
                    items.push(Item::Disabled("May be armed in the cloud".into()));
                    items.push(Item::action(LOOK, "Ask the cloud"));
                    items.push(Item::action(UNSURE_OFF, "Switch off in the cloud"));
                    items.extend(Odd::Unsure.own_word().map(|w| Item::action(OWN_WORD, w)));
                }
                (Some(Odd::Leaving), _) => {
                    items.push(Item::Disabled("Still on in the cloud".into()));
                    items.push(Item::action(RETRY, "Try again to switch it off"));
                    // Switched off or deleted on the web meanwhile, only
                    // the cloud's list can say so.
                    items.push(Item::action(LOOK, "Ask the cloud"));
                    items.extend(Odd::Leaving.own_word().map(|w| Item::action(OWN_WORD, w)));
                }
                (Some(Odd::Changed), _) => {
                    items.push(Item::Disabled(
                        "Changed: switched off in the cloud within a minute".into(),
                    ));
                }
                (None, Some(true)) if cloud.stone => {
                    items.push(Item::action(RUN, "Run now in the cloud"));
                    items.push(Item::action(DISARM, "Disarm and switch off in the cloud"));
                }
                (None, Some(true)) => items.push(Item::action(DISARM, "Disarm")),
                (None, Some(false)) => items.push(Item::action(ARM, "Arm...")),
                (None, None) => {}
            }
            if s.source == Source::BuiltIn {
                items.push(Item::action(HIDE, "Put away"));
            } else {
                items.push(Item::action(REFORGE, "Change with the Runesmith"));
                items.push(Item::action(REMOVE, "Remove"));
            }
        }
        None => {
            items.push(Item::action(NEW, "Make a new stone"));
            // The cloud's own list, for a tome that has anything there.
            let any = !cloud.strays.is_empty() || !cloud.owed.is_empty();
            if cloud.shown || any || !cloud.unseen.is_empty() {
                items.push(Item::Separator);
                items.push(Item::Disabled(match &cloud.as_of {
                    Some(when) => format!("Cloud schedules, as the cloud said {when}"),
                    None => "Cloud schedules, the cloud not asked yet".into(),
                }));
                // Disarmed here and not yet off there: the account's, so
                // every tome shows them until the cloud says they are off.
                if !cloud.owed.is_empty() {
                    items.push(Item::Disabled("Still on in the cloud:".into()));
                }
                items.extend(cloud.owed.iter().enumerate().map(|(i, (_, name))| {
                    Item::action(OWED + i, format!("Try again to switch off {name}"))
                }));
                // Deleted on the web, with a list too long to show it:
                // only the human's word settles it.
                items.extend(cloud.owed.iter().enumerate().map(|(i, (_, name))| {
                    Item::action(OWED_SELF + i, format!("I switched off {name} myself..."))
                }));
                // Armed in a project that was closed since: no tome of
                // its own shows it, so every tome's header does.
                if !cloud.unseen.is_empty() {
                    items.push(Item::Disabled("Armed in a project that is not open:".into()));
                }
                items.extend(cloud.unseen.iter().enumerate().map(|(i, (_, name))| {
                    Item::action(UNSEEN + i, format!("Switch off {name}..."))
                }));
                if !cloud.strays.is_empty() {
                    items.push(Item::Disabled(
                        "Running with no stone here, maybe another Horadric's:".into(),
                    ));
                }
                items.extend(
                    cloud
                        .strays
                        .iter()
                        .enumerate()
                        .map(|(i, (_, name))| Item::action(STRAY + i, format!("Switch off {name}..."))),
                );
                items.push(Item::action(LOOK, "Ask the cloud again"));
            }
        }
    }
    let Some(picked) = menu::popup(&items) else {
        return;
    };
    let label = stone.as_ref().map(|s| s.label.as_str());
    match (picked, label) {
        // Cast once by hand, armed or not: as any stone, asked first. Not
        // as a click, which would open this menu again on a cloud stone.
        // The pick is only there while none is cast.
        (CAST, Some(l)) => cast_by_hand(key, l),
        (ARM, Some(l)) => errand::ask_to_arm(key, l),
        (DISARM, Some(l)) => {
            app::with_app(|a| a.arm(key, l, false));
        }
        (RUN, Some(l)) => {
            app::with_app(|a| a.cloud_run(key, l));
        }
        (LOOK, _) => {
            app::with_app(|a| a.cloud_look(key, true));
        }
        (UNSURE_OFF, Some(l)) => {
            app::with_app(|a| a.cloud_unsure_off(key, l));
        }
        (RETRY, Some(_)) => {
            if let Some(id) = &cloud.left {
                app::with_app(|a| a.cloud_retry_one(id));
            }
        }
        (OWN_WORD, Some(l)) => match cloud.odd {
            Some(Odd::Unsure) => not_armed(key, l),
            Some(Odd::Leaving) => {
                if let Some(id) = &cloud.left {
                    off_myself(id, l);
                }
            }
            _ => {}
        },
        (p, None) if p >= UNSEEN => {
            if let Some((ck, name)) = cloud.unseen.get(p - UNSEEN) {
                unseen_off(ck, name);
            }
        }
        (p, None) if p >= OWED_SELF => {
            if let Some((id, name)) = cloud.owed.get(p - OWED_SELF) {
                off_myself(id, name);
            }
        }
        (p, None) if p >= OWED => {
            if let Some((id, _)) = cloud.owed.get(p - OWED) {
                app::with_app(|a| a.cloud_retry_one(id));
            }
        }
        (p, None) if p >= STRAY => {
            if let Some((id, name)) = cloud.strays.get(p - STRAY) {
                stray_off(key, id, name);
            }
        }
        (NEW, _) => {
            app::with_app(|a| a.start_runesmith(key, None));
        }
        (REFORGE, Some(l)) => {
            app::with_app(|a| a.start_runesmith(key, Some(l)));
        }
        (REMOVE, Some(l)) => {
            if let Some(s) = &stone {
                remove(key, l, s.source)
            }
        }
        (HIDE, Some(l)) => {
            app::with_app(|a| a.hide_stone(Some(l)));
        }
        (p, Some(l)) if p >= STOP => {
            if let Some((on, _)) = casting.get(p - STOP) {
                app::with_app(|a| match on {
                    Some(id) => a.stop_runeword(id),
                    None => a.stop_project_runeword(key, l),
                });
            }
        }
        _ => {}
    }
}

/// Asks once, then switches off a schedule that runs with no stone here.
/// The dev build and the installed Horadric share the account and the
/// repository, so one's armed stone is the other's stray, and by the
/// cloud's list alone the two cannot be told apart.
fn stray_off(key: &str, id: &str, name: &str) {
    let text = "No stone in this Horadric holds this schedule. Another Horadric on this \
                account that works on the same repository, such as a dev build beside the \
                installed one or another PC, may have armed it and would still show it as \
                armed.\n\nSwitched off, it fires no more. It cannot be switched on again \
                from here.";
    let pressed = app::ask(&Dialog {
        tone: Tone::Warning,
        title: &format!("Switch off {name}?"),
        text,
        buttons: &["Not now", "Switch off"],
        default: 0,
        check: None,
    });
    if pressed == Some(1) {
        app::with_app(|a| a.cloud_stray_off(key, id));
    }
}

/// Asks once, then takes the human's word that they switched this owed
/// schedule off themselves. No call to the cloud: where its list is too
/// long to be read whole, nothing else ever settles a schedule deleted
/// on the web, and its stone could not be armed again.
fn off_myself(id: &str, name: &str) {
    let web = cloud_stones::WEB;
    let text = format!(
        "Look at {web} first: the schedule should be off or deleted there.\n\nOn your word \
         Horadric stops trying to switch it off and no longer shows it as still on. The cloud \
         is not asked. If it is on after all, it keeps firing under your account, with \
         nothing here to say so."
    );
    let pressed = app::ask(&Dialog {
        tone: Tone::Warning,
        title: &format!("Did you switch off {name} yourself?"),
        text: &text,
        buttons: &["Not now", "It is off"],
        default: 0,
        check: None,
    });
    if pressed == Some(1) {
        app::with_app(|a| a.cloud_owed_forget(id));
    }
}

/// Asks once, then takes the human's word that the stone whose arming
/// was never answered made no schedule. No call to the cloud.
fn not_armed(key: &str, label: &str) {
    let web = cloud_stones::WEB;
    let text = format!(
        "Look at {web} first: no schedule named \"{}{label}\" should run there for this \
         repository.\n\nOn your word Horadric forgets that it asked for one, and the stone \
         can be armed again. The cloud is not asked. If one was made after all, it keeps \
         firing under your account.",
        runeword::Armed::NAMED
    );
    let pressed = app::ask(&Dialog {
        tone: Tone::Warning,
        title: &format!("Was {label} not armed?"),
        text: &text,
        buttons: &["Not now", "It was not armed"],
        default: 0,
        check: None,
    });
    if pressed == Some(1) {
        app::with_app(|a| a.cloud_unsure_forget(key, label));
    }
}

/// Asks once, then disarms a cloud stone of a project that has no tile
/// and switches its schedule off. Closing a project switches nothing off
/// by itself: this is where the human chooses to.
fn unseen_off(ck: &str, name: &str) {
    let text = "Its project is not open in Horadric, and its schedule fires in Claude's cloud \
                all the same. Leave it, and it keeps running and shows on its stone when the \
                project is opened again.\n\nSwitched off, the stone is disarmed and fires no \
                more.";
    let pressed = app::ask(&Dialog {
        tone: Tone::Warning,
        title: &format!("Switch off {name}?"),
        text,
        buttons: &["Leave it running", "Switch off"],
        default: 0,
        check: None,
    });
    if pressed == Some(1) {
        app::with_app(|a| a.cloud_unseen_off(ck));
    }
}

/// What a stone's menu, or the tome's, knows of the cloud.
struct CloudMenu {
    /// The stone is a cloud stone.
    stone: bool,
    /// Why it is neither plainly armed nor plainly not.
    odd: Option<Odd>,
    /// The trigger it left behind that is not switched off yet.
    left: Option<String>,
    /// The triggers still to be switched off, as id and name.
    owed: Vec<(String, String)>,
    /// The armed cloud stones of projects with no tile, as project key
    /// with label and what the human reads.
    unseen: Vec<(String, String)>,
    /// This repository's schedules that fire with no stone here, as id
    /// and name.
    strays: Vec<(String, String)>,
    /// When the cloud was last asked, in words.
    as_of: Option<String>,
    /// The project has a cloud stone, so its tome shows the cloud's list.
    shown: bool,
}

/// Asks, then takes the stone of this label out of the file it is written
/// in, which `source` names.
fn remove(key: &str, label: &str, source: Source) {
    let file = match source {
        Source::Global => "runewords.json, which every project shares",
        _ => "this project's .horadric/config.json",
    };
    let text = format!("It is taken out of {file}. The rest of the file stays as it is.");
    let pressed = app::ask(&Dialog {
        tone: Tone::Warning,
        title: &format!("Remove {label}?"),
        text: &text,
        buttons: &["Keep it", "Remove"],
        default: 0,
        check: None,
    });
    if pressed != Some(1) {
        return;
    }
    app::with_app(|a| {
        if let Err(e) = a.remove_stone(key, label) {
            a.toasts
                .show(Kind::Failed, &format!("Cannot remove {label}"), &e);
        }
    });
}

/// A finished command's files, which nothing reads again.
fn forget_files(file: &str) {
    for ext in ["exit", "log"] {
        let _ = std::fs::remove_file(format!("{file}.{ext}"));
    }
}

/// A session as a reviewer is told of it.
fn subject(s: &Session) -> Subject {
    Subject {
        name: s.label().to_string(),
        dir: s
            .worktree
            .as_ref()
            .map_or_else(|| s.cwd.clone(), |w| w.path.clone()),
        branch: s.worktree.as_ref().map(|w| w.branch.clone()),
    }
}

impl App {
    /// Merges the branch of a session's own worktree, the merge rune. None
    /// when it has no branch of its own.
    fn merge_session(&mut self, s: &Session) -> Option<bool> {
        let w = s.worktree.as_ref()?;
        Some(self.merge(&Merge {
            main: PathBuf::from(&w.main),
            branch: w.branch.clone(),
            title: s.label().to_string(),
        }))
    }

    /// The main working tree of a session's repository, where a reviewer
    /// of its work starts.
    fn main_tree(&self, s: &Session) -> PathBuf {
        s.worktree
            .as_ref()
            .map(|w| PathBuf::from(&w.main))
            .or_else(|| self.project_dir(&project_key(s)))
            .unwrap_or_else(|| PathBuf::from(&s.cwd))
    }

    /// Starts a reviewer named `name` in `main`, told `prompt`. Its id, or
    /// None when it could not start, which a notification says.
    fn start_reviewer(&mut self, name: &str, main: PathBuf, prompt: String) -> Option<String> {
        let id = self.unique_id("review");
        let spec = SessionSpec {
            id: Some(id.clone()),
            name: Some(name.to_string()),
            prompt: Some(prompt),
            quiet: true,
            ..SessionSpec::new(main, self.chat_sessions)
        };
        if let Err(e) = self.start_session(spec) {
            eprintln!("horadric: cannot start the reviewer: {e}");
            self.toasts
                .show(Kind::Failed, "Cannot start the reviewer", &e);
            return None;
        }
        Some(id)
    }
}
