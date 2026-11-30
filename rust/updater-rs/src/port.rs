//! The Rust port of `internal/updater`.
//!
//! App versioning, release update checks, safe self-updating, and background
//! auto-update.

use serde_json::{json, Value};

use sha2::{Digest, Sha256};

use std::fs;

/// SetAutoUpdate sets the auto-update flag in memory.
pub fn set_auto_update(enabled: bool) -> Result<(), String> {
    // Stored in a static for process lifetime.
    static AUTO_UPDATE_ENABLED: std::sync::OnceLock<std::sync::atomic::AtomicBool> =
        std::sync::OnceLock::new();
    let flag = AUTO_UPDATE_ENABLED.get_or_init(|| std::sync::atomic::AtomicBool::new(false));
    flag.store(enabled, std::sync::atomic::Ordering::SeqCst);
    Ok(())
}

/// IsAutoUpdateEnabled returns whether auto-update is currently active.
pub fn is_auto_update_enabled() -> Result<bool, String> {
    static AUTO_UPDATE_ENABLED: std::sync::OnceLock<std::sync::atomic::AtomicBool> =
        std::sync::OnceLock::new();
    let flag = AUTO_UPDATE_ENABLED.get_or_init(|| std::sync::atomic::AtomicBool::new(false));
    Ok(flag.load(std::sync::atomic::Ordering::SeqCst))
}

/// PerformSelfUpdate downloads and verifies a new binary against expected SHA256,
/// then replaces the current executable.
pub fn perform_self_update(
    _download_url: String,
    _expected_sha256: String,
) -> Result<(), String> {
    Err("perform_self_update: self-update not ported".to_string())
}

/// ComputeSHA256 computes the SHA256 hex digest of the given byte data.
pub fn compute_sha256(data: Vec<i64>) -> Result<String, String> {
    let bytes: Vec<u8> = data.iter().map(|&b| b as u8).collect();
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    let result = hasher.finalize();
    Ok(hex_encode(&result))
}

/// hex_encode encodes bytes as lowercase hex.
fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

/// RestartSelf restarts the current process.
pub fn restart_self() -> Result<(), String> {
    Err("restart_self: process restart not ported".to_string())
}

/// CompareVersions compares two semver version strings.
/// Returns -1 if v1 < v2, 0 if equal, 1 if v1 > v2.
pub fn compare_versions(v1: String, v2: String) -> Result<i64, String> {
    let v1 = parse_semver(&v1);
    let v2 = parse_semver(&v2);
    Ok(compare_semver(&v1, &v2))
}

/// A parsed semver version.
#[derive(Debug, Clone)]
struct Semver {
    core: [i64; 3],
    prerelease: Vec<String>,
}

fn parse_semver(v: &str) -> Semver {
    let v = v.trim().trim_start_matches('v');
    let (core_str, prerelease_str) = match v.find('-') {
        Some(idx) => (&v[..idx], &v[idx + 1..]),
        None => (v, ""),
    };
    let core_str = core_str.split('+').next().unwrap_or(core_str);

    let mut core = [0i64; 3];
    let parts: Vec<&str> = core_str.split('.').collect();
    for (i, part) in parts.iter().enumerate().take(3) {
        if let Ok(n) = part.parse::<i64>() {
            core[i] = n;
        }
    }

    let prerelease: Vec<String> = if prerelease_str.is_empty() {
        Vec::new()
    } else {
        prerelease_str.split('.').map(|s| s.to_string()).collect()
    };

    Semver { core, prerelease }
}

fn compare_semver(a: &Semver, b: &Semver) -> i64 {
    for i in 0..3 {
        match a.core[i].cmp(&b.core[i]) {
            std::cmp::Ordering::Less => return -1,
            std::cmp::Ordering::Greater => return 1,
            std::cmp::Ordering::Equal => {}
        }
    }
    compare_prerelease(&a.prerelease, &b.prerelease)
}

fn compare_prerelease(a: &[String], b: &[String]) -> i64 {
    match (a.is_empty(), b.is_empty()) {
        (true, true) => return 0,
        (true, false) => return 1,
        (false, true) => return -1,
        (false, false) => {}
    }
    let len = a.len().min(b.len());
    for i in 0..len {
        let c = compare_identifier(&a[i], &b[i]);
        if c != 0 {
            return c;
        }
    }
    (a.len() as i64).cmp(&(b.len() as i64)) as i64
}

fn compare_identifier(a: &str, b: &str) -> i64 {
    let (an, a_num) = parse_numeric_identifier(a);
    let (bn, b_num) = parse_numeric_identifier(b);
    match (a_num, b_num) {
        (true, true) => an.cmp(&bn) as i64,
        (true, false) => -1, // numeric < alphanumeric
        (false, true) => 1,
        (false, false) => a.cmp(b) as i64,
    }
}

fn parse_numeric_identifier(id: &str) -> (i64, bool) {
    if id.is_empty() {
        return (0, false);
    }
    if id.chars().all(|c| c.is_ascii_digit()) {
        if let Ok(n) = id.parse::<i64>() {
            return (n, true);
        }
    }
    (0, false)
}
