//! The list of models for new sessions: Claude's and the local ones in
//! one place, the switches for local models under them, and what the
//! rows naming the choice say. What a pick does is the app's.

use horadric_core::backend::{Choice, Found, Servers};
use horadric_core::local_llm as rules;
use horadric_core::Setting;

use crate::local_llm;
use crate::menu::Item;

const AUTOMATION: usize = 1;
const HELPERS: usize = 2;
const CONNECTORS: usize = 3;
const ADD_SERVER: usize = 4;
const KEEP: usize = 5;
const CLAUDE: usize = 100;
const LOCAL: usize = 1000;

/// How much of a local model's name a row shows, in letters: its mark has
/// to fit behind it in the usage window's width.
const NAME_ROOM: usize = 18;

/// What a line of the list does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pick {
    /// One of Claude's models, None for Claude Code's own default.
    Claude(Option<String>),
    Local(Choice),
    /// The switches, each with what it is to become.
    Automation(bool),
    Helpers(bool),
    Connectors(bool),
    AddServer,
    /// The choice as it stands.
    Keep,
}

/// The list as it opens. `saved` is the file as it read, and `claude` the
/// default among Claude's models.
pub struct List {
    pub items: Vec<Item>,
    locals: Vec<Choice>,
    automation: bool,
    helpers: bool,
    connectors: bool,
}

impl List {
    pub fn new(claude: Option<&str>, saved: &Result<Servers, String>, found: &[Found]) -> List {
        let action = |id, label: String, checked| Item::Action {
            id,
            label,
            checked,
            bold: false,
        };
        let chosen = saved.as_ref().ok().and_then(|s| s.default.as_ref());
        // Behind a file that does not read no session starts, on Claude
        // or elsewhere, so no line may claim to be the one in use.
        let on_claude = saved.is_ok() && chosen.is_none();
        let (names, at) = crate::app::default_choices(Setting::Model, claude);
        let mut items = vec![Item::Disabled("For new sessions".into())];
        items.extend(
            (names.into_iter().enumerate())
                .map(|(i, name)| action(CLAUDE + i, name, on_claude && i == at)),
        );
        let models = model_choices(found);
        let mut local: Vec<Item> = Vec::new();
        match saved {
            Ok(_) => {
                local.extend(
                    (models.iter().enumerate())
                        .map(|(i, (c, label))| action(LOCAL + i, label.clone(), chosen == Some(c))),
                );
                // Chosen, and not among those offered: still said, with
                // why, so the check mark is never on something else.
                if let Some(c) = chosen.filter(|c| models.iter().all(|(m, _)| m != *c)) {
                    let label = format!("{}, {}", model_label(c), not_offered(found, c));
                    local.push(action(KEEP, label, true));
                }
            }
            Err(why) => local.push(Item::Disabled(why.clone())),
        }
        if !local.is_empty() {
            items.push(Item::Separator);
            items.extend(local);
        }
        items.push(Item::Separator);
        let s = saved.as_ref().cloned().unwrap_or_default();
        // The switches are kept in the file, and say nothing on a PC that
        // has never met a model server.
        if saved.is_ok() && !(s.servers.is_empty() && found.is_empty() && chosen.is_none()) {
            items.push(Item::Submenu(
                "Local models".into(),
                vec![
                    action(AUTOMATION, "Quests may use local models".into(), s.automation),
                    action(HELPERS, "Small jobs use a local model".into(), s.helpers),
                    action(
                        CONNECTORS,
                        "Local sessions load my other connectors".into(),
                        s.connectors,
                    ),
                ],
            ));
        }
        items.push(Item::action(ADD_SERVER, "Add a model server..."));
        List {
            items,
            locals: models.into_iter().map(|(c, _)| c).collect(),
            automation: s.automation,
            helpers: s.helpers,
            connectors: s.connectors,
        }
    }

    /// What the line with this id does.
    pub fn pick(&self, id: usize) -> Option<Pick> {
        Some(match id {
            AUTOMATION => Pick::Automation(!self.automation),
            HELPERS => Pick::Helpers(!self.helpers),
            CONNECTORS => Pick::Connectors(!self.connectors),
            ADD_SERVER => Pick::AddServer,
            KEEP => Pick::Keep,
            LOCAL.. => Pick::Local(self.locals.get(id - LOCAL)?.clone()),
            CLAUDE.. => Pick::Claude(crate::app::default_picked(Setting::Model, id - CLAUDE)?),
            _ => return None,
        })
    }
}

/// What new sessions start on, as the rows naming it show it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum StartsOn {
    #[default]
    Claude,
    /// A local model, by the name the human knows it by.
    Local(String),
    /// The choice cannot be read, so no session starts.
    Unread,
}

