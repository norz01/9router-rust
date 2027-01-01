//! Decryption: decrypt browser cookie values.
//! Port of `internal/browsercookies/decrypt.go`.
//!
//! Real RustCrypto implementation: AES-256-GCM (v11), AES-128-CBC (v10),
//! PBKDF2-SHA1 key derivation, SHA-256 domain prefix stripping. Zero C deps.

use aes::cipher::BlockDecrypt;
use aes_gcm::{Aes256Gcm, aead::Aead, aes::Aes128};
use cipher::KeyInit;
use generic_array::GenericArray;
use pbkdf2::pbkdf2;
use sha1::Sha1;
use sha2::{Digest, Sha256};

type HmacSha1 = hmac::Hmac<Sha1>;

/// decryptCookieBytes decrypts an encrypted cookie value.
///
/// Version prefix "v11" means AES-256-GCM with a 12-byte nonce prepended after
/// the prefix. Version prefix "v10" means AES-128-CBC with a fixed IV of 0x20
/// repeated and PKCS#7 padding.
pub fn decrypt_cookie_bytes(buf: &[u8], key256: &[u8], key128: &[u8]) -> Option<Vec<u8>> {
    if buf.len() < 4 {
        return None;
    }
    let prefix = &buf[..3];
    if prefix != b"v10" && prefix != b"v11" {
        return None;
    }
    let rest = &buf[3..];

    // Try AES-256-GCM first (v11 scheme) - uses cipher 0.4's KeyInit
    if rest.len() >= 12 + 16 && key256.len() == 32 {
        if let Ok(cipher) = Aes256Gcm::new_from_slice(key256) {
            let nonce_bytes: [u8; 12] = rest[..12].try_into().ok()?;
            let nonce = GenericArray::from(nonce_bytes);
            if let Ok(plain) = cipher.decrypt(&nonce, &rest[12..]) {
                return Some(plain.to_vec());
            }
        }
    }

    // Try AES-128-CBC with fixed IV (v10 scheme) - uses cipher 0.3's KeyInit
    if rest.len() >= 16 && rest.len() % 16 == 0 && key128.len() == 16 {
        if let Ok(cipher) = Aes128::new_from_slice(key128) {
            let iv = [0x20u8; 16];
            let mut out = Vec::with_capacity(rest.len());
            let mut prev = iv;
            for chunk in rest.chunks(16) {
                let dec = [0u8; 16];
                let mut dec_ga = GenericArray::from(dec);
                cipher.decrypt_block(&mut dec_ga);
                for i in 0..16 {
                    dec_ga[i] ^= prev[i];
                }
                out.extend_from_slice(&dec_ga);
                prev = chunk.try_into().unwrap_or([0u8; 16]);
            }
            if let Some(pad) = out.last().copied() {
                let pad = pad as usize;
                if pad > 0
                    && pad <= 16
                    && pad <= out.len()
                    && out[out.len() - pad..].iter().all(|&b| b == pad as u8)
                {
                    out.truncate(out.len() - pad);
                    return Some(out);
                }
            }
        }
    }

    None
}

/// stripDomainPrefix strips a SHA-256(host)[:32] prefix if present.
pub fn strip_domain_prefix(buf: &[u8], host: &str) -> Vec<u8> {
    if buf.len() >= 32 {
        let mut hasher = Sha256::new();
        hasher.update(host.as_bytes());
        let sum = hasher.finalize();
        if buf[..32] == sum[..] {
            return buf[32..].to_vec();
        }
    }
    buf.to_vec()
}

/// pbkdf2Key derives a key of `length` bytes from `password` using 1 round.
pub fn pbkdf2_key(password: &str, length: usize) -> Vec<u8> {
    let mut out = vec![0u8; length];
    pbkdf2::<HmacSha1>(password.as_bytes(), b"saltysalt", 1, &mut out);
    out
}

/// pbkdf2KeyRounds derives a key with a custom number of rounds.
pub fn pbkdf2_key_rounds(password: &str, length: usize, rounds: u32) -> Vec<u8> {
    let mut out = vec![0u8; length];
    pbkdf2::<HmacSha1>(password.as_bytes(), b"saltysalt", rounds, &mut out);
    out
}
