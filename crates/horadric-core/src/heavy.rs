//! `horadric heavy`: one test suite or full build at a time on this machine.
//!
//! Ten sessions that each start `cargo test` or `vitest` at once share the
//! CPU ten ways and all finish late, and the desktop stutters meanwhile. A
//! session that runs its heavy command through `horadric heavy` waits while
//! others hold every slot (one, unless the machine has cores for more, see
//! [`slots`]), is told whose it waits for, and its tile says it is queued.
//! A slot is a file lock the system lets go of when its process ends,
//! however it ends, so a session killed mid run never leaves the others
//! waiting.
//!
//! It also keeps the command's output out of the agent's context window.
//! A build or a test run prints thousands of lines, and every line an
//! agent sees stays in its window for every call after, read again from
//! the cache each time. So the whole output
//! goes to a file and the agent is shown a digest: the end of it when the
//! command passed, the lines that say what went wrong and the end of it
//! when it failed, and where the rest is.

use serde::{Deserialize, Serialize};

/// Who holds the slot, written beside the lock for whoever waits on it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Holder {
    pub command: String,
    /// The folder it runs in.
    pub cwd: String,
    /// The Horadric session it runs for, when it runs in one.
    #[serde(default)]
    pub session: Option<String>,
    pub pid: u32,
    /// Unix seconds.
    pub since: u64,
}

/// What a session that has to wait is told: whose command, where, and for
/// how long it has run.
pub fn waiting_line(holder: &Holder, now: u64) -> String {
    let folder = holder
        .cwd
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(&holder.cwd);
    let by = holder
        .session
        .as_deref()
        .map(|s| format!(", session {s}"))
        .unwrap_or_default();
    format!(
        "waiting for `{}` in {folder}{by}, running for {}. Yours starts when it ends.",
        holder.command,
        duration(now.saturating_sub(holder.since)),
    )
}

/// The setting that overrides how many heavy commands run at once.
pub const SLOTS_ENV: &str = "HORADRIC_HEAVY_SLOTS";

/// Logical cores a heavy command gets to itself. A `cargo test` keeps
/// sixteen of them busy, so a second slot only pays where there are
/// sixteen more.
pub const CORES_PER_SLOT: usize = 16;

/// The most slots a setting can ask for: past this the memory wait, not
/// the slots, decides, and a typo of `40` must not undo the queue.
pub const MOST_SLOTS: usize = 8;

/// How many heavy commands run at once: the setting when it is a number,
/// else one for every [`CORES_PER_SLOT`] logical cores, never less than
/// one nor more than [`MOST_SLOTS`].
pub fn slots(setting: Option<&str>, cores: usize) -> usize {
    setting
        .and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(cores / CORES_PER_SLOT)
        .clamp(1, MOST_SLOTS)
}

/// The lock and holder files of slot `i`. The first keeps the names it
/// had when there was only one, so a Horadric from before still queues
/// with this one.
pub fn slot_files(i: usize) -> (String, String) {
    if i == 0 {
        ("slot.lock".into(), "slot.json".into())
    } else {
        (format!("slot-{i}.lock"), format!("slot-{i}.json"))
    }
}

/// What a session's `horadric heavy` tells its tile: that it waits for a
/// slot, and whose commands hold them, or that it has stopped waiting.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Queued {
    pub waiting: bool,
    #[serde(default)]
    pub holders: Vec<Holder>,
}

/// How often a waiting `horadric heavy` says again that it waits. A wait
/// is only believed for [`QUEUED_STALE`] after it was last said, since a
/// waiter killed while it waits cannot say it stopped.
pub const QUEUED_EVERY: u64 = 15;
pub const QUEUED_STALE: u64 = 45;

/// The tile's line while its session waits for a slot: whose command it
/// waits behind, and for how long that has run. Behind several, the one
/// that has run longest, which likely ends first.
pub fn queued_line(holders: &[Holder], now: u64) -> String {
    let Some(first) = holders.iter().min_by_key(|h| h.since) else {
        return "queued for heavy".into();
    };
    let folder = first
        .cwd
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(&first.cwd);
    let more = match holders.len() {
        1 => String::new(),
        n => format!(" and {} more", n - 1),
    };
    format!(
        "queued for heavy behind `{}` in {folder}{more}, {}",
        first.command,
        duration(now.saturating_sub(first.since)),
    )
}

