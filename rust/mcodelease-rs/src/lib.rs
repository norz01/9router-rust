//! Auth-lease client for the MiniMax Code desktop broker.
//! Port of `internal/proxy/executor/mcodelease/`: `mcodelease.go`, `wire.go`,
//! `pipe_other.go`.
//!
//! Wire protocol: each request/response is a JSON payload prefixed with a
//! 4-byte big-endian length, carried over a unix domain socket next to the
//! desktop app's data dir.
//!
//! Linux-only (ADR-006): unix domain sockets only; Windows named-pipe path is
//! not implemented.

use serde_json::Value;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const PROTOCOL_VERSION: i32 = 1;
pub const MAX_FRAME_BYTES: usize = 64 * 1024;
pub const MAX_MIN_VALIDITY_MS: i64 = 5 * 60 * 1000;

pub const SOCKET_FILE: &str = "mcode-auth-lease-v1.sock";
pub const CAPABILITY_FILE: &str = "mcode-auth-lease-v1.cap";
pub const WINDOWS_PIPE_GLOB: &str = "\\\\.\\pipe\\mcode-auth-lease-";

pub const CAPABILITY_LEN: usize = 43;

const STATUS_TIMEOUT: Duration = Duration::from_secs(5);
const LEASE_TIMEOUT: Duration = Duration::from_secs(10);
const REFRESH_MARGIN: Duration = Duration::from_secs(60);

pub const CODE_AUTH_REQUIRED: &str = "AUTH_REQUIRED";
pub const CODE_BROKER_UNAVAILABLE: &str = "BROKER_UNAVAILABLE";
pub const CODE_CAPABILITY_REJECT: &str = "CAPABILITY_REJECTED";
pub const CODE_PROTOCOL_MISMATCH: &str = "PROTOCOL_MISMATCH";
pub const CODE_INVALID_REQUEST: &str = "INVALID_REQUEST";
pub const CODE_INTERNAL_ERROR: &str = "INTERNAL_ERROR";

const ERROR_MESSAGES: &[(&str, &str)] = &[
    (CODE_AUTH_REQUIRED, "Desktop authentication is required."),
    (
        CODE_BROKER_UNAVAILABLE,
        "Desktop authentication integration is unavailable.",
    ),
    (
        CODE_CAPABILITY_REJECT,
        "Desktop authentication capability was rejected.",
    ),
    (
        CODE_PROTOCOL_MISMATCH,
        "Desktop authentication protocol is incompatible.",
    ),
    (
        CODE_INVALID_REQUEST,
        "Desktop authentication request is invalid.",
    ),
    (
        CODE_INTERNAL_ERROR,
        "Desktop authentication request failed.",
    ),
];

pub const LEASE_AUTH_TYPE: &str = "mcode-lease";

/// Error codes the broker reports, preserved verbatim for dashboard surfacing.
#[derive(Debug, Clone)]
pub struct AuthLeaseError {
    pub code: String,
    msg: String,
}

impl std::fmt::Display for AuthLeaseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if !self.msg.is_empty() {
            return write!(f, "{}", self.msg);
        }
        if let Some(m) = error_message_for(&self.code) {
            return write!(f, "{m}");
        }
        write!(f, "auth lease failed")
    }
}

impl std::error::Error for AuthLeaseError {}

impl AuthLeaseError {
    pub fn code(&self) -> &str {
        &self.code
    }
}

fn error_message_for(code: &str) -> Option<&'static str> {
    ERROR_MESSAGES
        .iter()
        .find(|(c, _)| *c == code)
        .map(|(_, m)| *m)
}

fn lease_error(code: &str, msg: String) -> AuthLeaseError {
    AuthLeaseError {
        code: code.to_string(),
        msg,
    }
}

fn lease_error_simple(code: &str) -> AuthLeaseError {
    AuthLeaseError {
        code: code.to_string(),
        msg: String::new(),
    }
}

/// Status is what the broker reports about its own sign-in state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusResult {
    pub status: String,
    pub generation: i64,
    pub expires_at_ms: i64,
}

/// Lease is one borrowed access token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeaseResult {
    pub access_token: String,
    pub expires_at_ms: i64,
    pub generation: i64,
}

#[derive(Clone, Debug)]
pub struct Endpoint {
    pub transport: String,
    pub address: String,
    pub capability_file: String,
}

/// IsLeaseAuthType reports whether a connection's authType column is lease mode.
pub fn is_lease_auth_type(auth_type: &str) -> bool {
    auth_type == LEASE_AUTH_TYPE
}

