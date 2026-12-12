//! The bot from this PC: a brother whose hello says `"bot":1` takes
//! tasks while its human is away (`docs/PORTAL.md`, "Protocol v3: the
//! bot"). Its tasks show among its tiles, and the tiles' menus give it a
//! task, say more to one, stop one and hold the bot. What the messages
//! mean and how a task becomes a tile is `horadric_core::afar`; this is
//! what the menus hold, the questions asked, and the glue.
//!
//! `horadric bot` reaches the bot through here too: it leaves a wish in
//! the state folder, which is read at every check, and reads the answer
//! and the board of tasks this keeps there.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use horadric_core::afar::{self, BotHeard, Granted, Wish};
use horadric_core::bot::{Kind as Delivery, State};
use serde_json::json;
use windows::core::{BOOL, HSTRING};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumThreadWindows, KillTimer, MessageBoxW, PostMessageW, SetTimer, IDCANCEL, IDOK,
    MB_DEFBUTTON2, MB_ICONQUESTION, MB_OKCANCEL, MB_TOPMOST, WM_COMMAND,
};

use super::super::{ask_beside, unix_now, with_app, App};
use crate::ask;
use crate::menu::Item;
use crate::toast::Kind;

/// The tile menu's ids for the bot's own lines.
const BOT_TASK: usize = 2460;
const BOT_HOLD: usize = 2461;
const TASK_SAY: usize = 2462;
const TASK_STOP: usize = 2463;

/// How long a wish's answer is kept for `horadric bot` to read, and a
/// wish's place waits for the bot's answer.
const ANSWER_FOR: Duration = Duration::from_secs(600);

/// How long a wish of `horadric bot` waits for the human's yes before it
/// is thrown away as a no.
const ASK_FOR: Duration = Duration::from_secs(600);

/// How much of a wish's text the box shows.
const ASK_SHOWS: usize = 200;

/// What the bots need kept that is no one brother's.
#[derive(Default)]
pub(super) struct Bots {
    /// Counts the intents made, so two in one millisecond differ.
    count: u64,
    /// Counts the boxes put to the human, each answer's token.
    asks: u64,
    /// Wishes of `horadric bot` waiting for the human's yes, by token.
    asked: HashMap<u64, Asked>,
    /// Wishes of `horadric bot` that wait for the bot's answer: by the
    /// message asked and the task's intent, the wish's id and when.
    wishes: HashMap<(&'static str, String), (String, u64)>,
    /// Whole replies asked for, by brother and session there.
    replies: HashMap<(String, String), Shown>,
    /// The board as last written, so it is written only when it changes.
    board: String,
}

/// A reply on the stage whose whole text is on its way.
struct Shown {
    cluster: String,
    dir: PathBuf,
    rel: String,
    intent: String,
}

/// What a bot's tile can offer of the bot now.
#[derive(Debug, Clone, Copy)]
pub(super) struct Offer<'a> {
    /// The bot answers.
    pub up: bool,
    /// This PC may act on it, not only watch.
    pub control: bool,
    pub hold: bool,
    pub usage: bool,
    /// The task the tile stands for, if it does.
    pub task: Option<&'a afar::Task>,
}

/// Whether more can be said to a task: its turn ended, and its session
/// is still there to hear. A waiting one is answered in its session.
pub(super) fn says(t: &afar::Task) -> bool {
    matches!(t.state, State::Done | State::Failed) && !t.ended
}

/// Whether there is anything of a task left to stop: one queued never
/// starts, one at work ends, one done has its session closed.
pub(super) fn stops(t: &afar::Task) -> bool {
    t.state != State::Stopped && !t.ended
}

/// The bot's lines on one of its tiles: what can be done with the tile's
/// task, then with the bot. Only a PC that controls the bot gets the
/// composer and the switch; one that may only watch is told why the bot
/// takes nothing, and a bot out of reach offers nothing.
pub(super) fn lines(o: &Offer) -> Vec<Item> {
    let mut items = Vec::new();
    if !o.up {
        return items;
    }
    let held = match (o.usage, o.hold) {
        (true, _) => Some("The bot is on hold: a session stopped on a usage limit"),
        (_, true) => Some("The bot is on hold"),
        _ => None,
    };
    if !o.control {
        items.extend(held.map(|h| Item::Disabled(h.into())));
        return items;
    }
    if let Some(t) = o.task {
        if says(t) {
            items.push(Item::action(TASK_SAY, "Say more\u{2026}"));
        }
        if stops(t) {
            items.push(Item::action(TASK_STOP, "Stop task"));
        }
    }
    // A held bot refuses a task, so the line says why instead of asking
    // for words that go nowhere.
    items.push(match held {
        Some(_) => Item::Disabled("Give the bot a task (free it first)".into()),
        None => Item::action(BOT_TASK, "Give the bot a task\u{2026}"),
    });
    items.push(Item::Action {
        id: BOT_HOLD,
        label: if o.usage {
            "Hold the bot (it stopped on a usage limit)".into()
        } else {
            "Hold the bot".into()
        },
        checked: o.hold || o.usage,
        bold: false,
    });
    items
}

/// The menu of a task's own tile, one with no session behind it: its
/// reply, the bot's lines, and hiding, which is this PC's own.
pub(super) fn own_tile(name: &str, o: &Offer, open: usize, hide: Item) -> Vec<Item> {
    let mut items = Vec::new();
    if o.task.is_some_and(|t| !t.reply.is_empty() || !t.files.is_empty()) {
        items.push(Item::action(open, "Show reply").default());
    }
    if !o.up {
        items.push(Item::Disabled(format!("{name} out of reach")));
    } else if !o.control {
        items.push(Item::Disabled(format!(
            "View only: {name} lets this PC watch"
        )));
    }
    items.extend(lines(o));
    items.extend([Item::Separator, hide]);
    items
}

