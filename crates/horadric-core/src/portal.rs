//! Town Portal's pairing and framing, the pure part: the config in
//! `portal.json`, the paired phones, the one-time pairing ticket, the PC's
//! id, the pairing link and the relay's channel frames. The protocol is in
//! `docs/PORTAL.md`.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::accounts::Accounts;
use crate::ask::Ask;
use crate::usage::{Limit, Setting, Status};
use crate::{Phase, Session};

/// The relay we host. Anyone can set their own.
pub const DEFAULT_RELAY: &str = "wss://portal.horadric.dev";

/// The channel that reaches every phone of a PC at once.
pub const BROADCAST: u32 = 0xFFFF_FFFF;

/// How long a pairing code works, in seconds. Long enough to find the
/// phone, short enough that a code seen over a shoulder or left in a
/// browser's history is dead by the time anyone tries it.
pub const TICKET_SECS: u64 = 300;

/// A phone not seen for this long, in seconds, is forgotten: a lost phone
/// stops being a way in by itself.
pub const STALE_SECS: u64 = 30 * 24 * 3600;

/// The file in the state folder.
const FILE: &str = "portal.json";

/// What `portal.json` holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    pub enabled: bool,
    pub relay: String,
    pub secret: String,
    /// The Web Push signing key's private scalar, b64url, made on first
    /// use. Older files have none, hence the defaults.
    #[serde(default)]
    pub vapid_d: String,
    /// Its public key as an uncompressed point, `04 || x || y`, b64url.
    #[serde(default)]
    pub vapid_pub: String,
    /// Every paired phone, each with a key of its own, so one can be
    /// forgotten without the others.
    #[serde(default)]
    pub phones: Vec<Phone>,
    /// The pairing code the QR shows, while there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket: Option<Ticket>,
}

/// One paired phone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Phone {
    pub id: String,
    /// What the phone called itself, such as "iPhone, Safari".
    pub name: String,
    /// Its AES-256 key, b64url. A phone with a key pair of its own
    /// ([`Phone::public`]) has one derived by both sides ([`phone_key`]),
    /// which never crossed the relay; an older one's crossed it once,
    /// sealed with the ticket, and lives only here and in that phone's
    /// browser.
    pub key: String,
    /// The phone's ECDH public key, b64url of the 65 byte point, when it
    /// paired with one (pairing v3) or upgraded to one. Empty for a phone
    /// with only a key this PC made.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub public: String,
    /// The key this PC made, kept after an upgrade to a key pair: the
    /// page may still seal with it until it sees the PC switched.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub was: String,
    /// When it paired and when it last said hello, Unix seconds.
    pub paired: u64,
    pub seen: u64,
}

/// A pairing code: works once, until `until` (Unix seconds).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ticket {
    pub key: String,
    pub until: u64,
    /// Set when a phone paired with it. The key is kept until it expires
    /// so a second phone trying it hears "used", which tells the human
    /// that someone else got there first.
    #[serde(default)]
    pub used: bool,
}

/// What a pairing attempt with the ticket comes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Paired {
    /// A new phone, now in the list.
    New(Phone),
    /// The ticket was used already.
    Used,
    /// The ticket ran out, or there is none.
    Expired,
    /// The phone's public key is no P-256 point. The ticket is not spent.
    BadKey,
}

impl Config {
    /// A new config from 32 random bytes, the secret. No phone is paired
    /// yet. Taking the bytes keeps this pure.
    pub fn fresh(random: &[u8; 32]) -> Config {
        Config {
            enabled: true,
            relay: DEFAULT_RELAY.to_string(),
            secret: b64url(random),
            vapid_d: String::new(),
            vapid_pub: String::new(),
            phones: Vec::new(),
            ticket: None,
        }
    }

    /// The config in `dir`, or `None` when it is missing or unreadable.
    pub fn load(dir: &Path) -> Option<Config> {
        let text = std::fs::read_to_string(dir.join(FILE)).ok()?;
        serde_json::from_str(&text).ok()
    }

    pub fn save(&self, dir: &Path) -> io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let text = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        write_private(&dir.join(FILE), text.as_bytes())
    }

    /// A new pairing code from 32 random bytes, replacing any before it.
    pub fn open_ticket(&mut self, random: &[u8; 32], now: u64) {
        self.ticket = Some(Ticket {
            key: b64url(random),
            until: now + TICKET_SECS,
            used: false,
        });
    }

    /// The ticket's key while it has not run out, used or not.
    pub fn ticket_key(&self, now: u64) -> Option<[u8; 32]> {
        let t = self.ticket.as_ref().filter(|t| now < t.until)?;
        key32(&t.key)
    }

    /// Pairs a phone with the ticket: the first to ask gets a key of its
    /// own, made from `random`, and the ticket is spent.
    pub fn pair(&mut self, name: &str, random: &[u8; 40], now: u64) -> Paired {
        self.pair_keyed(name, random, now, "", |_| None)
    }

    /// [`Config::pair`] for a phone with a key pair of its own whose
    /// public key is `public` (empty for one without): its key is what
    /// `derive` makes of the phone's new id, and no key is made here.
    pub fn pair_keyed(
        &mut self,
        name: &str,
        random: &[u8; 40],
        now: u64,
        public: &str,
        derive: impl FnOnce(&str) -> Option<[u8; 32]>,
    ) -> Paired {
        let Some(t) = self.ticket.as_ref().filter(|t| now < t.until) else {
            return Paired::Expired;
        };
        if t.used {
            return Paired::Used;
        }
        let paired = self.let_in(name, random, now, public, derive);
        if let (Paired::New(_), Some(t)) = (&paired, self.ticket.as_mut()) {
            t.used = true;
        }
        paired
    }

    /// A phone paired without the ticket, since its human said yes to it
    /// on this PC (pairing v4): [`Config::pair_keyed`] past the ticket.
    /// Only `New` or `BadKey`.
    pub fn let_in(
        &mut self,
        name: &str,
        random: &[u8; 40],
        now: u64,
        public: &str,
        derive: impl FnOnce(&str) -> Option<[u8; 32]>,
    ) -> Paired {
        let id = b64url(&random[..8]);
        let key = if public.is_empty() {
            b64url(&random[8..])
        } else {
            match derive(&id) {
                Some(k) => b64url(&k),
                None => return Paired::BadKey,
            }
        };
        let name: String = name.trim().chars().take(60).collect();
        let phone = Phone {
            id,
            name: if name.is_empty() {
                "Phone".into()
            } else {
                name
            },
            key,
            public: public.to_string(),
            was: String::new(),
            paired: now,
            seen: now,
        };
        self.phones.push(phone.clone());
        Paired::New(phone)
    }

    /// Drops a ticket that ran out, so the file does not keep a dead key.
    /// True when it did.
    pub fn drop_expired_ticket(&mut self, now: u64) -> bool {
        let gone = self.ticket.as_ref().is_some_and(|t| now >= t.until);
        if gone {
            self.ticket = None;
        }
        gone
    }

    /// Forgets the phones not seen for [`STALE_SECS`], and answers them:
    /// one with a key pair is forgotten by signed word too, which is the
    /// caller's to sign.
    pub fn forget_stale(&mut self, now: u64) -> Vec<Phone> {
        let (gone, kept) = std::mem::take(&mut self.phones)
            .into_iter()
            .partition(|p| now.saturating_sub(p.seen) >= STALE_SECS);
        self.phones = kept;
        gone
    }

    /// Phone `id`, paired with a key this PC made, now has the key pair
    /// whose public key is `public` and the key `key` derived with it.
    /// The old key stays good until the phone pairs again. False when no
    /// such phone is paired, or it has a key pair already.
    pub fn upgrade(&mut self, id: &str, public: &str, key: &[u8; 32]) -> bool {
        let Some(p) = self
            .phones
            .iter_mut()
            .find(|p| p.id == id && p.public.is_empty())
        else {
            return false;
        };
        p.was = std::mem::replace(&mut p.key, b64url(key));
        p.public = public.to_string();
        true
    }

    /// The link a phone opens to pair, while there is a ticket. Everything
    /// after `#` stays in the browser, so the code never reaches a server.
    pub fn link(&self, pc_name: &str) -> Option<String> {
        Some(format!(
            "{}/#{}",
            page_origin(&self.relay),
            self.fragment(pc_name)?
        ))
    }

    /// The page that shows [`Config::link`] as a QR code.
    pub fn pair_url(&self, pc_name: &str) -> Option<String> {
        Some(format!(
            "{}/pair.html#{}",
            page_origin(&self.relay),
            self.fragment(pc_name)?
        ))
    }

    /// The subscriptions of phones still paired. One from a phone since
    /// forgotten, or from before phones had keys of their own, is skipped.
    pub fn paired_subs(&self, subs: &Subs) -> Vec<PushSub> {
        subs.0
            .iter()
            .filter(|s| self.phones.iter().any(|p| p.id == s.phone))
            .cloned()
            .collect()
    }

    fn fragment(&self, pc_name: &str) -> Option<String> {
        let t = self.ticket.as_ref()?;
        Some(format!(
            "r={}&id={}&p={}&x={}&n={}",
            uri_encode(&self.relay),
            id(&self.secret),
            t.key,
            t.until,
            uri_encode(pc_name)
        ))
    }
}