impl StartsOn {
    pub fn now() -> StartsOn {
        StartsOn::of(&local_llm::servers())
    }

    fn of(saved: &Result<Servers, String>) -> StartsOn {
        match saved {
            Ok(s) => match &s.default {
                Some(c) => StartsOn::Local(rules::shown_name(&c.model)),
                None => StartsOn::Claude,
            },
            Err(_) => StartsOn::Unread,
        }
    }

    /// What the row of `setting` says, where Claude's value is `name`. An
    /// effort still holds for the sessions on Claude, quests among them,
    /// so it is kept and says whose it is.
    pub fn value(&self, setting: Setting, name: &str) -> String {
        match (self, setting) {
            (StartsOn::Local(_), Setting::Model) => self.local().unwrap_or_default(),
            (StartsOn::Unread, Setting::Model) => "Cannot be read".into(),
            (StartsOn::Local(_), Setting::Effort) => format!("{name}, Claude only"),
            _ => name.to_string(),
        }
    }

    /// The local model's name with its mark, cut to fit a row.
    pub fn local(&self) -> Option<String> {
        let StartsOn::Local(name) = self else {
            return None;
        };
        // A name from Hugging Face leads with who made it.
        let short = name.rsplit('/').next().unwrap_or(name);
        let short = match short.chars().count() > NAME_ROOM {
            true => format!(
                "{}\u{2026}",
                short.chars().take(NAME_ROOM - 1).collect::<String>()
            ),
            false => short.to_string(),
        };
        let mark = horadric_core::folio::models::LOCAL_MARK;
        Some(format!("{short} \u{b7} {mark}"))
    }
}

/// Every model new sessions can be put on, of every server that
/// answered, each with its line in the list, in the list's order.
/// One that cannot call tools is left out: a session cannot work without
/// them, though the small helper jobs can. One too large for its graphics
/// card is offered, and says so.
fn model_choices(found: &[Found]) -> Vec<(Choice, String)> {
    found
        .iter()
        .flat_map(|f| {
            (f.chat_models().into_iter())
                .filter(local_llm::calls_tools)
                .map(|m| {
                    let slow = local_llm::too_large(&m);
                    let choice = Choice {
                        server: f.server.url.clone(),
                        model: m.name,
                    };
                    let label = match slow {
                        true => format!("{}, {}", model_label(&choice), rules::TOO_LARGE),
                        false => model_label(&choice),
                    };
                    (choice, label)
                })
        })
        .collect()
}

/// Why the model chosen for new sessions is not among those the list
/// offers: its server lists it and it cannot call tools, or nothing
/// answered for it.
fn not_offered(found: &[Found], chosen: &Choice) -> &'static str {
    let listed = found.iter().any(|f| {
        f.server.url == chosen.server && f.chat_models().iter().any(|m| m.name == chosen.model)
    });
    match listed {
        true => "cannot call tools",
        false => "not answering",
    }
}

fn model_label(c: &Choice) -> String {
    format!("{} on {}", c.model, rules::host_of(&c.server))
}

#[cfg(test)]
mod tests {
    use super::*;
    use horadric_core::backend::{Kind, Server};
    use horadric_core::local_llm::Model;

    const OLLAMA: &str = "http://localhost:11434";

    fn model(name: &str, detail: &str) -> Model {
        Model {
            name: name.into(),
            detail: detail.into(),
            embedding: false,
        }
    }

    fn on(url: &str, models: Vec<Model>) -> Found {
        Found {
            server: server(url),
            models,
            contexts: Vec::new(),
            answered_at: 0,
        }
    }

    fn server(url: &str) -> Server {
        Server {
            url: url.into(),
            kind: Kind::Other,
            added_by_hand: false,
        }
    }

    fn choice(model: &str) -> Choice {
        Choice {
            server: OLLAMA.into(),
            model: model.into(),
        }
    }

    fn saved(default: Option<Choice>) -> Result<Servers, String> {
        Ok(Servers {
            servers: vec![server(OLLAMA)],
            default,
            ..Servers::default()
        })
    }

    /// The lines as they read, a check mark as a star, with Claude's
    /// models cut out: Horadric learns them, so they are not a test's.
    fn read(l: &List) -> Vec<String> {
        let claudes = 1 + Setting::Model.choices().len();
        (l.items.iter())
            .filter(|i| !matches!(i, Item::Action { id, .. } if (CLAUDE + 1..CLAUDE + claudes).contains(id)))
            .map(|i| match i {
                Item::Action { label, checked, .. } if *checked => format!("*{label}"),
                Item::Action { label, .. } => label.clone(),
                Item::Disabled(label) => format!("({label})"),
                Item::Separator => "-".into(),
                Item::Submenu(label, _) => format!("{label} >"),
            })
            .collect()
    }

