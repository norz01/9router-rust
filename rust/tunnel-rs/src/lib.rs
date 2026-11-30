//! The Rust port of `internal/tunnel`.
//!
//! Core tunnel state management: short ID generation/validation, tunnel state
//! persistence (state.json), mode constants, and the tunnel service lifecycle.
//! Cloudflared binary management and health checking are stubbed out; the
//! platform-specific cloudflared download/spawn/kill logic is not ported.

use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

// Mode names persisted in state.json so a restart knows what to respawn.
pub const MODE_QUICK: &str = "quick";
pub const MODE_NAMED: &str = "named";
pub const MODE_AUTO: &str = "auto";

// Worker URL for the mapping service that maps a shortId onto its tunnel URL.
pub const DEFAULT_WORKER_URL: &str = "https://abc-tunnel.us";

// shortIDChars omits ambiguous characters: 0/O, 1/l/I.
const SHORT_ID_CHARS: &str = "abcdefghijklmnpqrstuvwxyz23456789";

const SHORT_ID_MIN_LEN: usize = 3;
const SHORT_ID_MAX_LEN: usize = 20;

// TunnelStatus is the handler-facing view of the tunnel.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TunnelStatus {
    pub enabled: bool,
    pub settings_enabled: bool,
    pub tunnel_url: String,
    pub short_id: String,
    pub public_url: String,
    pub running: bool,
    pub mode: String,
    pub custom_domain: String,
    pub previous_url: String,
    pub rotated_at: Option<String>,
    pub state: String,
}

// EnableResult is returned to the dashboard after a successful enable.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnableResult {
    pub success: bool,
    pub tunnel_url: String,
    pub short_id: String,
    pub public_url: String,
    pub mode: String,
    pub already_run: bool,
}

// State is the persisted quick-tunnel identity. shortId is what makes the
// public URL stable across restarts, so it is written once and reused.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct State {
    pub short_id: String,
    pub tunnel_url: String,
    pub previous_url: String,
    pub rotated_at: Option<String>,
    pub mode: String,
}

// ValidateShortID reports whether an operator-supplied shortId is usable as a
// DNS label.
pub fn validate_short_id(id: &str) -> Result<(), String> {
    if id.len() < SHORT_ID_MIN_LEN || id.len() > SHORT_ID_MAX_LEN {
        return Err(format!(
            "tunnel: length must be {}-{} characters, got {}",
            SHORT_ID_MIN_LEN,
            SHORT_ID_MAX_LEN,
            id.len()
        ));
    }
    if id.starts_with('-') || id.ends_with('-') {
        return Err("tunnel: must not start or end with a hyphen".to_string());
    }
    for r in id.chars() {
        match r {
            r if r.is_ascii_lowercase() || r.is_ascii_digit() || r == '-' => {}
            _ => {
                return Err(format!(
                    "tunnel: invalid character {r:?} (lowercase letters, digits and hyphens only)"
                ))
            }
        }
    }
    Ok(())
}

// GenerateShortID mints a random identifier. Used when the operator leaves the
// field empty, and as the fallback when a stored id fails validation.
pub fn generate_short_id() -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    SystemTime::now().hash(&mut hasher);
    std::thread::current().id().hash(&mut hasher);
    let hash = hasher.finish();
    let mut b = String::with_capacity(6);
    let mut h = hash;
    for _ in 0..6 {
        b.push(SHORT_ID_CHARS.as_bytes()[(h % SHORT_ID_CHARS.len() as u64) as usize] as char);
        h /= SHORT_ID_CHARS.len() as u64;
    }
    b
}

// ResolveShortID normalises an operator-supplied id into the bare form the
// worker expects, falling back to a fresh random one when it does not validate.
pub fn resolve_short_id(custom: &str) -> String {
    let mut custom = custom.trim().to_lowercase();
    // Trim ONE typed 'r' prefix: an operator who pasted `rrajaja` has typed the
    // prefix twice, and one pass would leave `rajaja` — still wrong.
    // Only one leading `r` is removed, and only when what follows is long
    // enough to be a real id.
    if custom.len() > SHORT_ID_MIN_LEN && custom.starts_with("rr") {
        custom = custom[1..].to_string();
    }
    if !custom.is_empty() && validate_short_id(&custom).is_ok() {
        return custom;
    }
    generate_short_id()
}

// ValidateShortID is a public wrapper around validate_short_id.
pub fn validate_short_id_public(id: &str) -> bool {
    validate_short_id(id).is_ok()
}

// stateFilePath returns the path to state.json.
pub fn state_file_path() -> String {
    // Use the same data dir as config; placeholder implementation.
    std::env::temp_dir().join("tunnel").join("state.json").to_string_lossy().to_string()
}

// LoadState reads the persisted identity. A missing or corrupt file is not an
// error: the tunnel simply has no history.
pub fn load_state() -> Option<State> {
    let path = state_file_path();
    let data = std::fs::read_to_string(&path).ok()?;
    serde_json::from_str(&data).ok()
}

// SaveState writes the identity.
pub fn save_state(st: &State) -> Result<(), String> {
    let path = state_file_path();
    if let Some(parent) = std::path::Path::new(&path).parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let data = serde_json::to_string(st).map_err(|e| e.to_string())?;
    std::fs::write(path, data).map_err(|e| e.to_string())
}

// RecordTunnelURL stores the address a running tunnel reported, keeping the
// previous one when it changed.
pub fn record_tunnel_url(url: &str) -> Result<(), String> {
    let mut st = load_state().unwrap_or_default();
    let rotated = !st.tunnel_url.is_empty() && st.tunnel_url != url;
    if rotated {
        st.previous_url = st.tunnel_url.clone();
        st.rotated_at = Some(SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs().to_string());
    }
    st.tunnel_url = url.to_string();
    save_state(&st)
}

