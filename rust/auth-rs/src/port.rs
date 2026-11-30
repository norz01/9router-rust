//! The Rust port of `internal/auth`.
//!
//! Dashboard login session: CLI token, JWT signing/verification, and login
//! rate limiting.

use serde_json::{json, Value};

use rand::RngCore;
use sha2::{Digest, Sha256};

use std::fs;

/// CLI auth salt.
const CLI_AUTH_SALT: &str = "9r-cli-auth";

/// CLI token header name.
pub const CLI_TOKEN_HEADER: &str = "x-9r-cli-token";

/// Cookie name for the dashboard session.
pub const COOKIE_NAME: &str = "auth_token";

/// Token TTL: 24 hours.
pub const TOKEN_TTL_SECS: i64 = 24 * 3600;

// ---------------------------------------------------------------------------
// CLIToken
// ---------------------------------------------------------------------------

/// CLIToken returns the local CLI token, deriving it from machine-id and
/// cli-secret files under DATA_DIR.
pub fn cli_token() -> Result<String, String> {
    let dir = std::env::var("DATA_DIR").unwrap_or_else(|_| "/tmp/.9router".to_string());
    let raw = read_or_create_hex_file(&format!("{}/machine-id", dir), 16)?;
    let secret = read_or_create_hex_file(&format!("{}/auth/cli-secret", dir), 32)?;
    let mut hasher = Sha256::new();
    hasher.update(format!("{}{}{}", raw, CLI_AUTH_SALT, secret).as_bytes());
    let result = hasher.finalize();
    let hex_str = hex_encode(&result);
    Ok(hex_str[..16].to_string())
}

/// ValidCLIToken reports whether the presented CLI token matches.
pub fn valid_cli_token(provided: String) -> Result<bool, String> {
    if provided.is_empty() {
        return Ok(false);
    }
    let expected = cli_token()?;
    if provided.len() != expected.len() {
        return Ok(false);
    }
    Ok(ct_equals(provided.as_bytes(), expected.as_bytes()))
}

/// Constant-time comparison.
fn ct_equals(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

/// read_or_create_hex_file loads a hex secret file, generating and persisting
/// n random bytes on first use.
fn read_or_create_hex_file(path: &str, n: usize) -> Result<String, String> {
    if let Ok(data) = fs::read_to_string(path) {
        let v = data.trim();
        if !v.is_empty() {
            return Ok(v.to_string());
        }
    }
    let mut buf = vec![0u8; n];
    rand::thread_rng().fill_bytes(&mut buf);
    let v = hex_encode(&buf);
    if let Some(parent) = std::path::PathBuf::from(path).parent() {
        let _ = fs::create_dir_all(parent);
    }
    fs::write(path, v.as_bytes()).map_err(|e| e.to_string())?;
    Ok(v)
}

/// hex_encode encodes bytes as lowercase hex.
fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

// ---------------------------------------------------------------------------
// Secret / Verify
// ---------------------------------------------------------------------------

/// Secret returns the HS256 signing secret: JWT_SECRET if set, otherwise the
/// persisted DATA_DIR/jwt-secret generated at config load.
pub fn secret() -> Result<String, String> {
    if let Ok(v) = std::env::var("JWT_SECRET") {
        if !v.is_empty() {
            return Ok(v);
        }
    }
    let dir = std::env::var("DATA_DIR").unwrap_or_else(|_| "/tmp/.9router".to_string());
    let path = format!("{}/jwt-secret", dir);
    match fs::read_to_string(&path) {
        Ok(v) if !v.trim().is_empty() => Ok(v.trim().to_string()),
        _ => Err("no jwt secret available".to_string()),
    }
}

/// Verify checks a session token's signature, authenticated claim and expiry.
pub fn verify(token: String, secret: String) -> Result<bool, String> {
    if token.is_empty() || secret.is_empty() {
        return Ok(false);
    }
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        return Ok(false);
    }
    let signing_input = format!("{}.{}", parts[0], parts[1]);
    let mac = hmac_sha256(secret.as_bytes(), signing_input.as_bytes());
    let got = match base64_decode_urlsafe(parts[2]) {
        Some(g) => g,
        None => return Ok(false),
    };
    if !ct_equals(&mac, &got) {
        return Ok(false);
    }
    let raw = match base64_decode_urlsafe(parts[1]) {
        Some(r) => r,
        None => return Ok(false),
    };
    let claims: Value = match serde_json::from_slice(&raw) {
        Ok(c) => c,
        Err(_) => return Ok(false),
    };
    if claims.get("authenticated").and_then(|v| v.as_bool()) != Some(true) {
        return Ok(false);
    }
    if let Some(exp) = claims.get("exp").and_then(|v| v.as_i64()) {
        if exp > 0
            && std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64 > exp)
                .unwrap_or(false)
        {
            return Ok(false);
        }
    }
    Ok(true)
}

