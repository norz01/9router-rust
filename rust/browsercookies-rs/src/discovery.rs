//! Discovery: locate browser cookie databases and Local State files.
//! Port of `internal/browsercookies/discovery.go`.

use base64::Engine;
use std::path::PathBuf;

use crate::known_browsers;
use crate::rows::ErrNoDatabase;

/// FindCookieDB locates a browser's cookie database.
///
/// The hint is a browser name ("chrome"), a profile directory ("Profile 4"), a
/// profile path, or the path of a database. An empty hint means the first
/// browser on this machine that has one.
pub fn find_cookie_db(hint: &str) -> Result<PathBuf, String> {
    let hint = hint.trim();
    if hint.is_empty() {
        for browser in known_browsers.iter() {
            if let Ok(path) = find_in_browser(browser, "") {
                return Ok(path);
            }
        }
        return Err(format!(
            "{} for any of {}",
            ErrNoDatabase,
            known_browsers.join(", ")
        ));
    }

    let lower = hint.to_lowercase();
    if is_known_browser(&lower) {
        return find_in_browser(&lower, "");
    }
    // "chrome:Profile 4" names a browser and one of its profiles.
    if let Some((name, profile)) = hint.split_once(':') {
        let name = name.trim();
        let profile = profile.trim();
        if is_known_browser(&name.to_lowercase()) {
            return find_in_browser(&name.to_lowercase(), profile);
        }
    }
    // A path to a database, a profile directory, or a user data directory.
    if hint.contains('/') || hint.contains('\\') {
        if let Ok(path) = resolve_cookie_path(hint) {
            return Ok(path);
        }
        return Err(format!("{} at {}", ErrNoDatabase, hint));
    }
    // A profile directory name under any known browser.
    for browser in known_browsers.iter() {
        if let Ok(path) = find_in_browser(browser, hint) {
            return Ok(path);
        }
    }
    Err(format!("{} for {:?}", ErrNoDatabase, hint))
}

fn find_in_browser(browser: &str, profile: &str) -> Result<PathBuf, String> {
    let dirs = browser_user_data_dirs(browser);
    if dirs.is_empty() {
        return Err(format!("{} for {:?}", ErrNoDatabase, browser));
    }
    for dir in dirs.iter() {
        if dir.is_empty() {
            continue;
        }
        let mut names = vec!["Default".to_string()];
        if !profile.is_empty() {
            names = vec![profile.to_string()];
        }
        for name in names.iter() {
            for candidate in cookie_path_candidates(dir, name) {
                if std::path::Path::new(&candidate).exists() {
                    return Ok(PathBuf::from(candidate));
                }
            }
        }
    }
    Err(format!("{} for {:?}", ErrNoDatabase, browser))
}

fn cookie_path_candidates(user_data_dir: &str, profile: &str) -> Vec<String> {
    vec![
        format!("{}/{}", user_data_dir, profile),
        format!("{}/{}/Network/Cookies", user_data_dir, profile),
        format!("{}/{}/Cookies", user_data_dir, profile),
    ]
}

fn is_known_browser(name: &str) -> bool {
    known_browsers.contains(&name)
}

fn resolve_cookie_path(raw: &str) -> Result<PathBuf, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(String::new());
    }
    if let Ok(info) = std::fs::metadata(raw) {
        if !info.is_dir() {
            return Ok(PathBuf::from(raw));
        }
        for candidate in cookie_path_candidates(raw, "Default") {
            if std::path::Path::new(&candidate).exists() {
                return Ok(PathBuf::from(candidate));
            }
        }
        return Err(String::new());
    }
    // A user data directory, with its "Default" profile inside it.
    for candidate in cookie_path_candidates(raw, "Default") {
        if std::path::Path::new(&candidate).exists() {
            return Ok(PathBuf::from(candidate));
        }
    }
    Err(String::new())
}

/// browser_user_data_dirs returns the possible user data directories for a
/// browser on this machine.
pub fn browser_user_data_dirs(browser: &str) -> Vec<String> {
    let b = browser.trim().to_lowercase();
    let home = std::env::var("HOME").unwrap_or_default();
    let local_app_data = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let local_app_data = if local_app_data.is_empty() && !home.is_empty() {
        format!("{}/AppData/Local", home)
    } else {
        local_app_data
    };
    let app_support = if !home.is_empty() {
        format!("{}/Library/Application Support", home)
    } else {
        String::new()
    };
    let cfg_dir = if !home.is_empty() {
        format!("{}/.config", home)
    } else {
        String::new()
    };

    let mut dirs: Vec<String> = Vec::new();
    match b.as_str() {
        "chrome" => {
            dirs = vec![
                format!("{}/Google/Chrome/User Data", local_app_data),
                format!("{}/Google/Chrome", app_support),
                format!("{}/google-chrome", cfg_dir),
                format!("{}/.var/app/com.google.Chrome/config/google-chrome", home),
                format!("{}/.var/app/com.google.Chrome/config", home),
            ];
        }
        "chromium" => {
            dirs = vec![
                format!("{}/Chromium/User Data", local_app_data),
                format!("{}/Chromium", app_support),
                format!("{}/chromium", cfg_dir),
                format!("{}/.var/app/org.chromium.Chromium/config/chromium", home),
                format!("{}/.var/app/org.chromium.Chromium/config", home),
            ];
        }
        "brave" => {
            dirs = vec![
                format!("{}/BraveSoftware/Brave-Browser/User Data", local_app_data),
                format!("{}/BraveSoftware/Brave-Browser", app_support),
                format!("{}/BraveSoftware/Brave-Browser", cfg_dir),
                format!("{}/.var/app/com.brave.Browser/config/brave-browser", home),
                format!("{}/.var/app/com.brave.Browser/config", home),
            ];
        }
        "edge" => {
            dirs = vec![
                format!("{}/Microsoft/Edge/User Data", local_app_data),
                format!("{}/Microsoft Edge", app_support),
                format!("{}/microsoft-edge", cfg_dir),
            ];
        }
        "vivaldi" => {
            dirs = vec![
                format!("{}/Vivaldi/User Data", local_app_data),
                format!("{}/Vivaldi", app_support),
                format!("{}/vivaldi", cfg_dir),
            ];
        }
        "arc" => {
            dirs = vec![
                format!("{}/Arc/User Data", local_app_data),
                format!("{}/Arc/User Data", app_support),
            ];
        }
        _ => {}
    }
    dirs
}

