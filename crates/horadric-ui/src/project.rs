//! Which project a folder belongs to. A git worktree belongs to the
//! repository it was added to, so every worktree of a repository lands in
//! one cluster instead of a cluster each.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use horadric_core::worktree::Worktree;
use horadric_core::{afar, Session};
use horadric_memory::sharing::{self, Lores};

use crate::folders::{in_file, reach, silent, Looks, Standing, FILES_GRACE};

/// The project a session belongs to. A brother's session is in that
/// brother's project, never a local folder's. Never waits, since it is
/// asked with the registry locked: see [`known_key`].
pub fn project_key(s: &Session) -> String {
    match &s.brother {
        Some(b) => b.cluster(),
        None => {
            if let Some(w) = &s.worktree {
                made(w);
            }
            known_key(&s.cwd)
        }
    }
}

/// The brothers' names by key, for their clusters' titles and marks: a
/// key is an id, which no one wants to read.
static BROTHERS: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());

/// Names the brother keyed `key`, as its link says.
pub fn name_brother(key: &str, name: &str) {
    if let Ok(mut b) = BROTHERS.lock() {
        b.insert(key.to_string(), name.to_string());
    }
}

/// Forgets the name of the brother keyed `key`, one no longer shown: a
/// node folded into its relay brother, or a brother cast out.
pub fn unname_brother(key: &str) {
    if let Ok(mut b) = BROTHERS.lock() {
        b.remove(key);
    }
}

/// The name of the brother keyed `key`, the key until it is known. Two
/// brothers of one name are told apart by the start of their keys.
pub fn brother_name(key: &str) -> String {
    BROTHERS
        .lock()
        .ok()
        .and_then(|b| {
            b.get(key)?;
            let named: Vec<(String, String)> =
                b.iter().map(|(k, n)| (k.clone(), n.clone())).collect();
            afar::distinct_names(&named)
                .into_iter()
                .find(|(k, _)| k == key)
                .map(|(_, n)| n)
        })
        .unwrap_or_else(|| key.to_string())
}

/// The project key of the project in this folder: the folder itself,
/// normalised, unless it is inside a linked worktree, in which case the
/// same folder in the repository's main working tree.
///
/// Asking git takes a process start, and keys are asked for on every
/// paint, so each folder is asked once and remembered. A folder that does
/// not exist may become a worktree later, so that answer is kept only for
/// [`MISSING_FOR`]: a swept worktree or a deleted project would otherwise
/// start git for each of its sessions in every paint of every cluster.
///
/// The thread that draws ([`draws_here`]) waits [`KEY_GRACE`] at most and
/// goes on with a guess, see [`unsettled`]. Every other caller, a command
/// line above all, waits for the right answer: it files quests by it. A
/// folder that cannot be reached gives none, so that is not remembered.
pub fn folder_key(dir: &str) -> String {
    let own = normalise(dir);
    if own.is_empty() {
        return own;
    }
    if is_drawing() {
        meet([dir]);
        return known_key(dir);
    }
    let known = match fresh_key(&own) {
        None if !silent(Path::new(dir)) => find_key(&own, dir),
        known => known,
    };
    known.or_else(|| made_key(&own)).unwrap_or(own)
}

/// [`folder_key`] when it is known and no guess, for what goes wrong
/// quietly on another project's key. Off the thread that draws, a folder
/// that did not answer is asked again: it may be back.
pub fn settled_key(dir: &str) -> Option<String> {
    let own = normalise(dir);
    if is_drawing() {
        return Some(folder_key(dir)).filter(|key| !unsettled(key));
    }
    fresh_key(&own)
        .or_else(|| find_key(&own, dir))
        .or_else(|| made_key(&own))
}

fn fresh_key(own: &str) -> Option<String> {
    let (known, _) = KEYS.last(own)?;
    known.fresh(Instant::now()).then_some(known.key)
}

/// Looks for the key of `dir` for as long as it takes, and keeps it.
fn find_key(own: &str, dir: &str) -> Option<String> {
    let known = match reach(Path::new(dir)) {
        Standing::Up => settle(dir, ask_git(dir)),
        Standing::Gone => Some(missing(dir)),
        Standing::Away => None,
    }?;
    KEYS.put(own, known.clone());
    Some(known.key)
}

