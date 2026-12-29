//! The app's side of Town Portal: a phone, through the relay, pairs with a
//! one-time code, sees the sessions and projects, watches one's terminal
//! and types into it, starts, resumes, renames and ends sessions, copies
//! one's last reply, and is pushed when one starts waiting. What the
//! messages say is [`crate::portal`]; the connection is
//! [`crate::portal_link`].
//!
//! The protocol itself is served by `horadric_core::serving`'s
//! [`Server`], the same one a headless node runs; this file is the
//! transport (the relay, pairing, each phone's key) and [`Here`], the
//! Windows app as the [`Serve`] it answers through.
//!
//! Everything here runs on the UI thread, woken by the link's thread with
//! [`WM_HORADRIC_PORTAL`] and by [`PORTAL_TIMER`] while the link is up, so
//! a watched screen follows its output without a message per byte.
//! While a session is streamed raw (protocol v3's `attach`), the timer runs
//! faster, so what is typed elsewhere echoes back at once.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use horadric_core::asking::{self, Answer, Asks, LetIn, Step};
use horadric_core::mesh;
use horadric_core::phoning::{self, Keyed, Keys};
use horadric_core::portal::{b64url, unb64url, Config, Kind, Paired};
use horadric_core::said::Signer;
use horadric_core::serving::{answers, Hireling, Job, Out, Running, Serve, Server};
use horadric_core::webpush;
use horadric_core::{Phase, Session};
use serde_json::{json, Value};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, PostMessageW, SetTimer};

use super::hireling::phone;
use super::{unix_now, App, PORTAL_TIMER, WM_HORADRIC_PORTAL};
use crate::brothers;
use crate::console::GridSize;
use crate::portal::{self, Sender};
use crate::portal_ask;
use crate::portal_crypto;
use crate::portal_link::{Incoming, Link};
use crate::portal_pair::pc_name;
use crate::portal_push::{self, Subs};
use crate::project::{folder_key, project_key, project_name};
use crate::quests::Runner as _;
use crate::sharing;
use crate::town;

/// How often `portal.json` is read, so `horadric portal` takes hold soon.
const CHECK_EVERY: Duration = Duration::from_secs(2);

/// How often a watched screen is looked at: at most 4 sends a second.
const PUSH_MS: u32 = 250;
/// How often raw streams are looked at, while there are any: often enough
/// that a key typed elsewhere echoes as if typed here.
const STREAM_MS: u32 = 20;
/// How stale a phone's "last seen" may get before a hello writes it, in
/// seconds, so reconnects do not write `portal.json` every time.
const SEEN_EVERY: u64 = 3600;

/// A link to the relay and the phones on it.
pub(super) struct Portal {
    /// The config as last read. Phones and the ticket follow the file;
    /// a new relay or secret starts a new link.
    config: Config,
    link: Link,
    rx: Receiver<Incoming>,
    /// Which paired phone each channel is and its key, once a frame opened
    /// with it. Until then the channel is nobody, and nothing is sent to it.
    phones: HashMap<u32, Option<(String, [u8; 32])>>,
    /// Whether the link to the relay is up now.
    relay_up: bool,
    /// Where `portal.json` and `portal-push.json` live.
    dir: PathBuf,
    /// Whether the timer runs at [`STREAM_MS`].
    fast: bool,
    /// What every connection asked and was sent.
    server: Server,
    /// The channels that are linked brothers rather than phones, with
    /// the brother's id. Their frames are sealed by [`brothers`].
    brothers: HashMap<u32, String>,
    /// The projects whose lore is shared, by repository, as the last
    /// brother hello found them.
    lore: sharing::Lores,
    /// The keys derived for phones the signed word vouches for.
    keys: Keys,
    /// The phones the signed word serves, whoever paired them, each with
    /// the key this PC shares with it.
    served: Vec<Keyed>,
    /// The `brothers` message each channel of a phone with a key pair was
    /// sent last, by fingerprint, so it hears the list again only when it
    /// changed.
    told: HashMap<u32, u64>,
    /// The channels phones signed in as this PC's human ask on (pairing
    /// v4), whose frames are plain and never a paired phone's.
    asks: Asks,
    /// Whether phones are offered this PC's screen: switched on, and
    /// capture works. Read with the config, every [`CHECK_EVERY`].
    display: bool,
    /// The screen streaming to the phone that watches it.
    cast: Option<crate::screencast::Cast>,
}

/// What this PC tells its brothers it is doing, as Windows says: one of
/// [`STATES`], set from the app's window by [`App::portal_power`].
static POWER: AtomicU8 = AtomicU8::new(0);
const STATES: [&str; 3] = ["awake", "sleeping", "leaving"];

/// What this PC knows of its brothers' own push, by brother key: which
/// push for themselves, so it does not push for them too, and which bots
/// it gives its VAPID pair, with the public half last sent each. Kept
/// apart from the portal, which is absent while it is off: the links it
/// was heard on outlast that.
struct Pushing {
    itself: BTreeSet<String>,
    keyed: BTreeMap<String, String>,
}

static PUSHING: Mutex<Pushing> = Mutex::new(Pushing {
    itself: BTreeSet::new(),
    keyed: BTreeMap::new(),
});

fn pushing() -> MutexGuard<'static, Pushing> {
    PUSHING.lock().unwrap_or_else(|e| e.into_inner())
}

/// When `portal.json` was last read. Kept apart from the portal, which is
/// absent while it is off.
#[derive(Default)]
pub(super) struct Checked(Option<Instant>);

/// The Windows app as the machine a [`Server`] serves from, while the
/// server is taken out of the portal to answer.
struct Here<'a>(&'a mut App);

impl App {
    /// Reads `portal.json` now and then, and starts or stops the link to
    /// match. Called every tick.
    pub(super) fn portal_check(&mut self) {
        if self
            .portal_checked
            .0
            .is_some_and(|at| at.elapsed() < CHECK_EVERY)
        {
            return;
        }
        self.portal_checked.0 = Some(Instant::now());
        let Some(dir) = horadric_hooks::state_dir() else {
            return;
        };
        let Some(mut config) = Config::load(&dir).filter(|c| c.enabled) else {
            self.portal_stop();
            return;
        };
        portal_push::ensure_vapid(&mut config, &dir);
        let now = unix_now();
        let expired = config.drop_expired_ticket(now);
        let stale = config.forget_stale(now);
        if !stale.is_empty() | expired {
            let _ = config.save(&dir);
        }
        // A phone with a key pair not seen for so long is forgotten by
        // word, so the brothers that serve it stop too.
        forget_by_word(&dir, &config, &stale, now);
        let display = crate::portal_pair::phones_see_screen(&dir) && crate::screencast::works();
        if let Some(p) = self.portal.as_mut() {
            if p.config.relay == config.relay && p.config.secret == config.secret {
                p.display = display;
                p.config = config;
                p.look_at_word();
                p.unpair_forgotten();
                for (_, token) in p.asks.expire(now) {
                    if let Some(token) = token {
                        portal_ask::withdraw(token)
                    }
                }
                self.portal_tell_brothers();
                self.portal_give_keys();
                return;
            }
        }
        self.portal_stop();
        let (tx, rx) = mpsc::channel();
        let notify = self.notify.0 as isize;
        let wake = Box::new(move || unsafe {
            let _ = PostMessageW(
                Some(HWND(notify as *mut _)),
                WM_HORADRIC_PORTAL,
                WPARAM(0),
                LPARAM(0),
            );
        });
        let link = Link::start(&config.relay, &config.secret, tx, wake);
        self.portal = Some(Portal {
            config,
            link,
            rx,
            phones: HashMap::new(),
            relay_up: false,
            dir,
            fast: false,
            server: Server::default(),
            brothers: HashMap::new(),
            lore: sharing::Lores::default(),
            keys: Keys::default(),
            served: Vec::new(),
            told: HashMap::new(),
            asks: Asks::tokens_from(micros(SystemTime::now())),
            display,
            cast: None,
        });
        if let Some(p) = self.portal.as_mut() {
            p.look_at_word();
        }
        brothers::on_requests(Box::new(move || unsafe {
            let _ = PostMessageW(
                Some(HWND(notify as *mut _)),
                WM_HORADRIC_PORTAL,
                WPARAM(0),
                LPARAM(0),
            );
        }));
        unsafe {
            SetTimer(Some(self.notify), PORTAL_TIMER, PUSH_MS, None);
        }
    }