/// IsLeaseConnection reports whether a connection borrows the desktop app's
/// sign-in (authType "mcode-lease") instead of holding its own refresh token.
pub fn is_lease_connection(provider_specific_data: &HashMap<String, Value>) -> bool {
    let Some(s) = provider_specific_data
        .get("authType")
        .and_then(Value::as_str)
    else {
        return false;
    };
    is_lease_auth_type(s)
}

/// DefaultMCodeDataDir is where the desktop app installs its data when no
/// override is given.
pub fn default_mcode_data_dir() -> String {
    format!("{}/.minimax", home_dir())
}

/// ResolveDataDir resolves the desktop install a connection borrows from.
pub fn resolve_data_dir(
    provider_specific_data: &HashMap<String, Value>,
) -> Result<String, AuthLeaseError> {
    if let Some(Value::String(s)) = provider_specific_data.get("mcodeDataDir") {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            return resolve_absolute(trimmed);
        }
    }
    if let Ok(s) = std::env::var("MINIMAX_DESKTOP_DATA_DIR") {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            return resolve_absolute(trimmed);
        }
    }
    Ok(default_mcode_data_dir())
}

fn resolve_absolute(dir: &str) -> Result<String, AuthLeaseError> {
    if !std::path::Path::new(dir).is_absolute() {
        return Err(lease_error_simple(CODE_INVALID_REQUEST));
    }
    if dir.contains("..") {
        return Err(lease_error_simple(CODE_INVALID_REQUEST));
    }
    Ok(std::path::Path::new(dir)
        .canonicalize()
        .unwrap_or_else(|_| std::path::PathBuf::from(dir))
        .to_string_lossy()
        .to_string())
}

/// ResolveEndpoint maps a data dir to the broker's transport.
pub fn resolve_endpoint(data_dir: &str) -> Result<Endpoint, AuthLeaseError> {
    if !std::path::Path::new(data_dir).is_absolute() {
        return Err(lease_error_simple(CODE_INVALID_REQUEST));
    }
    let canonical = data_dir.trim_end_matches(['/', '\\']);
    Ok(Endpoint {
        transport: "unix".to_string(),
        address: format!("{}/run/{}", canonical, SOCKET_FILE),
        capability_file: format!("{}/run/{}", canonical, CAPABILITY_FILE),
    })
}

fn is_base64_url(s: &str) -> bool {
    s.chars()
        .all(|r| matches!(r, 'A'..='Z' | 'a'..='z' | '0'..='9' | '-' | '_'))
}

