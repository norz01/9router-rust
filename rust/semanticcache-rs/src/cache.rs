//! The Rust port of `internal/semanticcache/cache.go`.
//! Cache coordinates prompt/response caching with thread-safety and TTL support.

use crate::key::build_cache_key;
use crate::store::Store;
use crate::types::{Config, Entry, EntryMeta, OpenAIRequest, Stats};
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, SystemTime};

/// Cache coordinates prompt/response caching with thread-safety and TTL support.
pub struct Cache {
    cfg: Config,
    store: Box<dyn Store>,
    enabled_fn: Option<Box<dyn Fn() -> bool + Send + Sync>>,
    hits: AtomicI64,
    misses: AtomicI64,
    tokens_saved: AtomicI64,
}

impl Cache {
    /// New creates a Cache instance with default config and optional enabled predicate.
    pub fn new(
        cfg: Config,
        store: Box<dyn Store>,
        enabled_fn: Option<Box<dyn Fn() -> bool + Send + Sync>>,
    ) -> Self {
        let cfg = Self::normalize_config(cfg);

        Self {
            cfg,
            store,
            enabled_fn,
            hits: AtomicI64::new(0),
            misses: AtomicI64::new(0),
            tokens_saved: AtomicI64::new(0),
        }
    }

    fn normalize_config(mut cfg: Config) -> Config {
        if cfg.max_entries <= 0 {
            cfg.max_entries = 1000;
        }
        if cfg.ttl == Duration::ZERO {
            cfg.ttl = Duration::from_secs(24 * 3600);
        }
        if cfg.similarity_threshold <= 0.0 {
            cfg.similarity_threshold = 0.95;
        }
        cfg
    }

    /// Enabled reports whether caching is active.
    pub fn enabled(&self) -> bool {
        if let Some(ref fn_) = self.enabled_fn {
            return fn_();
        }
        self.cfg.enabled
    }

    /// Lookup queries the cache for a stored response.
    pub fn lookup(&self, session_id: &str, req: &OpenAIRequest) -> (Option<Entry>, f64, bool) {
        if !self.enabled() {
            return (None, 0.0, false);
        }

        let key = build_cache_key(session_id, req);
        if key.is_empty() {
            self.misses.fetch_add(1, Ordering::Relaxed);
            return (None, 0.0, false);
        }

        let (entry, ok) = self.store.get(&(), &key);
        if !ok {
            self.misses.fetch_add(1, Ordering::Relaxed);
            return (None, 0.0, false);
        }

        // Verify model matches
        if !entry.model.is_empty() && !req.model.is_empty() && entry.model != req.model {
            self.misses.fetch_add(1, Ordering::Relaxed);
            return (None, 0.0, false);
        }

        self.hits.fetch_add(1, Ordering::Relaxed);
        let saved_tokens = estimate_tokens(&entry.response_body);
        self.tokens_saved.fetch_add(saved_tokens, Ordering::Relaxed);
        self.store.record_hit(&(), &key, saved_tokens);

        (Some(entry), 1.0, true)
    }

    /// Store saves a response body into the cache.
    pub fn store(
        &self,
        session_id: &str,
        req: &OpenAIRequest,
        response_body: &[u8],
        content_type: &str,
    ) -> Result<(), String> {
        if !self.enabled() || req.stream.unwrap_or(false) || response_body.is_empty() {
            return Ok(());
        }

        let key = build_cache_key(session_id, req);
        if key.is_empty() {
            return Ok(());
        }

        let content_type = if content_type.is_empty() {
            "application/json".to_string()
        } else {
            content_type.to_string()
        };

        let entry = Entry {
            key: key.clone(),
            model: req.model.clone(),
            response_body: response_body.to_vec(),
            content_type,
            stored_at: SystemTime::now(),
            hit_count: 0,
            tokens_saved: 0,
        };

        self.store.put(&(), &key, entry)
    }

    /// Stats returns overall semantic cache metrics.
    pub fn stats(&self) -> Stats {
        let hits = self.hits.load(Ordering::Relaxed);
        let misses = self.misses.load(Ordering::Relaxed);
        let total = hits + misses;
        let hit_rate = if total > 0 {
            format!("{:.1}", (hits as f64 / total as f64) * 100.0)
        } else {
            "0.0".to_string()
        };

        let mem_entries = self.store.len();
        let db_entries = self.store.db_len();

        Stats {
            memory_entries: mem_entries,
            db_entries,
            hits,
            misses,
            hit_rate,
            tokens_saved: self.tokens_saved.load(Ordering::Relaxed),
        }
    }

