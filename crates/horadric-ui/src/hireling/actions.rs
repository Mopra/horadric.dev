//! The Hireling doing what a menu, a button, a shortcut or a gesture in
//! Horadric does: `hireling_actions` finds them by name, `hireling_do`
//! runs one. A line of a menu runs through the function the click calls,
//! its questions answered by [`acting`]; what no menu offers is a [`Deed`].
//! So a line added to a menu is covered the day it is there, and a new
//! gesture has to say in [`reach`] how it is before it compiles.
//!
//! Both run outside the app's borrow, since a menu's function takes the
//! app as it goes, and after a thread has read what the project's menu
//! needs of transcripts and git, so the window thread waits for neither.

use std::path::{Path, PathBuf};
use std::time::Duration;

use horadric_core::hireling_act::{self as act, Choice, Deed, Step};
use horadric_core::Setting;
use horadric_hooks::listener::Reply;
use serde_json::json;

use super::super::runner::{self, runeword};
use super::super::{
    account_menu, model_menu, outside, outside_from, portal_key, project_menu, tab_menu, tile_menu, tray_menu,
    web_menu, with_app, App, Input, ProjectRead,
};
use crate::acting::{self, Script};
use crate::folio::{self, Card};
use crate::forge::bar::{self, Button};
use crate::forge::by_name;
use crate::hotkey::Action;
use crate::keys::FontStep;
use crate::pane::Far;
use crate::project::project_key;
use crate::quests::{cloud, Menu, Runner as _, Warriv as _};
use crate::window::{project_name, List};
use crate::{asked, contextpanel, orb, questlog, web};

/// How many lines a list answers.
const LISTED: usize = 60;
/// How long the Hireling has to say so before what it did ends it.
const LAST_WORDS: Duration = Duration::from_secs(8);

const BUSY: &str = "Horadric is busy, try again.";

/// What a call asked for. No Debug: an answer may be a secret.
#[derive(Default)]
pub(super) struct Wanted {
    /// What to look for, of `hireling_actions`.
    pub find: String,
    pub action: String,
    pub project: String,
    pub session: String,
    pub quest: String,
    pub stone: String,
    /// None when left out: an empty one is an answer too, and gives a
    /// session's naming back to Claude.
    pub text: Option<String>,
    pub notes: Option<String>,
    pub answers: Vec<String>,
}

impl Drop for Wanted {
    fn drop(&mut self) {
        self.text.iter_mut().for_each(crate::field::zero);
        self.answers.iter_mut().for_each(crate::field::zero);
    }
}

/// What an action is about: what was named, else what the stage shows.
#[derive(Default, Clone)]
struct Target {
    /// The project's key, name and folder.
    project: Option<(String, String, PathBuf)>,
    session: Option<(String, String)>,
    quest: Option<(String, usize, String)>,
    /// A quest was named that the log does not have now: a past one, or a
    /// slip. Why, for when nothing else fits.
    no_quest: Option<String>,
    stone: Option<String>,
    named: Named,
}

/// What the call itself named, against what the stage shows. An action is
/// looked for in what that has alone, so that "stop" said of a runestone
/// stops no session.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
struct Named {
    project: bool,
    session: bool,
    quest: bool,
    stone: bool,
}

impl Named {
    fn any(self) -> bool {
        self.project || self.session || self.quest || self.stone
    }

    /// A project named beside something in it only says where that is.
    fn only_project(self) -> bool {
        self.project && !self.session && !self.quest && !self.stone
    }
}

impl Target {
    fn key(&self) -> Result<&str, String> {
        (self.project.as_ref().map(|(k, ..)| k.as_str()))
            .ok_or_else(|| "Say which project: the stage shows none.".into())
    }

    fn dir(&self) -> Result<&Path, String> {
        (self.project.as_ref().map(|(.., d)| d.as_path()))
            .ok_or_else(|| "Say which project: the stage shows none.".into())
    }

    fn session(&self) -> Result<&str, String> {
        (self.session.as_ref().map(|(id, _)| id.as_str()))
            .ok_or_else(|| "Say which session: none is in front on the stage.".into())
    }
}

/// Where a line stands: each a menu, or a set of things done by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Group {
    Quest,
    Stone,
    Session,
    Chat,
    /// What no menu offers, [`act::ACTS`].
    Deeds,
    Project,
    QuestLog,
    Stones,
    Browser,
    Tab,
    Forge,
    Export,
    Shortcuts,
    Hireling,
    Tray,
    Accounts,
    Models,
    Portal,
    Window,
}

impl Group {
    /// In the order a name is looked for: what was named first.
    const ALL: [Group; 19] = [
        Group::Quest,
        Group::Stone,
        Group::Session,
        Group::Chat,
        Group::Deeds,
        Group::Project,
        Group::QuestLog,
        Group::Stones,
        Group::Browser,
        Group::Tab,
        Group::Forge,
        Group::Export,
        Group::Shortcuts,
        Group::Hireling,
        Group::Tray,
        Group::Accounts,
        Group::Models,
        Group::Portal,
        Group::Window,
    ];

    fn label(self) -> &'static str {
        match self {
            Group::Quest => "The quest",
            Group::Stone => "The runestone",
            Group::Session => "The session",
            Group::Chat => "The session's chat",
            Group::Deeds => "Gestures and buttons",
            Group::Project => "The project",
            Group::QuestLog => "The quest log and Warriv",
            Group::Stones => "The runestones",
            Group::Browser => "The browser pane",
            Group::Tab => "The browser's tab",
            Group::Forge => "The Forge's file",
            Group::Export => "Export of the Forge's file",
            Group::Shortcuts => "Shortcuts",
            Group::Hireling => "The Hireling's orb",
            Group::Tray => "The tray",
            Group::Accounts => "Claude accounts",
            Group::Models => "The model for new sessions",
            Group::Portal => "Town Portal",
            Group::Window => "The stage's window",
        }
    }
}

/// The groups there are for `t`, in the order a name is looked for, each
/// with how near it is to what was named: what ends something is looked
/// for in the nearest first and to the end.
fn groups(t: &Target) -> Vec<(u8, Group)> {
    let n = t.named;
    let mut all = Vec::new();
    if n.quest {
        all.push((0, Group::Quest));
    }
    if n.stone {
        all.push((0, Group::Stone));
    }
    if n.session {
        all.extend([(1, Group::Session), (1, Group::Chat)]);
    }
    if n.only_project() {
        all.push((0, Group::Project));
        for g in Group::ALL {
            match g {
                Group::QuestLog
                | Group::Stones
                | Group::Browser
                | Group::Tab
                | Group::Forge
                | Group::Export => all.push((1, g)),
                // "Close" said of a project is not said of a session in it.
                Group::Session | Group::Chat => all.push((2, g)),
                _ => {}
            }
        }
    }
    if !n.any() {
        return Group::ALL.into_iter().map(|g| (0, g)).collect();
    }
    let at = all
        .iter()
        .position(|(tier, _)| *tier > 0)
        .unwrap_or(all.len());
    all.insert(at, (0, Group::Deeds));
    all
}

/// Whether the deed at `id` of [`act::ACTS`] is about what was named.
fn deed_for(id: usize, n: Named) -> bool {
    let needs = act::plain(act::ACTS[id].needs);
    let about = |what: &str| needs.split(' ').any(|w| w == what);
    !n.any()
        || n.quest && about("quest")
        || n.stone && about("stone")
        || (n.session || n.only_project()) && about("session")
        || n.only_project() && about("project")
}

/// Whether the portal is open: closed, its key opens it and has no menu.
fn portal_open() -> bool {
    horadric_hooks::state_dir()
        .and_then(|d| horadric_core::portal::Config::load(&d))
        .is_some_and(|c| c.enabled)
}

/// The shortcuts that are something to do by name. Dictation in a pane is
/// a key of that pane, the accounts have a group, the Hireling's own
/// chord calls it, which it has been, and the one that silences it would
/// stop the turn that ran it.
fn shortcuts() -> impl Iterator<Item = Action> {
    (Action::ALL.into_iter()).filter(|a| {
        !matches!(
            a,
            Action::Dictate | Action::Account | Action::Hireling | Action::HirelingHush
        )
    })
}

/// The Forge's buttons for the file or folder shown, those with a menu of
/// their own left out.
fn forge_buttons(key: &str) -> Vec<(Button, &'static str, bool)> {
    let Some(shown) = bar::shown(key) else {
        return Vec::new();
    };
    (shown.buttons.iter())
        .filter(|b| **b != Button::Export)
        .map(|b| (*b, bar::tip(*b), shown.lit.contains(b)))
        .collect()
}

/// A line that is no menu's.
fn line(id: usize, name: &str, detail: &str, checked: bool) -> Choice {
    Choice {
        id: Some(id),
        path: name.into(),
        detail: detail.into(),
        checked,
    }
}

