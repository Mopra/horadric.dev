//! The updater: the check for a newer release, its download, and the
//! crypto behind both through Windows CNG: SHA-256, and ECDSA P-256 to sign a release manifest
//! and check it. No crate for it, since `bcrypt.dll` already does both (see
//! "The updater" in docs/PLAN.md).
//!
//! A private key is kept as `x`, `y` and `d`, 32 bytes each; a public key
//! as `x` and `y`. CNG wants them behind a `BCRYPT_ECCKEY_BLOB` header,
//! which is added here and never stored.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use horadric_core::release::{self, hex, Manifest, Signed, PUBLIC_KEY_LEN, SIGNATURE_LEN};
use horadric_core::usage;
use windows::core::PCWSTR;
use windows::Win32::Foundation::NTSTATUS;
use windows::Win32::Security::Cryptography::{
    BCryptCloseAlgorithmProvider, BCryptDestroyKey, BCryptExportKey, BCryptFinalizeKeyPair,
    BCryptGenerateKeyPair, BCryptHash, BCryptImportKeyPair, BCryptOpenAlgorithmProvider,
    BCryptSignHash, BCryptVerifySignature, BCRYPT_ALG_HANDLE, BCRYPT_ECCPRIVATE_BLOB,
    BCRYPT_ECCPUBLIC_BLOB, BCRYPT_ECDSA_P256_ALGORITHM, BCRYPT_ECDSA_PRIVATE_P256_MAGIC,
    BCRYPT_ECDSA_PUBLIC_P256_MAGIC, BCRYPT_FLAGS, BCRYPT_KEY_HANDLE,
    BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS, BCRYPT_SHA256_ALGORITHM,
};

const COORD: usize = 32;
pub const PRIVATE_KEY_LEN: usize = 3 * COORD;

/// A key pair made by [`generate`]: `x || y || d`.
pub struct PrivateKey(pub [u8; PRIVATE_KEY_LEN]);

impl PrivateKey {
    pub fn public(&self) -> [u8; PUBLIC_KEY_LEN] {
        let mut out = [0; PUBLIC_KEY_LEN];
        out.copy_from_slice(&self.0[..PUBLIC_KEY_LEN]);
        out
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        let raw: [u8; PRIVATE_KEY_LEN] = bytes
            .try_into()
            .map_err(|_| format!("a key is {PRIVATE_KEY_LEN} bytes, not {}", bytes.len()))?;
        Ok(Self(raw))
    }
}

fn check(status: NTSTATUS, what: &str) -> Result<(), String> {
    if status.is_ok() {
        Ok(())
    } else {
        Err(format!("{what} failed: NTSTATUS {:#010x}", status.0))
    }
}

/// An open CNG algorithm, closed on drop.
struct Algorithm(BCRYPT_ALG_HANDLE);

impl Algorithm {
    fn open(id: PCWSTR) -> Result<Self, String> {
        let mut handle = BCRYPT_ALG_HANDLE::default();
        let status = unsafe {
            BCryptOpenAlgorithmProvider(
                &mut handle,
                id,
                PCWSTR::null(),
                BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS(0),
            )
        };
        check(status, "BCryptOpenAlgorithmProvider")?;
        Ok(Self(handle))
    }
}

impl Drop for Algorithm {
    fn drop(&mut self) {
        unsafe {
            let _ = BCryptCloseAlgorithmProvider(self.0, 0);
        }
    }
}

/// A CNG key, destroyed on drop.
struct Key(BCRYPT_KEY_HANDLE);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            let _ = BCryptDestroyKey(self.0);
        }
    }
}

pub fn sha256(data: &[u8]) -> Result<[u8; 32], String> {
    let alg = Algorithm::open(BCRYPT_SHA256_ALGORITHM)?;
    let mut out = [0u8; 32];
    check(
        unsafe { BCryptHash(alg.0, None, data, &mut out) },
        "BCryptHash",
    )?;
    Ok(out)
}

/// The header CNG puts in front of a P-256 key: a magic number, then the
/// length of one coordinate.
fn blob(magic: u32, key: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + key.len());
    out.extend_from_slice(&magic.to_le_bytes());
    out.extend_from_slice(&(COORD as u32).to_le_bytes());
    out.extend_from_slice(key);
    out
}

