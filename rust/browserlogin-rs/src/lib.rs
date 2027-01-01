//! Browser-based sign-in for Gemini and DeepSeek.
//! Port of `internal/browserlogin/`: `browserlogin.go`, `deepseek.go`.
//!
//! Linux-only (ADR-006): spawning a real browser requires a display and a
//! Chrome-family binary; the testable logic (display env, browser discovery,
//! CDP frame parsing, token normalization) is ported and parity-tested.

use futures_util::sink::SinkExt;
use futures_util::stream::StreamExt;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::env;
use std::net::TcpListener;
use std::path::Path;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

pub const GEMINI_APP_URL: &str = "https://gemini.google.com/app";
pub const DEEPSEEK_APP_URL: &str = "https://chat.deepseek.com/";
pub const DEEPSEEK_HOST: &str = "deepseek.com";

pub const POLL_INTERVAL_MS: u64 = 1200;

pub const ERR_NO_BROWSER: &str = "no Chrome, Chromium, Brave or Edge binary was found on this machine — install one, or open an Incognito window, sign in to gemini.google.com, copy the cookie header and paste it here";
pub const ERR_NO_SIGN_IN: &str =
    "the browser window was closed before the Google sign-in completed";
pub const ERR_NO_DEEPSEEK_SIGN_IN: &str =
    "the browser window was closed before the DeepSeek sign-in completed";
pub const ERR_NO_DISPLAY: &str = "this machine has no display, so the browser cannot be opened; use an Incognito window instead and paste the cookie header";

