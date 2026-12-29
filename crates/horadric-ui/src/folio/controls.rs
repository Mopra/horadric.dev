//! What the composer's controls say and cycle through, without any window:
//! the permission modes in Shift+Tab's order, the model's name, and the
//! context meter's words.

use horadric_core::backend::Backend;
use horadric_core::folio::models::LOCAL_MARK;
use horadric_core::folio::{ContextUsage, ModelInfo};
use horadric_core::local_llm::shown_name;

/// The permission modes in the order Shift+Tab walks them, with what the
/// control calls each.
pub const MODES: &[(&str, &str)] = &[
    ("default", "Ask before edits"),
    ("acceptEdits", "Accept edits"),
    ("plan", "Plan"),
    ("auto", "Auto"),
    ("bypassPermissions", "Bypass permissions"),
];

const BYPASS: &str = "bypassPermissions";
/// Auto has a classifier of Anthropic's judge each step, which no model
/// server runs, though Claude Code lists the mode for its models too.
const AUTO: &str = "auto";

/// The mode after `now` for Shift+Tab. Bypass is in the round only when
/// the session was started allowed to bypass, Auto only when Claude
/// answers it and not a model server (`local`).
pub fn next_mode(now: &str, bypass: bool, local: bool) -> &'static str {
    let round: Vec<&'static str> = modes(bypass, local).map(|(m, _)| m).collect();
    let at = round.iter().position(|m| *m == now);
    round[at.map_or(0, |i| (i + 1) % round.len())]
}

/// The modes the picker offers.
pub fn modes(bypass: bool, local: bool) -> impl Iterator<Item = (&'static str, &'static str)> {
    MODES
        .iter()
        .copied()
        .filter(move |(m, _)| (bypass || *m != BYPASS) && !(local && *m == AUTO))
}

pub fn mode_label(mode: &str) -> &str {
    MODES
        .iter()
        .find(|(m, _)| *m == mode)
        .map_or(mode, |(_, l)| l)
}

/// What the model control says: the picked model's short name, else the
/// id the CLI runs, shortened. On a model server it is the name the human
/// picked it by, marked as local.
pub fn model_label(
    backend: &Backend,
    id: Option<&str>,
    picked: Option<&str>,
    models: &[ModelInfo],
) -> String {
    match backend.is_local() {
        // Its id is the name the human picked, not one to take apart.
        true => {
            let name = label(id, picked, models, str::to_string);
            format!("{} \u{b7} {LOCAL_MARK}", shown_name(&name))
        }
        false => label(id, picked, models, pretty_id),
    }
}

/// The label, with `named` for an id the CLI's list does not hold.
fn label(
    id: Option<&str>,
    picked: Option<&str>,
    models: &[ModelInfo],
    named: fn(&str) -> String,
) -> String {
    if let Some(m) = picked.and_then(|p| models.iter().find(|m| m.value == p)) {
        return short_name(&m.display_name);
    }
    let Some(id) = id else {
        // Before the first turn the CLI has not said; it runs its default.
        return models
            .iter()
            .find(|m| m.value == "default")
            .map_or_else(|| "Model".to_string(), |m| short_name(&m.display_name));
    };
    if let Some(m) = models
        .iter()
        .find(|m| (m.resolved == id || m.value == id) && m.value != "default")
    {
        return short_name(&m.display_name);
    }
    named(id)
}

/// "Default (recommended)" is "Default".
fn short_name(s: &str) -> String {
    s.split(" (").next().unwrap_or(s).to_string()
}

pub use horadric_core::usage::pretty_id;

/// Tokens in a few characters: 950, 12k, 1M.
pub fn tokens(n: u64) -> String {
    if n >= 1_000_000 {
        let m = n as f64 / 1_000_000.0;
        if m.fract() < 0.05 {
            format!("{}M", m.round() as u64)
        } else {
            format!("{m:.1}M")
        }
    } else if n >= 1000 {
        format!("{}k", (n as f64 / 1000.0).round() as u64)
    } else {
        n.to_string()
    }
}

