//! The node's own Web Push (docs/plan/bot.md, stage 2): what tells the
//! human's phone that a bot task waits, is done or failed while the PC is
//! off. The phone holds one subscription, bound to the PC's VAPID key, so
//! the node pushes with that same pair, handed to it by a controlling own
//! brother (`push_key`, docs/PORTAL.md). The subscriptions are the ones
//! the page hands every machine whose hello says that key, kept as the PC
//! keeps them.
//!
//! What a push says is `horadric_core::webpush`'s, the same shapes the PC
//! builds; the RFC 8291 body and the VAPID token are
//! `horadric_link::push`'s. Built and tested on every platform; only the
//! Linux node uses it.

#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
#[cfg(target_os = "linux")]
use std::thread;
#[cfg(target_os = "linux")]
use std::time::{Duration, Instant};

use horadric_core::bot::Note;
use horadric_core::portal::{PushSub, Subs};
use horadric_core::webpush::{self, Ended, Target, TaskWord};
use horadric_core::Session;
#[cfg(target_os = "linux")]
use horadric_link::push;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::node_bot::Word;

/// The VAPID pair a brother gave, in the state folder.
pub const KEY_FILE: &str = "push-key.json";
/// The phones' subscriptions, in the shape the PC keeps them.
pub const SUBS_FILE: &str = "portal-push.json";

#[cfg(target_os = "linux")]
/// How long a push service may hold a push while the phone is out of
/// reach, as the PC asks.
const TTL: u32 = 3600;

#[cfg(target_os = "linux")]
/// How long one notify may spend on the push services. A service that
/// has not answered by then is not waited for, and the subscriptions not
/// reached yet are not tried: the next word tries them again.
const LIMIT: Duration = Duration::from_secs(30);

/// The two halves `portal.json` keeps on the PC, b64url.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Key {
    pub vapid_pub: String,
    pub vapid_d: String,
}

impl Key {
    /// Whether the pair is whole: a point that is the scalar's, or every
    /// token signed with it is refused.
    #[cfg(target_os = "linux")]
    fn whole(&self) -> bool {
        push::vapid_key(&self.vapid_pub, &self.vapid_d).is_some()
    }

    /// Where no push is sent, only the shape is looked at.
    #[cfg(not(target_os = "linux"))]
    fn whole(&self) -> bool {
        use horadric_core::portal::unb64url;
        let point = unb64url(&self.vapid_pub).unwrap_or_default();
        let d = unb64url(&self.vapid_d).unwrap_or_default();
        point.len() == 65 && point[0] == 4 && d.len() == 32
    }
}

#[derive(Default)]
struct Held {
    key: Option<Key>,
    subs: Vec<PushSub>,
}

/// The node's push: its key and the subscriptions, as on disk. Cheap to
/// copy: every copy is the same.
#[derive(Clone)]
pub struct Push {
    dir: PathBuf,
    held: Arc<Mutex<Held>>,
}