// ---------------------------------------------------------------------------
// Result types
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignInResult {
    pub cookie_header: String,
    pub user_agent: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeepSeekResult {
    pub user_token: String,
    pub cookie_header: String,
    pub user_agent: String,
}

#[derive(Clone, Debug, Deserialize)]
struct VersionInfo {
    #[serde(rename = "User-Agent")]
    user_agent: String,
    #[serde(rename = "webSocketDebuggerUrl")]
    web_socket_debugger_url: String,
}

// ---------------------------------------------------------------------------
// Browser discovery
// ---------------------------------------------------------------------------

/// Resolve the display environment, filling in the session's display when the
/// process environment has none.
pub fn resolve_display_env() -> Vec<String> {
    let env: Vec<String> = env::vars().map(|(k, v)| format!("{k}={v}")).collect();
    let has_display = env::var("DISPLAY").is_ok_and(|v| !v.is_empty())
        || env::var("WAYLAND_DISPLAY").is_ok_and(|v| !v.is_empty());
    if has_display {
        return env;
    }
    if let Ok(runtime_dir) = env::var("XDG_RUNTIME_DIR") {
        for name in ["wayland-1", "wayland-0"] {
            if Path::new(&runtime_dir).join(name).exists() {
                let mut result = env.clone();
                result.push(format!("WAYLAND_DISPLAY={name}"));
                return result;
            }
        }
    }
    for i in 0..=1 {
        let x11_path = format!("/tmp/.X11-unix/X{i}");
        if Path::new(&x11_path).exists() {
            let mut result = env.clone();
            result.push(format!("DISPLAY=:{i}"));
            return result;
        }
    }
    env
}

/// env_names_display decides whether the environment names a display variable.
pub fn env_names_display(env: &[String]) -> bool {
    for entry in env {
        if entry == "DISPLAY=" || entry == "WAYLAND_DISPLAY=" {
            continue;
        }
        if entry.starts_with("DISPLAY=") || entry.starts_with("WAYLAND_DISPLAY=") {
            return true;
        }
    }
    false
}

pub fn find_browser() -> String {
    for name in browser_names() {
        if which::which(&name).is_ok() {
            return name;
        }
    }
    for path in platform_browser_paths() {
        if Path::new(&path).is_file() {
            return path;
        }
    }
    String::new()
}

fn browser_names() -> Vec<String> {
    if cfg!(target_os = "windows") {
        vec![
            "chrome".to_string(),
            "msedge".to_string(),
            "brave".to_string(),
            "chromium".to_string(),
        ]
    } else {
        vec![
            "google-chrome".to_string(),
            "google-chrome-stable".to_string(),
            "chromium".to_string(),
            "chromium-browser".to_string(),
            "brave-browser".to_string(),
            "microsoft-edge".to_string(),
            "microsoft-edge-stable".to_string(),
        ]
    }
}

fn platform_browser_paths() -> Vec<String> {
    if cfg!(target_os = "macos") {
        vec![
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".to_string(),
            "/Applications/Chromium.app/Contents/MacOS/Chromium".to_string(),
            "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser".to_string(),
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge".to_string(),
            "/Applications/Vivaldi.app/Contents/MacOS/Vivaldi".to_string(),
        ]
    } else if cfg!(target_os = "windows") {
        vec![
            r"C:\Program Files\Google\Chrome\Application\chrome.exe".to_string(),
            r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe".to_string(),
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe".to_string(),
            r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe".to_string(),
        ]
    } else {
        // Linux
        vec![
            "/usr/bin/google-chrome".to_string(),
            "/usr/bin/chromium".to_string(),
            "/usr/bin/chromium-browser".to_string(),
            "/usr/bin/brave-browser".to_string(),
            "/snap/bin/chromium".to_string(),
            "/var/lib/flatpak/exports/bin/com.google.Chrome".to_string(),
            "/var/lib/flatpak/exports/bin/org.chromium.Chromium".to_string(),
            "/var/lib/flatpak/exports/bin/com.brave.Browser".to_string(),
            format!(
                "{}/.local/share/flatpak/exports/bin/com.google.Chrome",
                home_dir()
            ),
            format!(
                "{}/.local/share/flatpak/exports/bin/org.chromium.Chromium",
                home_dir()
            ),
            format!(
                "{}/.local/share/flatpak/exports/bin/com.brave.Browser",
                home_dir()
            ),
        ]
    }
}

fn home_dir() -> String {
    match env::var("HOME") {
        Ok(h) if !h.is_empty() => h,
        _ => ".".to_string(),
    }
}

/// FreePort allocates a free TCP port and returns its number.
pub fn free_port() -> std::result::Result<i32, String> {
    let listener =
        TcpListener::bind("127.0.0.1:0").map_err(|e| format!("allocate a debugging port: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("allocate a debugging port: {e}"))?
        .port();
    drop(listener);
    Ok(port as i32)
}

// ---------------------------------------------------------------------------
// DeepSeek token normalization
// ---------------------------------------------------------------------------

/// DeepSeekUserTokenFromLocalStorage normalizes a stored credential.
pub fn deepseek_user_token_from_local_storage(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.starts_with('{') {
        let stored: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(_) => return String::new(),
        };
        let value = stored.get("value").and_then(Value::as_str);
        match value {
            Some(v) if !v.is_empty() => v.to_string(),
            _ => String::new(),
        }
    } else if trimmed.starts_with('"') {
        let value: String = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(_) => return trimmed.to_string(),
        };
        value.trim().to_string()
    } else {
        trimmed.to_string()
    }
}

// ---------------------------------------------------------------------------
// Browser endpoint (CDP discovery)
// ---------------------------------------------------------------------------

#[allow(clippy::collapsible_if)]
fn browser_endpoint(port: i32, site_prefix: &str) -> (String, String) {
    let base = format!("http://127.0.0.1:{port}");
    let version: VersionInfo = match reqwest::blocking::get(format!("{base}/json/version")) {
        Ok(resp) => match resp.json() {
            Ok(v) => v,
            Err(_) => return (String::new(), String::new()),
        },
        Err(_) => return (String::new(), String::new()),
    };

    let targets: Vec<Value> = match reqwest::blocking::get(format!("{base}/json/list")) {
        Ok(resp) => match resp.json() {
            Ok(v) => v,
            Err(_) => return (version.user_agent, version.web_socket_debugger_url),
        },
        Err(_) => return (version.user_agent, version.web_socket_debugger_url),
    };

    for target in targets {
        let target_type = target.get("type").and_then(Value::as_str).unwrap_or("");
        let url = target.get("url").and_then(Value::as_str).unwrap_or("");
        if target_type != "page" || !url.starts_with(site_prefix) {
            continue;
        }
        if url.contains("accounts.google.com") {
            continue;
        }
        if let Some(ws_url) = target.get("webSocketDebuggerUrl").and_then(Value::as_str) {
            if !ws_url.is_empty() {
                return (version.user_agent, ws_url.to_string());
            }
        }
    }
    (version.user_agent, version.web_socket_debugger_url)
}

// ---------------------------------------------------------------------------
// CDP call
// ---------------------------------------------------------------------------

#[allow(clippy::collapsible_if)]
pub async fn cdp_call(web_socket_url: &str, payload: &str) -> std::result::Result<Value, String> {
    let (ws_stream, _) = match connect_async(web_socket_url).await {
        Ok(s) => s,
        Err(err) => return Err(format!("websocket connect: {err}")),
    };
    let (mut write, mut read) = ws_stream.split();
    write
        .send(Message::Text(payload.to_string()))
        .await
        .map_err(|err| format!("websocket write: {err}"))?;
    while let Some(msg) = read.next().await {
        let msg = match msg {
            Ok(m) => m,
            Err(err) => return Err(format!("websocket read: {err}")),
        };
        if let Message::Text(text) = msg {
            let reply: Value = match serde_json::from_str(&text) {
                Ok(v) => v,
                Err(_) => continue,
            };
            if let Some(error) = reply.get("error") {
                if !error.is_null() {
                    return Err(format!("the browser refused the request: {error}"));
                }
            }
            if let Some(result) = reply.get("result") {
                if !result.is_null() {
                    return Ok(result.clone());
                }
            }
        }
    }
    Err("websocket closed without a result".to_string())
}

// ---------------------------------------------------------------------------
// Session reading
// ---------------------------------------------------------------------------

pub fn read_session(port: i32) -> Option<SignInResult> {
    let (user_agent, web_socket_url) = browser_endpoint(port, GEMINI_APP_URL);
    if web_socket_url.is_empty() {
        return None;
    }
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let reply = rt.block_on(cdp_call(
        &web_socket_url,
        r#"{"id":1,"method":"Network.getAllCookies"}"#,
    ));
    let reply = match reply {
        Ok(r) => r,
        Err(_) => return None,
    };
    let payload: Value = match serde_json::from_value(reply) {
        Ok(v) => v,
        Err(_) => return None,
    };
    let cookies = match payload.get("cookies") {
        Some(Value::Array(arr)) => arr,
        _ => return None,
    };
    let mut seen: HashMap<String, String> = HashMap::new();
    let mut parts: Vec<String> = Vec::new();
    for cookie in cookies {
        let name = cookie.get("name").and_then(Value::as_str).unwrap_or("");
        let value = cookie.get("value").and_then(Value::as_str).unwrap_or("");
        let domain = cookie.get("domain").and_then(Value::as_str).unwrap_or("");
        if !domain.ends_with("google.com") || name.is_empty() || value.is_empty() {
            continue;
        }
        if seen.contains_key(name) {
            continue;
        }
        seen.insert(name.to_string(), value.to_string());
        parts.push(format!("{name}={value}"));
    }
    if !seen.contains_key("__Secure-1PSID") || !seen.contains_key("__Secure-1PSIDTS") {
        return None;
    }
    Some(SignInResult {
        cookie_header: parts.join("; "),
        user_agent,
    })
}

pub fn read_deepseek_session(port: i32) -> Option<DeepSeekResult> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (user_agent, web_socket_url) = browser_endpoint(port, DEEPSEEK_APP_URL);
    if web_socket_url.is_empty() {
        return None;
    }
    let cookies = read_deepseek_cookies(&rt, &web_socket_url)?;
    let token = read_deepseek_user_token(&rt, &web_socket_url)?;
    Some(DeepSeekResult {
        user_token: token,
        cookie_header: cookies,
        user_agent,
    })
}