/// A session's tile's menu with the bot's lines under it.
pub(super) fn with_lines(mut items: Vec<Item>, o: &Offer) -> Vec<Item> {
    let more = lines(o);
    if !more.is_empty() {
        items.push(Item::Separator);
        items.extend(more);
    }
    items
}

/// What a pick of the hold switch asks for: on while the bot is free,
/// off while anything holds it, a usage limit too.
pub(super) fn hold_pick(hold: bool, usage: bool) -> bool {
    !(hold || usage)
}

/// The prompt of a task typed as a line and notes under it: the line is
/// the task's title there, so it stands first and alone.
pub(super) fn prompt_of(text: &str, notes: &str) -> String {
    match (text.trim(), notes.trim()) {
        (t, "") => t.to_string(),
        ("", n) => n.to_string(),
        (t, n) => format!("{t}\n\n{n}"),
    }
}

/// What the stage shows of a task: how it stands, where its work is, and
/// what it said.
pub(super) fn reply_page(t: &afar::Task, bot: &str) -> String {
    let stands = match t.state {
        State::Queued => "Queued",
        State::Starting => "Starting",
        State::Working => "Working",
        State::Waiting => "Waits for you",
        State::Done => "Done",
        State::Failed => "Failed",
        State::Stopped => "Stopped",
    };
    let mut page = format!("# {}\n\n{stands} on {bot}", t.title);
    if !t.by.is_empty() {
        page.push_str(&format!(", sent by {}", t.by));
    }
    page.push_str(".\n");
    match t.kind {
        Delivery::Branch if !t.branch.is_empty() => {
            page.push_str(&format!("\nIts work is on the branch `{}`.\n", t.branch));
        }
        Delivery::Files if !t.files.is_empty() => {
            page.push_str(&format!("\nIts files, on {bot}:\n\n"));
            for f in &t.files {
                page.push_str(&format!("- {} ({} bytes)\n", f.name, f.size));
            }
        }
        _ => {}
    }
    page.push_str("\n---\n\n");
    page.push_str(t.reply.trim_end());
    page.push('\n');
    if t.reply_cut {
        page.push_str("\n[The reply is longer than this.]\n");
    }
    page
}

/// The file a task's page is kept in, below its bot's folder: its title,
/// and a mark of its intent so two tasks told the same keep apart.
pub(super) fn page_name(t: &afar::Task) -> String {
    let mark = horadric_core::lore::hash(t.intent.as_bytes()) & 0xffff;
    format!("{}-{mark:04x}.md", horadric_core::tasks::slug(&t.title))
}

/// What `horadric bot` is told when the bot took a task.
pub(super) fn taken_line(bot: &str, kind: Delivery, branch: &str) -> String {
    match kind {
        Delivery::Branch if !branch.is_empty() => {
            format!("{bot} took it. Its work goes to the branch {branch}.")
        }
        Delivery::Files => format!("{bot} took it. Its files come back with its reply."),
        _ => format!("{bot} took it."),
    }
}

/// A question to ask once the app is free: a menu is picked from inside
/// the app's borrow, and a question runs a loop that needs the app.
enum Composer {
    Task {
        cluster: String,
        bot: String,
        /// The project's path there, None for a home task.
        project: Option<String>,
        /// What the project is called, for the question.
        named: String,
    },
    Say {
        cluster: String,
        bot: String,
        intent: String,
        title: String,
    },
}

thread_local! {
    static ASKING: RefCell<Vec<Composer>> = const { RefCell::new(Vec::new()) };
}

/// Asks `c` from the message loop, after the pick that led here returned.
fn ask_later(c: Composer) {
    ASKING.with(|a| a.borrow_mut().push(c));
    // A thread timer: its callback runs from the loop itself, outside
    // every window procedure and so outside the app's borrow.
    unsafe {
        SetTimer(None, 0, 10, Some(asking));
    }
}

unsafe extern "system" fn asking(_: HWND, _: u32, id: usize, _: u32) {
    let _ = KillTimer(None, id);
    let due = ASKING.with(|a| std::mem::take(&mut *a.borrow_mut()));
    for c in due {
        compose(c);
    }
}

fn compose(c: Composer) {
    match c {
        Composer::Task {
            cluster,
            bot,
            project,
            named,
        } => {
            let name = crate::project::brother_name(&bot);
            let prompt = match &project {
                Some(_) => format!(
                    "{name} works on it in {named}, on a branch of its own, and \
                     pushes that branch when its turn ends."
                ),
                None => format!(
                    "{name} works on it in its own home and sends back its reply \
                     and the files it wrote."
                ),
            };
            let question = ask::Ask {
                title: "Give the bot a task",
                prompt: &prompt,
                initial: "",
                placeholder: "What should be done?",
                verb: "send it",
                notes: true,
                secret: false,
                pick: None,
            };
            let Some(a) = ask_beside(Some(&cluster), &question) else {
                return;
            };
            let text = prompt_of(&a.text, &a.notes);
            if text.is_empty() {
                return;
            }
            with_app(|app| {
                match app.bot_give(&bot, project.as_deref(), &text, None, None) {
                    Ok(true) => {}
                    Ok(false) => app.toasts.show(
                        Kind::Info,
                        &name,
                        "Out of reach now. The task is sent when it links again.",
                    ),
                    Err(why) => app.toasts.show(Kind::Failed, &name, &why),
                }
            });
        }
        Composer::Say {
            cluster,
            bot,
            intent,
            title,
        } => {
            let question = ask::Ask {
                title: "Say more",
                prompt: &format!("More words for \"{title}\". It works on from where it ended."),
                initial: "",
                placeholder: "What else?",
                verb: "send it",
                notes: true,
                secret: false,
                pick: None,
            };
            let Some(a) = ask_beside(Some(&cluster), &question) else {
                return;
            };
            let text = prompt_of(&a.text, &a.notes);
            if text.is_empty() {
                return;
            }
            with_app(|app| {
                if let Err(why) = app.bot_tell(&bot, afar::say_message(&intent, &text)) {
                    let name = crate::project::brother_name(&bot);
                    app.toasts.show(Kind::Failed, &name, &why);
                }
            });
        }
    }
}

