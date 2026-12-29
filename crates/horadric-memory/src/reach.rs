//! Whether a project's folder can be reached. One on a share or a drive
//! that went away fails at once or holds a file call for minutes, and
//! neither says that the folder is gone.

use std::collections::BTreeMap;
use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// How a folder stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    Up,
    /// Its drive or share answers, and says there is no such folder.
    Gone,
    /// Its drive or share does not answer, so nothing is known of it.
    Away,
}

/// How `dir` stands now. Takes as long as the drive does, so never on a
/// thread somebody waits for.
///
/// Asked before any program is started in the folder: Windows opens the
/// folder while the start holds a lock of the whole process, and every
/// other start waits as long as a dead folder does.
pub fn standing(dir: &Path) -> Standing {
    judge(std::fs::metadata(dir).map(|m| m.is_dir()), || {
        root(dir).is_none_or(|r| std::fs::metadata(r).is_ok())
    })
}

/// A share that is not there says "not found" like a folder that is not,
/// so the root is asked too before a folder counts as gone.
fn judge(found: io::Result<bool>, root_up: impl Fn() -> bool) -> Standing {
    match found.map_err(|e| e.kind()) {
        Ok(true) => Standing::Up,
        // A file, or a name no folder can have.
        Ok(false) | Err(ErrorKind::InvalidFilename | ErrorKind::InvalidInput) => Standing::Gone,
        Err(ErrorKind::NotFound | ErrorKind::NotADirectory) if root_up() => Standing::Gone,
        Err(_) => Standing::Away,
    }
}

/// The drive or share `dir` is on, None for a relative path.
fn root(dir: &Path) -> Option<PathBuf> {
    let root: PathBuf = dir
        .components()
        .take_while(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
        .collect();
    (!root.as_os_str().is_empty()).then_some(root)
}

/// How many looks are overdue, by the drive or share they are on.
static OVERDUE: Mutex<BTreeMap<PathBuf, usize>> = Mutex::new(BTreeMap::new());

/// Marks a look overdue until it is back. Whichever comes second, the
/// look or its mark, takes the mark away again.
struct Late {
    on: PathBuf,
    settled: bool,
}

impl Late {
    /// The first of the two only notes that it came. `n` is what the one
    /// who came first adds: 1 for the mark, 0 for the look.
    fn settle(state: &Mutex<Late>, n: usize) {
        let (Ok(mut late), Ok(mut overdue)) = (state.lock(), OVERDUE.lock()) else {
            return;
        };
        if !late.settled {
            late.settled = true;
            if n > 0 {
                *overdue.entry(late.on.clone()).or_default() += n;
            }
        } else if n == 0 {
            if let Some(left) = overdue.get_mut(&late.on) {
                *left -= 1;
            }
            overdue.retain(|_, left| *left > 0);
        }
    }
}

/// What `look` finds in `dir`, on a thread of its own, None when that
/// takes longer than `limit`. While one look is overdue no other is made
/// on that drive or share: hundreds of folders there would each cost the
/// wait, and a thread.
pub fn within<T: Send + 'static>(
    dir: &Path,
    limit: Duration,
    look: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let on = root(dir).unwrap_or_default();
    if OVERDUE.lock().is_ok_and(|o| o.contains_key(&on)) {
        return None;
    }
    let state = Arc::new(Mutex::new(Late { on, settled: false }));
    let (tx, rx) = mpsc::channel();
    let theirs = Arc::clone(&state);
    thread::Builder::new()
        .name("horadric-reach".into())
        .spawn(move || {
            let got = look();
            Late::settle(&theirs, 0);
            let _ = tx.send(got);
        })
        .ok()?;
    let got = rx.recv_timeout(limit);
    if matches!(got, Err(RecvTimeoutError::Timeout)) {
        Late::settle(&state, 1);
        eprintln!("horadric: a folder does not answer: {}", dir.display());
    }
    got.ok()
}

/// How long the memory waits for a folder.
const PATIENCE: Duration = Duration::from_secs(3);

/// Whether the memory may read in `dir`, or start git there: an error
/// while it cannot be reached. A folder that is gone holds nobody up.
pub fn open(dir: &Path) -> Result<(), String> {
    let folder = dir.to_path_buf();
    match within(dir, PATIENCE, move || standing(&folder)) {
        Some(Standing::Up | Standing::Gone) => Ok(()),
        _ => Err(format!("{} does not answer", dir.display())),
    }
}

/// [`within`] with the memory's patience.
pub(crate) fn soon<T: Send + 'static>(
    dir: &Path,
    look: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    within(dir, PATIENCE, look)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn a_folder_is_gone_only_when_its_drive_says_so() {
        let not = |k: ErrorKind| Err(io::Error::from(k));
        assert_eq!(judge(Ok(true), || true), Standing::Up);
        assert_eq!(judge(not(ErrorKind::NotFound), || true), Standing::Gone);
        assert_eq!(judge(not(ErrorKind::NotFound), || false), Standing::Away);
        assert_eq!(judge(not(ErrorKind::TimedOut), || true), Standing::Away);
        assert_eq!(
            judge(not(ErrorKind::NotADirectory), || false),
            Standing::Away
        );
    }

    #[test]
    fn a_deleted_folder_on_this_disk_is_gone() {
        let dir = std::env::temp_dir().join(format!("horadric-reach-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(standing(&dir), Standing::Up);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(standing(&dir), Standing::Gone);
    }

    #[cfg(windows)]
    #[test]
    fn a_share_is_one_root_in_either_spelling() {
        let of = |p: &str| root(Path::new(p));
        assert!(of("//acme/files/a").is_some());
        assert_eq!(of("//acme/files/a"), of(r"\\acme\files\b\c"));
        assert_ne!(of("//acme/files/a"), of("//acme/other/a"));
        assert_eq!(of("app"), None);
    }

    #[test]
    fn a_dead_share_costs_one_wait_and_holds_up_no_other() {
        let (go, held) = mpsc::channel::<()>();
        let (dead, live) = match cfg!(windows) {
            true => ("//dead/share/a", "//live/share/a"),
            // Off Windows all is one root.
            false => return,
        };
        let limit = Duration::from_millis(200);
        let first = within(Path::new(dead), limit, move || held.recv().is_ok());
        assert_eq!(first, None);
        let began = Instant::now();
        assert_eq!(within(Path::new("//dead/share/b"), limit, || 1), None);
        assert!(began.elapsed() < limit);
        assert_eq!(
            within(Path::new(live), Duration::from_secs(20), || 1),
            Some(1)
        );
        go.send(()).unwrap();
        let back = (0..500).any(|_| {
            thread::sleep(Duration::from_millis(10));
            within(Path::new(dead), Duration::from_secs(20), || 1) == Some(1)
        });
        assert!(back, "asked again once the look is back");
    }
}
