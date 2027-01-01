//! The Rust port of `internal/promptcache/`: a thread-safe, memory-bounded LRU
//! cache for prompt responses, plus `hash_request` which digests a request into
//! a cache key.
//!
//! Mirrors the Go package `internal/promptcache/`:
//!   - `Cache` — LRU by recency, bounded by entry count and total bytes, with
//!     per-entry TTL expiry and a sweep-on-write for expired entries.
//!   - `hash_request(model, body, steer, namespace)` — SHA-256 over the raw
//!     request bytes (`model\0 + body\0` plus optional steer/namespace
//!     segments); requests without a non-empty `messages` array are not
//!     hashable.
//!
//! `IndexMap` replaces Go's `container/list` + `map` pair (insertion order is
//! the LRU order), and `RwLock` replaces `sync.RWMutex`.

#![forbid(unsafe_code)]

pub mod port;

pub use port::{
    Cache, Config, DEFAULT_MAX_BYTES, DEFAULT_MAX_ENTRY_BYTES, Entry, default_config, hash_request,
};