/// Opens the menu of `g`, as the click on it does. Outside the app's
/// borrow, with a script armed. None when it has none here.
fn click(g: Group, t: &Target) -> Option<()> {
    let key = t.project.as_ref().map(|(k, ..)| k.as_str());
    let browser = || key.filter(|k| with_app(|a| a.webs.contains_key(*k)) == Some(true));
    match g {
        Group::Quest => {
            let (key, line, title) = t.quest.clone()?;
            let away = with_app(|a| {
                let task = a.task_at(&key, line, &title)?;
                Some(cloud::is_out(&task) || crate::board::landed_branch(&task).is_some())
            })
            .flatten()?;
            runner::show_menu(match away {
                true => Menu::Cloud(key, line, title),
                false => Menu::Item(key, line, title),
            });
        }
        Group::Stone => runeword::stone_menu(key?, Some(t.stone.as_deref()?)),
        Group::Session => tile_menu(&t.session.as_ref()?.0),
        Group::Project => project_menu(key?),
        Group::QuestLog => runner::show_menu(Menu::Mode(key?.into())),
        Group::Stones => runeword::stone_menu(key?, None),
        Group::Browser => web_menu(browser()?, None),
        Group::Tab => tab_menu(browser()?, web::shown_tab(key?)?),
        Group::Export => {
            let key = browser()?;
            if !bar::shown(key)?.buttons.contains(&Button::Export) {
                return None;
            }
            bar::press(Button::Export, key);
        }
        Group::Hireling => orb::open_menu(),
        Group::Tray => tray_menu(with_app(|a| a.notify)?),
        Group::Accounts => account_menu(),
        Group::Models => model_menu(None),
        Group::Portal => {
            if !portal_open() {
                return None;
            }
            portal_key();
        }
        Group::Window => with_app(|a| a.stage.as_ref().map(|s| s.window_menu())).flatten()?,
        Group::Chat | Group::Deeds | Group::Forge | Group::Shortcuts => return None,
    }
    Some(())
}

/// The lines of `g`, with nothing done.
fn lines(g: Group, t: &Target) -> Vec<Choice> {
    let key = t.project.as_ref().map(|(k, ..)| k.as_str());
    match g {
        Group::Chat => (t.session.as_ref()).map_or(Vec::new(), |(id, _)| folio::lines(id)),
        Group::Deeds => {
            let of = |c: &Choice| c.id.is_some_and(|id| deed_for(id, t.named));
            act::act_lines().into_iter().filter(of).collect()
        }
        Group::Forge => (key.map_or(Vec::new(), forge_buttons).iter().enumerate())
            .map(|(i, (_, tip, lit))| line(i, tip, "", *lit))
            .collect(),
        Group::Shortcuts => (shortcuts().enumerate())
            .map(|(i, a)| line(i, a.label(), "", false))
            .collect(),
        Group::Portal if !portal_open() => {
            vec![line(
                0,
                "Open the portal",
                "and show a code to pair a phone with",
                false,
            )]
        }
        _ => acting::list(|| {
            click(g, t);
        }),
    }
}

/// Runs the line `found` of `g`, and gives what came of it. Err when it
/// did not come to be.
fn run_line(g: Group, mut found: act::Found, t: &Target, w: &mut Wanted) -> Result<String, String> {
    if let Some(rest) = found.rest.take() {
        w.answers.insert(0, rest);
    }
    let key = t.project.as_ref().map(|(k, ..)| k.clone());
    match g {
        Group::Chat => return folio::pick_named(t.session()?, &found),
        Group::Deeds => return do_deed(act::ACTS[found.id].deed, t, w),
        Group::Forge => {
            let key = key.ok_or("Say which project.")?;
            let (button, ..) = forge_buttons(&key)
                .get(found.id)
                .copied()
                .ok_or("It is gone.")?;
            return ran(w, None, &found.path, || bar::press(button, &key));
        }
        Group::Shortcuts => {
            let action = shortcuts().nth(found.id).ok_or("It is gone.")?;
            return ran(w, None, &found.path, || {
                with_app(|a| a.run_hotkey(action));
            });
        }
        Group::Portal if !portal_open() => return ran(w, None, &found.path, portal_key),
        _ => {}
    }
    let name = found.path.clone();
    ran(w, Some(found), &name, || {
        click(g, t);
    })
}

/// Runs `f` with its menus and questions answered from the call, and words
/// what became of it. `line` is the first menu's.
fn ran(
    w: &mut Wanted,
    line: Option<act::Found>,
    name: &str,
    f: impl FnOnce(),
) -> Result<String, String> {
    let menu = line.is_some();
    let script = Script {
        action: None,
        line,
        text: w.text.take(),
        notes: w.notes.take(),
        answers: std::mem::take(&mut w.answers),
    };
    let mut steps = acting::run(script, f);
    // Told in the answer in place of the window it would raise later.
    if let Some(why) = with_app(|a| a.start_failed.take()).flatten() {
        steps.push(Step::Told {
            title: "The session did not start".into(),
            text: why,
        });
    }
    let said = act::says(&steps);
    match (act::unfinished(&steps), menu) {
        (true, _) => Err(format!(
            "{said} The first answer goes in text, or answers in turn for a menu or a button."
        )),
        (false, false) if steps.is_empty() => Ok(format!("Done: {name}.")),
        (false, false) => Ok(format!("Done: {name}. {said}")),
        (false, true) => Ok(said),
    }
}

/// `f` on the app, from outside its borrow.
fn app<R>(f: impl FnOnce(&mut App) -> R) -> Result<R, String> {
    with_app(f).ok_or_else(|| BUSY.to_string())
}

/// What a deed is given in `text`, or `what` it needs.
fn said(w: &Wanted, what: &str) -> Result<String, String> {
    let given = (w.text.clone())
        .or_else(|| w.answers.first().cloned())
        .unwrap_or_default();
    match given.trim() {
        "" => Err(format!("Not done: say {what} in text.")),
        s => Ok(s.to_string()),
    }
}

