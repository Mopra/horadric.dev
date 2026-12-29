//! Reads a conversation's title out of its transcript file, and lists the
//! conversations Claude Code keeps for a folder.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use horadric_core::pack;
use horadric_core::spend::{self, Spend};
use horadric_core::{retitle, title, Title};

/// Claude Code repeats the title every few turns, so the end of the file
/// nearly always has it. A transcript is megabytes by the end of a long day.
const TAIL: u64 = 256 * 1024;

/// A file bigger than this is not read whole when its tail has no title.
const WHOLE: u64 = 64 * 1024 * 1024;

/// The conversation's title, or `None` when it has none yet or the file
/// can not be read.
pub fn title(path: &str) -> Option<Title> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let found = read_from(&mut file, len.saturating_sub(TAIL)).and_then(|b| title::latest(&b));
    if found.is_some() {
        return found;
    }
    // Claude Code never titles a conversation held over its SDK, as the
    // Folio's are, so its first prompt names it, and the whole file is not
    // read for a title that cannot be there.
    let head = read_head(&mut file, TAIL)?;
    let sdk = head.windows(SDK.len()).take(64 * 1024).any(|w| w == SDK);
    if !sdk && len > TAIL && len <= WHOLE {
        if let Some(t) = read_from(&mut file, 0).and_then(|b| title::latest(&b)) {
            return Some(t);
        }
    }
    title::first_prompt(&head).map(|text| Title {
        text,
        custom: false,
    })
}

const SDK: &[u8] = br#""entrypoint":"sdk-cli""#;

fn read_head(file: &mut File, most: u64) -> Option<Vec<u8>> {
    file.seek(SeekFrom::Start(0)).ok()?;
    let mut buf = Vec::new();
    file.by_ref().take(most).read_to_end(&mut buf).ok()?;
    Some(buf)
}

/// Whether the conversation `id`, held in `cwd`, is in the middle of a
/// turn, see [`title::mid_turn`]. None when its transcript can not be read.
pub fn mid_turn(cwd: &str, id: &str) -> Option<bool> {
    let root = root_for(cwd)?;
    folders(&root, cwd).iter().find_map(|dir| {
        let mut file = File::open(dir.join(format!("{id}.jsonl"))).ok()?;
        let len = file.metadata().ok()?.len();
        title::mid_turn(&read_from(&mut file, len.saturating_sub(TAIL))?)
    })
}

/// The newest reply in the conversation `id`, held in `cwd`, see
/// [`title::last_reply`]. None when there is none or no transcript.
pub fn last_reply(cwd: &str, id: &str) -> Option<String> {
    let mut file = File::open(path(cwd, id)?).ok()?;
    let len = file.metadata().ok()?.len();
    title::last_reply(&read_from(&mut file, len.saturating_sub(TAIL))?)
}

/// Where Claude Code keeps its transcripts on this machine, one folder
/// per working directory: where a handed off session's is filed.
pub fn projects() -> Option<PathBuf> {
    projects_root(
        std::env::var("CLAUDE_CONFIG_DIR").ok().as_deref(),
        crate::home().as_deref(),
    )
}

/// `path` when it is a local `.jsonl` file, the only kind a hook may name
/// for reading. Pages can no longer post hooks, but a path to a network
/// share would still have Windows hand over the user's NTLM hash, or
/// stall the reader on a host that never answers. It is not held to the
/// projects folder this app sees: a session's claude may see another
/// `CLAUDE_CONFIG_DIR` (a shell profile, or the macOS app, which never
/// sees shell exports), and its transcripts are as good. Decided on the
/// spelling and the drive's kind, so the file is not touched before.
pub fn trusted(path: &str) -> Option<PathBuf> {
    let candidate = spelled_local(path)?;
    (!remote_drive(path)).then_some(candidate)
}

fn spelled_local(path: &str) -> Option<PathBuf> {
    use std::path::Component;
    let sep = |c: char| c == '/' || c == '\\';
    let mut lead = path.chars();
    // A share, `\\.\`, `\\?\` and `\??\` all start this way.
    if lead.next().is_some_and(sep) && lead.next().is_some_and(|c| sep(c) || c == '?') {
        return None;
    }
    if path.contains('\0') {
        return None;
    }
    let candidate = Path::new(path);
    if !candidate.is_absolute() || candidate.extension().is_none_or(|e| e != "jsonl") {
        return None;
    }
    // A `..` is refused even where it would land inside, as nothing Claude
    // Code writes has one; split by hand since Unix keeps `\` in a name.
    if path.split(sep).any(|part| part == "..") {
        return None;
    }
    if candidate
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return None;
    }
    Some(candidate.to_path_buf())
}