fn import(alg: &Algorithm, kind: PCWSTR, blob: &[u8]) -> Result<Key, String> {
    let mut handle = BCRYPT_KEY_HANDLE::default();
    let status = unsafe { BCryptImportKeyPair(alg.0, None, kind, &mut handle, blob, 0) };
    check(status, "BCryptImportKeyPair")?;
    Ok(Key(handle))
}

pub fn generate() -> Result<PrivateKey, String> {
    let alg = Algorithm::open(BCRYPT_ECDSA_P256_ALGORITHM)?;
    let mut handle = BCRYPT_KEY_HANDLE::default();
    check(
        unsafe { BCryptGenerateKeyPair(alg.0, &mut handle, 256, 0) },
        "BCryptGenerateKeyPair",
    )?;
    let key = Key(handle);
    check(
        unsafe { BCryptFinalizeKeyPair(key.0, 0) },
        "BCryptFinalizeKeyPair",
    )?;
    let mut exported = [0u8; 8 + PRIVATE_KEY_LEN];
    let mut len = 0u32;
    check(
        unsafe {
            BCryptExportKey(
                key.0,
                None,
                BCRYPT_ECCPRIVATE_BLOB,
                Some(&mut exported),
                &mut len,
                0,
            )
        },
        "BCryptExportKey",
    )?;
    if len as usize != exported.len() {
        return Err(format!("BCryptExportKey gave {len} bytes"));
    }
    PrivateKey::from_bytes(&exported[8..])
}

/// Signs the SHA-256 of `data`, giving `r || s`.
pub fn sign(key: &PrivateKey, data: &[u8]) -> Result<[u8; SIGNATURE_LEN], String> {
    let alg = Algorithm::open(BCRYPT_ECDSA_P256_ALGORITHM)?;
    let key = import(
        &alg,
        BCRYPT_ECCPRIVATE_BLOB,
        &blob(BCRYPT_ECDSA_PRIVATE_P256_MAGIC, &key.0),
    )?;
    let hash = sha256(data)?;
    let mut out = [0u8; SIGNATURE_LEN];
    let mut len = 0u32;
    check(
        unsafe {
            BCryptSignHash(
                key.0,
                None,
                &hash,
                Some(&mut out),
                &mut len,
                BCRYPT_FLAGS(0),
            )
        },
        "BCryptSignHash",
    )?;
    if len as usize != SIGNATURE_LEN {
        return Err(format!("BCryptSignHash gave {len} bytes"));
    }
    Ok(out)
}

/// Whether `signature` is `public`'s signature over `data`. Anything that
/// goes wrong on the way, a malformed key included, is a no.
pub fn verify(public: &[u8], data: &[u8], signature: &[u8]) -> bool {
    if public.len() != PUBLIC_KEY_LEN || signature.len() != SIGNATURE_LEN {
        return false;
    }
    let Ok(alg) = Algorithm::open(BCRYPT_ECDSA_P256_ALGORITHM) else {
        return false;
    };
    let Ok(key) = import(
        &alg,
        BCRYPT_ECCPUBLIC_BLOB,
        &blob(BCRYPT_ECDSA_PUBLIC_P256_MAGIC, public),
    ) else {
        return false;
    };
    let Ok(hash) = sha256(data) else {
        return false;
    };
    unsafe { BCryptVerifySignature(key.0, None, &hash, signature, BCRYPT_FLAGS(0)) }.is_ok()
}

/// A manifest is a few hundred bytes. Anything much larger is not one.
const MANIFEST_LIMIT: usize = 64 * 1024;

/// Fetches the manifest at `url` and checks it was signed by the trusted
/// key. The manifest when it offers a version newer than `current`, None
/// when this build is up to date. Blocks, so it runs on a thread.
pub fn look(url: &str, current: &str) -> Result<Option<Manifest>, String> {
    let body = crate::net::get(url, MANIFEST_LIMIT)?;
    let text = String::from_utf8(body).map_err(|_| "the manifest is not UTF-8".to_string())?;
    let env = std::env::var("HORADRIC_UPDATE_KEY").ok();
    let key = release::trusted_key(cfg!(debug_assertions), env.as_deref());
    let key = release::base64_decode(&key).ok_or("the trusted key is not base64")?;
    let manifest = verify_manifest(&key, &text)?;
    Ok(release::is_update(&manifest.version, current).then_some(manifest))
}