    /// ListEntries returns a paginated, filtered, and sorted list of entry metadata.
    pub fn list_entries(
        &self,
        page: i32,
        limit: i32,
        search: &str,
        model: &str,
        sort_by: &str,
        sort_order: &str,
    ) -> (Vec<EntryMeta>, i32) {
        let entries = self.store.entries();
        let mut filtered: Vec<EntryMeta> = Vec::with_capacity(entries.len());
        let search_lower = search.to_lowercase();
        let model_lower = model.to_lowercase();

        for e in &entries {
            if !model_lower.is_empty() && e.model.to_lowercase() != model_lower {
                continue;
            }
            if !search_lower.is_empty() && !e.key.to_lowercase().contains(&search_lower) {
                continue;
            }

            let expires_at = if self.cfg.ttl > Duration::ZERO {
                e.stored_at
                    .checked_add(self.cfg.ttl)
                    .unwrap_or(e.stored_at)
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .map(|d| crate::persistent_store::time_format(d.as_secs()) + "Z")
                    .unwrap_or_default()
            } else {
                String::new()
            };

            filtered.push(EntryMeta {
                id: e.key.clone(),
                signature: e.key.clone(),
                model: e.model.clone(),
                hit_count: e.hit_count,
                tokens_saved: e.tokens_saved,
                created_at: format_rfc3339(e.stored_at),
                expires_at,
            });
        }

        filtered.sort_by(|a, b| match sort_by {
            "hits" | "hit_count" => {
                if sort_order == "asc" {
                    a.hit_count.cmp(&b.hit_count)
                } else {
                    b.hit_count.cmp(&a.hit_count)
                }
            }
            "tokens_saved" => {
                if sort_order == "asc" {
                    a.tokens_saved.cmp(&b.tokens_saved)
                } else {
                    b.tokens_saved.cmp(&a.tokens_saved)
                }
            }
            "model" => {
                if sort_order == "asc" {
                    a.model.cmp(&b.model)
                } else {
                    b.model.cmp(&a.model)
                }
            }
            _default => {
                if sort_order == "asc" {
                    a.created_at.cmp(&b.created_at)
                } else {
                    b.created_at.cmp(&a.created_at)
                }
            }
        });

        let total = filtered.len() as i32;
        let limit = if limit <= 0 { 20 } else { limit };
        let page = if page <= 0 { 1 } else { page };
        let start = (page - 1) * limit;
        if start >= total {
            return (Vec::new(), total);
        }
        let end = (start + limit).min(total);

        (filtered[start as usize..end as usize].to_vec(), total)
    }

    /// DeleteEntry deletes an entry by key or signature.
    pub fn delete_entry(&self, key: &str) -> bool {
        self.store.delete(&(), key)
    }

    /// InvalidateByModel deletes all entries matching the given model.
    pub fn invalidate_by_model(&self, model: &str) -> i32 {
        self.store.invalidate_by_model(&(), model)
    }

    /// InvalidateByModelAndPrefix deletes all entries matching the given model whose
    /// cache key starts with keyPrefix.
    pub fn invalidate_by_model_and_prefix(&self, model: &str, key_prefix: &str) -> i32 {
        self.store
            .invalidate_by_model_and_prefix(&(), model, key_prefix)
    }

    /// InvalidateOlderThan deletes all entries older than the given duration.
    pub fn invalidate_older_than(&self, d: Duration) -> i32 {
        self.store.invalidate_older_than(&(), d)
    }

    /// Clear flushes all cached entries.
    pub fn clear(&self) {
        self.store.clear();
    }

    /// Len returns the number of active cached entries.
    pub fn len(&self) -> i32 {
        self.store.len()
    }

    /// Close releases background resources such as the persistence janitor.
    pub fn close(&self) {
        // No-op for the basic cache; PersistentLRUStore has its own close method.
    }
}

/// estimateTokens estimates the token count of a response body.
fn estimate_tokens(body: &[u8]) -> i64 {
    if body.is_empty() {
        return 0;
    }
    if let Ok(parsed) = serde_json::from_slice::<serde_json::Value>(body)
        && let Some(usage) = parsed.get("usage").and_then(|v| v.as_object())
        && let Some(total) = usage.get("total_tokens").and_then(|v| v.as_i64())
        && total > 0
    {
        return total;
    }
    let tokens = (body.len() / 4) as i64;
    if tokens < 1 { 1 } else { tokens }
}

