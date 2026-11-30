//! The Rust port of `internal/vault`.
//!
//! Envelope encryption for provider credentials. A random data-encryption key
//! (DEK) encrypts the secret; the master key — a KEK — encrypts the DEK.
//! Rotating the master key therefore only re-wraps the (small) wrapped-DEK:
//! no secret is decrypted and re-encrypted, and ciphertext stays
//! byte-identical.
//!
//! Losing the master key makes every sealed credential permanently
//! unrecoverable. Back `ROUTER_MASTER_KEY` up the same way as the database
//! file it protects.

use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
#[allow(deprecated)]
use aes_gcm::aead::AeadInPlace;
use base64::{engine::general_purpose, Engine as _};
use rand::RngCore;

/// Environment variable naming the base64 32-byte key-encryption key.
pub const MASTER_KEY_ENV: &str = "ROUTER_MASTER_KEY";

/// Retired key so a rotation stays reversible.
pub const PREVIOUS_MASTER_KEY_ENV: &str = "ROUTER_MASTER_KEY_PREVIOUS";

/// Required master-key and DEK length: AES-256.
pub const KEY_SIZE: usize = 32;

/// Returned by `seal` when no master key is configured.
pub const ERR_DISABLED: &str = "vault: no master key configured";

/// Returned by `open` when GCM authentication fails.
pub const ERR_TAMPERED: &str = "vault: authentication failed";

const ERR_NO_MASTER_KEY: &str = "no master key configured";

/// Vault seals and opens credentials with envelope encryption.
///
/// The zero value is not usable; build one with [`new`], [`new_from_env`] or
/// [`new_disabled`].
#[derive(Clone, Default)]
pub struct Vault {
    current: Option<Vec<u8>>,
    previous: Option<Vec<u8>>,
}

impl Vault {
    /// Builds an enabled vault from a 32-byte master key.
    pub fn new(master_key: &[u8]) -> Result<Self, String> {
        if master_key.len() != KEY_SIZE {
            return Err(format!(
                "vault.new: master key must be {} bytes, got {}",
                KEY_SIZE,
                master_key.len()
            ));
        }
        Ok(Self {
            current: Some(master_key.to_vec()),
            previous: None,
        })
    }

    /// Returns a vault that never seals. Reads pass through plaintext.
    pub fn new_disabled() -> Self {
        Self {
            current: None,
            previous: None,
        }
    }

    /// Reports whether `seal` actually encrypts.
    pub fn enabled(&self) -> bool {
        self.current.as_ref().map(|k| k.len() == KEY_SIZE).unwrap_or(false)
    }

    /// Encrypts plaintext under a fresh random DEK wrapped under the master
    /// key. Returns `(wrapped_dek, ciphertext)`, both base64 text.
    pub fn seal(&self, plaintext: &str) -> Result<(String, String), String> {
        if !self.enabled() {
            return Err(ERR_DISABLED.to_string());
        }
        let mut dek = [0u8; KEY_SIZE];
        rand::thread_rng().fill_bytes(&mut dek);

        let sealed = seal_with(&dek, plaintext.as_bytes())?;
        let wrapped = seal_with(self.current.as_deref().unwrap(), &dek)?;

        Ok((
            general_purpose::STANDARD.encode(&wrapped),
            general_purpose::STANDARD.encode(&sealed),
        ))
    }

    /// Reverses [`seal`]. Unwraps the DEK with the master key (falling back to
    /// the retired one), then decrypts the ciphertext.
    pub fn open(&self, wrapped_dek: &str, ciphertext: &str) -> Result<String, String> {
        if wrapped_dek.is_empty() {
            return Ok(ciphertext.to_string());
        }
        if self.current.is_none() && self.previous.is_none() {
            return Err(ERR_DISABLED.to_string());
        }
        let dek = self.unwrap_dek(wrapped_dek)?;
        let raw = decode_base64(ciphertext)
            .map_err(|e| format!("vault.open: {e}"))?;
        let plain = open_with(&dek, &raw)
            .map_err(|e| format!("vault.open: {e}"))?;
        Ok(String::from_utf8_lossy(&plain).to_string())
    }

    /// Installs a new master key and retires the current one into the previous
    /// slot.
    pub fn rotate(&mut self, new_master_key: &[u8]) -> Result<(), String> {
        if !self.enabled() {
            return Err(ERR_DISABLED.to_string());
        }
        if new_master_key.len() != KEY_SIZE {
            return Err(format!(
                "vault.rotate: master key must be {} bytes, got {}",
                KEY_SIZE,
                new_master_key.len()
            ));
        }
        self.previous = self.current.clone();
        self.current = Some(new_master_key.to_vec());
        Ok(())
    }

