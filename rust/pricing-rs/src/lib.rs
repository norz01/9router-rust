//! The Rust port of `internal/pricing`.
//!
//! Model pricing: per-million-token rates, cost calculation, and model
//! classification (free vs paid).

pub mod port;

pub use port::{
    calculate_cost, estimate_cost, format_per_token_price, get_pricing,
    get_pricing_for_model, is_free_model,
};