/// The drive letter `path` starts with, as `GetDriveTypeW` wants its root.
#[cfg(windows)]
fn drive_root(path: &str) -> Option<[u16; 4]> {
    let b = path.as_bytes();
    let letter = *b.first()?;
    (letter.is_ascii_alphabetic() && b.get(1) == Some(&b':')).then_some([
        letter as u16,
        ':' as u16,
        '\\' as u16,
        0,
    ])
}

/// Whether `path` is on a mapped network drive, which spells like a local
/// one but reaches the share all the same.
#[cfg(windows)]
fn remote_drive(path: &str) -> bool {
    const DRIVE_REMOTE: u32 = 4;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetDriveTypeW(root: *const u16) -> u32;
    }
    let Some(root) = drive_root(path) else {
        return false;
    };
    // SAFETY: `root` is a NUL ended UTF-16 string that outlives the call.
    unsafe { GetDriveTypeW(root.as_ptr()) == DRIVE_REMOTE }
}

#[cfg(not(windows))]
fn remote_drive(_path: &str) -> bool {
    false
}

/// The transcript of the conversation `id` held in `cwd`, if it is on
/// disk. A quest's worktree may be long gone, and with it the spelling of
/// its folder, so failing that every folder is looked in.
pub fn path(cwd: &str, id: &str) -> Option<PathBuf> {
    let root = root_for(cwd)?;
    path_in(&root, cwd, id)
}

/// Whether the conversation `id` of `cwd` was never written: Claude Code
/// names one as it starts and writes it from the first prompt on, and
/// ends when told to resume one it cannot find. False where its projects
/// folder cannot be read, which says nothing of what is in it.
pub fn unwritten(cwd: &str, id: &str) -> bool {
    root_for(cwd).is_some_and(|root| unwritten_in(&root, cwd, id))
}

fn unwritten_in(root: &Path, cwd: &str, id: &str) -> bool {
    std::fs::read_dir(root).is_ok() && path_in(root, cwd, id).is_none()
}

fn path_in(root: &Path, cwd: &str, id: &str) -> Option<PathBuf> {
    // An id is a file name, never a way out of the folder.
    if id.is_empty() || id.contains(['/', '\\', '.']) {
        return None;
    }
    let file = format!("{id}.jsonl");
    let found = |dir: &Path| Some(dir.join(&file)).filter(|p| p.is_file());
    folders(root, cwd)
        .iter()
        .find_map(|d| found(d))
        .or_else(|| {
            std::fs::read_dir(root)
                .ok()?
                .flatten()
                .find_map(|e| found(&e.path()))
        })
}

/// A conversation Claude Code kept, which its resume carries on.
#[derive(Debug, Clone, PartialEq)]
pub struct Past {
    pub id: String,
    pub title: Title,
    /// The last thing the human typed in it, empty when unknown.
    pub asked: String,
    /// Whether the title is one a model wrote from the whole conversation,
    /// not Claude Code's or the first prompt.
    pub retitled: bool,
    pub path: PathBuf,
    /// How long the transcript is, which says when to title it again.
    pub len: u64,
    pub modified: SystemTime,
    /// When it started, as near as the file system says.
    pub started: SystemTime,
}

/// How far back a history list reaches. Each costs two reads the first
/// time, remembered after, and a busy folder makes dozens a day, so 40
/// was barely a few days back.
const LOOKED_AT: usize = 300;

/// The newest `limit` conversations held in `cwd`, newest first, leaving
/// out the ids in `skip`. One Claude Code never titled, as it never does
/// one held over its SDK, is named by its first prompt; one with neither
/// never got going.
pub fn history(cwd: &str, skip: &[String], limit: usize) -> Vec<Past> {
    let Some(root) = root_for(cwd) else {
        return Vec::new();
    };
    list_in(&root, cwd, skip, limit)
}