/// A span of seconds the way a person says it: `45s`, `3m 05s`, `1h 02m`.
pub fn duration(secs: u64) -> String {
    match secs {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m {:02}s", s / 60, s % 60),
        s => format!("{}h {:02}m", s / 3600, s % 3600 / 60),
    }
}

/// The command as one line, each word quoted the way `cmd.exe` reads it
/// when it holds a space or a quote. For the holder's line, and for
/// `cmd /c` when the program is a batch file `CreateProcess` cannot start.
pub fn command_line(words: &[String]) -> String {
    words
        .iter()
        .map(|w| {
            if w.is_empty() || w.contains([' ', '\t', '"']) {
                format!("\"{}\"", w.replace('"', "\\\""))
            } else {
                w.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// What every session is told, so its test runs and builds take turns
/// with the other sessions' instead of fighting them for the CPU, and
/// their output stays out of its context window.
pub fn system_prompt(horadric: &str) -> String {
    format!(
        "Other agent sessions share this machine's CPU. Run a test suite, a full \
         build or another long, CPU heavy command through `{horadric} heavy -- \
         <command>`: it waits while another session runs one, says whose, then \
         runs yours and exits with its exit code. It prints a digest, not the \
         whole output: the end of it when the command passed, the lines that say \
         what failed when it did not, and the file the whole output is in, to \
         grep when the digest is not enough. That keeps thousands of lines out \
         of your context window, so use it for every command whose output is \
         long even when the CPU is free. `--full` prints everything. Give it a \
         long timeout or run it in the background, since the wait counts. Never \
         wrap a dev server, a watcher or anything else that does not end, which \
         would hold every other session up. A single quick test needs no wrapper. \
         `{horadric} heavy` alone says who runs one now."
    )
}

/// Lines of the end a passing command shows.
pub const TAIL_PASSED: usize = 12;
/// Lines of the end a failing command shows.
pub const TAIL_FAILED: usize = 40;
/// The most lines that say what went wrong a digest shows, besides the end.
pub const MOST_TOLD: usize = 60;

/// A line that says what went wrong: a compiler or linker error, a failed
/// test, a panic, a test runner's own summary of failures. A warning is
/// not one, unless `-D warnings` turned it into an error, which then says
/// "error" itself.
pub fn tells(line: &str) -> bool {
    let l = line.trim_start();
    let lower = l.to_ascii_lowercase();
    lower.starts_with("error")
        || lower.contains("panicked at")
        || lower.starts_with("failures:")
        || lower.starts_with("test result: failed")
        || (l.starts_with("test ") && l.ends_with(" FAILED"))
        || (l.contains("FAIL ") && !l.contains("PASS"))
        || lower.starts_with("assertionerror")
        || lower.contains("assertion failed")
        || lower.starts_with("npm err")
        || lower.starts_with("traceback (most recent call last)")
        || lower.starts_with("fatal:")
}

/// What the agent is shown of a command's output, in place of all of it.
/// `output` is everything the command printed, `code` how it ended, and
/// `kept` where the output is. A passing command shows its last
/// [`TAIL_PASSED`] lines; a failing one the lines that [`tells`], up to
/// [`MOST_TOLD`], then its last [`TAIL_FAILED`] lines, the two not
/// repeating each other. Shown lines carry their line number in the file,
/// so the agent can open the file at the right place. The output is shown
/// whole when it is no longer than the digest would be.
pub fn digest(output: &str, code: i32, kept: &str) -> String {
    let lines: Vec<&str> = output.lines().collect();
    let n = lines.len();
    let tail = if code == 0 { TAIL_PASSED } else { TAIL_FAILED };
    let told_all = if code == 0 {
        0
    } else {
        lines.iter().filter(|l| tells(l)).count().min(MOST_TOLD)
    };
    if n <= tail + told_all {
        let body = output.trim_end_matches(['\r', '\n']);
        let nl = if body.is_empty() { "" } else { "\n" };
        return format!(
            "{body}{nl}horadric heavy: {} ({n} lines, all shown). Output kept in {kept}\n",
            ended(code)
        );
    }
    let from = n - tail;
    let mut out = String::new();
    if code != 0 {
        let told: Vec<(usize, &str)> = lines[..from]
            .iter()
            .enumerate()
            .filter(|(_, l)| tells(l))
            .map(|(i, l)| (i, *l))
            .collect();
        let shown = told.len().min(MOST_TOLD);
        for (i, l) in &told[..shown] {
            out.push_str(&format!("{:>6}  {l}\n", i + 1));
        }
        if told.len() > shown {
            out.push_str(&format!(
                "        ... {} more such lines in the file\n",
                told.len() - shown
            ));
        }
        if shown > 0 {
            out.push_str("        ...\n");
        }
    }
    for (i, l) in lines[from..].iter().enumerate() {
        out.push_str(&format!("{:>6}  {l}\n", from + i + 1));
    }
    let shown = out.lines().count();
    out.push_str(&format!(
        "horadric heavy: {} ({n} lines, {shown} shown with their line numbers). Whole output in {kept}\n",
        ended(code)
    ));
    out
}

/// The most of a failed command's output a local model is given to read.
/// About three thousand tokens, which a small model reads in seconds.
pub const READING_INPUT: usize = 12_000;
/// The most lines of a local model's reading that are shown.
pub const READING_LINES: usize = 10;

/// What a local model is told before it reads a failed command's output.
pub const READING_SYSTEM: &str = "You read the output of a build or test command that failed, \
    for a programmer who has not seen it. Name the tests that failed, each with the reason \
    in a few words, or the first real error with its file and line when it did not get as \
    far as tests. Copy names, files and line numbers exactly as written. At most 10 short \
    lines, plain text, no introduction and no advice.";

/// `text` cut to its last `most` characters, from the start of a line
/// where there is one.
fn end_of(text: &str, most: usize) -> &str {
    let Some((at, _)) = text.char_indices().rev().nth(most.saturating_sub(1)) else {
        return text;
    };
    let cut = &text[at..];
    cut.find('\n').map_or(cut, |nl| &cut[nl + 1..])
}

/// What a local model is asked about a failed command: the lines that
/// [`tells`] from before the end, then the end itself, in no more than
/// `most` characters. The end gets two thirds, since a test runner sums
/// up there, and the lines that tell are cut from their own end, since
/// the first error is the one that counts.
pub fn reading_prompt(command: &str, output: &str, code: i32, most: usize) -> String {
    let tail = end_of(output, most * 2 / 3);
    let before = &output[..output.len() - tail.len()];
    let mut told = String::new();
    for l in before.lines().filter(|l| tells(l)) {
        if told.chars().count() + l.chars().count() + 1 > most / 3 {
            break;
        }
        told.push_str(l);
        told.push('\n');
    }
    let mut s = format!("`{command}` failed with exit code {code}.\n\n");
    if !told.is_empty() {
        s.push_str(&format!("Lines from earlier in its output:\n{told}\n"));
    }
    s.push_str(&format!("The end of its output:\n{tail}"));
    s
}

/// A local model's reply as it is shown below the digest, under a line
/// that says whose reading it is: the agent must know it is a guess and
/// the digest the facts. None for an empty reply.
pub fn reading(reply: &str) -> Option<String> {
    let lines: Vec<&str> = reply
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
        .take(READING_LINES)
        .collect();
    if lines.is_empty() {
        return None;
    }
    Some(format!(
        "\nhoradric heavy: a local model's reading of the failure, check it against the lines above:\n{}\n",
        lines.join("\n")
    ))
}

fn ended(code: i32) -> String {
    if code == 0 {
        "passed".to_string()
    } else {
        format!("failed with exit code {code}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reading_prompt_stays_within_its_bound() {
        let mut output = String::new();
        for i in 0..5000 {
            output.push_str(&format!("error[E0308]: mismatched types in file {i}\n"));
        }
        output.push_str("test result: FAILED. 3 passed; 1 failed\n");
        let p = reading_prompt("cargo test", &output, 101, READING_INPUT);
        let frame = "`cargo test` failed with exit code 101.\n\nLines from earlier in its \
                     output:\n\nThe end of its output:\n";
        assert!(p.chars().count() <= READING_INPUT + frame.len());
        assert!(p.ends_with("test result: FAILED. 3 passed; 1 failed\n"));
        assert!(p.contains("in file 0\n"), "the first error is kept");
        assert!(p.starts_with("`cargo test` failed with exit code 101."));
    }

    #[test]
    fn a_short_output_is_read_whole_and_once() {
        let output = "error: it broke\nsecond line\n";
        let p = reading_prompt("make", output, 2, READING_INPUT);
        assert_eq!(p.matches("error: it broke").count(), 1);
        assert!(!p.contains("Lines from earlier"));
        assert!(p.ends_with(output));
    }

    #[test]
    fn the_end_is_cut_at_a_line_and_at_a_character() {
        assert_eq!(end_of("first\nsecond\nthird", 8), "third");
        assert_eq!(end_of("short", 80), "short");
        assert_eq!(
            end_of("\u{e6}\u{f8}\u{e5}\u{e6}\u{f8}\u{e5}", 2),
            "\u{f8}\u{e5}"
        );
    }

    #[test]
    fn a_reading_is_ten_lines_at_most_under_its_heading() {
        let reply = (1..=30)
            .map(|i| format!("line {i}\n\n"))
            .collect::<String>();
        let shown = reading(&reply).unwrap();
        // It comes after the digest, which nothing waits for.
        assert!(shown.starts_with("\nhoradric heavy: a local model's reading"));
        assert!(shown.contains("the lines above"));
        assert_eq!(
            shown.lines().filter(|l| l.starts_with("line ")).count(),
            READING_LINES
        );
        assert!(!shown.contains("line 11"));
        assert_eq!(reading(" \n\n"), None);
    }

    fn held(command: &str, cwd: &str, since: u64) -> Holder {
        Holder {
            command: command.into(),
            cwd: cwd.into(),
            session: None,
            pid: 1,
            since,
        }
    }

    #[test]
    fn slots_follow_the_cores_unless_set() {
        assert_eq!(slots(None, 4), 1);
        assert_eq!(slots(None, 16), 1);
        assert_eq!(slots(None, 31), 1);
        assert_eq!(slots(None, 32), 2);
        assert_eq!(slots(None, 512), MOST_SLOTS);
        assert_eq!(slots(Some(" 3 "), 4), 3);
        assert_eq!(slots(Some("0"), 64), 1);
        assert_eq!(slots(Some("40"), 4), MOST_SLOTS);
        assert_eq!(slots(Some("two"), 32), 2);
    }

    #[test]
    fn the_first_slot_keeps_its_old_names() {
        assert_eq!(slot_files(0), ("slot.lock".into(), "slot.json".into()));
        assert_eq!(slot_files(2), ("slot-2.lock".into(), "slot-2.json".into()));
    }

    #[test]
    fn queued_names_the_oldest_holder() {
        let one = [held("cargo test", "C:/p/horadric.dev/", 100)];
        assert_eq!(
            queued_line(&one, 285),
            "queued for heavy behind `cargo test` in horadric.dev, 3m 05s"
        );
        let two = [
            held("npm test", "C:\\p\\site", 200),
            held("cargo build", "C:\\p\\core", 100),
        ];
        assert_eq!(
            queued_line(&two, 160),
            "queued for heavy behind `cargo build` in core and 1 more, 1m 00s"
        );
        assert_eq!(queued_line(&[], 0), "queued for heavy");
    }

    fn holder(session: Option<&str>) -> Holder {
        Holder {
            command: "cargo test --workspace".into(),
            cwd: r"C:\Users\a\Github\horadric.dev\".into(),
            session: session.map(str::to_string),
            pid: 42,
            since: 1000,
        }
    }

    #[test]
    fn a_waiter_hears_whose_command_where_and_how_long() {
        assert_eq!(
            waiting_line(&holder(Some("perf-1")), 1095),
            "waiting for `cargo test --workspace` in horadric.dev, session perf-1, \
             running for 1m 35s. Yours starts when it ends."
        );
        assert!(waiting_line(&holder(None), 1000).contains("in horadric.dev, running for 0s"));
    }

    #[test]
    fn durations_read_as_a_person_says_them() {
        assert_eq!(duration(45), "45s");
        assert_eq!(duration(185), "3m 05s");
        assert_eq!(duration(3720), "1h 02m");
    }

    #[test]
    fn words_with_spaces_or_quotes_are_quoted() {
        let w = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(command_line(&w(&["npm", "test"])), "npm test");
        assert_eq!(
            command_line(&w(&["vitest", "run", "src/a b", "", "say \"hi\""])),
            r#"vitest run "src/a b" "" "say \"hi\"""#
        );
    }

    #[test]
    fn the_prompt_says_how_and_what_not_to_wrap() {
        let p = system_prompt("hx");
        assert!(p.contains("`hx heavy -- <command>`"));
        assert!(p.contains("Never wrap a dev server"));
        assert!(p.contains("`hx heavy` alone"));
        assert!(p.contains("digest"));
        assert!(!p.contains("  "));
    }

    #[test]
    fn lines_that_say_what_went_wrong_are_told_apart() {
        for l in [
            "error[E0308]: mismatched types",
            "error: could not compile `x`",
            "test tasks::sweep_keeps_open ... FAILED",
            "failures:",
            "test result: FAILED. 3 passed; 1 failed; 0 ignored",
            "thread 'main' panicked at src/x.rs:3:5:",
            " FAIL  src/a.test.ts > adds",
            "npm ERR! code ELIFECYCLE",
            "AssertionError: expected 1 to be 2",
        ] {
            assert!(tells(l), "{l}");
        }
        for l in [
            "warning: unused variable `x`",
            "test tasks::sweep_keeps_open ... ok",
            "   Compiling horadric v0.1.0",
            "test result: ok. 3 passed; 0 failed",
            " PASS  src/a.test.ts",
        ] {
            assert!(!tells(l), "{l}");
        }
    }

    #[test]
    fn a_short_output_is_shown_whole() {
        assert_eq!(
            digest("a\nb\n", 0, "C:/t/out.log"),
            "a\nb\nhoradric heavy: passed (2 lines, all shown). Output kept in C:/t/out.log\n"
        );
        assert_eq!(
            digest("", 0, "o"),
            "horadric heavy: passed (0 lines, all shown). Output kept in o\n"
        );
    }

    #[test]
    fn a_passing_command_shows_its_end() {
        let lines: Vec<String> = (1..=100).map(|i| format!("line {i}")).collect();
        let d = digest(&lines.join("\n"), 0, "out.log");
        assert!(!d.contains("line 88\n"));
        assert!(d.contains("    89  line 89\n"));
        assert!(d.contains("   100  line 100\n"));
        assert!(d.ends_with(
            "horadric heavy: passed (100 lines, 12 shown with their line numbers). \
             Whole output in out.log\n"
        ));
    }

    #[test]
    fn a_failing_command_shows_what_went_wrong_then_its_end() {
        let mut lines: Vec<String> = (1..=100)
            .map(|i| format!("   Compiling crate{i}"))
            .collect();
        lines[4] = "error[E0425]: cannot find value `y`".into();
        lines[5] = "  --> src/x.rs:3:5".into();
        lines[95] = "error: could not compile `x`".into();
        let d = digest(&lines.join("\n"), 101, "out.log");
        let shown: Vec<&str> = d.lines().collect();
        assert_eq!(shown[0], "     5  error[E0425]: cannot find value `y`");
        assert_eq!(shown[1], "        ...");
        assert_eq!(shown[2], "    61     Compiling crate61");
        assert!(d.contains("    96  error: could not compile `x`\n"));
        assert_eq!(d.matches("could not compile").count(), 1);
        assert!(d.ends_with(
            "horadric heavy: failed with exit code 101 (100 lines, 42 shown with their \
             line numbers). Whole output in out.log\n"
        ));
    }

    #[test]
    fn too_many_telling_lines_are_counted_not_shown() {
        let mut lines: Vec<String> = (1..=300).map(|_| "error: x".to_string()).collect();
        lines.extend((1..=50).map(|_| "tail".to_string()));
        let d = digest(&lines.join("\n"), 1, "o");
        assert!(d.contains("... 240 more such lines in the file"));
        assert_eq!(d.matches("error: x").count(), 60);
    }
}
