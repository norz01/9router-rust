//! The Rust port of `internal/promptcache/`: `Entry`, `Cache`, `Config`,
//! `DefaultConfig`, `DefaultMaxBytes`, `DefaultMaxEntryBytes` and
//! `hash_request`.

use std::fmt::Write;
use std::sync::RwLock;
use std::time::{Duration, SystemTime};

use indexmap::IndexMap;
use serde_json::Value;
use sha2::{Digest, Sha256};

// DefaultMaxBytes caps how much response data the cache may retain.
pub const DEFAULT_MAX_BYTES: i64 = 16 << 20; // 16 MiB

// DefaultMaxEntryBytes caps a single cached response.
pub const DEFAULT_MAX_ENTRY_BYTES: i64 = 512 << 10; // 512 KiB

// sweepInterval bounds how often the expired-entry sweep runs (once per
// minute at most, on writes).
const SWEEP_INTERVAL: Duration = Duration::from_secs(60);

const DEFAULT_CAPACITY: usize = 500;
const DEFAULT_TTL: Duration = Duration::from_secs(15 * 60);

/// Entry stores the cached response for an identical prompt request.
#[derive(Clone, Debug)]
pub struct Entry {
    pub key: String,
    pub model: String,
    pub content_type: String,
    pub status_code: i32,
    pub body: Vec<u8>,
    pub is_stream: bool,
    pub created_at: SystemTime,
    pub expires_at: SystemTime,
}

/// Config configures the prompt cache.
#[derive(Clone, Debug)]
pub struct Config {
    pub enabled: bool,
    pub capacity: usize,
    pub ttl: Duration,
    pub max_bytes: i64,
    pub max_entry_bytes: i64,
}

/// DefaultConfig returns safe, low-overhead defaults.
pub fn default_config() -> Config {
    Config {
        enabled: true,
        capacity: DEFAULT_CAPACITY,
        ttl: DEFAULT_TTL,
        max_bytes: DEFAULT_MAX_BYTES,
        max_entry_bytes: DEFAULT_MAX_ENTRY_BYTES,
    }
}

struct CacheState {
    capacity: usize,
    max_bytes: i64,
    max_entry_bytes: i64,
    bytes: i64,
    ttl: Duration,
    // Insertion order is the LRU order: front = least recently used.
    items: IndexMap<String, Entry>,
    hits: u64,
    misses: u64,
    last_sweep: SystemTime,
}

/// Cache is a thread-safe, memory-bounded LRU cache for prompt responses.
pub struct Cache {
    mu: RwLock<CacheState>,
}

impl Cache {
    /// New creates a cache with the given entry capacity and TTL, using the
    /// default byte budget.
    pub fn new(capacity: usize, ttl: Duration) -> Self {
        Self::new_with_config(Config {
            capacity,
            ttl,
            ..default_config()
        })
    }

    /// NewWithConfig creates a cache from an explicit config, filling in
    /// defaults for any limit left unset.
    pub fn new_with_config(cfg: Config) -> Self {
        let mut cfg = cfg;
        if cfg.capacity == 0 {
            cfg.capacity = DEFAULT_CAPACITY;
        }
        if cfg.ttl == Duration::ZERO {
            cfg.ttl = DEFAULT_TTL;
        }
        if cfg.max_bytes <= 0 {
            cfg.max_bytes = DEFAULT_MAX_BYTES;
        }
        if cfg.max_entry_bytes <= 0 {
            cfg.max_entry_bytes = DEFAULT_MAX_ENTRY_BYTES;
        }
        if cfg.max_entry_bytes > cfg.max_bytes {
            cfg.max_entry_bytes = cfg.max_bytes;
        }
        Self {
            mu: RwLock::new(CacheState {
                capacity: cfg.capacity,
                max_bytes: cfg.max_bytes,
                max_entry_bytes: cfg.max_entry_bytes,
                bytes: 0,
                ttl: cfg.ttl,
                items: IndexMap::new(),
                hits: 0,
                misses: 0,
                last_sweep: SystemTime::now(),
            }),
        }
    }