fn read_deepseek_cookies(rt: &tokio::runtime::Runtime, web_socket_url: &str) -> Option<String> {
    let reply = rt.block_on(cdp_call(
        web_socket_url,
        r#"{"id":1,"method":"Network.getAllCookies"}"#,
    ));
    let reply = match reply {
        Ok(r) => r,
        Err(_) => return None,
    };
    let payload: Value = match serde_json::from_value(reply) {
        Ok(v) => v,
        Err(_) => return None,
    };
    let cookies = match payload.get("cookies") {
        Some(Value::Array(arr)) => arr,
        _ => return None,
    };
    let mut seen: HashMap<String, String> = HashMap::new();
    let mut parts: Vec<String> = Vec::new();
    for cookie in cookies {
        let name = cookie.get("name").and_then(Value::as_str).unwrap_or("");
        let value = cookie.get("value").and_then(Value::as_str).unwrap_or("");
        let domain = cookie.get("domain").and_then(Value::as_str).unwrap_or("");
        let host = domain.trim_start_matches('.');
        if host != DEEPSEEK_HOST && !host.ends_with(&format!(".{DEEPSEEK_HOST}")) {
            continue;
        }
        if name.is_empty() || value.is_empty() {
            continue;
        }
        if seen.contains_key(name) {
            continue;
        }
        seen.insert(name.to_string(), value.to_string());
        parts.push(format!("{name}={value}"));
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("; "))
}