    /// Re-encrypts an already-wrapped DEK under `new_master_key`. The
    /// ciphertext is untouched.
    pub fn rewrap(&self, wrapped_dek: &str, new_master_key: &[u8]) -> Result<String, String> {
        if !self.enabled() {
            return Err(ERR_DISABLED.to_string());
        }
        if new_master_key.len() != KEY_SIZE {
            return Err(format!(
                "vault.rewrap: master key must be {} bytes, got {}",
                KEY_SIZE,
                new_master_key.len()
            ));
        }
        let dek = self.unwrap_dek(wrapped_dek)?;
        let wrapped = seal_with(new_master_key, &dek)?;
        Ok(general_purpose::STANDARD.encode(&wrapped))
    }

    /// Opens the wrapped DEK with the current master key, then the retired one.
    fn unwrap_dek(&self, wrapped_dek: &str) -> Result<Vec<u8>, String> {
        let raw = decode_base64(wrapped_dek)
            .map_err(|e| format!("vault.unwrap_dek: {e}"))?;
        let current = self.current.as_deref();
        if let Some(key) = current {
            if let Ok(dek) = open_with(key, &raw) {
                return Ok(dek);
            }
        }
        if let Some(previous) = self.previous.as_deref() {
            if let Ok(dek) = open_with(previous, &raw) {
                return Ok(dek);
            }
        }
        Err(format!("vault.unwrap_dek: {ERR_TAMPERED}"))
    }
}

/// AES-256-GCM encrypts plaintext under key, returning nonce || sealed.
#[allow(deprecated)]
fn seal_with(key: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, String> {
    let gcm = new_gcm(key)?;
    let mut nonce_bytes = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);
    let mut buffer = plaintext.to_vec();
    gcm.encrypt_in_place(nonce, &[], &mut buffer)
        .map_err(|_| ERR_TAMPERED.to_string())?;
    let mut out = Vec::with_capacity(nonce_bytes.len() + buffer.len());
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&buffer);
    Ok(out)
}

/// Reverses [`seal_with`].
#[allow(deprecated)]
fn open_with(key: &[u8], sealed: &[u8]) -> Result<Vec<u8>, String> {
    let gcm = new_gcm(key)?;
    if sealed.len() < 12 {
        return Err(ERR_TAMPERED.to_string());
    }
    let nonce = Nonce::from_slice(&sealed[..12]);
    let mut buffer = sealed[12..].to_vec();
    gcm.decrypt_in_place(nonce, &[], &mut buffer)
        .map_err(|_| ERR_TAMPERED.to_string())?;
    Ok(buffer)
}

fn new_gcm(key: &[u8]) -> Result<Aes256Gcm, String> {
    Aes256Gcm::new_from_slice(key).map_err(|e| format!("new cipher: {e}"))
}

fn decode_base64(s: &str) -> Result<Vec<u8>, String> {
    let raw = general_purpose::STANDARD
        .decode(s.trim())
        .map_err(|e| format!("decode base64: {e}"))?;
    Ok(raw)
}

/// Decodes a base64 32-byte master key supplied by an operator.
pub fn decode_master_key(encoded: &str) -> Result<Vec<u8>, String> {
    let raw = encoded.trim();
    if raw.is_empty() {
        return Err(ERR_NO_MASTER_KEY.to_string());
    }
    let key = decode_base64(raw)?;
    if key.len() != KEY_SIZE {
        return Err(format!(
            "master key must decode to {} bytes, got {}",
            KEY_SIZE,
            key.len()
        ));
    }
    Ok(key)
}

/// Decodes one base64 32-byte key out of the environment.
fn master_key_from_env(name: &str) -> Result<Vec<u8>, String> {
    let (raw, ok) = lookup_env(name);
    if !ok {
        return Err(ERR_NO_MASTER_KEY.to_string());
    }
    let key = decode_base64(&raw)
        .map_err(|e| format!("{name}: {e}"))?;
    if key.len() != KEY_SIZE {
        return Err(format!(
            "{name} must decode to {} bytes, got {}",
            KEY_SIZE,
            key.len()
        ));
    }
    Ok(key)
}

/// Reads an env var, treating blank as unset.
fn lookup_env(name: &str) -> (String, bool) {
    let raw = std::env::var(name).unwrap_or_default();
    let trimmed = raw.trim().to_string();
    let is_empty = trimmed.is_empty();
    (trimmed, !is_empty)
}