    fn portal_stop(&mut self) {
        if let Some(mut p) = self.portal.take() {
            p.asks.clear().into_iter().for_each(portal_ask::withdraw);
            p.server.release(&mut Here(self));
            unsafe {
                let _ = KillTimer(Some(self.notify), PORTAL_TIMER);
            }
        }
    }

    /// Takes what the link heard, then sends what changed.
    pub(super) fn portal_drain(&mut self) {
        let notify = self.notify.0 as isize;
        let Some(p) = self.portal.as_mut() else {
            return;
        };
        let heard: Vec<Incoming> = p.rx.try_iter().collect();
        let mut pairs = Vec::new();
        let now = unix_now();
        for incoming in heard {
            match incoming {
                Incoming::Open(ch) => {
                    if let Some(a) = p.asks.close(ch) {
                        portal_ask::withdraw(a)
                    }
                    p.phones.insert(ch, None);
                    p.server.open(ch);
                }
                Incoming::Close(ch) => {
                    if let Some(a) = p.asks.close(ch) {
                        portal_ask::withdraw(a)
                    }
                    p.phones.remove(&ch);
                    p.told.remove(&ch);
                    p.server.close(ch);
                }
                Incoming::Connected(up) => {
                    p.relay_up = up;
                    if !up {
                        p.asks.clear().into_iter().for_each(portal_ask::withdraw);
                        p.phones.clear();
                        p.told.clear();
                        p.brothers.clear();
                        p.server.clear();
                    }
                }
                Incoming::Ask(ch, email) => p.ask_opened(ch, &email, now),
                Incoming::Sealed(ch, plain) if p.asks.is_ask(ch) => p.heard_ask(ch, &plain, notify),
                Incoming::Sealed(ch, sealed) => heard_from(p, ch, &sealed, now, &mut pairs),
            }
        }
        for (ch, token, yes) in portal_ask::take() {
            p.answered(ch, token, yes, now);
        }
        for (ch, name, key, public) in pairs {
            p.pair(ch, &name, key, &public, now);
        }
        for ch in brothers::take_downs() {
            if let Some(brother) = p.brothers.remove(&ch) {
                p.server.close(ch);
                if std::env::var_os("HORADRIC_DEBUG").is_some() {
                    eprintln!("portal: {brother}'s channel {ch} closed, served no more");
                }
            }
        }
        for (ch, brother, msg) in brothers::take_requests() {
            p.heard_brother(ch, &brother, msg);
        }
        self.portal_serve(|server, here| server.answer(here, now));
        self.portal_tell_brothers();
    }

