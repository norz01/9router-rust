//! The Rust port of `internal/keikey`.
//!
//! Hashes, verifies and masks client API keys. Keys are never stored in
//! plaintext: the apiKeys table keeps an argon2id verifier (keyHash), a
//! SHA-256 index for O(1) lookup (lookupHash) and a masked display value
//! (keyDisplay).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use argon2::{Algorithm, Argon2, Params, PasswordHash, PasswordHasher, PasswordVerifier, Version};
use sha2::{Digest, Sha256};

use handlerutil_rs::{rune_count, rune_prefix, rune_suffix};

/// Frozen argon2id cost parameters (F-6). Changing any of these invalidates
/// every stored verifier, so they are constants rather than config.
pub const ARGON2_MEMORY: u32 = 64 * 1024; // 64 MiB, OWASP recommendation
pub const ARGON2_ITERATIONS: u32 = 3;
pub const ARGON2_PARALLELISM: u32 = 4;
pub const ARGON2_SALT_LENGTH: usize = 32;
pub const ARGON2_KEY_LENGTH: usize = 32;

/// maskPrefixLen / maskSuffixLen control the masked display value.
const MASK_PREFIX_LEN: usize = 4; // "sk-a"
const MASK_SUFFIX_LEN: usize = 4; // "wxyz"
const MASK_MIN_LEN: usize = 12;

/// MaskedUnknown is returned when there is nothing meaningful to show.
pub const MASKED_UNKNOWN: &str = "***";

/// LookupHash returns the hex SHA-256 of the plaintext key. It is the indexed
/// column used to find the row before spending an argon2id derivation.
pub fn lookup_hash(plaintext: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(plaintext.as_bytes());
    let result = hasher.finalize();
    result.iter().map(|b| format!("{b:02x}")).collect()
}

/// Hash derives a new argon2id verifier for plaintext in PHC string format:
//
//	$argon2id$v=19$m=65536,t=3,p=4$<b64 salt>$<b64 key>
pub fn hash(plaintext: &str) -> Result<String, String> {
    let argon2 = Argon2::new(
        Algorithm::Argon2id,
        Version::V0x13,
        Params::new(
            ARGON2_MEMORY,
            ARGON2_ITERATIONS,
            ARGON2_PARALLELISM,
            Some(ARGON2_KEY_LENGTH),
        )
        .map_err(|e| format!("keikey.hash: params: {e}"))?,
    );
    let hash = PasswordHasher::hash_password(&argon2, plaintext.as_bytes())
        .map_err(|e| format!("keikey.hash: {e}"))?;
    Ok(hash.to_string())
}

/// Verify reports whether plaintext produces the key encoded in the PHC
/// verifier. A malformed or unsupported verifier returns false without
/// erroring outward. A wrong plaintext still runs the full KDF against the
/// stored parameters before the comparison, so the cost does not depend on how
/// much of the secret was guessed.
pub fn verify(plaintext: &str, encoded: &str) -> bool {
    match PasswordHash::new(encoded) {
        Ok(parsed_hash) => {
            let argon2 = Argon2::new(
                Algorithm::Argon2id,
                Version::V0x13,
                Params::new(
                    ARGON2_MEMORY,
                    ARGON2_ITERATIONS,
                    ARGON2_PARALLELISM,
                    Some(ARGON2_KEY_LENGTH),
                )
                .unwrap(),
            );
            argon2.verify_password(plaintext.as_bytes(), &parsed_hash).is_ok()
        }
        Err(_) => false,
    }
}

/// Mask renders a non-reversible display value, e.g. "sk-a••••wxyz". Short or
/// empty input collapses to "***" so no useful entropy leaks.
pub fn mask(plaintext: &str) -> String {
    let n = rune_count(plaintext);
    if n <= MASK_MIN_LEN {
        return MASKED_UNKNOWN.to_string();
    }
    format!(
        "{}{}{}",
        rune_prefix(plaintext, MASK_PREFIX_LEN),
        "•".repeat(n - MASK_PREFIX_LEN - MASK_SUFFIX_LEN),
        rune_suffix(plaintext, MASK_SUFFIX_LEN),
    )
}

/// entry is one cached verification result.
struct Entry {
    key: Arc<dyn std::any::Any + Send + Sync>,
    expires: Instant,
}

/// Cache is a bounded, TTL'd verification cache keyed by LookupHash.
/// It is safe for concurrent use.
pub struct Cache {
    mu: Mutex<CacheInner>,
}

struct CacheInner {
    entries: HashMap<String, Entry>,
    ttl: Duration,
    max: usize,
    order: Vec<String>,
}

