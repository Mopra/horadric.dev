//! Which model each of the Hireling's two sessions runs on, and the
//! arguments that set it (docs/plan/skydive.md, steps 6 and 11). The
//! talker is fast, the doer strong; both are settings, so step 11 can
//! measure one fast model against another without a build.
//!
//! Neither has a fence (decided 2026-12-21): both bypass permissions and
//! have every tool of `horadric mcp`. The talker carries few of Claude
//! Code's own tools, to stay quick ([`crate::hireling_talk::args`]). The
//! doer is started as an ordinary session is, with all of them, subagents
//! and skills included, the human's own MCP servers and the account's
//! connectors.
//!
//! Both start without what the human's own setup adds to every session:
//! no plugins, no CLAUDE.md, no auto memory ([`quiet_settings`]). Seen
//! 2026-12-15, those were about 45 percent of a 15.4k token prefix, cost
//! a plugin's 1.4 to 3.2 s profiler at every doer start, and misled the
//! model. The user settings themselves stay read: Horadric's hooks, which
//! drive the tiles' state, live there.

use serde_json::{json, Map, Value};

use crate::hireling_talk;

/// The talker's model when the setting is not set. An alias, so the CLI
/// runs the newest Haiku it knows and a new release needs no build.
pub const TALKER_MODEL: &str = "haiku";

/// The doer's model when the setting is not set, the newest Opus.
pub const DOER_MODEL: &str = "opus";

/// The hand over tool, as `horadric mcp` lists it.
pub const HAND_OVER_TOOL: &str = "hireling_hand_over";

/// The model a setting names, or `default` when it names none. A model
/// name is one word: anything else would be read as more flags.
pub fn model_or(saved: Option<&str>, default: &str) -> String {
    match saved.map(str::trim) {
        Some(m) if !m.is_empty() && is_model_word(m) => m.to_string(),
        _ => default.to_string(),
    }
}

/// Whether `m` can stand as a model's name: letters, digits and the few
/// marks model names use, so a setting never smuggles in a flag. The
/// colon, slash and at sign are there for local models, which are named
/// like `qwen3:14b` and `qwen/qwen3-coder-30b`; none of them means
/// anything to a shell or a flag parser inside a word.
pub fn is_model_word(m: &str) -> bool {
    !m.is_empty()
        && !m.starts_with('-')
        && m.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | ':' | '/' | '@' | '[' | ']')
        })
}

/// The models a Settings list offers, by id and label, with `saved` kept
/// as an entry of its own when it is none of them, and the place of
/// `saved` in the result. An older pick, such as a model the CLI no longer
/// lists, is shown and stays picked, so confirming the list never swaps it
/// for the default behind the human's back.
pub fn choices_keeping(
    mut choices: Vec<(String, String)>,
    saved: Option<&str>,
    label: impl Fn(&str) -> String,
) -> (Vec<(String, String)>, Option<usize>) {
    let Some(saved) = saved.map(str::trim).filter(|m| !m.is_empty()) else {
        return (choices, None);
    };
    if let Some(at) = choices.iter().position(|(id, _)| id == saved) {
        return (choices, Some(at));
    }
    choices.push((saved.to_string(), label(saved)));
    let at = choices.len() - 1;
    (choices, Some(at))
}

/// `args` with its `--model` set to `model`, in the `--model=` form, and
/// any other model flag taken out.
fn with_model(args: Vec<String>, model: &str) -> Vec<String> {
    let mut out = crate::usage::without_model(&args);
    out.insert(0, format!("--model={model}"));
    out
}

/// The talker's effort. A talker turn is a click or a sentence, and its
/// thinking took up to 2.4 s of one (seen 2026-12-15). The fast models
/// always think, so this is as little as it goes.
pub const TALKER_EFFORT: &str = "low";