fn list_in(root: &Path, cwd: &str, skip: &[String], limit: usize) -> Vec<Past> {
    let made = model_titles();
    let mut files: Vec<(PathBuf, SystemTime, u64, SystemTime)> = folders(root, cwd)
        .iter()
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            let modified = meta.modified().ok()?;
            let created = meta.created().unwrap_or(modified).min(modified);
            Some((e.path(), modified, meta.len(), created))
        })
        .collect();
    files.sort_by_key(|f| std::cmp::Reverse(f.1));
    files
        .into_iter()
        .filter_map(|(path, modified, len, started)| {
            let id = path.file_stem()?.to_str()?.to_string();
            Some((path, id, modified, len, started))
        })
        .filter(|(_, id, ..)| !skip.contains(id))
        .take(LOOKED_AT)
        .filter_map(|(path, id, modified, len, started)| {
            let (mut title, asked) = kept_summary(&path, modified, len)?;
            // A /rename is the human's word and beats a model's.
            let better = made.title(&id).filter(|_| !title.custom);
            if let Some(t) = better {
                title.text = t.to_string();
            }
            Some(Past {
                id,
                title,
                asked,
                retitled: better.is_some(),
                path,
                len,
                modified,
                started,
            })
        })
        .take(limit)
        .collect()
}

/// Every conversation Claude Code has on disk, newest first: the
/// `<id>.jsonl` files in each folder of its projects folder. Subagents'
/// own transcripts, in folders named after their parent, are not among
/// them.
pub fn files() -> Vec<PathBuf> {
    let mut found: Vec<(SystemTime, PathBuf)> = roots()
        .iter()
        .filter_map(|r| std::fs::read_dir(r).ok())
        .flatten()
        .flatten()
        .filter_map(|d| std::fs::read_dir(d.path()).ok())
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    found.sort_by_key(|(m, _)| std::cmp::Reverse(*m));
    found.into_iter().map(|(_, p)| p).collect()
}

/// Every transcripts folder: the machine's and each town's.
fn roots() -> Vec<PathBuf> {
    let towns = crate::towns::homes()
        .into_iter()
        .map(|h| h.join("projects"));
    projects().into_iter().chain(towns).collect()
}

/// A transcript on disk, as its folder listing describes it.
pub(crate) struct Listed {
    pub path: PathBuf,
    pub modified: SystemTime,
    pub len: u64,
    pub started: SystemTime,
}

/// Every `<id>.jsonl` that [`files`] finds, in no order, with what the
/// folder listing says of it. The listing carries it, so a search that
/// looks at hundreds of files on every keystroke opens none of them to
/// learn whether one changed.
pub(crate) fn listed() -> Vec<Listed> {
    roots()
        .iter()
        .filter_map(|r| std::fs::read_dir(r).ok())
        .flatten()
        .flatten()
        .filter_map(|d| std::fs::read_dir(d.path()).ok())
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            let modified = meta.modified().ok()?;
            Some(Listed {
                path: e.path(),
                modified,
                len: meta.len(),
                started: meta.created().unwrap_or(modified).min(modified),
            })
        })
        .collect()
}

/// The transcripts folder of the Claude home a session in `cwd` runs on:
/// its town's own, or the machine's.
fn root_for(cwd: &str) -> Option<PathBuf> {
    match crate::towns::home_for(cwd) {
        Some(home) => Some(home.join("projects")),
        None => projects(),
    }
}

/// Where Claude Code keeps its transcripts, one folder per working
/// directory.
fn projects_root(config_dir: Option<&str>, home: Option<&str>) -> Option<PathBuf> {
    let base = match (config_dir.filter(|d| !d.is_empty()), home) {
        (Some(dir), _) => PathBuf::from(dir),
        (None, Some(home)) if !home.is_empty() => Path::new(home).join(".claude"),
        _ => return None,
    };
    Some(base.join("projects"))
}

/// The folders under `root` holding `cwd`'s transcripts. More than one when
/// the drive letter was written in both cases, which Claude Code keeps
/// apart.
fn folders(root: &Path, cwd: &str) -> Vec<PathBuf> {
    let want = folder_name(cwd);
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(&want))
        .map(|e| e.path())
        .collect()
}

