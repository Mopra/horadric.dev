//! Looks at project folders without ever waiting long for one. A folder
//! on a sleeping network drive, a stopped WSL or a cloud drive can hold a
//! file call for minutes, and no file call takes a deadline. So each look
//! runs on a thread of its own, whoever asks waits a moment at most, and a
//! folder that does not answer is served as last known.
//!
//! A folder overdue is not waited for again, and gets no second thread,
//! until its look comes back. News that comes after nobody waits for it
//! wakes the app.

use std::collections::{BTreeMap, HashMap};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, LazyLock, Mutex};
use std::thread;
use std::time::{Duration, Instant};

pub use horadric_memory::reach::Standing;

/// How long a look that came to nothing is left before the next one.
const RETRY: Duration = Duration::from_secs(5);

/// What is known of whether a folder answers, by every kind of look:
/// where one hangs, another would only wait as well.
#[derive(Default)]
struct Contact {
    /// The looks waiting for the folder, by number, and when each is
    /// overdue. Counted, since one coming back says nothing of the rest.
    out: Vec<(u64, Instant)>,
    /// The last look found its drive or share gone.
    away: bool,
}

impl Contact {
    fn overdue(&self, now: Instant) -> bool {
        self.out.iter().any(|(_, due)| *due <= now)
    }
}

static CONTACTS: Mutex<BTreeMap<String, Contact>> = Mutex::new(BTreeMap::new());

fn contact<R>(key: &str, f: impl FnOnce(&mut Contact) -> R) -> Option<R> {
    let mut held = CONTACTS.lock().ok()?;
    let c = held.entry(key.to_string()).or_default();
    let r = f(c);
    if c.out.is_empty() && !c.away {
        held.remove(key);
    }
    Some(r)
}

fn overdue(key: &str) -> bool {
    contact(key, |c| c.overdue(Instant::now())).unwrap_or(false)
}

/// Whether `dir` does not answer, so a file call there would hang or
/// fail. Known from the looks made before, so this never waits.
pub fn silent(dir: &Path) -> bool {
    let key = crate::project::normalise(&dir.to_string_lossy());
    contact(&key, |c| c.away || c.overdue(Instant::now())).unwrap_or(false)
}

/// How `dir` stands, noted for [`silent`]. For a thread nobody waits for.
pub fn reach(dir: &Path) -> Standing {
    let standing = horadric_memory::reach::standing(dir);
    let key = crate::project::normalise(&dir.to_string_lossy());
    contact(&key, |c| c.away = standing == Standing::Away);
    standing
}

/// How `dir` stands now, for the thread that draws: [`Standing::Away`]
/// when it does not say in a moment.
pub fn stands(dir: &Path) -> Standing {
    let key = crate::project::normalise(&dir.to_string_lossy());
    let now = Instant::now();
    look_whether_up(&key, dir);
    STANDS.wait([key.as_str()]);
    STANDS
        .last(&key)
        .filter(|(_, at)| *at + JUST_NOW >= now)
        .map_or(Standing::Away, |(s, _)| s)
}

/// Has [`stands`] know all of `dirs` at the cost of one wait.
pub fn look_at(dirs: &[PathBuf]) {
    let keys: Vec<String> = dirs
        .iter()
        .map(|d| crate::project::normalise(&d.to_string_lossy()))
        .collect();
    for (key, dir) in keys.iter().zip(dirs) {
        look_whether_up(key, dir);
    }
    STANDS.wait(keys.iter().map(String::as_str));
}

/// Whether `dir` answered the last time it was looked at, for
/// [`nudge`]'s look.
pub fn answers(dir: &Path) -> bool {
    let key = crate::project::normalise(&dir.to_string_lossy());
    !silent(dir) && matches!(STANDS.last(&key), Some((Standing::Up, _)))
}

/// Whether it was known, when `dir` was last looked at, that it is there
/// or that it is not, for [`nudge`]'s look: files there can be asked for.
pub fn settled(dir: &Path) -> bool {
    let key = crate::project::normalise(&dir.to_string_lossy());
    !silent(dir) && matches!(STANDS.last(&key), Some((Standing::Up | Standing::Gone, _)))
}

/// Why nothing can be started in `dir` now, if so.
pub fn can_start(dir: &Path) -> Result<(), String> {
    match stands(dir) {
        Standing::Up => Ok(()),
        Standing::Gone => Err(format!("There is no folder {}", dir.display())),
        Standing::Away => Err(format!(
            "{} does not answer. Try again in a moment.",
            dir.display()
        )),
    }
}