    /// Sends each greeted phone with a key pair the `brothers` list, when
    /// it has not heard this one yet: at its hello, and whenever a brother
    /// comes, goes, falls asleep or wakes.
    fn portal_tell_brothers(&mut self) {
        let Some(p) = self.portal.as_ref() else {
            return;
        };
        let chans: Vec<u32> = p
            .phones
            .iter()
            .filter_map(|(ch, who)| {
                let (id, _) = who.as_ref()?;
                (p.keyed_phone(id) && p.server.greeted_on(*ch)).then_some(*ch)
            })
            .collect();
        if chans.is_empty() {
            return;
        }
        let me = p.me();
        let roster = p.roster().unwrap_or_default();
        let sees = brothers::sees();
        let state = |id: &str| -> &'static str {
            if !sees.iter().any(|s| s == id) {
                "away"
            } else if self.far_asleep(id) {
                "asleep"
            } else {
                "live"
            }
        };
        let msg = if roster.brothers.iter().any(|b| b.id == me) {
            phoning::brothers_message(&roster, &me, state, |b| {
                Some(rgb(crate::theme::accent(&format!("brother {}", b.name))))
            })
        } else {
            // Before this PC joined any brother: itself alone.
            json!({"t": "brothers", "list": [{
                "id": me, "name": pc_name(), "key": p.public_key(), "state": "live",
            }]})
        };
        let print = horadric_core::portal::fingerprint(&msg);
        let Some(p) = self.portal.as_mut() else {
            return;
        };
        for ch in chans {
            if p.told.insert(ch, print) != Some(print) {
                p.send(ch, &msg);
            }
        }
    }

    /// Called by the timer: the raw streams every time, the rest at most
    /// every [`PUSH_MS`].
    pub(super) fn portal_push(&mut self) {
        self.portal_serve(|server, here| server.tick(here));
    }

    /// Tells the brothers at once what Windows is about to do, as it does
    /// it: "sleeping" before a suspend, "leaving" before a shutdown,
    /// "awake" after.
    pub(super) fn portal_power(&mut self, state: &str) {
        let i = STATES.iter().position(|s| *s == state).unwrap_or(0);
        if POWER.swap(i as u8, Ordering::Relaxed) as usize != i {
            self.portal_drain();
        }
    }

    /// A brother's hello or `pushes`, as this PC's client of it heard it
    /// (see `webpush::heard_pushes`), `sealed` when the link is the
    /// relay's: whether it pushes for itself, and at a hello whether it is
    /// a bot to give this PC's VAPID pair, so its pushes reach the phone's
    /// one subscription with the PC off.
    pub(super) fn portal_brother_said(&mut self, key: &str, sealed: bool, msg: &Value) {
        let Some(itself) = webpush::heard_pushes(msg) else {
            return;
        };
        {
            let mut p = pushing();
            if itself {
                p.itself.insert(key.to_string());
            } else {
                p.itself.remove(key);
            }
            if msg["t"] == "hello" {
                let own = horadric_hooks::state_dir().is_some_and(|d| {
                    horadric_core::team::Team::load(&d).kin(key) == horadric_core::team::Kin::Own
                });
                // Sent again on every hello: the bot may have lost it.
                if webpush::gives_key(msg, sealed, own) {
                    p.keyed.insert(key.to_string(), String::new());
                } else {
                    p.keyed.remove(key);
                }
            }
        }
        self.portal_give_keys();
    }

    /// Sends the bots this PC gives its push key the key they lack: once
    /// per link, and again when the key is made anew.
    fn portal_give_keys(&mut self) {
        let Some(p) = self.portal.as_ref() else {
            return;
        };
        let (public, d) = (p.config.vapid_pub.clone(), p.config.vapid_d.clone());
        if public.is_empty() || d.is_empty() {
            return;
        }
        let due: Vec<String> = pushing()
            .keyed
            .iter_mut()
            .filter(|(_, sent)| **sent != public)
            .map(|(key, sent)| {
                sent.clone_from(&public);
                key.clone()
            })
            .collect();
        for key in due {
            self.far_send(&key, webpush::push_key_message(&public, &d));
        }
    }

    /// Each tile project this PC shares lore for and what it holds of it,
    /// for its client of a brother to say, as the serving side does.
    pub(super) fn portal_lore(&mut self) -> Vec<(Value, Value)> {
        if self.portal.is_none() {
            return Vec::new();
        }
        Here(self).lore_projects()
    }

    /// Takes in entries a brother sent this PC's client, a teammate's as
    /// only a teammate's are.
    pub(super) fn portal_lore_take(&mut self, project: &Value, b64: &str, team: bool) {
        if self.portal.is_some() {
            if team {
                Here(self).lore_import_team(project, b64);
            } else {
                Here(self).lore_import(project, b64);
            }
        }
    }

    /// [`App::portal_lore`] of only the projects switched on for
    /// teammates, for its client of a teammate's machine to say.
    pub(super) fn portal_lore_team(&mut self) -> Vec<(Value, Value)> {
        if self.portal.is_none() {
            return Vec::new();
        }
        Here(self).lore_projects();
        match (team_now(), self.portal.as_ref()) {
            (Some(team), Some(p)) => p.lore.told_team(|key| team.shares(key)),
            _ => Vec::new(),
        }
    }

    /// Runs the server with the app to answer through, then sends what it
    /// says and paces the timer to whether anything streams raw.
    fn portal_serve(&mut self, f: impl FnOnce(&mut Server, &mut Here) -> Out) {
        let Some(p) = self.portal.as_mut() else {
            return;
        };
        let mut server = std::mem::take(&mut p.server);
        let out = f(&mut server, &mut Here(self));
        let Some(p) = self.portal.as_mut() else {
            return;
        };
        p.server = server;
        for ch in p.deliver(out) {
            p.brothers.remove(&ch);
            p.server.close(ch);
        }
        let streaming = p.server.streaming();
        if streaming != p.fast {
            p.fast = streaming;
            let ms = if streaming { STREAM_MS } else { PUSH_MS };
            unsafe {
                SetTimer(Some(self.notify), PORTAL_TIMER, ms, None);
            }
        }
    }

    /// The sessions message, from the registry. A session with no live
    /// host is paused, whatever its phase says.
    fn portal_sessions(&self) -> Value {
        let list: Vec<Value> = self
            .shared
            .registry
            .lock()
            .map(|r| {
                r.all()
                    .filter(|s| portal::served(s))
                    .map(|s| {
                        let paused = self.paused.contains_key(&s.id);
                        let s = self.folio_asking(s);
                        let key = project_key(&s);
                        let mut entry = portal::session_entry(&s, &project_name(&key), paused);
                        entry["accent"] = json!(hex(crate::theme::accent(&key)));
                        if self.folios.contains_key(&s.id) {
                            entry["folio"] = json!(true);
                        }
                        entry
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut message = json!({"t": "sessions", "list": list});
        // The usage window's own rows, so the phone shows the budget the
        // desktop does, a town login's limits too. With the sessions, not
        // a message of their own: phones are sent this list as it changes.
        let rows = town::limit_rows(self.usage_of().as_ref());
        if !rows.is_empty() {
            message["limits"] = horadric_core::portal::limits_entry(&rows, unix_now());
        }
        self.handing_takeable(&mut message);
        self.portal_claude(&mut message);
        message
    }

    /// Which Claude account is logged in and the model new sessions start
    /// on, with the sessions, so a phone sees a switch made anywhere.
    fn portal_claude(&self, message: &mut Value) {
        let switching = (self.login.switch.as_ref()).map(|s| (s.to.as_str(), s.running.len()));
        let account = horadric_core::portal::account_entry(
            &self.accounts,
            self.login.account.as_deref(),
            switching,
        );
        if !account.is_null() {
            message["account"] = account;
        }
        let env = std::env::var("ANTHROPIC_MODEL").ok();
        let chosen = self.shared.defaults().model;
        message["model"] = horadric_core::portal::model_entry(
            chosen.as_deref(),
            env.as_deref(),
            crate::accounts::settings_model().as_deref(),
            crate::model_list::StartsOn::now().local().as_deref(),
        );
    }

    /// The projects message: the tiles' projects, in their order.
    /// The folder of a tile project of this PC's, as `projects` spelled
    /// it: a brother reads the files of those and of nothing else.
    fn portal_project_dir(&self, project: &str) -> Option<PathBuf> {
        self.clusters
            .iter()
            .filter(|c| horadric_core::afar::split_key(&c.key).is_none() && !town::is(&c.key))
            .filter_map(|c| self.project_dir(&c.key))
            .find(|dir| dir.to_string_lossy() == project)
    }

    fn portal_projects(&self) -> Value {
        let mut accents = Vec::new();
        let projects: Vec<(String, String)> = self
            .clusters
            .iter()
            .filter_map(|c| {
                let dir = self.project_dir(&c.key)?;
                accents.push(hex(crate::theme::accent(&c.key)));
                Some((dir.to_string_lossy().into_owned(), project_name(&c.key)))
            })
            .collect();
        let mut message = portal::projects_message(&projects);
        if let Some(list) = message["list"].as_array_mut() {
            for (entry, accent) in list.iter_mut().zip(accents) {
                entry["accent"] = json!(accent);
            }
        }
        message
    }

    /// What a push about session `id` says, as JSON, with `waiting`
    /// sessions waiting in all. Empty when the session is gone, which
    /// pushes as older PCs did. None for a brother's session no phone
    /// could open (see `webpush::target`), which is not pushed at all.
    fn portal_push_payload(&self, id: &str, waiting: usize) -> Option<Vec<u8>> {
        let p = self.portal.as_ref()?;
        let me = p.me();
        // Read at each push, which is rare, rather than at each look at
        // who waits, which is every tick.
        let known = p
            .roster()
            .filter(|r| r.brothers.iter().any(|b| b.id == me))
            .map(|r| horadric_core::phoning::members(&r))
            .unwrap_or_default();
        let name = pc_name();
        let r = self.shared.registry.lock().ok()?;
        let Some(s) = r.all().find(|s| s.id == id) else {
            return Some(Vec::new());
        };
        let s = self.folio_asking(s);
        let to = webpush::target(&s, &me, &name, &known)?;
        let project = match &s.brother {
            Some(b) => b.project.clone(),
            None => project_name(&project_key(&s)),
        };
        Some(
            webpush::payload(&to, &s, &project, waiting)
                .to_string()
                .into_bytes(),
        )
    }

    /// The quests message: each tile project's log, and what Warriv does
    /// there.
    fn portal_quests(&self) -> Value {
        let boards = self.shared.boards.borrow();
        let lines = self.shared.warriv_line.borrow();
        let projects: Vec<(String, String, String)> = self
            .clusters
            .iter()
            .filter_map(|c| {
                let dir = self.project_dir(&c.key)?;
                Some((
                    c.key.clone(),
                    dir.to_string_lossy().into_owned(),
                    project_name(&c.key),
                ))
            })
            .collect();
        let logs: Vec<portal::QuestLog> = projects
            .iter()
            .map(|(key, path, name)| portal::QuestLog {
                path,
                name,
                board: boards.get(key),
                drives: self.drives.contains_key(key),
                warriv_line: lines.get(key).map(|(words, _)| words.as_str()),
            })
            .collect();
        portal::quests_message(&logs, unix_now())
    }

    /// Adds a quest to the end of a tile project's log, as the quests
    /// tile's plus does. Answers the title as written.
    fn portal_quest_add(
        &mut self,
        project: &str,
        title: &str,
        notes: &str,
    ) -> Result<String, String> {
        let title = portal::new_quest(title, notes).map_err(str::to_string)?;
        let key = folder_key(project);
        if !self.clusters.iter().any(|c| c.key == key) {
            return Err(format!("{project} is not one of the PC's projects."));
        }
        self.add_task(&key, &title, notes);
        Ok(title)
    }

    /// A Folio's pane, when `id` is one. A hireling's read only Folio is
    /// in `watches`, never here.
    fn served_folio(&self, id: &str) -> Option<&Arc<crate::console::Console>> {
        self.folios.get(id)
    }

    /// `s` with the ask its Folio waits on, which headless never posts as
    /// a hook, so a phone's card and a push answer it as a terminal's.
    fn folio_asking<'a>(&self, s: &'a Session) -> std::borrow::Cow<'a, Session> {
        let asks = s.phase.asks() && self.served_folio(&s.id).is_some();
        match asks
            .then(|| crate::folio::afar::ask(&s.id, s.since))
            .flatten()
        {
            Some(ask) => {
                let mut s = s.clone();
                s.ask = Some(ask);
                std::borrow::Cow::Owned(s)
            }
            None => std::borrow::Cow::Borrowed(s),
        }
    }

    /// A session's last reply: what its last Stop hook said, or, when this
    /// UI did not hear that one (it started since), the transcript's.
    fn portal_reply(&self, id: &str) -> Option<String> {
        let (heard, cwd, claude) = {
            let r = self.shared.registry.lock().ok()?;
            let s = r.get(id).filter(|s| portal::served(s))?;
            let claude = s.claude_session_id.clone().filter(|_| !s.shell);
            (s.last_turn.clone(), s.cwd.clone(), claude)
        };
        heard.or_else(|| horadric_hooks::transcript::last_reply(&cwd, &claude?))
    }

    /// The ids of the sessions waiting for the human now, a reachable
    /// brother's too, since the phone's one push subscription is held by
    /// one PC, which pushes for every brother it shows, but for one that
    /// pushes for itself (a bot with this PC's key, `webpush::pushed_here`).
    fn portal_waiting(&self) -> HashSet<String> {
        let itself = pushing().itself.clone();
        self.shared
            .registry
            .lock()
            .map(|r| {
                r.all()
                    .filter(|s| webpush::pushed_here(s, |id| itself.contains(id)))
                    .filter(|s| matches!(s.phase, Phase::Waiting(_)))
                    .map(|s| s.id.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Starts a session in one of the tiles' projects, as their "new
    /// session" does, or in a folder the folders message offers. Only
    /// those: a phone does not get to pick any folder on the PC.
    fn portal_start(&mut self, project: &str) -> Result<String, String> {
        let key = folder_key(project);
        if self.clusters.iter().any(|c| c.key == key) {
            let dir = self
                .project_dir(&key)
                .ok_or_else(|| format!("{project} is not there any more."))?;
            trust_for_phone(&dir);
            return self.start_claude(dir);
        }
        let offered = self
            .portal_folders()
            .into_iter()
            .flat_map(|(_, list)| list)
            .any(|f| folder_key(&f.path) == key);
        if !offered {
            return Err(format!("{project} is not one of the PC's projects."));
        }
        let dir = PathBuf::from(project);
        trust_for_phone(&dir);
        self.start_claude(dir)
    }

    /// The folders projects live in, each with its subfolders: the
    /// parents of the tiles' projects, the recent ones and every session's.
    fn portal_folders(&self) -> Vec<(String, Vec<portal::Folder>)> {
        let mut projects: Vec<String> = self
            .clusters
            .iter()
            .filter_map(|c| self.project_dir(&c.key))
            .map(|d| d.to_string_lossy().into_owned())
            .collect();
        projects.extend(self.recent.iter().cloned());
        if let Ok(r) = self.shared.registry.lock() {
            projects.extend(
                r.all()
                    .filter(|s| portal::served(s))
                    .filter(|s| !s.cwd.is_empty())
                    .map(|s| s.cwd.clone()),
            );
        }
        // Scratch folders and app data are not where the human keeps projects.
        let mut skip = vec![std::env::temp_dir().to_string_lossy().into_owned()];
        skip.extend(
            ["APPDATA", "LOCALAPPDATA"]
                .iter()
                .filter_map(|v| std::env::var(v).ok()),
        );
        portal::roots(&projects, &skip)
            .into_iter()
            .map(|root| {
                let list = subfolders(Path::new(&root));
                (root, list)
            })
            .collect()
    }

    /// Saves a photo the phone sent for a session under the data dir's
    /// `portal-attach\<session>`, clearing out week old ones first, and
    /// answers where it went for the phone to put in its message.
    fn portal_attach(&self, id: &str, name: &str, data: &str, now: u64) -> Result<String, String> {
        let known = self
            .shared
            .registry
            .lock()
            .map(|r| r.all().filter(|s| portal::served(s)).any(|s| s.id == id))
            .unwrap_or(false);
        let folder = portal::attach_folder(id).filter(|_| known);
        let (Some(folder), Some(p)) = (folder, &self.portal) else {
            return Err("That session is not on the PC.".to_string());
        };
        let bytes = unb64url(data).ok_or("The photo did not arrive whole.")?;
        let root = p.dir.join("portal-attach");
        sweep_attachments(&root, now);
        let dir = root.join(folder);
        let path = dir.join(portal::attach_file_name(name, now));
        std::fs::create_dir_all(&dir)
            .and_then(|_| std::fs::write(&path, bytes))
            .map_err(|e| format!("The PC could not save the photo: {e}"))?;
        Ok(path.to_string_lossy().into_owned())
    }

    /// Makes a new project folder in one of the roots, with git, and
    /// starts a session in it. Answers the project's path and the session.
    fn portal_create(&mut self, root: &str, name: &str) -> Result<(String, String), String> {
        if let Some(why) = portal::bad_project_name(name) {
            return Err(why.to_string());
        }
        let key = folder_key(root);
        let roots = self.portal_folders();
        let Some((root, _)) = roots.iter().find(|(r, _)| folder_key(r) == key) else {
            return Err(format!("{root} is not a folder the PC's projects live in."));
        };
        let dir = Path::new(root).join(name);
        if dir.exists() {
            return Err(format!("{name} is there already."));
        }
        std::fs::create_dir(&dir).map_err(|e| format!("Could not make {name}: {e}"))?;
        git_init(&dir);
        trust_for_phone(&dir);
        let project = dir.to_string_lossy().into_owned();
        let id = self.start_claude(dir)?;
        Ok((project, id))
    }
}

impl Portal {
    /// What the portal's key in the stage shows: whether the relay is
    /// connected, and how many paired phones said hello on it.
    pub(super) fn look(&self) -> (bool, usize) {
        let phones = self
            .phones
            .iter()
            .filter(|(ch, who)| who.is_some() && self.server.greeted_on(**ch))
            .count();
        (self.relay_up, phones)
    }

    /// Seals `msg` with the key of the phone or brother on `ch` and sends
    /// it. A channel no key has opened yet gets nothing. False when it is
    /// a brother's whose link is gone.
    fn send(&self, ch: u32, msg: &Value) -> bool {
        if self.brothers.contains_key(&ch) {
            return brothers::reply(ch, msg);
        }
        if let Some(Some((_, key))) = self.phones.get(&ch) {
            self.link.send(ch, key, msg);
        }
        true
    }

    /// Sends what the server said: its messages now, and each job's
    /// answer from a thread of its own, since git can take a while in a
    /// big tree. Answers the brother channels found gone, which hear of
    /// their link going down only this way.
    fn deliver(&self, out: Out) -> Vec<u32> {
        let mut gone: Vec<u32> = Vec::new();
        for (ch, msg) in &out.msgs {
            if !gone.contains(ch) && !self.send(*ch, msg) {
                gone.push(*ch);
            }
        }
        for (ch, job) in out.later {
            if self.brothers.contains_key(&ch) {
                std::thread::spawn(move || {
                    for msg in answers(job()) {
                        brothers::reply(ch, &msg);
                    }
                });
                continue;
            }
            let Some(Some((_, key))) = self.phones.get(&ch) else {
                continue;
            };
            let key = *key;
            let outbox = self.link.outbox();
            std::thread::spawn(move || {
                for msg in answers(job()) {
                    outbox.send(ch, &key, &msg);
                }
            });
        }
        gone
    }

    /// Takes one request from a linked brother, opened and checked by
    /// [`brothers`]: served as a v3 client of kind brother, whatever its
    /// hello said, since only a brother's key opens that channel.
    fn heard_brother(&mut self, ch: u32, brother: &str, mut msg: Value) {
        if self.brothers.get(&ch).map(String::as_str) != Some(brother) {
            self.brothers.insert(ch, brother.to_string());
            self.server.open(ch);
        }
        if msg["t"] == "hello" {
            msg["kind"] = json!("brother");
        }
        let now = micros(SystemTime::now());
        for reply in self.server.heard(ch, brother, &msg, now, fresh_s) {
            brothers::reply(ch, &reply);
        }
    }

    /// The roster this PC serves its brothers: from the brothers it
    /// joined, None before it joined any.
    fn roster(&self) -> Option<horadric_core::brotherhood::Roster> {
        let me = horadric_core::portal::id(&self.config.secret);
        let sees = crate::brothers::sees();
        horadric_core::rostering::served(&self.dir, &me, &pc_name(), &crate::brothers::Cng, &sees)
    }

    /// This PC's relay id.
    fn me(&self) -> String {
        horadric_core::portal::id(&self.config.secret)
    }

    /// This PC's signer, None before it has a key pair: it pairs phones
    /// the old way then, with a key it makes.
    fn signer<'a>(&self, me: &'a str) -> Option<Signer<'a>> {
        Signer::of(&self.dir, me, &brothers::Cng)
    }

    /// This PC's public key, b64url, empty before it has a key pair.
    fn public_key(&self) -> String {
        let me = self.me();
        self.signer(&me).map(|s| s.key()).unwrap_or_default()
    }

    /// Whether phone `id` has a key pair, so it hears of the brothers.
    fn keyed_phone(&self, id: &str) -> bool {
        self.config
            .phones
            .iter()
            .any(|p| p.id == id && !p.public.is_empty())
            || self.served.iter().any(|p| p.id == id)
    }

    /// Reads the signed word for the phones it serves, and drops a phone
    /// paired here that a forget signed anywhere took out.
    fn look_at_word(&mut self) {
        let me = self.me();
        let held = mesh::load_held(&self.dir);
        let served = match self.signer(&me) {
            Some(s) => self.keys.served(&held, &me, &s.private, &brothers::Cng),
            None => Vec::new(),
        };
        self.served = served;
        let forgotten = phoning::forgotten(&held);
        let gone: Vec<String> = self
            .config
            .phones
            .iter()
            .filter(|p| {
                !p.public.is_empty()
                    && forgotten.contains(&p.public)
                    && !self.served.iter().any(|s| s.public == p.public)
            })
            .map(|p| p.id.clone())
            .collect();
        if gone.is_empty() {
            return;
        }
        let mut fresh = Config::load(&self.dir).unwrap_or_else(|| self.config.clone());
        fresh.phones.retain(|p| !gone.contains(&p.id));
        let _ = fresh.save(&self.dir);
        self.config = fresh;
    }

    /// Cuts off every connection from a phone neither paired here nor
    /// served by the signed word, telling it why with the key it had, so
    /// a forgotten phone stops at once rather than at its next reconnect.
    fn unpair_forgotten(&mut self) {
        for (&ch, who) in self.phones.iter_mut() {
            let Some((id, key)) = who else {
                continue;
            };
            let paired = self.config.phones.iter().any(|p| &p.id == id);
            if paired || self.served.iter().any(|p| &p.id == id) {
                continue;
            }
            self.link.send(ch, key, &json!({"t": "unpaired"}));
            *who = None;
            self.told.remove(&ch);
            self.server.open(ch);
        }
    }

    /// A phone paired the old way asks to see every brother: its public
    /// key is vouched for as if it had just paired, and from the answer on
    /// this PC seals with the key derived from it. The answer goes under
    /// the old key, which stays good.
    fn upgrade(&mut self, ch: u32, id: &str, public: &str, now: u64) {
        let me = self.me();
        let Some(signer) = self.signer(&me) else {
            return;
        };
        let Some(key) = phoning::derive(&signer.private, public, id, &me, &brothers::Cng) else {
            self.send(ch, &json!({"t": "error", "text": "That key is no key."}));
            return;
        };
        let mut config = Config::load(&self.dir).unwrap_or_else(|| self.config.clone());
        let name = match config.phones.iter().find(|p| p.id == id) {
            Some(p) => p.name.clone(),
            None => return,
        };
        if !config.upgrade(id, public, &key) || config.save(&self.dir).is_err() {
            return;
        }
        self.config = config;
        mesh::vouch(&self.dir, Some(&signer), id, public, &name, now);
        let answer = phoning::paired_message("upgraded", id, &me, &signer.private);
        self.send(ch, &answer);
        if let Some(Some((_, k))) = self.phones.get_mut(&ch) {
            *k = key;
        }
        self.look_at_word();
    }

    /// The phone asked to be forgotten: by signed word when it has a key
    /// pair, so every brother drops it, and here at once.
    fn forgotten_by_phone(&mut self, ch: u32, id: &str, now: u64) {
        let public = self
            .config
            .phones
            .iter()
            .map(|p| (&p.id, &p.public))
            .chain(self.served.iter().map(|p| (&p.id, &p.public)))
            .find(|(i, k)| *i == id && !k.is_empty())
            .map(|(_, k)| k.clone());
        if let Some(public) = public {
            let me = self.me();
            mesh::forget(&self.dir, self.signer(&me).as_ref(), id, &public, now);
        }
        let mut config = Config::load(&self.dir).unwrap_or_else(|| self.config.clone());
        let before = config.phones.len();
        config.phones.retain(|p| p.id != id);
        if config.phones.len() != before {
            let _ = config.save(&self.dir);
        }
        self.config = config;
        self.look_at_word();
        self.unpair_forgotten();
        // Still served by a vouch whose forget did not take (no key pair
        // to sign with): cut off on this channel all the same.
        if let Some(Some((_, key))) = self.phones.get(&ch) {
            self.link.send(ch, key, &json!({"t": "unpaired"}));
            self.phones.insert(ch, None);
            self.told.remove(&ch);
            self.server.open(ch);
        }
    }

    /// The relay opened `ch` as an ask from a phone signed in as `email`.
    fn ask_opened(&mut self, ch: u32, email: &str, now: u64) {
        let (held, old) = self.asks.open(ch, email, now);
        if let Some(old) = old {
            portal_ask::withdraw(old)
        }
        if !held {
            self.refuse(ch);
        }
    }

    /// Refuses the ask on `ch` and closes its channel.
    fn refuse(&self, ch: u32) {
        self.link.plain(ch, &json!({"t": "refused"}));
        self.link.text(&json!({"close": ch}));
    }

    /// One plain frame on ask channel `ch`. A PC with no key pair makes
    /// one when the phone's `ask` comes, as it would to join a brother.
    fn heard_ask(&mut self, ch: u32, frame: &[u8], notify: isize) {
        let (dir, me) = (self.dir.clone(), self.me());
        let own = || {
            if Signer::of(&dir, &me, &brothers::Cng).is_none() {
                brothers::identity();
            }
            let s = Signer::of(&dir, &me, &brothers::Cng)?;
            Some(asking::Me {
                id: me.clone(),
                name: pc_name(),
                private: s.private,
            })
        };
        match self.asks.heard(ch, frame, &brothers::Cng, own) {
            Step::Nothing => {}
            Step::Send(msg) => self.link.plain(ch, &msg),
            Step::Refuse => self.refuse(ch),
            Step::Ask(q) => {
                let wake = Box::new(move || unsafe {
                    let _ = PostMessageW(
                        Some(HWND(notify as *mut _)),
                        WM_HORADRIC_PORTAL,
                        WPARAM(0),
                        LPARAM(0),
                    );
                });
                portal_ask::ask(ch, q.token, q.text, wake);
            }
            Step::Dropped(token) => {
                if let Some(token) = token {
                    portal_ask::withdraw(token)
                }
            }
        }
    }

    /// The human answered the box `token` of the ask on `ch`.
    fn answered(&mut self, ch: u32, token: u64, yes: bool, now: u64) {
        match self.asks.answer(ch, token, yes) {
            None => {}
            Some(Answer::No) => self.link.plain(ch, &json!({"t": "refused"})),
            Some(Answer::Yes(l)) => self.let_in(ch, &l, now),
        }
    }

    /// Pairs the phone its human let in on ask channel `ch` as a v3
    /// pairing does, and tells it so sealed with the ask key, which only
    /// the phone that showed the same code has. One that cannot be paired
    /// hears it was refused, rather than wait for an answer that never
    /// comes.
    fn let_in(&mut self, ch: u32, l: &LetIn, now: u64) {
        let me = self.me();
        let Some(signer) = self.signer(&me) else {
            self.link.plain(ch, &json!({"t": "refused"}));
            return;
        };
        // Read again: `horadric portal` may have written since the last look.
        let mut config = Config::load(&self.dir).unwrap_or_else(|| self.config.clone());
        let mut random = [0u8; 40];
        portal_crypto::random(&mut random);
        let paired = config.let_in(&l.name, &random, now, &l.public, |id| {
            phoning::derive(&signer.private, &l.public, id, &me, &brothers::Cng)
        });
        let phone = match paired {
            Paired::New(phone) if config.save(&self.dir).is_ok() => phone,
            _ => {
                self.link.plain(ch, &json!({"t": "refused"}));
                return;
            }
        };
        self.config = config;
        mesh::vouch(
            &self.dir,
            Some(&signer),
            &phone.id,
            &l.public,
            &phone.name,
            now,
        );
        let answer = phoning::paired_message("paired", &phone.id, &me, &signer.private);
        self.link.send(ch, &l.key, &answer);
        self.look_at_word();
    }

    /// A phone pairing with the ticket. One with a key pair of its own
    /// (`public`, pairing v3) gets this PC's public key, derives the key
    /// they share from it, and is vouched for in the signed word, so every
    /// brother serves it; an older one gets a key of its own, sealed with
    /// the ticket's. Or it hears why not.
    fn pair(&mut self, ch: u32, name: &str, ticket: [u8; 32], public: &str, now: u64) {
        // Read again: `horadric portal` may have written since the last look.
        let mut config = Config::load(&self.dir).unwrap_or_else(|| self.config.clone());
        let mut random = [0u8; 40];
        portal_crypto::random(&mut random);
        let me = self.me();
        // Before this PC has a key pair, a phone with one pairs the old
        // way: nothing could vouch for it.
        let signer = self.signer(&me).filter(|_| !public.is_empty());
        let paired = match &signer {
            Some(s) => config.pair_keyed(name, &random, now, public, |id| {
                phoning::derive(&s.private, public, id, &me, &brothers::Cng)
            }),
            None => config.pair(name, &random, now),
        };
        let reply = match paired {
            Paired::New(phone) => {
                if config.save(&self.dir).is_err() {
                    json!({"t": "error", "text": "The PC could not save the pairing."})
                } else {
                    if let (Some(slot), Some(key)) = (
                        self.phones.get_mut(&ch),
                        horadric_core::portal::key32(&phone.key),
                    ) {
                        *slot = Some((phone.id.clone(), key));
                    }
                    match &signer {
                        Some(s) => {
                            mesh::vouch(&self.dir, Some(s), &phone.id, public, &phone.name, now);
                            phoning::paired_message("paired", &phone.id, &me, &s.private)
                        }
                        None => json!({"t": "paired", "phone": phone.id, "key": phone.key}),
                    }
                }
            }
            Paired::Used => json!({"t": "error", "code": "used", "text":
                "This pairing code was used already. If that was not you, run \
                 `horadric portal phones` on the PC and forget the phone you do not know."}),
            Paired::Expired => json!({"t": "error", "code": "expired", "text":
                "This pairing code ran out. Run `horadric portal` on the PC for a new one."}),
            Paired::BadKey => json!({"t": "error", "text": "This phone's key is no key."}),
        };
        self.link.send(ch, &ticket, &reply);
        self.config = config;
        self.look_at_word();
    }
}

impl Here<'_> {
    /// Whether `id` is a brother's session shown here, which this PC
    /// never serves on: it is the brother's to serve.
    fn foreign(&self, id: &str) -> bool {
        self.0
            .shared
            .registry
            .lock()
            .is_ok_and(|r| r.get(id).is_some_and(|s| !portal::served(s)))
    }
}

impl Serve for Here<'_> {
    fn name(&self) -> String {
        pc_name()
    }

    fn sessions(&self) -> Value {
        self.0.portal_sessions()
    }

    fn projects(&self) -> Value {
        self.0.portal_projects()
    }

    fn folders(&self) -> Value {
        portal::folders_message(&self.0.portal_folders())
    }

    fn waiting(&self) -> HashSet<String> {
        self.0.portal_waiting()
    }

    fn start(&mut self, project: &str) -> Result<String, String> {
        self.0.portal_start(project)
    }

    fn resume(&mut self, id: &str) -> Result<(), String> {
        self.0.resume(id, false)
    }

    fn create(&mut self, root: &str, name: &str) -> Result<(String, String), String> {
        self.0.portal_create(root, name)
    }

    fn running(&self, id: &str) -> Running {
        if self.foreign(id) {
            return Running::Elsewhere;
        }
        if let Some(c) = self.0.consoles.get(id).or_else(|| self.0.served_folio(id)) {
            Running::Here(Arc::as_ptr(c) as usize as u64)
        } else if self.0.paused.contains_key(id) {
            Running::Paused
        } else {
            Running::Elsewhere
        }
    }

    fn input(&mut self, id: &str, data: &str) {
        if self.0.served_folio(id).is_some() {
            crate::folio::afar::typed(id, data);
        } else if let Some(c) = self.0.consoles.get(id) {
            c.note_typed_from_afar();
            c.write(data.as_bytes().to_vec());
            if let Ok(mut r) = self.0.shared.registry.lock() {
                if let Some(s) = r.get_mut(id) {
                    s.typed(data.as_bytes(), SystemTime::now());
                }
            }
        }
    }

    fn screen(&self, id: &str) -> Option<Value> {
        if self.0.served_folio(id).is_some() {
            return folio_screen(id);
        }
        let console = self.0.consoles.get(id)?;
        let s = console.screen.lock().ok()?;
        let screen = portal::screen_text(&s.term);
        let size = console.size();
        drop(s);
        Some(portal::screen_message(
            id,
            size.cols as usize,
            size.rows as usize,
            &screen,
        ))
    }

    fn folio(&self, id: &str) -> Option<Arc<horadric_core::folio::wire::View>> {
        self.0.served_folio(id)?;
        crate::folio::afar::view(id)
    }

    fn folio_act(&mut self, id: &str, act: &horadric_core::folio::wire::Act) -> Result<(), String> {
        if self.0.served_folio(id).is_none() {
            return Err(horadric_core::folio::wire::NOT_RUNNING.to_string());
        }
        crate::folio::afar::act(id, act)
    }

    fn size(&self, id: &str) -> Option<(u16, u16)> {
        if self.0.served_folio(id).is_some() {
            return Some(crate::folio::afar::size(id));
        }
        let size = self.0.consoles.get(id)?.size();
        Some((size.cols, size.rows))
    }

    fn output_since(&self, id: &str, at: u64) -> Option<(Vec<u8>, u64)> {
        if self.0.served_folio(id).is_some() {
            return crate::folio::afar::output_since(id, at);
        }
        self.0.consoles.get(id)?.raw_since(at)
    }

    fn output_replay(&self, id: &str) -> (u64, Vec<u8>) {
        if self.0.served_folio(id).is_some() {
            return crate::folio::afar::output_replay(id);
        }
        self.0
            .consoles
            .get(id)
            .map_or((0, Vec::new()), |c| c.raw_replay())
    }

    fn typed_here(&self, id: &str) -> Option<u64> {
        self.0.consoles.get(id)?.typed_here_at().map(micros)
    }

    fn hold_size(&mut self, id: &str, size: Option<(u16, u16)>) {
        if self.0.served_folio(id).is_some() {
            crate::folio::afar::hold_size(id, size);
            return;
        }
        let Some(c) = self.0.consoles.get(id) else {
            return;
        };
        match size {
            Some((cols, rows)) => c.hold_size(GridSize { cols, rows }),
            None => c.release_size(),
        }
    }

    /// A phone may act unless "Phones can type here" was switched off,
    /// and then only as far as a brother that vouched for it may: one
    /// paired here is this PC's own. A brother may when the roster says
    /// so, which is on unless the human switched it off.
    fn control(&self, who: &str, _kind: Kind) -> bool {
        let Some(p) = &self.0.portal else {
            return false;
        };
        let me = horadric_core::portal::id(&p.config.secret);
        if !p.brothers.values().any(|b| b == who) {
            let paired = p.config.phones.iter().any(|ph| ph.id == who);
            return mesh::phone_controls(&p.dir, &me, &brothers::Cng, who, paired);
        }
        p.roster().is_some_and(|r| r.control(&me, who))
    }

    fn roster(&self) -> Vec<Value> {
        let roster = self.0.portal.as_ref().and_then(|p| p.roster());
        roster
            .map(|r| horadric_core::rostering::messages(&r))
            .unwrap_or_default()
    }

    fn usage(&self) -> Option<Value> {
        let told = self.0.told_usage();
        (!told.is_empty()).then(|| horadric_core::usage::usage_message(&told))
    }

    fn state(&self) -> &'static str {
        STATES[POWER.load(Ordering::Relaxed) as usize % STATES.len()]
    }

    /// The tiles' projects in git, found by repository. Asked at a
    /// brother's hello, so a project opened since is shared from the next.
    fn lore_projects(&mut self) -> Vec<(Value, Value)> {
        let lores = crate::project::lores(&self.0.tile_dirs());
        let told = lores.told();
        if let Some(p) = self.0.portal.as_mut() {
            p.lore = lores;
        }
        told
    }

    fn lore_export(&mut self, project: &Value, theirs: &mut Value) -> Option<Job> {
        self.0.portal.as_ref()?.lore.export(project, theirs)
    }

    fn lore_import(&mut self, project: &Value, b64: &str) {
        if let Some(p) = self.0.portal.as_ref() {
            p.lore.import(project, b64, unix_now());
        }
    }

    fn lore_kin(&self, who: &str) -> horadric_core::team::Kin {
        horadric_hooks::state_dir().map_or(horadric_core::team::Kin::Own, |d| {
            horadric_core::team::Team::load(&d).kin(who)
        })
    }

    fn lore_export_team(&mut self, project: &Value, theirs: &mut Value) -> Option<Job> {
        let team = team_now()?;
        self.0
            .portal
            .as_ref()?
            .lore
            .export_team(project, theirs, |key| team.shares(key))
    }

    fn lore_import_team(&mut self, project: &Value, b64: &str) {
        let (Some(team), Some(p)) = (team_now(), self.0.portal.as_ref()) else {
            return;
        };
        p.lore
            .import_team(project, b64, unix_now(), |key| team.shares(key));
    }

    fn handoff(&mut self, id: &str, to: &str) -> Result<(), String> {
        self.0.handoff_to(id, to, false)
    }

    fn handing(&mut self, who: &str, msg: &Value) -> Option<Job> {
        self.0.handing_serve(who, msg)
    }

    fn keeping(&mut self, who: &str, msg: &Value) -> Option<Job> {
        self.0.keeping_serve(who, msg)
    }

    fn hello(&self, answer: &mut Value) {
        if let Some(p) = &self.0.portal {
            answer["vapid"] = json!(p.config.vapid_pub);
        }
    }

    fn display_offered(&self) -> bool {
        self.0.portal.as_ref().is_some_and(|p| p.display)
    }

    /// Only a paired phone's channel has a key to seal frames with; the
    /// server lets no brother watch.
    fn display_watch(&mut self, ch: u32, max: (u32, u32)) {
        let Some(p) = self.0.portal.as_mut() else {
            return;
        };
        let Some(Some((_, key))) = p.phones.get(&ch) else {
            return;
        };
        let (key, outbox) = (*key, p.link.outbox());
        let sink: crate::screencast::Sink = Arc::new(move |msg, flight| match flight {
            Some(flight) => outbox.send_counted(ch, &key, msg, flight),
            None => outbox.send(ch, &key, msg),
        });
        match p.cast.as_ref().filter(|c| c.running()) {
            Some(cast) => cast.watch(max, sink),
            None => p.cast = Some(crate::screencast::Cast::start(max, sink)),
        }
    }

    fn display_key(&mut self) {
        if let Some(cast) = self.0.portal.as_ref().and_then(|p| p.cast.as_ref()) {
            cast.key();
        }
    }

    fn display_stop(&mut self) {
        if let Some(p) = self.0.portal.as_mut() {
            p.cast = None;
        }
    }

    fn hireling_offered(&self) -> bool {
        self.0.portal.is_some()
    }

    /// Only a paired phone's channel has a key to seal frames with; the
    /// server opens no brother's.
    fn hireling_open(&mut self, ch: u32) {
        let Some(p) = self.0.portal.as_ref() else {
            return;
        };
        let Some(Some((_, key))) = p.phones.get(&ch) else {
            return;
        };
        let (key, outbox) = (*key, p.link.outbox());
        let send: phone::PhoneSend = Arc::new(move |msg, voice| match voice {
            true => outbox.send_voice(ch, &key, &msg),
            false => outbox.send(ch, &key, &msg),
        });
        phone::open(ch, send);
    }

    fn hireling_close(&mut self, ch: u32) {
        phone::close(ch);
    }

    fn hireling(&mut self, ch: u32, heard: &Hireling) {
        match heard {
            Hireling::Audio(pcm) => {
                if let Some(bytes) = unb64url(pcm) {
                    let pcm = bytes
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|b| i16::from_le_bytes(*b))
                        .collect();
                    phone::audio(ch, pcm);
                }
            }
            Hireling::Say(text) => phone::say(ch, text.clone()),
            Hireling::Event(e) => phone::event(ch, e),
            Hireling::Open | Hireling::Close => {}
        }
    }

    fn quests(&self) -> Option<Value> {
        Some(self.0.portal_quests())
    }

    fn quest_add(&mut self, project: &str, title: &str, notes: &str) -> Result<String, String> {
        self.0.portal_quest_add(project, title, notes)
    }

    fn rename(&mut self, id: &str, name: &str) -> Result<(), String> {
        let known = self
            .0
            .shared
            .registry
            .lock()
            .is_ok_and(|r| r.get(id).filter(|s| portal::served(s)).is_some());
        if !known {
            return Err("That session is gone.".to_string());
        }
        self.0.rename(id, name);
        Ok(())
    }

    fn account_switch(&mut self, id: &str) -> Result<(), String> {
        if let Some(why) = crate::accounts::refused() {
            return Err(why);
        }
        if self.0.accounts.get(id).is_none() {
            return Err("That account is no longer kept on the PC.".to_string());
        }
        self.0.switch_account(id.to_string(), false);
        Ok(())
    }

    fn model_set(&mut self, model: Option<String>) -> Result<(), String> {
        self.0
            .set_default(horadric_core::usage::Setting::Model, model)
    }

    fn stop(&mut self, id: &str) -> Result<(), String> {
        if self.foreign(id) {
            return Err("That session is gone.".to_string());
        }
        let app = &mut *self.0;
        let known = app.consoles.contains_key(id)
            || app.folios.contains_key(id)
            || app.paused.contains_key(id)
            || app
                .shared
                .registry
                .lock()
                .is_ok_and(|r| r.get(id).filter(|s| portal::served(s)).is_some());
        if !known {
            return Err("That session is gone.".to_string());
        }
        app.end(id);
        Ok(())
    }

    fn reply(&self, id: &str) -> Option<String> {
        self.0.portal_reply(id)
    }

    fn photo(&mut self, id: &str, name: &str, data: &str, now: u64) -> Result<String, String> {
        self.0.portal_attach(id, name, data, now)
    }

    fn changes(&self, id: &str, path: Option<&str>) -> Job {
        let session = self.0.shared.registry.lock().ok().and_then(|r| {
            r.get(id)
                .filter(|s| portal::served(s))
                .map(|s| (PathBuf::from(&s.cwd), s.worktree.clone()))
        });
        let id = id.to_string();
        let path = path.map(str::to_string);
        Box::new(move || match session {
            Some((cwd, tree)) => portal::changes_reply(&id, &cwd, tree.as_ref(), path.as_deref()),
            None => json!({"t": "error", "text": "That session is not on the PC."}),
        })
    }

    fn tree(&self, project: &str) -> Job {
        let dir = self.0.portal_project_dir(project);
        let project = project.to_string();
        Box::new(move || match dir {
            Some(dir) => horadric_core::afar_files::tree(&project, &dir),
            None => horadric_core::serving::afar_files_error(&project, "", NOT_SHOWN),
        })
    }

    fn read(&self, project: &str, path: &str) -> Job {
        let dir = self.0.portal_project_dir(project);
        let (project, path) = (project.to_string(), path.to_string());
        Box::new(move || match dir {
            Some(dir) => horadric_core::afar_files::read(&project, &dir, &path),
            None => horadric_core::serving::afar_files_error(&project, &path, NOT_SHOWN),
        })
    }

    fn subscribe(&mut self, who: &str, sub: &Value) {
        let (Some(p), Some(mut sub)) = (&self.0.portal, Subs::parse(sub)) else {
            return;
        };
        if who.is_empty() {
            return;
        }
        sub.phone = who.to_string();
        let mut subs = Subs::load(&p.dir);
        subs.add(sub);
        let _ = subs.save(&p.dir);
    }

    fn unsubscribe(&mut self, endpoint: &str) {
        let Some(p) = &self.0.portal else {
            return;
        };
        let mut subs = Subs::load(&p.dir);
        subs.remove(endpoint);
        let _ = subs.save(&p.dir);
    }

    fn push(&mut self, id: &str, waiting: usize) {
        let Some(payload) = self.0.portal_push_payload(id, waiting) else {
            return;
        };
        if let Some(p) = &self.0.portal {
            portal_push::send_all(&p.dir, &p.config, payload);
        }
    }
}