/// Does `deed`, and says what was done.
fn do_deed(deed: Deed, t: &Target, w: &mut Wanted) -> Result<String, String> {
    let name = |id: &str| with_app(|a| a.name_of(id)).unwrap_or_else(|| id.to_string());
    let chat = |id: &str| with_app(|a| a.folios.contains_key(id)) == Some(true);
    let done = |s: &str| Ok(s.to_string());
    match deed {
        Deed::Show => {
            if let (Some((id, called)), false) = (&t.session, t.named.only_project()) {
                return ran(w, None, &format!("showed {called}"), || {
                    with_app(|a| a.reveal(id, false));
                });
            }
            let key = t.key()?;
            match app(|a| a.fill_stage(key))? {
                true => {
                    app(|a| a.stage.as_ref().map(|s| s.bring_to_front()))?;
                    Ok(format!("{} is on the stage.", project_name(key)))
                }
                false => Err(format!("{} has no session to show.", project_name(key))),
            }
        }
        Deed::Fold | Deed::Unfold => {
            let (key, fold) = (t.key()?, deed == Deed::Fold);
            let was = app(|a| {
                let c = a.clusters.iter_mut().find(|c| c.key == key)?;
                let was = c.collapsed;
                c.collapsed = fold;
                c.fit();
                if was != fold {
                    a.arrange();
                    a.save();
                }
                Some(was)
            })?;
            let now = if fold { "folded" } else { "unfolded" };
            match was {
                None => Err(format!("{} has no tiles up.", project_name(key))),
                Some(was) if was == fold => Ok(format!("{} was {now} already.", project_name(key))),
                Some(_) => Ok(format!("{} is {now}.", project_name(key))),
            }
        }
        Deed::MoveProject => {
            let to = said(w, "left, right, up or down")?;
            app(|a| a.hireling_move_project(t.key()?, &act::plain(&to)))?
        }
        Deed::Park | Deed::BringBack => {
            let (id, park) = (t.session()?, deed == Deed::Park);
            let parked = app(|a| {
                let is = a.shared.parked.borrow().contains(id);
                if is != park {
                    a.park(id);
                }
                is
            })?;
            Ok(match (park, parked) {
                (true, true) => format!("{} was parked already.", name(id)),
                (true, false) => format!("{} is parked and runs on.", name(id)),
                (false, true) => format!("{} is back on the stage.", name(id)),
                (false, false) => format!("{} was not parked.", name(id)),
            })
        }
        Deed::Swap => {
            let a = t.session()?;
            let with = said(w, "which session to swap it with")?;
            let project = t.project.as_ref().map(|(_, n, _)| n.as_str());
            let b = app(|x| x.hireling_pick(&with, project))??;
            app(|x| {
                if x.stage.as_ref().map(|s| s.project()).as_deref() != Some(t.key()?) {
                    return Err("Its project is not on the stage. Show it first.".to_string());
                }
                x.swap(a, &b.id);
                Ok(())
            })??;
            Ok(format!("Swapped {} and {}.", name(a), b.name))
        }
        Deed::Zoom | Deed::Unzoom => {
            let zoom = deed == Deed::Zoom;
            let id = match zoom {
                true => Some(t.session()?.to_string()),
                false => None,
            };
            if let Some(id) = &id {
                app(|a| a.reveal(id, false))?;
            }
            match app(|a| a.stage.as_ref().map(|s| s.set_view(id, zoom)))? {
                Some(()) if zoom => done("Its pane fills the stage."),
                Some(()) => done("The whole grid shows."),
                None => Err("The stage is closed.".into()),
            }
        }
        Deed::WarTable => {
            let id = t.session()?;
            let turned = app(|a| {
                a.stage
                    .as_ref()
                    .is_some_and(|s| s.with_pane(id, |p| p.turn_war_table()))
            })?;
            match turned {
                true => done("Turned the war table over."),
                false => Err(format!("{} is not on the stage. Show it first.", name(id))),
            }
        }
        Deed::Tidy => {
            app(App::tidy)?;
            done("The tiles are in place.")
        }
        Deed::ScrollUp | Deed::ScrollDown | Deed::ScrollTop | Deed::ScrollBottom => {
            let id = t.session()?;
            let screens = steps(w.text.as_deref())?;
            let far = match deed {
                Deed::ScrollUp => Far::Screens(-screens),
                Deed::ScrollDown => Far::Screens(screens),
                Deed::ScrollTop => Far::Top,
                _ => Far::Bottom,
            };
            let there = app(|a| {
                a.stage
                    .as_ref()
                    .is_some_and(|s| s.with_pane(id, |p| _ = p.scroll(far)))
            })?;
            match there {
                true => Ok(format!("Scrolled {}.", name(id))),
                false => Err(format!("{} is not on the stage. Show it first.", name(id))),
            }
        }
        Deed::ScrollTiles => {
            let (key, to) = (t.key()?, said(w, "up or down")?);
            let n = match act::plain(&to).split(' ').next() {
                Some("up") => steps(Some(&to))?,
                Some("down") => -steps(Some(&to))?,
                _ => return Err("Say up or down in text.".into()),
            };
            let moved = app(|a| {
                let moved = a.scroll_column(key, n);
                if moved {
                    a.arrange();
                }
                moved
            })?;
            match moved {
                true => done("Scrolled the tiles."),
                false => Err("The tiles do not go further that way.".into()),
            }
        }
        Deed::WidenDock | Deed::NarrowDock => {
            let key = t.key()?;
            let given = w.text.as_deref().unwrap_or_default();
            let step = if deed == Deed::WidenDock {
                DOCK_STEP
            } else {
                -DOCK_STEP
            };
            let to = share(given)?;
            let sized = app(|a| {
                let s = a.stage.as_ref().filter(|s| s.project() == key)?;
                Some(s.resize_dock(|now| to.unwrap_or(now + step)))
            })?;
            match sized {
                Some(true) => {
                    app(|a| a.save())?;
                    done("Sized the docked pane.")
                }
                Some(false) => Err("No pane is docked beside the grid.".into()),
                None => Err(format!(
                    "{} is not on the stage. Show it first.",
                    project_name(key)
                )),
            }
        }
        Deed::FoldList | Deed::UnfoldList => {
            let (key, fold) = (t.key()?, deed == Deed::FoldList);
            let words = w.text.clone().unwrap_or_default();
            let (list, called) = list_of(&words)
                .or_else(|| list_of(&w.action))
                .ok_or("Say which in text: files, quests, runestones or all.")?;
            let was = app(|a| {
                let c = a.clusters.iter().find(|c| c.key == key)?;
                c.fold_list(list, fold)
            })?;
            let now = if fold { "folded" } else { "unfolded" };
            match was {
                None => Err(format!(
                    "{} has no {called} in its tiles.",
                    project_name(key)
                )),
                Some(true) => Ok(format!("The {called} were {now} already.")),
                Some(false) => {
                    super::super::push(Input::Folded);
                    Ok(format!("The {called} are {now}."))
                }
            }
        }
        Deed::FontBigger | Deed::FontSmaller | Deed::FontReset => {
            let step = match deed {
                Deed::FontBigger => FontStep::Bigger,
                Deed::FontSmaller => FontStep::Smaller,
                _ => FontStep::Reset,
            };
            let size = app(|a| {
                a.set_font(step);
                a.shared.font.size()
            })?;
            Ok(format!("The text size is {size}."))
        }
        Deed::Find => {
            let (id, words) = (t.session()?, said(w, "what to look for")?);
            app(|a| a.reveal(id, false))?;
            let there = app(|a| {
                a.stage
                    .as_ref()
                    .is_some_and(|s| s.with_pane(id, |p| p.find_words(&words)))
            })?;
            match there {
                true => Ok(format!(
                    "The find bar of {} looks for \"{words}\".",
                    name(id)
                )),
                false => Err(format!("{} has no pane to look in.", name(id))),
            }
        }
        Deed::GoTo => {
            let (key, to) = (t.key()?, said(w, "the address")?);
            let url = web::address(&to).ok_or_else(|| format!("\"{to}\" is no address."))?;
            app(|a| a.open_web(key, Some(&url)))?;
            Ok(format!(
                "The browser of {} goes to {url}.",
                project_name(key)
            ))
        }
        Deed::ShowTab => {
            let (key, which) = (t.key()?, said(w, "which tab")?);
            let (titles, _) = web::tabs(key)
                .ok_or_else(|| format!("{} has no browser open.", project_name(key)))?;
            let i = act::pick_title(&act::titled(titles.iter().map(String::as_str)), &which)?;
            web::tab(key, web::TabStep::Select(i));
            app(|a| a.open_web(key, None))?;
            Ok(format!("The tab \"{}\" shows.", titles[i]))
        }
        Deed::OpenFile => {
            let (key, dir, rel) = (t.key()?, t.dir()?, said(w, "its path")?);
            let rel = rel.replace('\\', "/");
            let path = dir.join(rel.replace('/', "\\"));
            if !path.is_file() {
                return Err(format!("There is no file {}.", path.display()));
            }
            // Outside the project the Forge and the viewer want a path of
            // their own folder.
            let (root, rel) = match path.strip_prefix(dir) {
                Ok(r) => (dir.to_path_buf(), r.to_string_lossy().replace('\\', "/")),
                Err(_) => (
                    path.parent().unwrap_or(dir).to_path_buf(),
                    path.file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                ),
            };
            app(|a| match crate::forge::kind(&path) {
                Some(_) => a.open_forge(key, &path, true),
                None => a.open_view(key, &root, &rel),
            })?;
            Ok(format!("Opened {}.", path.display()))
        }
        Deed::OpenForge => {
            let key = t.key()?;
            app(|a| a.open_forge_home(key))?;
            Ok(format!("The Forge of {} is open.", project_name(key)))
        }
        Deed::Rewind => folio::go_back(t.session()?, w.text.as_deref().unwrap_or_default().trim()),
        Deed::AddFolder => {
            let (id, dir) = (t.session()?, said(w, "the folder")?);
            folio::command(id, &format!("/add-dir {dir}"))
        }
        Deed::ChatCommand => {
            let (id, command) = (t.session()?, said(w, "the command, such as /export")?);
            if chat(id) {
                return folio::command(id, &command);
            }
            // As any message goes: behind a prompt it shows, not into it.
            let place = t
                .project
                .as_ref()
                .map(|(_, n, _)| n.as_str())
                .unwrap_or_default();
            app(|a| a.hireling_send_now(id, (&a.name_of(id), place), &command))?
        }
        Deed::StopTurn => {
            let id = t.session()?;
            match app(|a| a.interrupt(id))? {
                true => Ok(format!("Stopped the turn of {}.", name(id))),
                false => Err(format!("{} has no turn running.", name(id))),
            }
        }
        Deed::Approve | Deed::ApproveAlways | Deed::Refuse => {
            let id = t.session()?;
            let card = match deed {
                Deed::Approve => Card::Allow,
                Deed::ApproveAlways => Card::Always,
                _ => Card::Refuse,
            };
            if chat(id) {
                let why = w.text.clone().unwrap_or_default();
                return folio::answer_card(id, card, why.trim())
                    .map(|s| format!("{}: {s}", name(id)))
                    .map_err(|e| format!("{}: {e}", name(id)));
            }
            let say = match card {
                Card::Allow => "yes",
                Card::Always => "always",
                Card::Refuse => "no",
            };
            terminal_answer(id, say, &name(id))
        }
        Deed::CommentEdit => {
            let id = t.session()?;
            let mut said = std::mem::take(&mut w.answers);
            said.splice(0..0, w.text.take());
            let also = w.notes.take().unwrap_or_default();
            folio::comment_edit(id, &said, &also).map(|s| format!("{}: {s}", name(id)))
        }
        Deed::ChangeEdit => {
            let id = t.session()?;
            let to = w.text.as_deref().or(w.answers.first().map(String::as_str));
            folio::change_edit(id, to).map(|s| format!("{}: {s}", name(id)))
        }
        Deed::AnswerQuestion => {
            let id = t.session()?;
            let mut answers = std::mem::take(&mut w.answers);
            if let Some(first) = w.text.take() {
                answers.insert(0, first);
            }
            if !chat(id) {
                return match answers.as_slice() {
                    [one] => terminal_answer(id, one, &name(id)),
                    _ => Err("Say the one answer to give, by its name or number.".into()),
                };
            }
            folio::answer_question(id, &answers).map(|s| format!("{}: {s}", name(id)))
        }
        Deed::AskOfFile => {
            let (key, what) = (t.key()?, said(w, "what to change")?);
            let file = web::shown_tab(key).and_then(|tab| crate::forge::file_of(key, tab));
            let file = file.ok_or("The Forge shows no file. Open it first.")?;
            crate::forge::pins::ask(key, &file, &what);
            Ok(format!("Asked for that change to {}.", file.display()))
        }
        // Run apart in `act_now`, which gives them the reply.
        Deed::NewNote
        | Deed::NewDeck
        | Deed::NewTable
        | Deed::NewFolder
        | Deed::RenameFile
        | Deed::CopyFile
        | Deed::MoveFile
        | Deed::DeleteFile
        | Deed::BringFile
        | Deed::Reword
        | Deed::MoveSlide
        | Deed::CopySlide
        | Deed::NewSlide
        | Deed::DeleteSlide
        | Deed::AnswerOpen
        | Deed::ReloadApp => Err("It can not be done inside another act.".into()),
        Deed::TrustFolder => match folio::waits(t.session()?) {
            Some(folio::Waits::Trust) => folio::answer_card(t.session()?, Card::Allow, ""),
            _ => Err("It does not wait for its folder to be trusted.".into()),
        },
        Deed::WatchSubagent => {
            let (id, which) = (t.session()?, said(w, "which subagent, by its task")?);
            let all: Vec<(String, String)> = app(|a| {
                let r = a.shared.registry.lock().ok()?;
                let of = |h: &horadric_core::hireling::Hireling| match h.task.as_str() {
                    "" => h.kind.clone(),
                    task => format!("{}: {task}", h.kind),
                };
                Some(
                    r.get(id)?
                        .band
                        .hirelings
                        .iter()
                        .map(|h| (h.id.clone(), of(h)))
                        .collect(),
                )
            })?
            .unwrap_or_default();
            let titles = act::titled(all.iter().map(|(_, t)| t.as_str()));
            let i = act::pick_title(&titles, &which)?;
            app(|a| a.open_hireling(id, &all[i].0))?;
            Ok(format!("Shows what \"{}\" does.", all[i].1))
        }
        Deed::CloseWatch => {
            let key = t.key()?;
            let id = app(|a| a.watches.get(key).map(|w| w.id.clone()))?
                .ok_or(format!("{} watches no subagent.", project_name(key)))?;
            app(|a| a.close_watch(&id))?;
            done("Its pane is closed; the subagent goes on.")
        }
        Deed::ReadWake => {
            let key = t.key()?;
            let mut wakes = app(|a| a.wakes_of(key))?;
            if wakes.is_empty() {
                return Err(format!(
                    "Warriv has not been awake in {}.",
                    project_name(key)
                ));
            }
            let which = w.text.as_deref().or(w.answers.first().map(String::as_str));
            let which = which.or(Some(w.quest.as_str())).unwrap_or_default().trim();
            let i = match act::plain(which).as_str() {
                "" | "last" | "latest" | "newest" => 0,
                _ => act::pick_title(&act::titled(wakes.iter().map(|(_, l)| l.as_str())), which)?,
            };
            let (wake, line) = wakes.swap_remove(i);
            app(|a| a.quest_log_asks(questlog::Ask::ReadWake(key.into(), wake.id, wake.woke)))?;
            Ok(format!("Open to read: {line}."))
        }
        Deed::ShowBrowsers => {
            let id = t.session()?;
            app(|a| a.show_browsers(id))?;
            Ok(format!("The browsers {} opened are in front.", name(id)))
        }
        Deed::SuggestQuests => {
            let key = t.key()?;
            ran(w, None, "asked for quests to suggest", || {
                with_app(|a| a.give_quests(key));
            })
        }
        Deed::NewQuest => {
            let key = t.key()?;
            let place = project_name(key);
            ran(w, None, &format!("a new quest in {place}"), || {
                runner::show_menu(Menu::Add(key.into()));
            })
        }
        Deed::AnswerQuest => {
            let Some((key, _, title)) = &t.quest else {
                return Err(t.no_quest.clone().unwrap_or("Say which quest.".into()));
            };
            let answer = said(w, "the answer")?;
            app(|a| {
                let dir = a.project_dir(key).unwrap_or_else(|| PathBuf::from(key));
                a.human_tell(&dir.to_string_lossy(), title, &answer);
                a.run_tasks();
            })?;
            Ok(format!("Told the quest \"{title}\"."))
        }
        Deed::ReadQuest | Deed::CarryOnQuest => {
            let key = t.key()?;
            let quests: Vec<_> = (app(|a| a.quests_of(key))?.into_iter())
                .filter(|q| match deed {
                    Deed::ReadQuest => questlog::can_read(q),
                    _ => questlog::can_carry(q),
                })
                .rev()
                .collect();
            let which = match (&t.quest, w.quest.as_str()) {
                (Some((.., title)), _) => title.as_str(),
                (None, said) => said,
            };
            let titles = act::titled(quests.iter().map(|q| q.title.as_str()));
            let q = &quests[act::pick_title(&titles, which)?];
            let ask = match deed {
                Deed::ReadQuest => questlog::Ask::Read(key.into(), q.id.clone()),
                _ => questlog::Ask::Carry(key.into(), q.id.clone()),
            };
            app(|a| a.quest_log_asks(ask))?;
            Ok(match deed {
                Deed::ReadQuest => format!("\"{}\" is open to read.", q.title),
                _ => format!("\"{}\" goes on in a session.", q.title),
            })
        }
        Deed::MoveStone => {
            let (key, to) = (t.key()?, said(w, "its new place, 1 for the first")?);
            let label = t.stone.as_deref().ok_or("Say which stone.")?;
            let labels: Vec<String> = app(|a| {
                let tomes = a.shared.tomes.borrow();
                let of = |t: &Vec<_>| t.iter().filter_map(stone_label).collect();
                tomes.get(key).map(|t| of(t)).unwrap_or_default()
            })?;
            let from = labels
                .iter()
                .position(|l| l == label)
                .ok_or("It is not in the tome.")?;
            let to = match act::plain(&to).as_str() {
                "first" | "top" => 0,
                "last" | "bottom" => labels.len().saturating_sub(1),
                n => {
                    (n.parse::<usize>().ok())
                        .filter(|n| (1..=labels.len()).contains(n))
                        .ok_or_else(|| format!("Say a place from 1 to {}.", labels.len()))?
                        - 1
                }
            };
            app(|a| a.move_stone(key, from, to))?;
            Ok(format!("{label} is number {} now.", to + 1))
        }
        Deed::CloseFile => {
            let key = t.key()?;
            match app(|a| (a.views.get(key).map(|v| v.serial)).map(|s| a.close_view(s)))? {
                Some(()) => done("Closed the file."),
                None => Err(format!("{} shows no file.", project_name(key))),
            }
        }
        Deed::CloseSanctuary => {
            let key = t.key()?;
            match app(|a| a.skies.contains_key(key).then(|| a.close_sky(key)))? {
                Some(()) => done("Closed the Arcane Sanctuary."),
                None => Err(format!(
                    "{} has no Arcane Sanctuary open.",
                    project_name(key)
                )),
            }
        }
        Deed::CloseQuestLog => {
            app(|a| a.quest_log_asks(questlog::Ask::Close))?;
            done("The quest log is closed.")
        }
        Deed::CloseContext => {
            app(|a| a.context_asks(contextpanel::Ask::Close))?;
            done("The context panel is closed.")
        }
        Deed::CloseSettings => {
            app(App::close_settings)?;
            done("Settings is closed.")
        }
        Deed::CloseAwayCard => {
            super::super::push(Input::AwayClosed);
            done("The away card is closed.")
        }
    }
}

