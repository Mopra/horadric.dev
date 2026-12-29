//! Sessions the start could not bring back because something did not
//! answer: a host that runs but says nothing, or a folder on a drive that
//! is away. The agent of a silent host may be at work, so nothing closes
//! it, resumes it or goes on with its conversation beside it, and the app
//! keeps trying to attach. A session whose folder is away is carried on
//! once the folder is back.

use std::collections::HashSet;
use std::io;
use std::mem;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use horadric_core::{HookEvent, Phase, SavedSession};

use super::{hireling, hwnd_of, transcript, App};
use crate::console::{self, Console};
use crate::folders::{self, Standing};
use crate::project::{known_key, made, meet, project_key, unsettled};
use crate::toast::Kind;
use crate::vault::identity;

/// How often the app looks after what did not answer.
const LOOK_EVERY: Duration = Duration::from_secs(5);
/// How often it tries to attach to a silent host by itself.
const ATTACH_EVERY: Duration = Duration::from_secs(30);

const SILENT: &str = "It still runs, but does not answer yet. Trying again.";

/// What the app keeps of what did not answer.
#[derive(Default)]
pub(super) struct Silence {
    attaching: Vec<Attaching>,
    looked: Option<Instant>,
    attached: Option<Instant>,
    /// Silent sessions whose host was not there at the last look.
    missed: HashSet<String>,
    /// This start carries on what ran before it.
    resumes: bool,
}

impl Silence {
    pub(super) fn new(resumes: bool) -> Silence {
        Silence {
            resumes,
            ..Default::default()
        }
    }
}

/// A thread attaching to session `id`'s host.
struct Attaching {
    id: String,
    /// The human waits to see it.
    show: bool,
    how: How,
}

enum How {
    Terminal(Box<SavedSession>, JoinHandle<io::Result<Arc<Console>>>),
    Chat(crate::folio::Attaching),
}

impl How {
    fn is_finished(&self) -> bool {
        match self {
            How::Terminal(_, t) => t.is_finished(),
            How::Chat(a) => a.is_finished(),
        }
    }
}

/// Whether a host runs for session `id`, a terminal's or a chat's.
fn host_runs(id: &str) -> bool {
    let is = |hosts: Vec<String>| hosts.iter().any(|h| h == id);
    is(console::running_hosts()) || is(crate::folio::hosts())
}

/// Those of `absent` that were in `missed` too, which is `absent` after. A
/// host between two connections is missing for a moment, and its session
/// started again then would have two agents.
fn missed_twice(missed: &mut HashSet<String>, absent: HashSet<String>) -> Vec<String> {
    let gone = absent.intersection(missed).cloned().collect();
    *missed = absent;
    gone
}

/// Whether arguments that carry a conversation on, in the same folder or
/// not, may name `held`, a conversation somebody has. One that is not
/// known may be any.
fn names(args: &[String], held: Option<&str>, same_folder: bool) -> bool {
    match held {
        None => true,
        Some(c) => {
            let last = |a: &String| a == "--continue" || a == "-c";
            args.iter().any(|a| a.contains(c)) || (same_folder && args.iter().any(last))
        }
    }
}

impl App {
    /// Whether session `id` has a host that runs but did not answer.
    pub(super) fn still_silent(&self, id: &str) -> bool {
        self.silent.contains(id) && (self.is_attaching(id) || host_runs(id))
    }

    fn is_attaching(&self, id: &str) -> bool {
        self.silence.attaching.iter().any(|a| a.id == id)
    }

    /// [`App::still_silent`], telling the human why nothing happens.
    pub(super) fn refused_silent(&self, id: &str) -> bool {
        let silent = self.still_silent(id);
        if silent {
            self.toasts.show(
                Kind::Failed,
                "Not closed",
                "The session still runs, but does not answer. Click its tile to try again.",
            );
        }
        silent
    }

    /// Why `args`, which carry a conversation on in `dir`, may not start:
    /// the session that has it runs, silent.
    pub(super) fn held_by_silent(&self, args: &[String], dir: &Path) -> Result<(), String> {
        let key = |d: &Path| crate::project::normalise(&d.to_string_lossy());
        let dir = key(dir);
        let held = self.silent.iter().any(|id| {
            let known = self.shared.registry.lock().ok().and_then(|r| {
                let s = r.get(id)?;
                Some((s.claude_session_id.clone(), key(Path::new(&s.cwd))))
            });
            let may = match &known {
                Some((held, cwd)) => names(args, held.as_deref(), *cwd == dir),
                // The Hireling's are in no history.
                None => !hireling::owns(id),
            };
            may && self.still_silent(id)
        });
        match held {
            true => Err(
                "The session with that conversation may still run, but does not answer \
                         yet. Try again in a moment."
                    .into(),
            ),
            false => Ok(()),
        }
    }