/// Where an admin's settings for Claude Code live on Windows. They win
/// over the user's, so an update turned off there stays off.
pub(crate) const MANAGED_SETTINGS: &str = r"C:\Program Files\ClaudeCode\managed-settings.json";

/// Updates Claude Code itself with `claude update`, as an interactive
/// session does on its own. A Folio runs it headless, and headless never
/// updates, so without this the CLI, and with it the models `initialize`
/// offers, stay at the last version a terminal session updated to (seen
/// 2026-12-21: 2.1.334 from 19 days before, without the 5.6 models).
/// Skipped when the human turned Claude Code's updates off. Blocks, so it
/// runs on a thread.
pub fn update_claude() -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let settings: Vec<String> = [
        crate::inventory::claude_dir().join("settings.json"),
        PathBuf::from(MANAGED_SETTINGS),
    ]
    .iter()
    .filter_map(|p| fs::read_to_string(p).ok())
    .collect();
    let settings: Vec<&str> = settings.iter().map(String::as_str).collect();
    if usage::claude_updates_off(|name| std::env::var(name).ok(), &settings) {
        return Ok(());
    }
    if UPDATING.swap(true, Ordering::AcqRel) {
        return Ok(());
    }
    struct Done;
    impl Drop for Done {
        fn drop(&mut self) {
            UPDATING.store(false, Ordering::Release);
        }
    }
    let _done = Done;
    let program = crate::console::claude_program().ok_or("claude is not installed")?;
    let mut command = std::process::Command::new(program);
    command
        .arg("update")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);
    for name in crate::console::inherited_env(crate::console::under_claude()) {
        command.env_remove(name);
    }
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    let mut stderr = child.stderr.take();
    let said = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(e) = stderr.as_mut() {
            let _ = std::io::Read::read_to_string(e, &mut s);
        }
        s
    });
    let began = Instant::now();
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(status) => break status,
            None if began.elapsed() < CLAUDE_UPDATE_LIMIT => {
                std::thread::sleep(Duration::from_millis(200));
            }
            None => {
                // By the tree: the installer it starts would otherwise
                // run on, holding the pipe and the next update's lock.
                let _ = std::process::Command::new("taskkill")
                    .args(["/T", "/F", "/PID", &child.id().to_string()])
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .creation_flags(CREATE_NO_WINDOW)
                    .status();
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "stopped after {} seconds",
                    CLAUDE_UPDATE_LIMIT.as_secs()
                ));
            }
        }
    };
    match status.success() {
        true => Ok(()),
        false => Err(said.join().unwrap_or_default().trim().to_string()),
    }
}

/// How long `claude update` may take. A download of the CLI takes well
/// under a minute; one stuck on the network must not hold the next check.
const CLAUDE_UPDATE_LIMIT: Duration = Duration::from_secs(5 * 60);

/// Whether a `claude update` is running, so a check asked for by hand
/// while the daily one still runs starts no second one.
static UPDATING: AtomicBool = AtomicBool::new(false);

/// A release binary is a few megabytes. This leaves room to grow and
/// still stops a server that never ends its answer.
const BINARY_LIMIT: usize = 256 * 1024 * 1024;

/// Downloads the verified `manifest`'s binaries, and the extras it
/// carries that this install lacks, into
/// `%LOCALAPPDATA%\Horadric\updates\<version>` and gives the `horadric.exe`
/// there, for `reload`. Blocks, so it runs on a thread.
pub fn download(manifest_url: &str, manifest: &Manifest) -> Result<PathBuf, String> {
    let dir = crate::store::local_dir()
        .ok_or("cannot find %LOCALAPPDATA%")?
        .join("updates");
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let installed = exe.parent().ok_or("cannot find this binary's folder")?;
    fetch_into(&dir, installed, manifest_url, manifest, |url| {
        crate::net::get(url, BINARY_LIMIT)
    })
}