/// The key a phone with a key pair shares with one brother, never sent:
/// from the ECDH `shared` secret of the phone's key and the brother's,
/// both public keys (65 byte points), the phone's id and the brother's
/// relay id, framed as `joining` frames its own. The page derives the
/// same in `phonekey.js`.
pub fn phone_key(
    shared: &[u8; 32],
    phone_public: &[u8],
    brother_public: &[u8],
    phone: &str,
    relay_id: &str,
) -> [u8; 32] {
    crate::joining::derive(
        "horadric phone key v1",
        &[
            shared,
            phone_public,
            brother_public,
            phone.as_bytes(),
            relay_id.as_bytes(),
        ],
    )
}

/// A b64url key as AES-256 wants it, `None` when it is not 32 bytes.
pub fn key32(b64: &str) -> Option<[u8; 32]> {
    unb64url(b64)?.try_into().ok()
}

/// Whether a phone's message belongs to the connection it arrived on:
/// it carries that connection's `s`, and a count past the last one. A
/// relay that replays an old frame, from this connection or another,
/// fails one or the other. `last` moves on when it passes.
pub fn fresh_message(msg: &serde_json::Value, s: &str, last: &mut u64) -> bool {
    let n = msg.get("n").and_then(|n| n.as_u64());
    match n {
        Some(n) if msg.get("s").and_then(|v| v.as_str()) == Some(s) && n > *last => {
            *last = n;
            true
        }
        _ => false,
    }
}

/// The newest protocol this PC speaks. Version 3 adds raw streams and
/// brothers; a client that asks for less is answered in its own version,
/// so a v2 page never sees a number it does not know.
pub const NEWEST: u64 = 3;

/// The version to answer a hello with: the client's own, up to
/// [`NEWEST`], and never below 2, which every page since 0.22 speaks.
pub fn answer_version(hello: &serde_json::Value) -> u64 {
    hello["v"].as_u64().unwrap_or(2).clamp(2, NEWEST)
}

/// What is on the other end of a connection, as its hello says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    /// The page, or a client that did not say: every v2 phone.
    #[default]
    Phone,
    /// Another PC of the same human.
    Brother,
}

impl Kind {
    pub fn of_hello(hello: &serde_json::Value) -> Kind {
        match hello["kind"].as_str() {
            Some("brother") => Kind::Brother,
            _ => Kind::Phone,
        }
    }
}

/// One viewer of a session on another machine, for [`size_owner`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Viewer {
    pub kind: Kind,
    /// When it last typed or clicked in the session, in any unit that
    /// only goes up, the same as the stage's. None when it never did.
    pub active: Option<u64>,
}

/// Who sets a session's size, which its one pseudo terminal has only one
/// of: the viewer that last typed or clicked in it, like tmux's `latest`.
/// Some(i) is `viewers[i]`, None the stage of the PC that owns the session,
/// which also keeps it when nobody did anything yet or on a tie. Phones
/// never resize, so they never win.
pub fn size_owner(stage: Option<u64>, viewers: &[Viewer]) -> Option<usize> {
    let (i, at) = viewers
        .iter()
        .enumerate()
        .filter(|(_, v)| v.kind != Kind::Phone)
        .filter_map(|(i, v)| v.active.map(|at| (i, at)))
        .fold(None, |best: Option<(usize, u64)>, (i, at)| match best {
            Some((_, b)) if b >= at => best,
            _ => Some((i, at)),
        })?;
    match stage {
        Some(s) if s >= at => None,
        _ => Some(i),
    }
}

/// The file of phones' push subscriptions, beside `portal.json`.
const PUSH_FILE: &str = "portal-push.json";

/// One phone's Web Push subscription, as the page's `PushSubscription`
/// gives it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushSub {
    pub endpoint: String,
    pub p256dh: String,
    pub auth: String,
    /// The id of the phone that sent it. A push goes only to phones still
    /// paired, so forgetting a phone also stops its notifications.
    #[serde(default)]
    pub phone: String,
}

/// Every stored subscription, one per endpoint.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subs(pub Vec<PushSub>);

