//! Web Push from a machine without CNG: what `horadric-ui`'s
//! `portal_push` does on the PC, so a node can tell the phone a session
//! waits while the PC is off. The body is encrypted to the phone's own key
//! (RFC 8291 over RFC 8188's `aes128gcm`) and the request signed with VAPID
//! (RFC 8292). The framing and the JWT's text are `horadric_core`'s, the
//! same the PC uses, so both make byte for byte the same push; only the
//! ECDH, the AES-GCM and the signature differ, through `p256` and `ring`
//! here.
//!
//! Building a request and sending it are apart, so what is sent can be
//! looked at without a network.

use std::time::{SystemTime, UNIX_EPOCH};

use horadric_core::portal::{
    b64url, push_audience, unb64url, vapid_authorization, vapid_signing_input, PushSub,
};
use horadric_core::webpush;

use crate::ecdh::{self, Private};
use crate::{ecdsa, http};

/// How long a token holds, as on the PC. Push services refuse more than
/// 24 hours.
const TOKEN_SECS: u64 = 12 * 3600;

/// A push service answers with a line or nothing; more is not an answer
/// worth keeping in memory.
const ANSWER_LIMIT: usize = 64 * 1024;

/// One push as plain data: a POST to `url` with these headers and body.
/// `Content-Length` is left to whoever sends it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// The VAPID key pair from the two halves `portal.json` keeps, `vapid_pub`
/// (the 65 byte point) and `vapid_d` (the scalar), both b64url. `None`
/// when either is malformed or the point is not the scalar's, since a
/// push service would refuse every token signed with such a pair.
pub fn vapid_key(vapid_pub: &str, vapid_d: &str) -> Option<Private> {
    let point = unb64url(vapid_pub)?;
    let d: [u8; 32] = unb64url(vapid_d)?.try_into().ok()?;
    let pair = ecdh::from_scalar(&d)?;
    (ecdh::public(&pair)[..] == point[..]).then_some(pair)
}

/// The `Authorization` header for one endpoint: a token for that push
/// service alone, good from `now` (Unix seconds) for twelve hours.
pub fn authorization(vapid: &Private, endpoint: &str, now: u64) -> Option<String> {
    let input = vapid_signing_input(&push_audience(endpoint)?, now + TOKEN_SECS);
    let signature = ecdsa::sign(vapid, input.as_bytes())?;
    Some(vapid_authorization(
        &input,
        &signature,
        &b64url(&ecdh::public(vapid)),
    ))
}

/// The `aes128gcm` body of `plain` for the subscription keys `p256dh` and
/// `auth` (b64url, as the browser gives them), under a key pair and salt
/// of its own so no two pushes share a secret. `None` when the keys are
/// malformed or the payload does not fit one record.
pub fn encrypt(p256dh: &str, auth: &str, plain: &[u8]) -> Option<Vec<u8>> {
    let mut salt = [0u8; 16];
    crate::random(&mut salt);
    encrypt_with(
        &unb64url(p256dh)?,
        &unb64url(auth)?,
        plain,
        &ecdh::pair(),
        &salt,
    )
}

/// [`encrypt`] with the randomness given, so it can be held against the
/// RFC's vector. Never call it with a key pair or salt used before.
pub fn encrypt_with(
    ua_public: &[u8],
    auth: &[u8],
    plain: &[u8],
    as_private: &Private,
    salt: &[u8; 16],
) -> Option<Vec<u8>> {
    if plain.len() > webpush::MAX_PLAIN || auth.len() != 16 {
        return None;
    }
    let secret = ecdh::agree(as_private, ua_public).ok()?;
    let as_public = ecdh::public(as_private);
    let keys = webpush::derive(&secret, auth, ua_public, &as_public, salt);
    let mut body = webpush::header(salt, &as_public);
    body.extend_from_slice(&crate::gcm(&keys.cek, &keys.nonce, &webpush::pad(plain)));
    Some(body)
}