    /// Resuming session `id` whose host is silent tries to attach to it
    /// again instead. None when it is not, so it may be resumed.
    pub(super) fn attach_instead(&mut self, id: &str, show: bool) -> Option<String> {
        if !self.silent.contains(id) {
            return None;
        }
        if !self.still_silent(id) {
            self.host_gone(id);
            return None;
        }
        self.attach_again(id, show);
        Some(SILENT.into())
    }

    /// The host of the silent session `id` is gone, and its agent with it,
    /// so it is carried on like one whose host was gone at the start.
    fn host_gone(&mut self, id: &str) {
        self.silent.remove(id);
        self.silence.missed.remove(id);
        if !horadric_core::warriv::comes_back(id, false) {
            self.forget(id);
            return self.reconcile(true);
        }
        let ran = self.paused.get(id).is_some_and(|p| p.running);
        if !ran || !self.silence.resumes {
            return;
        }
        // A hook its agent still posted would read as an agent at work.
        if let Ok(mut r) = self.shared.registry.lock() {
            if r.get(id).is_some_and(|s| s.phase != Phase::Paused) {
                let pause = HookEvent::synthetic(HookEvent::PAUSE);
                r.apply(id, &pause, SystemTime::now());
            }
        }
        self.carry_later.insert(id.to_string());
    }

    fn attach_again(&mut self, id: &str, show: bool) {
        if let Some(a) = self.silence.attaching.iter_mut().find(|a| a.id == id) {
            a.show |= show;
            return;
        }
        let how = if crate::folio::hosts().iter().any(|h| h == id) {
            How::Chat(crate::folio::attach_to(id.to_string()))
        } else if let Some(saved) = self.paused.get(id).cloned() {
            How::Terminal(Box::new(saved.clone()), self.ask_host(id, &saved))
        } else {
            return;
        };
        self.silence.attaching.push(Attaching {
            id: id.to_string(),
            show,
            how,
        });
    }

    fn ask_host(&mut self, id: &str, s: &SavedSession) -> JoinHandle<io::Result<Arc<Console>>> {
        let serial = self.next_serial;
        self.next_serial += 1;
        let notify = self.notify.0 as isize;
        let (id, args, shell) = (id.to_string(), s.args.clone(), s.shell);
        let cwd = PathBuf::from(&s.cwd);
        thread::spawn(move || Console::attach(&id, serial, args, shell, cwd, hwnd_of(notify)))
    }

    /// Connects to every session host still running for this instance,
    /// after a crash, a reload or a Quit that kept them. Each session
    /// carries on where it was, its screen replayed, and its phase read
    /// from its transcript, since its hooks went nowhere while no app ran.
    pub(super) fn attach_hosts(&mut self) {
        // All at once, so silent hosts cost the wait for one.
        let mut asked = Vec::new();
        for id in console::running_hosts() {
            let Some(saved) = self.paused.get(&id).cloned() else {
                eprintln!("horadric: a session host runs for {id}, which is not a saved session");
                continue;
            };
            let attaching = self.ask_host(&id, &saved);
            asked.push((id, saved, attaching));
        }
        for (id, saved, attaching) in asked {
            match console::joined(attaching) {
                Ok(console) => self.host_attached(&id, &saved, console),
                Err(e) => {
                    eprintln!("horadric: cannot attach to {id}: {e}");
                    if e.kind() == io::ErrorKind::TimedOut {
                        self.silent.insert(id);
                    }
                }
            }
        }
        self.reconcile(true);
    }

