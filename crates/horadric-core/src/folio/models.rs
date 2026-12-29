//! The models a chat's picker offers: those its own backend lists, then
//! those of every other backend, and what moving the conversation to one
//! of them takes. Pure, so which rows show and when a move is held back
//! are tested without a window or a server.

use crate::backend::{self, Backend, Found, Kind, Switch};
use crate::local_llm;

use super::ModelInfo;

/// The window a model of Claude's has unless its id says otherwise.
pub const CLAUDE_WINDOW: u32 = 200_000;
/// The window of an id that ends in `[1m]`.
const CLAUDE_WIDE_WINDOW: u32 = 1_000_000;

/// One row of the picker.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Row {
    pub label: String,
    pub detail: String,
    /// What `set_model` takes on the same backend, and `--model` on
    /// another.
    pub value: String,
    /// The one the session runs on now.
    pub current: bool,
    /// The backend picking it moves the session to. None stays where it
    /// is, and switches with `set_model` alone.
    pub over: Option<Backend>,
}

/// The rows `initialize` listed, as the picker shows them. `picked` is
/// what the human last chose here, `running` the id the CLI says it runs.
pub fn own_rows(
    backend: &Backend,
    offered: &[ModelInfo],
    picked: Option<&str>,
    running: Option<&str>,
) -> Vec<Row> {
    offered
        .iter()
        .map(|m| Row {
            label: match backend.is_local() && m.value != "default" {
                true => local_llm::shown_name(&m.display_name),
                false => m.display_name.clone(),
            },
            detail: m.description.clone(),
            value: m.value.clone(),
            current: match picked {
                Some(p) => p == m.value,
                None => match running {
                    // `--model` may have named the row by its alias.
                    Some(r) => m.value != "default" && (m.resolved == r || m.value == r),
                    // Not yet said, which on Claude's side is the default.
                    None => m.value == "default" && !backend.is_local(),
                },
            },
            over: None,
        })
        .collect()
}

/// The models of every backend but the session's own: each found
/// server's chat models, and for a session on a model server Claude's,
/// `claude` being the ids and names learnt from Claude Code.
pub fn other_rows(backend: &Backend, found: &[Found], claude: &[(String, String)]) -> Vec<Row> {
    let mut rows = Vec::new();
    for f in found
        .iter()
        .filter(|f| Some(f.server.url.as_str()) != backend.server())
    {
        // A copy Horadric made of a model is never the human's to pick.
        for m in (f.chat_models().into_iter()).filter(|m| !local_llm::is_derived(&m.name)) {
            let place = f.server.kind.name();
            rows.push(Row {
                label: local_llm::shown_name(&m.name),
                detail: match m.detail.as_str() {
                    "" => place.to_string(),
                    detail => format!("{place}, {detail}"),
                },
                value: m.name,
                current: false,
                over: Some(f.backend()),
            });
        }
    }
    if backend.is_local() {
        rows.push(Row {
            label: "Claude".into(),
            detail: "Anthropic, the default model".into(),
            value: "default".into(),
            current: false,
            over: Some(Backend::Claude),
        });
        rows.extend(claude.iter().map(|(id, name)| Row {
            label: name.clone(),
            detail: "Anthropic".into(),
            value: id.clone(),
            current: false,
            over: Some(Backend::Claude),
        }));
    }
    rows
}

/// The rows by where the models run, with what to call each place: this
/// PC's first, then other machines' and Claude's last. Claude lists more
/// than a list shows at once, so after them the local ones would be out
/// of sight. One place alone needs no name.
pub fn grouped(backend: &Backend, rows: Vec<Row>) -> Vec<(Option<String>, Vec<Row>)> {
    let place = |r: &Row| match r.over.as_ref().unwrap_or(backend).server() {
        None => (2, "Claude".to_string()),
        Some(url) if on_this_pc(url) => (0, "On this PC".to_string()),
        Some(url) => (1, format!("On {}", local_llm::host_of(url))),
    };
    let mut groups: Vec<((u8, String), Vec<Row>)> = Vec::new();
    for row in rows {
        let at = place(&row);
        match groups.iter_mut().find(|(have, _)| *have == at) {
            Some((_, of)) => of.push(row),
            None => groups.push((at, vec![row])),
        }
    }
    groups.sort_by_key(|((rank, _), _)| *rank);
    let named = groups.len() > 1;
    (groups.into_iter())
        .map(|((_, name), rows)| (named.then_some(name), rows))
        .collect()
}