fn lock(m: &Mutex<Held>) -> MutexGuard<'_, Held> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Push {
    /// What state folder `dir` holds. A key that is not whole is no key.
    pub fn open(dir: &Path) -> Push {
        let key = fs::read_to_string(dir.join(KEY_FILE))
            .ok()
            .and_then(|t| serde_json::from_str::<Key>(&t).ok())
            .filter(Key::whole);
        let subs = fs::read_to_string(dir.join(SUBS_FILE))
            .ok()
            .and_then(|t| serde_json::from_str::<Subs>(&t).ok())
            .unwrap_or_default();
        Push {
            dir: dir.to_path_buf(),
            held: Arc::new(Mutex::new(Held { key, subs: subs.0 })),
        }
    }

    /// The public half, which the hello says so the page hands this node
    /// the subscription made for it.
    pub fn vapid(&self) -> Option<String> {
        lock(&self.held).key.as_ref().map(|k| k.vapid_pub.clone())
    }

    /// Whether this node pushes for itself: it holds a key and at least
    /// one phone's subscription. Only then does a PC stop pushing for it.
    pub fn pushes(&self) -> bool {
        let held = lock(&self.held);
        held.key.is_some() && !held.subs.is_empty()
    }

    /// Keeps the pair a `push_key` carries. True when it is new. A pair
    /// that differs from the one held drops every subscription, since
    /// each was made for the old key and no push signed with the new one
    /// reaches it; the page hands them again at its next hello.
    pub fn take_key(&self, vapid_pub: &str, vapid_d: &str) -> Result<bool, String> {
        let key = Key {
            vapid_pub: vapid_pub.to_string(),
            vapid_d: vapid_d.to_string(),
        };
        if !key.whole() {
            return Err("the push key is not a whole pair".into());
        }
        let mut held = lock(&self.held);
        if held.key.as_ref() == Some(&key) {
            return Ok(false);
        }
        let text = serde_json::to_string(&key).map_err(|e| e.to_string())?;
        write_private(&self.dir.join(KEY_FILE), text.as_bytes())
            .map_err(|e| format!("{KEY_FILE} could not be written: {e}"))?;
        if held.key.is_some() && !held.subs.is_empty() {
            held.subs.clear();
            self.save_subs(&held);
        }
        held.key = Some(key);
        Ok(true)
    }

    /// Keeps a phone's subscription, the page's JSON, noting the phone it
    /// came from. None is kept while the node holds no key: it could push
    /// to none of them.
    pub fn subscribe(&self, phone: &str, sub: &Value) -> bool {
        let Some(mut sub) = Subs::parse(sub) else {
            return false;
        };
        if phone.is_empty() {
            return false;
        }
        let mut held = lock(&self.held);
        if held.key.is_none() {
            return false;
        }
        sub.phone = phone.to_string();
        if held.subs.contains(&sub) {
            return true;
        }
        let mut subs = Subs(std::mem::take(&mut held.subs));
        subs.add(sub);
        held.subs = subs.0;
        self.save_subs(&held);
        true
    }

    pub fn unsubscribe(&self, endpoint: &str) {
        let mut held = lock(&self.held);
        let before = held.subs.len();
        held.subs.retain(|s| s.endpoint != endpoint);
        if held.subs.len() != before {
            self.save_subs(&held);
        }
    }

    fn save_subs(&self, held: &Held) {
        let text = serde_json::to_string_pretty(&Subs(held.subs.clone())).unwrap_or_default();
        if let Err(e) = write_private(&self.dir.join(SUBS_FILE), text.as_bytes()) {
            eprintln!("horadric node: push: {SUBS_FILE} could not be written: {e}");
        }
    }

    /// Pushes `payload` to every subscription whose phone `keep` still
    /// lets in, on a thread of its own: the caller never waits on a push
    /// service. One try each; a failure is logged and not tried again,
    /// and a subscription the service says is gone is dropped.
    pub fn send(&self, payload: Vec<u8>, keep: impl Fn(&PushSub) -> bool) {
        let (key, subs) = {
            let held = lock(&self.held);
            let subs: Vec<PushSub> = held.subs.iter().filter(|s| keep(s)).cloned().collect();
            (held.key.clone(), subs)
        };
        if let (Some(key), false) = (key, subs.is_empty()) {
            self.post(key, subs, payload);
        }
    }

    #[cfg(target_os = "linux")]
    fn post(&self, key: Key, subs: Vec<PushSub>, payload: Vec<u8>) {
        let Some(vapid) = push::vapid_key(&key.vapid_pub, &key.vapid_d) else {
            return;
        };
        let this = self.clone();
        let spawned = thread::Builder::new()
            .name("node-push".into())
            .spawn(move || {
                let until = Instant::now() + LIMIT;
                let mut gone = Vec::new();
                for sub in &subs {
                    if Instant::now() >= until {
                        eprintln!("horadric node: push: out of time, the rest wait for the next");
                        break;
                    }
                    let Some(request) = push::request(sub, &vapid, &payload, TTL) else {
                        continue;
                    };
                    match push::send(&request) {
                        Ok(status) if push::gone(status) => gone.push(sub.endpoint.clone()),
                        Ok(status) if !(200..300).contains(&status) => {
                            eprintln!("horadric node: push: the service answered {status}")
                        }
                        Ok(_) => {}
                        Err(e) => eprintln!("horadric node: push: {e}"),
                    }
                }
                for endpoint in gone {
                    this.unsubscribe(&endpoint);
                }
            });
        if let Err(e) = spawned {
            eprintln!("horadric node: push: no thread to push on: {e}");
        }
    }

    /// Only the Linux node pushes.
    #[cfg(not(target_os = "linux"))]
    fn post(&self, _key: Key, _subs: Vec<PushSub>, _payload: Vec<u8>) {}
}

