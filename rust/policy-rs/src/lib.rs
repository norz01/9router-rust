//! The Rust port of `internal/policy`.
//!
//! Resolves the effective policy for one API key: the reusable plan template
//! assigned to the key, overlaid with the key's own columns.

pub mod port;

pub use port::{
    APIKey, EffectivePolicy, Plan, PlanSource, apply_key_overrides, apply_plan, deref_int, resolve,
};