impl Subs {
    pub fn load(dir: &Path) -> Subs {
        std::fs::read_to_string(dir.join(PUSH_FILE))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, dir: &Path) -> io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let text = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        std::fs::write(dir.join(PUSH_FILE), text)
    }

    /// Forgets every phone's subscription, as forgetting every phone does.
    pub fn clear(dir: &Path) -> io::Result<()> {
        match std::fs::remove_file(dir.join(PUSH_FILE)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// Adds `sub`, replacing one with the same endpoint.
    pub fn add(&mut self, sub: PushSub) {
        self.remove(&sub.endpoint);
        self.0.push(sub);
    }

    pub fn remove(&mut self, endpoint: &str) {
        self.0.retain(|s| s.endpoint != endpoint);
    }

    /// A subscription from the phone's `{"endpoint","keys":{"p256dh","auth"}}`.
    pub fn parse(sub: &serde_json::Value) -> Option<PushSub> {
        let text = |v: Option<&serde_json::Value>| v?.as_str().map(str::to_string);
        let endpoint = text(sub.get("endpoint"))?;
        if !endpoint.starts_with("https://") {
            return None;
        }
        let keys = sub.get("keys")?;
        Some(PushSub {
            endpoint,
            p256dh: text(keys.get("p256dh"))?,
            auth: text(keys.get("auth"))?,
            phone: String::new(),
        })
    }
}

/// Who a VAPID token is for: the push service's origin, `https://host`
/// with any port, without the path.
pub fn push_audience(endpoint: &str) -> Option<String> {
    let rest = endpoint.strip_prefix("https://")?;
    let host = rest.split('/').next().filter(|h| !h.is_empty())?;
    Some(format!("https://{host}"))
}

/// The part of a VAPID JWT that is signed: header and claims, b64url,
/// joined by a dot. `exp` is in Unix seconds.
pub fn vapid_signing_input(aud: &str, exp: u64) -> String {
    let header = br#"{"typ":"JWT","alg":"ES256"}"#;
    let claims = serde_json::json!({
        "aud": aud,
        "exp": exp,
        "sub": "mailto:portal@horadric.dev",
    });
    format!(
        "{}.{}",
        b64url(header),
        b64url(claims.to_string().as_bytes())
    )
}

/// The `Authorization` header of a push: the JWT, its signature (`r || s`)
/// appended, and the public key.
pub fn vapid_authorization(signing_input: &str, signature: &[u8], vapid_pub: &str) -> String {
    format!(
        "vapid t={signing_input}.{}, k={vapid_pub}",
        b64url(signature)
    )
}

/// The relay's page, which shares its host: `wss://x` is `https://x`.
pub fn page_origin(relay: &str) -> String {
    let relay = relay.trim_end_matches('/');
    if let Some(rest) = relay.strip_prefix("wss://") {
        format!("https://{rest}")
    } else if let Some(rest) = relay.strip_prefix("ws://") {
        format!("http://{rest}")
    } else {
        relay.to_string()
    }
}

/// Writes a file only its owner may read where the system says who may
/// (a node's secret and keys sit in a home folder others may list), by
/// way of a file beside it, so a crash never leaves half of one.
pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = std::path::PathBuf::from(tmp);
    // A mode is only given to a file being made, so a leftover goes first.
    let _ = std::fs::remove_file(&tmp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut f = options.open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, path)
}

/// A PC's id: the first 32 hex characters of the SHA-256 of its secret.
/// The relay works it out the same way, so it stores nothing.
pub fn id(secret: &str) -> String {
    sha256(secret.as_bytes())[..16]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A relay frame between PC and relay: the channel, big endian, then the
/// payload.
pub fn frame(ch: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + payload.len());
    out.extend_from_slice(&ch.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

pub fn unframe(bytes: &[u8]) -> Option<(u32, &[u8])> {
    let (head, rest) = bytes.split_first_chunk::<4>()?;
    Some((u32::from_be_bytes(*head), rest))
}

/// Percent-encodes everything but the characters `encodeURIComponent`
/// leaves alone, so the page's `decodeURIComponent` reads it back.
pub fn uri_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Base64url without padding.
pub fn b64url(bytes: &[u8]) -> String {
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | (*b as u32) << (16 - 8 * i));
        for i in 0..=chunk.len() {
            out.push(B64[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

/// Reads base64url, padded or not, `None` on anything else.
pub fn unb64url(s: &str) -> Option<Vec<u8>> {
    let s = s.trim_end_matches('=');
    let mut out = Vec::new();
    let (mut acc, mut bits) = (0u32, 0);
    for c in s.bytes() {
        let v = B64.iter().position(|&b| b == c)? as u32;
        acc = acc << 6 | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    (bits < 6).then_some(out)
}

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// SHA-256, small and slow, for an id worked out once. Not worth a crate.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for block in msg.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(block[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7]
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [
                t1.wrapping_add(t2),
                v[0],
                v[1],
                v[2],
                v[3].wrapping_add(t1),
                v[4],
                v[5],
                v[6],
            ];
        }
        for (a, b) in h.iter_mut().zip(v) {
            *a = a.wrapping_add(b);
        }
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// What a phone calls a phase. It only needs to know what wants the human.
pub fn phase_word(phase: &Phase) -> &'static str {
    match phase {
        Phase::Working => "working",
        Phase::Waiting(_) => "waiting",
        Phase::Idle | Phase::Done | Phase::Paused => "idle",
        Phase::Ended => "ended",
    }
}

/// One session as the list on a phone shows it. `paused` is a session with
/// no live host, which the phone offers to resume. A session that waits on
/// the human says what it asks; one whose program said it waits, with no
/// hook to say on what, asks for input in its own words.
pub fn session_entry(s: &Session, project: &str, paused: bool) -> Value {
    let paused = paused || matches!(s.phase, Phase::Paused);
    let line = if paused && s.last_line.is_empty() {
        "paused".to_string()
    } else {
        s.last_line.clone()
    };
    let mut entry = json!({
        "id": s.id,
        "name": s.label(),
        "project": project,
        "phase": phase_word(&s.phase),
        "line": line,
        "paused": paused,
        // When it took its phase, Unix seconds, so a brother's tile keeps
        // its age when that brother's client starts again.
        "since": unix_secs(s.since),
        // An older brother offers handoff only for a Claude Code session,
        // and reads this to know one.
        "agent": "claude",
        "shell": s.shell,
        "talked": s.prompted && s.claude_session_id.is_some(),
    });
    // Only then is what it changed its own, not a whole checkout's.
    if s.worktree.is_some() {
        entry["worktree"] = json!(true);
    }
    if let Some(model) = s.status.as_ref().and_then(Status::model_label) {
        // A phone is told a model server answers, as the tile is.
        entry["model"] = match s.backend.is_local() {
            true => json!(crate::folio::models::shown(&s.backend, &model)),
            false => json!(model),
        };
    }
    if !paused && s.phase.asks() {
        let ask = s
            .ask
            .clone()
            .unwrap_or_else(|| Ask::input(&s.last_line, s.since));
        entry["ask"] = ask.to_json();
    }
    entry
}

/// The account's limits as the usage window lists them, for the
/// `sessions` message: each row's name, how much of it is used at `now`
/// in whole percent, and when it starts over. Whole percent, since every
/// reply moves the fraction and each move sends the list again.
pub fn limits_entry(rows: &[(String, Limit)], now: u64) -> Value {
    let list: Vec<Value> = rows
        .iter()
        .map(|(name, limit)| {
            let (used, left) = limit.at(now);
            let mut row = json!({"name": name, "used": used.round().max(0.0) as u64});
            if let Some(left) = left {
                row["resets_at"] = json!(now + left);
            }
            row
        })
        .collect();
    Value::Array(list)
}

/// The Claude accounts kept for switching, for the `sessions` message:
/// who each is, never a token. `live` is the one logged in now, and
/// `switching` the one a switch waits to reach with how many sessions it
/// waits for. Null with no account at all, as with an API key.
pub fn account_entry(
    accounts: &Accounts,
    live: Option<&str>,
    switching: Option<(&str, usize)>,
) -> Value {
    if accounts.list.is_empty() {
        return Value::Null;
    }
    let list: Vec<Value> = accounts
        .list
        .iter()
        .map(|a| {
            let mut row =
                json!({"id": a.id, "email": a.email, "live": live == Some(a.id.as_str())});
            if let Some(plan) = a.plan() {
                row["plan"] = json!(plan);
            }
            if let Some(org) = a.org_name.as_deref().filter(|o| !a.is_personal_org(o)) {
                row["org"] = json!(org);
            }
            row
        })
        .collect();
    let mut entry = json!({"list": list});
    if let Some((to, waits)) = switching {
        entry["switching"] = json!({"to": to, "waits": waits});
    }
    entry
}

/// Where the model new sessions start on comes from, in Claude Code's own
/// order: a `--model` Horadric passes beats `ANTHROPIC_MODEL`, which beats
/// the `model` key of Claude Code's `settings.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelFrom {
    Horadric,
    Env,
    Settings,
    /// Nothing chose one, so Claude Code picks for the account's plan.
    Claude,
}

impl ModelFrom {
    fn word(self) -> &'static str {
        match self {
            ModelFrom::Horadric => "horadric",
            ModelFrom::Env => "env",
            ModelFrom::Settings => "settings",
            ModelFrom::Claude => "claude",
        }
    }
}

/// The model a session Horadric starts now runs on, and what chose it.
/// `chosen` is Horadric's own default, `env` the `ANTHROPIC_MODEL` it
/// passes on, `settings` the `model` in Claude Code's `settings.json`.
pub fn effective_model<'a>(
    chosen: Option<&'a str>,
    env: Option<&'a str>,
    settings: Option<&'a str>,
) -> (Option<&'a str>, ModelFrom) {
    let set = |v: Option<&'a str>| v.map(str::trim).filter(|v| !v.is_empty());
    if let Some(m) = set(chosen) {
        return (Some(m), ModelFrom::Horadric);
    }
    if let Some(m) = set(env) {
        return (Some(m), ModelFrom::Env);
    }
    if let Some(m) = set(settings) {
        return (Some(m), ModelFrom::Settings);
    }
    (None, ModelFrom::Claude)
}

/// The `--model` a session that chose none itself is resumed with, None
/// where what it starts with says it already. Without one Claude Code
/// resumes a conversation on the model it was saved on, and that may be
/// one the CLI fell back to by itself, which it then never leaves, or a
/// default the human has changed since.
///
/// This is the model a new session would get as far as Horadric can
/// read it, with one exception: where an organisation manages the model
/// outside the settings files (an admin console, MDM, a default set to
/// override its users), a new session gets the organisation's and a
/// resumed one gets this, since `--model` beats those.
pub fn resumed_model<'a>(
    chosen: Option<&'a str>,
    env: Option<&'a str>,
    settings: Option<&'a str>,
) -> Option<&'a str> {
    match effective_model(chosen, env, settings) {
        (_, ModelFrom::Horadric | ModelFrom::Env) => None,
        (model, ModelFrom::Settings) => model,
        (_, ModelFrom::Claude) => Some("default"),
    }
}