/// A new connection's `s`.
fn fresh_s() -> String {
    let mut s = [0u8; 16];
    portal_crypto::random(&mut s);
    b64url(&s)
}

/// A time in microseconds since 1970, the unit `size_owner` compares.
/// The screen message of a Folio: its conversation as plain lines, the
/// cursor after the last.
fn folio_screen(id: &str) -> Option<Value> {
    let lines = crate::folio::afar::lines(id)?;
    let (cols, rows) = crate::folio::afar::size(id);
    let cursor = (
        lines.len().saturating_sub(1),
        lines.last().map_or(0, |l| l.chars().count()),
    );
    let screen = portal::Screen {
        styles: vec![Vec::new(); lines.len()],
        lines,
        cursor,
    };
    Some(portal::screen_message(
        id,
        cols as usize,
        rows as usize,
        &screen,
    ))
}

fn micros(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0)
}

/// Notes that a paired phone was here now, unless it was lately.
fn seen(dir: &Path, config: &mut Config, id: &str, now: u64) {
    let stale = |c: &Config| {
        c.phones
            .iter()
            .any(|p| p.id == id && now.saturating_sub(p.seen) >= SEEN_EVERY)
    };
    if !stale(config) {
        return;
    }
    let mut fresh = Config::load(dir).unwrap_or_else(|| config.clone());
    if let Some(p) = fresh.phones.iter_mut().find(|p| p.id == id) {
        p.seen = now;
        let _ = fresh.save(dir);
    }
    *config = fresh;
}

