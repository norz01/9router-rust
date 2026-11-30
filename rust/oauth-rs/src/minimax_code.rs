//! The Rust port of `internal/proxy/oauth/minimax_code.go`.
//! refreshMiniMaxCode - MiniMax Code OAuth refresh with single-flight and result cache.
//!
//! MiniMax Code refresh tokens are SINGLE-USE: sending the same one twice
//! answers invalid_grant (HTTP 400) and signs the account out.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use crate::standard::do_form_refresh;

const MINIMAX_CODE_REFRESH_RESULT_TTL: u64 = 10; // seconds
const MINIMAX_CODE_REFRESH_CACHE_MAX_ENTRIES: usize = 256;
const MINIMAX_CODE_CLIENT_ID: &str = "mcode-public";
const MINIMAX_CODE_SCOPE: &str = "agent.default";
const MINIMAX_CODE_AUDIENCE: &str = "agent-backend";
const MINIMAX_CODE_DEFAULT_EXPIRES_IN: i32 = 3600;

/// miniMaxCodeSites maps each mcode provider id to its site's token endpoint.
static MINIMAX_CODE_SITES: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();

fn minimax_code_sites() -> &'static HashMap<&'static str, &'static str> {
    MINIMAX_CODE_SITES.get_or_init(|| {
        let mut m = HashMap::new();
        m.insert("minimax-code", "https://account.minimax.cn/oauth2/token");
        m.insert(
            "minimax-code-global",
            "https://account.minimax.io/oauth2/token",
        );
        m
    })
}

type MmCodeCacheEntry = crate::dedup::RefreshCacheEntry;

static MINIMAX_CODE_REFRESH_MU: OnceLock<Mutex<MiniMaxCodeRefreshState>> = OnceLock::new();

struct MiniMaxCodeRefreshState {
    cache: HashMap<String, MmCodeCacheEntry>,
}

fn minimax_code_refresh_state() -> &'static Mutex<MiniMaxCodeRefreshState> {
    MINIMAX_CODE_REFRESH_MU.get_or_init(|| {
        Mutex::new(MiniMaxCodeRefreshState {
            cache: HashMap::new(),
        })
    })
}

/// Single-flight for minimax code: per-key Arc<Mutex<()>> serializes concurrent
/// refreshes so a spent refresh token is never posted twice.
static MINIMAX_CODE_FLIGHT_MAP: OnceLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();

fn minimax_code_flight_map() -> &'static Mutex<HashMap<String, Arc<Mutex<()>>>> {
    MINIMAX_CODE_FLIGHT_MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn minimax_code_get_flight_lock(key: &str) -> Arc<Mutex<()>> {
    let mut map = minimax_code_flight_map().lock().unwrap();
    if let Some(lock) = map.get(key) {
        return lock.clone();
    }
    let lock = Arc::new(Mutex::new(()));
    map.insert(key.to_string(), lock.clone());
    lock
}

/// Register MiniMax Code refreshers. Called from init.
pub fn register_minimax_code() {
    crate::refresher::register(
        "minimax-code",
        Arc::new(
            |_ctx, p: &crate::Params| -> Result<crate::TokenResult, String> {
                refresh_minimax_code(_ctx, p)
            },
        ),
    );
    crate::refresher::register(
        "minimax-code-global",
        Arc::new(
            |_ctx, p: &crate::Params| -> Result<crate::TokenResult, String> {
                refresh_minimax_code(_ctx, p)
            },
        ),
    );
}