/// [`stands`] on the thread that draws, [`reach`] on any other.
pub fn look_now(dir: &Path) -> Standing {
    match crate::project::is_drawing() {
        true => stands(dir),
        false => reach(dir),
    }
}

/// Whether a program can be started in `dir`, asked before it is, on any
/// thread: see `horadric_memory::reach::standing`. The thread that draws
/// waits a moment at most.
pub fn reachable(dir: &Path) -> Result<(), String> {
    if crate::project::is_drawing() {
        can_start(dir)?;
        return match programs_start() {
            true => Ok(()),
            false => Err("no program can be started just now".into()),
        };
    }
    match reach(dir) {
        Standing::Up => Ok(()),
        _ => Err(format!("cannot reach {}", dir.display())),
    }
}

/// What `look` finds of the file `path` in the project folder `dir`, read
/// for the thread that draws: as last known while the folder does not
/// answer, None when it never did.
pub fn in_file<T: Clone + Send + 'static>(
    looks: &'static Looks<T>,
    dir: &Path,
    path: &Path,
    look: impl FnOnce(&Path) -> T + Send + 'static,
) -> Option<T> {
    let key = path.to_string_lossy().into_owned();
    let folder = crate::project::normalise(&dir.to_string_lossy());
    let (dir, path) = (dir.to_path_buf(), path.to_path_buf());
    looks.ask_in(&folder, &key, move |_| {
        // An unreachable file reads like one that is not there.
        if reach(&dir) == Standing::Away {
            return None;
        }
        let got = look(&path);
        (reach(&dir) != Standing::Away).then_some(got)
    });
    looks.wait([key.as_str()]);
    looks.last(&key).map(|(got, _)| got)
}

/// Whether `path` in the folder `dir` is a folder itself, false until it
/// answers.
pub fn is_folder(dir: &Path, path: &Path) -> bool {
    static FOLDERS: LazyLock<Looks<bool>> = LazyLock::new(|| Looks::new(FILES_GRACE, |_, _| false));
    in_file(&FOLDERS, dir, path, Path::is_dir).unwrap_or(false)
}

/// Whether programs start at once. A start in a folder that died a moment
/// ago holds up every other in this process, and one from the thread that
/// draws would hang the app. Tried with a program that is not there, which
/// waits in the same line and starts nothing.
pub fn programs_start() -> bool {
    // No folder's key.
    const LINE: &str = "\0start";
    static STARTS: LazyLock<Looks<()>> = LazyLock::new(|| Looks::new(FILES_GRACE, |_, _| false));
    let now = Instant::now();
    STARTS.ask(LINE, || {
        let none = std::env::temp_dir().join("horadric-no-such-program.exe");
        let _ = std::process::Command::new(none).spawn();
        Some(())
    });
    STARTS.wait([LINE]);
    STARTS
        .last(LINE)
        .is_some_and(|(_, at)| at + JUST_NOW >= now)
}

/// Has `dir` count as away until it is looked at again.
#[cfg(test)]
pub fn seem_away(dir: &Path) {
    let key = crate::project::normalise(&dir.to_string_lossy());
    contact(&key, |c| c.away = true);
}

/// Looks whether `dir` answers again, without waiting. The app hears of
/// it once it does.
pub fn nudge(dir: &Path) {
    look_whether_up(&crate::project::normalise(&dir.to_string_lossy()), dir);
}

fn look_whether_up(key: &str, dir: &Path) {
    let dir = dir.to_path_buf();
    STANDS.ask(key, move || Some(reach(&dir)));
}

/// A look begun this long before it was asked for still counts as now.
const JUST_NOW: Duration = Duration::from_secs(1);

static STANDS: LazyLock<Looks<Standing>> = LazyLock::new(|| {
    Looks::new(FILES_GRACE, |old, new| {
        old != Some(&Standing::Up) && *new == Standing::Up
    })
});

/// The longest anything is given to answer.
const PATIENCE: Duration = Duration::from_secs(30);

/// How long to give something that got `first` and failed `fails` times
/// since it last answered. A slow repository gets there in the end.
fn patience(first: Duration, fails: u32) -> Duration {
    first
        .saturating_mul(2u32.saturating_pow(fails))
        .min(PATIENCE.max(first))
}

/// What a look knows of itself while it runs.
pub struct Turn {
    folder: String,
    id: u64,
    fails: u32,
}

impl Turn {
    /// The folder answered. What still takes time is not the folder's
    /// doing, so other looks there go on.
    pub fn up(&self) {
        contact(&self.folder, |c| c.out.retain(|(id, _)| *id != self.id));
    }

