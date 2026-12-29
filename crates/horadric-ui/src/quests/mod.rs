//! The quest log runner and Warriv. The logic is
//! [`runner::Runner`] and [`warriv::Warriv`], traits every [`Host`] has by
//! a blanket impl. What the app gives them, its sessions, its
//! notifications and the state it draws, is [`Host`].
//!
//! The menus and dialogs that drive a quest log are the app's own.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use horadric_core::warriv::Drive;
use horadric_core::worktree::Worktree;
use horadric_core::{Registry, Usage};

use crate::board::{Board, Ink};

pub(crate) mod cloud;
pub(crate) mod runner;
pub(crate) mod warriv;

pub(crate) use runner::Merge;
pub(crate) use runner::{Menu, Runner, State};
pub(crate) use warriv::Warriv;

/// How a notification looks, as each app shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Toast {
    /// A session or a quest waits on you.
    Waiting,
    /// Something finished or went through.
    Done,
    Info,
    Failed,
}

/// Wakes the app's main thread from another, to hear what a thread left
/// in the runner's state: a kept branch or a landing.
pub(crate) type Waker = Arc<dyn Fn() + Send + Sync>;

pub(crate) fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// What the runner and Warriv need from the app they run in.
pub(crate) trait Host: Sized {
    /// What the runner keeps between looks.
    fn tasks(&self) -> &State;
    fn tasks_mut(&mut self) -> &mut State;
    /// The projects Warriv drives, by key, saved with the app.
    fn drives(&self) -> &BTreeMap<String, Drive>;
    fn drives_mut(&mut self) -> &mut BTreeMap<String, Drive>;
    /// The projects whose drive the human stopped, which start nothing.
    fn stopped(&self) -> &HashSet<String>;
    fn stopped_mut(&mut self) -> &mut HashSet<String>;
    /// The projects the human closed, whose lists the runner leaves.
    fn closed(&self) -> &HashSet<String>;
    /// The recent folders, whose lists are read with no session in them.
    fn recent(&self) -> &[String];
    /// The keys of the tiles shown, whose lists are read even with no
    /// session in them and their folder gone from the recent list.
    fn tiles(&self) -> Vec<String>;

    /// What the hooks say of each session.
    fn registry(&self) -> &Arc<Mutex<Registry>>;
    /// The account's usage as the status line last reported it.
    fn usage(&self) -> &Arc<Mutex<Option<Usage>>>;
    /// Each project's list as last read, by key, which the tiles draw.
    fn boards(&self) -> &RefCell<HashMap<String, Board>>;
    /// The quests Warriv has in hand, by project, drawn as its.
    fn warriv_shown(&self) -> &RefCell<HashMap<String, BTreeSet<String>>>;
    /// The projects whose Warriv is awake.
    fn astir(&self) -> &RefCell<HashSet<String>>;
    /// Warriv's line on each project's quests tile.
    fn warriv_line(&self) -> &RefCell<HashMap<String, (String, Ink)>>;

    /// The app is quitting or reloading, and the runner starts nothing.
    fn holding_still(&self) -> bool;
    /// The human asked for no notifications.
    fn quiet(&self) -> bool;
    /// Seconds since local midnight, for Warriv's watch hours.
    fn local_secs(&self) -> u64;
    /// New sessions open as a Folio rather than a terminal.
    fn chat_sessions(&self) -> bool;
    /// What an agent is told about the browser pane, when it has one.
    fn browser_prompt(&self) -> Option<String>;

    /// A cyber safeguard refusal kept on session `id`'s Folio, main loop or
    /// subagent. The quest's own Session carries only the main loop case
    /// (a subagent refusal leaves the orchestrator alive), so the runner
    /// reads this too when it surfaces a refusal. None where the app holds
    /// no Folio for `id`; an app that draws Folios overrides it.
    fn folio_refusal(&self, _id: &str) -> Option<horadric_core::session::SafeguardRefusal> {
        None
    }
    /// Opens `url` in project `key`'s browser pane beside session `id`,
    /// without taking the stage, so the human can appeal a safeguard
    /// refusal. A no-op where the app has no browser pane.
    fn open_article(&mut self, _key: &str, _id: &str, _url: &str) {}