// ClearTunnelURL keeps the shortId but drops the URL.
pub fn clear_tunnel_url() -> Result<(), String> {
    let mut st = load_state().unwrap_or_default();
    st.tunnel_url = String::new();
    save_state(&st)
}

// service holds the in-process tunnel state.
pub struct Service {
    pub mu: Mutex<ServiceInner>,
}

pub struct ServiceInner {
    pub spawn_in_progress: bool,
    pub active_port: i32,
    pub last_restart_at: Option<u64>,
    pub last_tailscale_restart_at: Option<u64>,
    pub tailscale_port: i32,
}

static SVC: OnceLock<Service> = OnceLock::new();

pub fn service() -> &'static Service {
    SVC.get_or_init(|| Service {
        mu: Mutex::new(ServiceInner {
            spawn_in_progress: false,
            active_port: 0,
            last_restart_at: None,
            last_tailscale_restart_at: None,
            tailscale_port: 0,
        }),
    })
}

// IsReconnecting reports whether an enable is in flight.
pub fn is_reconnecting() -> bool {
    let s = service();
    let inner = s.mu.lock().unwrap();
    inner.spawn_in_progress
}

// localPort is the origin cloudflared forwards to.
pub fn local_port() -> i32 {
    // Use config if available; default 20130.
    20130
}

// Enable starts the tunnel and waits until it carries traffic.
// Stubbed: cloudflared integration not ported.
pub fn enable(_opts: TunnelOptions) -> Result<EnableResult, String> {
    Err("tunnel: cloudflared integration not ported".to_string())
}

// Disable stops the tunnel.
pub fn disable() -> Result<(), String> {
    Ok(())
}

// Status reports the tunnel as the dashboard sees it.
pub fn status(settings_enabled: bool, _settings_url: &str, custom_domain: &str) -> TunnelStatus {
    let st = load_state().unwrap_or_default();
    let mode = if st.mode.is_empty() { MODE_QUICK.to_string() } else { st.mode.clone() };
    let short_id = st.short_id.clone();
    let tunnel_url = st.tunnel_url.clone();

    let running = is_reconnecting(); // placeholder
    let public = if short_id.is_empty() {
        String::new()
    } else {
        format!("https://r{short_id}.abc-tunnel.us")
    };
    let (tunnel_url, public) = if mode == MODE_NAMED || mode == MODE_AUTO {
        let cd = if custom_domain.is_empty() {
            tunnel_url.clone()
        } else {
            normalise_domain(custom_domain)
        };
        (cd.clone(), cd)
    } else {
        (tunnel_url.clone(), public)
    };

    let state_str = connection_state(settings_enabled, running, &tunnel_url);

    TunnelStatus {
        enabled: settings_enabled && running,
        settings_enabled,
        tunnel_url,
        short_id,
        public_url: public,
        running,
        mode,
        custom_domain: custom_domain.to_string(),
        previous_url: st.previous_url,
        rotated_at: st.rotated_at.clone(),
        state: state_str,
    }
}

fn connection_state(settings_enabled: bool, running: bool, url: &str) -> String {
    if !settings_enabled {
        return "off".to_string();
    }
    if !running {
        return "error".to_string();
    }
    if url.is_empty() {
        return "connecting".to_string();
    }
    "connected".to_string()
}

fn normalise_domain(domain: &str) -> String {
    let domain = domain.trim();
    if domain.is_empty() {
        return String::new();
    }
    let domain = if !domain.contains("://") {
        format!("https://{domain}")
    } else {
        domain.to_string()
    };
    // Parse hostname only.
    if let Ok(u) = url::Url::parse(&domain) {
        if let Some(host) = u.host_str() {
            if !host.is_empty() {
                return format!("https://{host}");
            }
        }
    }
    domain
}

pub fn public_url(short_id: &str) -> String {
    if short_id.is_empty() {
        return String::new();
    }
    format!("https://r{short_id}.abc-tunnel.us")
}

// TunnelOptions is what the operator configures for one tunnel.
#[derive(Debug, Clone, Default)]
pub struct TunnelOptions {
    pub custom_short_id: String,
    pub token: String,
    pub custom_domain: String,
    pub protocol: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_validate_short_id() {
        assert!(validate_short_id("abc").is_ok());
        assert!(validate_short_id("abc-123").is_ok());
        assert!(validate_short_id("-abc").is_err());
        assert!(validate_short_id("abc-").is_err());
        assert!(validate_short_id("ab").is_err());
        assert!(validate_short_id("ABC").is_err());
        assert!(validate_short_id("abc@def").is_err());
    }

    #[test]
    fn test_generate_short_id() {
        let id = generate_short_id();
        assert_eq!(id.len(), 6);
        assert!(validate_short_id(&id).is_ok());
    }

    #[test]
    fn test_resolve_short_id() {
        assert_eq!(resolve_short_id("rrajaja"), "rajaja");
        assert_eq!(resolve_short_id("router"), "router"); // legitimate, not trimmed
        assert!(!resolve_short_id("").is_empty());
    }

    #[test]
    fn test_public_url() {
        let url = public_url("abc123");
        assert_eq!(url, "https://rabc123.abc-tunnel.us");
        assert!(url.contains("abc123"));
    }

    #[test]
    fn test_normalise_domain() {
        assert_eq!(normalise_domain("example.com"), "https://example.com");
        assert_eq!(normalise_domain("https://example.com"), "https://example.com");
        assert_eq!(normalise_domain(""), "");
    }
}