/// The push of `payload` to `sub`, signed with `vapid`, which the push
/// service may hold for `ttl` seconds while the phone is out of reach.
/// `None` when the endpoint is not HTTPS or the key cannot sign. An empty
/// payload, or a subscription it cannot be encrypted for, gives the empty
/// push, as the PC sends it: the phone then says only that a session
/// waits.
pub fn request(sub: &PushSub, vapid: &Private, payload: &[u8], ttl: u32) -> Option<Request> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let mut salt = [0u8; 16];
    crate::random(&mut salt);
    request_with(sub, vapid, payload, ttl, now, &ecdh::pair(), &salt)
}

/// [`request`] with the clock and the randomness given.
pub fn request_with(
    sub: &PushSub,
    vapid: &Private,
    payload: &[u8],
    ttl: u32,
    now: u64,
    as_private: &Private,
    salt: &[u8; 16],
) -> Option<Request> {
    let authorization = authorization(vapid, &sub.endpoint, now)?;
    let body = (!payload.is_empty())
        .then(|| {
            encrypt_with(
                &unb64url(&sub.p256dh)?,
                &unb64url(&sub.auth)?,
                payload,
                as_private,
                salt,
            )
        })
        .flatten()
        .unwrap_or_default();
    let mut headers = vec![
        ("TTL".to_string(), ttl.to_string()),
        ("Urgency".to_string(), "high".to_string()),
    ];
    if !body.is_empty() {
        headers.push(("Content-Encoding".into(), "aes128gcm".into()));
        headers.push(("Content-Type".into(), "application/octet-stream".into()));
    }
    headers.push(("Authorization".into(), authorization));
    Some(Request {
        url: sub.endpoint.clone(),
        headers,
        body,
    })
}

/// Sends a push and gives the service's status, whatever it is. Blocks
/// for as long as the service takes, so call it off any thread that must
/// not wait.
pub fn send(request: &Request) -> Result<u32, String> {
    // The token names its holder to the push service; it never goes out
    // in the clear, whatever built the request.
    if !request.url.starts_with("https://") {
        return Err("a push endpoint is HTTPS".into());
    }
    let headers: Vec<(&str, &str)> = request
        .headers
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    http::request("POST", &request.url, &headers, &request.body, ANSWER_LIMIT).map(|a| a.status)
}