    /// How long to give a program that got `first` at the first try.
    pub fn patience(&self, first: Duration) -> Duration {
        patience(first, self.fails)
    }
}

/// One kind of look, by folder as [`crate::project::normalise`] spells it.
pub struct Looks<T> {
    held: Mutex<HashMap<String, Look<T>>>,
    came: Condvar,
    /// How long whoever asks waits for a folder that has been answering.
    grace: Duration,
    /// Whether an answer says anything new after the one before it.
    news: fn(Option<&T>, &T) -> bool,
}

struct Look<T> {
    /// What it found, and when it began to look.
    answer: Option<(T, Instant)>,
    /// A thread is looking.
    out: bool,
    /// Someone waits for it, and will see the answer without being told.
    awaited: bool,
    /// The last look took too long or came to nothing.
    slow: bool,
    failed: Option<Instant>,
    /// How many came to nothing since the last answer.
    fails: u32,
}

impl<T> Default for Look<T> {
    fn default() -> Self {
        Look {
            answer: None,
            out: false,
            awaited: false,
            slow: false,
            failed: None,
            fails: 0,
        }
    }
}

impl<T: Send + 'static> Looks<T> {
    pub fn new(grace: Duration, news: fn(Option<&T>, &T) -> bool) -> Looks<T> {
        Looks {
            held: Mutex::new(HashMap::new()),
            came: Condvar::new(),
            grace,
            news,
        }
    }

    /// Starts a look at `key` on a thread, unless one is out or the last
    /// just failed. `look` gives None when it could not tell.
    pub fn ask(&'static self, key: &str, look: impl FnOnce() -> Option<T> + Send + 'static) {
        self.ask_with(key, |_| look());
    }

    /// [`Looks::ask`] for a look that runs a program once the folder
    /// answered.
    pub fn ask_with(
        &'static self,
        key: &str,
        look: impl FnOnce(&Turn) -> Option<T> + Send + 'static,
    ) {
        self.ask_in(key, key, look);
    }

    /// [`Looks::ask_with`] for one of several things in `folder`.
    pub fn ask_in(
        &'static self,
        folder: &str,
        key: &str,
        look: impl FnOnce(&Turn) -> Option<T> + Send + 'static,
    ) {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        if overdue(folder) {
            return;
        }
        let began = Instant::now();
        let turn = {
            let Ok(mut held) = self.held.lock() else {
                return;
            };
            let l = held.entry(key.to_string()).or_default();
            if l.out || l.failed.is_some_and(|at| at.elapsed() < RETRY) {
                return;
            }
            l.out = true;
            l.awaited = false;
            Turn {
                folder: folder.to_string(),
                id: NEXT.fetch_add(1, Ordering::Relaxed),
                fails: l.fails,
            }
        };
        let (id, name) = (turn.id, key.to_string());
        contact(folder, |c| c.out.push((id, began + self.grace)));
        let started = thread::Builder::new()
            .name("horadric-folder".into())
            .spawn(move || {
                // A panic would leave the look out for good.
                let got = catch_unwind(AssertUnwindSafe(|| look(&turn)))
                    .ok()
                    .flatten();
                turn.up();
                self.heard(&name, got, began);
            });
        if started.is_err() {
            contact(folder, |c| c.out.retain(|(i, _)| *i != id));
            self.heard(key, None, began);
        }
    }

    fn heard(&self, key: &str, got: Option<T>, began: Instant) {
        let mut tell = false;
        if let Ok(mut held) = self.held.lock() {
            let l = held.entry(key.to_string()).or_default();
            let newer = l.answer.as_ref().is_some_and(|(_, at)| *at > began);
            match got {
                // Something put in since this look began is not undone.
                Some(_) if newer => {}
                Some(got) => {
                    tell = !l.awaited && (self.news)(l.answer.as_ref().map(|(a, _)| a), &got);
                    l.answer = Some((got, began));
                    l.failed = None;
                    l.fails = 0;
                    l.slow = false;
                }
                None => {
                    l.failed = Some(Instant::now());
                    l.fails = l.fails.saturating_add(1);
                    l.slow = true;
                }
            }
            l.out = false;
            l.awaited = false;
        }
        self.came.notify_all();
        if tell {
            tell_app();
        }
    }

    /// Waits for the looks out at `keys`, all together no longer than the
    /// grace, and not at all for one already overdue.
    pub fn wait<'a>(&self, keys: impl IntoIterator<Item = &'a str>) {
        let deadline = Instant::now() + self.grace;
        let mut left: Vec<&str> = keys.into_iter().collect();
        let Ok(mut held) = self.held.lock() else {
            return;
        };
        loop {
            left.retain(|k| held.get(*k).is_some_and(|l| l.out && !l.slow));
            if left.is_empty() {
                return;
            }
            let now = Instant::now();
            for k in &left {
                if let Some(l) = held.get_mut(*k) {
                    l.awaited = now < deadline;
                    l.slow = now >= deadline;
                }
            }
            if now >= deadline {
                for k in &left {
                    eprintln!("horadric: a project folder does not answer, going on without: {k}");
                }
                return;
            }
            match self.came.wait_timeout(held, deadline - now) {
                Ok((h, _)) => held = h,
                Err(_) => return,
            }
        }
    }

    /// The last answer for `key` and when the look that found it began.
    pub fn last(&self, key: &str) -> Option<(T, Instant)>
    where
        T: Clone,
    {
        self.held.lock().ok()?.get(key)?.answer.clone()
    }

    /// [`Looks::last`], given out once.
    pub fn take(&self, key: &str) -> Option<(T, Instant)> {
        self.held.lock().ok()?.get_mut(key)?.answer.take()
    }

    /// Keeps an answer found without a look.
    pub fn put(&self, key: &str, answer: T) {
        if let Ok(mut held) = self.held.lock() {
            held.entry(key.to_string()).or_default().answer = Some((answer, Instant::now()));
        }
    }

    /// Whether `f` holds for any answer.
    pub fn any(&self, f: impl Fn(&T) -> bool) -> bool {
        self.held.lock().is_ok_and(|h| {
            h.values()
                .any(|l| l.answer.as_ref().is_some_and(|(a, _)| f(a)))
        })
    }
}

