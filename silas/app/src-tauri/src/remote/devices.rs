use std::path::{Path, PathBuf};

use anyhow::Result;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

pub const DEFAULT_PORT: u16 = 8740;
pub const CODE_LIFETIME_MS: i64 = 10 * 60 * 1000;
pub const CODE_ATTEMPTS: u32 = 5;
/// A device that stays away this long has to pair again.
pub const UNUSED_LIFETIME_MS: i64 = 90 * 24 * 60 * 60 * 1000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    pub id: String,
    pub name: String,
    /// SHA-256 of the device's token; the token itself is never stored.
    pub token_hash: String,
    pub paired_at: i64,
    pub last_seen_at: i64,
    /// Security invariant: once a device has connected encrypted, its token is refused on an unencrypted connection.
    #[serde(default)]
    pub encrypted: bool,
}

/// What `remote.json` in the data folder holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Saved {
    pub enabled: bool,
    pub port: u16,
    pub devices: Vec<Device>,
    /// Whether other devices may connect without encryption, as phone browsers do. Until the person chooses,
    /// it stays open only while a device that paired without encryption is left.
    pub unencrypted: Option<bool>,
}

impl Default for Saved {
    fn default() -> Self {
        Self { enabled: false, port: DEFAULT_PORT, devices: Vec::new(), unencrypted: None }
    }
}

fn file(data_dir: &Path) -> PathBuf {
    data_dir.join("remote.json")
}

impl Saved {
    pub fn allows_unencrypted(&self) -> bool {
        self.unencrypted.unwrap_or_else(|| self.devices.iter().any(|d| !d.encrypted))
    }

    pub fn load(data_dir: &Path) -> Self {
        std::fs::read(file(data_dir)).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
    }

    pub fn save(&self, data_dir: &Path) -> Result<()> {
        std::fs::create_dir_all(data_dir)?;
        std::fs::write(file(data_dir), serde_json::to_vec_pretty(self)?)?;
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct Code {
    pub code: String,
    pub expires_at: i64,
    pub attempts_left: u32,
}

pub fn hash(token: &str) -> String {
    Sha256::digest(token.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

pub fn new_token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

pub fn new_code(now: i64) -> Code {
    let n = u32::from_le_bytes(Uuid::new_v4().as_bytes()[..4].try_into().unwrap_or_default()) % 1_000_000;
    Code { code: format!("{n:06}"), expires_at: now + CODE_LIFETIME_MS, attempts_left: CODE_ATTEMPTS }
}

#[derive(Debug, PartialEq, Eq)]
pub enum PairError {
    NoCode,
    Wrong,
}

/// Checks a typed pairing code. A right code is used up; too many wrong ones end it.
pub fn redeem(slot: &mut Option<Code>, typed: &str, now: i64) -> Result<(), PairError> {
    let Some(code) = slot.as_mut() else { return Err(PairError::NoCode) };
    if code.expires_at <= now {
        *slot = None;
        return Err(PairError::NoCode);
    }
    if constant_eq(code.code.as_bytes(), typed.trim().as_bytes()) {
        *slot = None;
        return Ok(());
    }
    code.attempts_left = code.attempts_left.saturating_sub(1);
    if code.attempts_left == 0 {
        *slot = None;
    }
    Err(PairError::Wrong)
}

pub fn constant_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub fn find_by_token<'a>(devices: &'a mut [Device], token: &str) -> Option<&'a mut Device> {
    let wanted = hash(token);
    devices.iter_mut().find(|d| constant_eq(d.token_hash.as_bytes(), wanted.as_bytes()))
}

/// What a computer that paired a device answers to the nonce that device sends when it looks for it.
pub fn proof(token_hash: &str, nonce: &str) -> String {
    hash(&format!("silas-hello:{token_hash}:{nonce}"))
}

/// Like `proof`, but tied to the certificate the device sees, so nobody in between can pass it off as their own.
/// The device then trusts that certificate.
pub fn secure_proof(token_hash: &str, nonce: &str, fingerprint: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(token_hash.as_bytes()).expect("HMAC takes a key of any length");
    mac.update(format!("silas-tls:{nonce}:{fingerprint}").as_bytes());
    mac.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect()
}

pub fn is_nonce(nonce: &str) -> bool {
    nonce.len() == 32 && nonce.bytes().all(|b| b.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_works_once_and_ends_after_too_many_wrong_tries() {
        let mut slot = Some(new_code(0));
        let right = slot.as_ref().unwrap().code.clone();
        assert_eq!(right.len(), 6);
        assert_eq!(redeem(&mut slot, &right, 1), Ok(()));
        assert_eq!(redeem(&mut slot, &right, 2), Err(PairError::NoCode));

        let mut slot = Some(new_code(0));
        let right = slot.as_ref().unwrap().code.clone();
        let wrong = if right == "000000" { "000001" } else { "000000" };
        for _ in 0..CODE_ATTEMPTS {
            assert_eq!(redeem(&mut slot, wrong, 1), Err(PairError::Wrong));
        }
        assert_eq!(redeem(&mut slot, &right, 1), Err(PairError::NoCode));
    }

    #[test]
    fn an_expired_code_is_refused() {
        let mut slot = Some(new_code(0));
        let right = slot.as_ref().unwrap().code.clone();
        assert_eq!(redeem(&mut slot, &right, CODE_LIFETIME_MS), Err(PairError::NoCode));
    }

    #[test]
    fn devices_are_found_by_their_token_and_only_the_hash_is_saved() {
        let token = new_token();
        assert_eq!(token.len(), 64);
        let mut devices = vec![Device { id: "d".into(), name: "Phone".into(), token_hash: hash(&token), paired_at: 0, last_seen_at: 0, encrypted: false }];
        assert!(find_by_token(&mut devices, &token).is_some());
        assert!(find_by_token(&mut devices, &new_token()).is_none());

        let dir = tempfile::tempdir().unwrap();
        let saved = Saved { enabled: true, port: 9000, devices: devices.clone(), unencrypted: Some(false) };
        saved.save(dir.path()).unwrap();
        assert_eq!(Saved::load(dir.path()), saved);
        assert!(!std::fs::read_to_string(file(dir.path())).unwrap().contains(&token));
    }

    /// The Android app computes the same proof; its ComputerTest checks this same value.
    #[test]
    fn a_proof_is_the_one_the_phone_app_expects() {
        assert_eq!(proof(&hash("token"), "00112233445566778899aabbccddeeff"), "33ed3f15cc0bcad3147293ec3efd52d00538dcdb67fe72b4fe5364eaf5cc3fe4");
        assert_eq!(
            secure_proof(&hash("token"), "00112233445566778899aabbccddeeff", &hash("certificate")),
            "09cc0ca403c0042cafb9a2bc9f27cab639d3749d6ee81a838c6b6128642a5744"
        );
        assert!(is_nonce("00112233445566778899aabbccddeeff"));
        assert!(!is_nonce("0011"));
        assert!(!is_nonce("00112233445566778899aabbccddee:f"));
    }

    #[test]
    fn unencrypted_connections_close_once_every_device_is_encrypted() {
        let old = r#"{"enabled":true,"port":8740,"devices":[{"id":"d","name":"Phone","tokenHash":"h","pairedAt":0,"lastSeenAt":0}]}"#;
        let mut saved: Saved = serde_json::from_str(old).unwrap();
        assert!(saved.allows_unencrypted());
        saved.devices[0].encrypted = true;
        assert!(!saved.allows_unencrypted());
        assert!(!Saved::default().allows_unencrypted());
        saved.unencrypted = Some(true);
        assert!(saved.allows_unencrypted());
    }
}