/// How much of the stage a docked pane takes or gives in one step.
const DOCK_STEP: f32 = 0.1;

/// The number in `text`, 1 when it is not there.
fn steps(text: Option<&str>) -> Result<i32, String> {
    let plain = act::plain(text.unwrap_or_default());
    let number = plain
        .split(' ')
        .find(|w| w.bytes().any(|b| b.is_ascii_digit()));
    match number.map(str::parse::<i32>) {
        None => Ok(1),
        Some(Ok(n)) if (1..=1000).contains(&n) => Ok(n),
        Some(_) => Err("Say how many as a number from 1.".into()),
    }
}

/// The share of the stage `text` says, None for none.
fn share(text: &str) -> Result<Option<f32>, String> {
    match act::plain(text).as_str() {
        "" => Ok(None),
        "half" => Ok(Some(0.5)),
        words => {
            let n = words.split(' ').find_map(|w| w.parse::<f32>().ok());
            n.filter(|n| (10.0..=90.0).contains(n))
                .map(|n| Some(n / 100.0))
                .ok_or_else(|| "Say its share as a percentage from 10 to 90.".into())
        }
    }
}

/// The list in a project's tiles `words` names.
fn list_of(words: &str) -> Option<(List, &'static str)> {
    act::plain(words).split(' ').find_map(|w| {
        Some(match w {
            "file" | "files" => (List::Files, "files"),
            "quest" | "quests" => (List::Quests, "quests"),
            "stone" | "stones" | "runestones" | "runetome" => (List::Stones, "runestones"),
            "all" | "lists" => (List::All, "lists"),
            _ => return None,
        })
    })
}

