//! The Rust port of `internal/models/`: provider connection, node, combo, API
//! key and usage-history data types.
//!
//! Mirrors the Go package `internal/models/` using serde for JSON (camelCase,
//! `omitempty` for Option fields). `ComboModel` deserializes from either a
//! plain string or an object with `model`/`fullModel`/`name`/`id` and an
//! optional clamped `weight`.

#![forbid(unsafe_code)]

pub mod port;

pub use port::{
    APIKey, Combo, ComboModel, KV, Meta, ProviderConnection, ProviderNode, ProxyPool,
    RequestDetail, Setting, UsageDaily, UsageHistory,
};

pub use port::{is_connection_media_active, is_kind_disabled, parse_media_bool};