/// The CLAUDE.md files a Hireling session leaves out: the human's own,
/// written for coding sessions, and any a folder above the Hireling's
/// holds. The CLI matches them against each file's whole path, slashes
/// forward, so `**/` reaches the user's folder too.
const NO_INSTRUCTIONS: &[&str] = &["**/CLAUDE.md", "**/CLAUDE.local.md", "**/.claude/rules/**"];

/// The talker's arguments: its own, on `model` at low effort, with every
/// one of `plugins` off.
pub fn talker_args(model: &str, plugins: &[String]) -> Vec<String> {
    let mut args = with_model(hireling_talk::args(), model);
    args.push(format!("--effort={TALKER_EFFORT}"));
    quiet_settings(args, plugins)
}

/// The tools of Claude Code that stop a turn for a person to answer. Left
/// out of the doer, whose session nobody watches: one would hang its task
/// for good. The talker's tools are named one by one, without these.
const WAIT_FOR_A_PERSON: &[&str] = &["AskUserQuestion", "EnterPlanMode", "ExitPlanMode"];

/// The doer's settings: the CLI's tool search, which the environment both
/// sessions share turns off ([`hireling_talk::env`]) and settings win
/// over. The connectors bring some two hundred tools; with it on they are
/// names until one is wanted, and Horadric's own say to be loaded always
/// (tried 2026-12-21 on 2.1.354: 43k tokens with every connector).
const DOER_SETTINGS: &str = r#"{"env":{"ENABLE_TOOL_SEARCH":"true"}}"#;

/// The doer's arguments: every tool there is, on `model`, with every one
/// of `plugins` off. Its effort stays the human's default: it is there for
/// the hard tasks.
pub fn doer_args(model: &str, plugins: &[String]) -> Vec<String> {
    strong_args(crate::hireling_grants::DOER_SYSTEM, model, plugins)
}

/// The arguments of a goal's brain ([`crate::hireling_goals`]): the
/// doer's, with a prompt of its own.
pub fn brain_args(model: &str, plugins: &[String]) -> Vec<String> {
    strong_args(crate::hireling_goals::SYSTEM, model, plugins)
}

fn strong_args(system: &str, model: &str, plugins: &[String]) -> Vec<String> {
    let mut args = with_model(hireling_talk::args_for(system), model);
    args.push(format!("--disallowedTools={}", WAIT_FOR_A_PERSON.join(",")));
    args.push(format!("--settings={DOER_SETTINGS}"));
    quiet_settings(args, plugins)
}