/// The key of the folder as far as it is known, without waiting: safe
/// with a lock held. Git is asked on a thread when it is not known, and
/// the app hears of an answer that says otherwise.
pub fn known_key(dir: &str) -> String {
    let own = normalise(dir);
    if own.is_empty() {
        return own;
    }
    let last = KEYS.last(&own).map(|(k, _)| k);
    if !last.as_ref().is_some_and(|k| k.fresh(Instant::now())) {
        ask(&own, dir);
    }
    if let Some(known) = last {
        return known.key;
    }
    // What Horadric made itself needs no git to tell, and is no guess.
    if let Some(key) = made_key(&own) {
        return key;
    }
    if let Ok(mut g) = GUESSED.lock() {
        g.insert(own.clone());
    }
    own
}

/// The worktrees Horadric made, main tree by folder, both as [`normalise`]
/// spells them.
static MADE: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());

/// Notes a worktree Horadric made, so a session in it is in its project
/// from the first, whether or not git answers.
pub fn made(w: &Worktree) {
    if w.main.is_empty() {
        return;
    }
    let (path, main) = (normalise(&w.path), normalise(&w.main));
    if let Ok(mut m) = MADE.lock() {
        if m.get(&path) != Some(&main) {
            m.insert(path, main);
        }
    }
}

/// The key of folder `own` when it is in a worktree Horadric made.
fn made_key(own: &str) -> Option<String> {
    let made = MADE.lock().ok()?;
    made.iter()
        .find_map(|(path, main)| worktree_key(own, path, main))
}

/// Asks after the folders nobody asked after yet, all at once, and waits
/// [`KEY_GRACE`] at most for all of them together. Called before a
/// session is shown, so its tile comes up in its own project.
pub fn meet<'a>(dirs: impl IntoIterator<Item = &'a str>) {
    let mut new = Vec::new();
    for dir in dirs {
        let own = normalise(dir);
        if !own.is_empty() && KEYS.last(&own).is_none() {
            ask(&own, dir);
            new.push(own);
        }
    }
    KEYS.wait(new.iter().map(String::as_str));
}

/// Whether `key` was only ever a guess, for a folder that has not
/// answered. A linked worktree's guess is its own folder, which is no
/// project: such a key is shown, so its sessions can be reached, but
/// nothing is kept under it. It stays so once the answer names another
/// project, for whoever cleans up after the guess.
pub fn unsettled(key: &str) -> bool {
    GUESSED.lock().is_ok_and(|g| g.contains(key)) && !KEYS.any(|k| k.key == key)
}

thread_local! {
    static DRAWS: Cell<bool> = const { Cell::new(false) };
}

/// Whether this is the thread that draws.
pub(crate) fn is_drawing() -> bool {
    DRAWS.with(Cell::get)
}

/// Whether `dir` is in a repository, by its files alone, false until it
/// answers.
pub fn in_git(dir: &Path) -> bool {
    static IN_GIT: LazyLock<Looks<bool>> =
        LazyLock::new(|| Looks::new(FILES_GRACE, |old, new| old != Some(new)));
    let is = |d: &Path| d.ancestors().any(|a| a.join(".git").exists());
    in_file(&IN_GIT, dir, dir, is).unwrap_or(false)
}

/// The key the lore of the project in `dir` goes by, as last known while
/// the folder or git does not answer.
pub fn lore_key(dir: &Path) -> Option<String> {
    static LORE: LazyLock<Looks<String>> = LazyLock::new(|| Looks::new(KEY_GRACE, |_, _| false));
    let own = normalise(&dir.to_string_lossy());
    let dir = dir.to_path_buf();
    LORE.ask_with(&own, move |turn| {
        if reach(&dir) != Standing::Up {
            return None;
        }
        turn.up();
        let place = horadric_hooks::lore::Place::of(&dir).ok()?;
        Some(place.key().to_string())
    });
    LORE.wait([own.as_str()]);
    LORE.last(&own).map(|(key, _)| key)
}

/// The projects of `dirs` whose lore is shared. One that does not say in a
/// moment is as last known, or left out until it is asked for again.
pub fn lores(dirs: &[PathBuf]) -> Lores {
    static FOUND: LazyLock<Looks<Option<sharing::Found>>> =
        LazyLock::new(|| Looks::new(KEY_GRACE, |_, _| false));
    let keys: Vec<String> = dirs
        .iter()
        .map(|d| normalise(&d.to_string_lossy()))
        .collect();
    for (key, dir) in keys.iter().zip(dirs) {
        let dir = dir.clone();
        FOUND.ask_with(key, move |turn| {
            if reach(&dir) == Standing::Away {
                return None;
            }
            turn.up();
            Some(Lores::look(&dir))
        });
    }
    FOUND.wait(keys.iter().map(String::as_str));
    Lores::from_found(keys.iter().filter_map(|k| FOUND.last(k)?.0))
}

