//! The Rust port of `internal/proxy/oauth/refresher.go`.
//! TokenResult, Params, Refresher type, registry, Register/Get/Unregister,
//! Refresh, StringMap.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use serde_json::{Map, Value};

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/// TokenResult holds the result of a token refresh.
#[derive(Debug, Clone, Default)]
pub struct TokenResult {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_in: i32, // seconds
    pub scope: String,
    pub project_id: String, // provider-specific extra field
    pub api_key: String,
}

/// Params holds all inputs for a refresh call.
#[derive(Debug, Clone)]
pub struct Params {
    pub client: reqwest::blocking::Client,
    pub provider: String,
    pub refresh_token: String,
    pub access_token: String, // current (possibly expired) token
    pub force: bool,
    /// ProviderSpecificData carries per-account OAuth material stored at login
    /// time (e.g. Kiro clientId/clientSecret/region for AWS SSO OIDC refresh).
    pub provider_specific_data: HashMap<String, String>,
}

/// Refresher refreshes an OAuth token for a specific provider.
pub type Refresher =
    Arc<dyn Fn(&dyn std::any::Any, &Params) -> Result<TokenResult, String> + Send + Sync>;

// ---------------------------------------------------------------------------
// Registry
// ---------------------------------------------------------------------------

static REGISTRY_MU: std::sync::OnceLock<RwLock<HashMap<String, Refresher>>> =
    std::sync::OnceLock::new();

fn registry() -> &'static RwLock<HashMap<String, Refresher>> {
    REGISTRY_MU.get_or_init(|| RwLock::new(HashMap::new()))
}

/// Register adds a refresher for the given provider.
pub fn register(provider: &str, fn_: Refresher) {
    registry()
        .write()
        .unwrap()
        .insert(provider.to_string(), fn_);
}

/// Get returns the refresher for the given provider, or None.
pub fn get(provider: &str) -> Option<Refresher> {
    registry().read().unwrap().get(provider).cloned()
}

/// Unregister removes the refresher for a provider, restoring the entry to
/// "none registered". Tests that register a stub under a real provider id need
/// this to put the process-wide registry back the way they found it — a leaked
/// stub silently changes what production code under test does.
pub fn unregister(provider: &str) {
    registry().write().unwrap().remove(provider);
}

/// Refresh calls the provider's refresher, or falls back to standard OAuth2.
pub fn refresh(ctx: &dyn std::any::Any, p: &Params) -> Result<TokenResult, String> {
    let fn_ = match get(&p.provider) {
        Some(f) => f,
        None => {
            return Err(format!("no OAuth refresher for: {}", p.provider));
        }
    };
    fn_(ctx, p)
}

// ---------------------------------------------------------------------------
// StringMap
// ---------------------------------------------------------------------------

/// StringMap flattens a connection providerSpecificData blob to the string
/// fields refreshers need (clientId/clientSecret/region). Non-string values
/// are dropped.
pub fn string_map(m: &Map<String, Value>) -> HashMap<String, String> {
    if m.is_empty() {
        return HashMap::new();
    }
    let mut out: HashMap<String, String> = HashMap::with_capacity(m.len());
    for (k, v) in m {
        if let Some(s) = v.as_str() {
            if !s.is_empty() {
                out.insert(k.clone(), s.to_string());
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Constructor helpers (for tests)
// ---------------------------------------------------------------------------

pub fn token_result() -> TokenResult {
    TokenResult::default()
}

pub fn params() -> Params {
    Params {
        client: reqwest::blocking::Client::new(),
        provider: String::new(),
        refresh_token: String::new(),
        access_token: String::new(),
        force: false,
        provider_specific_data: HashMap::new(),
    }
}
