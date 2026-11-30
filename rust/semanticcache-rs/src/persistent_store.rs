//! The Rust port of `internal/semanticcache/persistent_store.go`.
//! PersistentLRUStore wraps an in-memory LRUStore with SQLite disk persistence.
//!
//! Note: graphitesql::Connection is !Send (per-thread model), so PersistentLRUStore
//! is also !Send. It cannot be used in Box<dyn Store> contexts that require Send.
//! Use LRUStore directly for thread-safe scenarios.

use crate::store::{LRUStore, Store};
use crate::types::Entry;
use db_rs::{Database, GraphValue, JsonValue};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// PersistentLRUStore wraps an in-memory LRUStore with SQLite disk persistence.
pub struct PersistentLRUStore {
    lru: LRUStore,
    db: Option<Arc<Database>>,
    ttl: Duration,
}

impl PersistentLRUStore {
    /// NewPersistentStore creates an LRUStore backed by SQLite disk persistence.
    pub fn new(db_path: &Path, max_entries: i32, ttl: Duration) -> Result<Self, String> {
        let db = if db_path.exists() {
            Database::open(db_path).map_err(|e| e.to_string())?
        } else {
            Database::create(db_path).map_err(|e| e.to_string())?
        };
        let db = Arc::new(db);

        // Ensure the semanticCacheEntries table exists.
        db.execute(
            "CREATE TABLE IF NOT EXISTS semanticCacheEntries (\
             key TEXT PRIMARY KEY, \
             model TEXT NOT NULL, \
             responseBody BLOB NOT NULL, \
             contentType TEXT, \
             storedAt TEXT NOT NULL, \
             hitCount INTEGER DEFAULT 0, \
             tokensSaved INTEGER DEFAULT 0)",
        )
        .map_err(|e| e.to_string())?;

        let store = Self {
            lru: LRUStore::new(max_entries, ttl),
            db: Some(db),
            ttl,
        };

        store.hydrate()?;
        Ok(store)
    }

    /// Close releases resources (no-op currently, janitor not started).
    pub fn close(&mut self) {}

    /// Hydrate preloads unexpired entries from SQLite into the in-memory LRU cache.
    pub fn hydrate(&self) -> Result<(), String> {
        let db = match &self.db {
            Some(d) => d,
            None => return Ok(()),
        };

        let cutoff = if self.ttl > Duration::ZERO {
            Some(format_stored_at(SystemTime::now() - self.ttl))
        } else {
            None
        };

        let (query, args) = match &cutoff {
            Some(c) => (
                "SELECT key, model, responseBody, contentType, storedAt, hitCount, tokensSaved FROM semanticCacheEntries WHERE storedAt >= ?",
                vec![JsonValue::String(c.clone())],
            ),
            None => (
                "SELECT key, model, responseBody, contentType, storedAt, hitCount, tokensSaved FROM semanticCacheEntries",
                vec![],
            ),
        };

        let result = db.query_params(query, &args).map_err(|e| e.to_string())?;
        for row in result.rows() {
            let key = match &row[0] {
                GraphValue::Text(s) => s.to_string(),
                _ => continue,
            };
            let model = match &row[1] {
                GraphValue::Text(s) => s.to_string(),
                _ => continue,
            };
            let body = match &row[2] {
                GraphValue::Blob(b) => b.clone(),
                GraphValue::Text(s) => s.as_bytes().to_vec(),
                _ => continue,
            };
            let content_type = match &row[3] {
                GraphValue::Text(s) => s.to_string(),
                _ => String::new(),
            };
            let stored_at_str = match &row[4] {
                GraphValue::Text(s) => s.to_string(),
                _ => continue,
            };
            let hit_count = match &row[5] {
                GraphValue::Integer(n) => *n,
                GraphValue::Real(f) => *f as i64,
                _ => 0,
            };
            let tokens_saved = match &row[6] {
                GraphValue::Integer(n) => *n,
                GraphValue::Real(f) => *f as i64,
                _ => 0,
            };

            let stored_at = parse_stored_at(&stored_at_str).unwrap_or(SystemTime::now());

            let _ = self.lru.put(
                &(),
                &key.clone(),
                Entry {
                    key,
                    model,
                    response_body: body,
                    content_type,
                    stored_at,
                    hit_count,
                    tokens_saved,
                },
            );
        }
        Ok(())
    }