/// The context meter: how full, 0 to 1, and its words.
pub fn meter(used: u64, limit: u64) -> (f32, String) {
    if limit == 0 {
        return (0.0, tokens(used));
    }
    let full = (used as f64 / limit as f64).clamp(0.0, 1.0);
    let pct = (full * 100.0).round() as u64;
    (full as f32, format!("{pct}% of {}", tokens(limit)))
}

/// What fills the context, a row per category as the CLI counts them:
/// its name, and its tokens with their share of the window. Deferred ones
/// are listed but take no room until loaded.
pub fn context_rows(c: &ContextUsage) -> Vec<(String, String)> {
    let mut rows = vec![("Used".to_string(), meter(c.used, c.limit).1)];
    for cat in &c.categories {
        let detail = if cat.deferred {
            format!("{}, not loaded", tokens(cat.tokens))
        } else if c.limit > 0 {
            let pct = cat.tokens as f64 * 100.0 / c.limit as f64;
            let pct = if pct > 0.0 && pct < 1.0 {
                "<1".to_string()
            } else {
                format!("{}", pct.round() as u64)
            };
            format!("{}, {pct}%", tokens(cat.tokens))
        } else {
            tokens(cat.tokens)
        };
        rows.push((cat.name.clone(), detail));
    }
    if let Some(at) = c.auto_compact_at.filter(|_| c.limit > 0) {
        rows.push(("Compacts at".to_string(), tokens(at)));
    }
    rows
}

/// The background tasks pill: how many run.
pub fn tasks_line(n: usize) -> String {
    match n {
        1 => "1 background task".to_string(),
        n => format!("{n} background tasks"),
    }
}

/// What kind of task the CLI's `task_type` is, in words.
pub fn task_kind(task_type: &str) -> &str {
    match task_type {
        "local_bash" => "shell",
        "local_agent" => "agent",
        "remote_agent" => "remote agent",
        "monitor" | "local_monitor" => "monitor",
        "" => "task",
        t => t,
    }
}

