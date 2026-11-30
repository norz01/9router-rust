//! The Rust port of `internal/semanticcache/store.go`.
//! Store interface and LRUStore implementation for cache entries.

use crate::types::Entry;
use std::collections::HashMap;
use std::collections::VecDeque;
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime};

/// Store is the storage interface for cache entries.
pub trait Store {
    fn invalidate_by_model_and_prefix(&self, _ctx: &(), model: &str, key_prefix: &str) -> i32;
    fn get(&self, _ctx: &(), key: &str) -> (Entry, bool);
    fn put(&self, _ctx: &(), key: &str, e: Entry) -> Result<(), String>;
    fn delete(&self, _ctx: &(), key: &str) -> bool;
    fn len(&self) -> i32;
    fn clear(&self);
    fn entries(&self) -> Vec<Entry>;
    fn invalidate_by_model(&self, _ctx: &(), model: &str) -> i32;
    fn invalidate_older_than(&self, _ctx: &(), d: Duration) -> i32;
    fn record_hit(&self, _ctx: &(), key: &str, tokens_saved: i64);
    /// DBLen returns the persistent SQLite entry count (0 for pure in-memory stores).
    fn db_len(&self) -> i32 {
        0
    }
}

/// lruItem is one entry in the LRU eviction list.
#[derive(Clone)]
struct LruItem {
    key: String,
    entry: Entry,
}

/// Inner state of LRUStore, shared via Arc for cheap cloning of the outer struct.
struct LRUStoreInner {
    items: HashMap<String, usize>, // key -> index into evict_list
    evict_list: VecDeque<LruItem>,
    max_entries: i32,
    ttl: Duration,
}

/// LRUStore is a thread-safe, bounded in-memory LRU cache store.
#[derive(Clone)]
pub struct LRUStore {
    inner: Arc<RwLock<LRUStoreInner>>,
}

impl LRUStore {
    /// NewLRUStore creates a thread-safe LRUStore bounded by maxEntries and TTL.
    pub fn new(max_entries: i32, ttl: Duration) -> Self {
        let max_entries = if max_entries <= 0 { 1000 } else { max_entries };
        Self {
            inner: Arc::new(RwLock::new(LRUStoreInner {
                items: HashMap::with_capacity(max_entries.min(128) as usize),
                evict_list: VecDeque::new(),
                max_entries,
                ttl,
            })),
        }
    }

    fn rebuild_index(inner: &mut LRUStoreInner) {
        inner.items.clear();
        for (i, item) in inner.evict_list.iter().enumerate() {
            inner.items.insert(item.key.clone(), i);
        }
    }

    fn remove_element_at(inner: &mut LRUStoreInner, index: usize) {
        inner.evict_list.remove(index);
        Self::rebuild_index(inner);
    }

    fn remove_oldest(inner: &mut LRUStoreInner) {
        if let Some(item) = inner.evict_list.pop_back() {
            inner.items.remove(&item.key);
        }
    }
}

impl Store for LRUStore {
    fn invalidate_by_model_and_prefix(&self, _ctx: &(), model: &str, key_prefix: &str) -> i32 {
        let mut inner = self.inner.write().unwrap();

        let model_lower = model.to_lowercase();
        let mut to_remove: Vec<usize> = Vec::new();

        for (i, item) in inner.evict_list.iter().enumerate() {
            if !model.is_empty() && item.entry.model.to_lowercase() != model_lower {
                continue;
            }
            if !key_prefix.is_empty() && !item.entry.key.starts_with(key_prefix) {
                continue;
            }
            to_remove.push(i);
        }

        for &idx in to_remove.iter().rev() {
            LRUStore::remove_element_at(&mut inner, idx);
        }

        to_remove.len() as i32
    }

    fn get(&self, _ctx: &(), key: &str) -> (Entry, bool) {
        let mut inner = self.inner.write().unwrap();

        let idx = match inner.items.get(key) {
            Some(&idx) => idx,
            None => return (Entry::default(), false),
        };

        let item = &inner.evict_list[idx];
        if inner.ttl > Duration::ZERO
            && item.entry.stored_at.elapsed().unwrap_or(Duration::ZERO) > inner.ttl
        {
            LRUStore::remove_element_at(&mut inner, idx);
            return (Entry::default(), false);
        }

        // Move to front (most recently used)
        let item_clone = inner.evict_list.remove(idx).unwrap();
        inner.evict_list.push_front(item_clone);
        LRUStore::rebuild_index(&mut inner);

        let entry = inner.evict_list[0].entry.clone();
        (entry, true)
    }