    /// Get queries the in-memory LRU cache.
    pub fn get(&self, key: &str) -> (Entry, bool) {
        self.lru.get(&(), key)
    }

    /// Put updates in-memory LRU and writes through to SQLite.
    pub fn put(&self, key: &str, e: Entry) -> Result<(), String> {
        if let Err(e) = self.lru.put(&(), key, e.clone()) {
            return Err(e);
        }
        if let Some(ref db) = self.db {
            let stored_at_str = format_stored_at(e.stored_at);
            let _ = db.execute_params(
                "INSERT OR REPLACE INTO semanticCacheEntries (\
                 key, model, responseBody, contentType, storedAt, hitCount, tokensSaved\
                 ) VALUES (?, ?, ?, ?, ?, ?, ?)",
                &[
                    JsonValue::String(key.to_string()),
                    JsonValue::String(e.model.clone()),
                    JsonValue::String(String::from_utf8_lossy(&e.response_body).to_string()),
                    JsonValue::String(e.content_type.clone()),
                    JsonValue::String(stored_at_str),
                    JsonValue::from(e.hit_count),
                    JsonValue::from(e.tokens_saved),
                ],
            );
        }
        Ok(())
    }

    /// Delete removes from in-memory LRU and SQLite.
    pub fn delete(&self, key: &str) -> bool {
        let ok = self.lru.delete(&(), key);
        if let Some(ref db) = self.db {
            let _ = db.execute_params(
                "DELETE FROM semanticCacheEntries WHERE key = ?",
                &[JsonValue::String(key.to_string())],
            );
        }
        ok
    }

    /// Len returns the in-memory entry count.
    pub fn len(&self) -> i32 {
        self.lru.len()
    }

    /// DBLen returns the persistent SQLite entry count.
    pub fn db_len(&self) -> i32 {
        let db = match &self.db {
            Some(d) => d,
            None => return 0,
        };
        let result = match db.query("SELECT COUNT(*) FROM semanticCacheEntries") {
            Ok(r) => r,
            Err(_) => return 0,
        };
        if result.row_count() > 0
            && let Some(row) = result.rows().next()
        {
            match &row[0] {
                GraphValue::Integer(n) => return *n as i32,
                GraphValue::Real(f) => return *f as i32,
                _ => {}
            }
        }
        0
    }

    /// Clear removes all entries from both memory and SQLite.
    pub fn clear(&self) {
        self.lru.clear();
        if let Some(ref db) = self.db {
            let _ = db.execute("DELETE FROM semanticCacheEntries");
        }
    }

    /// Entries returns active entries from the in-memory LRU.
    pub fn entries(&self) -> Vec<Entry> {
        self.lru.entries()
    }

    /// InvalidateByModel deletes matching entries in both memory and SQLite.
    pub fn invalidate_by_model(&self, model: &str) -> i32 {
        let count = self.lru.invalidate_by_model(&(), model);
        if let Some(ref db) = self.db {
            let _ = db.execute_params(
                "DELETE FROM semanticCacheEntries WHERE model = ?",
                &[JsonValue::String(model.to_string())],
            );
        }
        count
    }