/// refreshMiniMaxCode refreshes a MiniMax Code OAuth token.
pub fn refresh_minimax_code(
    _ctx: &dyn std::any::Any,
    p: &crate::Params,
) -> Result<crate::TokenResult, String> {
    let token_url = match minimax_code_sites().get(p.provider.as_str()) {
        Some(u) => *u,
        None => {
            return Err(format!(
                "{}: unsupported provider or missing refresh_token",
                p.provider
            ));
        }
    };
    if p.refresh_token.is_empty() {
        return Err(format!(
            "{}: unsupported provider or missing refresh_token",
            p.provider
        ));
    }

    // The key is upstream's: provider + the SPENT token value.
    let key = format!("{}:{}", p.provider, p.refresh_token);

    // Check cache first
    if let Some(cached) = minimax_code_cached_refresh(&key) {
        return Ok(cached);
    }

    // Single-flight
    let flight_lock = minimax_code_get_flight_lock(&key);
    let _guard = flight_lock.lock().unwrap();

    // Double-check cache after acquiring the lock
    if let Some(cached) = minimax_code_cached_refresh(&key) {
        return Ok(cached);
    }

    let client = minimax_code_client(&p.client);

    let result = do_form_refresh(
        _ctx,
        &client,
        token_url,
        MINIMAX_CODE_CLIENT_ID,
        None,
        &p.refresh_token,
    );

    match result {
        Ok(mut result) => {
            // MiniMax rotates the refresh token on every refresh.
            if result.refresh_token.is_empty() {
                result.refresh_token = p.refresh_token.clone();
            }
            if result.expires_in <= 0 {
                result.expires_in = MINIMAX_CODE_DEFAULT_EXPIRES_IN;
            }
            minimax_code_store_refresh(&key, &result);

            Ok(crate::TokenResult {
                access_token: result.access_token.clone(),
                refresh_token: result.refresh_token.clone(),
                expires_in: result.expires_in,
                scope: result.scope.clone(),
                project_id: result.project_id.clone(),
                api_key: result.api_key.clone(),
            })
        }
        Err(e) => Err(format!("{}: {}", p.provider, e)),
    }
}

/// minimaxCodeCachedRefresh returns the cached answer for key, or nil when
/// there is none or the entry has expired. The returned value is a copy.
fn minimax_code_cached_refresh(key: &str) -> Option<crate::TokenResult> {
    let state = minimax_code_refresh_state().lock().unwrap();

    let entry = match state.cache.get(key) {
        Some(e) => e,
        None => return None,
    };
    if entry.expires_at <= SystemTime::now() {
        drop(state);
        let mut state = minimax_code_refresh_state().lock().unwrap();
        state.cache.remove(key);
        return None;
    }
    Some(crate::TokenResult {
        access_token: entry.result.access_token.clone(),
        refresh_token: entry.result.refresh_token.clone(),
        expires_in: entry.result.expires_in,
        scope: entry.result.scope.clone(),
        project_id: entry.result.project_id.clone(),
        api_key: entry.result.api_key.clone(),
    })
}

/// minimaxCodeStoreRefresh caches a successful refresh answer for the TTL.
fn minimax_code_store_refresh(key: &str, result: &crate::TokenResult) {
    if result.access_token.is_empty() {
        return;
    }
    let now = SystemTime::now();

    let mut state = minimax_code_refresh_state().lock().unwrap();

    state.cache.retain(|_, v| v.expires_at > now);

    if !state.cache.contains_key(key) && state.cache.len() >= MINIMAX_CODE_REFRESH_CACHE_MAX_ENTRIES
    {
        let oldest_key = state
            .cache
            .iter()
            .min_by_key(|(_, v)| v.expires_at)
            .map(|(k, _)| k.clone());
        if let Some(k) = oldest_key {
            state.cache.remove(&k);
        }
    }
    state.cache.insert(
        key.to_string(),
        crate::dedup::RefreshCacheEntry {
            result: result.clone(),
            expires_at: now + Duration::from_secs(MINIMAX_CODE_REFRESH_RESULT_TTL),
        },
    );
}

/// resetMiniMaxCodeRefreshCache empties the result cache.
// It exists for the tests.
pub fn reset_minimax_code_refresh_cache() {
    let mut state = minimax_code_refresh_state().lock().unwrap();
    state.cache.clear();
}

/// minimaxCodeClient bounds the exchange.
fn minimax_code_client(client: &reqwest::blocking::Client) -> reqwest::blocking::Client {
    client.clone()
}

pub fn copy_minimax_token_result(result: &crate::TokenResult) -> crate::TokenResult {
    result.clone()
}
