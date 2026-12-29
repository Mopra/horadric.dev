//! What the Forge's page of a folder and a deck's grid do with the mouse,
//! by name, for the Hireling: files made, renamed, moved and thrown away,
//! words changed in one, and a deck's slides arranged. Only inside the
//! project's folder, as on the page.

use std::path::{Path, PathBuf};

use horadric_core::hireling_act::{pick_title, plain, titled};
use serde_json::json;

use super::home::{self, files, New};
use super::{edit, same};
use crate::web;

/// The most a file brought into the project may hold, as when dropped.
const BROUGHT_MOST: u64 = 100 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Do {
    Note,
    Deck,
    Table,
    Folder,
    Rename,
    Duplicate,
    Move,
    Delete,
    /// A file from elsewhere copied into the project.
    Bring,
    Reword,
    MoveSlide,
    CopySlide,
    NewSlide,
    DeleteSlide,
}

/// Where names are looked for.
pub struct Place {
    root: PathBuf,
    /// The folder the shown tab is of, or is of a file in.
    here: Option<PathBuf>,
    /// The file it shows.
    file: Option<PathBuf>,
}

/// What was done, and the file to show for it.
pub struct Done {
    pub said: String,
    pub open: Option<PathBuf>,
}

/// On the UI thread: the project `key` in `root`, and what it shows.
pub fn place(key: &str, root: &Path) -> Place {
    let tab = web::shown_tab(key);
    let file = tab.and_then(|t| super::file_of(key, t));
    let folder = tab
        .and_then(|t| super::folder_of(key, t))
        .map(|(_, dir)| dir);
    let here = folder.or_else(|| Some(file.as_ref()?.parent()?.to_path_buf()));
    Place {
        root: root.to_path_buf(),
        here: here.filter(|d| home::within(root, d)),
        file,
    }
}

/// On the UI thread: the folder pages of `key` list again.
pub fn list_again(key: &str) {
    let tabs: Vec<u64> = super::TABS.with(|t| {
        t.borrow()
            .iter()
            .filter(|f| f.key == key && f.folder)
            .map(|f| f.id)
            .collect()
    });
    for tab in tabs {
        home::on_message(key, tab, &json!({"forge": "home", "op": "list", "seq": 0}));
    }
}

/// Does `what` to what `text` and `answers` name. It reads and writes the
/// disk, so on a thread.
pub fn run(at: &Place, what: Do, text: &str, answers: &[String]) -> Result<Done, String> {
    let text = text.trim();
    let next = answers.first().map(|s| s.trim()).unwrap_or_default();
    let done = |said: String| Ok(Done { said, open: None });
    let made = |p: PathBuf| Done {
        said: format!("Made {}.", at.told(&p)),
        open: Some(p),
    };
    let root = at.root.as_path();
    match what {
        Do::Note => at.make(New::Note, text).map(made),
        Do::Deck => at.make(New::Deck, text).map(made),
        Do::Table => at.make(New::Table, text).map(made),
        Do::Folder => {
            let (dir, name) = at.new_name(text)?;
            let p = files::make_folder(root, &dir, &name).map_err(said)?;
            done(format!("Made the folder {}.", at.told(&p)))
        }
        Do::Rename => {
            let (dir, name) = at.find(text)?;
            if next.is_empty() {
                return Err(format!("Not done: say the new name of {name} in answers."));
            }
            // A name without its ending keeps the one it had.
            let to = match (Path::new(&name).extension(), Path::new(next).extension()) {
                (Some(ext), None) if !dir.join(&name).is_dir() => {
                    format!("{next}.{}", ext.to_string_lossy())
                }
                _ => next.to_string(),
            };
            files::rename(root, &dir, &name, &to).map_err(said)?;
            done(format!("{name} is {to} now."))
        }
        Do::Duplicate => {
            let (dir, name) = at.find(text)?;
            let p = files::duplicate(root, &dir, &name).map_err(said)?;
            done(format!("Copied {name} to {}.", at.told(&p)))
        }
        Do::Move => {
            let (dir, name) = at.find(text)?;
            let into = at.folder(next)?;
            let p = files::move_into(root, &dir, &name, &into).map_err(said)?;
            done(format!("Moved it to {}.", at.told(&p)))
        }
        Do::Delete => {
            let all: Vec<&str> = (text.lines().chain(answers.iter().map(String::as_str)))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            if all.is_empty() {
                return Err("Not done: say which file in text, by its path.".into());
            }
            // All are found before any goes.
            let found: Vec<(PathBuf, String)> =
                all.iter().map(|s| at.find(s)).collect::<Result<_, _>>()?;
            for (dir, name) in &found {
                files::recycle(root, dir, std::slice::from_ref(name)).map_err(said)?;
            }
            let names: Vec<&str> = found.iter().map(|(_, n)| n.as_str()).collect();
            done(format!(
                "In the Recycle Bin, to be had back from there: {}.",
                names.join(", ")
            ))
        }
        Do::Bring => {
            let from = PathBuf::from(text.trim_matches('"'));
            let name = from.file_name().map(|n| n.to_string_lossy().into_owned());
            let size = std::fs::metadata(&from)
                .ok()
                .filter(|m| m.is_file())
                .map(|m| m.len());
            let (Some(name), Some(size), true) = (name, size, from.is_absolute()) else {
                return Err(format!(
                    "There is no file {text}. Say its whole path in text."
                ));
            };
            if size > BROUGHT_MOST {
                return Err(format!("{name} is over 100 MB, too large to copy in here."));
            }
            let into = match next {
                "" => at.here.clone().unwrap_or_else(|| at.root.clone()),
                next => at.folder(next)?,
            };
            let bytes = std::fs::read(&from).map_err(said)?;
            let p = files::keep(root, &into, &name, &bytes).map_err(said)?;
            done(format!("Copied it to {}.", at.told(&p)))
        }
        Do::Reword => {
            let file = match text {
                "" => at
                    .file
                    .clone()
                    .ok_or("Say which file in text, by its path.")?,
                text => {
                    let (dir, name) = at.find(text)?;
                    dir.join(name)
                }
            };
            let [old, new] = answers else {
                return Err(
                    "Not done: say in answers the words that stand there now, then \
                            the words to stand there instead."
                        .into(),
                );
            };
            edit::reword(&file, old, new)?;
            done(format!("Changed it in {}.", at.told(&file)))
        }
        Do::MoveSlide | Do::CopySlide | Do::NewSlide | Do::DeleteSlide => {
            let file = at.file.clone().ok_or("No deck is shown. Open it first.")?;
            edit::arrange(&file, what == Do::NewSlide, |n| order(what, n, text, next))?;
            done(match what {
                Do::MoveSlide => format!("Slide {text} is number {next} now."),
                Do::CopySlide => format!("A copy of slide {text} stands after it."),
                Do::NewSlide => format!("A new slide stands after slide {text}."),
                _ => format!("Slide {text} is gone."),
            })
        }
    }
}