    /// Whether session `id` has a host that runs but did not answer.
    fn host_silent(&self, _id: &str) -> bool {
        false
    }
    /// All such sessions, also those with no tile here.
    fn silent_hosts(&self) -> Vec<String> {
        Vec::new()
    }

    /// The folder of the project `key`, its main tree. None while it does
    /// not answer, so nobody works on files there.
    fn project_dir(&self, key: &str) -> Option<PathBuf>;
    /// [`Host::project_dir`], whether or not it answers.
    fn project_place(&self, key: &str) -> Option<PathBuf>;
    /// The project session `id` is shown in, by key.
    fn project_of(&self, id: &str) -> Option<String>;
    /// An id like `base` that no session has.
    fn unique_id(&self, base: &str) -> String;
    /// Session `id` runs in this app, its terminal or Folio here and live.
    fn runs_here(&self, id: &str) -> bool;
    /// Session `id`'s program has exited.
    fn exited(&self, id: &str) -> bool;
    /// Starts a session, its id once it runs.
    fn start_session(&mut self, spec: SessionSpec) -> Result<String, String>;
    /// Types `text` into session `id` between turns. False when it could
    /// not, which never starts an agent.
    fn send_prompt(&mut self, id: &str, text: &str) -> bool;
    /// The Enter of a prompt typed a moment ago, for a terminal that took
    /// the text as typed.
    fn press_enter(&mut self, id: &str);
    /// Ends session `id`, its tile and all.
    fn end(&mut self, id: &str);
    /// Lets go of session `id` once its work is done: it ends.
    fn forget(&mut self, id: &str);
    /// Shows session `id` on the stage.
    fn reveal(&mut self, id: &str);
    /// Brings the project `key` onto the stage with session `id` typing.
    fn show_session(&mut self, key: &str, id: &str);
    /// Makes the windows match the registry and the lists.
    fn reconcile(&mut self);
    fn save(&mut self);

    /// Tells the human. The runner asks [`Host::quiet`] first where a
    /// quiet app should not hear it.
    fn toast(&mut self, kind: Toast, title: &str, text: &str);
    /// Tells the human of something a click on the notification answers:
    /// [`State::merge_for`] or [`State::ship_for`], set just after.
    fn toast_click(&mut self, kind: Toast, title: &str, text: &str);
    fn sound(&self, loot: crate::loot::Loot);
    /// The lists of these projects changed, so their tiles may need
    /// another size.
    fn lists_changed(&mut self, keys: &[String]);
    /// Every tile draws again, for a landed branch's gold.
    fn redraw_tiles(&self);
    fn waker(&self) -> Waker;
    /// Shows a menu or a dialog the runner asks for, once the app is free.
    fn ask(&mut self, menu: Menu);
    /// Carries on the conversation of a quest's gone session `holder`.
    fn carry_on(&self, key: &str, holder: &str);
    /// Opens the quest log `rel` of the project at `dir` in an editor.
    fn open_list(&self, dir: &Path, rel: &str);
    /// Starts memory recall for a quest about to start, true once it has
    /// answered. An app with no memory answers at once.
    fn recall_ready(&self, _dir: &Path, _query: &str) -> bool {
        true
    }
    /// What memory recalled for a quest, as [`Host::recall_ready`] asked.
    fn take_recall(&self, _dir: &Path, _query: &str) -> Option<String> {
        None
    }
    /// Lights the files a quest's context pack gave session `id`.
    fn light_pack(&self, _key: &str, _id: &str, _files: &[String]) {}

    // Runewords and errands, which only Windows has so far.
    fn has_stone(&self, _key: &str, _label: &str) -> bool {
        false
    }
    fn errand_bypasses(&self, _id: &str) -> bool {
        false
    }
    /// The project and the stone of errand session `id`.
    fn errand_of_session(&self, _id: &str) -> Option<(String, String)> {
        None
    }
    fn errand_event(&mut self, _key: Option<&str>, _event: horadric_core::runeword::Event) {}
    fn halt_errands(&mut self, _key: &str) {}
    /// Once a second, with the runner's look: the stones and errands.
    fn tick_stones(&mut self) {}
}