/// Says this is the thread that draws, which must never wait for a folder.
pub fn draws_here() {
    DRAWS.with(|d| d.set(true));
}

/// Every key given out without an answer from git.
static GUESSED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

static KEYS: LazyLock<Looks<Known>> =
    LazyLock::new(|| Looks::new(KEY_GRACE, |old, new| old.map(|k| &k.key) != Some(&new.key)));

/// How long git may take to say where a folder belongs, at first. One
/// that needs longer is asked again, and given more time.
pub(crate) const GIT_LIMIT: Duration = Duration::from_millis(1500);
/// A little past git's limit, so a git that hangs is ended and seen to.
const KEY_GRACE: Duration = Duration::from_millis(1800);

fn ask(own: &str, dir: &str) {
    let dir = dir.to_string();
    KEYS.ask_with(own, move |turn| {
        match reach(Path::new(&dir)) {
            Standing::Up => turn.up(),
            Standing::Gone => return Some(missing(&dir)),
            Standing::Away => return None,
        }
        let limit = turn.patience(GIT_LIMIT);
        match crate::quick::output(&mut git_command(&dir), limit) {
            Err(e) if e.kind() == ErrorKind::TimedOut => None,
            out => settle(&dir, out.ok().and_then(said)),
        }
    });
}

/// What is known of a folder that is there from what git said of it. None
/// when git said nothing and the folder may be a linked worktree, or went
/// away meanwhile.
fn settle(dir: &str, git: Option<String>) -> Option<Known> {
    let own = Path::new(dir);
    if git.is_none() && (is_linked(own) || reach(own) == Standing::Away) {
        return None;
    }
    Some(Known {
        key: git
            .and_then(|out| main_tree_key(&out))
            .unwrap_or_else(|| normalise(dir)),
        missing: None,
    })
}

/// Whether the repository of `dir` is kept elsewhere, as a linked
/// worktree's is, by its files alone. Not when that place is gone: git
/// will never say more of such a tree.
fn is_linked(dir: &Path) -> bool {
    let Some(tree) = dir.ancestors().find(|a| a.join(".git").exists()) else {
        return false;
    };
    let file = tree.join(".git");
    if file.is_dir() {
        return false;
    }
    let Ok(text) = std::fs::read_to_string(&file) else {
        return true;
    };
    text.trim()
        .strip_prefix("gitdir:")
        .is_some_and(|to| horadric_memory::reach::standing(&tree.join(to.trim())) != Standing::Gone)
}

/// A folder that is not there is a project of its own.
fn missing(dir: &str) -> Known {
    Known {
        key: normalise(dir),
        missing: Some(Instant::now()),
    }
}

/// How long the key of a folder that does not exist is trusted.
const MISSING_FOR: Duration = Duration::from_secs(5);

/// A folder's key as git gave it, and when, if the folder was missing.
#[derive(Clone)]
struct Known {
    key: String,
    missing: Option<Instant>,
}

impl Known {
    fn fresh(&self, now: Instant) -> bool {
        self.missing
            .is_none_or(|at| now.saturating_duration_since(at) < MISSING_FOR)
    }
}

/// The key of the folder `own` by a worktree at `path` whose main tree is
/// `main`, None when it is not in there.
fn worktree_key(own: &str, path: &str, main: &str) -> Option<String> {
    let rest = own.strip_prefix(path)?;
    (rest.is_empty() || rest.starts_with('/')).then(|| format!("{main}{rest}"))
}

/// A readable name for a project key. A town goes by its own name, not
/// its folder's.
pub fn project_name(key: &str) -> String {
    if let Some(name) = crate::town::name_of(key) {
        return name;
    }
    if let Some((brother, project)) = afar::split_key(key) {
        return afar::title(&brother_name(brother), project);
    }
    key.rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(key)
        .to_string()
}

/// Where the project keyed `key` is, for hovering its title: `dir`, its
/// folder here, or the brother it lives on.
pub fn whereabouts(key: &str, dir: Option<&Path>) -> Option<String> {
    let brother = afar::split_key(key).map(|(b, project)| (brother_name(b), project));
    let dir = dir.map(|d| d.to_string_lossy());
    crate::tip::whereabouts(
        dir.as_deref(),
        brother.as_ref().map(|(b, p)| (b.as_str(), *p)),
    )
}