/// The folder name Claude Code gives a working directory: every character
/// that is not an ASCII letter or digit becomes a hyphen.
pub(crate) fn folder_name(cwd: &str) -> String {
    cwd.trim_end_matches(['\\', '/'])
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// A conversation's title and last prompt for a history row, remembered
/// while the file stays as it was. A list opening reads dozens of
/// transcripts, megabytes, and a conversation that is over never changes.
fn kept_summary(path: &Path, modified: SystemTime, len: u64) -> Option<(Title, String)> {
    type Kept = HashMap<PathBuf, (SystemTime, u64, Option<(Title, String)>)>;
    static KEPT: OnceLock<Mutex<Kept>> = OnceLock::new();
    let kept = KEPT.get_or_init(Default::default);
    let same = |k: &Kept| {
        k.get(path)
            .filter(|(m, l, _)| (*m, *l) == (modified, len))
            .map(|(.., s)| s.clone())
    };
    if let Some(summary) = kept.lock().ok().and_then(|k| same(&k)) {
        return summary;
    }
    let summary = summary(path);
    if let Ok(mut k) = kept.lock() {
        k.insert(path.to_path_buf(), (modified, len, summary.clone()));
    }
    summary
}

/// The prompt that opens a conversation sits near the top, after a few
/// lines of setup.
const HEAD: u64 = 64 * 1024;

/// The title from the end of the file, else one made from the first
/// prompt, and the last prompt. No reading a long transcript whole.
fn summary(path: &Path) -> Option<(Title, String)> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let tail = read_from(&mut file, len.saturating_sub(TAIL))?;
    let asked = title::last_prompt(&tail).unwrap_or_default();
    let title = match title::latest(&tail) {
        Some(t) => t,
        None => {
            let head = read_head(&mut file, HEAD)?;
            Title {
                text: title::first_prompt(&head)?,
                custom: false,
            }
        }
    };
    Some((title, asked))
}

/// The titles a model wrote, read again only when the file changes: every
/// hook that carries a title asks.
pub fn model_titles() -> retitle::Titles {
    type Kept = Option<(SystemTime, retitle::Titles)>;
    static KEPT: Mutex<Kept> = Mutex::new(None);
    let Some(dir) = crate::state_dir() else {
        return retitle::Titles::default();
    };
    let path = retitle::Titles::path(&dir);
    let Some(modified) = std::fs::metadata(&path).and_then(|m| m.modified()).ok() else {
        return retitle::Titles::default();
    };
    let Ok(mut kept) = KEPT.lock() else {
        return retitle::Titles::load(&dir);
    };
    match &*kept {
        Some((m, t)) if *m == modified => t.clone(),
        _ => {
            let t = retitle::Titles::load(&dir);
            *kept = Some((modified, t.clone()));
            t
        }
    }
}

/// `title`, read from conversation `id`'s transcript, with the one a
/// model wrote in its place unless the human named it with `/rename`.
pub fn best_title(title: Option<Title>, id: &str) -> Option<Title> {
    if title.as_ref().is_some_and(|t| t.custom) || id.is_empty() {
        return title;
    }
    match model_titles().title(id) {
        Some(text) => Some(Title {
            text: text.to_string(),
            custom: false,
        }),
        None => title,
    }
}

/// What a model is shown to title the conversation in `path`: its prompts
/// and the end of its last reply. None when it can not be read or holds
/// no prompt.
pub fn retitle_input(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let bytes = read_from(&mut file, len.saturating_sub(WHOLE))?;
    let prompts = title::prompts(&bytes);
    if prompts.is_empty() {
        return None;
    }
    let reply = title::last_reply(&bytes).unwrap_or_default();
    Some(retitle::prompt(&prompts, &reply))
}

/// The title from the end of the file only, for a menu that is opening
/// or a tool that just finished: no reading a long transcript whole on
/// the off chance.
pub fn tail_title(path: &Path) -> Option<Title> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    read_from(&mut file, len.saturating_sub(TAIL)).and_then(|b| title::latest(&b))
}

/// What the conversation `id`, held in `cwd`, spent in tokens, with the
/// subagents it ran, whose transcripts Claude Code keeps in a folder named
/// after it. None when it has no transcript on disk.
pub fn spend(cwd: &str, id: &str) -> Option<Spend> {
    let path = path(cwd, id)?;
    let mut out = spend::read(&std::fs::read_to_string(&path).ok()?, spend::PROMPT);
    let subagents = path.with_extension("").join("subagents");
    for e in std::fs::read_dir(subagents).into_iter().flatten().flatten() {
        let p = e.path();
        if p.extension().is_some_and(|x| x == "jsonl") {
            let text = std::fs::read_to_string(&p).unwrap_or_default();
            out.add(&spend::read(&text, spend::AGENT));
        }
    }
    Some(out)
}