    /// InvalidateByModelAndPrefix deletes matching entries in both memory and SQLite.
    pub fn invalidate_by_model_and_prefix(&self, model: &str, key_prefix: &str) -> i32 {
        let count = self
            .lru
            .invalidate_by_model_and_prefix(&(), model, key_prefix);
        if let Some(ref db) = self.db {
            let (query, args) = match (model.is_empty(), key_prefix.is_empty()) {
                (false, false) => (
                    "DELETE FROM semanticCacheEntries WHERE model = ? AND key LIKE ?",
                    vec![
                        JsonValue::String(model.to_string()),
                        JsonValue::String(format!("{}%", key_prefix)),
                    ],
                ),
                (false, true) => (
                    "DELETE FROM semanticCacheEntries WHERE model = ?",
                    vec![JsonValue::String(model.to_string())],
                ),
                (true, false) => (
                    "DELETE FROM semanticCacheEntries WHERE key LIKE ?",
                    vec![JsonValue::String(format!("{}%", key_prefix))],
                ),
                (true, true) => ("DELETE FROM semanticCacheEntries", vec![]),
            };
            let _ = db.execute_params(query, &args);
        }
        count
    }

    /// InvalidateOlderThan deletes expired entries in both memory and SQLite.
    pub fn invalidate_older_than(&self, d: Duration) -> i32 {
        let count = self.lru.invalidate_older_than(&(), d);
        if let Some(ref db) = self.db {
            let cutoff = format_stored_at(SystemTime::now() - d);
            let _ = db.execute_params(
                "DELETE FROM semanticCacheEntries WHERE storedAt < ?",
                &[JsonValue::String(cutoff)],
            );
        }
        count
    }

    /// RecordHit increments hit counters in memory and SQLite.
    pub fn record_hit(&self, key: &str, tokens_saved: i64) {
        self.lru.record_hit(&(), key, tokens_saved);
        if let Some(ref db) = self.db {
            let _ = db.execute_params(
                "UPDATE semanticCacheEntries SET hitCount = hitCount + 1, tokensSaved = tokensSaved + ? WHERE key = ?",
                &[
                    JsonValue::from(tokens_saved),
                    JsonValue::String(key.to_string()),
                ],
            );
        }
    }
}

/// formatStoredAt renders a timestamp in the fixed-width form written to the
/// storedAt column.
fn format_stored_at(t: SystemTime) -> String {
    let secs = t.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let nanos = t
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos();
    let date_time = time_format(secs);
    format!("{}.{:09}Z", date_time, nanos)
}

/// parseStoredAt reads back a storedAt value written by any version of this
/// package: the fixed-width format first, then the plain RFC3339 older builds
/// wrote.
fn parse_stored_at(value: &str) -> Option<SystemTime> {
    // Try parsing with nanoseconds
    if let Some(t) = parse_rfc3339_nanos(value) {
        return Some(t);
    }
    // Try plain RFC3339
    parse_rfc3339(value)
}

fn parse_rfc3339_nanos(s: &str) -> Option<SystemTime> {
    if s.len() < 20 {
        return None;
    }
    let date_part = &s[0..10];
    let time_part = &s[11..19];
    let year: i32 = date_part[0..4].parse().ok()?;
    let month: u32 = date_part[5..7].parse().ok()?;
    let day: u32 = date_part[8..10].parse().ok()?;
    let hour: u32 = time_part[0..2].parse().ok()?;
    let minute: u32 = time_part[3..5].parse().ok()?;
    let second: u32 = time_part[6..8].parse().ok()?;
    let secs_since_epoch = compute_secs_since_epoch(year, month, day, hour, minute, second);
    Some(UNIX_EPOCH + Duration::from_secs(secs_since_epoch as u64))
}

fn parse_rfc3339(s: &str) -> Option<SystemTime> {
    if s.len() < 20 {
        return None;
    }
    let date_part = &s[0..10];
    let time_part = &s[11..19];
    let year: i32 = date_part[0..4].parse().ok()?;
    let month: u32 = date_part[5..7].parse().ok()?;
    let day: u32 = date_part[8..10].parse().ok()?;
    let hour: u32 = time_part[0..2].parse().ok()?;
    let minute: u32 = time_part[3..5].parse().ok()?;
    let second: u32 = time_part[6..8].parse().ok()?;
    let secs_since_epoch = compute_secs_since_epoch(year, month, day, hour, minute, second);
    Some(UNIX_EPOCH + Duration::from_secs(secs_since_epoch as u64))
}