fn stone_label(s: &crate::render::TomeStone) -> Option<String> {
    s.label.clone()
}

/// Answers the prompt a terminal session shows with `text`, by the keys
/// the human has for it.
fn terminal_answer(id: &str, text: &str, name: &str) -> Result<String, String> {
    app(|a| {
        let ask = a.prompt_of(id).ok_or(format!("{name} waits on nothing."))?;
        let told = ask.told();
        let answer = a.answer_prompt(id, &ask, text);
        answer.unwrap_or_else(|| {
            Err(format!(
                "That is no answer {name} takes, so nothing was typed. It asks: {told}"
            ))
        })
    })?
    .map(|s| format!("{name}: {s}"))
}

/// Whether running the line ends the Hireling's turn with it, so the
/// answer has to go first: the words for it.
fn ends_us(g: Group, path: &str) -> Option<&'static str> {
    let what = act::plain(path);
    match g {
        Group::Tray if what.starts_with("quit") => Some("Horadric quits"),
        Group::Tray if what.starts_with("end all") => {
            Some("Every session ends, the Hireling's own too")
        }
        Group::Tray if what.starts_with("update to") => {
            Some("Horadric updates and starts again by itself, and the sessions go on")
        }
        Group::Hireling if what == "stop" => Some("The Hireling stops"),
        _ => None,
    }
}

/// The group an action is headed by, as "The tray > Quit" is, and the rest.
fn headed(action: &str) -> Option<(Group, &str)> {
    let (head, rest) = action.split_once(['>', ':'])?;
    let bare = |s: &str| act::plain(s).trim_start_matches("the ").to_string();
    let g = Group::ALL
        .into_iter()
        .find(|g| bare(g.label()) == bare(head))?;
    Some((g, rest.trim())).filter(|(_, rest)| !rest.is_empty())
}

/// The line `action` names among `all`, each group's lines with how near
/// it is to what was named: whole, else but for words that say nothing,
/// else by some of its words. One that ends something is looked for in
/// all three ways in the nearest groups before any other is asked, and is
/// not picked for the Hireling where two places have it. None when there
/// is none.
fn settle(
    all: &[(u8, Group, Vec<Choice>)],
    action: &str,
    named: bool,
) -> Result<Option<(Group, act::Found)>, String> {
    let whole = |g: Group, choices: &[Choice]| -> Result<Option<act::Found>, String> {
        let found = act::named_line(choices, action)?;
        if found.is_some() || g != Group::Deeds {
            return Ok(found);
        }
        let id = act::sure_act(action).and_then(|d| act::ACTS.iter().position(|a| a.deed == d));
        let line = choices.iter().find(|c| c.id.is_some() && c.id == id);
        Ok(line.and_then(|c| {
            Some(act::Found {
                id: c.id?,
                path: c.path.clone(),
                checked: false,
                rest: None,
                detail: c.detail.clone(),
            })
        }))
    };
    let ends = act::ends(action);
    let last = all.iter().map(|(tier, ..)| *tier).max().unwrap_or(0);
    let tiers: Vec<Vec<&(u8, Group, Vec<Choice>)>> = match named && ends {
        true => (0..=last)
            .map(|n| all.iter().filter(|a| a.0 == n).collect())
            .collect(),
        false => vec![all.iter().collect()],
    };
    for tier in tiers {
        let mut dead = None;
        let mut hits = Vec::new();
        for (_, g, choices) in &tier {
            match whole(*g, choices) {
                Ok(Some(found)) => hits.push((*g, found)),
                Ok(None) => {}
                // There, but not to be picked now: another may have it.
                Err(why) => {
                    dead.get_or_insert(why);
                }
            }
        }
        // A shortcut or a deed of the same name does it to what is in
        // front, as the first of these does.
        let places: Vec<String> = (hits.iter())
            .filter(|(g, f)| act::ends(&f.path) && !matches!(g, Group::Deeds | Group::Shortcuts))
            .map(|(g, f)| format!("\"{} > {}\"", g.label(), f.path))
            .collect();
        if !named && places.len() > 1 && act::ends(&hits[0].1.path) {
            return Err(format!(
                "Nothing was done: \"{action}\" is in several places. Ask which is meant and call \
                 again with one of {}.",
                places.join(", ")
            ));
        }
        if let Some(hit) = hits.into_iter().next() {
            return Ok(Some(hit));
        }
        if let Some(why) = dead {
            return Err(why);
        }
        for way in [act::same_line, act::near_line] {
            for (_, g, choices) in &tier {
                if let Some(found) = way(choices, action)? {
                    return Ok(Some((*g, found)));
                }
            }
        }
    }
    Ok(None)
}

/// The line `action` names, in the groups of what the call named.
fn find(action: &str, t: &Target) -> Result<(Group, act::Found), String> {
    let every = |g: Group| match g {
        Group::Deeds => act::act_lines(),
        g => lines(g, t),
    };
    if let Some((g, rest)) = headed(action) {
        if let Some(found) = settle(&[(0, g, every(g))], rest, false)? {
            return Ok(found);
        }
    }
    if let (true, None, Some(why)) = (t.named.quest, &t.quest, &t.no_quest) {
        // One that left the list may still be read or carried on.
        let past = act::sure_act(action)
            .is_some_and(|d| matches!(d, Deed::ReadQuest | Deed::CarryOnQuest | Deed::ReadWake));
        if !past {
            return Err(format!("Nothing was done: {why}"));
        }
    }
    let all: Vec<(u8, Group, Vec<Choice>)> = groups(t)
        .into_iter()
        .map(|(tier, g)| (tier, g, lines(g, t)))
        .collect();
    if let Some(found) = settle(&all, action, t.named.any())? {
        return Ok(found);
    }
    // Said beside something it is not about.
    let others = Group::ALL
        .into_iter()
        .filter(|g| *g == Group::Deeds || !all.iter().any(|a| a.1 == *g));
    let other = (others.filter(|_| t.named.any()))
        .find_map(|g| Some((g, act::named_line(&every(g), action).ok()??)));
    if let Some((g, found)) = other {
        return Err(format!(
            "Nothing was done: what was named has no \"{action}\". If this is meant, call again \
             with the action \"{} > {}\".",
            g.label(),
            found.path
        ));
    }
    let mut like: Vec<String> = Vec::new();
    for (_, g, choices) in &all {
        let some = act::found_lines(choices, action);
        like.extend(
            some.into_iter()
                .map(|c| format!("{}: {}", g.label(), act::shown(c))),
        );
    }
    like.truncate(20);
    let more = match (&t.no_quest, like.is_empty()) {
        (Some(why), _) => format!(" {why}"),
        (None, true) => " Look with hireling_actions and find.".into(),
        (None, false) => format!(" Near it: {}.", like.join("; ")),
    };
    Err(format!("Nothing was done: there is no \"{action}\".{more}"))
}

/// What the answer is about, before what was done.
fn place(g: Group, t: &Target) -> String {
    let project = t
        .project
        .as_ref()
        .map(|(_, n, _)| n.as_str())
        .unwrap_or_default();
    match (g, &t.session, &t.quest, &t.stone) {
        (Group::Session | Group::Chat, Some((_, s)), ..) => format!("Session {s} in {project}: "),
        (Group::Quest, _, Some((_, _, q)), _) => format!("Quest \"{q}\": "),
        (Group::Stone, _, _, Some(s)) => format!("Runestone {s} in {project}: "),
        (
            Group::Project
            | Group::QuestLog
            | Group::Stones
            | Group::Browser
            | Group::Tab
            | Group::Forge
            | Group::Export,
            ..,
        ) => format!("{project}: "),
        _ => String::new(),
    }
}