/// The `model` key of Claude Code's `settings.json`, as read.
pub fn settings_model(settings: &Value) -> Option<&str> {
    settings.get("model").and_then(Value::as_str)
}

/// The settings files a session in `dir` reads, in the order Claude Code
/// lets them win: the admin's `managed`, the project's local ones, the
/// project's, then the user's in `home`, the Claude home it runs with.
pub fn settings_files(managed: &Path, dir: &Path, home: &Path) -> [PathBuf; 4] {
    [
        managed.to_path_buf(),
        dir.join(".claude").join("settings.local.json"),
        dir.join(".claude").join("settings.json"),
        home.join("settings.json"),
    ]
}

/// The `ANTHROPIC_MODEL` of the `env` block and the `model` that
/// `settings` leave a session with, the files as read and in the order
/// they win. Each is taken from the first file that names it, so the two
/// may come from different files.
pub fn settings_models<'a>(
    settings: impl IntoIterator<Item = &'a Value>,
) -> (Option<&'a str>, Option<&'a str>) {
    let (mut env, mut model) = (None, None);
    for s in settings {
        env = env.or_else(|| s["env"]["ANTHROPIC_MODEL"].as_str());
        model = model.or_else(|| settings_model(s));
    }
    (env, model)
}

/// The model new sessions start on, for the `sessions` message: the
/// default picked in Horadric (`value`, null for none), the model that
/// runs then and what chose it, and the choices a phone may pick from.
/// `local` names the local model new sessions start on instead, if one is
/// chosen: `value` is null then, so each of Claude's is a change.
pub fn model_entry(
    chosen: Option<&str>,
    env: Option<&str>,
    settings: Option<&str>,
    local: Option<&str>,
) -> Value {
    let (chosen, model, from) = match local {
        Some(l) => (None, Some(l), ModelFrom::Horadric),
        None => {
            let (model, from) = effective_model(chosen, env, settings);
            (chosen, model, from)
        }
    };
    let name = |m: &str| {
        Setting::Model
            .choices()
            .iter()
            .find(|(v, _)| *v == m)
            .map_or_else(|| m.to_string(), |(_, n)| n.to_string())
    };
    let choices: Vec<Value> = Setting::Model
        .choices()
        .iter()
        .map(|(v, n)| json!({"value": v, "name": n}))
        .collect();
    json!({
        "value": chosen,
        "name": model.map_or_else(|| "Claude's default".to_string(), name),
        "from": from.word(),
        "choices": choices,
    })
}

/// A phone's `model_set` as a default for [`crate::usage::Defaults`]:
/// None for Claude's own default, else one of the models offered. A
/// model not on the list is refused, so a phone cannot start sessions on
/// a name Horadric never offered.
pub fn model_pick(msg: &Value) -> Result<Option<String>, String> {
    match &msg["value"] {
        Value::Null => Ok(None),
        Value::String(v) if Setting::Model.choices().iter().any(|(c, _)| c == v) => {
            Ok(Some(v.clone()))
        }
        _ => Err("That model is not offered here.".to_string()),
    }
}

/// `t` as Unix seconds, 0 before 1970.
pub fn unix_secs(t: std::time::SystemTime) -> u64 {
    t.duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The projects message: each as (path, name), in the tiles' order.
pub fn projects_message(projects: &[(String, String)]) -> Value {
    let list: Vec<Value> = projects
        .iter()
        .map(|(path, name)| json!({"path": path, "name": name}))
        .collect();
    json!({"t": "projects", "list": list})
}

/// A session in `now` that waits and did not in `before`: the edge a push
/// is sent on, so one already waiting does not push again. The push is
/// about this one. Of several, the same one every time.
pub fn newly_waiting(
    before: &std::collections::HashSet<String>,
    now: &std::collections::HashSet<String>,
) -> Option<String> {
    now.iter().filter(|id| !before.contains(*id)).min().cloned()
}

/// A cheap fingerprint, so an unchanged screen or list is not sent again.
pub fn fingerprint(v: &Value) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    v.to_string().hash(&mut h);
    h.finish()
}

/// The longest name a phone may give a session, in characters.
pub const NAME_MAX: usize = 80;

/// A name a phone gave a session, made fit for a tile: one line, at
/// most [`NAME_MAX`] characters. Empty gives the naming back to Claude.
pub fn session_name(raw: &str) -> String {
    let line: String = raw
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .take(NAME_MAX)
        .collect();
    line.trim_end().to_string()
}

