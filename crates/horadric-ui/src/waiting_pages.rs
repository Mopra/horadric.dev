//! The browser pages open before the start, until each can open again.
//! Which login profile they open in is read from the project's folder, and
//! a file's tab is served from a folder that may be on another drive, so a
//! page waits for both to answer. Until then it stays in what is saved:
//! an app closed meanwhile opens it at a later start.

use std::collections::BTreeMap;
use std::path::PathBuf;

use horadric_core::afar;
use horadric_core::saved::{SavedPages, SavedTab};

use super::{App, WEB};
use crate::console::Console;
use crate::toast::Kind;
use crate::{folders, forge, town, web};

/// `saved` parted into the tabs that can open and those that wait. The one
/// shown stays so in its part, and the other part shows its first.
fn part(
    saved: &SavedPages,
    ready: impl Fn(&SavedTab) -> bool,
) -> (Option<SavedPages>, Option<SavedPages>) {
    let (mut now, mut later) = (SavedPages::default(), SavedPages::default());
    for (i, tab) in saved.tabs.iter().enumerate() {
        let to = if ready(tab) { &mut now } else { &mut later };
        if i == saved.active {
            to.active = to.tabs.len();
        }
        to.tabs.push(tab.clone());
    }
    let some = |p: SavedPages| (!p.tabs.is_empty()).then_some(p);
    (some(now), some(later))
}

/// The open pages with those that still wait after them, to save.
pub(super) fn with_waiting(
    mut open: BTreeMap<String, SavedPages>,
    waiting: &BTreeMap<String, SavedPages>,
) -> BTreeMap<String, SavedPages> {
    for (key, late) in waiting {
        match open.get_mut(key) {
            Some(p) => p.tabs.extend(late.tabs.iter().cloned()),
            None => {
                open.insert(key.clone(), late.clone());
            }
        }
    }
    open
}

/// The folders the pages of `key` need an answer from.
fn folders_of(key: &str, saved: &SavedPages) -> Vec<PathBuf> {
    let own = afar::split_key(key).is_none() && !key.is_empty();
    let roots = saved.tabs.iter().filter_map(|t| forge::root_of(&t.url));
    own.then(|| PathBuf::from(key))
        .into_iter()
        .chain(roots)
        .collect()
}

impl App {
    /// Has every folder a waiting page needs looked at, without waiting.
    pub(super) fn look_for_pages(&self) {
        for (key, saved) in &self.waiting_pages {
            for dir in folders_of(key, saved) {
                folders::nudge(&dir);
            }
        }
    }

    /// The first look after the start, which waits a moment for them all.
    pub(super) fn restore_first_webs(&mut self) {
        let dirs: Vec<PathBuf> = (self.waiting_pages.iter())
            .flat_map(|(key, saved)| folders_of(key, saved))
            .collect();
        folders::look_at(&dirs);
        self.restore_webs();
    }

    /// Opens the pages left open before a reload or a crash whose folders
    /// answer, each in its project's grid, as an agent's would be: no
    /// stage, no keyboard. A browser that stood in a window of its own does
    /// again.
    pub(super) fn restore_webs(&mut self) {
        if self.waiting_pages.is_empty() || self.frozen || self.carry_first.is_some() {
            return;
        }
        let mut opened = false;
        for (key, saved) in std::mem::take(&mut self.waiting_pages) {
            let own = afar::split_key(&key).is_some()
                || key.is_empty()
                || folders::settled(std::path::Path::new(&key));
            let known = own && (web::is_open(&key) || town::profile_for(&key).is_ok());
            let ready = |t: &SavedTab| {
                known && forge::root_of(&t.url).is_none_or(|root| folders::settled(&root))
            };
            let (now, later) = part(&saved, ready);
            if let Some(later) = later {
                self.waiting_pages.insert(key.clone(), later);
            }
            let Some(now) = now else {
                continue;
            };
            let new = !self.webs.contains_key(&key);
            if new {
                let serial = self.next_serial;
                self.next_serial += 1;
                let page = Console::web(format!("{WEB}{key}"), serial, key.clone());
                self.webs.insert(key.clone(), page);
            }
            web::restore(&key, &now);
            if new && self.web_rects.contains_key(&key) {
                self.pop_web(&key, true);
            }
            opened = true;
        }
        if opened {
            self.sync_stage();
        }
    }

    /// Whether the project's browser can open: it is known whose logins it
    /// opens on. With `tell`, the human hears why not.
    pub(super) fn may_browse(&self, key: &str, tell: bool) -> bool {
        if web::is_open(key) {
            return true;
        }
        let may = town::profile_for(key);
        if let (Err(e), true) = (&may, tell) {
            self.toasts
                .show(Kind::Failed, "The browser did not open", &e.to_string());
        }
        may.is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pages(urls: &[&str], active: usize) -> SavedPages {
        let tab = |u: &&str| SavedTab {
            url: u.to_string(),
            title: String::new(),
            driver: None,
        };
        SavedPages {
            tabs: urls.iter().map(tab).collect(),
            active,
        }
    }

    #[test]
    fn a_tab_whose_folder_is_away_waits_and_the_shown_one_stays_shown() {
        let up = |t: &SavedTab| !t.url.starts_with("away");
        let (now, later) = part(&pages(&["a", "away1", "b", "away2"], 2), up);
        assert_eq!(now, Some(pages(&["a", "b"], 1)));
        assert_eq!(later, Some(pages(&["away1", "away2"], 0)));
        let (now, later) = part(&pages(&["away1", "a", "away2"], 2), up);
        assert_eq!(
            (now, later),
            (Some(pages(&["a"], 0)), Some(pages(&["away1", "away2"], 1)))
        );
        assert_eq!(part(&pages(&["a"], 0), up), (Some(pages(&["a"], 0)), None));
        assert_eq!(
            part(&pages(&["away"], 0), up),
            (None, Some(pages(&["away"], 0)))
        );
    }

    #[test]
    fn pages_that_wait_are_saved_with_the_open_ones() {
        let map = |all: &[(&str, SavedPages)]| -> BTreeMap<String, SavedPages> {
            all.iter()
                .map(|(k, p)| (k.to_string(), p.clone()))
                .collect()
        };
        let open = map(&[("a", pages(&["x", "y"], 1))]);
        let waiting = map(&[("a", pages(&["z"], 0)), ("b", pages(&["w"], 0))]);
        let all = with_waiting(open, &waiting);
        assert_eq!(
            all,
            map(&[("a", pages(&["x", "y", "z"], 1)), ("b", pages(&["w"], 0))])
        );
    }
}