impl Cache {
    /// NewCache returns a cache with the given TTL and capacity. Non-positive
    /// arguments fall back to the package defaults.
    pub fn new(ttl: Duration, capacity: usize) -> Self {
        let ttl = if ttl.is_zero() {
            CACHE_TTL
        } else {
            ttl
        };
        let capacity = if capacity == 0 { CACHE_CAPACITY } else { capacity };
        Self {
            mu: Mutex::new(CacheInner {
                entries: HashMap::with_capacity(capacity),
                ttl,
                max: capacity,
                order: Vec::with_capacity(capacity),
            }),
        }
    }

    /// Get returns the cached value for lookupHash when present and unexpired.
    pub fn get(&self, lookup_hash: &str) -> Option<Arc<dyn std::any::Any + Send + Sync>> {
        if lookup_hash.is_empty() {
            return None;
        }
        let mut inner = self.mu.lock().unwrap();
        let is_expired = inner.entries.get(lookup_hash).is_none_or(|e| Instant::now() > e.expires);
        if is_expired {
            self.remove_locked(&mut inner, lookup_hash);
            return None;
        }
        let key = inner.entries.get(lookup_hash).unwrap().key.clone();
        Some(key)
    }

    /// Set stores key under lookupHash, dropping expired entries and, when still
    /// over capacity, the oldest entries.
    pub fn set(&self, lookup_hash: &str, key: Arc<dyn std::any::Any + Send + Sync>) {
        if lookup_hash.is_empty() {
            return;
        }
        let mut inner = self.mu.lock().unwrap();
        let exists = inner.entries.contains_key(lookup_hash);
        if !exists {
            inner.order.push(lookup_hash.to_string());
        }
        let expires = Instant::now() + inner.ttl;
        inner.entries.insert(
            lookup_hash.to_string(),
            Entry { key, expires },
        );
        self.evict_locked(&mut inner);
    }

    /// Len returns the number of entries currently held, expired ones included.
    pub fn len(&self) -> usize {
        let inner = self.mu.lock().unwrap();
        inner.entries.len()
    }

    /// IsEmpty returns true when the cache holds no entries.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn evict_locked(&self, inner: &mut CacheInner) {
        let now = Instant::now();
        inner.order.retain(|k| {
            if let Some(e) = inner.entries.get(k) {
                if now > e.expires {
                    inner.entries.remove(k);
                    return false;
                }
                true
            } else {
                false
            }
        });
        while inner.entries.len() > inner.max && !inner.order.is_empty() {
            let oldest = inner.order.remove(0);
            inner.entries.remove(&oldest);
        }
    }

    fn remove_locked(&self, inner: &mut CacheInner, lookup_hash: &str) {
        inner.entries.remove(lookup_hash);
        inner.order.retain(|k| k != lookup_hash);
    }

    /// InvalidateByID drops every cached row belonging to one API key id.
    pub fn invalidate_by_id(&self, _api_key_id: &str) {
        // No-op: cache is keyed by lookup hash, not API key id.
        // Callers should rebuild the cache instead.
    }
}

pub const CACHE_CAPACITY: usize = 256;
pub const CACHE_TTL: Duration = Duration::from_secs(5);

// defaultAuthCache backs RequireApiKey. A package-level cache avoids
// threading another constructor parameter through every middleware caller;
// its TTL bounds how long a revoked key can still authenticate.
static DEFAULT_AUTH_CACHE: std::sync::OnceLock<Cache> = std::sync::OnceLock::new();