/// What Horadric asks on the screen now, behind `lead`. Empty for nothing.
fn open_now(lead: &str) -> String {
    match act::open_told(&asked::all()) {
        s if s.is_empty() => s,
        s => format!("{lead}{s}"),
    }
}

/// `hireling_do`, outside the app's borrow.
fn act_now(t: &Target, mut w: Wanted, reply: Reply) {
    let answer = |r: Result<String, String>| match r {
        Ok(text) => reply.send(json!({ "text": text })),
        Err(e) => reply.send(json!({ "error": e })),
    };
    let (g, found) = match find(&w.action, t) {
        Ok(f) => f,
        Err(e) => return answer(Err(e)),
    };
    let deed = (g == Group::Deeds).then(|| act::ACTS[found.id].deed);
    if let Some(what) = deed.and_then(of_files) {
        return files_now(what, t, w, reply);
    }
    match deed {
        Some(Deed::AnswerOpen) => {
            let which = w.text.take().unwrap_or_default();
            let said = (!w.answers.is_empty()).then(|| w.answers.remove(0));
            return asked::give(&which, said, w.notes.take(), reply);
        }
        Some(Deed::ReloadApp) => return super::cli::reload(reply),
        _ => {}
    }
    let place = place(g, t);
    let Some(what) = ends_us(g, &found.path) else {
        let done = run_line(g, found, t, &mut w);
        // What it raised and could not answer, or what stood there before.
        let open = open_now(" ");
        return answer(match done {
            Ok(s) => Ok(format!("{place}{s}{open}")),
            Err(s) => Err(format!("{place}{s}{open}")),
        });
    };
    answer(Ok(format!(
        "{what} in {} seconds, so say what you have to say now. Answers not given take the \
         button that goes ahead, which keeps sessions running where there is a choice.",
        LAST_WORDS.as_secs()
    )));
    let Some(notify) = with_app(|a| a.notify.0 as isize) else {
        return;
    };
    let t = t.clone();
    std::thread::spawn(move || {
        std::thread::sleep(LAST_WORDS);
        outside_from(notify, move || {
            // The human may have stopped it in those seconds.
            if !super::paused() {
                if let Err(e) = run_line(g, found, &t, &mut w) {
                    eprintln!("horadric: the Hireling's {}: {e}", w.action);
                }
            }
        });
    });
}

/// What `deed` does to the project's files, None for one that is not
/// about them.
fn of_files(deed: Deed) -> Option<by_name::Do> {
    use by_name::Do;
    Some(match deed {
        Deed::NewNote => Do::Note,
        Deed::NewDeck => Do::Deck,
        Deed::NewTable => Do::Table,
        Deed::NewFolder => Do::Folder,
        Deed::RenameFile => Do::Rename,
        Deed::CopyFile => Do::Duplicate,
        Deed::MoveFile => Do::Move,
        Deed::DeleteFile => Do::Delete,
        Deed::BringFile => Do::Bring,
        Deed::Reword => Do::Reword,
        Deed::MoveSlide => Do::MoveSlide,
        Deed::CopySlide => Do::CopySlide,
        Deed::NewSlide => Do::NewSlide,
        Deed::DeleteSlide => Do::DeleteSlide,
        _ => return None,
    })
}

/// Does `what` to the project's files on a thread, as a folder may be big
/// and a session's write has to be waited out, and then answers.
fn files_now(what: by_name::Do, t: &Target, mut w: Wanted, reply: Reply) {
    let (key, root) = match (t.key(), t.dir()) {
        (Ok(k), Ok(d)) => (k.to_string(), d.to_path_buf()),
        (Err(e), _) | (_, Err(e)) => return reply.send(json!({ "error": e })),
    };
    let Some(notify) = with_app(|a| a.notify.0 as isize) else {
        return reply.send(json!({ "error": BUSY }));
    };
    let at = by_name::place(&key, &root);
    let (text, answers) = (
        w.text.take().unwrap_or_default(),
        std::mem::take(&mut w.answers),
    );
    std::thread::spawn(move || {
        let done = by_name::run(&at, what, &text, &answers);
        outside_from(notify, move || {
            by_name::list_again(&key);
            let place = project_name(&key);
            match done {
                Ok(done) => {
                    if let Some(file) = &done.open {
                        with_app(|a| a.open_forge(&key, file, true));
                    }
                    reply.send(json!({ "text": format!("{place}: {}", done.said) }))
                }
                Err(e) => reply.send(json!({ "error": format!("{place}: {e}") })),
            }
        });
    });
}

/// `hireling_actions`, outside the app's borrow.
fn told(t: &Target, find: &str) -> String {
    let wanted = act::plain(find);
    let mut out = Vec::new();
    let mut left = LISTED;
    for (_, g) in groups(t) {
        let choices = lines(g, t);
        if choices.is_empty() {
            continue;
        }
        let whole = act::plain(g.label()) == wanted;
        let some: Vec<String> = match whole {
            true => choices.iter().map(act::shown).collect(),
            false => act::found_lines(&choices, find)
                .into_iter()
                .map(act::shown)
                .collect(),
        };
        if some.is_empty() || left == 0 {
            continue;
        }
        let more = match some.len() > left {
            true => format!(", and {} more", some.len() - left),
            false => String::new(),
        };
        let some = &some[..some.len().min(left)];
        left -= some.len();
        out.push(format!(
            "{}{}: {}{more}",
            place(g, t),
            g.label(),
            some.join("; ")
        ));
    }
    match out.is_empty() {
        true => format!("Nothing is like \"{find}\". {}", sections(t)),
        false => out.join("\n"),
    }
}

fn sections(t: &Target) -> String {
    let names: Vec<&str> = (groups(t).into_iter().map(|(_, g)| g))
        .filter(|g| match g {
            Group::Quest => t.quest.is_some(),
            Group::Stone => t.stone.is_some(),
            Group::Session | Group::Chat => t.session.is_some(),
            _ => true,
        })
        .map(Group::label)
        .collect();
    format!(
        "The sections: {}. Name one, or an action, in find.",
        names.join(", ")
    )
}

impl App {
    /// `hireling_actions`: what there is to do that is like `w.find`.
    pub(super) fn hireling_actions(&mut self, w: Wanted, reply: Reply) {
        match self.hireling_target(&w) {
            Err(e) => reply.send(json!({ "error": e })),
            Ok(t) if w.find.is_empty() => {
                reply.send(json!({ "text": format!("{}{}", sections(&t), open_now("\n")) }))
            }
            Ok(t) => self.hireling_with(t, reply, move |t, reply| {
                reply.send(json!({ "text": format!("{}{}", told(t, &w.find), open_now("\n")) }))
            }),
        }
    }

    /// `hireling_do`: one of them done.
    pub(super) fn hireling_do(&mut self, w: Wanted, reply: Reply) {
        if w.action.is_empty() {
            let why = "Say which action. hireling_actions finds them.";
            return reply.send(json!({ "error": why }));
        }
        match self.hireling_target(&w) {
            Err(e) => reply.send(json!({ "error": e })),
            Ok(t) => self.hireling_with(t, reply, move |t, reply| act_now(t, w, reply)),
        }
    }

    /// Runs `f` outside the borrow, once a thread has read what the
    /// project's menu needs.
    fn hireling_with(
        &self,
        t: Target,
        reply: Reply,
        f: impl FnOnce(&Target, Reply) + Send + 'static,
    ) {
        let notify = self.notify;
        let run = move |t: Target| {
            // Given up on, it may have been asked for again.
            if reply.wanted() {
                f(&t, reply);
            }
        };
        let Some((key, _, dir)) = t.project.clone() else {
            return outside(notify, move || run(t));
        };
        let (held, notify) = (self.held_conversations(), notify.0 as isize);
        std::thread::spawn(move || {
            ProjectRead::ahead(&key, &dir, &held);
            outside_from(notify, move || run(t));
        });
    }