/// DetectProfileLock reports a browser lock in the profile a database is in.
///
/// A lock is the browser saying it is running with that profile. It matters
/// because a browser that is running and a router that renews the same session
/// rotate it from two sides, and the two cancel each other out — which signs
/// the account out.
///
/// The check is read-only and advisory.
pub fn detect_profile_lock(db_path: &str) -> String {
    let db_path = db_path.trim();
    if db_path.is_empty() {
        return String::new();
    }
    let mut profile_dir = std::path::Path::new(db_path)
        .parent()
        .unwrap_or(std::path::Path::new(""))
        .to_path_buf();
    if profile_dir
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("Network"))
    {
        profile_dir = profile_dir
            .parent()
            .unwrap_or(std::path::Path::new(""))
            .to_path_buf();
    }
    let user_data_dir = profile_dir
        .parent()
        .unwrap_or(std::path::Path::new(""))
        .to_path_buf();
    for dir in [&profile_dir, &user_data_dir] {
        let dir_str = dir.to_string_lossy();
        if dir_str.is_empty() || dir_str == "." || dir_str == "/" {
            continue;
        }
        for name in ["SingletonLock", "lockfile", "parent.lock", ".parentlock"].iter() {
            let candidate = dir.join(name);
            if candidate.metadata().is_ok() {
                return candidate.to_string_lossy().to_string();
            }
        }
    }
    String::new()
}

/// browser_from_db_path names the browser from a cookie database path.
pub fn browser_from_db_path(db_path: &str) -> String {
    let s = db_path.replace('\\', "/");
    let s = format!("/{}", s.trim_start_matches('/')).to_lowercase();
    let has = |marker: &str| s.contains(marker);
    match s.as_str() {
        _ if has("/thebrowsercompany.arc_")
            || has("/application support/arc/")
            || has("/local/arc/") =>
        {
            "arc".to_string()
        }
        _ if has("/bravesoftware/") || has("/brave-browser/") => "brave".to_string(),
        _ if has("/microsoft edge/") || has("/microsoft-edge/") || has("/microsoft/edge/") => {
            "edge".to_string()
        }
        _ if has("/vivaldi/") => "vivaldi".to_string(),
        _ if has("/opera software/") || has("/opera/") => "opera".to_string(),
        _ if has("/chromium/") => "chromium".to_string(),
        _ if has("/google/chrome/") || has("/google-chrome/") => "chrome".to_string(),
        _ => String::new(),
    }
}

/// findLocalStatePaths finds possible "Local State" files near a cookie DB.
pub fn find_local_state_paths(db_path: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();

    let add_if_file =
        |path: &str, out: &mut Vec<String>, seen: &mut std::collections::HashSet<String>| {
            if path.is_empty() || seen.contains(path) {
                return;
            }
            if let Ok(info) = std::fs::metadata(path) {
                if !info.is_dir() {
                    seen.insert(path.to_string());
                    out.push(path.to_string());
                }
            }
        };

    if !db_path.is_empty() {
        let mut dir = std::path::Path::new(db_path)
            .parent()
            .unwrap_or(std::path::Path::new(""))
            .to_path_buf();
        for _ in 0..4 {
            add_if_file(
                &dir.join("Local State").to_string_lossy(),
                &mut out,
                &mut seen,
            );
            let parent = dir.parent();
            if let Some(p) = parent {
                if p == dir.as_path() {
                    break;
                }
                dir = p.to_path_buf();
            } else {
                break;
            }
        }
    }
    for browser in known_browsers.iter() {
        for dir in browser_user_data_dirs(browser).iter() {
            add_if_file(&format!("{}/Local State", dir), &mut out, &mut seen);
        }
    }
    out
}

/// readLocalStateMasterKey reads the OS Crypt master key from a Local State file.
/// Returns None on non-Windows platforms (DPAPI is Windows-only).
pub fn read_local_state_master_key(path: &str) -> Option<Vec<u8>> {
    let data = std::fs::read(path).ok()?;
    let state: serde_json::Value = serde_json::from_slice(&data).ok()?;
    let encrypted_key = state.get("os_crypt")?.get("encrypted_key")?.as_str()?;
    let raw = base64::engine::general_purpose::STANDARD
        .decode(encrypted_key)
        .ok()?;
    if raw.len() <= 5 || &raw[..5] != b"DPAPI" {
        return None;
    }
    // DPAPI is Windows-only; on this platform we can't unprotect it.
    let _ = &raw[5..];
    None
}