/// Takes one phone's sealed message: a pairing goes into `pairs`, an
/// upgrade or a forget to the portal, the rest, opened, to the server. A
/// frame no known key opens is dropped.
fn heard_from(
    p: &mut Portal,
    ch: u32,
    sealed: &[u8],
    now: u64,
    pairs: &mut Vec<(u32, String, [u8; 32], String)>,
) {
    let served: Vec<(String, [u8; 32])> = p.served.iter().map(|k| (k.id.clone(), k.key)).collect();
    let who = p.phones.entry(ch).or_default();
    let (id, key, msg) = match who {
        Some((id, key)) => {
            let Some(msg) = portal_crypto::open(key, sealed)
                .and_then(|plain| serde_json::from_slice::<Value>(&plain).ok())
            else {
                return;
            };
            (id.clone(), *key, msg)
        }
        None => match portal::identify(&p.config, &served, sealed, now) {
            Some((Sender::Phone(id, key), msg)) => {
                *who = Some((id.clone(), key));
                (id, key, msg)
            }
            Some((Sender::Pairing(key), msg)) => {
                if msg["t"] == "pair" {
                    let name = msg["name"].as_str().unwrap_or_default().to_string();
                    // Pairing v3 carries the phone's public key.
                    let public = match (msg["v"].as_u64(), msg["key"].as_str()) {
                        (Some(v), Some(k)) if v >= 3 => k.to_string(),
                        _ => String::new(),
                    };
                    pairs.push((ch, name, key, public));
                }
                return;
            }
            None => return,
        },
    };
    match msg["t"].as_str() {
        Some("upgrade") => {
            if let Some(public) = msg["key"].as_str() {
                p.upgrade(ch, &id, public, now);
            }
            return;
        }
        Some("forget") => {
            p.forgotten_by_phone(ch, &id, now);
            return;
        }
        _ => {}
    }
    let mut msg = msg;
    if msg["t"] == "hello" {
        seen(&p.dir, &mut p.config, &id, now);
        p.told.remove(&ch);
        // A phone's key opened it, whatever its hello says it is.
        msg["kind"] = json!("phone");
    }
    // A phone paired the old way hears that this PC could serve it every
    // brother, once it has a key pair to vouch with.
    let offer = msg["t"] == "hello" && !p.keyed_phone(&id) && !p.public_key().is_empty();
    for mut reply in p
        .server
        .heard(ch, &id, &msg, micros(SystemTime::now()), fresh_s)
    {
        if offer && reply["t"] == "hello" {
            reply["brotherhood"] = json!(true);
        }
        p.link.send(ch, &key, &reply);
    }
}