/// Whether a status says the subscription is no more, so the caller
/// drops it instead of pushing to it forever.
pub fn gone(status: u32) -> bool {
    matches!(status, 404 | 410)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 8291, Appendix A: the application server's key pair, the user
    /// agent's key pair and auth, the salt, and the body they make. The
    /// same values `portal_push`'s tests hold the CNG side against.
    const AS_PUBLIC: &str =
        "BP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A8";
    const AS_PRIVATE: &str = "yfWPiYE-n46HLnH0KqZOF1fJJU3MYrct3AELtAQ-oRw";
    const UA_PUBLIC: &str =
        "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4";
    const UA_PRIVATE: &str = "q1dXpw3UpT5VOmu_cf_v6ih07Aems3njxI-JWgLcM94";
    const AUTH: &str = "BTBZMqHH6r4Tts7J_aSIgg";
    const SALT: &str = "DGv6ra1nlYgDCS1FRnbzlw";
    const PLAIN: &[u8] = b"When I grow up, I want to be a watermelon";
    const BODY: &str = "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPTpK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN";

    const TEST_PAYLOAD: &str = r#"{"id":"x","project":"test","title":"Allow Bash?","body":"test · a push by hand","waiting":1}"#;

    fn pair_of(d: &str) -> Private {
        let d: [u8; 32] = unb64url(d).unwrap().try_into().unwrap();
        ecdh::from_scalar(&d).unwrap()
    }

    fn salt() -> [u8; 16] {
        unb64url(SALT).unwrap().try_into().unwrap()
    }

    fn sub() -> PushSub {
        PushSub {
            endpoint: "https://push.example/send/abc?x=1".into(),
            p256dh: UA_PUBLIC.into(),
            auth: AUTH.into(),
            phone: String::new(),
        }
    }

    #[test]
    fn encrypts_the_rfc_8291_message() {
        assert_eq!(b64url(&ecdh::public(&pair_of(AS_PRIVATE))), AS_PUBLIC);
        let body = encrypt_with(
            &unb64url(UA_PUBLIC).unwrap(),
            &unb64url(AUTH).unwrap(),
            PLAIN,
            &pair_of(AS_PRIVATE),
            &salt(),
        )
        .unwrap();
        assert_eq!(b64url(&body), BODY);
    }

    /// Opens a body as the phone's browser would, with the RFC's user
    /// agent key, so a push under a fresh key pair and salt is checked too.
    fn open_as_phone(body: &[u8]) -> Option<Vec<u8>> {
        let ua = pair_of(UA_PRIVATE);
        let (salt, rest) = body.split_at(16);
        assert_eq!(rest[..4], webpush::RECORD.to_be_bytes());
        let (as_public, cipher) = rest[5..].split_at(rest[4] as usize);
        let secret = ecdh::agree(&ua, as_public).unwrap();
        let keys = webpush::derive(
            &secret,
            &unb64url(AUTH).unwrap(),
            &ecdh::public(&ua),
            as_public,
            salt,
        );
        let mut sealed = keys.nonce.to_vec();
        sealed.extend_from_slice(cipher);
        let mut plain = crate::open(&keys.cek, &sealed)?;
        assert_eq!(plain.pop(), Some(2));
        Some(plain)
    }

    #[test]
    fn a_fresh_push_opens_on_the_phone() {
        assert_eq!(b64url(&ecdh::public(&pair_of(UA_PRIVATE))), UA_PUBLIC);
        assert_eq!(
            open_as_phone(&unb64url(BODY).unwrap()).unwrap(),
            PLAIN.to_vec()
        );
        let body = encrypt(UA_PUBLIC, AUTH, TEST_PAYLOAD.as_bytes()).unwrap();
        assert_eq!(open_as_phone(&body).unwrap(), TEST_PAYLOAD.as_bytes());
        let mut bent = body.clone();
        *bent.last_mut().unwrap() ^= 1;
        assert_eq!(open_as_phone(&bent), None);
    }

    #[test]
    fn fresh_pushes_differ_and_bad_keys_give_none() {
        let a = encrypt(UA_PUBLIC, AUTH, b"x").unwrap();
        let b = encrypt(UA_PUBLIC, AUTH, b"x").unwrap();
        assert_ne!(a, b);
        assert_eq!(a.len(), 86 + 2 + 16);
        assert!(encrypt("nope", AUTH, b"x").is_none());
        assert!(encrypt(UA_PUBLIC, "AAAA", b"x").is_none());
        assert!(encrypt(UA_PUBLIC, AUTH, &vec![b'a'; webpush::MAX_PLAIN + 1]).is_none());
        assert!(encrypt(UA_PUBLIC, AUTH, &vec![b'a'; webpush::MAX_PLAIN]).is_some());
    }

    #[test]
    fn the_vapid_token_says_what_was_asked_and_verifies() {
        let vapid = ecdh::pair();
        let public = ecdh::public(&vapid);
        let auth = authorization(&vapid, &sub().endpoint, 1_000).unwrap();
        let rest = auth.strip_prefix("vapid t=").unwrap();
        let (jwt, k) = rest.split_once(", k=").unwrap();
        assert_eq!(unb64url(k).unwrap(), public);
        let (input, sig) = jwt.rsplit_once('.').unwrap();
        assert!(ecdsa::verify(
            &public,
            input.as_bytes(),
            &unb64url(sig).unwrap()
        ));
        assert!(!ecdsa::verify(
            &ecdh::public(&ecdh::pair()),
            input.as_bytes(),
            &unb64url(sig).unwrap()
        ));
        let (header, claims) = input.split_once('.').unwrap();
        let header: serde_json::Value =
            serde_json::from_slice(&unb64url(header).unwrap()).unwrap();
        assert_eq!(header, serde_json::json!({"typ": "JWT", "alg": "ES256"}));
        let claims: serde_json::Value =
            serde_json::from_slice(&unb64url(claims).unwrap()).unwrap();
        assert_eq!(
            claims,
            serde_json::json!({
                "aud": "https://push.example",
                "exp": 1_000 + 12 * 3600,
                "sub": "mailto:portal@horadric.dev",
            })
        );
        assert_eq!(authorization(&vapid, "http://push.example/abc", 1_000), None);
    }

    #[test]
    fn the_vapid_key_reads_from_its_two_halves() {
        let vapid = ecdh::pair();
        let (public, d) = (b64url(&ecdh::public(&vapid)), b64url(&vapid[64..]));
        assert_eq!(vapid_key(&public, &d), Some(vapid));
        let other = b64url(&ecdh::public(&ecdh::pair()));
        assert_eq!(vapid_key(&other, &d), None);
        assert_eq!(vapid_key(&public, ""), None);
        assert_eq!(vapid_key("", &d), None);
    }

    fn header<'a>(request: &'a Request, name: &str) -> Option<&'a str> {
        request
            .headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    #[test]
    fn a_request_carries_the_body_and_its_headers() {
        let vapid = ecdh::pair();
        let r = request_with(
            &sub(),
            &vapid,
            PLAIN,
            3600,
            1_000,
            &pair_of(AS_PRIVATE),
            &salt(),
        )
        .unwrap();
        assert_eq!(r.url, "https://push.example/send/abc?x=1");
        assert_eq!(b64url(&r.body), BODY);
        assert_eq!(header(&r, "TTL"), Some("3600"));
        assert_eq!(header(&r, "Urgency"), Some("high"));
        assert_eq!(header(&r, "Content-Encoding"), Some("aes128gcm"));
        assert_eq!(
            header(&r, "Content-Type"),
            Some("application/octet-stream")
        );
        assert!(header(&r, "Authorization")
            .unwrap()
            .starts_with("vapid t="));
        assert_eq!(header(&r, "Content-Length"), None);

        let fresh = request(&sub(), &vapid, TEST_PAYLOAD.as_bytes(), 60).unwrap();
        assert_eq!(
            open_as_phone(&fresh.body).unwrap(),
            TEST_PAYLOAD.as_bytes()
        );
        assert_eq!(header(&fresh, "TTL"), Some("60"));
    }

    #[test]
    fn a_push_that_cannot_be_encrypted_goes_empty() {
        let vapid = ecdh::pair();
        let empty = request(&sub(), &vapid, b"", 3600).unwrap();
        assert!(empty.body.is_empty());
        assert_eq!(header(&empty, "Content-Encoding"), None);
        assert_eq!(header(&empty, "Content-Type"), None);
        assert!(header(&empty, "Authorization").is_some());
        let mut keyless = sub();
        keyless.p256dh = "nope".into();
        assert!(request(&keyless, &vapid, PLAIN, 3600)
            .unwrap()
            .body
            .is_empty());
        let mut plain = sub();
        plain.endpoint = "http://push.example/abc".into();
        assert_eq!(request(&plain, &vapid, PLAIN, 3600), None);
        let mut bent = vapid;
        bent[5] ^= 1;
        assert_eq!(request(&sub(), &bent, PLAIN, 3600), None);
    }

    #[test]
    fn only_gone_subscriptions_are_dropped() {
        assert!(gone(404) && gone(410));
        assert!(!gone(201) && !gone(429) && !gone(500) && !gone(403));
        let clear = Request {
            url: "http://push.example/abc".into(),
            headers: Vec::new(),
            body: Vec::new(),
        };
        assert!(send(&clear).is_err());
    }

    /// Posts to a real push service, by hand: `PUSH_ENDPOINT=https://...
    /// PUSH_P256DH=... PUSH_AUTH=... VAPID_PUB=... VAPID_D=... cargo test
    /// -p horadric-link posts_to_a_push_service -- --ignored --nocapture`.
    /// The VAPID pair must be the one the subscription was made with.
    #[test]
    #[ignore]
    fn posts_to_a_push_service() {
        let var = |name: &str| std::env::var(name).unwrap_or_default();
        let Some(vapid) = vapid_key(&var("VAPID_PUB"), &var("VAPID_D")) else {
            return;
        };
        let sub = PushSub {
            endpoint: var("PUSH_ENDPOINT"),
            p256dh: var("PUSH_P256DH"),
            auth: var("PUSH_AUTH"),
            phone: String::new(),
        };
        let request = request(&sub, &vapid, TEST_PAYLOAD.as_bytes(), 3600).unwrap();
        println!("STATUS {:?}", send(&request));
    }
}
