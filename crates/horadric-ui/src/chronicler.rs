//! The app's side of the quest log: a project's quests built from the
//! chronicle, the journal and its quest list, the window kept up to date
//! as they change, and what its keys ask done with a quest's conversation.
//! The project's other conversations, the agents' own record of them, sit
//! on the main line among the quests.

use std::cell::{Cell, RefCell};
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use horadric_core::chronicle::{self, Quest, Talk, WakeEnd, WarrivWake};
use horadric_core::journal;
use horadric_core::runeword;
use horadric_core::tasks::Task;
use horadric_core::Agent;
use horadric_hooks::tasks as file;

use super::{past_in, App, SessionSpec};
use crate::questlog::{self, Ask, QuestLog};
use crate::quests::Runner as _;
use crate::store;
use crate::window::project_name;

/// A file's size and when it was written, which says whether it changed.
type Stamp = Option<(u64, SystemTime)>;

/// How many ticks between repaints that only move the ages on, which also
/// look again for conversations, since nothing says when one starts.
const AGES_EVERY: u32 = 30;

/// How many of the newest conversations the main line shows. Each costs a
/// read of its tail the first time it is seen.
const TALKS: usize = 40;

thread_local! {
    /// What the quest log was last built from: the chronicle, the journal
    /// and the project's quest list. A tick that finds them as they were
    /// builds nothing.
    static SEEN: RefCell<Option<(Stamp, Stamp, Vec<Task>)>> = const { RefCell::new(None) };
    static TICKS: Cell<u32> = const { Cell::new(0) };
}

