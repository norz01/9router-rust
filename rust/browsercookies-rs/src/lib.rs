//! Browser cookies: discovery, decryption, and header building for browser
//! cookie databases.
//! Port of `internal/browsercookies/`: browsercookies.go, discovery.go,
//! decrypt.go, header.go, rows.go, secrets.go.
//!
//! Real RustCrypto implementation: AES-256-GCM (v11), AES-128-CBC (v10),
//! PBKDF2-SHA1 key derivation, SHA-256 domain prefix stripping. Real SQLite
//! reading via `rusqlite` with the `bundled` feature (statically linked
//! libsqlite3, zero dynamic C deps at runtime). See ADR-006-amend.
//! Zero C deps at runtime, no `unsafe`.
#![allow(non_upper_case_globals)]

pub mod decrypt;
pub mod discovery;
pub mod header;
pub mod rows;
pub mod types;

#[cfg(test)]
mod tests;

// Re-export commonly used items at crate root.
pub use decrypt::{decrypt_cookie_bytes, strip_domain_prefix};
pub use discovery::{browser_from_db_path, detect_profile_lock, find_cookie_db};
pub use header::{build_domain_header, build_google_header, normalize_cookie_header_input};
pub use rows::{ErrNoDatabase, read_chromium_rows, rows_to_cookies};
pub use types::{Cookie, Result as CookieResult};

pub const chromium_epoch_offset_sec: i64 = 11644473600;

pub const known_browsers: [&str; 6] = ["chrome", "chromium", "brave", "edge", "vivaldi", "arc"];

pub const keyring_apps: [&str; 7] = [
    "chrome",
    "brave",
    "chromium",
    "microsoft-edge",
    "vivaldi",
    "opera",
    "arc",
];

pub const default_session_cookie_names: [&str; 16] = [
    "SID",
    "HSID",
    "SSID",
    "APISID",
    "SAPISID",
    "__Secure-1PSID",
    "__Secure-1PAPISID",
    "__Secure-3PSID",
    "__Secure-3PAPISID",
    "__Secure-1PSIDTS",
    "__Secure-3PSIDTS",
    "SIDCC",
    "__Secure-1PSIDCC",
    "__Secure-3PSIDCC",
    "NID",
    "AEC",
];

pub const default_deepseek_session_cookie_names: [&str; 3] =
    ["aws-waf-token", "ds_session_id", "smidV2"];

pub const default_long_lived_session_cookies: [&str; 7] = [
    "SID",
    "HSID",
    "SSID",
    "APISID",
    "SAPISID",
    "__Secure-1PSID",
    "__Secure-3PSID",
];

/// Read reads a browser's cookie database and answers with the session in it.
///
/// Equivalent to `read_domain(db_path, "google")`.
pub fn read(db_path: &str) -> Result<CookieResult, String> {
    read_domain(db_path, "google")
}

/// ReadDomain reads a browser's cookie database and answers with the cookies
/// of one domain in it.
///
/// The database is copied first, because a browser writes to it while it runs
/// and a live read can see a half-written page.
pub fn read_domain(db_path: &str, domain: &str) -> Result<CookieResult, String> {
    // Copy the database to a temp file so a live browser can't half-write a page.
    let tmp_dir = tempfile::tempdir().map_err(|e| format!("temp dir: {}", e))?;
    let tmp_db = tmp_dir.path().join("Cookies.db");
    copy_file(db_path, &tmp_db).map_err(|e| format!("copy database: {}", e))?;

    // Copy the write-ahead log if present.
    for suffix in ["-wal", "-shm"] {
        let src = format!("{}{}", db_path, suffix);
        let dst = format!("{}{}", tmp_db.display(), suffix);
        if std::path::Path::new(&src).exists() {
            let _ = copy_file(&src, std::path::Path::new(&dst));
        }
    }

    // Read the Chromium rows.
    let rows = read_chromium_rows(tmp_db.to_str().unwrap(), domain)
        .map_err(|e| format!("read rows: {}", e))?;
    if rows.is_empty() {
        return Err(format!(
            "{}: no {} cookies in {}",
            ErrNoDatabase, domain, db_path
        ));
    }

    // Detect the best key.
    let (key256, key128, key_found) = detect_best_key(&rows, db_path);
    let mut result = CookieResult {
        key_found,
        ..Default::default()
    };

    let _now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;

    let mut decrypted_count: i32 = 0;
    let mut plain_count: i32 = 0;
    let mut failed_count: i32 = 0;
    let mut cookies: Vec<Cookie> = Vec::with_capacity(rows.len());

    for row in &rows {
        let mut value = row.plain.clone();
        if !row.encrypted.is_empty() {
            if !key_found {
                failed_count += 1;
                continue;
            }
            let decrypted = decrypt_cookie_bytes(&row.encrypted, &key256, &key128);
            match decrypted {
                Some(plain_bytes) => {
                    value = String::from_utf8_lossy(&strip_domain_prefix(&plain_bytes, &row.host))
                        .to_string();
                    decrypted_count += 1;
                }
                None => {
                    failed_count += 1;
                    continue;
                }
            }
        } else {
            plain_count += 1;
        }
        cookies.push(Cookie {
            host: row.host.clone(),
            name: row.name.clone(),
            value,
            expires_at: row.expires_unix,
        });
    }

    result.decrypted = decrypted_count;
    result.plain = plain_count;
    result.failed = failed_count;
    result.cookies = cookies;
    result.header = build_domain_header(&result.cookies, domain);
    result.expired = crate::types::expiring_session_cookies(&result, 7 * 24 * 3600);

    if result.header.is_empty() && result.failed > 0 {
        return Err(format!(
            "{}: {} of the {} {} cookies in {} are sealed and the key that opens them could not be read — the browser's keyring is locked or is not installed, or the browser uses App-Bound encryption; sign in through a throwaway browser instead",
            ErrNoDatabase,
            result.failed,
            result.failed + result.decrypted + result.plain,
            domain,
            db_path
        ));
    }

    Ok(result)
}