fn millis_now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// The folder the pages of bot `key`'s tasks are kept in, for the
/// stage's view, which reads from disk.
fn pages(key: &str) -> Option<PathBuf> {
    let mark = horadric_core::lore::hash(key.as_bytes());
    Some(
        horadric_hooks::state_dir()?
            .join("bot-replies")
            .join(format!("{mark:016x}")),
    )
}

fn keep_page(dir: &Path, rel: &str, text: &str) -> bool {
    std::fs::create_dir_all(dir).is_ok() && std::fs::write(dir.join(rel), text).is_ok()
}

/// Writes the answer to wish `id` where `horadric bot` waits for it.
fn answer(id: &str, ok: bool, text: &str) {
    let Some(dir) = horadric_hooks::state_dir() else {
        return;
    };
    let granted = Granted {
        ok,
        text: text.to_string(),
    };
    let Ok(body) = serde_json::to_string(&granted) else {
        return;
    };
    let path = dir.join(afar::INBOX).join(format!("{id}{}", afar::ANSWER));
    if let Err(e) = std::fs::write(&path, body) {
        eprintln!("horadric: cannot answer `horadric bot`: {e}");
    }
}

/// A wish of `horadric bot` put to the human and not yet answered.
pub(super) struct Asked {
    id: String,
    wish: Wish,
    at: u64,
    /// The thread whose box asks, 0 until it shows, so a lapsed box can
    /// be taken off the screen.
    thread: Arc<AtomicU32>,
}

/// Whether a wish from the inbox waits for the human's yes. Any program
/// of this user can write the inbox, a coding session in someone else's
/// repository too, and the bot acts in the human's name with their mail
/// and browser. Only a hold goes unasked: it stops work, never starts it.
/// `bot_cli.rs` keeps the same rule to tell the typer it waits.
pub(super) fn asks_first(wish: &Wish) -> bool {
    !matches!(wish, Wish::Hold { hold: true, .. })
}

/// What the box says of `wish`, its text cut to what can be read at once.
pub(super) fn asked_text(wish: &Wish) -> String {
    let cut = |text: &str| {
        let mut shown: String = text.chars().take(ASK_SHOWS).collect();
        if text.chars().count() > ASK_SHOWS {
            shown.push_str("...");
        }
        shown
    };
    let wants = match wish {
        Wish::Task { prompt, .. } => format!("give the bot a task: {}", cut(prompt)),
        Wish::Say { task, text, .. } => {
            format!("say to the bot's task \"{}\": {}", cut(task), cut(text))
        }
        Wish::Stop { task, .. } => format!("stop the bot's task \"{}\"", cut(task)),
        Wish::Hold { hold: true, .. } => "hold the bot".into(),
        Wish::Hold { hold: false, .. } => "let the held bot work again".into(),
    };
    format!("A program on this PC wants to {wants}.\n\nSend it?")
}

/// Answers to the boxes, by token: yes or no.
static SAID: Mutex<Vec<(u64, bool)>> = Mutex::new(Vec::new());

fn said(token: u64, yes: bool) {
    SAID.lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((token, yes));
}

/// Puts `text` to the human on a thread of its own, so nothing waits on
/// the click; the answer is taken at the next check. OK and Cancel with
/// Cancel the default, as the Town Portal's box: stray typing in a
/// session can then only refuse.
fn show_ask(token: u64, text: String, thread: Arc<AtomicU32>) {
    let spawned = std::thread::Builder::new()
        .name("bot-ask".into())
        .spawn(move || {
            thread.store(unsafe { GetCurrentThreadId() }, Ordering::SeqCst);
            let yes = unsafe {
                MessageBoxW(
                    None,
                    &HSTRING::from(text),
                    &HSTRING::from("Horadric bot"),
                    MB_OKCANCEL | MB_ICONQUESTION | MB_DEFBUTTON2 | MB_TOPMOST,
                )
            } == IDOK;
            said(token, yes);
        });
    if spawned.is_err() {
        said(token, false);
    }
}

/// Presses Cancel on the box of `thread`.
fn cancel_box(thread: u32) {
    unsafe extern "system" fn press(hwnd: HWND, _: LPARAM) -> BOOL {
        let _ = PostMessageW(
            Some(hwnd),
            WM_COMMAND,
            WPARAM(IDCANCEL.0 as usize),
            LPARAM(0),
        );
        true.into()
    }
    if thread != 0 {
        unsafe {
            let _ = EnumThreadWindows(thread, Some(press), LPARAM(0));
        }
    }
}

impl App {
    /// The name of bot `key`, as shown.
    fn bot_name(&self, key: &str) -> String {
        self.far
            .peers
            .get(key)
            .map_or_else(|| crate::project::brother_name(key), |p| p.name.clone())
    }

    /// Whether brother `key` answers now.
    fn bot_up(&self, key: &str) -> bool {
        self.far
            .peers
            .get(key)
            .is_some_and(|p| p.via.is_some() && p.client.ready())
    }

    /// Why this PC cannot act on bot `key`, None when it can: only a
    /// brother that said it is a bot, and lets this PC control it.
    fn bot_refusal(&self, key: &str) -> Option<String> {
        let name = self.bot_name(key);
        match self.far.peers.get(key) {
            None => Some(format!("{name} is not joined to this PC.")),
            Some(p) if !p.bot => Some(format!("{name} takes no tasks.")),
            Some(p) if !p.control => Some(format!("{name} lets this PC watch, not act.")),
            Some(_) => None,
        }
    }