/// The app looks again with the late answer in.
fn tell_app() {
    #[cfg(windows)]
    crate::app::folder_answered();
}

/// How long the thread that draws waits for files.
pub const FILES_GRACE: Duration = Duration::from_millis(700);
/// How long what a folder is about is trusted.
const INTRO_FOR: Duration = Duration::from_secs(5);

/// What each folder is about, None for one that is not there.
static INTROS: LazyLock<Looks<Option<String>>> = LazyLock::new(|| {
    Looks::new(FILES_GRACE, |old, new| {
        old.map(Option::is_some) != Some(new.is_some())
    })
});

/// Those of `dirs` that are there, each with the first lines of its
/// README or CLAUDE.md. One that never answered yet is left out.
pub fn there<'a>(dirs: impl IntoIterator<Item = &'a String>) -> Vec<(String, String)> {
    let dirs: Vec<(String, &String)> = dirs
        .into_iter()
        .map(|d| (crate::project::normalise(d), d))
        .collect();
    for (key, dir) in &dirs {
        let old = INTROS
            .last(key)
            .is_none_or(|(_, at)| at.elapsed() >= INTRO_FOR);
        if old {
            let dir = dir.to_string();
            INTROS.ask(key, move || {
                let dir = Path::new(&dir);
                match reach(dir) {
                    Standing::Up => Some(Some(intro(dir))),
                    Standing::Gone => Some(None),
                    Standing::Away => None,
                }
            });
        }
    }
    INTROS.wait(dirs.iter().map(|(k, _)| k.as_str()));
    dirs.into_iter()
        .filter_map(|(key, dir)| Some((dir.clone(), INTROS.last(&key)?.0?)))
        .collect()
}