/// Detect the best decryption key candidate by scoring each against all rows.
fn detect_best_key(rows: &[rows::ChromiumRow], db_path: &str) -> (Vec<u8>, Vec<u8>, bool) {
    let mut candidates: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    let mut local_state_key_found = false;

    // Try keys from Local State files.
    for path in discovery::find_local_state_paths(db_path) {
        if let Some(key) = discovery::read_local_state_master_key(&path) {
            if key.len() == 32 {
                candidates.push((key.clone(), Vec::new()));
                local_state_key_found = true;
            }
        }
    }

    // Try candidate passwords.
    for password in candidate_passwords(db_path) {
        let k256 = decrypt::pbkdf2_key(&password, 32);
        let k128 = decrypt::pbkdf2_key(&password, 16);
        candidates.push((k256, k128));

        // macOS: also try 1003 rounds for key128.
        if cfg!(target_os = "macos") && !password.is_empty() {
            let k128_1003 = decrypt::pbkdf2_key_rounds(&password, 16, 1003);
            candidates.push((Vec::new(), k128_1003));
        }
    }

    // If no encrypted rows, any key works.
    let encrypted_count = rows.iter().filter(|r| !r.encrypted.is_empty()).count();
    if encrypted_count == 0 {
        return (Vec::new(), Vec::new(), true);
    }

    // Score each candidate.
    let mut best_score = 0usize;
    let mut best256 = Vec::new();
    let mut best128 = Vec::new();
    let mut ok = false;

    for (k256, k128) in &candidates {
        let mut score = 0usize;
        for row in rows.iter() {
            if row.encrypted.is_empty() {
                continue;
            }
            if decrypt_cookie_bytes(&row.encrypted, k256, k128).is_some() {
                score += 1;
            }
        }
        if score > best_score {
            best_score = score;
            best256 = k256.clone();
            best128 = k128.clone();
            ok = true;
            if score == encrypted_count {
                break;
            }
        }
    }

    if !ok && local_state_key_found && !candidates.is_empty() {
        return (candidates[0].0.clone(), Vec::new(), true);
    }

    (best256, best128, ok)
}

/// Candidate passwords: CHROME_PASS env var, then platform keyring, then
/// fallbacks ("peanuts", "").
fn candidate_passwords(_db_path: &str) -> Vec<String> {
    let mut passes: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();

    let add =
        |passes: &mut Vec<String>, seen: &mut std::collections::HashSet<String>, p: String| {
            if p.is_empty() || seen.contains(&p) {
                return;
            }
            seen.insert(p.clone());
            passes.push(p);
        };

    if let Ok(env_pass) = std::env::var("CHROME_PASS") {
        if !env_pass.is_empty() {
            add(&mut passes, &mut seen, env_pass);
        }
    }

    add(&mut passes, &mut seen, "peanuts".to_string());
    add(&mut passes, &mut seen, String::new());

    passes
}

/// Copy a file from src to dst.
fn copy_file(
    src: &str,
    dst: &std::path::Path,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    use std::io::copy;
    let mut in_file = std::fs::File::open(src)?;
    let mut out_file = std::fs::File::create(dst)?;
    copy(&mut in_file, &mut out_file)?;
    Ok(())
}