/// Raw output carried by one `out` message. Base64 makes it a third
/// bigger, and the sealed frame must stay under the relay's 1 MB.
pub const OUT_CHUNK: usize = 256 * 1024;

/// A stream's output as `out` messages, `seq` the offset of the first
/// byte, each at most [`OUT_CHUNK`] raw. `reset` marks the start of a
/// replay, after which the viewer draws into a fresh terminal; it is sent
/// even when the replay is empty, so the viewer still starts over.
pub fn out_messages(id: &str, seq: u64, bytes: &[u8], reset: bool) -> Vec<Value> {
    let mut out: Vec<Value> = bytes
        .chunks(OUT_CHUNK)
        .scan(seq, |at, chunk| {
            let msg = json!({"t": "out", "id": id, "seq": *at, "b64": b64url(chunk)});
            *at += chunk.len() as u64;
            Some(msg)
        })
        .collect();
    if reset {
        if out.is_empty() {
            out.push(json!({"t": "out", "id": id, "seq": seq, "b64": ""}));
        }
        out[0]["reset"] = json!(true);
    }
    out
}

/// The size a session's pseudo terminal has now, for every viewer to
/// draw at.
pub fn size_message(id: &str, cols: u16, rows: u16) -> Value {
    json!({"t": "size", "id": id, "cols": cols, "rows": rows})
}

