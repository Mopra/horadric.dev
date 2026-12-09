//! A tile for each quest that is out in the cloud or back from it, so the
//! work shows among the project's sessions though no session here does
//! it. The tiles are made from the quest log each time it is read, as a
//! background session's tile is made from what `claude agents` lists, and
//! are never saved: the log is what keeps them.
//!
//! Only quests Horadric sent get one. The account's other cloud sessions
//! have no source to list them from.

use horadric_core::tasks::{self, Task};
use horadric_core::{Phase, Registry, Session, WaitReason};

use crate::board::{self, CloudRow};
use crate::project::folder_key;

const PREFIX: &str = "cloud-";

/// The Horadric id of the tile for the quest titled `title`. The same for
/// the same quest, so a second reading of the log finds the first tile.
pub fn tile_id(title: &str) -> String {
    format!("{PREFIX}{}", tasks::slug(title))
}

/// Whether a Horadric id is a cloud quest's tile.
pub fn is_tile(id: &str) -> bool {
    id.strip_prefix(PREFIX).is_some_and(|slug| !slug.is_empty())
}

/// What a quest's tile shows.
#[derive(Debug, Clone, PartialEq)]
pub struct Tile {
    pub id: String,
    pub name: String,
    pub phase: Phase,
    pub line: &'static str,
}

/// The tile of a quest that is out or back, none for any other. One that
/// is out reads as working, which the tile shows with its runes, a silent
/// one as idle. One that is back reads as done rather than as waiting: a
/// waiting tile raises a notification of its own, which would take the
/// click from the one that offers the merge. A stuck one does wait on the
/// human, and nothing else tells them: its tile is the one that asks.
fn tile(task: &Task, now: u64) -> Option<Tile> {
    let (phase, line) = match board::cloud_row(task, false, now)? {
        CloudRow::Waiting | CloudRow::Unready => return None,
        CloudRow::Sending(_) => (Phase::Working, "On its way to the cloud"),
        CloudRow::Stuck(_) => (
            Phase::Waiting(WaitReason::Input),
            "Stuck on its way to the cloud. Was it sent?",
        ),
        CloudRow::Out(_) => (Phase::Working, "In the cloud"),
        CloudRow::Silent(_) => (Phase::Idle, "No word from the cloud"),
        CloudRow::Landed => (Phase::Done, "Back from the cloud, review and merge"),
    };
    Some(Tile {
        id: tile_id(&task.title),
        name: tasks::one_line(&task.title),
        phase,
        line,
    })
}

/// The tiles a log asks for, one per id: two quests whose titles shorten
/// to the same words share the first one's tile.
pub fn tiles(list: &[Task], now: u64) -> Vec<Tile> {
    let mut out: Vec<Tile> = Vec::new();
    for t in list.iter().filter_map(|t| tile(t, now)) {
        if !out.iter().any(|o| o.id == t.id) {
            out.push(t);
        }
    }
    out
}

/// The quest a tile stands for in `list`.
pub fn quest_of<'a>(id: &str, list: &'a [Task], now: u64) -> Option<&'a Task> {
    list.iter()
        .find(|t| tile(t, now).is_some_and(|tile| tile.id == id))
}

/// Makes the cloud tiles of the project `key` in `dir` match its log:
/// adds the missing, says how each stands, and removes those whose quest
/// is merged, taken back or gone. True when a tile came or went. A tile of
/// the same id in another project is left as it is.
pub fn sync(r: &mut Registry, key: &str, dir: &str, list: &[Task], now: u64) -> bool {
    let wanted = tiles(list, now);
    let ours = |s: &Session| is_tile(&s.id) && folder_key(&s.cwd) == key;
    let gone: Vec<String> = r
        .all()
        .filter(|s| ours(s) && !wanted.iter().any(|w| w.id == s.id))
        .map(|s| s.id.clone())
        .collect();
    let mut changed = !gone.is_empty();
    for id in gone {
        r.remove(&id);
    }
    for w in wanted {
        match r.get_mut(&w.id) {
            Some(s) if ours(s) => {
                if s.phase != w.phase {
                    s.phase = w.phase;
                    s.since = std::time::SystemTime::now();
                }
                s.last_line = w.line.to_string();
            }
            Some(_) => {}
            None => {
                let mut s = Session::new(w.id, w.name, dir);
                s.phase = w.phase;
                s.last_line = w.line.to_string();
                r.add(s);
                changed = true;
            }
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use horadric_core::cloud::{self, Sent};

    const LOG: &str = "- [ ] Fix the login\n\
        \x20 Runs: cloud\n\
        - [ ] Tidy the footer\n\
        - [ ] Write the notes\n\
        \x20 Runs: cloud\n";

    fn sent() -> Sent {
        Sent {
            id: "trig_01EXAMPLE".into(),
            at: tasks::parse_utc("2026-12-09T10:00Z").unwrap(),
            branch: "claude/fix-the-login".into(),
        }
    }

    fn out() -> String {
        cloud::send_line(LOG, 0, "Fix the login", &sent()).unwrap()
    }

    fn landed() -> String {
        let line = "- [!] Fix the login {you: Review claude/fix-the-login} \
                    {since: 2026-12-09T11:00Z}";
        tasks::replace_line(&out(), 0, line).unwrap()
    }

    #[test]
    fn only_a_quest_out_or_back_gets_a_tile() {
        let at = sent().at;
        let of = |text: &str, now| tiles(&tasks::parse(text), now);
        assert!(of(LOG, at).is_empty());
        let one = of(&out(), at + 60);
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].id, "cloud-fix-the-login");
        assert_eq!(one[0].name, "Fix the login");
        assert_eq!(one[0].phase, Phase::Working);
        assert_eq!(of(&out(), at + cloud::QUIET)[0].phase, Phase::Idle);
        assert_eq!(of(&landed(), at + 7200)[0].phase, Phase::Done);
        // Merged and done, or taken back, the tile goes.
        assert!(of(&landed().replace("[!]", "[x]"), at).is_empty());
        let back = cloud::take_back(&out(), 0, "Fix the login").unwrap();
        assert!(of(&back, at).is_empty());
        assert!(is_tile("cloud-fix-the-login") && !is_tile("cloud-") && !is_tile("bg-1"));
    }

    #[test]
    fn a_stuck_quest_has_a_tile_that_waits_on_the_human() {
        let at = sent().at;
        let text = cloud::sending_line(LOG, 0, "Fix the login", &sent().branch, at).unwrap();
        let list = tasks::parse(&text);
        assert_eq!(tiles(&list, at + 60)[0].phase, Phase::Working);
        let late = at + cloud::STUCK;
        assert_eq!(tiles(&list, late)[0].phase, Phase::Waiting(WaitReason::Input));
        // The tile leads to the quest, so its click can ask.
        assert!(quest_of("cloud-fix-the-login", &list, late).is_some());
    }

    #[test]
    fn a_tile_finds_its_quest_again() {
        let list = tasks::parse(&out());
        let at = sent().at;
        let found = quest_of("cloud-fix-the-login", &list, at).unwrap();
        assert_eq!((found.line, found.title.as_str()), (0, "Fix the login"));
        assert!(quest_of("cloud-write-the-notes", &list, at).is_none());
        assert!(quest_of("cloud-fix-the-login", &tasks::parse(LOG), at).is_none());
    }
}