fn on_this_pc(url: &str) -> bool {
    let host = local_llm::host_of(url);
    ["localhost", "127.0.0.1", "[::1]"].iter().any(|own| {
        (host.strip_prefix(own)).is_some_and(|rest| rest.is_empty() || rest.starts_with([':', '/']))
    })
}

/// The row `/model <name>` means: one of the session's own first, as the
/// CLI would take it, then another backend's. By what it sends, by what
/// it is called, or by the first word of that (`opus` for "Opus 5.5").
pub fn named<'a>(rows: &'a [Row], name: &str) -> Option<&'a Row> {
    let name = name.trim();
    let same = |a: &str| a.eq_ignore_ascii_case(name);
    (rows.iter().find(|r| r.value == name))
        .or_else(|| rows.iter().find(|r| same(&r.value) || same(&r.label)))
        .or_else(|| (rows.iter()).find(|r| r.label.split(' ').next().is_some_and(same)))
}

/// The window a session on `model` of `to` is started with: Claude's, or
/// on a model server what its launch tells Claude Code. That is the copy's
/// context on Ollama, and elsewhere what the server has the model loaded
/// with, or the low guess a launch makes for one that does not say.
pub fn window_of(to: &Backend, model: &str, found: &[Found]) -> u32 {
    let Some(server) = to.server() else {
        return match model.ends_with("[1m]") {
            true => CLAUDE_WIDE_WINDOW,
            false => CLAUDE_WINDOW,
        };
    };
    let seen = found.iter().find(|f| f.server.url == server);
    let kind = seen.map_or_else(|| Kind::guess(server), |f| f.server.kind);
    match kind {
        Kind::Ollama => local_llm::DERIVED_CONTEXT,
        _ => seen
            .and_then(|f| f.context_of(model))
            .unwrap_or(local_llm::UNKNOWN_CONTEXT),
    }
}

/// What a pick of a model on another backend comes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Move {
    /// Not as it is: the conversation would not fit the new model.
    CompactFirst,
    /// Only once the human said the conversation may go to Anthropic.
    Ask,
    Go,
}

/// What it takes to move a conversation of `used` tokens from `from` to
/// `model` on `to`. Too large comes before the question: there is nothing
/// to ask about a move that is not made.
pub fn plan(from: &Backend, to: &Backend, model: &str, used: Option<u64>, found: &[Found]) -> Move {
    let Switch {
        compact_first,
        leaves_machine,
        ..
    } = backend::switch_plan(from, to, used, Some(window_of(to, model, found)));
    match (compact_first, leaves_machine) {
        (true, _) => Move::CompactFirst,
        (false, true) => Move::Ask,
        (false, false) => Move::Go,
    }
}

/// What the chat says of a move held back for its size.
pub fn compact_first_line(label: &str) -> String {
    format!("This conversation would not fit {label}. Run /compact first, then pick it again.")
}

/// What the chat says first after a move, and the tile's mark for a
/// session a model server answers.
pub fn moved_line(to: &Backend, label: &str) -> String {
    match to {
        Backend::Claude => format!("Now on {label}, at Anthropic."),
        Backend::Local { server } => {
            format!("Now on {label}, at {}.", local_llm::host_of(server))
        }
    }
}

/// Whether `model` names one model, where an alias such as `opus` or
/// `default` is the CLI's to turn into one. Claude's ids carry their
/// version, a model server's names are the models themselves.
pub fn is_resolved(backend: &Backend, model: &str) -> bool {
    backend.is_local() || bare(model).chars().any(|c| c.is_ascii_digit())
}

/// A model's id without what says how it is run: the context in
/// brackets, as in `[1m]`.
fn bare(model: &str) -> &str {
    model.split('[').next().unwrap_or(model).trim()
}