/// `args` with their `--settings=` JSON (added when missing) also turning
/// off each of `plugins` (as `enabledPlugins` names them), the account's
/// synced plugins, the CLAUDE.md files and auto memory. The plugins go in
/// sorted, so the same setup always starts the same session.
pub fn quiet_settings(mut args: Vec<String>, plugins: &[String]) -> Vec<String> {
    const LEAD: &str = "--settings=";
    let at = args.iter().position(|a| a.starts_with(LEAD));
    let mut settings = (at.map(|i| &args[i][LEAD.len()..]))
        .and_then(|s| serde_json::from_str::<Map<String, Value>>(s).ok())
        .unwrap_or_default();
    let mut names: Vec<&String> = plugins.iter().collect();
    names.sort();
    names.dedup();
    let off: Map<String, Value> = (names.into_iter())
        .map(|p| (p.clone(), Value::Bool(false)))
        .collect();
    settings.insert("enabledPlugins".into(), Value::Object(off));
    settings.insert("syncClaudeAiPlugins".into(), json!(false));
    settings.insert("claudeMdExcludes".into(), json!(NO_INSTRUCTIONS));
    settings.insert("autoMemoryEnabled".into(), json!(false));
    let flag = format!("{LEAD}{}", Value::Object(settings));
    match at {
        Some(i) => args[i] = flag,
        None => args.push(flag),
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_model_off_the_list_is_kept() {
        let choices = || {
            vec![
                ("claude-haiku-5-5".to_string(), "Haiku 5.5".to_string()),
                ("claude-opus-5-6".to_string(), "Opus 5.6".to_string()),
            ]
        };
        let label = |m: &str| format!("<{m}>");
        let (list, at) = choices_keeping(choices(), None, label);
        assert_eq!((list.len(), at), (2, None));
        let (list, at) = choices_keeping(choices(), Some("claude-opus-5-6"), label);
        assert_eq!((list.len(), at), (2, Some(1)));
        let (list, at) = choices_keeping(choices(), Some("claude-opus-5-5"), label);
        assert_eq!(at, Some(2));
        assert_eq!(
            list[2],
            ("claude-opus-5-5".into(), "<claude-opus-5-5>".into())
        );
    }

    fn models(args: &[String]) -> Vec<&String> {
        args.iter().filter(|a| a.starts_with("--model")).collect()
    }

    #[test]
    fn a_setting_names_the_model_or_the_default_stands() {
        assert_eq!(model_or(None, TALKER_MODEL), "haiku");
        assert_eq!(model_or(Some("  "), DOER_MODEL), "opus");
        assert_eq!(
            model_or(Some(" claude-sonnet-5-5 "), TALKER_MODEL),
            "claude-sonnet-5-5"
        );
        assert_eq!(model_or(Some("opus[1m]"), TALKER_MODEL), "opus[1m]");
        // Never a flag or two words.
        assert_eq!(
            model_or(Some("--dangerously-skip-permissions"), DOER_MODEL),
            DOER_MODEL
        );
        assert_eq!(model_or(Some("opus --x"), DOER_MODEL), DOER_MODEL);
    }

    #[test]
    fn a_local_models_name_is_a_model_word() {
        for name in [
            "qwen3:14b",
            "qwen/qwen3-coder-30b",
            "hf.co/acon96/Home-Llama-3.2-3B:q8_0",
            "meta/muse-glimmer-1.5@q4_k_m",
            "opus[1m]",
        ] {
            assert!(is_model_word(name), "{name}");
            assert_eq!(model_or(Some(name), TALKER_MODEL), name);
        }
        for bad in [
            "",
            "-m",
            "--model=opus",
            "two words",
            "a\tb",
            "a;b",
            "a|b",
            "a&b",
            "a$b",
            "a`b",
            "a\"b",
            "a'b",
            "a\\b",
            "a=b",
            "a,b",
            "a>b",
            "a*b",
            "a%b",
            "a(b)",
            "a\nb",
            "qwen3:14b ",
            "mod\u{e8}le",
        ] {
            assert!(!is_model_word(bad), "{bad:?}");
        }
    }

    #[test]
    fn each_runs_on_its_own_model_once() {
        let t = talker_args("claude-haiku-5-5", &[]);
        assert_eq!(models(&t), vec!["--model=claude-haiku-5-5"]);
        let d = doer_args("claude-opus-5-5", &[]);
        assert_eq!(models(&d), vec!["--model=claude-opus-5-5"]);
        assert_eq!(
            with_model(vec!["--model".into(), "x".into(), "--y".into()], "m"),
            vec!["--model=m".to_string(), "--y".to_string()]
        );
    }

    #[test]
    fn both_bypass_and_the_doer_has_every_tool() {
        let t = talker_args(TALKER_MODEL, &[]);
        let d = doer_args(DOER_MODEL, &[]);
        for args in [&t, &d] {
            assert!(args.contains(&"--permission-mode=bypassPermissions".to_string()));
            // An allowed list is only for sessions that ask.
            assert!(!args.iter().any(|a| a.starts_with("--allowedTools")));
        }
        // As an ordinary session: no list of tools, the human's own servers
        // and the skills.
        for flag in ["--tools", "--strict-mcp-config", "--disable-slash-commands"] {
            assert!(!d.iter().any(|a| a.starts_with(flag)), "{flag}");
            assert!(t.iter().any(|a| a.starts_with(flag)), "{flag}");
        }
        // Only what would wait for a person nobody has there.
        let left_out: Vec<&String> = (d.iter())
            .filter(|a| a.starts_with("--disallowedTools"))
            .collect();
        assert_eq!(
            left_out,
            ["--disallowedTools=AskUserQuestion,EnterPlanMode,ExitPlanMode"]
        );
    }

    #[test]
    fn only_the_doer_has_the_connectors_and_the_search_over_them() {
        let t = settings_of(&talker_args(TALKER_MODEL, &[]));
        assert_eq!(t["disableClaudeAiConnectors"], true);
        assert!(t["env"].is_null());
        let d = settings_of(&doer_args(DOER_MODEL, &[]));
        assert!(d["disableClaudeAiConnectors"].is_null());
        assert_eq!(d["env"]["ENABLE_TOOL_SEARCH"], "true");
    }

    #[test]
    fn the_doer_has_its_own_prompt_not_the_voices() {
        let system = |args: &[String]| {
            args.iter()
                .find_map(|a| a.strip_prefix("--system-prompt="))
                .unwrap()
                .to_string()
        };
        let d = system(&doer_args(DOER_MODEL, &[]));
        assert_eq!(d, crate::hireling_grants::DOER_SYSTEM);
        assert!(!d.contains("one short plain sentence"));
        assert!(system(&talker_args(TALKER_MODEL, &[])).contains("one short plain sentence"));
    }

    #[test]
    fn a_brain_is_the_doer_with_a_prompt_of_its_own() {
        let but_the_prompt = |args: Vec<String>| -> Vec<String> {
            (args.into_iter())
                .filter(|a| !a.starts_with("--system-prompt="))
                .collect()
        };
        let brain = brain_args(DOER_MODEL, &[]);
        let system = format!("--system-prompt={}", crate::hireling_goals::SYSTEM);
        assert!(brain.contains(&system));
        assert_eq!(
            but_the_prompt(brain),
            but_the_prompt(doer_args(DOER_MODEL, &[]))
        );
    }

    #[test]
    fn only_the_talker_thinks_little() {
        let effort = |a: &[String]| a.iter().filter(|x| x.starts_with("--effort")).count();
        let t = talker_args(TALKER_MODEL, &[]);
        assert!(t.contains(&"--effort=low".to_string()));
        assert_eq!(effort(&t), 1);
        assert_eq!(effort(&doer_args(DOER_MODEL, &[])), 0);
    }

    fn settings_of(args: &[String]) -> Value {
        let all: Vec<&String> = args
            .iter()
            .filter(|a| a.starts_with("--settings"))
            .collect();
        assert_eq!(
            all.len(),
            1,
            "one --settings, or the CLI keeps only the last"
        );
        serde_json::from_str(all[0].strip_prefix("--settings=").unwrap()).unwrap()
    }

    #[test]
    fn every_plugin_is_off_and_no_claude_md_is_read() {
        let plugins = ["vercel@market".to_string(), "github@market".to_string()];
        for args in [
            talker_args(TALKER_MODEL, &plugins),
            doer_args(DOER_MODEL, &plugins),
        ] {
            let s = settings_of(&args);
            assert_eq!(s["enabledPlugins"]["vercel@market"], false);
            assert_eq!(s["enabledPlugins"]["github@market"], false);
            assert_eq!(s["syncClaudeAiPlugins"], false);
            assert_eq!(s["autoMemoryEnabled"], false);
            assert!(s["claudeMdExcludes"][0]
                .as_str()
                .unwrap()
                .ends_with("CLAUDE.md"));
        }
    }

    #[test]
    fn the_same_setup_starts_the_same_session() {
        let a = ["b@m".to_string(), "a@m".to_string(), "a@m".to_string()];
        let b = ["a@m".to_string(), "b@m".to_string()];
        assert_eq!(doer_args(DOER_MODEL, &a), doer_args(DOER_MODEL, &b));
        assert_eq!(quiet_settings(vec![], &[]).len(), 1);
    }
}