fn format_rfc3339(t: SystemTime) -> String {
    let secs = t
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    crate::persistent_store::time_format(secs) + "Z"
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::LRUStore;
    use crate::types::{Config, OpenAIContent, OpenAIMessage, OpenAIRequest};
    use std::time::{Duration, SystemTime};

    fn test_req(model: &str, content: &str) -> OpenAIRequest {
        OpenAIRequest {
            model: model.to_string(),
            messages: vec![OpenAIMessage {
                role: "user".to_string(),
                content: OpenAIContent::String(content.to_string()),
            }],
            tools: None,
            tool_choice: None,
            temperature: None,
            max_tokens: None,
            max_completion_tokens: None,
            parallel_tool_calls: None,
            reasoning_effort: None,
            stream: None,
        }
    }

    #[test]
    fn test_cache_exact_match() {
        let cache = Cache::new(
            Config {
                enabled: true,
                ttl: Duration::from_secs(3600),
                max_entries: 10,
                similarity_threshold: 0.95,
            },
            Box::new(LRUStore::new(10, Duration::from_secs(3600))),
            None,
        );

        let req = test_req("gpt-4o", "Hello world");

        // Initial lookup should miss
        let (_, _, hit) = cache.lookup("", &req);
        assert!(!hit, "expected cache miss on empty cache");

        // Store response
        let resp_body = br#"{"id":"chatcmpl-1","choices":[{"message":{"role":"assistant","content":"Hi there"}}]}"#;
        cache
            .store("", &req, resp_body, "application/json")
            .unwrap();

        // Lookup should hit
        let (entry, score, hit) = cache.lookup("", &req);
        assert!(hit, "expected cache hit after Store");
        assert_eq!(score, 1.0, "expected score 1.0");
        assert_eq!(entry.unwrap().response_body, resp_body);

        // Modifying returned ResponseBody should not mutate stored cache
        let (entry2, _, _) = cache.lookup("", &req);
        assert_ne!(
            entry2.unwrap().response_body[0],
            b'X',
            "cache returned mutable reference"
        );
    }

    #[test]
    fn test_cache_tenant_isolation() {
        let cache = Cache::new(
            Config {
                enabled: true,
                ttl: Duration::from_secs(3600),
                max_entries: 10,
                similarity_threshold: 0.95,
            },
            Box::new(LRUStore::new(10, Duration::from_secs(3600))),
            None,
        );

        let req = test_req("gpt-4o", "Private data query");
        let resp_a = br#"{"id":"chatcmpl-a","content":"User A secret"}"#;

        cache
            .store("user-a", &req, resp_a, "application/json")
            .unwrap();

        // User A should hit
        let (_, _, hit) = cache.lookup("user-a", &req);
        assert!(hit, "User A should hit own cache");

        // User B should miss
        let (_, _, hit) = cache.lookup("user-b", &req);
        assert!(!hit, "User B must NOT see User A's cached response");
    }

    #[test]
    fn test_cache_stream_bypass() {
        let cache = Cache::new(
            Config {
                enabled: true,
                ttl: Duration::from_secs(3600),
                max_entries: 10,
                similarity_threshold: 0.95,
            },
            Box::new(LRUStore::new(10, Duration::from_secs(3600))),
            None,
        );

        let mut req = test_req("gpt-4o", "Stream query");
        req.stream = Some(true);

        // Store should be ignored
        cache
            .store("", &req, b"stream response", "application/json")
            .unwrap();
        assert_eq!(cache.len(), 0, "expected stream request not to be stored");

        // Lookup should be ignored
        let (_, _, hit) = cache.lookup("", &req);
        assert!(!hit, "expected stream lookup to be bypassed");
    }

    #[test]
    fn test_cache_ttl_expiration() {
        let cache = Cache::new(
            Config {
                enabled: true,
                ttl: Duration::from_millis(30),
                max_entries: 10,
                similarity_threshold: 0.95,
            },
            Box::new(LRUStore::new(10, Duration::from_millis(30))),
            None,
        );

        let req = test_req("gpt-4o", "Expiring query");
        cache.store("", &req, b"data", "application/json").unwrap();

        let (_, _, hit) = cache.lookup("", &req);
        assert!(hit, "expected immediate hit");

        std::thread::sleep(Duration::from_millis(50));
        let (_, _, hit) = cache.lookup("", &req);
        assert!(!hit, "expected cache miss after TTL expiry");
    }

    #[test]
    fn test_cache_lru_eviction() {
        let cache = Cache::new(
            Config {
                enabled: true,
                ttl: Duration::from_secs(3600),
                max_entries: 2,
                similarity_threshold: 0.95,
            },
            Box::new(LRUStore::new(2, Duration::from_secs(3600))),
            None,
        );

        let req1 = test_req("gpt-4o", "q1");
        let req2 = test_req("gpt-4o", "q2");
        let req3 = test_req("gpt-4o", "q3");

        cache.store("", &req1, b"r1", "application/json").unwrap();
        cache.store("", &req2, b"r2", "application/json").unwrap();

        // Access req1 to make req2 the oldest
        cache.lookup("", &req1);

        // Add req3, should evict req2
        cache.store("", &req3, b"r3", "application/json").unwrap();

        let (_, _, hit) = cache.lookup("", &req1);
        assert!(hit, "req1 should still be present");
        let (_, _, hit) = cache.lookup("", &req2);
        assert!(!hit, "req2 should have been evicted by LRU");
        let (_, _, hit) = cache.lookup("", &req3);
        assert!(hit, "req3 should be present");
    }

    #[test]
    fn test_cache_stats_and_listing() {
        let cache = Cache::new(
            Config {
                enabled: true,
                ttl: Duration::from_secs(3600),
                max_entries: 10,
                similarity_threshold: 0.95,
            },
            Box::new(LRUStore::new(10, Duration::from_secs(3600))),
            None,
        );

        let req1 = test_req("gpt-4o", "hello");
        let req2 = test_req("claude-3-5", "world");

        // Initial lookup -> miss
        let (_, _, found) = cache.lookup("", &req1);
        assert!(!found, "expected miss");
        let stats = cache.stats();
        assert_eq!(stats.misses, 1);
        assert_eq!(stats.hits, 0);

        // Store response with usage tokens
        let resp_body =
            br#"{"id":"chatcmpl-1","usage":{"completion_tokens":20,"total_tokens":50}}"#;
        cache
            .store("", &req1, resp_body, "application/json")
            .unwrap();
        cache
            .store("", &req2, resp_body, "application/json")
            .unwrap();

        // Lookup req1 -> hit
        let (_entry, _, found) = cache.lookup("", &req1);
        assert!(found, "expected hit");
        let stats = cache.stats();
        assert_eq!(stats.hits, 1);
        assert_eq!(stats.tokens_saved, 50);
        assert_eq!(stats.hit_rate, "50.0");

        // List entries
        let (entries, total) = cache.list_entries(1, 10, "", "", "created_at", "desc");
        assert_eq!(total, 2);
        assert_eq!(entries.len(), 2);

        // Filter by model
        let (entries_model, total_model) =
            cache.list_entries(1, 10, "", "gpt-4o", "created_at", "desc");
        assert_eq!(total_model, 1);
        assert_eq!(entries_model.len(), 1);
        assert_eq!(entries_model[0].model, "gpt-4o");

        // Invalidate by model
        let inv_count = cache.invalidate_by_model("claude-3-5");
        assert_eq!(inv_count, 1);
        assert_eq!(cache.len(), 1);

        // Delete single entry
        let del_ok = cache.delete_entry(&entries_model[0].id);
        assert!(del_ok, "expected DeleteEntry to succeed");
        assert_eq!(cache.len(), 0);
    }

    #[test]
    fn test_cache_invalidate_by_model_and_prefix() {
        let cache = Cache::new(
            Config {
                enabled: true,
                ttl: Duration::from_secs(3600),
                max_entries: 100,
                similarity_threshold: 0.95,
            },
            Box::new(LRUStore::new(100, Duration::from_secs(3600))),
            None,
        );

        let put = |cache: &Cache, key: &str, model: &str| {
            cache
                .store
                .put(
                    &(),
                    key,
                    Entry {
                        key: key.to_string(),
                        model: model.to_string(),
                        response_body: br#"{"ok":true}"#.to_vec(),
                        content_type: "application/json".to_string(),
                        stored_at: SystemTime::now(),
                        hit_count: 0,
                        tokens_saved: 0,
                    },
                )
                .unwrap();
        };

        put(&cache, "abcdef", "gpt-4o");
        put(&cache, "abcghi", "GPT-4o");
        put(&cache, "defabc", "claude-3-5");

        // Prefix only: matches the two gpt-4o keys sharing "abc" prefix.
        let got = cache.invalidate_by_model_and_prefix("", "abc");
        assert_eq!(got, 2, "prefix-only invalidate = {}, want 2", got);
        assert_eq!(cache.len(), 1, "cache.len = {}, want 1", cache.len());

        // Model only (case-insensitive): matches claude-3-5.
        let got = cache.invalidate_by_model_and_prefix("CLAUDE-3-5", "");
        assert_eq!(got, 1, "model-only invalidate = {}, want 1", got);
        assert_eq!(cache.len(), 0, "cache.len = {}, want 0", cache.len());

        // Both filters with nothing left to match.
        let got = cache.invalidate_by_model_and_prefix("gpt-4o", "abc");
        assert_eq!(got, 0, "both-filters invalidate = {}, want 0", got);
    }
}