/// A background task's line in the list: what it does, else its id.
pub fn task_label(t: &horadric_core::folio::BackgroundTask) -> String {
    let d = t.description.lines().next().unwrap_or_default().trim();
    if d.is_empty() {
        t.task_id.clone()
    } else {
        d.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_tasks_read_plainly() {
        assert_eq!(tasks_line(1), "1 background task");
        assert_eq!(tasks_line(3), "3 background tasks");
        assert_eq!(task_kind("local_bash"), "shell");
        assert_eq!(task_kind("something_new"), "something_new");
        let t = horadric_core::folio::BackgroundTask {
            task_id: "b1".into(),
            task_type: "local_bash".into(),
            description: "npm run dev\nmore".into(),
            agent_type: String::new(),
            ambient: false,
        };
        assert_eq!(task_label(&t), "npm run dev");
    }

    #[test]
    fn shift_tab_walks_the_modes_and_wraps() {
        assert_eq!(next_mode("default", false, false), "acceptEdits");
        assert_eq!(next_mode("acceptEdits", false, false), "plan");
        assert_eq!(next_mode("plan", false, false), "auto");
        assert_eq!(next_mode("auto", false, false), "default");
        assert_eq!(next_mode("auto", true, false), "bypassPermissions");
        assert_eq!(next_mode("bypassPermissions", true, false), "default");
    }

    #[test]
    fn a_model_server_is_never_offered_auto() {
        assert_eq!(next_mode("plan", false, true), "default");
        assert_eq!(next_mode("plan", true, true), "bypassPermissions");
        // One left in Auto by its start walks out of it.
        assert_eq!(next_mode("auto", false, true), "default");
        assert!(modes(true, true).all(|(m, _)| m != "auto"));
        assert_eq!(modes(false, true).count(), 3);
    }

    #[test]
    fn an_unknown_mode_goes_to_the_first() {
        assert_eq!(next_mode("", false, false), "default");
        assert_eq!(next_mode("bypassPermissions", false, false), "default");
    }

    #[test]
    fn the_picker_offers_bypass_only_when_allowed() {
        assert_eq!(modes(false, false).count(), 4);
        assert_eq!(modes(true, false).count(), 5);
        assert_eq!(mode_label("plan"), "Plan");
        assert_eq!(mode_label("odd"), "odd");
    }

    fn model(value: &str, resolved: &str, name: &str) -> ModelInfo {
        ModelInfo {
            value: value.into(),
            resolved: resolved.into(),
            display_name: name.into(),
            ..Default::default()
        }
    }

    #[test]
    fn the_model_is_named_by_what_was_picked_else_by_its_id() {
        let models = vec![
            model("default", "claude-opus-5-5", "Default (recommended)"),
            model("opus", "claude-opus-5-5", "Opus 5.5"),
            model("haiku", "claude-haiku-4-5", "Haiku 4.5"),
        ];
        let c = Backend::Claude;
        assert_eq!(
            model_label(&c, Some("x"), Some("default"), &models),
            "Default"
        );
        assert_eq!(
            model_label(&c, Some("claude-opus-5-5"), None, &models),
            "Opus 5.5"
        );
        assert_eq!(
            model_label(&c, Some("claude-sonnet-4-5-20250929"), None, &models),
            "Sonnet 4.5"
        );
        assert_eq!(model_label(&c, None, None, &[]), "Model");
        assert_eq!(model_label(&c, None, None, &models), "Default");
    }

    #[test]
    fn a_model_servers_model_keeps_its_name_and_is_marked_local() {
        let local = Backend::Local {
            server: "http://localhost:11434".into(),
        };
        let copy = horadric_core::local_llm::run_name(
            horadric_core::backend::Kind::Ollama,
            "qwen3-coder:30b",
        );
        let models = vec![
            model("default", &copy, "Default"),
            model(&copy, &copy, &copy),
        ];
        assert_eq!(
            model_label(&local, Some(&copy), None, &models),
            "qwen3-coder:30b \u{b7} local"
        );
        assert_eq!(
            model_label(&local, Some("qwen3-coder-30b"), None, &[]),
            "qwen3-coder-30b \u{b7} local"
        );
        assert_eq!(model_label(&local, None, None, &[]), "Model \u{b7} local");
    }

    #[test]
    fn ids_read_as_names() {
        assert_eq!(pretty_id("claude-opus-5-5"), "Opus 5.5");
        assert_eq!(pretty_id("claude-opus-4-6[1m]"), "Opus 4.6");
        // An alias, as `/model opus` leaves a session on.
        assert_eq!(pretty_id("opus"), "Opus");
        assert_eq!(pretty_id("custom"), "Custom");
    }

    #[test]
    fn tokens_are_short() {
        assert_eq!(tokens(950), "950");
        assert_eq!(tokens(12_400), "12k");
        assert_eq!(tokens(200_000), "200k");
        assert_eq!(tokens(1_000_000), "1M");
        assert_eq!(tokens(1_500_000), "1.5M");
    }

    #[test]
    fn the_context_reads_as_rows() {
        use horadric_core::folio::ContextCategory;
        let cat = |name: &str, tokens: u64, deferred: bool| ContextCategory {
            name: name.into(),
            tokens,
            deferred,
        };
        let c = ContextUsage {
            used: 50_000,
            limit: 200_000,
            auto_compact_at: Some(160_000),
            categories: vec![
                cat("System prompt", 20_000, false),
                cat("Memory files", 500, false),
                cat("MCP tools", 9_000, true),
            ],
        };
        let rows = context_rows(&c);
        let detail = |i: usize| rows[i].1.as_str();
        assert_eq!(detail(0), "25% of 200k");
        assert_eq!(detail(1), "20k, 10%");
        assert_eq!(detail(2), "500, <1%");
        assert_eq!(detail(3), "9k, not loaded");
        assert_eq!(rows[4], ("Compacts at".to_string(), "160k".to_string()));
    }

    #[test]
    fn the_meter_says_how_full() {
        let (f, s) = meter(50_000, 200_000);
        assert!((f - 0.25).abs() < 1e-6);
        assert_eq!(s, "25% of 200k");
        assert_eq!(meter(10, 0), (0.0, "10".to_string()));
    }
}