    /// What the call is about: what it names, else what the stage shows.
    fn hireling_target(&self, w: &Wanted) -> Result<Target, String> {
        let mut t = Target::default();
        let staged = self.hireling_staged();
        if !w.project.is_empty() {
            let (name, dir, key) = self.hireling_project(&w.project)?;
            t.project = Some((key, name, dir));
            t.named.project = true;
        }
        if !w.session.is_empty() {
            let project = t.project.as_ref().map(|(_, n, _)| n.as_str());
            let c = self.hireling_pick(&w.session, project)?;
            if t.project.is_none() {
                t.project = self.project_of(&c.id).map(|k| self.hireling_place(k));
            }
            t.session = Some((c.id, c.name));
            t.named.session = true;
        }
        let shown = self
            .stage
            .as_ref()
            .filter(|_| staged.is_some())
            .map(|s| s.project());
        if t.project.is_none() {
            t.project = shown.clone().map(|k| self.hireling_place(k));
        }
        t.named.quest = !w.quest.is_empty();
        t.named.stone = !w.stone.is_empty();
        let key = t.project.as_ref().map(|(k, ..)| k.clone());
        if (t.named.quest || t.named.stone) && key.is_none() {
            return Err("Say whose it is in project: the stage shows none.".into());
        }
        if t.session.is_none() {
            let front = (staged.and_then(|s| s.session)).filter(|_| shown == key);
            let front = front.map(|(name, id)| (id, name));
            t.session = front.filter(|(id, _)| self.hireling_knows(id)).or_else(|| {
                // With a browser or a file in front, the project's only
                // session is still the one meant.
                let r = self.shared.registry.lock().ok()?;
                let mut of = r.all().filter(|s| Some(project_key(s)) == key);
                match (of.next(), of.next()) {
                    (Some(s), None) => Some((s.id.clone(), s.label().to_string())),
                    _ => None,
                }
            });
        }
        if let Some(key) = &key {
            self.hireling_quest(&mut t, key, w);
            if !w.stone.is_empty() {
                let labels: Vec<String> =
                    self.stones_of(key).into_iter().map(|s| s.label).collect();
                let titles = act::titled(labels.iter().map(String::as_str));
                t.stone = Some(labels[act::pick_title(&titles, &w.stone)?].clone());
            }
        }
        Ok(t)
    }

    fn hireling_knows(&self, id: &str) -> bool {
        self.shared
            .registry
            .lock()
            .is_ok_and(|r| r.get(id).is_some())
    }

    /// The project `key` as a target holds it.
    fn hireling_place(&self, key: String) -> (String, String, PathBuf) {
        let dir = self
            .project_dir(&key)
            .unwrap_or_else(|| PathBuf::from(&key));
        (key.clone(), project_name(&key), dir)
    }

    /// Puts the quest the call means in `t`: the one it names, in the
    /// project or, with none named, in any; or for "this quest" the only
    /// one not done.
    fn hireling_quest(&self, t: &mut Target, key: &str, w: &Wanted) {
        let boards = self.shared.boards.borrow();
        let of = |key: &String, open: bool| -> Vec<(String, usize, String)> {
            let tasks = boards
                .get(key)
                .map(|b| b.tasks.as_slice())
                .unwrap_or_default();
            (tasks.iter())
                .filter(|q| !open || q.mark != horadric_core::tasks::Mark::Done)
                .map(|q| (key.clone(), q.line, q.title.clone()))
                .collect()
        };
        let key = key.to_string();
        if w.quest.is_empty() {
            let meant = act::plain(&w.action).split(' ').any(|x| x == "quest");
            let mut open = of(&key, true);
            match (meant, open.len()) {
                (true, 1) => t.quest = open.pop(),
                (true, 2..) => {
                    let titles: Vec<String> = open.into_iter().map(|q| q.2).collect();
                    t.no_quest = Some(format!("If a quest is meant, say which in quest: {}.", {
                        titles.join("; ")
                    }));
                }
                _ => {}
            }
            return;
        }
        let pick = |all: Vec<(String, usize, String)>| {
            let titles = act::titled(all.iter().map(|q| q.2.as_str()));
            act::pick_title(&titles, &w.quest).map(|i| all[i].clone())
        };
        let found = pick(of(&key, false)).or_else(|why| match w.project.is_empty() {
            true => pick(boards.keys().flat_map(|k| of(k, false)).collect()).map_err(|_| why),
            false => Err(why),
        });
        match found {
            Ok(q) => {
                if q.0 != key {
                    t.project = Some(self.hireling_place(q.0.clone()));
                    t.session = None;
                }
                t.quest = Some(q);
            }
            Err(why) => t.no_quest = Some(why),
        }
    }

    /// Moves a project's tiles a column or a place over, as a drag of its
    /// header does.
    fn hireling_move_project(&mut self, key: &str, to: &str) -> Result<String, String> {
        let g = self.grid().ok_or("The tiles are not up.")?;
        let present = self.present();
        let is = |k: &str| present.contains(k);
        let mut cols = self.columns.clone();
        cols.merge_past(g.fits, is);
        let shown = cols.shown(g.fits, is);
        let place = (shown.iter().enumerate())
            .find_map(|(c, (_, keys))| Some((c, keys.iter().position(|k| k == key)?)));
        let (col, slot) = place.ok_or("Its tiles are not up.")?;
        let below = shown[col].1.len() - 1 - slot;
        let next = match to.split(' ').next_back().unwrap_or_default() {
            "left" if col > 0 => (col - 1, 0),
            "right" if col + 1 < g.fits && (col + 1 < shown.len() || shown[col].1.len() > 1) => {
                (col + 1, 0)
            }
            "up" if slot > 0 => (col, slot - 1),
            "down" if below > 0 => (col, slot + 1),
            "top" => (col, 0),
            "bottom" => (col, slot + below),
            "left" | "right" | "up" | "down" => {
                return Err(format!("There is no room {to} of where it stands."))
            }
            _ => return Err("Say left, right, up, down, top or bottom in text.".into()),
        };
        cols.move_to(key, next.0, next.1, is);
        self.columns = cols;
        self.arrange();
        self.save();
        Ok(format!("Moved {} {to}.", project_name(key)))
    }
}

/// How the Hireling does what an [`Input`] does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reach {
    /// A line of this menu, or that menu itself.
    Menu(Group),
    Act(Deed),
    Shortcut(Action),
    /// Another of its tools.
    Tool(&'static str),
    /// Nothing a human does: a window or a thread telling the app.
    Internal,
}