/// A size a viewer asked for, kept within what a terminal can be.
pub fn asked_size(msg: &Value) -> Option<(u16, u16)> {
    let n = |k: &str| {
        msg[k]
            .as_u64()
            .filter(|&n| (1..=1000).contains(&n))
            .map(|n| n as u16)
    };
    Some((n("cols")?, n("rows")?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WaitReason;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn sha256_matches_nist() {
        assert_eq!(
            hex(&sha256(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hex(&sha256(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        assert_eq!(
            hex(&sha256(&[b'a'; 1000])),
            "41edece42d63e8d9bf515a9ba6932e1c20cbc9f5a5d134645adb5db1b9737ea3"
        );
    }

    #[test]
    fn id_is_the_first_half_of_the_hash() {
        assert_eq!(id("abc"), "ba7816bf8f01cfea414140de5dae2223");
    }

    #[test]
    fn b64url_round_trips_every_length() {
        for n in 0..40u8 {
            let bytes: Vec<u8> = (0..n)
                .map(|i| i.wrapping_mul(37).wrapping_add(250))
                .collect();
            assert_eq!(unb64url(&b64url(&bytes)).unwrap(), bytes);
        }
        assert_eq!(b64url(b"\xfb\xff"), "-_8");
        assert_eq!(b64url(b"hello"), "aGVsbG8");
        assert_eq!(unb64url("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(unb64url("a+b"), None);
        assert_eq!(unb64url("a"), None);
    }

    #[test]
    fn frames_round_trip() {
        let f = frame(0x0102_0304, b"hi");
        assert_eq!(f, [1, 2, 3, 4, b'h', b'i']);
        assert_eq!(unframe(&f), Some((0x0102_0304, &b"hi"[..])));
        assert_eq!(unframe(&[1, 2, 3]), None);
        assert_eq!(unframe(&frame(BROADCAST, b"")), Some((BROADCAST, &b""[..])));
    }

    #[test]
    fn fresh_config_has_a_secret_and_no_phones() {
        let c = Config::fresh(&[0; 32]);
        assert!(c.enabled);
        assert_eq!(c.relay, DEFAULT_RELAY);
        assert_eq!(unb64url(&c.secret).unwrap(), vec![0; 32]);
        assert!(c.phones.is_empty() && c.ticket.is_none());
        assert_eq!(c.link("x"), None);
    }

    #[test]
    fn links_carry_the_ticket_in_the_fragment() {
        let mut c = Config::fresh(&[0; 32]);
        c.secret = "abc".into();
        c.open_ticket(&[0xfb; 32], 1000);
        let p = b64url(&[0xfb; 32]);
        assert_eq!(
            c.link("MY PC").unwrap(),
            format!(
                "https://portal.horadric.dev/#r=wss%3A%2F%2Fportal.horadric.dev\
                 &id=ba7816bf8f01cfea414140de5dae2223&p={p}&x=1300&n=MY%20PC"
            )
        );
        assert!(c
            .pair_url("x")
            .unwrap()
            .starts_with("https://portal.horadric.dev/pair.html#r="));
        assert_eq!(
            page_origin("ws://127.0.0.1:43201/"),
            "http://127.0.0.1:43201"
        );
    }

    #[test]
    fn a_phone_with_a_key_pair_gets_the_derived_key_and_a_bad_key_spends_no_ticket() {
        let mut c = Config::fresh(&[0; 32]);
        c.open_ticket(&[9; 32], 1000);
        assert_eq!(
            c.pair_keyed("a", &[1; 40], 1001, "PUB", |_| None),
            Paired::BadKey
        );
        let mut asked = String::new();
        let Paired::New(phone) = c.pair_keyed("a", &[1; 40], 1002, "PUB", |id| {
            asked = id.to_string();
            Some([7; 32])
        }) else {
            panic!("the ticket was spent by a bad key");
        };
        assert_eq!(asked, phone.id);
        assert_eq!(
            (phone.key, phone.public),
            (b64url(&[7; 32]), "PUB".to_string())
        );
        assert_eq!(
            c.pair_keyed("b", &[2; 40], 1003, "P2", |_| Some([8; 32])),
            Paired::Used
        );
    }

    #[test]
    fn an_upgrade_keeps_the_old_key_and_happens_once() {
        let mut c = Config::fresh(&[0; 32]);
        c.open_ticket(&[9; 32], 1000);
        let Paired::New(phone) = c.pair("a", &[1; 40], 1001) else {
            panic!();
        };
        assert!(!c.upgrade("nobody", "PUB", &[7; 32]));
        assert!(c.upgrade(&phone.id, "PUB", &[7; 32]));
        assert_eq!(c.phones[0].was, phone.key);
        assert_eq!(c.phones[0].key, b64url(&[7; 32]));
        assert!(!c.upgrade(&phone.id, "OTHER", &[8; 32]));
        assert_eq!(c.phones[0].public, "PUB");
    }

    #[test]
    fn a_ticket_pairs_one_phone_once_and_runs_out() {
        let mut c = Config::fresh(&[0; 32]);
        assert_eq!(c.pair("a", &[1; 40], 0), Paired::Expired);
        c.open_ticket(&[9; 32], 1000);
        assert_eq!(c.ticket_key(1299), Some([9; 32]));
        let Paired::New(phone) = c.pair("  iPhone, Safari ", &[1; 40], 1010) else {
            panic!("did not pair");
        };
        assert_eq!(phone.name, "iPhone, Safari");
        assert_eq!(key32(&phone.key), Some([1; 32]));
        assert_eq!((phone.paired, phone.seen), (1010, 1010));
        assert_eq!(c.phones, vec![phone]);
        // A second phone with the same code hears it was used, while the
        // code lasts, and then that it ran out.
        assert_eq!(c.pair("b", &[2; 40], 1020), Paired::Used);
        assert_eq!(c.ticket_key(1299), Some([9; 32]));
        assert_eq!(c.ticket_key(1300), None);
        assert_eq!(c.pair("b", &[2; 40], 1300), Paired::Expired);
        assert_eq!(c.phones.len(), 1);
        assert!(!c.drop_expired_ticket(1299));
        assert!(c.drop_expired_ticket(1300));
        assert!(c.ticket.is_none());
    }

    #[test]
    fn a_phone_without_a_name_is_a_phone() {
        let mut c = Config::fresh(&[0; 32]);
        c.open_ticket(&[9; 32], 0);
        let Paired::New(phone) = c.pair(" ", &[1; 40], 1) else {
            panic!("did not pair");
        };
        assert_eq!(phone.name, "Phone");
    }

    #[test]
    fn phones_unseen_for_thirty_days_are_forgotten() {
        let mut c = Config::fresh(&[0; 32]);
        for (i, seen) in [0, 100].into_iter().enumerate() {
            c.open_ticket(&[9; 32], seen);
            c.pair(&format!("p{i}"), &[i as u8; 40], seen);
        }
        assert!(c.forget_stale(STALE_SECS - 1).is_empty());
        assert_eq!(c.forget_stale(STALE_SECS).len(), 1);
        assert_eq!(c.phones.len(), 1);
        assert_eq!(c.phones[0].name, "p1");
    }

    #[test]
    fn only_paired_phones_are_pushed() {
        let mut c = Config::fresh(&[0; 32]);
        c.open_ticket(&[9; 32], 0);
        let Paired::New(phone) = c.pair("p", &[1; 40], 1) else {
            panic!("did not pair");
        };
        let sub = |e: &str, phone: &str| PushSub {
            endpoint: e.into(),
            p256dh: "k".into(),
            auth: "a".into(),
            phone: phone.into(),
        };
        let subs = Subs(vec![
            sub("https://p/1", &phone.id),
            sub("https://p/2", "gone"),
            sub("https://p/3", ""),
        ]);
        assert_eq!(c.paired_subs(&subs), vec![sub("https://p/1", &phone.id)]);
    }

    #[test]
    fn a_message_belongs_to_its_connection_and_comes_once() {
        let mut last = 0;
        let m = |s: &str, n: u64| serde_json::json!({"t":"input","s":s,"n":n});
        assert!(fresh_message(&m("S", 1), "S", &mut last));
        assert!(!fresh_message(&m("S", 1), "S", &mut last));
        assert!(fresh_message(&m("S", 5), "S", &mut last));
        assert!(!fresh_message(&m("S", 4), "S", &mut last));
        assert!(!fresh_message(&m("old", 9), "S", &mut last));
        assert!(!fresh_message(
            &serde_json::json!({"t":"input"}),
            "S",
            &mut last
        ));
        assert_eq!(last, 5);
    }

    #[test]
    fn a_hello_is_answered_in_the_clients_version() {
        let v = |h: serde_json::Value| answer_version(&h);
        assert_eq!(v(serde_json::json!({"t":"hello","v":2})), 2, "today's page");
        assert_eq!(v(serde_json::json!({"t":"hello","v":1})), 2, "as before v3");
        assert_eq!(v(serde_json::json!({"t":"hello"})), 2);
        assert_eq!(v(serde_json::json!({"t":"hello","v":3})), 3);
        assert_eq!(v(serde_json::json!({"t":"hello","v":9})), NEWEST);
    }

    #[test]
    fn a_hello_without_a_kind_is_a_phone() {
        let k = |h: serde_json::Value| Kind::of_hello(&h);
        assert_eq!(k(serde_json::json!({"t":"hello","v":2})), Kind::Phone);
        assert_eq!(k(serde_json::json!({"kind":"phone"})), Kind::Phone);
        assert_eq!(k(serde_json::json!({"kind":"brother"})), Kind::Brother);
        assert_eq!(k(serde_json::json!({"kind":"toaster"})), Kind::Phone);
    }

    #[test]
    fn the_viewer_that_typed_last_sets_the_size() {
        let brother = |active| Viewer {
            kind: Kind::Brother,
            active,
        };
        let phone = |active| Viewer {
            kind: Kind::Phone,
            active,
        };
        assert_eq!(size_owner(None, &[]), None, "the stage, alone");
        assert_eq!(size_owner(None, &[brother(None)]), None, "nobody typed");
        assert_eq!(size_owner(None, &[brother(Some(5))]), Some(0));
        assert_eq!(size_owner(Some(4), &[brother(Some(5))]), Some(0));
        assert_eq!(size_owner(Some(6), &[brother(Some(5))]), None);
        assert_eq!(
            size_owner(Some(5), &[brother(Some(5))]),
            None,
            "a tie stays"
        );
        assert_eq!(
            size_owner(
                Some(1),
                &[brother(Some(3)), brother(Some(7)), brother(None)]
            ),
            Some(1)
        );
        assert_eq!(
            size_owner(Some(1), &[brother(Some(7)), brother(Some(7))]),
            Some(0),
            "the first of a tie"
        );
        assert_eq!(
            size_owner(Some(1), &[phone(Some(9)), brother(Some(3))]),
            Some(1),
            "a phone never resizes"
        );
        assert_eq!(size_owner(None, &[phone(Some(9))]), None);
    }

    #[test]
    fn config_saves_and_loads() {
        let dir = std::env::temp_dir().join(format!("horadric-portal-{}", std::process::id()));
        let mut c = Config::fresh(&[3; 32]);
        c.open_ticket(&[4; 32], 7);
        c.pair("p", &[5; 40], 8);
        c.save(&dir).unwrap();
        assert_eq!(Config::load(&dir), Some(c));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(Config::load(&dir), None);
    }

    #[test]
    fn subs_add_replace_remove_and_persist() {
        let sub = |e: &str, k: &str| PushSub {
            endpoint: e.into(),
            p256dh: k.into(),
            auth: "a".into(),
            phone: String::new(),
        };
        let mut s = Subs::default();
        s.add(sub("https://p/1", "x"));
        s.add(sub("https://p/2", "x"));
        s.add(sub("https://p/1", "y"));
        assert_eq!(s.0.len(), 2);
        assert_eq!(s.0[1], sub("https://p/1", "y"));
        s.remove("https://p/2");
        assert_eq!(s.0, vec![sub("https://p/1", "y")]);
        let dir = std::env::temp_dir().join(format!("horadric-push-{}", std::process::id()));
        s.save(&dir).unwrap();
        assert_eq!(Subs::load(&dir), s);
        Subs::clear(&dir).unwrap();
        Subs::clear(&dir).unwrap();
        assert_eq!(Subs::load(&dir), Subs::default());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn subs_parse_the_page_json() {
        let v = serde_json::json!({"endpoint":"https://fcm.googleapis.com/fcm/send/abc",
            "keys":{"p256dh":"P","auth":"A"}});
        assert_eq!(
            Subs::parse(&v),
            Some(PushSub {
                endpoint: "https://fcm.googleapis.com/fcm/send/abc".into(),
                p256dh: "P".into(),
                auth: "A".into(),
                phone: String::new(),
            })
        );
        assert_eq!(
            Subs::parse(
                &serde_json::json!({"endpoint":"http://x/1","keys":{"p256dh":"P","auth":"A"}})
            ),
            None
        );
        assert_eq!(
            Subs::parse(&serde_json::json!({"endpoint":"https://x/1"})),
            None
        );
    }

    #[test]
    fn audience_is_the_endpoint_origin() {
        assert_eq!(
            push_audience("https://fcm.googleapis.com/fcm/send/abc").as_deref(),
            Some("https://fcm.googleapis.com")
        );
        assert_eq!(
            push_audience("https://web.push.apple.com:443/QX").as_deref(),
            Some("https://web.push.apple.com:443")
        );
        assert_eq!(push_audience("http://x/1"), None);
        assert_eq!(push_audience("https:///1"), None);
    }

    #[test]
    fn vapid_jwt_is_header_claims_signature() {
        let input = vapid_signing_input("https://push.example", 1_700_000_000);
        let (h, c) = input.split_once('.').unwrap();
        assert_eq!(unb64url(h).unwrap(), br#"{"typ":"JWT","alg":"ES256"}"#);
        let claims: serde_json::Value = serde_json::from_slice(&unb64url(c).unwrap()).unwrap();
        assert_eq!(claims["aud"], "https://push.example");
        assert_eq!(claims["exp"], 1_700_000_000u64);
        assert_eq!(claims["sub"], "mailto:portal@horadric.dev");
        assert_eq!(
            vapid_authorization("H.C", &[0xfb, 0xff], "PUB"),
            "vapid t=H.C.-_8, k=PUB"
        );
    }

    #[test]
    fn old_configs_load_and_their_shared_key_pairs_nothing() {
        let c: Config =
            serde_json::from_str(r#"{"enabled":true,"relay":"r","secret":"s","key":"k"}"#).unwrap();
        assert!(c.vapid_d.is_empty() && c.vapid_pub.is_empty());
        assert!(c.phones.is_empty() && c.ticket.is_none());
        assert!(!serde_json::to_string(&c).unwrap().contains("\"key\""));
    }

    #[test]
    fn phases_come_down_to_what_wants_the_human() {
        assert_eq!(phase_word(&Phase::Working), "working");
        assert_eq!(
            phase_word(&Phase::Waiting(WaitReason::Permission)),
            "waiting"
        );
        assert_eq!(phase_word(&Phase::Done), "idle");
        assert_eq!(phase_word(&Phase::Paused), "idle");
        assert_eq!(phase_word(&Phase::Ended), "ended");
    }

    #[test]
    fn unix_secs_counts_from_1970() {
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_millis(5_900);
        assert_eq!(unix_secs(t), 5);
        let before = std::time::UNIX_EPOCH - std::time::Duration::from_secs(1);
        assert_eq!(unix_secs(before), 0);
    }

    #[test]
    fn a_paused_session_says_so() {
        let mut s = Session::new("a1", "fix", "C:/p/x");
        s.phase = Phase::Paused;
        let e = session_entry(&s, "x", false);
        assert_eq!(e["line"], "paused");
        assert_eq!(e["paused"], true);
        assert_eq!(e["phase"], "idle");
        assert_eq!(e["project"], "x");
        assert_eq!(e["since"], unix_secs(s.since));
        assert_eq!(
            (e["agent"].as_str(), e["shell"].as_bool()),
            (Some("claude"), Some(false))
        );
    }

    #[test]
    fn a_session_without_a_host_is_paused_whatever_its_phase() {
        let s = Session::new("a1", "fix", "C:/p/x");
        assert_eq!(session_entry(&s, "x", true)["paused"], true);
        assert_eq!(session_entry(&s, "x", false)["paused"], false);
    }

    #[test]
    fn a_waiting_session_says_what_it_asks() {
        let mut s = Session::new("a1", "fix", "C:/p/x");
        assert!(session_entry(&s, "x", false).get("ask").is_none());
        s.phase = Phase::Waiting(WaitReason::Permission);
        s.ask = Some(Ask::permission(
            "Bash",
            Some(&json!({"command": "ls"})),
            false,
            s.since,
        ));
        let e = session_entry(&s, "x", false);
        assert_eq!(e["ask"]["kind"], "permission");
        assert_eq!(e["ask"]["detail"], "ls");
        assert!(session_entry(&s, "x", true).get("ask").is_none());
    }

    #[test]
    fn a_wait_no_hook_explained_asks_for_input_in_its_own_words() {
        let mut s = Session::new("a1", "fix", "C:/p/x");
        s.phase = Phase::Waiting(WaitReason::Input);
        s.last_line = "Which branch?".into();
        let e = session_entry(&s, "x", false);
        assert_eq!(e["ask"]["kind"], "input");
        assert_eq!(e["ask"]["detail"], "Which branch?");
        assert_eq!(e["ask"]["options"], json!([]));
        s.phase = Phase::Waiting(WaitReason::Error("rate_limit".into()));
        assert!(session_entry(&s, "x", false).get("ask").is_none());
    }

    #[test]
    fn a_session_names_its_model_once_known() {
        let mut s = Session::new("a1", "fix", "C:/p/x");
        assert!(session_entry(&s, "x", false).get("model").is_none());
        s.status = Some(Status {
            model: Some("Opus 5.5".into()),
            effort: Some("high".into()),
            ..Status::default()
        });
        assert_eq!(session_entry(&s, "x", false)["model"], "Opus 5.5 (high)");
        s.backend = crate::backend::Backend::Local {
            server: "http://localhost:11434".into(),
        };
        s.status = Some(Status {
            model: Some("qwen3-coder-30b".into()),
            ..Status::default()
        });
        assert_eq!(
            session_entry(&s, "x", false)["model"],
            "qwen3-coder-30b \u{b7} local"
        );
    }

    #[test]
    fn a_limit_past_its_reset_reads_empty_with_no_reset() {
        let row = |used, resets_at| Limit {
            used,
            resets_at,
            minutes: None,
        };
        let rows = [
            ("Session".to_string(), row(61.6, Some(1_000))),
            ("Week".to_string(), row(40.0, Some(100))),
            ("Spend".to_string(), row(12.0, None)),
        ];
        let e = limits_entry(&rows, 500);
        assert_eq!(
            e[0],
            json!({"name": "Session", "used": 62, "resets_at": 1_000})
        );
        assert_eq!(e[1], json!({"name": "Week", "used": 0}));
        assert_eq!(e[2], json!({"name": "Spend", "used": 12}));
    }

    #[test]
    fn projects_keep_their_order() {
        let m = projects_message(&[("C:/a".into(), "a".into()), ("C:/b".into(), "b".into())]);
        assert_eq!(m["t"], "projects");
        assert_eq!(m["list"][1]["name"], "b");
        assert_eq!(m["list"][0]["path"], "C:/a");
    }

    #[test]
    fn only_a_session_that_starts_waiting_pushes() {
        let set = |ids: &[&str]| ids.iter().map(|s| s.to_string()).collect();
        assert_eq!(newly_waiting(&set(&["a"]), &set(&["a"])), None);
        assert_eq!(
            newly_waiting(&set(&["a"]), &set(&["a", "b"])),
            Some("b".into())
        );
        assert_eq!(
            newly_waiting(&set(&["a"]), &set(&["d", "a", "c"])),
            Some("c".into())
        );
        assert_eq!(newly_waiting(&set(&["a", "b"]), &set(&["b"])), None);
    }

    #[test]
    fn a_name_from_the_phone_is_one_short_line() {
        assert_eq!(session_name("  Fix\nthe   login\t"), "Fix the login");
        assert_eq!(session_name("a\u{7}b"), "ab");
        assert_eq!(session_name("   "), "");
        assert_eq!(session_name(&"x".repeat(200)).chars().count(), NAME_MAX);
        let cut = format!("{} y", "x".repeat(NAME_MAX - 1));
        assert_eq!(session_name(&cut), "x".repeat(NAME_MAX - 1));
    }

    #[test]
    fn output_goes_in_chunks_that_fit_the_relay() {
        let bytes: Vec<u8> = (0..OUT_CHUNK * 2 + 10).map(|i| (i % 251) as u8).collect();
        let out = out_messages("s1", 100, &bytes, true);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0]["reset"], true);
        assert!(out[1].get("reset").is_none());
        let mut back = Vec::new();
        let mut at = 100;
        for m in &out {
            assert_eq!(m["t"], "out");
            assert_eq!(m["id"], "s1");
            assert_eq!(m["seq"], at);
            // The nonce, the tag and the channel come on top.
            assert!(m.to_string().len() < 1024 * 1024 - 64);
            let chunk = unb64url(m["b64"].as_str().unwrap()).unwrap();
            at += chunk.len() as u64;
            back.extend(chunk);
        }
        assert_eq!(back, bytes);
    }

    #[test]
    fn an_empty_replay_still_resets_and_no_output_sends_nothing() {
        let out = out_messages("s1", 7, b"", true);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["reset"], true);
        assert_eq!(out[0]["b64"], "");
        assert!(out_messages("s1", 7, b"", false).is_empty());
        assert_eq!(out_messages("s1", 7, b"hi", false)[0]["b64"], "aGk");
    }

    #[test]
    fn a_size_asked_for_is_a_terminal_size() {
        assert_eq!(asked_size(&json!({"cols": 80, "rows": 24})), Some((80, 24)));
        assert_eq!(asked_size(&json!({"cols": 0, "rows": 24})), None);
        assert_eq!(asked_size(&json!({"cols": 80})), None);
        assert_eq!(asked_size(&json!({"cols": 80, "rows": 70000})), None);
        assert_eq!(
            size_message("s1", 80, 24),
            json!({"t": "size", "id": "s1", "cols": 80, "rows": 24})
        );
    }

    #[test]
    fn a_private_file_is_written_whole_and_its_owners_alone() {
        let dir = std::env::temp_dir().join(format!("horadric-private-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("secret.json");
        write_private(&path, b"one").unwrap();
        write_private(&path, b"two").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"two");
        assert!(!dir.join("secret.json.tmp").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_account_entry_says_who_and_never_a_token() {
        let creds = json!({"claudeAiOauth": {"accessToken": "a-secret", "refreshToken": "r-secret",
            "subscriptionType": "team"}, "organizationUuid": "org-w"});
        let conf = json!({"oauthAccount": {"accountUuid": "u", "organizationUuid": "org-w",
            "emailAddress": "me@acme.test", "organizationName": "Acme"}});
        let work = crate::accounts::Account::capture(&creds, &conf).unwrap();
        let mut all = Accounts::default();
        all.remember(work);
        let entry = account_entry(&all, Some("u:org-w"), Some(("u:org-w", 2)));
        let row = &entry["list"][0];
        assert_eq!(row["email"], "me@acme.test");
        assert_eq!(row["plan"], "Team");
        assert_eq!(row["org"], "Acme");
        assert_eq!(row["live"], true);
        assert_eq!(entry["switching"]["waits"], 2);
        assert!(!entry.to_string().contains("secret"));
        assert!(account_entry(&Accounts::default(), None, None).is_null());
    }

    #[test]
    fn the_model_comes_from_horadric_then_the_env_then_settings() {
        assert_eq!(
            effective_model(Some("claude-opus-5-5"), Some("x"), Some("y")),
            (Some("claude-opus-5-5"), ModelFrom::Horadric)
        );
        assert_eq!(
            effective_model(None, Some("x"), Some("y")),
            (Some("x"), ModelFrom::Env)
        );
        assert_eq!(
            effective_model(None, Some(" "), Some("y")),
            (Some("y"), ModelFrom::Settings)
        );
        assert_eq!(effective_model(None, None, None), (None, ModelFrom::Claude));
        assert_eq!(
            settings_model(&json!({"model": "opus", "hooks": {}})),
            Some("opus")
        );
        let entry = model_entry(None, None, Some("claude-opus-5-5"), None);
        assert_eq!(entry["name"], "Opus 5.5");
        assert_eq!(entry["from"], "settings");
        assert!(entry["value"].is_null());
        let entry = model_entry(Some("claude-opus-5-5"), None, None, Some("qwen3:14b"));
        assert_eq!(entry["name"], "qwen3:14b");
        assert_eq!(entry["from"], "horadric");
        assert!(entry["value"].is_null());
    }

    #[test]
    fn a_resumed_session_is_told_the_model_a_new_one_would_get() {
        // Horadric's default is a flag already, and the variable beats
        // the saved model by itself.
        assert_eq!(resumed_model(Some("opus"), None, Some("y")), None);
        assert_eq!(resumed_model(None, Some("x"), Some("y")), None);
        assert_eq!(resumed_model(None, None, Some("y")), Some("y"));
        assert_eq!(resumed_model(None, None, None), Some("default"));
    }

    #[test]
    fn the_first_settings_file_to_name_a_model_wins() {
        let files = settings_files(
            Path::new("admin.json"),
            Path::new("project"),
            Path::new("town-home"),
        );
        let named = |p: &PathBuf| p.to_string_lossy().replace('\\', "/");
        assert_eq!(
            files.iter().map(named).collect::<Vec<_>>(),
            [
                "admin.json",
                "project/.claude/settings.local.json",
                "project/.claude/settings.json",
                // A town's own Claude home in place of the user's.
                "town-home/settings.json",
            ]
        );
        let admin = json!({"env": {"ANTHROPIC_MODEL": "admin-env"}});
        let local = json!({"model": "local", "env": {"OTHER": "x"}});
        let project = json!({"model": "project", "env": {"ANTHROPIC_MODEL": "project-env"}});
        let user = json!({"model": "user"});
        assert_eq!(
            settings_models([&admin, &local, &project, &user]),
            (Some("admin-env"), Some("local"))
        );
        assert_eq!(
            settings_models([&project, &user]),
            (Some("project-env"), Some("project"))
        );
        assert_eq!(settings_models([&user]), (None, Some("user")));
        // A file that was not there or not JSON is simply not in the list,
        // and a model that is no string names none.
        let odd = json!({"model": 5, "env": "no block"});
        assert_eq!(settings_models([&odd, &user]), (None, Some("user")));
        assert_eq!(settings_models([]), (None, None));
    }

    #[test]
    fn a_phone_picks_only_an_offered_model() {
        assert_eq!(model_pick(&json!({"value": null})), Ok(None));
        assert_eq!(
            model_pick(&json!({"value": "claude-opus-5-5"})),
            Ok(Some("claude-opus-5-5".to_string()))
        );
        assert!(model_pick(&json!({"value": "--dangerously-skip-permissions"})).is_err());
        assert!(model_pick(&json!({})).is_ok());
    }
}