    fn host_attached(&mut self, id: &str, saved: &SavedSession, console: Arc<Console>) {
        self.paused.remove(id);
        let busy = saved
            .claude_session_id
            .as_deref()
            .filter(|_| !saved.shell)
            .and_then(|claude| transcript::mid_turn(&saved.cwd, claude));
        if let Ok(mut r) = self.shared.registry.lock() {
            let now = SystemTime::now();
            r.apply(id, &HookEvent::synthetic(HookEvent::REGISTER), now);
            // Between turns with agents out is not idle: an account
            // switch would end them.
            let waits = r.get(id).is_some_and(|s| s.loot.waiting_on_own_work());
            if busy == Some(true) || waits {
                r.apply(id, &HookEvent::synthetic("PreToolUse"), now);
            }
            // A prompt it shows is told by no hook again, so what is
            // sent there waits until something sure says there is none.
            if let Some(s) = r.get_mut(id).filter(|_| !saved.shell) {
                let rests = horadric_core::prompts::at_rest(busy, waits, saved.rested);
                s.attached(saved.prompts.clone(), rests, now);
            }
        }
        self.consoles.insert(id.to_string(), console);
    }

    /// Once a second: takes in the hosts that answered, lets go of those
    /// that are gone, and tries again what did not answer.
    pub(super) fn tend_silent(&mut self) {
        if self.frozen || self.reload.is_some() || self.carry_first.is_some() {
            return;
        }
        let (done, out) = mem::take(&mut self.silence.attaching)
            .into_iter()
            .partition(|a| a.how.is_finished());
        self.silence.attaching = out;
        for a in done {
            self.attach_ended(a);
        }
        let due = |at: Option<Instant>, every| at.is_none_or(|at: Instant| at.elapsed() >= every);
        let pictures = crate::folio::late_pictures();
        let none = self.silent.is_empty()
            && pictures.is_empty()
            && self.carry_later.is_empty()
            && self.waiting_pages.is_empty();
        if none || !due(self.silence.looked, LOOK_EVERY) {
            return;
        }
        self.silence.looked = Some(Instant::now());
        for dir in &pictures {
            crate::folders::nudge(dir);
        }
        crate::folio::show_late_pictures();
        self.look_for_pages();
        self.restore_webs();
        self.carry_late();
        if self.silent.is_empty() {
            return;
        }
        let hosts = [console::running_hosts(), crate::folio::hosts()].concat();
        let absent = (self.silent.iter())
            .filter(|id| !hosts.contains(id) && !self.is_attaching(id))
            .cloned()
            .collect();
        for id in missed_twice(&mut self.silence.missed, absent) {
            eprintln!("horadric: the host of {id} is gone");
            self.host_gone(&id);
        }
        // The start tried just before the first look.
        if self.silence.attached.is_none() {
            self.silence.attached = Some(Instant::now());
        }
        if due(self.silence.attached, ATTACH_EVERY) {
            self.silence.attached = Some(Instant::now());
            for id in self.silent.clone() {
                self.attach_again(&id, false);
            }
        }
    }

    fn attach_ended(&mut self, a: Attaching) {
        let Attaching { id, show, how } = a;
        let ended = match how {
            How::Terminal(saved, t) => {
                console::joined(t).map(|c| self.host_attached(&id, &saved, c))
            }
            How::Chat(a) => a.finish().map(|found| self.folio_found(found)),
        };
        match ended {
            Ok(()) => {
                eprintln!("horadric: {id} answers again");
                self.silent.remove(&id);
                self.reconcile(true);
                if show {
                    self.reveal(&id, false);
                }
            }
            // It stays silent until its host is gone, whatever went wrong:
            // its agent may be at work.
            Err(e) => {
                eprintln!("horadric: cannot attach to {id}: {e}");
                if show {
                    self.toasts.show(
                        Kind::Failed,
                        "Still no answer",
                        "The session runs, but does not answer. Horadric keeps trying.",
                    );
                }
            }
        }
    }

    /// Whether a session may start in `cwd`: the folder is there, and it
    /// is known which project it is in. The agent is told that for life,
    /// and would work on another project's quests by a wrong guess.
    pub(super) fn may_start(&self, id: &str, cwd: &Path) -> Result<(), String> {
        folders::can_start(cwd)?;
        if !folders::programs_start() {
            return Err(
                "Windows is still busy starting another program. Try again in a moment.".into(),
            );
        }
        if let Some((w, _)) = self.new_trees.get(id) {
            made(w);
        }
        if let Ok(r) = self.shared.registry.lock() {
            if let Some(w) = r.get(id).and_then(|s| s.worktree.as_ref()) {
                made(w);
            }
        }
        let dir = cwd.to_string_lossy();
        meet([&*dir]);
        if unsettled(&known_key(&dir)) {
            return Err(format!(
                "Git has not said yet which project {dir} is in. Try again in a moment."
            ));
        }
        identity::of_project(cwd)?;
        Ok(())
    }