    pub fn max_entry_bytes(&self) -> i64 {
        let st = self.mu.write().expect("cache lock is never poisoned");
        max_entry_bytes_locked(&st)
    }
}

fn max_entry_bytes_locked(st: &CacheState) -> i64 {
    if st.max_entry_bytes <= 0 {
        DEFAULT_MAX_ENTRY_BYTES
    } else {
        st.max_entry_bytes
    }
}

fn enforce_budget_locked(st: &mut CacheState) {
    while st.items.len() > st.capacity || st.bytes > st.max_bytes {
        if st.items.is_empty() {
            st.bytes = 0;
            return;
        }
        let (_, entry) = st.items.shift_remove_index(0).expect("non-empty above");
        st.bytes -= entry.body.len() as i64;
        if st.bytes < 0 {
            st.bytes = 0;
        }
    }
}

fn sweep_expired_locked(st: &mut CacheState, now: SystemTime) {
    if st
        .last_sweep
        .elapsed()
        .ok()
        .is_none_or(|d| d < SWEEP_INTERVAL)
    {
        return;
    }
    st.last_sweep = now;
    let expired: Vec<String> = st
        .items
        .iter()
        .filter_map(|(k, e)| (now >= e.expires_at).then_some(k.clone()))
        .collect();
    for k in expired {
        if let Some((_, _, entry)) = st.items.swap_remove_full(&k) {
            st.bytes -= entry.body.len() as i64;
            if st.bytes < 0 {
                st.bytes = 0;
            }
        }
    }
}

impl Cache {
    /// Get returns the cached entry for `key`, marking it most recently used.
    /// Expired entries are evicted on read.
    pub fn get(&self, key: &str) -> Option<Entry> {
        let mut st = self.mu.write().expect("cache lock is never poisoned");
        if let Some(entry) = st.items.get(key) {
            if now_after_expires(entry) {
                evict_key(&mut st, key);
                st.misses += 1;
                return None;
            }
            let entry = st.items.shift_remove(key).expect("just saw it");
            st.items.insert(key.to_string(), entry.clone());
            st.hits += 1;
            return Some(entry);
        }
        st.misses += 1;
        None
    }

    /// Set stores `body` under `key`. Empty keys and empty bodies are ignored,
    /// and bodies above the per-entry cap are rejected.
    pub fn set(
        &self,
        key: &str,
        model: &str,
        content_type: &str,
        status_code: i32,
        body: &[u8],
        is_stream: bool,
    ) {
        if key.is_empty() || body.is_empty() {
            return;
        }
        let mut st = self.mu.write().expect("cache lock is never poisoned");
        let size = body.len() as i64;
        if size > max_entry_bytes_locked(&st) {
            return;
        }
        let now = SystemTime::now();
        sweep_expired_locked(&mut st, now);
        if let Some(mut entry) = st.items.shift_remove(key) {
            st.bytes += size - entry.body.len() as i64;
            entry.model = model.to_string();
            entry.content_type = content_type.to_string();
            entry.status_code = status_code;
            entry.body = body.to_vec();
            entry.is_stream = is_stream;
            entry.created_at = now;
            entry.expires_at = now + st.ttl;
            st.items.insert(key.to_string(), entry);
            enforce_budget_locked(&mut st);
            return;
        }
        let entry = Entry {
            key: key.to_string(),
            model: model.to_string(),
            content_type: content_type.to_string(),
            status_code,
            body: body.to_vec(),
            is_stream,
            created_at: now,
            expires_at: now + st.ttl,
        };
        st.items.insert(key.to_string(), entry);
        st.bytes += size;
        enforce_budget_locked(&mut st);
    }

    pub fn clear(&self) {
        let mut st = self.mu.write().expect("cache lock is never poisoned");
        st.items.clear();
        st.bytes = 0;
    }

    pub fn stats(&self) -> (usize, u64, u64) {
        let st = self.mu.write().expect("cache lock is never poisoned");
        (st.items.len(), st.hits, st.misses)
    }