/// [`download`] with the fetching handed in. Both binaries are fetched
/// and checked against their hashes in memory, and only when both match
/// is anything written, so nothing under `updates` was ever not what the
/// signed manifest names.
///
/// The extras ([`release::EXTRAS`], Parakeet's runtime) are optional: one
/// that fails to come or to match is left out and the update goes on,
/// since without it dictation only stays on Whisper. One `installed`
/// already holds with the signed hash is not fetched, as they change far
/// less often than the binaries; `reload` then leaves it where it is.
fn fetch_into(
    updates: &Path,
    installed: &Path,
    manifest_url: &str,
    manifest: &Manifest,
    get: impl Fn(&str) -> Result<Vec<u8>, String>,
) -> Result<PathBuf, String> {
    // The version names a folder, so it must be one parse accepts.
    release::parse_version(&manifest.version)
        .ok_or_else(|| format!("version `{}` is not x.y.z", manifest.version))?;
    let mut bodies = Vec::new();
    for (name, want) in release::binary_hashes(manifest)? {
        let url = release::download_url(manifest_url, &manifest.version, name)
            .ok_or_else(|| format!("no URL for {name} beside {manifest_url}"))?;
        let body = get(&url)?;
        let got = hex(&sha256(&body)?);
        if got != want {
            return Err(format!(
                "{name} does not match the signed release ({got}, not {want})"
            ));
        }
        bodies.push((name, body));
    }
    for (name, want) in release::extra_hashes(manifest) {
        if fs::read(installed.join(name)).is_ok_and(|b| sha256(&b).is_ok_and(|h| hex(&h) == want)) {
            continue;
        }
        let got = release::download_url(manifest_url, &manifest.version, name)
            .ok_or_else(|| format!("no URL for {name}"))
            .and_then(|url| get(&url))
            .and_then(|body| match sha256(&body) {
                Ok(h) if hex(&h) == want => Ok(body),
                Ok(h) => Err(format!(
                    "{name} does not match the signed release ({}, not {want})",
                    hex(&h)
                )),
                Err(e) => Err(e),
            });
        match got {
            Ok(body) => bodies.push((name, body)),
            Err(e) => eprintln!("horadric: update goes on without {name}: {e}"),
        }
    }
    let dir = updates.join(&manifest.version);
    // A download broken off earlier may have left a part behind.
    if dir.exists() {
        fs::remove_dir_all(&dir).map_err(|e| format!("cannot clear {}: {e}", dir.display()))?;
    }
    fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    for (name, body) in &bodies {
        let path = dir.join(name);
        fs::write(&path, body).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    }
    Ok(dir.join(release::BINARIES[0]))
}

/// Signs a manifest and gives `latest.json`.
pub fn sign_manifest(key: &PrivateKey, manifest: &Manifest) -> Result<String, String> {
    let signature = sign(key, &manifest.signed_bytes())?;
    Ok(manifest.to_json(&signature))
}

