//! The Rust port of `internal/proxy/oauth/dedup.go`.
//! cacheKey, get_cached_refresh, store_refresh, CopyTokenResult, DedupRefresh,
//! ResetRefreshCache.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use crate::refresher::TokenResult;
use providers_rs::port::resolve_alias;

const REFRESH_RESULT_TTL: u64 = 10; // seconds
const REFRESH_CACHE_MAX_ENTRIES: usize = 512;

pub struct RefreshCacheEntry {
    pub result: TokenResult,
    pub expires_at: SystemTime,
}

static REFRESH_MU: OnceLock<Mutex<RefreshCacheState>> = OnceLock::new();

struct RefreshCacheState {
    cache: HashMap<String, RefreshCacheEntry>,
}

fn refresh_state() -> &'static Mutex<RefreshCacheState> {
    REFRESH_MU.get_or_init(|| {
        Mutex::new(RefreshCacheState {
            cache: HashMap::new(),
        })
    })
}

/// Single-flight lock map: per-key Arc<Mutex<()>> serializes concurrent
/// refreshes for the same (provider, oldToken) pair so a spent refresh token
/// is never posted twice.
static FLIGHT_MAP: OnceLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();

fn flight_map() -> &'static Mutex<HashMap<String, Arc<Mutex<()>>>> {
    FLIGHT_MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn get_flight_lock(key: &str) -> Arc<Mutex<()>> {
    let mut map = flight_map().lock().unwrap();
    if let Some(lock) = map.get(key) {
        return lock.clone();
    }
    let lock = Arc::new(Mutex::new(()));
    map.insert(key.to_string(), lock.clone());
    lock
}

pub fn cache_key(provider: &str, old_token: &str) -> String {
    let normalized_provider =
        resolve_alias(provider.to_string()).unwrap_or_else(|_| provider.to_string());
    format!("{}:{}", normalized_provider, old_token)
}

pub fn get_cached_refresh(key: &str) -> Option<TokenResult> {
    let state = refresh_state().lock().unwrap();
    let entry = state.cache.get(key)?;
    if SystemTime::now() > entry.expires_at {
        drop(state);
        let mut state = refresh_state().lock().unwrap();
        state.cache.remove(key);
        return None;
    }
    Some(entry.result.clone())
}

pub fn store_refresh(key: &str, result: &TokenResult) {
    let mut state = refresh_state().lock().unwrap();
    let now = SystemTime::now();

    // Sweep expired entries first
    if state.cache.len() >= REFRESH_CACHE_MAX_ENTRIES {
        state.cache.retain(|_, v| v.expires_at > now);
    }
    if state.cache.len() >= REFRESH_CACHE_MAX_ENTRIES {
        // Remove one entry
        if let Some(key_to_remove) = state.cache.keys().next().cloned() {
            state.cache.remove(&key_to_remove);
        }
    }
    state.cache.insert(
        key.to_string(),
        RefreshCacheEntry {
            result: result.clone(),
            expires_at: now + Duration::from_secs(REFRESH_RESULT_TTL),
        },
    );
}

pub fn copy_token_result(result: &TokenResult) -> TokenResult {
    TokenResult {
        access_token: result.access_token.clone(),
        refresh_token: result.refresh_token.clone(),
        expires_in: result.expires_in,
        scope: result.scope.clone(),
        project_id: result.project_id.clone(),
        api_key: result.api_key.clone(),
    }
}

/// DedupRefresh deduplicates refresh calls for the same (provider, oldToken)
/// pair. Single-flight collapses concurrent calls; the result cache keeps the
/// answer for TTL so a refresh that lands shortly after the previous one
/// finished still reuses it instead of posting the same token again.
pub fn dedup_refresh<F>(
    ctx: &dyn std::any::Any,
    provider: &str,
    old_token: &str,
    force: bool,
    fn_: F,
) -> Result<TokenResult, String>
where
    F: FnOnce(&dyn std::any::Any) -> Result<TokenResult, String>,
{
    if old_token.is_empty() || provider.is_empty() {
        return fn_(ctx);
    }

    let key = cache_key(provider, old_token);
    if !force {
        if let Some(cached) = get_cached_refresh(&key) {
            return Ok(copy_token_result(&cached));
        }
    }

    // Single-flight: acquire per-key lock, double-check cache, run fn, store result
    let flight_lock = get_flight_lock(&key);
    let _guard = flight_lock.lock().unwrap();

    // Double-check cache after acquiring the lock
    if !force {
        if let Some(cached) = get_cached_refresh(&key) {
            return Ok(copy_token_result(&cached));
        }
    }

    let result = fn_(ctx);
    if let Ok(ref r) = result {
        store_refresh(&key, r);
    }
    result
}

pub fn reset_refresh_cache() {
    let mut state = refresh_state().lock().unwrap();
    state.cache.clear();
}