/// Signs a forget for each phone with a key pair among `gone`, so every
/// brother that serves it stops. Phones paired the old way were only
/// ever served here, and need no word.
fn forget_by_word(dir: &Path, config: &Config, gone: &[horadric_core::portal::Phone], now: u64) {
    if gone.iter().all(|p| p.public.is_empty()) {
        return;
    }
    let me = horadric_core::portal::id(&config.secret);
    let signer = Signer::of(dir, &me, &brothers::Cng);
    for p in gone.iter().filter(|p| !p.public.is_empty()) {
        mesh::forget(dir, signer.as_ref(), &p.id, &p.public, now);
    }
}

/// A colour as 0xRRGGBB, as the page draws a brother's mark.
fn rgb(c: crate::theme::Color) -> u32 {
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    (byte(c.r) << 16) | (byte(c.g) << 8) | byte(c.b)
}

/// A colour as the page's CSS takes it, `#rrggbb`.
fn hex(c: crate::theme::Color) -> String {
    format!("#{:06x}", rgb(c))
}

/// Why a brother may not read a project's files.
const NOT_SHOWN: &str = "That project is not on this PC's tiles.";

/// The folders in `root` a session could start in, newest first: hidden
/// ones and dot folders left out.
fn subfolders(root: &Path) -> Vec<portal::Folder> {
    use std::os::windows::fs::MetadataExt;
    const HIDDEN: u32 = 0x2;
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let list = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let meta = e.metadata().ok()?;
            if !meta.is_dir() || name.starts_with('.') || meta.file_attributes() & HIDDEN != 0 {
                return None;
            }
            let path = e.path();
            let changed = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs());
            Some(portal::Folder {
                git: path.join(".git").exists(),
                path: path.to_string_lossy().into_owned(),
                name,
                changed,
            })
        })
        .collect();
    portal::order_folders(list)
}