/// What a push of `word` says, from the bot `pc` (its relay id) called
/// `machine`, with `waiting` of its sessions waiting. A task that waits is
/// pushed as any waiting session is, with its answer buttons where the
/// node read an ask, so `session` is needed then and None pushes nothing.
pub fn payload(
    word: &Word,
    pc: &str,
    machine: &str,
    session: Option<&Session>,
    waiting: usize,
) -> Option<Value> {
    let project = webpush::task_project(&word.project);
    let ended = match word.kind {
        Note::Done => Ended::Done,
        Note::Failed => Ended::Failed,
        Note::Waiting => {
            let s = session?;
            let to = Target {
                pc,
                id: &word.session,
                machine: (!machine.is_empty()).then_some(machine),
            };
            return Some(webpush::payload(&to, s, &project, waiting));
        }
    };
    // A task that failed before its session said anything has only the
    // ledger's line.
    let reply = if word.reply.trim().is_empty() {
        &word.text
    } else {
        &word.reply
    };
    let task = TaskWord {
        pc,
        id: &word.session,
        intent: &word.intent,
        project: &project,
        title: &word.title,
        reply,
    };
    Some(webpush::ended_payload(ended, &task, waiting))
}

/// What the node's hello adds for push: the key's public half, so the
/// page hands it the subscription made for that key.
pub fn hello(push: Option<&Push>, answer: &mut Value) {
    if let Some(vapid) = push.and_then(Push::vapid) {
        answer["vapid"] = json!(vapid);
    }
}