fn read_deepseek_user_token(rt: &tokio::runtime::Runtime, web_socket_url: &str) -> Option<String> {
    let expression = r#"localStorage.getItem("userToken")"#;
    let payload = serde_json::to_string(&serde_json::json!({
        "id": 2,
        "method": "Runtime.evaluate",
        "params": {
            "expression": expression,
            "returnByValue": true,
        }
    }))
    .ok()?;
    let reply = rt.block_on(cdp_call(web_socket_url, &payload));
    let reply = match reply {
        Ok(r) => r,
        Err(_) => return None,
    };
    let evaluated: Value = match serde_json::from_value(reply) {
        Ok(v) => v,
        Err(_) => return None,
    };
    let value = evaluated.get("value")?.as_str()?;
    if value.is_empty() {
        return None;
    }
    let token = deepseek_user_token_from_local_storage(value);
    if token.is_empty() {
        return None;
    }
    Some(token)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
static ENV_TEST_MUTEX: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_resolve_display_env_fills_wayland() {
        let _guard = ENV_TEST_MUTEX.lock().unwrap();
        unsafe {
            env::remove_var("DISPLAY");
            env::remove_var("WAYLAND_DISPLAY");
        }
        let dir = std::env::temp_dir().join(format!("test-wayland-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::File::create(dir.join("wayland-0")).unwrap();
        unsafe {
            env::set_var("XDG_RUNTIME_DIR", &dir);
        }

        let env = resolve_display_env();
        assert!(
            env.iter().any(|e| e == "WAYLAND_DISPLAY=wayland-0"),
            "the fallback WAYLAND_DISPLAY is missing"
        );
    }

    #[test]
    fn test_resolve_display_env_keeps_existing_display() {
        let _guard = ENV_TEST_MUTEX.lock().unwrap();
        unsafe {
            env::set_var("DISPLAY", ":9");
            env::remove_var("WAYLAND_DISPLAY");
        }

        let env = resolve_display_env();
        assert!(
            env.iter().any(|e| e == "DISPLAY=:9"),
            "an existing DISPLAY must be preserved"
        );
        unsafe {
            env::remove_var("DISPLAY");
        }
    }

    #[test]
    fn test_env_names_display() {
        assert!(!env_names_display(&[
            "PATH=/usr/bin".to_string(),
            "HOME=/home/x".to_string(),
        ]));
        assert!(!env_names_display(&["DISPLAY=".to_string()]));
        assert!(!env_names_display(&["WAYLAND_DISPLAY=".to_string()]));
        assert!(env_names_display(&[
            "PATH=/usr/bin".to_string(),
            "DISPLAY=:1".to_string(),
        ]));
        assert!(env_names_display(
            &["WAYLAND_DISPLAY=wayland-0".to_string()]
        ));
    }

    #[test]
    fn test_browser_names_cover_browsers() {
        let names = browser_names();
        let want = if cfg!(target_os = "windows") {
            vec!["chrome", "chromium", "brave", "msedge"]
        } else {
            vec![
                "google-chrome",
                "chromium",
                "brave-browser",
                "microsoft-edge",
            ]
        };
        for expected in &want {
            assert!(
                names.iter().any(|n| n == expected),
                "the browser list {names:?} does not name {expected:?}"
            );
        }
    }

    #[test]
    fn test_platform_browser_paths_are_absolute() {
        for path in platform_browser_paths() {
            assert!(
                path.starts_with('/') || path.contains(':'),
                "the browser path {path} is not absolute"
            );
        }
    }

    #[test]
    fn test_deepseek_user_token_reads_every_stored_shape() {
        let tests = [
            (
                "the site's own object form",
                r#"{"value":"tfWDPBARqgRC/+KfPOmhLFeW78PdKOKWiI3ro8MaP9hvRd1IoKZrMSd2L5jEaUZN","__version":"0"}"#,
                "tfWDPBARqgRC/+KfPOmhLFeW78PdKOKWiI3ro8MaP9hvRd1IoKZrMSd2L5jEaUZN",
            ),
            (
                "an unsigned-in page holds a null",
                r#"{"value":null,"__version":"0"}"#,
                "",
            ),
            ("a bare JSON string", r#""the-token""#, "the-token"),
            ("a plain value", "the-token", "the-token"),
            ("a padded value", "  the-token\n", "the-token"),
            ("an empty value", "", ""),
        ];
        for (name, raw, want) in tests {
            assert_eq!(
                deepseek_user_token_from_local_storage(raw),
                want,
                "token for {name}"
            );
        }
    }

    #[test]
    fn test_free_port() {
        let port = free_port().unwrap();
        assert!(port > 0);
        assert!(port < 65536);
    }
}