/// What the conversation `id` in `cwd` read and changed under `cwd`, its
/// subagents' reads and changes included. None when its transcript is not
/// there.
pub fn touched(cwd: &str, id: &str) -> Option<pack::Touched> {
    let path = path(cwd, id)?;
    let mut out = pack::touched(&std::fs::read_to_string(&path).ok()?, cwd);
    let subagents = path.with_extension("").join("subagents");
    for e in std::fs::read_dir(subagents).into_iter().flatten().flatten() {
        let p = e.path();
        if p.extension().is_some_and(|x| x == "jsonl") {
            let text = std::fs::read_to_string(&p).unwrap_or_default();
            out.add(&pack::touched(&text, cwd));
        }
    }
    Some(out)
}

fn read_from(file: &mut File, at: u64) -> Option<Vec<u8>> {
    file.seek(SeekFrom::Start(at)).ok()?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf).ok()?;
    Some(buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn scratch(name: &str, lines: &[String]) -> String {
        let path =
            std::env::temp_dir().join(format!("horadric-test-{name}-{}.jsonl", std::process::id()));
        let mut f = File::create(&path).unwrap();
        for l in lines {
            writeln!(f, "{l}").unwrap();
        }
        path.to_string_lossy().to_string()
    }

    #[test]
    fn a_transcript_is_found_by_its_folder_or_else_anywhere() {
        let root = std::env::temp_dir().join(format!("horadric-test-paths-{}", std::process::id()));
        let own = root.join("C--code-app");
        let other = root.join("C--code-app-tree");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        File::create(own.join("a1.jsonl")).unwrap();
        File::create(other.join("b2.jsonl")).unwrap();
        assert_eq!(
            path_in(&root, r"C:\code\app", "a1"),
            Some(own.join("a1.jsonl"))
        );
        assert_eq!(
            path_in(&root, r"C:\gone\tree", "b2"),
            Some(other.join("b2.jsonl"))
        );
        assert_eq!(path_in(&root, r"C:\code\app", "c3"), None);
        assert_eq!(path_in(&root, r"C:\code\app", "../a1"), None);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn finds_a_title_far_behind_a_huge_tool_result() {
        let big = format!(
            r#"{{"type":"user","content":"{}"}}"#,
            "x".repeat(TAIL as usize * 2)
        );
        let path = scratch(
            "far",
            &[r#"{"type":"ai-title","aiTitle":"Early title"}"#.into(), big],
        );
        assert_eq!(title(&path).map(|t| t.text).as_deref(), Some("Early title"));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn folder_names_match_claude_codes() {
        assert_eq!(
            folder_name(r"C:\Users\morte\Documents\Github\horadric.dev"),
            "C--Users-morte-Documents-Github-horadric-dev"
        );
        assert_eq!(folder_name("c:/work/a b_c/"), "c--work-a-b-c");
    }

    #[test]
    fn the_config_dir_beats_home() {
        assert_eq!(
            projects_root(Some("D:/cc"), Some("C:/Users/x")),
            Some(PathBuf::from("D:/cc").join("projects"))
        );
        assert_eq!(
            projects_root(Some(""), Some("C:/Users/x")),
            Some(Path::new("C:/Users/x").join(".claude").join("projects"))
        );
        assert_eq!(projects_root(None, None), None);
    }

    #[cfg(windows)]
    #[test]
    fn a_local_transcript_is_trusted_wherever_its_config_dir_is() {
        let ok = |p: &str| spelled_local(p).is_some();
        assert!(ok(r"C:\Users\x\.claude\projects\C--work\a.jsonl"));
        assert!(ok("C:/Users/x/.claude/projects/C--work/a.jsonl"));
        // A CLAUDE_CONFIG_DIR this app never saw.
        assert!(ok(r"D:\elsewhere\claude-config\projects\C--work\a.jsonl"));
        assert!(trusted(r"C:\Users\x\.claude\projects\C--work\a.jsonl").is_some());
    }

    #[cfg(windows)]
    #[test]
    fn a_share_or_device_path_is_refused() {
        let ok = |p: &str| spelled_local(p).is_some();
        assert!(!ok(r"\\evil.host@80\s\t.jsonl"));
        assert!(!ok(r"//evil.host/s/t.jsonl"));
        assert!(!ok(r"/\evil.host\s\t.jsonl"));
        assert!(!ok(r"\\?\C:\Users\x\a.jsonl"));
        assert!(!ok(r"\\?\UNC\evil\s\a.jsonl"));
        assert!(!ok(r"\??\C:\Users\x\a.jsonl"));
        assert!(!ok(r"\\.\C:\Users\x\a.jsonl"));
        assert!(!ok(r"\\.\pipe\a.jsonl"));
    }

    #[cfg(windows)]
    #[test]
    fn a_parent_step_a_relative_path_or_another_file_is_refused() {
        let ok = |p: &str| spelled_local(p).is_some();
        assert!(!ok(r"C:\Users\x\.claude\projects\..\..\secret.jsonl"));
        assert!(!ok("C:/Users/x/../a.jsonl"));
        assert!(!ok(r"C:\Users\x\.claude\projects\C--work\a.txt"));
        assert!(!ok(r"C:\Users\x\.claude\projects\C--work\a.jsonl.txt"));
        assert!(!ok(r"C:\Users\x\.claude\projects"));
        assert!(!ok(r"Users\x\.claude\projects\C--work\a.jsonl"));
        assert!(!ok(r"C:a.jsonl"));
        assert!(!ok("C:\\a\0.jsonl"));
        assert!(!ok(""));
    }

    #[cfg(windows)]
    #[test]
    fn a_drive_letter_names_its_root_and_a_fixed_drive_is_not_remote() {
        let root = |p: &str| drive_root(p).map(|r| String::from_utf16_lossy(&r[..3]));
        assert_eq!(root(r"C:\a.jsonl").as_deref(), Some(r"C:\"));
        assert_eq!(root("z:/a.jsonl").as_deref(), Some(r"z:\"));
        assert_eq!(root(r"\\h\s\a.jsonl"), None);
        let system = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        assert!(!remote_drive(&format!(r"{system}\a.jsonl")));
    }

    #[cfg(not(windows))]
    #[test]
    fn a_local_transcript_is_trusted_and_a_share_or_parent_step_is_not() {
        let ok = |p: &str| trusted(p).is_some();
        assert!(ok("/home/x/.claude/projects/-work/a.jsonl"));
        assert!(ok("/opt/claude-config/projects/-work/a.jsonl"));
        assert!(!ok("//evil.host/s/t.jsonl"));
        assert!(!ok("/home/x/.claude/projects/../../secret.jsonl"));
        assert!(!ok("/home/x/.claude/projects/-work/a.txt"));
        assert!(!ok("home/x/a.jsonl"));
    }

    #[test]
    fn history_is_newest_first_named_and_skips_the_open_ones() {
        let root = std::env::temp_dir().join(format!("horadric-test-root-{}", std::process::id()));
        let upper = root.join("C--work-app");
        let lower = root.join("c--work-app");
        let other = root.join("C--work-app-2");
        for d in [&upper, &lower, &other] {
            std::fs::create_dir_all(d).unwrap();
        }
        let titled = |t: &str| format!(r#"{{"type":"ai-title","aiTitle":"{t}"}}"#);
        let write = |dir: &Path, id: &str, body: &str, minute: u64| {
            let path = dir.join(format!("{id}.jsonl"));
            std::fs::write(&path, body).unwrap();
            let at = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(minute * 60);
            File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(at)
                .unwrap();
        };
        write(&upper, "old", &titled("Old work"), 1);
        write(&lower, "untitled", r#"{"type":"mode"}"#, 2);
        let asked = r#"{"type":"user","message":{"content":"Draw the runes"}}"#;
        write(&upper, "prompted", asked, 2);
        write(&other, "elsewhere", &titled("Another folder"), 3);
        write(&lower, "open", &titled("Open now"), 4);
        write(&upper, "new", &titled("New work"), 5);

        let found = list_in(&root, r"C:\work\app", &["open".to_string()], 10);
        let ids: Vec<&str> = found.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, vec!["new", "prompted", "old"]);
        assert_eq!(found[0].title.text, "New work");
        assert_eq!(found[1].title.text, "Draw the runes");
        assert_eq!(found[1].asked, "Draw the runes");
        assert_eq!(list_in(&root, r"C:\work\app", &[], 1).len(), 1);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_missing_file_has_no_title() {
        assert_eq!(title("C:/nowhere/at/all.jsonl"), None);
        assert_eq!(title(""), None);
    }
}