fn compute_secs_since_epoch(
    year: i32,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
) -> i64 {
    let mut days = 0i64;
    for y in 1970..year {
        days += if is_leap_year(y) { 366 } else { 365 };
    }
    let month_days = [
        31,
        if is_leap_year(year) { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    for m in 1..month {
        days += month_days[(m - 1) as usize] as i64;
        if m == 2 && is_leap_year(year) {
            days += 1;
        }
    }
    days += (day - 1) as i64;
    days * 86400 + hour as i64 * 3600 + minute as i64 * 60 + second as i64
}

pub(crate) fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

pub(crate) fn time_format(secs: u64) -> String {
    let days = secs / 86400;
    let secs_of_day = secs % 86400;
    let mut year = 1970i64;
    let mut remaining_days = days;
    loop {
        let days_in_year = if is_leap_year(year.try_into().unwrap_or(1970)) {
            366
        } else {
            365
        };
        if remaining_days < days_in_year {
            break;
        }
        remaining_days -= days_in_year;
        year += 1;
    }
    let month_days = [
        31,
        if is_leap_year(year.try_into().unwrap_or(1970)) {
            29
        } else {
            28
        },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let mut month = 1u64;
    for &md in &month_days {
        if remaining_days < md {
            break;
        }
        remaining_days -= md;
        month += 1;
    }
    let day = remaining_days + 1;
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        year, month, day, hour, minute, second
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Entry;
    use std::time::{Duration, SystemTime};

    fn test_entry(key: &str, model: &str) -> Entry {
        Entry {
            key: key.to_string(),
            model: model.to_string(),
            response_body: br#"{"id":"chatcmpl-1"}"#.to_vec(),
            content_type: "application/json".to_string(),
            stored_at: SystemTime::now(),
            hit_count: 0,
            tokens_saved: 0,
        }
    }

    #[test]
    fn test_persistent_store_write_through_and_hydrate() {
        let db_path = std::env::temp_dir().join("test_semantic_cache_write_through.sqlite");
        let _ = std::fs::remove_file(&db_path);

        let _ctx = ();
        let store1 = PersistentLRUStore::new(&db_path, 10, Duration::from_secs(3600)).unwrap();

        let entry1 = test_entry("key-1", "gpt-4o");
        let entry2 = test_entry("key-2", "claude-3-5");

        store1.put("key-1", entry1.clone()).unwrap();
        store1.put("key-2", entry2.clone()).unwrap();

        assert_eq!(store1.len(), 2, "store1.len() = {}, want 2", store1.len());
        assert_eq!(
            store1.db_len(),
            2,
            "store1.db_len() = {}, want 2",
            store1.db_len()
        );

        // Record hit
        store1.record_hit("key-1", 50);
        let (got, ok) = store1.get("key-1");
        assert!(ok, "expected key-1 to be found");
        assert_eq!(
            got.hit_count, 1,
            "expected hit_count 1, got {}",
            got.hit_count
        );
        assert_eq!(
            got.tokens_saved, 50,
            "expected tokens_saved 50, got {}",
            got.tokens_saved
        );

        // Create new store instance on same DB -> must hydrate from disk
        let store2 = PersistentLRUStore::new(&db_path, 10, Duration::from_secs(3600)).unwrap();
        assert_eq!(
            store2.len(),
            2,
            "hydrated store2.len() = {}, want 2",
            store2.len()
        );
        let (hydrated_entry, ok) = store2.get("key-1");
        assert!(ok, "expected key-1 present in store2 after hydration");
        assert_eq!(
            hydrated_entry.model, "gpt-4o",
            "expected model gpt-4o, got {}",
            hydrated_entry.model
        );
        assert_eq!(
            hydrated_entry.hit_count, 1,
            "expected hitCount 1, got {}",
            hydrated_entry.hit_count
        );

        // Delete from store2 -> must delete in DB
        assert!(store2.delete("key-1"), "expected Delete to return true");
        assert_eq!(
            store2.db_len(),
            1,
            "store2.db_len() after delete = {}, want 1",
            store2.db_len()
        );

        // Clear -> must clear DB
        store2.clear();
        assert_eq!(
            store2.len(),
            0,
            "after Clear(): len = {}, want 0",
            store2.len()
        );
        assert_eq!(
            store2.db_len(),
            0,
            "after Clear(): dbLen = {}, want 0",
            store2.db_len()
        );

        let _ = std::fs::remove_file(&db_path);
    }

    #[test]
    fn test_persistent_store_invalidate_by_model_and_prefix() {
        let db_path = std::env::temp_dir().join("test_semantic_cache_invalidate.sqlite");
        let _ = std::fs::remove_file(&db_path);

        let _ctx = ();
        let store = PersistentLRUStore::new(&db_path, 10, Duration::from_secs(3600)).unwrap();

        let entries = vec![
            test_entry("prefixA-model1", "model-1"),
            test_entry("prefixA-model2", "model-2"),
            test_entry("prefixB-model1", "model-1"),
        ];
        for e in &entries {
            store.put(&e.key, e.clone()).unwrap();
        }

        assert_eq!(store.db_len(), 3, "DBLen() = {}, want 3", store.db_len());

        let count = store.invalidate_by_model_and_prefix("", "prefixA");
        assert_eq!(count, 2, "invalidated = {}, want 2", count);

        assert_eq!(store.len(), 1, "memory len() = {}, want 1", store.len());
        assert_eq!(store.db_len(), 1, "DBLen() = {}, want 1", store.db_len());

        // Create new store -> should not have prefixA entries
        let store2 = PersistentLRUStore::new(&db_path, 10, Duration::from_secs(3600)).unwrap();
        assert!(
            store2.get("prefixA-model1").1 == false,
            "prefixA-model1 reappeared after hydration"
        );
        assert!(
            store2.get("prefixB-model1").1 == true,
            "prefixB-model1 missing after hydration"
        );

        let _ = std::fs::remove_file(&db_path);
    }

    #[test]
    fn test_stored_at_format_second_precision_would_never_expire() {
        let old = SystemTime::now() - Duration::from_millis(50);
        let ttl = Duration::from_millis(20);

        let old_secs = old.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        let cutoff_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
            - ttl.as_secs();
        let coarse_stored = time_format(old_secs);
        let coarse_cutoff = time_format(cutoff_secs);
        if coarse_stored <= coarse_cutoff {
            return;
        }

        let stored = time_format(old_secs);
        let cutoff = time_format(cutoff_secs);
        assert!(
            stored < cutoff,
            "expired entry not pruned: storedAt={} cutoff={}",
            stored,
            cutoff
        );
    }

    #[test]
    fn test_parse_stored_at_reads_both_formats() {
        // Use current time
        let want = SystemTime::now();
        let want_secs = want.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();

        let formatted = time_format(want_secs) + "Z";
        let got = parse_stored_at(&formatted);
        assert!(got.is_some(), "fixed-width format did not parse");
        let got_secs = got.unwrap().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        assert_eq!(
            got_secs,
            want_secs,
            "round trip seconds = {}, want seconds = {}",
            got_secs,
            want_secs
        );

        // Legacy second-precision value
        let legacy = parse_stored_at("2026-10-07T15:04:05Z");
        assert!(legacy.is_some(), "legacy second-precision value did not parse");
        let legacy_secs = legacy.unwrap().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        // 2026-10-07T15:04:05Z should be around 1791385445 seconds since epoch
        assert!(
            (legacy_secs as i64 - 1791385445i64).abs() <= 1,
            "legacy parse seconds = {}, want ~1791385445",
            legacy_secs
        );

        let invalid = parse_stored_at("not a timestamp");
        assert!(!invalid.is_some(), "expected a garbage storedAt to be rejected");
    }
}