    pub fn stats_detail(&self) -> (usize, i64, i64, u64, u64) {
        let st = self.mu.write().expect("cache lock is never poisoned");
        (st.items.len(), st.bytes, st.max_bytes, st.hits, st.misses)
    }
}

fn now_after_expires(entry: &Entry) -> bool {
    SystemTime::now() >= entry.expires_at
}

fn evict_key(st: &mut CacheState, key: &str) {
    if let Some((_, _, entry)) = st.items.swap_remove_full(key) {
        st.bytes -= entry.body.len() as i64;
        if st.bytes < 0 {
            st.bytes = 0;
        }
    }
}

/// HashRequest calculates a deterministic SHA-256 hash for the given request
/// payload. The whole raw body takes part; the second return value is false
/// when the request cannot be meaningfully cached (no usable `messages`).
pub fn hash_request(model: &str, body: &[u8], steer: &[u8], namespace: &str) -> (String, bool) {
    let value: Option<Value> = serde_json::from_slice(body).ok();
    let messages = value.as_ref().and_then(|v| v.get("messages"));
    match messages {
        None => return (String::new(), false),
        Some(Value::Null) => return (String::new(), false),
        Some(Value::Array(messages)) if messages.is_empty() => return (String::new(), false),
        Some(_) => {}
    }

    let mut h = Sha256::new();
    h.update(model.as_bytes());
    h.update([0]);
    h.update(body);
    h.update([0]);
    if !steer.is_empty() {
        h.update(b"steer");
        h.update([0]);
        h.update(steer);
        h.update([0]);
    }
    if !namespace.is_empty() {
        h.update(b"namespace");
        h.update([0]);
        h.update(namespace.as_bytes());
        h.update([0]);
    }
    let sum = h.finalize();
    let mut hex = String::with_capacity(64);
    for b in sum {
        write!(hex, "{b:02x}").expect("writing to a string cannot fail");
    }
    (hex, true)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn hash_ok(model: &str, body: &[u8], steer: &[u8], namespace: &str) -> Option<String> {
        let (k, ok) = hash_request(model, body, steer, namespace);
        ok.then_some(k)
    }

    #[test]
    fn hash_request_deterministic() {
        let body = br#"{"model":"m","messages":[{"role":"user","content":"hi"}]}"#;
        let first = hash_ok("m", body, &[], "").expect("HashRequest() = false, want ok");
        assert!(!first.is_empty(), "HashRequest() returned an empty key");
        for _ in 0..50 {
            let again = hash_ok("m", body, &[], "").expect("HashRequest() = false, want ok");
            assert_eq!(again, first, "HashRequest() is not deterministic");
        }
    }

    #[test]
    fn hash_request_covers_whole_body() {
        let base = br#"{"messages":[{"role":"user","content":"hi"}],"user":"x"}"#;
        let kb = hash_ok("m", base, &[], "").expect("HashRequest() = false, want ok");
        let variants = [
            (
                "other user field",
                br#"{"user":"y","messages":[{"role":"user","content":"hi"}]}"# as &[u8],
            ),
            (
                "reordered fields",
                br#"{"messages":[{"role":"user","content":"hi"}],"user":"x","temperature":0.5}"#,
            ),
        ];
        for (name, body) in variants {
            let k = hash_ok("m", body, &[], "")
                .unwrap_or_else(|| panic!("{name} variant was not hashable"));
            assert_ne!(k, kb, "{name} did not change the key");
        }
    }

    #[test]
    fn hash_request_distinguishes_relevant_fields() {
        let base = r#"{"messages":[{"role":"user","content":"hi"}]}"#;
        let variants = [
            (
                "temperature",
                r#"{"messages":[{"role":"user","content":"hi"}],"temperature":0.5}"#,
            ),
            (
                "top_p",
                r#"{"messages":[{"role":"user","content":"hi"}],"top_p":0.9}"#,
            ),
            (
                "max_tokens",
                r#"{"messages":[{"role":"user","content":"hi"}],"max_tokens":100}"#,
            ),
            (
                "system",
                r#"{"system":"be terse","messages":[{"role":"user","content":"hi"}]}"#,
            ),
            (
                "tools",
                r#"{"messages":[{"role":"user","content":"hi"}],"tools":[{"type":"function"}]}"#,
            ),
        ];
        let base_key = hash_ok("m", base.as_bytes(), &[], "").unwrap();
        for (name, body) in variants {
            let key = hash_ok("m", body.as_bytes(), &[], "")
                .unwrap_or_else(|| panic!("{name} variant was not hashable"));
            assert_ne!(key, base_key, "{name} does not affect the key");
        }
        let other_model =
            hash_ok("other", base.as_bytes(), &[], "").expect("HashRequest() = false, want ok");
        assert_ne!(
            other_model, base_key,
            "the model name does not affect the key"
        );
    }

    #[test]
    fn hash_request_rejects_uncacheable() {
        let cases = [
            ("invalid json", b"{not json" as &[u8]),
            ("no messages", br#"{"model":"m"}"#),
            ("empty messages", br#"{"messages":[]}"#),
            ("empty body", b""),
        ];
        for (name, body) in cases {
            assert!(
                !hash_ok("m", body, &[], "").is_some(),
                "HashRequest({name}) = true, want false"
            );
        }
    }

    #[test]
    fn hash_request_separates_steer() {
        let body = br#"{"messages":[{"role":"user","content":"hi"}]}"#;
        let plain = hash_ok("m", body, &[], "").expect("HashRequest() = false, want ok");
        let ignore_deepseek = hash_ok("m", body, br#"{"ignore":["deepseek"]}"#, "")
            .expect("HashRequest() = false, want ok");
        let ignore_groq = hash_ok("m", body, br#"{"ignore":["groq"]}"#, "")
            .expect("HashRequest() = false, want ok");
        assert_ne!(
            plain, ignore_deepseek,
            "a steered request shares its exact key with the unsteered one"
        );
        assert_ne!(
            ignore_deepseek, ignore_groq,
            "two different steers produced the same exact key"
        );
    }

    #[test]
    fn hash_request_separates_namespace() {
        let body = br#"{"messages":[{"role":"user","content":"hi"}]}"#;
        let plain = hash_ok("m", body, &[], "").expect("HashRequest() = false, want ok");
        let tenant_a = hash_ok("m", body, &[], "tenant-a").expect("HashRequest() = false, want ok");
        let tenant_b = hash_ok("m", body, &[], "tenant-b").expect("HashRequest() = false, want ok");
        assert_ne!(
            plain, tenant_a,
            "a namespaced request shares its key with the namespace-less one"
        );
        assert_ne!(
            tenant_a, tenant_b,
            "two different namespaces produced the same key"
        );
    }

    #[test]
    fn get_set_round_trip() {
        let c = Cache::new(10, Duration::from_secs(60));
        let key = hash_ok(
            "m",
            br#"{"messages":[{"role":"user","content":"hi"}]}"#,
            &[],
            "",
        )
        .expect("HashRequest failed");
        c.set(&key, "m", "application/json", 200, b"response", false);

        let entry = c.get(&key).expect("Get() missed a stored entry");
        assert_eq!(entry.body, b"response");
        assert_eq!(entry.status_code, 200);
        assert_eq!(entry.model, "m");
        assert!(!c.get("missing").is_some(), "Get() hit on an absent key");
    }

    #[test]
    fn set_rejects_empty_and_oversized() {
        let c = Cache::new_with_config(Config {
            enabled: true,
            capacity: 10,
            ttl: Duration::from_secs(60),
            max_bytes: 1024,
            max_entry_bytes: 100,
        });
        c.set("k-empty", "m", "application/json", 200, b"", false);
        let (n, _, _, _, _) = c.stats_detail();
        assert_eq!(
            n, 0,
            "entries = {n}, want 0 (an empty body must not be stored)"
        );
        c.set("k-big", "m", "application/json", 200, &[0u8; 101], false);
        let (n, _, _, _, _) = c.stats_detail();
        assert_eq!(
            n, 0,
            "entries = {n}, want 0 (an oversized body must not be stored)"
        );
        c.set("k-exact", "m", "application/json", 200, &[0u8; 100], false);
        let (n, _, _, _, _) = c.stats_detail();
        assert_eq!(
            n, 1,
            "entries = {n}, want 1 (a body at the cap must be stored)"
        );
    }

    #[test]
    fn byte_budget_evicts_least_recently_used() {
        let c = Cache::new_with_config(Config {
            enabled: true,
            capacity: 100,
            ttl: Duration::from_secs(60),
            max_bytes: 300,
            max_entry_bytes: 100,
        });
        for i in 0..5 {
            c.set(
                &format!("k{i}"),
                "m",
                "application/json",
                200,
                &[0u8; 100],
                false,
            );
        }
        let (entries, bytes, max, _, _) = c.stats_detail();
        assert_eq!(
            entries, 3,
            "entries = {entries}, want 3 (the byte budget is 300 with 100-byte entries)"
        );
        assert!(bytes <= max, "bytes = {bytes}, want <= max {max}");
        assert!(
            !c.get("k0").is_some(),
            "k0 survived, want it evicted as least recently used"
        );
        assert!(
            !c.get("k1").is_some(),
            "k1 survived, want it evicted as least recently used"
        );
        for k in ["k2", "k3", "k4"] {
            assert!(c.get(k).is_some(), "{k} was evicted, want it retained");
        }
    }

    #[test]
    fn byte_budget_tracks_updates() {
        let c = Cache::new_with_config(Config {
            enabled: true,
            capacity: 100,
            ttl: Duration::from_secs(60),
            max_bytes: 250,
            max_entry_bytes: 100,
        });
        c.set("k", "m", "application/json", 200, &[0u8; 100], false);
        c.set("k", "m", "application/json", 200, &[0u8; 50], false);
        let (_, bytes, _, _, _) = c.stats_detail();
        assert_eq!(
            bytes, 50,
            "bytes = {bytes}, want 50 after replacing a 100-byte entry with a 50-byte one"
        );
        c.set("a", "m", "application/json", 200, &[0u8; 100], false);
        c.set("b", "m", "application/json", 200, &[0u8; 100], false);
        let (entries, _, _, _, _) = c.stats_detail();
        assert_eq!(entries, 3, "entries = {entries}, want 3");
    }

    #[test]
    fn entry_count_budget_still_applies() {
        let c = Cache::new_with_config(Config {
            enabled: true,
            capacity: 2,
            ttl: Duration::from_secs(60),
            max_bytes: 1 << 20,
            max_entry_bytes: 1024,
        });
        for i in 0..5 {
            c.set(&format!("k{i}"), "m", "application/json", 200, b"x", false);
        }
        let (entries, _, _, _, _) = c.stats_detail();
        assert_eq!(
            entries, 2,
            "entries = {entries}, want 2 (the entry-count budget applies too)"
        );
    }

    #[test]
    fn max_entry_bytes_clamped_to_total_budget() {
        let c = Cache::new_with_config(Config {
            enabled: true,
            capacity: 10,
            ttl: Duration::from_secs(60),
            max_bytes: 100,
            max_entry_bytes: 10_000,
        });
        assert_eq!(
            c.max_entry_bytes(),
            100,
            "MaxEntryBytes() = {}, want 100 (clamped to the total budget)",
            c.max_entry_bytes()
        );
    }

    #[test]
    fn ttl_expires_entry() {
        let c = Cache::new(10, Duration::from_millis(30));
        c.set("k", "m", "application/json", 200, b"body", false);
        assert!(c.get("k").is_some(), "Get() missed before the TTL elapsed");
        std::thread::sleep(Duration::from_millis(60));
        assert!(!c.get("k").is_some(), "Get() hit after the TTL elapsed");
        let (entries, _, _, _, _) = c.stats_detail();
        assert_eq!(
            entries, 0,
            "entries = {entries}, want 0 after the TTL elapsed"
        );
    }

    #[test]
    fn sweep_reaches_expired_entry_behind_live_tail() {
        let c = Cache::new(10, Duration::from_secs(60));
        c.set("k1", "m", "application/json", 200, b"body-one", false);
        c.set("k2", "m", "application/json", 200, b"body-two", false);
        assert!(
            c.get("k1").is_some(),
            "Get(k1) missed before the TTL elapsed"
        );
        {
            let mut st = c.mu.write().expect("cache lock is never poisoned");
            for (_k, e) in st.items.iter_mut() {
                if _k == "k1" {
                    e.expires_at = SystemTime::now() - Duration::from_secs(60);
                }
            }
            st.last_sweep = SystemTime::now() - SWEEP_INTERVAL;
        }
        c.set("k3", "m", "application/json", 200, b"body-three", false);
        let (entries, bytes, _, _, _) = c.stats_detail();
        assert_eq!(
            entries, 2,
            "entries = {entries}, want 2 (k1 reclaimed, k2 and k3 live)"
        );
        assert_eq!(
            bytes,
            (b"body-two".len() + b"body-three".len()) as i64,
            "bytes = {bytes}, want {} (k1's body reclaimed)",
            b"body-two".len() + b"body-three".len()
        );
        assert!(
            c.get("k2").is_some(),
            "Get(k2) missed after the sweep; a live entry was dropped"
        );
        assert!(
            !c.get("k1").is_some(),
            "Get(k1) hit after the sweep; the expired entry survived"
        );
    }

    #[test]
    fn clear() {
        let c = Cache::new(10, Duration::from_secs(60));
        c.set("a", "m", "application/json", 200, b"x", false);
        c.set("b", "m", "application/json", 200, b"y", false);
        c.clear();
        let (entries, bytes, _, _, _) = c.stats_detail();
        assert_eq!(
            (entries, bytes),
            (0, 0),
            "after Clear: entries={entries} bytes={bytes}, want 0 and 0"
        );
    }

    #[test]
    fn stats_counts_hits_and_misses() {
        let c = Cache::new(10, Duration::from_secs(60));
        c.set("k", "m", "application/json", 200, b"x", false);
        c.get("k");
        c.get("k");
        c.get("absent");
        let (_, hits, misses) = c.stats();
        assert_eq!(hits, 2, "hits = {hits}, want 2");
        assert_eq!(misses, 1, "misses = {misses}, want 1");
    }

    #[test]
    fn default_config_returns_safe_defaults() {
        let cfg = super::default_config();
        assert!(cfg.enabled, "DefaultConfig().Enabled = false, want true");
        assert_eq!(
            cfg.max_bytes, DEFAULT_MAX_BYTES,
            "MaxBytes = {}, want {}",
            cfg.max_bytes, DEFAULT_MAX_BYTES
        );
        assert_eq!(
            cfg.max_entry_bytes, DEFAULT_MAX_ENTRY_BYTES,
            "MaxEntryBytes = {}, want {}",
            cfg.max_entry_bytes, DEFAULT_MAX_ENTRY_BYTES
        );
    }

    #[test]
    fn concurrent_access() {
        let c = Arc::new(Cache::new_with_config(Config {
            enabled: true,
            capacity: 50,
            ttl: Duration::from_secs(60),
            max_bytes: 4096,
            max_entry_bytes: 512,
        }));
        std::thread::scope(|s| {
            for _ in 0..20 {
                let c = c.clone();
                s.spawn(move || {
                    for idx in 0..50 {
                        let key = format!("k{}", idx % 5);
                        c.set(
                            &key,
                            "m",
                            "application/json",
                            200,
                            &vec![b'x'; (idx % 50) + 1],
                            false,
                        );
                        c.get(&key);
                        c.stats_detail();
                    }
                });
            }
        });
        let (entries, bytes, max, _, _) = c.stats_detail();
        assert!(
            (0..=max).contains(&bytes),
            "bytes = {bytes}, want within [0, {max}]"
        );
        assert!(entries <= 50, "entries = {entries}, want <= capacity 50");
    }
}