    fn put(&self, _ctx: &(), key: &str, e: Entry) -> Result<(), String> {
        let mut inner = self.inner.write().unwrap();

        let mut e = e;
        if e.stored_at == SystemTime::UNIX_EPOCH {
            e.stored_at = SystemTime::now();
        }

        // Update existing entry
        if let Some(&idx) = inner.items.get(key) {
            inner.evict_list.remove(idx);
            inner.evict_list.push_front(LruItem {
                key: key.to_string(),
                entry: e.clone(),
            });
            LRUStore::rebuild_index(&mut inner);
            return Ok(());
        }

        // Evict oldest if capacity reached
        while inner.max_entries > 0 && inner.evict_list.len() >= inner.max_entries as usize {
            LRUStore::remove_oldest(&mut inner);
        }

        inner.evict_list.push_front(LruItem {
            key: key.to_string(),
            entry: e,
        });
        LRUStore::rebuild_index(&mut inner);

        Ok(())
    }

    fn delete(&self, _ctx: &(), key: &str) -> bool {
        let mut inner = self.inner.write().unwrap();

        let idx = match inner.items.get(key) {
            Some(&idx) => idx,
            None => return false,
        };
        LRUStore::remove_element_at(&mut inner, idx);
        true
    }

    fn len(&self) -> i32 {
        let inner = self.inner.read().unwrap();
        inner.evict_list.len() as i32
    }

    fn clear(&self) {
        let mut inner = self.inner.write().unwrap();
        inner.items.clear();
        inner.evict_list.clear();
    }

    fn entries(&self) -> Vec<Entry> {
        let inner = self.inner.read().unwrap();

        let _now = SystemTime::now();
        let mut res: Vec<Entry> = Vec::with_capacity(inner.evict_list.len());
        for item in inner.evict_list.iter() {
            if inner.ttl > Duration::ZERO
                && item.entry.stored_at.elapsed().unwrap_or(Duration::ZERO) > inner.ttl
            {
                continue;
            }
            res.push(item.entry.clone());
        }
        res
    }

    fn invalidate_by_model(&self, _ctx: &(), model: &str) -> i32 {
        let mut inner = self.inner.write().unwrap();

        let mut to_remove: Vec<usize> = Vec::new();
        for (i, item) in inner.evict_list.iter().enumerate() {
            if item.entry.model == model {
                to_remove.push(i);
            }
        }
        for &idx in to_remove.iter().rev() {
            LRUStore::remove_element_at(&mut inner, idx);
        }
        to_remove.len() as i32
    }

    fn invalidate_older_than(&self, _ctx: &(), d: Duration) -> i32 {
        let mut inner = self.inner.write().unwrap();

        let now = SystemTime::now();
        let mut to_remove: Vec<usize> = Vec::new();
        for (i, item) in inner.evict_list.iter().enumerate() {
            if now
                .duration_since(item.entry.stored_at)
                .unwrap_or(Duration::ZERO)
                > d
            {
                to_remove.push(i);
            }
        }
        for &idx in to_remove.iter().rev() {
            LRUStore::remove_element_at(&mut inner, idx);
        }
        to_remove.len() as i32
    }

    fn record_hit(&self, _ctx: &(), key: &str, tokens_saved: i64) {
        let mut inner = self.inner.write().unwrap();

        if let Some(&idx) = inner.items.get(key)
            && let Some(item) = inner.evict_list.get_mut(idx)
        {
            item.entry.hit_count += 1;
            item.entry.tokens_saved += tokens_saved;
        }
    }

    fn db_len(&self) -> i32 {
        0
    }
}

impl Default for Entry {
    fn default() -> Self {
        Self {
            key: String::new(),
            model: String::new(),
            response_body: Vec::new(),
            content_type: String::new(),
            stored_at: SystemTime::UNIX_EPOCH,
            hit_count: 0,
            tokens_saved: 0,
        }
    }
}