    /// A bot's sessions with its tasks worked in, as its tiles show
    /// them: see [`afar::with_tasks`]. Any other brother's list as it is.
    pub(super) fn bot_tiles(&self, key: &str, list: &[afar::Entry]) -> Vec<afar::Entry> {
        let Some(p) = self.far.peers.get(key).filter(|p| p.bot) else {
            return list.to_vec();
        };
        let name_of = |path: &str| {
            p.projects
                .iter()
                .find(|(at, _)| at == path)
                .map(|(_, name)| name.clone())
        };
        afar::with_tasks(list, &p.tasks.list, &name_of, unix_now())
    }

    /// The bot and the task a brother's tile `id` stands for.
    fn bot_task_of(&self, id: &str) -> Option<(String, Option<afar::Task>)> {
        let key = self.far_brother_key(id)?;
        let p = self.far.peers.get(&key).filter(|p| p.bot)?;
        let task = afar::remote_id(id, &key)
            .and_then(|remote| afar::tile_task(&p.tasks.list, remote))
            .cloned();
        Some((key, task))
    }

    /// The menu of bot's tile `id`: `items` with the bot's lines for a
    /// session's tile, and a menu of its own for a task's own tile. None
    /// for a tile of a brother that is no bot.
    pub(super) fn bot_menu(
        &self,
        id: &str,
        items: Vec<Item>,
        open: usize,
        hide: Item,
    ) -> Option<Vec<Item>> {
        let (key, task) = self.bot_task_of(id)?;
        let p = self.far.peers.get(&key)?;
        let offer = Offer {
            up: self.bot_up(&key),
            control: p.control,
            hold: p.tasks.hold,
            usage: p.tasks.usage,
            task: task.as_ref(),
        };
        let own = afar::remote_id(id, &key).is_some_and(afar::is_task_tile);
        Some(if own {
            own_tile(&p.name, &offer, open, hide)
        } else {
            with_lines(items, &offer)
        })
    }

    /// Acts on a pick of the bot's lines on tile `id`; false for any
    /// other pick.
    pub(super) fn bot_picked(&mut self, id: &str, picked: usize) -> bool {
        if !matches!(picked, BOT_TASK | BOT_HOLD | TASK_SAY | TASK_STOP) {
            return false;
        }
        let Some((key, task)) = self.bot_task_of(id) else {
            return true;
        };
        let cluster = self.project_of(id).unwrap_or_default();
        let told = match (picked, task) {
            (BOT_TASK, _) => {
                self.bot_compose(&cluster);
                Ok(())
            }
            (BOT_HOLD, _) => self.bot_flip_hold(&key),
            (TASK_SAY, Some(t)) => {
                ask_later(Composer::Say {
                    cluster,
                    bot: key.clone(),
                    intent: t.intent,
                    title: t.title,
                });
                Ok(())
            }
            (TASK_STOP, Some(t)) => self.bot_tell(&key, afar::stop_message(&t.intent)),
            _ => Ok(()),
        };
        if let Err(why) = told {
            let name = self.bot_name(&key);
            self.toasts.show(Kind::Failed, &name, &why);
        }
        true
    }

    /// Asks bot `key` to hold while it is free, and to go on while
    /// anything holds it.
    fn bot_flip_hold(&mut self, key: &str) -> Result<(), String> {
        let on = (self.far.peers.get(key)).is_some_and(|p| hold_pick(p.tasks.hold, p.tasks.usage));
        self.bot_tell(key, afar::hold_message(on))
    }

    /// The bot's lines on the menu of cluster `cluster`, since a bot with
    /// no tile yet has no other way to be given work. Empty for a cluster
    /// of a brother that is no bot.
    pub(in crate::app) fn bot_cluster_lines(&self, cluster: &str) -> Vec<Item> {
        let Some((key, _)) = afar::split_key(cluster) else {
            return Vec::new();
        };
        let Some(p) = self.far.peers.get(key).filter(|p| p.bot) else {
            return Vec::new();
        };
        lines(&Offer {
            up: self.bot_up(key),
            control: p.control,
            hold: p.tasks.hold,
            usage: p.tasks.usage,
            task: None,
        })
    }

    /// Acts on a pick of [`App::bot_cluster_lines`]; false for any other.
    pub(in crate::app) fn bot_cluster_picked(&mut self, cluster: &str, picked: usize) -> bool {
        let Some((key, _)) = afar::split_key(cluster) else {
            return false;
        };
        let key = key.to_string();
        let told = match picked {
            BOT_TASK => {
                self.bot_compose(cluster);
                Ok(())
            }
            BOT_HOLD => self.bot_flip_hold(&key),
            _ => return false,
        };
        if let Err(why) = told {
            let name = self.bot_name(&key);
            self.toasts.show(Kind::Failed, &name, &why);
        }
        true
    }

    /// Asks for a task for the bot whose cluster `cluster` is: in that
    /// project when the bot lists a folder for it, else a home task.
    /// False when the cluster is no bot's.
    pub(super) fn bot_compose(&mut self, cluster: &str) -> bool {
        let Some((key, project)) = afar::split_key(cluster) else {
            return false;
        };
        let Some(p) = self.far.peers.get(key).filter(|p| p.bot) else {
            return false;
        };
        let path = afar::project_path(&p.projects, project).map(str::to_string);
        ask_later(Composer::Task {
            cluster: cluster.to_string(),
            bot: key.to_string(),
            project: path,
            named: project.to_string(),
        });
        true
    }

    /// Whether the + of cluster `cluster` gives the bot a task: a home
    /// task's cluster has no folder there to start a session in.
    pub(super) fn bot_adds(&mut self, cluster: &str) -> bool {
        let home = afar::split_key(cluster).is_some_and(|(key, project)| {
            project == afar::HOME
                && self.far.peers.get(key).is_some_and(|p| {
                    p.bot && p.control && afar::project_path(&p.projects, project).is_none()
                })
        });
        home && self.bot_compose(cluster)
    }