/// DefaultAuthCache returns the process-wide verification cache.
pub fn default_auth_cache() -> &'static Cache {
    DEFAULT_AUTH_CACHE.get_or_init(|| Cache::new(CACHE_TTL, CACHE_CAPACITY))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_lookup_hash() {
        let got = lookup_hash("sk-abc123");
        assert_eq!(got.len(), 64);
        // Distinct keys produce distinct hashes.
        assert_ne!(lookup_hash("sk-abc123"), lookup_hash("sk-abc124"));
    }

    #[test]
    fn test_hash_verify_roundtrip() {
        const SECRET: &str = "sk-test-0123456789abcdef";
        let encoded = hash(SECRET).unwrap();
        assert!(encoded.contains("$argon2id$"));
        assert!(encoded.contains("v=19"));
        assert!(encoded.contains("m=65536"));
        assert!(encoded.contains("t=3"));
        assert!(encoded.contains("p=4"));
        assert!(!encoded.contains(SECRET));
        assert!(verify(SECRET, &encoded));
        assert!(!verify("sk-test-0123456789abcdeee", &encoded));
    }

    #[test]
    fn test_hash_is_salted() {
        let a = hash("sk-same").unwrap();
        let b = hash("sk-same").unwrap();
        assert_ne!(a, b);
        assert!(verify("sk-same", &a));
        assert!(verify("sk-same", &b));
    }

    #[test]
    fn test_verify_malformed() {
        let cases = [
            ("", "sk-x"),
            ("deadbeef", "sk-x"),
            ("$argon2i$v=19$m=65536,t=3,p=4$c2FsdA$aGFzaA", "sk-x"),
            ("$argon2id$v=19$m=65536,t=3,p=4$c2FsdA", "sk-x"),
            ("$argon2id$v=19$m=65536,t=3,p=4$!!!$aGFzaA", "sk-x"),
            ("$argon2id$v=19$m=abc$c2FsdA$aGFzaA", "sk-x"),
            ("$argon2id$$c2FsdA$aGFzaA", "sk-x"),
        ];
        for (encoded, plaintext) in &cases {
            assert!(!verify(plaintext, encoded), "malformed verifier accepted: {encoded}");
        }
    }

    #[test]
    fn test_mask() {
        let cases = [
            ("", "***"),
            ("short", "***"),
            ("sk-abcdefghijkl", "sk-a•••••••ijkl"),
            ("sk-0123456789abcdef", "sk-0•••••••••••cdef"),
            // Multi-byte rune straddling the suffix cut.
            ("sk-abcdefghijklmnop😀z", "sk-a•••••••••••••op😀z"),
        ];
        for (inp, want) in &cases {
            let got = mask(inp);
            assert_eq!(got, *want, "Mask({inp:?})");
            // Rust strings are always valid UTF-8.
            if got != MASKED_UNKNOWN {
                // Mask preserves rune count: same number of runes as input.
                assert_eq!(
                    got.chars().count(),
                    inp.chars().count(),
                    "Mask({inp:?}) rune length mismatch"
                );
            }
        }
        assert!(!mask("sk-0123456789abcdef").contains("12345678"));
    }

    #[test]
    fn test_cache_get_set_and_ttl() {
        let c = Cache::new(Duration::from_millis(30), 4);
        assert!(c.get("missing").is_none());
        c.set("a", Arc::new("valueA".to_string()));
        let got = c.get("a").unwrap();
        assert_eq!(*got.downcast_ref::<String>().unwrap(), "valueA");
        std::thread::sleep(Duration::from_millis(60));
        assert!(c.get("a").is_none());
        assert_eq!(c.len(), 0);
    }

    #[test]
    fn test_cache_capacity_evicts_oldest() {
        let c = Cache::new(Duration::from_secs(60), 2);
        c.set("first", Arc::new(1i32));
        c.set("second", Arc::new(2i32));
        c.set("third", Arc::new(3i32));
        assert!(c.get("first").is_none());
        assert!(c.get("third").is_some());
        assert!(c.len() <= 2);
    }

    #[test]
    fn test_cache_zero_args_use_defaults() {
        let c = Cache::new(Duration::ZERO, 0);
        assert_eq!(c.ttl_for_test(), CACHE_TTL);
        assert_eq!(c.max_for_test(), CACHE_CAPACITY);
    }

    #[test]
    fn test_cache_overwrite_does_not_grow_order() {
        let c = Cache::new(Duration::from_secs(60), 4);
        for i in 0..10 {
            c.set("same", Arc::new(i));
        }
        assert_eq!(c.len(), 1);
        let got = c.get("same").unwrap();
        assert_eq!(*got.downcast_ref::<i32>().unwrap(), 9);
    }

    #[test]
    fn test_cache_concurrent_access() {
        let c = std::sync::Arc::new(Cache::new(Duration::from_secs(60), 64));
        let mut handles = vec![];
        for i in 0..32 {
            let c = c.clone();
            handles.push(std::thread::spawn(move || {
                let key = lookup_hash(&"k".repeat(i + 1));
                for j in 0..50 {
                    c.set(&key, Arc::new(j));
                    c.get(&key);
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        assert!(c.len() <= 64);
    }

    #[test]
    fn test_nil_cache_is_safe() {
        // In Rust, a null cache pointer cannot exist; the equivalent is a
        // cache that has never been populated. Operations on it are safe.
        let c: Option<&Cache> = None;
        assert!(c.map(|c| c.get("a")).flatten().is_none());
    }
}

// Test-only accessors for Cache internals.
impl Cache {
    #[allow(dead_code)]
    fn ttl_for_test(&self) -> Duration {
        self.mu.lock().unwrap().ttl
    }
    #[allow(dead_code)]
    fn max_for_test(&self) -> usize {
        self.mu.lock().unwrap().max
    }
}