/// Writes `bytes` to `path` whole, readable by this user alone: through a
/// file made new beside it, so neither a crash nor another reader ever
/// sees half of it or a moment of wider rights.
fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    let _ = fs::remove_file(&tmp);
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use horadric_core::{Phase, WaitReason};
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn scratch(name: &str) -> PathBuf {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "horadric-push-{name}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Two whole pairs, RFC 8291's application server's and user
    /// agent's, so the test needs no key maker of its own.
    const AS: (&str, &str) = (
        "BP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A8",
        "yfWPiYE-n46HLnH0KqZOF1fJJU3MYrct3AELtAQ-oRw",
    );
    const UA: (&str, &str) = (
        "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4",
        "q1dXpw3UpT5VOmu_cf_v6ih07Aems3njxI-JWgLcM94",
    );

    fn sub(endpoint: &str) -> Value {
        json!({"endpoint": endpoint, "keys": {"p256dh": "P", "auth": "A"}})
    }

    #[test]
    fn a_key_is_kept_and_said_and_a_new_one_drops_the_subscriptions() {
        let dir = scratch("key");
        let push = Push::open(&dir);
        assert_eq!(push.vapid(), None);
        // No key, no subscription: nothing could be pushed to it.
        assert!(!push.subscribe("phone:1", &sub("https://push.example/a")));
        assert!(push.take_key("nope", "nope").is_err());
        let (public, d) = AS;
        #[cfg(target_os = "linux")]
        assert!(push.take_key(public, UA.1).is_err());
        assert_eq!(push.take_key(public, d), Ok(true));
        assert_eq!(push.take_key(public, d), Ok(false));
        assert!(!push.pushes());
        assert!(push.subscribe("phone:1", &sub("https://push.example/a")));
        assert!(push.subscribe("phone:1", &sub("https://push.example/a")));
        assert!(!push.subscribe("phone:1", &sub("http://push.example/b")));
        assert!(!push.subscribe("", &sub("https://push.example/c")));
        assert!(push.pushes());
        let mut answer = json!({"t": "hello"});
        hello(Some(&push), &mut answer);
        assert_eq!(answer["vapid"], public);

        // What was kept reads back as it was.
        let again = Push::open(&dir);
        assert_eq!(again.vapid().as_deref(), Some(public));
        assert!(again.pushes());
        let kept = Subs::load(&dir);
        assert_eq!(kept.0.len(), 1);
        assert_eq!(kept.0[0].phone, "phone:1");

        assert_eq!(again.take_key(UA.0, UA.1), Ok(true));
        assert!(!again.pushes());
        assert!(Subs::load(&dir).0.is_empty());
        again.subscribe("phone:1", &sub("https://push.example/a"));
        again.unsubscribe("https://push.example/a");
        assert!(!again.pushes());
        assert!(!dir.join("push-key.json.tmp").exists());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for file in [KEY_FILE, SUBS_FILE] {
                let mode = fs::metadata(dir.join(file)).unwrap().permissions().mode();
                assert_eq!(mode & 0o777, 0o600, "{file}");
            }
        }
    }

    #[test]
    fn nothing_is_sent_without_a_key_or_a_phone_let_in() {
        let dir = scratch("send");
        let push = Push::open(&dir);
        // Returns at once: there is nothing to push with.
        push.send(b"{}".to_vec(), |_| true);
        push.take_key(AS.0, AS.1).unwrap();
        push.subscribe("phone:1", &sub("https://push.example/a"));
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&asked);
        push.send(b"{}".to_vec(), move |s| {
            seen.lock().unwrap().push(s.phone.clone());
            false
        });
        assert_eq!(*asked.lock().unwrap(), ["phone:1"]);
        assert!(push.pushes());
    }

    fn word(kind: Note, reply: &str) -> Word {
        Word {
            kind,
            intent: "7f3a9c".into(),
            session: "fix-it".into(),
            text: "Failed: Fix the login.".into(),
            title: "Fix the login".into(),
            project: "/home/me/widgets".into(),
            reply: reply.into(),
        }
    }

    #[test]
    fn a_task_is_pushed_in_the_shape_the_page_reads() {
        let done = payload(&word(Note::Done, "I fixed it."), "bbbb", "Beta", None, 1).unwrap();
        assert_eq!(done["kind"], "done");
        assert_eq!(done["intent"], "7f3a9c");
        assert_eq!(done["id"], "fix-it");
        assert_eq!(done["pc"], "bbbb");
        assert_eq!(done["project"], "widgets");
        assert_eq!(done["title"], "Fix the login");
        assert_eq!(done["body"], "I fixed it.");
        let failed = payload(&word(Note::Failed, " "), "bbbb", "Beta", None, 0).unwrap();
        assert_eq!(failed["kind"], "failed");
        assert_eq!(failed["body"], "Failed: Fix the login.");

        // A wait is a waiting session's push, about the task's session.
        assert_eq!(payload(&word(Note::Waiting, ""), "bbbb", "Beta", None, 1), None);
        let mut s = Session::new("fix-it", "fix-it", "/home/me/widgets.bot-fix-it");
        s.phase = Phase::Waiting(WaitReason::Permission);
        s.waits_on = Some("Bash".into());
        let wait = payload(&word(Note::Waiting, ""), "bbbb", "Beta", Some(&s), 2).unwrap();
        assert_eq!(wait["title"], "Allow Bash?");
        assert_eq!((wait["pc"].as_str(), wait["id"].as_str()), (Some("bbbb"), Some("fix-it")));
        assert_eq!(wait["waiting"], 2);
        assert!(wait.get("kind").is_none());
        assert!(wait["body"].as_str().unwrap().ends_with(" · Beta"));
    }
}