    fn checks(l: &List) -> Vec<usize> {
        (l.items.iter())
            .filter_map(|i| match i {
                Item::Action { id, checked: true, .. } => Some(*id),
                _ => None,
            })
            .collect()
    }

    fn two() -> Vec<Found> {
        let slow = format!("70B, {}", rules::TOO_LARGE);
        vec![on(
            OLLAMA,
            vec![model("qwen3:14b", ""), model("big:70b", &slow)],
        )]
    }

    #[test]
    fn local_models_come_under_claudes_and_one_line_is_checked() {
        let rest = [
            "big:70b on localhost:11434, larger than the graphics card, slow",
            "-",
            "Local models >",
            "Add a model server...",
        ];
        let l = List::new(None, &saved(None), &two());
        let top = ["(For new sessions)", "*Default", "-", "qwen3:14b on localhost:11434"];
        assert_eq!(read(&l), [&top[..], &rest].concat());
        assert_eq!(checks(&l), [CLAUDE]);

        // Claude's own default stays picked under a local one, unchecked.
        let (id, _) = Setting::Model.choices()[0];
        assert_eq!(checks(&List::new(Some(id), &saved(None), &two())), [CLAUDE + 1]);
        let l = List::new(Some(id), &saved(Some(choice("qwen3:14b"))), &two());
        let top = ["(For new sessions)", "Default", "-", "*qwen3:14b on localhost:11434"];
        assert_eq!(read(&l), [&top[..], &rest].concat());
        assert_eq!(checks(&l), [LOCAL]);
    }

    #[test]
    fn a_chosen_model_that_is_not_offered_is_said_and_checked() {
        let l = List::new(None, &saved(Some(choice("gone:1b"))), &[]);
        assert_eq!(
            read(&l),
            [
                "(For new sessions)",
                "Default",
                "-",
                "*gone:1b on localhost:11434, not answering",
                "-",
                "Local models >",
                "Add a model server...",
            ]
        );
        assert_eq!(l.pick(KEEP), Some(Pick::Keep));
        let toolless = [on(OLLAMA, vec![model("gemma3:4b", "4B, no tools")])];
        assert_eq!(not_offered(&toolless, &choice("gemma3:4b")), "cannot call tools");
        assert!(model_choices(&toolless).is_empty());
    }

    #[test]
    fn a_file_that_does_not_read_says_why_and_checks_nothing() {
        let l = List::new(None, &Err("it does not read".into()), &two());
        assert_eq!(
            read(&l),
            [
                "(For new sessions)",
                "Default",
                "-",
                "(it does not read)",
                "-",
                "Add a model server...",
            ]
        );
        assert!(checks(&l).is_empty());
    }

    #[test]
    fn with_no_server_only_the_way_to_add_one_is_new() {
        let l = List::new(None, &Ok(Servers::default()), &[]);
        assert_eq!(
            read(&l),
            ["(For new sessions)", "*Default", "-", "Add a model server..."]
        );
    }

    #[test]
    fn a_line_picks_what_it_says() {
        let l = List::new(None, &saved(None), &two());
        assert_eq!(l.pick(CLAUDE), Some(Pick::Claude(None)));
        let (id, _) = Setting::Model.choices()[0];
        assert_eq!(l.pick(CLAUDE + 1), Some(Pick::Claude(Some(id.into()))));
        assert_eq!(l.pick(LOCAL + 1), Some(Pick::Local(choice("big:70b"))));
        assert_eq!(l.pick(LOCAL + 2), None);
        assert_eq!(l.pick(HELPERS), Some(Pick::Helpers(true)));
        assert_eq!(l.pick(ADD_SERVER), Some(Pick::AddServer));
    }

    #[test]
    fn the_rows_say_what_new_sessions_start_on() {
        let on = StartsOn::of(&saved(Some(choice("qwen3-coder:30b"))));
        assert_eq!(on.value(Setting::Model, "Opus"), "qwen3-coder:30b \u{b7} local");
        assert_eq!(on.value(Setting::Effort, "High"), "High, Claude only");
        assert_eq!(on.value(Setting::Permissions, "Plan"), "Plan");
        let long = StartsOn::of(&saved(Some(choice("hf.co/acme/Qwen3-Coder-30B-A3B-Instruct"))));
        assert_eq!(
            long.value(Setting::Model, "Opus"),
            "Qwen3-Coder-30B-A\u{2026} \u{b7} local"
        );
        let claude = StartsOn::of(&saved(None));
        assert_eq!(claude.value(Setting::Model, "Opus"), "Opus");
        assert_eq!(claude.value(Setting::Effort, "High"), "High");
        let unread = StartsOn::of(&Err("why".into()));
        assert_eq!(unread.value(Setting::Model, "Opus"), "Cannot be read");
    }
}