/// Removes attachments older than a week, and the session folders that
/// leaves empty.
fn sweep_attachments(root: &Path, now: u64) {
    let Ok(sessions) = std::fs::read_dir(root) else {
        return;
    };
    for dir in sessions.flatten().map(|e| e.path()).filter(|p| p.is_dir()) {
        let Ok(files) = std::fs::read_dir(&dir) else {
            continue;
        };
        for file in files.flatten() {
            let modified = file
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(now, |d| d.as_secs());
            if portal::attach_stale(modified, now) {
                let _ = std::fs::remove_file(file.path());
            }
        }
        // Fails while anything is left, which is what is wanted.
        let _ = std::fs::remove_dir(&dir);
    }
}

/// No one at the PC answers Claude Code's "Do you trust this folder?" for
/// a session the phone started, and the phone's human picked the folder.
fn trust_for_phone(dir: &Path) {
    if let Err(e) = crate::accounts::trust(dir) {
        if std::env::var_os("HORADRIC_DEBUG").is_some() {
            eprintln!("horadric: could not trust {}: {e}", dir.display());
        }
    }
}

/// `git init` in a new project, without a console window. A PC without
/// git still gets the folder and the session.
fn git_init(dir: &Path) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let _ = std::process::Command::new("git")
        .arg("init")
        .arg("-q")
        .current_dir(dir)
        .creation_flags(CREATE_NO_WINDOW)
        .status();
}

/// Who is a teammate and which projects they share, as `team.json` says
/// now. None without a state folder, which shares nothing with them.
fn team_now() -> Option<horadric_core::team::Team> {
    horadric_hooks::state_dir().map(|d| horadric_core::team::Team::load(&d))
}