    /// Gives bot `key` a task, under a fresh intent it is sent again
    /// with until the bot answers. `wish` is the `horadric bot` wish that
    /// asked, which is not kept for a bot out of reach. True when it
    /// went now, false when it waits for the link.
    pub(super) fn bot_give(
        &mut self,
        key: &str,
        project: Option<&str>,
        prompt: &str,
        model: Option<&str>,
        wish: Option<&str>,
    ) -> Result<bool, String> {
        if let Some(why) = self.bot_refusal(key) {
            return Err(why);
        }
        let up = self.bot_up(key);
        if wish.is_some() && !up {
            return Err(format!("{} is out of reach.", self.bot_name(key)));
        }
        let now = unix_now();
        self.far.bot.count += 1;
        let intent = afar::intent(millis_now(), self.far.bot.count);
        let msg = afar::task_message(&intent, project, prompt, model);
        if let Some(p) = self.far.peers.get_mut(key) {
            p.asks.ask(&msg, now);
        }
        if let Some(wish) = wish {
            self.far
                .bot
                .wishes
                .insert(("task", intent), (wish.to_string(), now));
        }
        if up {
            self.far_send(key, msg);
        }
        Ok(up)
    }

    /// Sends bot `key` a message of the bot's that is not kept for a
    /// resend: a follow up, a stop, the hold.
    fn bot_tell(&mut self, key: &str, msg: serde_json::Value) -> Result<(), String> {
        if let Some(why) = self.bot_refusal(key) {
            return Err(why);
        }
        if !self.bot_up(key) {
            return Err(format!("{} is out of reach.", self.bot_name(key)));
        }
        self.far_send(key, msg);
        Ok(())
    }

    /// The link to bot `key` came up: every task it has not answered
    /// goes again, under the intent it went with.
    pub(super) fn bot_linked(&mut self, key: &str) {
        let send = match self.far.peers.get_mut(key) {
            Some(p) if p.bot => p.asks.again(unix_now(), true).0,
            _ => return,
        };
        for msg in send {
            self.far_send(key, msg);
        }
    }

    /// Takes what bot `key` said of its own. None for any other message;
    /// else whether tiles changed.
    pub(super) fn bot_heard(&mut self, key: &str, msg: &serde_json::Value) -> Option<bool> {
        if !self.far.peers.get(key).is_some_and(|p| p.bot) {
            return None;
        }
        match afar::hear_bot(msg)? {
            BotHeard::Tasks(tasks) => {
                let (list, taken) = {
                    let p = self.far.peers.get_mut(key)?;
                    let taken = p.asks.listed(&tasks);
                    p.tasks = tasks;
                    (p.list.clone(), taken)
                };
                let name = self.bot_name(key);
                for intent in taken {
                    self.bot_answer("task", &intent, true, &format!("{name} took it."));
                }
                Some(self.far_sessions(key, &list))
            }
            BotHeard::Tasked {
                intent,
                kind,
                branch,
                ..
            } => {
                if let Some(p) = self.far.peers.get_mut(key) {
                    p.asks.settle(&intent);
                }
                let name = self.bot_name(key);
                self.bot_answer("task", &intent, true, &taken_line(&name, kind, &branch));
                self.bot_answer("task_say", &intent, true, &format!("Said to it on {name}."));
                self.bot_answer("task_stop", &intent, true, &format!("Stopped on {name}."));
                Some(false)
            }
            BotHeard::Refused { what, intent, text } => {
                let intent = intent.unwrap_or_default();
                if what == "task" {
                    if let Some(p) = self.far.peers.get_mut(key) {
                        p.asks.settle(&intent);
                    }
                }
                let name = self.bot_name(key);
                let why = if text == "view only" {
                    format!("{name} lets this PC watch, not act.")
                } else {
                    text
                };
                // A wish is answered where it was made; the human's own
                // press is answered where they look.
                let wished = ["task", "task_say", "task_stop"]
                    .into_iter()
                    .find(|w| *w == what)
                    .is_some_and(|w| self.bot_answer(w, &intent, false, &why));
                if !wished {
                    self.toasts.show(Kind::Failed, &name, &why);
                }
                Some(false)
            }
            BotHeard::Reply { id, text } => {
                let shown = self.far.bot.replies.remove(&(key.to_string(), id))?;
                let task = self
                    .far
                    .peers
                    .get(key)?
                    .tasks
                    .list
                    .iter()
                    .find(|t| t.intent == shown.intent)
                    .cloned()?;
                let whole = afar::Task {
                    reply: text,
                    reply_cut: false,
                    ..task
                };
                let name = self.bot_name(key);
                if keep_page(&shown.dir, &shown.rel, &reply_page(&whole, &name)) {
                    // The same file again only reads the view anew.
                    self.open_view(&shown.cluster, &shown.dir, &shown.rel);
                }
                Some(false)
            }
        }
    }

    /// A click on a task's own tile: its reply on the stage, as a file of
    /// a brother is shown. False for any other tile.
    pub(super) fn bot_reveal(&mut self, id: &str) -> bool {
        let Some(key) = self.far_brother_key(id) else {
            return false;
        };
        if !afar::remote_id(id, &key).is_some_and(afar::is_task_tile) {
            return false;
        }
        let Some((_, Some(task))) = self.bot_task_of(id) else {
            return true;
        };
        let (Some(cluster), Some(dir)) = (self.project_of(id), pages(&key)) else {
            return true;
        };
        let rel = page_name(&task);
        let name = self.bot_name(&key);
        if !keep_page(&dir, &rel, &reply_page(&task, &name)) {
            return true;
        }
        self.open_view(&cluster, &dir, &rel);
        // The list carries a long reply cut; the whole is asked for by
        // its session, while there is one to ask about.
        if task.reply_cut && !task.id.is_empty() && self.bot_up(&key) {
            self.far.bot.replies.insert(
                (key.clone(), task.id.clone()),
                Shown {
                    cluster,
                    dir,
                    rel,
                    intent: task.intent.clone(),
                },
            );
            self.far_send(&key, json!({"t": "reply", "id": task.id}));
        }
        true
    }