/// Where a new session works.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Workplace {
    /// In the folder it is given.
    Here,
    /// In a worktree of its own unless the project works in one tree, as
    /// a session the human starts does.
    Project,
    /// In a worktree of its own wherever there is a repository.
    OwnTree,
}

/// A Claude session to start with [`Host::start_session`].
pub(crate) struct SessionSpec {
    /// A new one when None. A tile's id carries that tile on.
    pub id: Option<String>,
    /// What its tile is called, the folder's name when None. A tile carried
    /// on keeps its own.
    pub name: Option<String>,
    pub dir: PathBuf,
    /// Its own arguments, as a terminal's command line holds them.
    pub args: Vec<String>,
    /// The conversation it carries on.
    pub resume: Option<String>,
    /// Its first prompt, a quest's or an errand's first step.
    pub prompt: Option<String>,
    pub place: Workplace,
    /// The branch of a worktree of its own, the name when None.
    pub branch: Option<String>,
    /// A Folio rather than a terminal.
    pub chat: bool,
    /// Shown on the stage with the keyboard.
    pub show: bool,
    /// Started by automation, which tells of a failure its own way: no
    /// dialog waits for a human who may be away, once per retry.
    pub quiet: bool,
    /// The Hireling trace's turn it runs in, see docs/plan/skydive.md
    /// step 0. Only a Folio is traced.
    pub trace: Option<String>,
    /// What answers a new one, Claude unless the starter says otherwise:
    /// what runs unwatched does not move to a model server because the
    /// human chose one for their own chats. A tile carried on keeps its
    /// own, whatever this says.
    pub backend: horadric_core::backend::Backend,
}

impl SessionSpec {
    /// A new session in `dir`, a Folio when `chat`, with nothing more.
    pub(crate) fn new(dir: PathBuf, chat: bool) -> SessionSpec {
        SessionSpec {
            id: None,
            name: None,
            dir,
            args: Vec::new(),
            resume: None,
            prompt: None,
            place: Workplace::Here,
            branch: None,
            chat,
            show: false,
            quiet: false,
            trace: None,
            backend: Default::default(),
        }
    }
}

/// The environment session `id` in `cwd` gets beside its tag, terminal,
/// Folio or plain shell: its worktree's ports, which quest log `horadric
/// quest` works on, and its project's identity. Returns what to set and
/// what to remove from what it inherits: every identity variable the app
/// has, whether or not the project has an identity, and the machine's
/// tokens when one speaks for it.
pub(crate) fn session_env(
    id: &str,
    own_tree: Option<&Worktree>,
    cwd: &Path,
) -> (Vec<(String, String)>, Vec<String>) {
    let mut set = tree_env(id, own_tree, cwd);
    // A town with a login of its own runs every session there on it.
    set.extend(crate::town::session_env(cwd));
    // A worktree's identity is its main tree's; `of_project` maps it.
    // A start asks for it first (`App::may_start`), so only a pane attached
    // to a session that runs already comes here with it not known.
    let identity = crate::vault::identity::identity_of(cwd).unwrap_or_default();
    let identity = crate::vault::identity::env_of(identity);
    set.extend(identity.set);
    (set, identity.remove)
}

fn tree_env(id: &str, own_tree: Option<&Worktree>, cwd: &Path) -> Vec<(String, String)> {
    own_tree
        .map(|w| {
            let mut env = w
                .ports
                .map(horadric_core::worktree::env)
                .unwrap_or_default();
            // `horadric quest` finds the list in the main tree.
            env.push((
                horadric_hooks::TASKS_ENV.into(),
                crate::project::folder_key(&cwd.to_string_lossy()),
            ));
            env
        })
        // Empty, so one this Horadric was started with, as a dev instance
        // from a quest's worktree is, never sends `horadric quest` to
        // another project's list. Warriv works on its own project's list
        // from wherever its shell has wandered.
        .unwrap_or_else(|| {
            let main = match horadric_core::warriv::is_warriv(id) {
                true => crate::project::folder_key(&cwd.to_string_lossy()),
                false => String::new(),
            };
            vec![(horadric_hooks::TASKS_ENV.into(), main)]
        })
}
