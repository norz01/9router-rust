//! The Rust port of `internal/db`.
//! SQLite database layer for the 9router gateway.
//!
//! Uses graphitesql (pure-Rust SQLite, no C compiler) for storage. The
//! database file format is identical to the Go implementation, so both
//! binaries can read/write ~/.9router/db/data.sqlite side-by-side.

pub mod accounts_oauth_lock;
pub mod aliases;
pub mod apikeys;
pub mod audit;
pub mod batches;
pub mod budget_spend;
pub mod cache_analytics;
pub mod combos;
pub mod compression_analytics;
pub mod connections;
pub mod deprecations;
pub mod files;
pub mod guardrails;
pub mod health;
pub mod jailbreak;
pub mod jailbreak_keywords;
pub mod leases;
pub mod modelaccess;
pub mod plans;
pub mod port;
pub mod providernodes;
pub mod proxy_pools;
pub mod repos;
pub mod rotation;
pub mod settings;
pub mod thought_signatures;
pub mod usage;
pub mod vault;

pub use aliases::split_custom_model_key;
pub use port::{
    Database, Error, GraphValue, JsonValue, QueryResult, Result, TableDef, ensure_core_schema,
    schema,
};
pub use repos::{Repo, now_utc};
pub use usage::UsageHistoryRow;
