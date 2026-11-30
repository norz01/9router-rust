//! The Rust port of `internal/semanticcache`.
//! Semantic/prompt cache with LRU store, SQLite persistence, and cache-key hashing.

#![allow(clippy::len_without_is_empty)]
#![allow(clippy::arc_with_non_send_sync)]
#![allow(clippy::question_mark)]

pub mod cache;
pub mod context;
pub mod key;
pub mod persistent_store;
pub mod quota_parsers;
pub mod store;
pub mod types;

pub use cache::Cache;
pub use context::{cached_request_from_context, with_cached_request};
pub use key::{build_cache_key, extract_prompt_text};
pub use persistent_store::PersistentLRUStore;
pub use quota_parsers::{
    ProviderQuotaInfo, QuotaWindow, clamp_percentage, parse_codex_usage_quotas,
    parse_glm_usage_quotas, parse_groq_quotas_from_headers, parse_zed_usage_quotas,
};
pub use store::{LRUStore, Store};
pub use types::{Config, Entry, EntryMeta, Stats};