/// One spelling for a folder, so the same folder always gives the same key.
pub(crate) fn normalise(dir: &str) -> String {
    dir.replace('\\', "/")
        .trim_end_matches('/')
        .to_ascii_lowercase()
}

fn git_command(dir: &str) -> Command {
    let mut git = Command::new("git");
    horadric_hooks::no_window(&mut git)
        .args([
            "--no-optional-locks",
            "rev-parse",
            "--path-format=absolute",
            "--git-dir",
            "--git-common-dir",
            "--show-prefix",
        ])
        .current_dir(dir);
    git
}

fn ask_git(dir: &str) -> Option<String> {
    git_command(dir)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .and_then(said)
}

fn said(out: Output) -> Option<String> {
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The key from what `git rev-parse --git-dir --git-common-dir
/// --show-prefix` printed, or None when the folder is not inside a linked
/// worktree and its own path is the key. The main working tree is the
/// folder holding the common `.git`; a bare repository has none, and its
/// worktrees group under the repository folder instead.
fn main_tree_key(out: &str) -> Option<String> {
    let mut lines = out.lines();
    let git_dir = normalise(lines.next()?);
    let common = normalise(lines.next()?);
    let prefix = lines.next().unwrap_or("").trim_end_matches(['/', '\\']);
    if git_dir == common || common.is_empty() {
        return None;
    }
    let root = common.strip_suffix("/.git").unwrap_or(&common);
    Some(if prefix.is_empty() {
        root.to_string()
    } else {
        normalise(&format!("{root}/{prefix}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_brothers_session_is_in_its_own_project() {
        let mut s = Session::new("a@vps", "a", "");
        s.brother = Some(afar::OnBrother {
            id: "node-vps".into(),
            name: "vps".into(),
            project: "horadric.dev".into(),
            reach: true,
            home: None,
        });
        let key = project_key(&s);
        assert_eq!(key, afar::key("node-vps", "horadric.dev"));
        assert_eq!(project_name(&key), "horadric.dev \u{b7} node-vps");
        name_brother("node-vps", "vps");
        assert_eq!(project_name(&key), "horadric.dev \u{b7} vps");
        assert_eq!(brother_name("node-vps"), "vps");
    }

    fn tree(path: &str, main: &str) -> Worktree {
        Worktree {
            path: path.into(),
            main: main.into(),
            branch: "fix".into(),
            ports: None,
        }
    }

    #[test]
    fn a_worktree_horadric_made_names_its_project_without_git() {
        made(&tree(r"C:\Code\App.trees\fix", r"C:\Code\App"));
        let key = |cwd: &str| made_key(&normalise(cwd));
        assert_eq!(key("c:/code/app.trees/fix").as_deref(), Some("c:/code/app"));
        assert_eq!(
            key(r"C:\Code\App.trees\fix\web").as_deref(),
            Some("c:/code/app/web")
        );
        assert_eq!(key("c:/code/app.trees/fix-2"), None);
    }

    #[test]
    fn a_guessed_key_is_unsettled_until_a_folder_answers_with_it() {
        // A linked worktree whose git has not answered: its own folder.
        KEYS.ask("c:/guess/tree", || {
            std::thread::sleep(Duration::from_millis(300));
            Some(Known {
                key: "c:/guess/main".into(),
                missing: None,
            })
        });
        let mut s = Session::new("t", "t", r"C:\Guess\Tree");
        assert_eq!(project_key(&s), "c:/guess/tree");
        assert!(unsettled("c:/guess/tree"));
        KEYS.wait(["c:/guess/tree"]);
        // The late answer settles the session, and the guess stays one.
        assert_eq!(project_key(&s), "c:/guess/main");
        assert!(unsettled("c:/guess/tree"));
        assert!(!unsettled("c:/guess/main"));

        // One Horadric made is under its main tree from the first.
        s.cwd = "c:/guess/other".into();
        s.worktree = Some(tree("c:/guess/other", "c:/guess/main"));
        KEYS.ask("c:/guess/other", || None);
        assert_eq!(project_key(&s), "c:/guess/main");
        assert_eq!(known_key("c:/guess/other/web"), "c:/guess/main/web");
        assert!(!unsettled("c:/guess/main/web"));
    }

    #[test]
    fn a_worktree_back_from_away_is_never_settled_on_its_own_folder() {
        let base = std::env::temp_dir().join(format!("horadric-back-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (main, tree) = (base.join("main"), base.join("tree"));
        std::fs::create_dir_all(&main).unwrap();
        let git = |args: &[&str]| {
            let who = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
            let mut git = Command::new("git");
            let out = git
                .args(who)
                .args(args)
                .current_dir(&main)
                .output()
                .unwrap();
            assert!(out.status.success(), "{args:?}");
        };
        git(&["init", "-q"]);
        git(&["commit", "-q", "--allow-empty", "-m", "first"]);
        git(&["worktree", "add", "-q", "../tree"]);
        let dir = tree.to_string_lossy().into_owned();
        let own = normalise(&dir);

        crate::folders::seem_away(&tree);
        assert_eq!(folder_key(&dir), own, "a guess while it is silent");
        let main_key = settled_key(&dir).expect("asked again");
        assert_eq!(main_key.rsplit('/').next(), Some("main"));
        assert_eq!(folder_key(&dir), main_key);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_git_that_failed_settles_a_plain_folder_but_no_linked_one() {
        let base = std::env::temp_dir().join(format!("horadric-failed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let make = |name: &str| {
            let dir = base.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            dir
        };
        let said = |dir: &Path| settled_key(&dir.to_string_lossy());
        let own = |dir: &Path| Some(normalise(&dir.to_string_lossy()));

        let plain = make("plain");
        assert_eq!(said(&plain), own(&plain));
        // Its repository is there, but git can make nothing of it.
        let (linked, broken) = (make("linked/web"), make("broken"));
        let points_at = |at: &Path| {
            let line = format!("gitdir: {}", at.display());
            std::fs::write(base.join("linked/.git"), line).unwrap();
        };
        points_at(&broken);
        assert_eq!(said(&linked), None);
        assert!(crate::vault::identity::of_project(&linked).is_err());
        points_at(&base.join("deleted"));
        assert_eq!(said(&linked), own(&linked));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_deleted_folder_is_its_own_project_and_no_guess() {
        let dir = std::env::temp_dir().join(format!("horadric-gone-{}", std::process::id()));
        let dir = normalise(&dir.to_string_lossy());
        assert_eq!(folder_key(&dir), dir);
        assert!(KEYS.last(&dir).is_some_and(|(k, _)| k.missing.is_some()));
        assert!(!unsettled(&dir));
    }

    #[test]
    fn a_missing_folder_is_asked_about_again_after_a_while() {
        let t0 = Instant::now();
        let known = |missing| Known {
            key: "c:/app".into(),
            missing,
        };
        assert!(known(None).fresh(t0 + Duration::from_secs(3600)));
        assert!(known(Some(t0)).fresh(t0 + Duration::from_secs(1)));
        assert!(!known(Some(t0)).fresh(t0 + MISSING_FOR));
    }

    #[test]
    fn normalise_gives_one_spelling() {
        assert_eq!(normalise(r"C:\Code\App\"), "c:/code/app");
        assert_eq!(normalise("c:/code/app"), "c:/code/app");
    }

    #[test]
    fn the_main_working_tree_keeps_its_own_key() {
        let out = "C:/Code/App/.git\nC:/Code/App/.git\n\n";
        assert_eq!(main_tree_key(out), None);
    }

    #[test]
    fn a_subfolder_of_the_main_tree_keeps_its_own_key() {
        let out = "C:/Code/App/.git\nC:/Code/App/.git\nweb/\n";
        assert_eq!(main_tree_key(out), None);
    }

    #[test]
    fn a_linked_worktree_maps_to_the_main_tree() {
        let out = "C:/Code/App/.git/worktrees/fix\nC:/Code/App/.git\n\n";
        assert_eq!(main_tree_key(out).as_deref(), Some("c:/code/app"));
    }

    #[test]
    fn a_subfolder_of_a_worktree_maps_to_the_same_subfolder() {
        let out = "C:/Code/App/.git/worktrees/fix\nC:/Code/App/.git\nweb/src/\n";
        assert_eq!(main_tree_key(out).as_deref(), Some("c:/code/app/web/src"));
    }

    #[test]
    fn worktrees_of_a_bare_repository_group_under_it() {
        let out = "C:/Code/app.git/worktrees/fix\nC:/Code/app.git\n\n";
        assert_eq!(main_tree_key(out).as_deref(), Some("c:/code/app.git"));
    }

    #[test]
    fn output_that_is_not_git_gives_no_key() {
        assert_eq!(main_tree_key(""), None);
    }

    #[test]
    fn project_name_is_the_last_part() {
        assert_eq!(project_name("c:/code/app"), "app");
        assert_eq!(project_name("app"), "app");
    }
}