fn stamp(file: &str) -> Stamp {
    let meta = fs::metadata(store::dir()?.join(file)).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

impl App {
    /// Does what the quest log asks, or opens it.
    pub(super) fn quest_log_asks(&mut self, ask: Ask) {
        match ask {
            Ask::Open(key) => self.open_quest_log(&key),
            Ask::Close => {
                if let Some(w) = self.quest_log.take() {
                    w.destroy();
                }
            }
            Ask::Read(key, id) => self.read_quest(&key, &id),
            Ask::ReadWake(key, id, woke) => self.read_wake(&key, &id, woke),
            Ask::Carry(key, id) => self.carry_on_quest(&key, &id),
            Ask::All(key) => self.pick_conversation(&key),
        }
    }

    /// The project's quests, oldest first, with its conversations no quest
    /// holds among them, and Warriv's wakes and errands' casts.
    fn log_of(&self, key: &str) -> (Vec<Quest>, Vec<WarrivWake>) {
        // The done file's quests left the list days ago, so they go first.
        let mut list = self
            .project_dir(key)
            .map(|d| file::read_done(&d))
            .unwrap_or_default();
        list.extend(self.list_of(key));
        let records = store::chronicle_all();
        let quests = chronicle::quests(&records, &store::journal_since(0), key, &list);
        let talks = self.talks_of(key, &quests);
        let mut wakes = chronicle::wakes(&records, key);
        // An app that crashed wrote no end: a wake with none whose session
        // is gone was cut short. An errand of only commands has none, and
        // is going while the clock says it is.
        for w in wakes.iter_mut().filter(|w| w.end.is_none()) {
            let going = match w.errand.is_empty() || runeword::is_errand(&w.id) {
                true => self.live(&w.id),
                false => self.errand_running(key, &w.errand),
            };
            if !going {
                w.end = Some(WakeEnd::CutShort);
            }
        }
        (
            chronicle::with_talks(quests, &talks),
            chronicle::lane(wakes),
        )
    }

    pub(super) fn quests_of(&self, key: &str) -> Vec<Quest> {
        self.log_of(key).0
    }

    /// The wakes of Warriv in `key` that can be read, newest first, each
    /// with a line that tells it from the others.
    pub(super) fn wakes_of(&self, key: &str) -> Vec<(WarrivWake, String)> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let offset = questlog::utc_offset(now);
        let mut wakes = self.log_of(key).1;
        wakes.retain(|w| !w.conversation.is_empty());
        wakes.sort_by_key(|w| std::cmp::Reverse(w.woke));
        (wakes.into_iter())
            .map(|w| {
                let line = questlog::wake_line(&w, now, offset);
                (w, line)
            })
            .collect()
    }

    /// The newest conversations held in the project's folder, leaving out
    /// the quests' own, which have their own way back.
    fn talks_of(&self, key: &str, quests: &[Quest]) -> Vec<Talk> {
        let Some(dir) = self.project_dir(key) else {
            return Vec::new();
        };
        let skip: Vec<String> = quests
            .iter()
            .filter_map(|q| q.conversation.as_ref().map(|(c, _)| c.clone()))
            .collect();
        let secs = |t: SystemTime| t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let cwd = dir.to_string_lossy().into_owned();
        past_in(&dir, &skip, TALKS)
            .into_iter()
            .map(|p| Talk {
                id: p.id,
                title: p.title.text,
                started: secs(p.started),
                touched: secs(p.modified),
                cwd: cwd.clone(),
            })
            .collect()
    }

    fn list_of(&self, key: &str) -> Vec<Task> {
        self.shared
            .boards
            .borrow()
            .get(key)
            .map(|b| b.tasks.clone())
            .unwrap_or_default()
    }

    /// Shows the quest log for the project `key`, raising the one open.
    fn open_quest_log(&mut self, key: &str) {
        let (quests, wakes) = self.log_of(key);
        let name = project_name(key);
        SEEN.with(|s| s.replace(None));
        match &self.quest_log {
            Some(w) => {
                w.set(key.to_string(), name, quests, wakes);
                w.raise();
            }
            None => match QuestLog::open(
                Rc::clone(&self.shared),
                key.to_string(),
                name,
                quests,
                wakes,
            ) {
                Ok(w) => self.quest_log = Some(w),
                Err(e) => eprintln!("horadric: cannot open the quest log: {e}"),
            },
        }
    }

    /// Hands the quest log its project's quests again when the chronicle,
    /// the journal or the quest list changed, or when `force`d. Otherwise,
    /// now and then, it is only repainted, so its ages move on.
    pub(super) fn refresh_quest_log(&mut self, force: bool) {
        let Some(w) = &self.quest_log else {
            return;
        };
        let key = w.key();
        let now = (
            stamp(chronicle::FILE),
            stamp(journal::FILE),
            self.list_of(&key),
        );
        let changed = SEEN.with(|s| s.borrow().as_ref() != Some(&now));
        if changed || force {
            SEEN.with(|s| s.replace(Some(now)));
            let (quests, wakes) = self.log_of(&key);
            w.set(key.clone(), project_name(&key), quests, wakes);
        } else if TICKS.with(|t| {
            t.set(t.get().wrapping_add(1));
            t.get() % AGES_EVERY == 0
        }) {
            let (quests, wakes) = self.log_of(&key);
            w.set(key.clone(), project_name(&key), quests, wakes);
            w.invalidate();
        }
    }

    fn quest(&self, key: &str, id: &str) -> Option<Quest> {
        self.quests_of(key).into_iter().find(|q| q.id == id)
    }

    /// Writes out the quest's conversation, its story on top, and shows it
    /// on the stage beside the project's sessions, read only.
    fn read_quest(&mut self, key: &str, id: &str) {
        let Some(q) = self.quest(key, id) else {
            return;
        };
        let Some((conversation, cwd)) = &q.conversation else {
            return;
        };
        let transcript = match horadric_hooks::transcript::path(cwd, conversation) {
            Some(p) => chronicle::transcript_text(&fs::read_to_string(p).unwrap_or_default()),
            None => "_The conversation is no longer on disk._\n".to_string(),
        };
        let Some(dir) = store::dir() else {
            return;
        };
        let rel = questlog::session_file(id);
        let path = dir.join(rel.replace('/', "\\"));
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Err(e) = fs::write(&path, questlog::session_doc(&q, &transcript)) {
            eprintln!("horadric: cannot write out the quest's session: {e}");
            return;
        }
        self.open_view(key, &dir, &rel);
    }

    /// Writes out the conversation of Warriv's wake, its story on top, and
    /// shows it on the stage as a quest's is. Warriv works in the
    /// project's folder.
    fn read_wake(&mut self, key: &str, id: &str, woke: u64) {
        let (quests, wakes) = self.log_of(key);
        let Some(w) = wakes.iter().find(|w| w.id == id && w.woke == woke) else {
            return;
        };
        let Some(project) = self.project_dir(key) else {
            return;
        };
        let cwd = project.to_string_lossy();
        let transcript = match horadric_hooks::transcript::path(&cwd, &w.conversation) {
            Some(p) => chronicle::transcript_text(&fs::read_to_string(p).unwrap_or_default()),
            None => "_The conversation is no longer on disk._\n".to_string(),
        };
        let Some(dir) = store::dir() else {
            return;
        };
        let rel = questlog::session_file(&format!("{id}-{woke}"));
        let path = dir.join(rel.replace('/', "\\"));
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Err(e) = fs::write(&path, questlog::wake_doc(w, &quests, &transcript)) {
            eprintln!("horadric: cannot write out Warriv's session: {e}");
            return;
        }
        self.open_view(key, &dir, &rel);
    }

    /// Carries on the quest's conversation in a new tile, in the folder it
    /// was held in, or the project's when that is gone. A conversation a
    /// session still holds is shown instead: two agents on one
    /// conversation would write over each other.
    fn carry_on_quest(&mut self, key: &str, id: &str) {
        let Some(q) = self.quest(key, id) else {
            return;
        };
        let Some((conversation, cwd)) = q.conversation.clone() else {
            return;
        };
        let dir = Some(PathBuf::from(&cwd))
            .filter(|d| crate::folders::stands(d) != crate::folders::Standing::Gone)
            .or_else(|| self.project_dir(key));
        let Some(dir) = dir else {
            return;
        };
        let name = Some(q.name.clone()).filter(|n| !n.trim().is_empty());
        let title = q.main.then(|| horadric_core::Title {
            text: q.title.clone(),
            custom: false,
        });
        self.carry_on_conversation(dir, conversation, name, title, self.chat_sessions);
    }

    /// Carries on conversation `id` in `dir` in a new tile, a Folio with
    /// `chat`. One a tile holds already is shown instead: two agents on
    /// one conversation would write over each other. The quest log and a
    /// Folio's history list both come here.
    pub(super) fn carry_on_conversation(
        &mut self,
        dir: PathBuf,
        id: String,
        name: Option<String>,
        title: Option<horadric_core::Title>,
        chat: bool,
    ) {
        let holder = self.shared.registry.lock().ok().and_then(|r| {
            r.all()
                .find(|s| s.claude_session_id.as_deref() == Some(id.as_str()))
                .map(|s| s.id.clone())
        });
        if let Some(h) = holder {
            self.reveal(&h, false);
            return;
        }
        let started = self.start_session(SessionSpec {
            name,
            resume: Some(id.clone()),
            show: true,
            ..SessionSpec::new(dir, chat)
        });
        let started = match started {
            Ok(id) => id,
            Err(e) => {
                eprintln!("horadric: cannot carry on the conversation: {e}");
                // Unless a dialog says so already.
                if self.start_failed.is_none() {
                    self.toasts
                        .show(crate::toast::Kind::Failed, "Not carried on", &e);
                }
                return;
            }
        };
        // Known before any hook says so: a pause before the next prompt
        // would otherwise resume nothing and start afresh.
        if let Ok(mut r) = self.shared.registry.lock() {
            if let Some(s) = r.get_mut(&started) {
                s.claude_session_id = Some(id);
                s.prompted = true;
                if title.is_some() {
                    s.title = title;
                }
            }
        }
    }

    /// A tile menu's History: the Folio's history list on the stage. A
    /// terminal tile has no composer, so a Folio of its project shows
    /// the list, or the quest log when the project has none.
    pub(super) fn history_list(&mut self, id: &str) {
        let key = self.project_of(id);
        let folio = if self.folios.contains_key(id) {
            Some(id.to_string())
        } else {
            let mut mine: Vec<&String> = (self.folios.keys())
                .filter(|f| key.is_some() && self.project_of(f) == key)
                .collect();
            mine.sort();
            mine.first().map(|f| f.to_string())
        };
        match (folio, key) {
            (Some(f), _) => {
                let held = self.held_conversations();
                self.reveal(&f, false);
                crate::folio::open_history(&f, &held);
            }
            (None, Some(k)) => self.open_quest_log(&k),
            (None, None) => {}
        }
    }

    /// Starts a session in the project on Claude Code's own picker of
    /// every conversation in its folder, for the ones past the main line's.
    fn pick_conversation(&mut self, key: &str) {
        let Some(dir) = self.project_dir(key) else {
            return;
        };
        let args = Agent::Claude.resume_args(None);
        if let Err(e) = self.start_in(None, dir, args, Agent::Claude, false) {
            eprintln!("horadric: cannot open the conversation picker: {e}");
        }
    }
}