fn intro(dir: &Path) -> String {
    ["README.md", "CLAUDE.md"]
        .iter()
        .find_map(|f| std::fs::read_to_string(dir.join(f)).ok())
        .map(|t| crate::town::intro_of(&t, 3))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc;

    fn looks(grace: u64) -> &'static Looks<u32> {
        Box::leak(Box::new(Looks::new(
            Duration::from_millis(grace),
            |old, new| old != Some(new),
        )))
    }

    #[test]
    fn folders_that_answer_are_waited_for() {
        let l = looks(20_000);
        l.ask("c:/looks-a", || Some(1));
        l.ask("c:/looks-b", || Some(2));
        l.wait(["c:/looks-a", "c:/looks-b"]);
        assert_eq!(l.last("c:/looks-a").map(|a| a.0), Some(1));
        assert_eq!(l.take("c:/looks-b").map(|a| a.0), Some(2));
        assert!(l.take("c:/looks-b").is_none());
    }

    #[test]
    fn a_look_does_not_undo_what_was_put_in_since_it_began() {
        let l = looks(20_000);
        let (go, held) = mpsc::channel::<()>();
        l.ask("c:/looks-put", move || {
            let _ = held.recv();
            Some(1)
        });
        l.put("c:/looks-put", 2);
        go.send(()).unwrap();
        l.wait(["c:/looks-put"]);
        assert_eq!(l.last("c:/looks-put").map(|a| a.0), Some(2));
    }

    #[test]
    fn folders_that_hang_hold_up_no_other_and_get_one_thread() {
        let l = looks(300);
        let other = looks(20_000);
        static RAN: AtomicUsize = AtomicUsize::new(0);
        let (go, held) = mpsc::channel::<()>();
        let dead = "c:/looks-dead";
        l.put(dead, 7);
        l.ask(dead, move || {
            RAN.fetch_add(1, Ordering::SeqCst);
            let _ = held.recv();
            Some(8)
        });
        l.ask("c:/looks-fine", || Some(1));
        l.wait([dead, "c:/looks-fine"]);
        assert_eq!(l.last("c:/looks-fine").map(|a| a.0), Some(1));
        assert_eq!(l.last(dead).map(|a| a.0), Some(7), "the last known");
        assert!(silent(Path::new(r"C:\looks-dead")));

        // Nothing waits for it again, nor starts another look there.
        let again = || {
            RAN.fetch_add(1, Ordering::SeqCst);
            Some(9)
        };
        l.ask(dead, again);
        other.ask(dead, again);
        let began = Instant::now();
        l.wait([dead]);
        other.wait([dead]);
        assert!(began.elapsed() < Duration::from_millis(250));

        go.send(()).unwrap();
        let late = (0..500).any(|_| {
            thread::sleep(Duration::from_millis(10));
            l.last(dead).map(|a| a.0) == Some(8)
        });
        assert!(late, "the late answer is taken in");
        assert_eq!(RAN.load(Ordering::SeqCst), 1);
        assert!(!silent(Path::new(r"C:\looks-dead")));
    }

    #[test]
    fn folders_stay_silent_until_every_look_is_back() {
        let (a, b) = (looks(20), looks(20));
        let dead = "c:/looks-both";
        let (go_a, held_a) = mpsc::channel::<()>();
        let (go_b, held_b) = mpsc::channel::<()>();
        a.ask(dead, move || held_a.recv().ok().map(|_| 1));
        b.ask(dead, move || held_b.recv().ok().map(|_| 1));
        a.wait([dead]);
        b.wait([dead]);
        let back = |l: &Looks<u32>| {
            (0..500).any(|_| {
                thread::sleep(Duration::from_millis(10));
                l.last(dead).is_some()
            })
        };
        go_a.send(()).unwrap();
        assert!(back(a));
        assert!(silent(Path::new(dead)), "the other still hangs");
        go_b.send(()).unwrap();
        assert!(back(b));
        assert!(!silent(Path::new(dead)));
    }

    #[test]
    fn folders_that_answered_are_not_silent_while_a_program_runs_there() {
        let l = looks(20);
        let slow = "c:/looks-slow";
        let (go, held) = mpsc::channel::<()>();
        l.ask_with(slow, move |turn| {
            turn.up();
            held.recv().ok().map(|_| 1)
        });
        l.wait([slow]);
        thread::sleep(Duration::from_millis(100));
        assert!(!silent(Path::new(slow)));
        go.send(()).unwrap();
    }

    #[test]
    fn folders_get_more_patience_with_each_failure_up_to_a_limit() {
        let first = Duration::from_millis(1500);
        let secs: Vec<f32> = (0..7).map(|n| patience(first, n).as_secs_f32()).collect();
        assert_eq!(secs, [1.5, 3.0, 6.0, 12.0, 24.0, 30.0, 30.0]);
        assert_eq!(patience(first, u32::MAX), PATIENCE);
    }

    #[test]
    fn folders_programs_start_when_nothing_holds_them_up() {
        assert!(programs_start());
        assert!(programs_start());
    }

    #[test]
    fn folders_deleted_are_gone_and_not_silent() {
        let dir = std::env::temp_dir().join(format!("horadric-stands-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(reach(&dir), Standing::Up);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(reach(&dir), Standing::Gone);
        assert!(!silent(&dir));
    }

    #[test]
    fn folders_whose_look_fails_keep_the_last_answer() {
        let l = looks(20_000);
        l.put("c:/looks-odd", 3);
        l.ask("c:/looks-odd", || None);
        l.wait(["c:/looks-odd"]);
        assert_eq!(l.last("c:/looks-odd").map(|a| a.0), Some(3));
        l.ask("c:/looks-panics", || panic!("on purpose"));
        l.wait(["c:/looks-panics"]);
        assert_eq!(l.last("c:/looks-panics").map(|a| a.0), None);
    }
}