/// Reads `latest.json` and gives its manifest only if `public` signed it.
pub fn verify_manifest(public: &[u8], text: &str) -> Result<Manifest, String> {
    let Signed {
        manifest,
        signature,
    } = release::parse(text)?;
    if verify(public, &manifest.signed_bytes(), &signature) {
        Ok(manifest)
    } else {
        Err("the signature does not match".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horadric_core::release::{hex, is_update, File};

    fn manifest() -> Manifest {
        Manifest {
            version: "0.2.0".into(),
            notes: "Notes".into(),
            files: vec![
                File {
                    name: "horadric.exe".into(),
                    sha256: hex(&sha256(b"one").unwrap()),
                },
                File {
                    name: "horadricw.exe".into(),
                    sha256: hex(&sha256(b"two").unwrap()),
                },
            ],
        }
    }

    #[test]
    fn sha256_matches_the_standard() {
        assert_eq!(
            hex(&sha256(b"").unwrap()),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex(&sha256(b"abc").unwrap()),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn a_good_signature_passes() {
        let key = generate().unwrap();
        let text = sign_manifest(&key, &manifest()).unwrap();
        assert_eq!(verify_manifest(&key.public(), &text), Ok(manifest()));
    }

    #[test]
    fn another_key_fails() {
        let key = generate().unwrap();
        let other = generate().unwrap();
        let text = sign_manifest(&key, &manifest()).unwrap();
        assert!(verify_manifest(&other.public(), &text).is_err());
    }

    #[test]
    fn a_flipped_byte_fails() {
        let key = generate().unwrap();
        let data = manifest().signed_bytes();
        let signature = sign(&key, &data).unwrap();
        assert!(verify(&key.public(), &data, &signature));
        for i in [0, data.len() / 2, data.len() - 1] {
            let mut changed = data.clone();
            changed[i] ^= 1;
            assert!(!verify(&key.public(), &changed, &signature), "byte {i}");
        }
        for i in [0, 31, 32, 63] {
            let mut changed = signature;
            changed[i] ^= 1;
            assert!(
                !verify(&key.public(), &data, &changed),
                "signature byte {i}"
            );
        }
    }

    #[test]
    fn a_changed_version_fails() {
        let key = generate().unwrap();
        let text = sign_manifest(&key, &manifest()).unwrap();
        let changed = text.replace("\"0.2.0\"", "\"9.0.0\"");
        assert_ne!(changed, text);
        assert!(verify_manifest(&key.public(), &changed).is_err());
    }

    #[test]
    fn a_changed_hash_fails() {
        let key = generate().unwrap();
        let text = sign_manifest(&key, &manifest()).unwrap();
        let old = hex(&sha256(b"two").unwrap());
        let changed = text.replace(&old, &hex(&sha256(b"evil").unwrap()));
        assert!(verify_manifest(&key.public(), &changed).is_err());
    }

    #[test]
    fn an_older_signed_version_is_not_an_update() {
        let key = generate().unwrap();
        let mut old = manifest();
        old.version = "0.1.0".into();
        let text = sign_manifest(&key, &old).unwrap();
        let verified = verify_manifest(&key.public(), &text).unwrap();
        assert!(!is_update(&verified.version, "0.1.0"));
        assert!(!is_update(&verified.version, "0.2.0"));
        assert!(is_update(&verified.version, "0.0.9"));
    }

    #[test]
    fn a_malformed_public_key_fails_without_a_panic() {
        let key = generate().unwrap();
        let data = b"data";
        let signature = sign(&key, data).unwrap();
        assert!(!verify(&[0u8; PUBLIC_KEY_LEN], data, &signature));
        assert!(!verify(&key.public()[..32], data, &signature));
    }

    /// A folder of its own under the temp folder, gone when dropped.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("horadric-update-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            Scratch(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const URL: &str = "http://127.0.0.1:8123/latest.json";

    fn serve(url: &str) -> Result<Vec<u8>, String> {
        match url {
            "http://127.0.0.1:8123/horadric.exe" => Ok(b"one".to_vec()),
            "http://127.0.0.1:8123/horadricw.exe" => Ok(b"two".to_vec()),
            "http://127.0.0.1:8123/DirectML.dll" => Ok(b"dml".to_vec()),
            "http://127.0.0.1:8123/onnxruntime.dll" => Ok(b"ort".to_vec()),
            other => Err(format!("404 {other}")),
        }
    }

    /// [`manifest`] carrying the runtime too, as a release signed now does.
    fn with_runtime() -> Manifest {
        let mut m = manifest();
        for (name, body) in [("DirectML.dll", b"dml"), ("onnxruntime.dll", b"ort")] {
            m.files.push(File {
                name: name.into(),
                sha256: hex(&sha256(body).unwrap()),
            });
        }
        m
    }

    /// An install folder that holds nothing.
    fn nothing_installed(scratch: &Scratch) -> PathBuf {
        scratch.0.join("installed")
    }

    #[test]
    fn the_runtime_comes_with_the_binaries() {
        let scratch = Scratch::new("runtime");
        let installed = nothing_installed(&scratch);
        fetch_into(&scratch.0, &installed, URL, &with_runtime(), serve).unwrap();
        let dir = scratch.0.join("0.2.0");
        assert_eq!(fs::read(dir.join("DirectML.dll")).unwrap(), b"dml");
        assert_eq!(fs::read(dir.join("onnxruntime.dll")).unwrap(), b"ort");
    }

    #[test]
    fn a_runtime_already_installed_is_not_fetched_again() {
        let scratch = Scratch::new("kept");
        let installed = scratch.0.join("installed");
        fs::create_dir_all(&installed).unwrap();
        fs::write(installed.join("onnxruntime.dll"), b"ort").unwrap();
        let asked = std::cell::RefCell::new(Vec::new());
        let get = |url: &str| {
            asked.borrow_mut().push(url.to_string());
            serve(url)
        };
        fetch_into(&scratch.0, &installed, URL, &with_runtime(), get).unwrap();
        let dir = scratch.0.join("0.2.0");
        assert!(!asked
            .borrow()
            .iter()
            .any(|u| u.ends_with("/onnxruntime.dll")));
        assert!(!dir.join("onnxruntime.dll").exists());
        assert!(dir.join("DirectML.dll").exists());
    }

    #[test]
    fn a_bad_or_missing_runtime_does_not_stop_the_update() {
        let scratch = Scratch::new("badruntime");
        let installed = nothing_installed(&scratch);
        let get = |url: &str| {
            if url.ends_with("/DirectML.dll") {
                Ok(b"evil".to_vec())
            } else if url.ends_with("/onnxruntime.dll") {
                Err("404".to_string())
            } else {
                serve(url)
            }
        };
        let exe = fetch_into(&scratch.0, &installed, URL, &with_runtime(), get).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"one");
        let dir = scratch.0.join("0.2.0");
        assert!(!dir.join("DirectML.dll").exists());
        assert!(!dir.join("onnxruntime.dll").exists());
    }

    #[test]
    fn an_old_manifest_still_updates_the_binaries() {
        let scratch = Scratch::new("oldmanifest");
        let installed = nothing_installed(&scratch);
        let asked = std::cell::RefCell::new(Vec::new());
        let get = |url: &str| {
            asked.borrow_mut().push(url.to_string());
            serve(url)
        };
        fetch_into(&scratch.0, &installed, URL, &manifest(), get).unwrap();
        assert_eq!(asked.borrow().len(), 2);
    }

    #[test]
    fn a_matching_download_lands_in_its_version_folder() {
        let scratch = Scratch::new("good");
        let exe = fetch_into(
            &scratch.0,
            &nothing_installed(&scratch),
            URL,
            &manifest(),
            serve,
        )
        .unwrap();
        assert_eq!(exe, scratch.0.join("0.2.0").join("horadric.exe"));
        assert_eq!(fs::read(&exe).unwrap(), b"one");
        assert_eq!(
            fs::read(scratch.0.join("0.2.0").join("horadricw.exe")).unwrap(),
            b"two"
        );
    }

    #[test]
    fn a_wrong_binary_writes_nothing() {
        let scratch = Scratch::new("bad");
        let evil = |url: &str| {
            if url.ends_with("/horadricw.exe") {
                Ok(b"evil".to_vec())
            } else {
                serve(url)
            }
        };
        let e = fetch_into(
            &scratch.0,
            &nothing_installed(&scratch),
            URL,
            &manifest(),
            evil,
        )
        .unwrap_err();
        assert!(e.contains("horadricw.exe does not match"), "{e}");
        assert!(!scratch.0.join("0.2.0").exists());
    }

    #[test]
    fn a_failed_fetch_writes_nothing() {
        let scratch = Scratch::new("gone");
        let other = "http://127.0.0.1:8123/x/latest.json";
        let e = fetch_into(
            &scratch.0,
            &nothing_installed(&scratch),
            other,
            &manifest(),
            serve,
        )
        .unwrap_err();
        assert!(e.starts_with("404"), "{e}");
        assert!(!scratch.0.exists());
    }

    #[test]
    fn an_old_part_is_replaced() {
        let scratch = Scratch::new("part");
        let dir = scratch.0.join("0.2.0");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("horadric.exe"), b"half").unwrap();
        fs::write(dir.join("stray.exe"), b"x").unwrap();
        fetch_into(
            &scratch.0,
            &nothing_installed(&scratch),
            URL,
            &manifest(),
            serve,
        )
        .unwrap();
        assert_eq!(fs::read(dir.join("horadric.exe")).unwrap(), b"one");
        assert!(!dir.join("stray.exe").exists());
    }

    #[test]
    fn a_version_that_is_a_path_is_refused() {
        let scratch = Scratch::new("path");
        let mut m = manifest();
        m.version = "..".into();
        assert!(fetch_into(&scratch.0, &nothing_installed(&scratch), URL, &m, serve).is_err());
        assert!(!scratch.0.exists());
    }

    #[test]
    fn a_key_survives_its_bytes() {
        let key = generate().unwrap();
        let again = PrivateKey::from_bytes(&key.0).unwrap();
        let signature = sign(&again, b"x").unwrap();
        assert!(verify(&key.public(), b"x", &signature));
        assert!(PrivateKey::from_bytes(&key.0[1..]).is_err());
    }
}