    /// At every check: tasks not answered go again or are given up, the
    /// wishes of `horadric bot` are taken, and the board is kept.
    pub(super) fn bot_tick(&mut self) {
        let now = unix_now();
        let keys: Vec<String> = self
            .far
            .peers
            .iter()
            .filter(|(_, p)| p.bot && !p.asks.is_empty())
            .map(|(k, _)| k.clone())
            .collect();
        for key in keys {
            let up = self.bot_up(&key);
            let Some(p) = self.far.peers.get_mut(&key) else {
                continue;
            };
            let (send, lapsed) = p.asks.again(now, false);
            // Down, nothing goes: the hello of the next link sends all.
            for msg in send.into_iter().filter(|_| up) {
                self.far_send(&key, msg);
            }
            let name = self.bot_name(&key);
            for a in lapsed {
                let why = format!("{name} never answered, so the task was not given.");
                if !self.bot_answer("task", &a.intent, false, &why) {
                    self.toasts.show(Kind::Failed, &name, &why);
                }
            }
        }
        self.far
            .bot
            .wishes
            .retain(|_, (_, at)| now.saturating_sub(*at) < ANSWER_FOR.as_secs());
        self.bot_asked(now);
        self.bot_inbox();
        self.bot_board();
    }

    /// Answers the wish that waits on `what` of the task of `intent`.
    /// False when none does.
    fn bot_answer(&mut self, what: &'static str, intent: &str, ok: bool, text: &str) -> bool {
        match self.far.bot.wishes.remove(&(what, intent.to_string())) {
            Some((id, _)) => {
                answer(&id, ok, text);
                true
            }
            None => false,
        }
    }