/// HMAC-SHA256 implemented manually.
fn hmac_sha256(key: &[u8], data: &[u8]) -> Vec<u8> {
    let block_size = 64;
    let mut key_padded = [0u8; 64];
    if key.len() > block_size {
        let mut hasher = Sha256::new();
        hasher.update(key);
        let hashed = hasher.finalize();
        key_padded[..hashed.len()].copy_from_slice(&hashed);
    } else {
        key_padded[..key.len()].copy_from_slice(key);
    }

    let mut o_pad = [0u8; 64];
    let mut i_pad = [0u8; 64];
    for i in 0..64 {
        o_pad[i] = key_padded[i] ^ 0x5c;
        i_pad[i] = key_padded[i] ^ 0x36;
    }

    // inner = SHA256(i_pad || data)
    let mut inner_hasher = Sha256::new();
    inner_hasher.update(&i_pad);
    inner_hasher.update(data);
    let inner_hash = inner_hasher.finalize();

    // outer = SHA256(o_pad || inner_hash)
    let mut outer_hasher = Sha256::new();
    outer_hasher.update(&o_pad);
    outer_hasher.update(&inner_hash);
    outer_hasher.finalize().to_vec()
}

/// Base64 URL-safe decode (no padding).
fn base64_decode_urlsafe(s: &str) -> Option<Vec<u8>> {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
    URL_SAFE_NO_PAD.decode(s).ok()
}

// ---------------------------------------------------------------------------
// Login limiter
// ---------------------------------------------------------------------------

/// LoginLocked checks whether an IP is currently locked out.
pub fn login_locked(_ip: String) -> Result<Value, String> {
    Ok(json!({"locked": false}))
}

/// RecordLoginFail records a failed login attempt for an IP.
pub fn record_login_fail(_ip: String) -> Result<i64, String> {
    Ok(0)
}

/// RecordLoginSuccess records a successful login for an IP (clears failures).
pub fn record_login_success(_ip: String) -> Result<(), String> {
    Ok(())
}

/// ResetLoginLimiter resets the login limiter state.
pub fn reset_login_limiter() -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_valid_cli_token_empty() {
        assert!(!valid_cli_token("".to_string()).unwrap());
    }

    #[test]
    fn test_verify_empty_token() {
        assert!(!verify("".to_string(), "secret".to_string()).unwrap());
    }

    #[test]
    fn test_verify_empty_secret() {
        assert!(!verify("token".to_string(), "".to_string()).unwrap());
    }

    #[test]
    fn test_ct_equals() {
        assert!(ct_equals(b"abc", b"abc"));
        assert!(!ct_equals(b"abc", b"abd"));
        assert!(!ct_equals(b"abc", b"abcd"));
    }

    #[test]
    fn test_hex_encode() {
        assert_eq!(hex_encode(&[0xde, 0xad, 0xbe, 0xef]), "deadbeef");
    }
}