/// How each gesture is reached by name. No wildcard: a new one is not done
/// until it says how the Hireling does it too.
#[allow(dead_code)] // It is here to be complete, not to be called.
fn reach(input: &Input) -> Reach {
    match input {
        Input::Toggle(_) => Reach::Act(Deed::Fold),
        Input::Drop(..) => Reach::Act(Deed::MoveProject),
        Input::Carry(..) => Reach::Internal,
        Input::Orb(_) => Reach::Menu(Group::Hireling),
        Input::Scroll(..) | Input::ScrollAt(..) => Reach::Act(Deed::ScrollTiles),
        Input::Expand(_) => Reach::Act(Deed::Show),
        Input::Park(_) => Reach::Act(Deed::Park),
        Input::TileMenu(_) => Reach::Menu(Group::Session),
        Input::ProjectMenu(_) => Reach::Menu(Group::Project),
        Input::New(_) | Input::Pick => Reach::Menu(Group::Tray),
        Input::Add(_) | Input::Folio(_) | Input::Shell(_) => Reach::Menu(Group::Project),
        Input::Close(_) => Reach::Menu(Group::Window),
        Input::Swap(..) | Input::Reorder(..) => Reach::Act(Deed::Swap),
        Input::Browser(_) => Reach::Act(Deed::ShowBrowsers),
        Input::View(..) => Reach::Act(Deed::OpenFile),
        Input::Browse | Input::Web(_) | Input::Sanctuary => Reach::Menu(Group::Project),
        Input::Forge { file: Some(_), .. } => Reach::Act(Deed::OpenFile),
        Input::Forge { file: None, .. } => Reach::Act(Deed::OpenForge),
        Input::Reopen => Reach::Menu(Group::Project),
        Input::CloseSky(_) => Reach::Act(Deed::CloseSanctuary),
        Input::OpenHireling(..) => Reach::Act(Deed::WatchSubagent),
        Input::CloseWatch(_) => Reach::Act(Deed::CloseWatch),
        Input::CloseFolio(_) => Reach::Menu(Group::Session),
        Input::Limits(_) | Input::FolioState(..) => Reach::Internal,
        // `/model` with a name of another backend's.
        Input::FolioAll(..) | Input::FolioMove(..) => Reach::Act(Deed::ChatCommand),
        Input::FolioToTerminal(_) => Reach::Menu(Group::Session),
        Input::FolioHandedOver(_) => Reach::Internal,
        Input::FolioFork { .. } => Reach::Act(Deed::Rewind),
        Input::FolioFilesRewound(..)
        | Input::FolioRestart(..)
        | Input::RestartLeftBehind(_)
        | Input::IdentityChanged(_) => Reach::Internal,
        Input::FolioAddDir(..) => Reach::Act(Deed::AddFolder),
        Input::Resume(..) => Reach::Menu(Group::Project),
        Input::Link(_) | Input::LinkIn(..) => Reach::Act(Deed::GoTo),
        Input::CloseWeb(_) | Input::PopWeb(..) => Reach::Menu(Group::Browser),
        Input::Pages(_) => Reach::Internal,
        Input::Page(..) => Reach::Act(Deed::ShowTab),
        Input::WebTab(..) | Input::WebClose(..) => Reach::Menu(Group::Tab),
        Input::WebCrashed(_) => Reach::Menu(Group::Browser),
        Input::Hand(..) => Reach::Tool("hireling_send"),
        Input::WebAsk(..) => Reach::Menu(Group::Browser),
        Input::CloseView(_) => Reach::Act(Deed::CloseFile),
        Input::PaneAsk(..) => Reach::Menu(Group::Session),
        Input::Font(_) => Reach::Act(Deed::FontBigger),
        Input::FilesChanged(_) | Input::Arrange => Reach::Internal,
        Input::Folded => Reach::Act(Deed::FoldList),
        Input::Spotlight => Reach::Internal,
        Input::SettingMenu(Setting::Model, _) => Reach::Menu(Group::Models),
        Input::SettingMenu(..)
        | Input::LocalModelsMenu(_)
        | Input::Picked(..)
        | Input::SettingsClick(..)
        | Input::SettingsPicked(..)
        | Input::SettingsPress(_)
        | Input::SetDefault(..) => Reach::Tool("hireling_set"),
        Input::PortalKey => Reach::Menu(Group::Portal),
        Input::AccountMenu => Reach::Menu(Group::Accounts),
        Input::Version => Reach::Tool("hireling_set"),
        Input::SettingsClosed => Reach::Act(Deed::CloseSettings),
        Input::TownsChanged => Reach::Internal,
        Input::Answered { .. } => Reach::Act(Deed::AnswerQuest),
        Input::AwayClosed => Reach::Act(Deed::CloseAwayCard),
        Input::StartIn(_) | Input::RecentMenu(_) => Reach::Menu(Group::Tray),
        Input::TaskClick(..) | Input::TaskApprove(..) | Input::TaskMenu(..) => {
            Reach::Menu(Group::Quest)
        }
        Input::TasksMode(_) => Reach::Menu(Group::QuestLog),
        Input::TaskAdd(_) => Reach::Act(Deed::NewQuest),
        Input::GiveQuests(_) => Reach::Act(Deed::SuggestQuests),
        Input::QuestLog(ask) => match ask {
            questlog::Ask::Open(_) | questlog::Ask::All(_) => Reach::Menu(Group::Project),
            questlog::Ask::Close => Reach::Act(Deed::CloseQuestLog),
            questlog::Ask::Read(..) => Reach::Act(Deed::ReadQuest),
            questlog::Ask::ReadWake(..) => Reach::Act(Deed::ReadWake),
            questlog::Ask::Carry(..) => Reach::Act(Deed::CarryOnQuest),
        },
        Input::Context(contextpanel::Ask::Close) => Reach::Act(Deed::CloseContext),
        Input::Context(_) => Reach::Menu(Group::Project),
        Input::Stone(_, None) => Reach::Menu(Group::Stones),
        Input::Stone(..) | Input::StoneDrop(..) | Input::StoneMenu(..) => Reach::Menu(Group::Stone),
        Input::StoneMove(..) => Reach::Act(Deed::MoveStone),
        Input::StageActive | Input::StageMinimized => Reach::Shortcut(Action::Toggle),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_named_projects_menu_comes_before_a_session_of_it() {
        let at = |t: &Target, g: Group| groups(t).iter().position(|x| x.1 == g).unwrap();
        let mut t = Target::default();
        assert!(at(&t, Group::Session) < at(&t, Group::Project));
        t.named.project = true;
        assert!(at(&t, Group::Project) < at(&t, Group::Session));
        t.named.session = true;
        assert!(!groups(&t).iter().any(|(_, g)| *g == Group::Project));
    }

    /// The groups of `t` with some of the lines each has in the app.
    fn all_of(t: &Target) -> Vec<(u8, Group, Vec<Choice>)> {
        let of = |names: &[&str]| -> Vec<Choice> {
            names
                .iter()
                .enumerate()
                .map(|(i, n)| line(i, n, "", false))
                .collect()
        };
        (groups(t).into_iter())
            .map(|(tier, g)| {
                let lines = match g {
                    Group::Quest if t.quest.is_some() => {
                        of(&["Start now", "Merge fix-clock into main", "Remove quest"])
                    }
                    Group::Stone => of(&["Cast", "Edit the stone", "Hide it"]),
                    Group::Session => of(&["Rename\u{2026}", "End session"]),
                    Group::Project => of(&["New session", "End all sessions", "Close project"]),
                    Group::Browser => of(&["Close", "Back"]),
                    Group::Tray => of(&["Settings\u{2026}", "End all sessions"]),
                    Group::Deeds => lines(Group::Deeds, t),
                    _ => Vec::new(),
                };
                (tier, g, lines)
            })
            .collect()
    }

    fn found(action: &str, named: Named) -> Result<Option<(Group, String)>, String> {
        let t = Target {
            quest: named.quest.then(|| ("k".into(), 1, "Fix the clock".into())),
            stone: named.stone.then(|| "Backup".into()),
            named,
            ..Target::default()
        };
        settle(&all_of(&t), action, named.any()).map(|f| f.map(|(g, f)| (g, f.path)))
    }

    #[test]
    fn an_action_stays_with_what_was_named() {
        let session = Named {
            session: true,
            ..Named::default()
        };
        let project = Named {
            project: true,
            ..Named::default()
        };
        let quest = Named {
            quest: true,
            project: true,
            ..Named::default()
        };
        let stone = Named {
            stone: true,
            ..Named::default()
        };
        // Said of a runestone, it stops no session and closes no browser.
        assert_eq!(found("stop", stone), Ok(None));
        assert_eq!(found("close", stone), Ok(None));
        assert_eq!(found("approve", quest), Ok(None));
        let is = |g: Group, line: &str| Ok(Some((g, line.to_string())));
        assert_eq!(found("close", session), is(Group::Session, "End session"));
        assert_eq!(found("stop", session), is(Group::Deeds, "Stop the turn"));
        assert_eq!(found("settings", session), Ok(None));
        assert_eq!(found("close", project), is(Group::Project, "Close project"));
        assert_eq!(
            found("end all sessions", project),
            is(Group::Project, "End all sessions")
        );
        assert_eq!(found("back", project), is(Group::Browser, "Back"));
        assert_eq!(found("remove", quest), is(Group::Quest, "Remove quest"));
        // It lands code, so a part of its name is asked about first.
        assert!(found("merge", quest).unwrap_err().contains("fix-clock"));
        assert_eq!(found("cast", stone), is(Group::Stone, "Cast"));
        assert_eq!(
            found("move stone", stone),
            is(Group::Deeds, "Move the stone")
        );
    }

    #[test]
    fn what_two_places_would_end_is_asked_about() {
        let none = Named::default();
        let why = found("end all sessions", none).unwrap_err();
        assert!(why.contains("The tray > End all sessions"), "{why}");
        assert_eq!(
            headed("The tray > End all sessions"),
            Some((Group::Tray, "End all sessions"))
        );
        assert_eq!(headed("tray: Quit"), Some((Group::Tray, "Quit")));
        assert_eq!(headed("Cast > Fix the clock"), None);
    }

    #[test]
    fn sizes_and_lists_are_read_from_words() {
        assert_eq!(share("40 percent"), Ok(Some(0.4)));
        assert_eq!((share(""), share("half")), (Ok(None), Ok(Some(0.5))));
        assert!(share("400").is_err() && share("wide").is_err());
        assert_eq!((steps(None), steps(Some("down 3"))), (Ok(1), Ok(3)));
        assert!(steps(Some("0")).is_err());
        assert_eq!(
            list_of("fold the quest log").map(|l| l.0),
            Some(List::Quests)
        );
        assert_eq!(list_of("Fold a list in the tiles"), None);
        let project = Named {
            project: true,
            ..Named::default()
        };
        let is = |a: &str| found(a, project).unwrap().unwrap().1;
        assert_eq!(is("fold the files"), "Fold a list in the tiles");
        assert_eq!(is("fold"), "Fold the tiles");
        assert_eq!(is("scroll the tiles"), "Scroll the tiles");
    }

    #[test]
    fn what_ends_the_hireling_is_answered_first() {
        assert!(ends_us(Group::Tray, "Quit Horadric").is_some());
        assert!(ends_us(Group::Tray, "End all sessions\u{2026}").is_some());
        assert!(ends_us(Group::Project, "End all sessions").is_none());
        assert!(ends_us(Group::Tray, "Settings\u{2026}").is_none());
    }

    #[test]
    fn a_gesture_says_how_it_is_done_by_name() {
        assert_eq!(reach(&Input::Reopen), Reach::Menu(Group::Project));
        assert_eq!(reach(&Input::AwayClosed), Reach::Act(Deed::CloseAwayCard));
    }
}