fn said(e: std::io::Error) -> String {
    e.to_string()
}

/// The order `what` puts the `n` slides of a deck in: its current ones by
/// number, one doubled for a copy.
fn order(what: Do, n: usize, which: &str, to: &str) -> Result<Vec<usize>, String> {
    let number = |s: &str| match plain(s).trim_start_matches("slide ") {
        "first" => Ok(1),
        "last" => Ok(n),
        s => (s.parse::<usize>().ok())
            .filter(|k| (1..=n).contains(k))
            .ok_or_else(|| format!("Say a slide from 1 to {n}.")),
    };
    let at = number(which)?;
    let mut order: Vec<usize> = (1..=n).collect();
    match what {
        Do::MoveSlide => {
            let to = number(to)?;
            let k = order.remove(at - 1);
            order.insert(to - 1, k);
        }
        Do::DeleteSlide => {
            order.remove(at - 1);
        }
        _ => order.insert(at, at),
    }
    Ok(order)
}

impl Place {
    /// `p` as the human reads it, from the project's folder on.
    fn told(&self, p: &Path) -> String {
        let rel = p.strip_prefix(&self.root).unwrap_or(p);
        rel.to_string_lossy().replace('\\', "/")
    }

    /// Where `said` may be: whole, in the folder shown, or in the project.
    fn may_be(&self, said: &str) -> Vec<PathBuf> {
        let said = said.trim().trim_matches('"').replace('/', "\\");
        let path = PathBuf::from(said.trim_end_matches('\\'));
        match path.is_absolute() {
            true => vec![path],
            false => (self.here.iter().chain([&self.root]))
                .map(|d| d.join(&path))
                .collect(),
        }
    }

    /// The file or folder `said` names whole, as its folder and its name
    /// there. It must not be guessed: it may be to be thrown away.
    fn find(&self, said: &str) -> Result<(PathBuf, String), String> {
        if said.trim().is_empty() {
            return Err("Not done: say which file in text, by its path.".into());
        }
        let all = self.may_be(said);
        let hit = all.iter().find(|p| p.exists());
        let parts = |p: &Path| {
            Some((
                p.parent()?.to_path_buf(),
                p.file_name()?.to_string_lossy().into_owned(),
            ))
        };
        if let Some((dir, name)) = hit.and_then(|p| parts(p)) {
            if same(&dir.join(&name), &self.root) || !home::within(&self.root, &dir) {
                return Err(format!("{said} is not in the project's folder."));
            }
            return Ok((dir, name));
        }
        let near = all
            .iter()
            .filter_map(|p| parts(p))
            .find(|(dir, _)| dir.is_dir());
        let Some((dir, name)) = near.filter(|(dir, _)| home::within(&self.root, dir)) else {
            return Err(format!("There is no {said} in the project."));
        };
        let there: Vec<String> = (std::fs::read_dir(&dir).into_iter().flatten().flatten())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        Err(
            match pick_title(&titled(there.iter().map(String::as_str)), &name) {
                Ok(i) => format!(
                    "There is no {said}. Is it {}?",
                    self.told(&dir.join(&there[i]))
                ),
                Err(why) => why,
            },
        )
    }