/// Builds a vault from `ROUTER_MASTER_KEY` (and optionally
/// `ROUTER_MASTER_KEY_PREVIOUS`). Never fails: an absent, blank or malformed
/// key degrades to a disabled vault.
pub fn new_from_env() -> Vault {
    match master_key_from_env(MASTER_KEY_ENV) {
        Ok(key) => {
            let mut v = Vault {
                current: Some(key),
                previous: None,
            };
            if let Ok(prev) = master_key_from_env(PREVIOUS_MASTER_KEY_ENV) {
                v.previous = Some(prev);
            }
            v
        }
        Err(_) => Vault::new_disabled(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_key(b: u8) -> Vec<u8> {
        vec![b; KEY_SIZE]
    }

    fn new_test_vault() -> Vault {
        Vault::new(&test_key(1)).expect("new test vault")
    }

    #[test]
    fn test_new_rejects_wrong_key_size() {
        for &size in &[0, 16, 31, 33, 64] {
            assert!(Vault::new(&vec![0u8; size]).is_err());
        }
    }

    #[test]
    fn test_seal_open_round_trip() {
        let v = new_test_vault();
        let secret = "sk-live-super-secret-value";
        let (wrapped, ciphertext) = v.seal(secret).expect("seal");
        assert!(!wrapped.is_empty());
        assert!(!ciphertext.is_empty());
        assert!(!ciphertext.contains(secret));
        let got = v.open(&wrapped, &ciphertext).expect("open");
        assert_eq!(got, secret);
    }

    #[test]
    fn test_seal_is_non_deterministic() {
        let v = new_test_vault();
        let secret = "same-input";
        let (w1, c1) = v.seal(secret).expect("seal 1");
        let (w2, c2) = v.seal(secret).expect("seal 2");
        assert_ne!(c1, c2, "two seals produced identical ciphertext");
        assert_ne!(w1, w2, "two seals reused the same DEK");
        for (w, c) in [(&w1, &c1), (&w2, &c2)] {
            let got = v.open(w, c).expect("open");
            assert_eq!(got, secret);
        }
    }

    #[test]
    fn test_open_rejects_tampered_ciphertext() {
        let v = new_test_vault();
        let (wrapped, ciphertext) = v.seal("secret").expect("seal");
        let mut raw = general_purpose::STANDARD.decode(&ciphertext).expect("decode");
        let last = raw.len() - 1;
        raw[last] ^= 0xff;
        let tampered = general_purpose::STANDARD.encode(&raw);
        let err = v.open(&wrapped, &tampered).unwrap_err();
        assert!(err.contains(ERR_TAMPERED), "got: {err}");
    }

    #[test]
    fn test_open_rejects_foreign_master_key() {
        let owner = new_test_vault();
        let stranger = Vault::new(&test_key(9)).expect("stranger vault");
        let (wrapped, ciphertext) = owner.seal("secret").expect("seal");
        let err = stranger.open(&wrapped, &ciphertext).unwrap_err();
        assert!(err.contains(ERR_TAMPERED), "got: {err}");
    }

    #[test]
    fn test_open_passes_through_when_not_sealed() {
        let v = new_test_vault();
        let plaintext = "sk-stored-in-the-clear";
        let got = v.open("", plaintext).expect("open");
        assert_eq!(got, plaintext);
    }

    #[test]
    fn test_disabled_vault() {
        let mut v = Vault::new_disabled();
        assert!(!v.enabled());
        let err = v.seal("secret").unwrap_err();
        assert_eq!(err, ERR_DISABLED);
        let got = v.open("", "plain").expect("open");
        assert_eq!(got, "plain");
        let err = v.rotate(&test_key(2)).unwrap_err();
        assert_eq!(err, ERR_DISABLED);
    }

    #[test]
    fn test_rotate_keeps_old_ciphertext_readable() {
        let mut v = new_test_vault();
        let (wrapped, ciphertext) = v.seal("secret").expect("seal");
        v.rotate(&test_key(2)).expect("rotate");
        let got = v.open(&wrapped, &ciphertext).expect("open after rotate");
        assert_eq!(got, "secret");
        // A freshly sealed row is not openable by the retired key alone.
        let (w2, c2) = v.seal("second").expect("seal after rotate");
        let old_only = Vault {
            current: None,
            previous: v.previous.clone(),
        };
        let err = old_only.open(&w2, &c2).unwrap_err();
        assert!(err.contains(ERR_TAMPERED), "got: {err}");
    }

    #[test]
    fn test_rewrap_only_touches_the_dek() {
        let v = new_test_vault();
        let (wrapped, ciphertext) = v.seal("secret").expect("seal");
        let new_key = test_key(7);
        let rewrapped = v.rewrap(&wrapped, &new_key).expect("rewrap");
        assert_ne!(rewrapped, wrapped);
        let fresh = Vault::new(&new_key).expect("fresh vault");
        let got = fresh.open(&rewrapped, &ciphertext).expect("open with new key");
        assert_eq!(got, "secret");
        let err = fresh.rewrap(&rewrapped, b"short").unwrap_err();
        assert!(err.contains("master key must be"));
    }

    #[test]
    fn test_decode_master_key() {
        let key = test_key(5);
        let encoded = general_purpose::STANDARD.encode(&key);
        let decoded = decode_master_key(&encoded).expect("decode master key");
        assert_eq!(decoded, key);
        assert!(decode_master_key("").is_err());
        assert!(decode_master_key("not base64!!").is_err());
    }

    #[test]
    fn test_lookup_env_treats_blank_as_unset() {
        let (raw, ok) = lookup_env("__DOES_NOT_EXIST_VAULT_RS_TEST__");
        assert!(!ok);
        assert_eq!(raw, "");
    }
}