/// Whether two ids on `backend` name the same model. A wider context
/// is the same model, and so is a dated snapshot of it, since the CLI
/// names a model with its date in one place and without it in another.
/// On a model server the copy Horadric made is the model it was made
/// from.
pub fn same_model(backend: &Backend, a: &str, b: &str) -> bool {
    if backend.is_local() {
        return local_llm::shown_name(bare(a)) == local_llm::shown_name(bare(b));
    }
    undated(bare(a)).eq_ignore_ascii_case(undated(bare(b)))
}

/// `claude-sonnet-4-5-20250929` without its date.
fn undated(id: &str) -> &str {
    match id.rsplit_once('-') {
        Some((rest, date)) if date.len() == 8 && date.chars().all(|c| c.is_ascii_digit()) => rest,
        _ => id,
    }
}

/// What a resumed session says once, when it came back on `now` and
/// last ran on `before`: None when that is the same model, when no model
/// was kept, when either is an alias that cannot be told apart from an
/// id, and when the human `picked` the model, which they know of.
pub fn resumed_line(
    before: Option<&str>,
    now: &str,
    picked: bool,
    backend: &Backend,
) -> Option<String> {
    let before = before?;
    let known = is_resolved(backend, before) && is_resolved(backend, now);
    if picked || !known || same_model(backend, before, now) {
        return None;
    }
    let name = |m: &str| match backend.is_local() {
        true => local_llm::shown_name(bare(m)),
        false => crate::usage::pretty_id(m),
    };
    Some(format!(
        "Resumed on {}. This conversation last ran on {}.",
        name(now),
        name(before)
    ))
}

/// Why opening something from a History menu may send a conversation
/// held on a model server to Anthropic, which the human is asked about
/// first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Leaves {
    /// Which conversations were held on a model server cannot be read,
    /// with why, so this one may have been.
    Unknown(String),
    /// Claude Code's own list of the folder's conversations, some held
    /// on a model server, opens on Claude.
    Picker,
}

impl Leaves {
    /// The question: its title, its text, and the button that goes on.
    pub fn words(&self) -> (&'static str, String, &'static str) {
        match self {
            Leaves::Unknown(why) => (
                "Resume this conversation on Claude?",
                format!(
                    "Horadric cannot tell whether this conversation was held on a local model: \
                     {why}. If it was, nothing of it has left your network so far. Resuming it \
                     on Claude sends all of it to Anthropic: every message, and every file and \
                     command output in it."
                ),
                "Resume on Claude",
            ),
            Leaves::Picker => (
                "Open the list on Claude?",
                "This folder has conversations that were held on a local model, and nothing of \
                 them has left your network. Claude Code's own list shows them too, and one \
                 opened from it runs on Claude, which sends all of it to Anthropic. To carry \
                 one on where it was held, pick it in the History menu."
                    .to_string(),
                "Open the list",
            ),
        }
    }
}

/// The mark that says a model server answers, beside a model's name.
pub const LOCAL_MARK: &str = "local";