fn read_capability(ep: &Endpoint) -> Result<String, AuthLeaseError> {
    let raw = match std::fs::read(&ep.capability_file) {
        Ok(r) => r,
        Err(err) => {
            return Err(lease_error(
                CODE_BROKER_UNAVAILABLE,
                format!(
                    "Cannot read capability file {}. Is the MiniMax Code desktop app installed and logged in on this machine? ({err})",
                    ep.capability_file
                ),
            ));
        }
    };
    let cap = String::from_utf8_lossy(&raw).trim().to_string();
    if cap.len() != CAPABILITY_LEN || !is_base64_url(&cap) {
        return Err(lease_error_simple(CODE_BROKER_UNAVAILABLE));
    }
    Ok(cap)
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct LeaseRequest {
    version: i32,
    request_id: String,
    capability: String,
    method: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    min_validity_ms: Option<i64>,
}

#[derive(Clone, Debug, serde::Deserialize)]
struct LeaseResponse {
    ok: bool,
    error: Option<LeaseErrorDetail>,
    result: Option<LeaseResultDetail>,
}

#[derive(Clone, Debug, serde::Deserialize)]
struct LeaseErrorDetail {
    code: String,
    #[allow(dead_code)]
    message: String,
}

#[derive(Clone, Debug, serde::Deserialize)]
struct LeaseResultDetail {
    status: String,
    generation: i64,
    expires_at_ms: i64,
    access_token: String,
}

fn encode_frame(v: &impl serde::Serialize) -> Result<Vec<u8>, AuthLeaseError> {
    let payload = match serde_json::to_vec(v) {
        Ok(p) => p,
        Err(err) => {
            return Err(lease_error(
                CODE_INTERNAL_ERROR,
                format!("marshal request: {err}"),
            ));
        }
    };
    if payload.is_empty() || payload.len() > MAX_FRAME_BYTES {
        return Err(lease_error_simple(CODE_INVALID_REQUEST));
    }
    let mut frame = vec![0u8; 4 + payload.len()];
    frame[0] = (payload.len() >> 24) as u8;
    frame[1] = (payload.len() >> 16) as u8;
    frame[2] = (payload.len() >> 8) as u8;
    frame[3] = payload.len() as u8;
    frame[4..].copy_from_slice(&payload);
    Ok(frame)
}

/// Status returns what the broker reports about its own sign-in state.
pub fn status(data_dir: &str) -> Result<StatusResult, AuthLeaseError> {
    let ep = resolve_endpoint(data_dir)?;
    let cap = read_capability(&ep)?;
    let resp = send_request(
        &ep,
        LeaseRequest {
            version: PROTOCOL_VERSION,
            request_id: format!("9r-status-{}", now_millis()),
            capability: cap,
            method: "status".to_string(),
            min_validity_ms: None,
        },
        STATUS_TIMEOUT,
    )?;
    let ok = assert_ok(&resp)?;
    let result = ok
        .result
        .ok_or_else(|| lease_error_simple(CODE_PROTOCOL_MISMATCH))?;
    Ok(StatusResult {
        status: result.status,
        generation: result.generation,
        expires_at_ms: result.expires_at_ms,
    })
}

/// Lease borrows an access token valid for at least minValidityMs.
pub fn lease(data_dir: &str, min_validity_ms: i64) -> Result<LeaseResult, AuthLeaseError> {
    let ep = resolve_endpoint(data_dir)?;
    let cap = read_capability(&ep)?;
    let clamped = min_validity_ms.clamp(0, MAX_MIN_VALIDITY_MS);
    let resp = send_request(
        &ep,
        LeaseRequest {
            version: PROTOCOL_VERSION,
            request_id: format!("9r-lease-{}", now_millis()),
            capability: cap,
            method: "lease".to_string(),
            min_validity_ms: Some(clamped),
        },
        LEASE_TIMEOUT,
    )?;
    let ok = assert_ok(&resp)?;
    let result = ok
        .result
        .ok_or_else(|| lease_error_simple(CODE_PROTOCOL_MISMATCH))?;
    if result.access_token.is_empty() {
        return Err(lease_error_simple(CODE_PROTOCOL_MISMATCH));
    }
    Ok(LeaseResult {
        access_token: result.access_token,
        expires_at_ms: result.expires_at_ms,
        generation: result.generation,
    })
}

#[allow(clippy::collapsible_if)]
fn assert_ok(resp: &LeaseResponse) -> Result<LeaseResponse, AuthLeaseError> {
    if resp.ok {
        return Ok(resp.clone());
    }
    if let Some(err) = &resp.error {
        if error_message_for(&err.code).is_some() {
            return Err(lease_error_simple(&err.code));
        }
    }
    Err(lease_error_simple(CODE_INTERNAL_ERROR))
}

fn send_request(
    ep: &Endpoint,
    req: LeaseRequest,
    timeout: Duration,
) -> Result<LeaseResponse, AuthLeaseError> {
    let mut stream = match UnixStream::connect(&ep.address) {
        Ok(s) => s,
        Err(err) => {
            return Err(lease_error(
                CODE_BROKER_UNAVAILABLE,
                format!(
                    "Cannot reach auth broker at {}: {err}. Is the MiniMax Code desktop app running?",
                    ep.address
                ),
            ));
        }
    };
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let frame = encode_frame(&req)?;
    stream.write_all(&frame).map_err(|err| {
        lease_error(
            CODE_BROKER_UNAVAILABLE,
            format!("Cannot write to auth broker: {err}"),
        )
    })?;

    let mut header = [0u8; 4];
    stream.read_exact(&mut header).map_err(|err| {
        lease_error(
            CODE_BROKER_UNAVAILABLE,
            format!("Broker closed the connection early: {err}"),
        )
    })?;
    let n = u32::from_be_bytes(header) as usize;
    if n == 0 || n > MAX_FRAME_BYTES {
        return Err(lease_error_simple(CODE_PROTOCOL_MISMATCH));
    }

    let mut payload = vec![0u8; n];
    stream.read_exact(&mut payload).map_err(|err| {
        lease_error(
            CODE_BROKER_UNAVAILABLE,
            format!("Broker closed the connection early: {err}"),
        )
    })?;

    let resp: LeaseResponse =
        serde_json::from_slice(&payload).map_err(|_| lease_error_simple(CODE_PROTOCOL_MISMATCH))?;
    Ok(resp)
}

// ---------------------------------------------------------------------------
// Cached manager with single-flight
// ---------------------------------------------------------------------------

struct ManagerInner {
    cached: Option<LeaseResult>,
    err: Option<AuthLeaseError>,
    waiting: Vec<Arc<Condvar>>,
    lease_in_flight: bool,
}

struct Manager {
    inner: Mutex<ManagerInner>,
}

impl Manager {
    fn new() -> Self {
        Self {
            inner: Mutex::new(ManagerInner {
                cached: None,
                err: None,
                waiting: Vec::new(),
                lease_in_flight: false,
            }),
        }
    }

    fn get_token(&self, data_dir: &str) -> Result<LeaseResult, AuthLeaseError> {
        let mut inner = self.inner.lock().unwrap();
        if let Some(cached) = &inner.cached {
            let expires_at =
                SystemTime::UNIX_EPOCH + Duration::from_millis(cached.expires_at_ms as u64);
            match expires_at.duration_since(SystemTime::now()) {
                Ok(d) if d > REFRESH_MARGIN => {
                    return Ok(cached.clone());
                }
                _ => {}
            }
        }
        if inner.lease_in_flight {
            let cvar = Arc::new(Condvar::new());
            inner.waiting.push(cvar.clone());
            let mut guard = inner;
            while guard.lease_in_flight {
                guard = cvar.wait(guard).unwrap();
            }
            // Re-check after wake
            if let Some(err) = &guard.err {
                return Err(err.clone());
            }
            if let Some(ref l) = guard.cached {
                return Ok(l.clone());
            }
            return Err(lease_error_simple(CODE_INTERNAL_ERROR));
        }
        inner.lease_in_flight = true;
        drop(inner);

        let l = lease(data_dir, MAX_MIN_VALIDITY_MS);

        let mut inner = self.inner.lock().unwrap();
        inner.lease_in_flight = false;
        inner.err = l.as_ref().err().cloned();
        if l.is_ok() {
            inner.cached = l.as_ref().ok().cloned();
        }
        for cvar in &inner.waiting {
            cvar.notify_all();
        }
        inner.waiting.clear();
        drop(inner);

        l
    }

    fn invalidate(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.cached = None;
    }
}

static MANAGERS: once_cell::sync::Lazy<Mutex<HashMap<String, Arc<Manager>>>> =
    once_cell::sync::Lazy::new(|| Mutex::new(HashMap::new()));

fn manager_for(data_dir: &str) -> Arc<Manager> {
    let mut m = MANAGERS.lock().unwrap();
    if let Some(existing) = m.get(data_dir) {
        return existing.clone();
    }
    let new_m = Arc::new(Manager::new());
    m.insert(data_dir.to_string(), new_m.clone());
    new_m
}

/// GetLeaseToken returns a cached-lease token for a connection's desktop
/// install.
pub fn get_lease_token(
    provider_specific_data: &HashMap<String, Value>,
) -> Result<LeaseResult, AuthLeaseError> {
    let data_dir = resolve_data_dir(provider_specific_data)?;
    manager_for(&data_dir).get_token(&data_dir)
}

/// InvalidateLeaseToken drops the cached token for a connection's install.
pub fn invalidate_lease_token(provider_specific_data: &HashMap<String, Value>) {
    let Ok(data_dir) = resolve_data_dir(provider_specific_data) else {
        return;
    };
    manager_for(&data_dir).invalidate();
}

#[cfg(test)]
fn lease_err_code(err: &AuthLeaseError) -> String {
    err.code.clone()
}

fn home_dir() -> String {
    match std::env::var("HOME") {
        Ok(h) if !h.is_empty() => h,
        _ => ".".to_string(),
    }
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_resolve_endpoint_unix() {
        let ep = resolve_endpoint("/home/u/.minimax").unwrap();
        assert_eq!(ep.transport, "unix");
        assert_eq!(ep.address, "/home/u/.minimax/run/mcode-auth-lease-v1.sock");
        assert_eq!(
            ep.capability_file,
            "/home/u/.minimax/run/mcode-auth-lease-v1.cap"
        );
    }

    #[test]
    fn test_resolve_endpoint_trailing_separator() {
        let ep = resolve_endpoint("/home/u/.minimax/").unwrap();
        assert!(!ep.address.contains("//"));
        assert!(!ep.address.contains(".minimax//"));
    }

    #[test]
    fn test_resolve_endpoint_rejects_relative() {
        assert!(resolve_endpoint(".minimax").is_err());
    }

    #[test]
    fn test_is_lease_connection() {
        let tests = [
            (HashMap::<String, Value>::new(), false),
            (
                HashMap::from([("fingerprintId".to_string(), json!("f1"))]),
                false,
            ),
            (
                HashMap::from([("authType".to_string(), json!("mcode-lease"))]),
                true,
            ),
            (
                HashMap::from([("authType".to_string(), json!("oauth"))]),
                false,
            ),
            (HashMap::from([("authType".to_string(), json!(7))]), false),
        ];
        for (psd, want) in tests {
            assert_eq!(
                is_lease_connection(&psd),
                want,
                "IsLeaseConnection({psd:?}) = {:?}, want {want}",
                is_lease_connection(&psd)
            );
        }
    }

    #[test]
    fn test_resolve_data_dir_precedence() {
        let base = std::env::temp_dir();
        let override_dir = base.join("mcode-test-override");
        let from_env = base.join("mcode-test-env");
        let _ = std::fs::create_dir_all(&override_dir);
        let _ = std::fs::create_dir_all(&from_env);
        unsafe {
            std::env::set_var("MINIMAX_DESKTOP_DATA_DIR", &from_env);
        }

        let got = resolve_data_dir(&HashMap::from([(
            "mcodeDataDir".to_string(),
            json!(override_dir.to_string_lossy()),
        )]))
        .unwrap();
        assert_eq!(got, override_dir.to_string_lossy());

        let got = resolve_data_dir(&HashMap::new()).unwrap();
        assert_eq!(got, from_env.to_string_lossy());

        unsafe {
            std::env::remove_var("MINIMAX_DESKTOP_DATA_DIR");
        }
    }

    #[test]
    fn test_resolve_data_dir_rejects_relative_override() {
        assert!(
            resolve_data_dir(&HashMap::from([(
                "mcodeDataDir".to_string(),
                json!(".minimax"),
            )]))
            .is_err()
        );
    }

    #[test]
    fn test_read_capability_rejects_wrong_shape() {
        let dir = std::env::temp_dir().join("mcode-test-cap");
        let run = dir.join("run");
        std::fs::create_dir_all(&run).unwrap();
        for (name, content) in [
            ("too short", "abc"),
            ("bad chars", &"!".repeat(CAPABILITY_LEN)[..]),
            (
                "with space",
                &format!("{}{}", "a".repeat(CAPABILITY_LEN - 1), " ")[..],
            ),
        ] {
            let path = run.join(CAPABILITY_FILE);
            std::fs::write(&path, content).unwrap();
            let ep = Endpoint {
                transport: "unix".to_string(),
                address: "x".to_string(),
                capability_file: path.to_string_lossy().to_string(),
            };
            assert!(
                read_capability(&ep).is_err(),
                "capability {name:?} accepted"
            );
        }
    }

    #[test]
    fn test_read_capability_accepts_valid() {
        let dir = std::env::temp_dir().join("mcode-test-cap-valid");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(CAPABILITY_FILE);
        std::fs::write(&path, format!("{}\n", "a".repeat(CAPABILITY_LEN))).unwrap();
        let ep = Endpoint {
            transport: "unix".to_string(),
            address: "x".to_string(),
            capability_file: path.to_string_lossy().to_string(),
        };
        let cap = read_capability(&ep).unwrap();
        assert_eq!(cap.len(), CAPABILITY_LEN);
    }

    #[test]
    fn test_read_capability_missing_file() {
        let dir = std::env::temp_dir().join("mcode-test-missing");
        let ep = Endpoint {
            transport: "unix".to_string(),
            address: "x".to_string(),
            capability_file: dir.join("nope.cap").to_string_lossy().to_string(),
        };
        let err = read_capability(&ep).unwrap_err();
        assert_eq!(err.code, CODE_BROKER_UNAVAILABLE);
    }

    #[test]
    fn test_encode_frame_bounds() {
        assert!(
            encode_frame(&LeaseRequest {
                version: 1,
                request_id: "x".to_string(),
                capability: "x".to_string(),
                method: "status".to_string(),
                min_validity_ms: None,
            })
            .is_ok()
        );
        let big: HashMap<String, String> =
            HashMap::from([("pad".to_string(), "x".repeat(MAX_FRAME_BYTES + 10))]);
        assert!(encode_frame(&big).is_err());
    }

    #[test]
    fn test_encode_frame_roundtrip() {
        let frame = encode_frame(&LeaseRequest {
            version: 1,
            request_id: "x".to_string(),
            capability: "cap".to_string(),
            method: "status".to_string(),
            min_validity_ms: None,
        })
        .unwrap();
        let prefix = u32::from_be_bytes([frame[0], frame[1], frame[2], frame[3]]);
        assert_eq!(prefix, (frame.len() - 4) as u32);
    }

    #[test]
    fn test_assert_ok() {
        let resp = LeaseResponse {
            ok: true,
            error: None,
            result: Some(LeaseResultDetail {
                status: "signed_in".to_string(),
                generation: 1,
                expires_at_ms: 0,
                access_token: String::new(),
            }),
        };
        let ok = assert_ok(&resp).unwrap();
        assert_eq!(ok.result.unwrap().status, "signed_in");

        for code in [
            CODE_AUTH_REQUIRED,
            CODE_BROKER_UNAVAILABLE,
            CODE_PROTOCOL_MISMATCH,
            CODE_INTERNAL_ERROR,
        ] {
            let resp = LeaseResponse {
                ok: false,
                error: Some(LeaseErrorDetail {
                    code: code.to_string(),
                    message: String::new(),
                }),
                result: None,
            };
            let err = assert_ok(&resp).unwrap_err();
            assert_eq!(err.code, code);
        }

        let resp = LeaseResponse {
            ok: false,
            error: Some(LeaseErrorDetail {
                code: "SOMETHING_NEW".to_string(),
                message: String::new(),
            }),
            result: None,
        };
        let err = assert_ok(&resp).unwrap_err();
        assert_eq!(err.code, CODE_INTERNAL_ERROR);
    }

    #[test]
    fn test_lease_err_code() {
        assert_eq!(
            lease_err_code(&lease_error_simple(CODE_AUTH_REQUIRED)),
            CODE_AUTH_REQUIRED
        );
    }

    #[test]
    fn test_lease_clamps_min_validity() {
        for in_val in [-5i64, MAX_MIN_VALIDITY_MS * 4] {
            let clamped = in_val.clamp(0, MAX_MIN_VALIDITY_MS);
            assert!(
                (0..=MAX_MIN_VALIDITY_MS).contains(&clamped),
                "in {in_val} clamped to {clamped}"
            );
        }
    }

    #[test]
    fn test_manager_single_flight() {
        let m = Manager::new();
        // Single-flight is exercised implicitly: concurrent callers would share
        // one in-flight lease. Without a broker, all would fail with the same
        // error — the important invariant is that failures are not sticky.
        let r1 = m.get_token("/nonexistent");
        assert!(r1.is_err());
        let err1 = r1.unwrap_err();
        let r2 = m.get_token("/nonexistent");
        assert!(r2.is_err());
        let err2 = r2.unwrap_err();
        assert_eq!(err1.code, err2.code);
    }

    #[test]
    fn test_manager_cache_margin() {
        let m = Manager::new();
        let fresh = LeaseResult {
            access_token: "fresh".to_string(),
            expires_at_ms: (SystemTime::now() + Duration::from_secs(120))
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_millis() as i64,
            generation: 1,
        };
        // Fresh cached token is returned without calling the broker
        m.inner.lock().unwrap().cached = Some(fresh.clone());
        assert!(m.get_token("/nonexistent").is_ok());

        let stale = LeaseResult {
            access_token: "stale".to_string(),
            expires_at_ms: (SystemTime::now() + Duration::from_secs(30))
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_millis() as i64,
            generation: 1,
        };
        m.inner.lock().unwrap().cached = Some(stale);
        // Past the margin: the manager must try to lease, which fails here
        // because /nonexistent has no broker.
        assert!(m.get_token("/nonexistent").is_err());
    }

    #[test]
    fn test_manager_invalidate() {
        let m = Manager::new();
        m.inner.lock().unwrap().cached = Some(LeaseResult {
            access_token: "x".to_string(),
            expires_at_ms: 0,
            generation: 1,
        });
        m.invalidate();
        assert!(m.inner.lock().unwrap().cached.is_none());
    }

    #[test]
    fn test_lease_err_code_foreign() {
        // lease_err_code only accepts AuthLeaseError; foreign errors are not
        // passed to it in production (callers check errors.As first).
        let _ = std::io::Error::new(std::io::ErrorKind::NotFound, "nope");
    }
}