    /// Takes the wishes `horadric bot` left since the last check.
    fn bot_inbox(&mut self) {
        let Some(dir) = horadric_hooks::state_dir().map(|d| d.join(afar::INBOX)) else {
            return;
        };
        let Ok(files) = std::fs::read_dir(&dir) else {
            return;
        };
        for f in files.flatten() {
            let path = f.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let age = f
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|at| at.elapsed().ok())
                .unwrap_or_default();
            if name.ends_with(afar::ANSWER) {
                // One nobody came back for.
                if age > ANSWER_FOR {
                    let _ = std::fs::remove_file(&path);
                }
                continue;
            }
            let Some(id) = name.strip_suffix(".json") else {
                continue;
            };
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            let _ = std::fs::remove_file(&path);
            if age.as_secs() > afar::WISH_FOR {
                continue;
            }
            match serde_json::from_str::<Wish>(&text) {
                Ok(wish) if asks_first(&wish) => self.bot_ask(id, wish),
                Ok(wish) => {
                    if let Err(why) = self.bot_wish(id, wish) {
                        answer(id, false, &why);
                    }
                }
                Err(e) => answer(id, false, &format!("The wish does not read: {e}")),
            }
        }
    }

    /// Puts wish `id` to the human. One box at a time, so a program that
    /// floods the inbox cannot bury the screen in them.
    fn bot_ask(&mut self, id: &str, wish: Wish) {
        if !self.far.bot.asked.is_empty() {
            eprintln!("horadric: bot wish {id} deleted, another waits for a yes");
            answer(
                id,
                false,
                "Another wish waits for a yes on the PC. Ask again once it is answered.",
            );
            return;
        }
        self.far.bot.asks += 1;
        let token = self.far.bot.asks;
        let thread = Arc::new(AtomicU32::new(0));
        show_ask(token, asked_text(&wish), thread.clone());
        self.far.bot.asked.insert(
            token,
            Asked {
                id: id.to_string(),
                wish,
                at: unix_now(),
                thread,
            },
        );
    }

    /// Carries out the wishes the human said yes to, and throws away the
    /// ones refused or left unanswered too long.
    fn bot_asked(&mut self, now: u64) {
        let answers = std::mem::take(&mut *SAID.lock().unwrap_or_else(|e| e.into_inner()));
        for (token, yes) in answers {
            // A box already given up on: its wish is gone.
            let Some(a) = self.far.bot.asked.remove(&token) else {
                continue;
            };
            if yes {
                if let Err(why) = self.bot_wish(&a.id, a.wish) {
                    answer(&a.id, false, &why);
                }
            } else {
                eprintln!("horadric: bot wish {} refused on the PC and deleted", a.id);
                answer(&a.id, false, "Refused on the PC, so the bot was not told.");
            }
        }
        let lapsed: Vec<u64> = self
            .far
            .bot
            .asked
            .iter()
            .filter(|(_, a)| now.saturating_sub(a.at) >= ASK_FOR.as_secs())
            .map(|(t, _)| *t)
            .collect();
        for token in lapsed {
            let Some(a) = self.far.bot.asked.remove(&token) else {
                continue;
            };
            cancel_box(a.thread.load(Ordering::SeqCst));
            eprintln!("horadric: bot wish {} had no answer on the PC and was deleted", a.id);
            answer(
                &a.id,
                false,
                "No answer on the PC in 10 minutes, so the bot was not told.",
            );
        }
    }

    /// Does what `horadric bot` asked. Err is its answer; Ok means the
    /// bot's own answer will be, or one was written already.
    fn bot_wish(&mut self, id: &str, wish: Wish) -> Result<(), String> {
        let bots: Vec<(String, String)> = self
            .far
            .peers
            .iter()
            .filter(|(_, p)| p.bot)
            .map(|(k, p)| (k.clone(), p.name.clone()))
            .collect();
        let key = afar::wished_bot(&bots, wish.on())?;
        let name = self.bot_name(&key);
        let find = |app: &App, word: &str| -> Result<String, String> {
            let p = app.far.peers.get(&key).ok_or("The bot is gone.")?;
            afar::find_task(&p.tasks.list, word).map(|t| t.intent.clone())
        };
        let now = unix_now();
        match wish {
            Wish::Task {
                project,
                prompt,
                model,
                ..
            } => {
                let path = match project.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
                    None => None,
                    Some(named) => {
                        let projects = self
                            .far
                            .peers
                            .get(&key)
                            .map(|p| p.projects.clone())
                            .unwrap_or_default();
                        let path = projects
                            .iter()
                            .find(|(at, _)| at == named)
                            .map(|(at, _)| at.as_str())
                            .or_else(|| afar::project_path(&projects, named))
                            .map(str::to_string);
                        Some(path.ok_or_else(|| {
                            let has: Vec<&str> = projects.iter().map(|(_, n)| n.as_str()).collect();
                            format!(
                                "{name} lists no one project `{named}`. It has: {}.",
                                has.join(", ")
                            )
                        })?)
                    }
                };
                self.bot_give(&key, path.as_deref(), &prompt, model.as_deref(), Some(id))?;
            }
            Wish::Say { task, text, .. } => {
                let intent = find(self, &task)?;
                self.bot_tell(&key, afar::say_message(&intent, &text))?;
                self.far
                    .bot
                    .wishes
                    .insert(("task_say", intent), (id.to_string(), now));
            }
            Wish::Stop { task, .. } => {
                let intent = find(self, &task)?;
                self.bot_tell(&key, afar::stop_message(&intent))?;
                self.far
                    .bot
                    .wishes
                    .insert(("task_stop", intent), (id.to_string(), now));
            }
            Wish::Hold { hold, .. } => {
                self.bot_tell(&key, afar::hold_message(hold))?;
                // The bot answers a hold with its tasks alone.
                let word = if hold { "is held" } else { "is free" };
                answer(id, true, &format!("{name} {word}."));
            }
        }
        Ok(())
    }

    /// Keeps every bot and its tasks in the state folder, for `horadric
    /// bot list`.
    fn bot_board(&mut self) {
        let mut bots: Vec<afar::BoardBot> = self
            .far
            .peers
            .iter()
            .filter(|(_, p)| p.bot)
            .map(|(key, p)| afar::BoardBot {
                key: key.clone(),
                name: p.name.clone(),
                linked: p.via.is_some() && p.client.ready(),
                control: p.control,
                tasks: p.tasks.clone(),
            })
            .collect();
        if bots.is_empty() && self.far.bot.board.is_empty() {
            return;
        }
        bots.sort_by(|a, b| (&a.name, &a.key).cmp(&(&b.name, &b.key)));
        let Ok(text) = serde_json::to_string_pretty(&bots) else {
            return;
        };
        if text == self.far.bot.board {
            return;
        }
        if let Some(dir) = horadric_hooks::state_dir() {
            if std::fs::write(dir.join(afar::BOARD), &text).is_ok() {
                self.far.bot.board = text;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(items: &[Item]) -> Vec<String> {
        items
            .iter()
            .map(|i| match i {
                Item::Action {
                    id, label, checked, ..
                } => format!("{id} {label}{}", if *checked { " [x]" } else { "" }),
                Item::Disabled(t) => format!("- {t}"),
                Item::Separator => "|".into(),
                Item::Submenu(t, _) => format!("> {t}"),
            })
            .collect()
    }

    fn task(state: State, ended: bool) -> afar::Task {
        afar::Task {
            intent: "7f3a9c".into(),
            id: "0b6e".into(),
            state,
            project: "/home/me/widgets".into(),
            title: "Fix the login redirect".into(),
            branch: "bot/fix-the-login-redirect".into(),
            kind: Delivery::Branch,
            files: Vec::new(),
            reply: "I fixed it.".into(),
            reply_cut: false,
            turn: 1,
            by: "phone-1".into(),
            at: 1_800_000_000,
            ended,
        }
    }

    fn offer(task: Option<&afar::Task>) -> Offer<'_> {
        Offer {
            up: true,
            control: true,
            hold: false,
            usage: false,
            task,
        }
    }

    #[test]
    fn a_controller_gets_the_composer_and_the_hold_switch() {
        assert_eq!(
            labels(&lines(&offer(None))),
            ["2460 Give the bot a task\u{2026}", "2461 Hold the bot"]
        );
        let held = Offer {
            hold: true,
            ..offer(None)
        };
        assert_eq!(
            labels(&lines(&held)),
            [
                "- Give the bot a task (free it first)",
                "2461 Hold the bot [x]"
            ]
        );
        let limited = Offer {
            usage: true,
            ..offer(None)
        };
        assert_eq!(
            labels(&lines(&limited))[1],
            "2461 Hold the bot (it stopped on a usage limit) [x]"
        );
        // A pick of the switch frees a bot anything holds, a usage limit
        // too, and holds a free one.
        assert!(hold_pick(false, false));
        assert!(!hold_pick(true, false));
        assert!(!hold_pick(false, true));
    }

    #[test]
    fn a_link_that_only_watches_gets_neither() {
        let watching = Offer {
            control: false,
            ..offer(None)
        };
        assert!(lines(&watching).is_empty());
        let done = task(State::Done, false);
        let held = Offer {
            control: false,
            hold: true,
            task: Some(&done),
            ..offer(None)
        };
        assert_eq!(labels(&lines(&held)), ["- The bot is on hold"]);
        // Out of reach, nothing would arrive.
        let away = Offer {
            up: false,
            ..offer(Some(&done))
        };
        assert!(lines(&away).is_empty());
    }

    #[test]
    fn a_task_offers_what_its_state_allows() {
        let of = |state, ended| {
            let t = task(state, ended);
            let all = labels(&lines(&offer(Some(&t))));
            all.into_iter()
                .filter(|l| l.starts_with("2462") || l.starts_with("2463"))
                .collect::<Vec<_>>()
        };
        let both = ["2462 Say more\u{2026}", "2463 Stop task"];
        assert_eq!(of(State::Done, false), both);
        assert_eq!(of(State::Failed, false), both);
        // A turn at work, or one that waits on an answer in its session,
        // takes no follow up, only a stop.
        for state in [State::Queued, State::Starting, State::Working, State::Waiting] {
            assert_eq!(of(state, false), ["2463 Stop task"], "{state:?}");
        }
        // Its session is gone: nothing to say to, nothing to stop.
        assert!(of(State::Done, true).is_empty());
        assert!(of(State::Failed, true).is_empty());
        assert!(of(State::Stopped, false).is_empty());
    }

    #[test]
    fn a_tasks_own_tile_shows_its_reply_and_can_be_hidden() {
        let hide = || Item::action(2401, "Hide here");
        let done = task(State::Done, true);
        assert_eq!(
            labels(&own_tile("vps", &offer(Some(&done)), 1, hide())),
            [
                "1 Show reply",
                "2460 Give the bot a task\u{2026}",
                "2461 Hold the bot",
                "|",
                "2401 Hide here"
            ]
        );
        let watching = Offer {
            control: false,
            ..offer(Some(&done))
        };
        assert_eq!(
            labels(&own_tile("vps", &watching, 1, hide())),
            [
                "1 Show reply",
                "- View only: vps lets this PC watch",
                "|",
                "2401 Hide here"
            ]
        );
        let queued = afar::Task {
            reply: String::new(),
            ..task(State::Queued, false)
        };
        let away = Offer {
            up: false,
            ..offer(Some(&queued))
        };
        assert_eq!(
            labels(&own_tile("vps", &away, 1, hide())),
            ["- vps out of reach", "|", "2401 Hide here"]
        );
        // A session's tile keeps its own menu, the bot's lines under it.
        let base = vec![Item::action(1, "Show terminal")];
        assert_eq!(
            labels(&with_lines(base.clone(), &offer(None))),
            [
                "1 Show terminal",
                "|",
                "2460 Give the bot a task\u{2026}",
                "2461 Hold the bot"
            ]
        );
        assert_eq!(labels(&with_lines(base, &away)), ["1 Show terminal"]);
    }

    #[test]
    fn a_task_typed_as_a_line_and_notes_is_one_prompt() {
        assert_eq!(prompt_of(" Fix the login ", ""), "Fix the login");
        assert_eq!(
            prompt_of("Fix the login", "It loops.\nSee #12.\n"),
            "Fix the login\n\nIt loops.\nSee #12."
        );
        assert_eq!(prompt_of("", " only notes "), "only notes");
        assert_eq!(prompt_of(" ", "\n"), "");
    }

    #[test]
    fn a_tasks_page_says_how_it_stands_and_where_its_work_is() {
        let page = reply_page(&task(State::Done, false), "vps");
        assert!(page.starts_with("# Fix the login redirect\n\nDone on vps, sent by phone-1.\n"));
        assert!(page.contains("the branch `bot/fix-the-login-redirect`"));
        assert!(page.ends_with("---\n\nI fixed it.\n"));
        let home = afar::Task {
            kind: Delivery::Files,
            branch: String::new(),
            files: vec![horadric_core::bot::File {
                name: "dentists.md".into(),
                size: 2140,
            }],
            reply_cut: true,
            ..task(State::Failed, true)
        };
        let page = reply_page(&home, "vps");
        assert!(page.contains("Failed on vps"));
        assert!(page.contains("- dentists.md (2140 bytes)\n"));
        assert!(!page.contains("branch"));
        assert!(page.ends_with("[The reply is longer than this.]\n"));
        // Two tasks told the same keep pages of their own.
        let other = afar::Task {
            intent: "7f3a9d".into(),
            ..task(State::Done, false)
        };
        assert_ne!(page_name(&other), page_name(&task(State::Done, false)));
        assert!(page_name(&other).starts_with("fix-the-login-redirect-"));
        assert!(page_name(&other).ends_with(".md"));
    }

    #[test]
    fn the_command_line_is_told_where_the_work_goes() {
        assert_eq!(
            taken_line("vps", Delivery::Branch, "bot/fix-it"),
            "vps took it. Its work goes to the branch bot/fix-it."
        );
        assert!(taken_line("vps", Delivery::Files, "").contains("files"));
        assert_eq!(taken_line("vps", Delivery::None, ""), "vps took it.");
    }

    #[test]
    fn a_wish_from_the_inbox_waits_for_a_yes_unless_it_only_holds() {
        let task = Wish::Task {
            on: None,
            project: None,
            prompt: "x".repeat(300),
            model: None,
        };
        let say = Wish::Say {
            on: None,
            task: "7f3a9c".into(),
            text: "Also mail Acme".into(),
        };
        let stop = Wish::Stop {
            on: None,
            task: "7f3a9c".into(),
        };
        let free = Wish::Hold {
            on: None,
            hold: false,
        };
        let hold = Wish::Hold {
            on: None,
            hold: true,
        };
        for w in [&task, &say, &stop, &free] {
            assert!(asks_first(w), "{w:?}");
        }
        assert!(!asks_first(&hold));
        let text = asked_text(&task);
        assert!(text.starts_with("A program on this PC wants to give the bot a task: xxx"));
        assert!(text.contains(&format!("{}...", "x".repeat(200))));
        assert!(!text.contains(&"x".repeat(201)));
        assert!(text.ends_with("Send it?"));
        assert!(asked_text(&say).contains("Also mail Acme"));
    }
}