    /// Whether the paused session `id` can resume by its project's quest
    /// list: one that holds a quest is told so and works on without asking,
    /// and only the list, read by this Horadric, says which hold one.
    pub(super) fn list_read(&self, id: &str) -> bool {
        let agent = (self.paused.get(id)).is_some_and(|p| !p.shell && p.ssh.is_none());
        if !agent || hireling::owns(id) {
            return true;
        }
        let key = (self.shared.registry.lock().ok()).and_then(|r| r.get(id).map(project_key));
        key.is_some_and(|k| self.tasks.read_lately(&k))
    }

    /// Whether session `id` cannot resume now but may later, as its folder
    /// is away, its project or whose logins it gets not known yet, or the
    /// project's quest list not read. It is kept as running, and
    /// carried on then.
    pub(super) fn carries_later(&mut self, id: &str) -> bool {
        let Some(cwd) = self.paused.get(id).map(|p| p.cwd.clone()) else {
            return false;
        };
        let later = folders::stands(Path::new(&cwd)) == Standing::Away
            || unsettled(&known_key(&cwd))
            || !folders::programs_start()
            || !self.list_read(id)
            || identity::of_project(Path::new(&cwd)).is_err();
        if later {
            self.carry_later.insert(id.to_string());
        }
        later
    }

    /// Carries on the sessions whose folder is back.
    fn carry_late(&mut self) {
        let mut back = Vec::new();
        for id in &self.carry_later {
            let Some(cwd) = self.paused.get(id).map(|p| p.cwd.clone()) else {
                // Resumed or closed meanwhile.
                back.push(id.clone());
                continue;
            };
            let dir = Path::new(&cwd);
            folders::nudge(dir);
            if folders::answers(dir)
                && !unsettled(&known_key(&cwd))
                && folders::programs_start()
                && self.list_read(id)
                && identity::of_project(dir).is_ok()
            {
                back.push(id.clone());
            }
        }
        if back.is_empty() {
            return;
        }
        self.carry_later.retain(|id| !back.contains(id));
        self.carry_on(&back, None);
        self.refresh_settings();
    }

    /// A chat that ended to start again and could not, its folder away for
    /// one: its tile stays, paused, for a click to try again.
    pub(super) fn keep_paused(&mut self, id: &str, args: Vec<String>) {
        if self.paused.contains_key(id) {
            return;
        }
        self.folio_args.insert(id.to_string(), args);
        self.folio_gone(id);
    }
}

/// Whether nothing is kept under the project `key`: it is only a guess
/// for a folder that has not answered, and no earlier run kept it.
pub(super) fn passing(
    key: &str,
    kept: impl Fn(&str) -> bool,
    guess: impl Fn(&str) -> bool,
) -> bool {
    !kept(key) && guess(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_guessed_project_is_never_saved() {
        let guess = |k: &str| k.starts_with("c:/away");
        let kept = |k: &str| k == "c:/away/old";
        assert!(passing("c:/away/tree", kept, guess));
        assert!(!passing("c:/away/old", kept, guess), "an earlier run's");
        assert!(!passing("c:/app", kept, guess));
    }

    #[test]
    fn a_host_is_gone_only_once_it_was_missed_twice_running() {
        let set = |ids: &[&str]| ids.iter().map(|s| s.to_string()).collect::<HashSet<_>>();
        let mut missed = HashSet::new();
        assert!(missed_twice(&mut missed, set(&["a"])).is_empty());
        assert!(
            missed_twice(&mut missed, set(&["b"])).is_empty(),
            "a is back"
        );
        assert!(missed_twice(&mut missed, set(&["a"])).is_empty());
        assert_eq!(missed_twice(&mut missed, set(&["a", "b"])), ["a"]);
    }

    #[test]
    fn a_silent_sessions_conversation_is_not_carried_on() {
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let resume = args(&["--resume", "abc"]);
        assert!(names(&resume, Some("abc"), false));
        assert!(!names(&resume, Some("def"), true));
        assert!(names(&resume, None, false), "nobody knows which it has");
        assert!(names(&args(&["-c"]), Some("abc"), true));
        assert!(!names(&args(&["-c"]), Some("abc"), false));
    }
}