/// What a session's model is called where it is shown: Claude's by
/// [`crate::usage::pretty_id`], a model server's as the human picked it
/// with the mark.
pub fn shown(backend: &Backend, model: &str) -> String {
    match backend.is_local() {
        true => format!("{} \u{b7} {LOCAL_MARK}", local_llm::shown_name(model)),
        false => crate::usage::pretty_id(model),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_resume_on_another_model_is_said_and_the_same_model_is_not() {
        let claude = Backend::Claude;
        let line = |before, now, picked| resumed_line(before, now, picked, &claude);
        assert_eq!(
            line(Some("claude-sonnet-5-5"), "claude-opus-5-5", false).as_deref(),
            Some("Resumed on Opus 5.5. This conversation last ran on Sonnet 5.5.")
        );
        assert_eq!(
            line(Some("claude-opus-5-5"), "claude-opus-5-5", false),
            None
        );
        // A wider context is the same model, either way round.
        assert_eq!(
            line(Some("claude-opus-5-5"), "claude-opus-5-5[1m]", false),
            None
        );
        assert_eq!(
            line(Some("claude-opus-5-5[1m]"), "claude-opus-5-5", false),
            None
        );
        // So is its dated snapshot.
        assert_eq!(
            line(
                Some("claude-sonnet-4-5-20250929"),
                "claude-sonnet-4-5",
                false
            ),
            None
        );
        // Another version of the family is another model.
        assert!(line(Some("claude-opus-5-1"), "claude-opus-5-5[1m]", false).is_some());
        // Nothing kept, as for a session from before it was: no word.
        assert_eq!(line(None, "claude-opus-5-5", false), None);
        // An alias names no one model, so nothing can be said of it.
        assert_eq!(line(Some("opus"), "claude-sonnet-5-5", false), None);
        assert_eq!(line(Some("claude-sonnet-5-5"), "default", false), None);
        assert_eq!(line(Some("opus[1m]"), "claude-opus-5-5", false), None);
        // The human's own pick is no news to them.
        assert_eq!(
            line(Some("claude-sonnet-5-5"), "claude-opus-5-5", true),
            None
        );
    }

    #[test]
    fn a_model_servers_resume_goes_by_the_name_the_human_picked() {
        let local = Backend::Local {
            server: "http://localhost:11434".into(),
        };
        let line = |before, now| resumed_line(Some(before), now, false, &local);
        // The copy Horadric made is the model it was made from.
        assert_eq!(line("qwen3:14b", "qwen3:14b-hd64k"), None);
        assert_eq!(
            line("qwen3:14b-hd64k", "gemma3:27b-hd64k").as_deref(),
            Some("Resumed on gemma3:27b. This conversation last ran on qwen3:14b.")
        );
        // A name without a number is still a model there.
        assert!(line("coder", "llama").is_some());
    }

    #[test]
    fn a_history_pick_that_may_leave_says_where_it_goes() {
        let (title, text, go) = Leaves::Unknown("the list is cut short".into()).words();
        assert!(title.contains("Claude") && go.contains("Claude"));
        assert!(text.contains("the list is cut short") && text.contains("Anthropic"));
        let (_, text, go) = Leaves::Picker.words();
        assert!(text.contains("Anthropic") && text.contains("History"));
        assert_eq!(go, "Open the list");
    }
    use crate::backend::Server;
    use crate::local_llm::Model;

    const OLLAMA: &str = "http://localhost:11434";
    const OTHER: &str = "http://192.168.1.20:1234";

    fn local(url: &str) -> Backend {
        Backend::Local { server: url.into() }
    }

    fn model(name: &str, detail: &str, embedding: bool) -> Model {
        Model {
            name: name.into(),
            detail: detail.into(),
            embedding,
        }
    }

    fn found() -> Vec<Found> {
        vec![
            Found {
                server: Server {
                    url: OLLAMA.into(),
                    kind: Kind::Ollama,
                    added_by_hand: false,
                },
                models: vec![
                    model("qwen3:14b", "14.8B", false),
                    model("nomic-embed-text:latest", "", true),
                ],
                contexts: vec![("qwen3:14b".into(), 32_768)],
                answered_at: 0,
            },
            Found {
                server: Server {
                    url: OTHER.into(),
                    kind: Kind::LmStudio,
                    added_by_hand: true,
                },
                models: vec![model("qwen/qwen3-coder-30b", "", false)],
                contexts: Vec::new(),
                answered_at: 0,
            },
        ]
    }

    fn claude() -> Vec<(String, String)> {
        vec![
            ("claude-opus-5-5".into(), "Opus 5.5".into()),
            ("claude-sonnet-5-5[1m]".into(), "Sonnet 5.5 1M".into()),
        ]
    }

    fn info(value: &str, resolved: &str, name: &str) -> ModelInfo {
        ModelInfo {
            value: value.into(),
            resolved: resolved.into(),
            display_name: name.into(),
            ..Default::default()
        }
    }

    #[test]
    fn a_claude_chat_is_offered_every_servers_chat_models() {
        let rows = other_rows(&Backend::Claude, &found(), &claude());
        let got: Vec<(&str, Option<&Backend>)> = (rows.iter())
            .map(|r| (r.value.as_str(), r.over.as_ref()))
            .collect();
        assert_eq!(
            got,
            [
                ("qwen3:14b", Some(&local(OLLAMA))),
                ("qwen/qwen3-coder-30b", Some(&local(OTHER))),
            ]
        );
        assert_eq!(rows[0].detail, "Ollama, 14.8B");
        assert_eq!(rows[1].detail, "LM Studio");
    }

    #[test]
    fn a_local_chat_is_offered_claude_and_the_other_servers_but_not_its_own() {
        let rows = other_rows(&local(OLLAMA), &found(), &claude());
        let got: Vec<(&str, &str)> = (rows.iter())
            .map(|r| (r.label.as_str(), r.value.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                ("qwen/qwen3-coder-30b", "qwen/qwen3-coder-30b"),
                ("Claude", "default"),
                ("Opus 5.5", "claude-opus-5-5"),
                ("Sonnet 5.5 1M", "claude-sonnet-5-5[1m]"),
            ]
        );
        assert_eq!(rows[0].over, Some(local(OTHER)));
        assert!(rows[1..].iter().all(|r| r.over == Some(Backend::Claude)));
    }

    #[test]
    fn the_sessions_own_rows_stay_on_its_backend_and_mark_the_one_in_use() {
        let offered = [
            info("default", "claude-opus-5-5", "Default (recommended)"),
            info("opus", "claude-opus-5-5", "Opus"),
            info("sonnet", "claude-sonnet-5-5", "Sonnet"),
        ];
        let rows = own_rows(&Backend::Claude, &offered, None, Some("claude-opus-5-5"));
        assert!(rows.iter().all(|r| r.over.is_none()));
        let current: Vec<&str> = (rows.iter().filter(|r| r.current))
            .map(|r| r.value.as_str())
            .collect();
        assert_eq!(current, ["opus"]);
        let rows = own_rows(
            &Backend::Claude,
            &offered,
            Some("sonnet"),
            Some("claude-opus-5-5"),
        );
        assert_eq!(rows.iter().position(|r| r.current), Some(2));
        // Before the first turn: what it was started with, else the default.
        let rows = own_rows(&Backend::Claude, &offered, None, Some("sonnet"));
        assert_eq!(rows.iter().position(|r| r.current), Some(2));
        let rows = own_rows(&Backend::Claude, &offered, None, None);
        assert_eq!(rows.iter().position(|r| r.current), Some(0));
        let rows = own_rows(&local(OLLAMA), &offered, None, None);
        assert_eq!(rows.iter().position(|r| r.current), None);
    }

    #[test]
    fn local_models_stand_before_claudes_long_list() {
        let own: Vec<ModelInfo> = (0..15).map(|i| info(&i.to_string(), "", "")).collect();
        let chat = |on: &Backend, own: &[ModelInfo], found: &[Found]| {
            let mut rows = own_rows(on, own, None, None);
            rows.extend(other_rows(on, found, &claude()));
            (grouped(on, rows).into_iter())
                .map(|(name, rows)| (name.unwrap_or_default(), rows.len()))
                .collect::<Vec<_>>()
        };
        let named = |all: &[(&str, usize)]| -> Vec<(String, usize)> {
            all.iter().map(|(n, c)| (n.to_string(), *c)).collect()
        };
        assert_eq!(
            chat(&Backend::Claude, &own, &found()),
            named(&[
                ("On this PC", 1),
                ("On 192.168.1.20:1234", 1),
                ("Claude", 15)
            ])
        );
        assert_eq!(chat(&Backend::Claude, &own, &[]), named(&[("", 15)]));
        assert_eq!(
            chat(&local(OLLAMA), &own[..1], &found()),
            named(&[
                ("On this PC", 1),
                ("On 192.168.1.20:1234", 1),
                ("Claude", 3)
            ])
        );
        assert!(on_this_pc("http://127.0.0.1:1234"));
        assert!(!on_this_pc("http://localhost.example:1234"));
    }

    #[test]
    fn a_copy_horadric_made_shows_as_the_model_it_was_made_from() {
        let base = "gemma4:latest";
        let copy = local_llm::run_name(Kind::Ollama, base);
        assert!(local_llm::is_derived(&copy));
        let rows = own_rows(
            &local(OLLAMA),
            &[info(&copy, &copy, &copy)],
            None,
            Some(&copy),
        );
        assert_eq!(rows[0].label, base);
        assert_eq!(rows[0].value, copy);
        assert_eq!(shown(&local(OLLAMA), &copy), format!("{base} \u{b7} local"));
        let mut servers = found();
        servers[0].models.push(model(&copy, "", false));
        assert!(!(other_rows(&Backend::Claude, &servers, &[]).iter()).any(|r| r.value == copy));
    }

    #[test]
    fn a_name_typed_finds_its_own_rows_before_another_backends() {
        let mut rows = own_rows(
            &Backend::Claude,
            &[info("opus", "claude-opus-5-5", "Opus")],
            None,
            None,
        );
        rows.extend(other_rows(&Backend::Claude, &found(), &claude()));
        assert_eq!(named(&rows, "opus").and_then(|r| r.over.clone()), None);
        assert_eq!(
            named(&rows, " QWEN3:14B ").and_then(|r| r.over.clone()),
            Some(local(OLLAMA))
        );
        assert!(named(&rows, "claude-haiku-9").is_none());
        let rows = other_rows(&local(OLLAMA), &found(), &claude());
        assert_eq!(
            named(&rows, "claude").map(|r| r.value.as_str()),
            Some("default")
        );
        assert_eq!(
            named(&rows, "sonnet").map(|r| r.value.as_str()),
            Some("claude-sonnet-5-5[1m]")
        );
    }

    #[test]
    fn a_move_is_held_back_asked_about_or_made() {
        let (c, l) = (Backend::Claude, local(OLLAMA));
        // 80 percent of the 64k a session on Ollama runs with, whatever
        // the model happens to be loaded with now.
        assert_eq!(plan(&c, &l, "qwen3:14b", Some(52_000), &found()), Move::Go);
        assert_eq!(
            plan(&c, &l, "qwen3:14b", Some(53_000), &found()),
            Move::CompactFirst
        );
        // Not loaded, so the launch's low guess is what it must fit.
        let other = local(OTHER);
        let coder = "qwen/qwen3-coder-30b";
        assert_eq!(plan(&c, &other, coder, Some(26_000), &found()), Move::Go);
        assert_eq!(
            plan(&c, &other, coder, Some(27_000), &found()),
            Move::CompactFirst
        );
        let mut loaded = found();
        loaded[1].contexts.push((coder.into(), 131_072));
        assert_eq!(plan(&c, &other, coder, Some(100_000), &loaded), Move::Go);
        assert_eq!(plan(&c, &l, "qwen3:14b", None, &found()), Move::Go);
        assert_eq!(plan(&l, &c, "default", Some(26_000), &found()), Move::Ask);
        assert_eq!(plan(&l, &c, "default", None, &found()), Move::Ask);
        assert_eq!(
            plan(&l, &c, "default", Some(170_000), &found()),
            Move::CompactFirst
        );
        assert_eq!(
            plan(&l, &c, "claude-sonnet-5-5[1m]", Some(170_000), &found()),
            Move::Ask
        );
        // Between two servers nothing leaves the network.
        assert_eq!(
            plan(&l, &local(OTHER), "qwen/qwen3-coder-30b", Some(1), &found()),
            Move::Go
        );
    }

    #[test]
    fn a_model_is_called_by_its_backend() {
        assert_eq!(shown(&Backend::Claude, "claude-opus-5-5"), "Opus 5.5");
        assert_eq!(
            shown(&local(OLLAMA), "qwen3-coder-30b"),
            "qwen3-coder-30b \u{b7} local"
        );
        assert_eq!(
            moved_line(&local(OLLAMA), "qwen3:14b"),
            "Now on qwen3:14b, at localhost:11434."
        );
    }
}