    /// The folder `said` names, the project's own for an empty name.
    fn folder(&self, said: &str) -> Result<PathBuf, String> {
        if matches!(
            plain(said).as_str(),
            "" | "top" | "the top" | "the top folder" | "root"
        ) {
            return Ok(self.root.clone());
        }
        let hit = self.may_be(said).into_iter().find(|p| p.is_dir());
        hit.filter(|p| home::within(&self.root, p))
            .ok_or_else(|| format!("There is no folder {said} in the project."))
    }

    /// The folder and the name of a thing to be made.
    fn new_name(&self, said: &str) -> Result<(PathBuf, String), String> {
        let said = said.trim().trim_matches('"').replace('\\', "/");
        let (dir, name) = match said.trim_end_matches('/').rsplit_once('/') {
            Some((dir, name)) => (self.folder(dir)?, name.to_string()),
            None => (
                self.here.clone().unwrap_or_else(|| self.root.clone()),
                said.clone(),
            ),
        };
        match files::name_ok(&name) {
            true => Ok((dir, name)),
            false => Err(format!(
                "\"{name}\" is not a name to give it. Say one in text."
            )),
        }
    }

    fn make(&self, what: New, said: &str) -> Result<PathBuf, String> {
        let made = match said {
            "" => home::create(self.here.as_ref().unwrap_or(&self.root), what),
            said => {
                let (dir, name) = self.new_name(said)?;
                home::create_as(&dir, what, &name)
            }
        };
        made.map_err(|e| format!("It could not be made: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slides_are_named_by_their_number() {
        let of = |what, which, to| order(what, 4, which, to);
        assert_eq!(of(Do::MoveSlide, "4", "first"), Ok(vec![4, 1, 2, 3]));
        assert_eq!(of(Do::MoveSlide, "slide 1", "3"), Ok(vec![2, 3, 1, 4]));
        assert_eq!(of(Do::DeleteSlide, "last", ""), Ok(vec![1, 2, 3]));
        assert_eq!(of(Do::NewSlide, "2", ""), Ok(vec![1, 2, 2, 3, 4]));
        assert!(of(Do::DeleteSlide, "5", "").is_err() && of(Do::MoveSlide, "1", "").is_err());
    }

    #[test]
    fn files_are_found_whole_and_stay_in_the_project() {
        let top = std::env::temp_dir().join(format!("forge-by-name-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        let root = top.join("project");
        std::fs::create_dir_all(root.join("docs")).unwrap();
        std::fs::write(top.join("other.md"), "x").unwrap();
        std::fs::write(root.join("docs/plan.md"), "Fix it.\nFix all.\n").unwrap();
        let at = Place {
            root: root.clone(),
            here: None,
            file: None,
        };
        let go = |what, text: &str, answers: &[&str]| {
            let answers: Vec<String> = answers.iter().map(|s| s.to_string()).collect();
            run(&at, what, text, &answers).map(|d| d.said)
        };
        assert!(go(Do::Rename, "../other.md", &["b.md"])
            .unwrap_err()
            .contains("not in"));
        assert!(go(Do::Delete, "docs/pla.md", &[])
            .unwrap_err()
            .contains("plan.md"));
        assert!(go(Do::Delete, "", &[]).is_err());
        // Words that stand there twice say nothing about which.
        assert!(go(Do::Reword, "docs/plan.md", &["Fix", "Mend"])
            .unwrap_err()
            .contains('2'));
        go(Do::Reword, "docs/plan.md", &["Fix it", "Mend it"]).unwrap();
        go(Do::Rename, "docs/plan.md", &["The plan"]).unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join("docs/The plan.md")).unwrap(),
            "Mend it.\nFix all.\n"
        );
        go(Do::Folder, "docs/old", &[]).unwrap();
        go(Do::Move, "docs/The plan.md", &["docs/old"]).unwrap();
        go(Do::Table, "docs/Costs", &[]).unwrap();
        assert!(
            root.join("docs/old/The plan.md").is_file() && root.join("docs/Costs.csv").is_file()
        );
        assert!(go(Do::Bring, "other.md", &[]).is_err());
        go(Do::Bring, &top.join("other.md").to_string_lossy(), &["top"]).unwrap();
        assert!(root.join("other.md").is_file());
        let _ = std::fs::remove_dir_all(&top);
    }
}
