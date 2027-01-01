//! Resilience: provider-level admission control.
//! Port of `internal/resilience/`: circuit breaker, semaphore, stalled tool
//! loop detector, stream recovery, and controller.
//!
//! Pure Rust port, std only + sha2/hex/serde_json. Zero C deps, no unsafe.

pub mod circuit_breaker;
pub mod controller;
pub mod semaphore;
pub mod stalled_tool_loop;
pub mod stream_recovery;

// Re-export the most commonly used items at the crate root.
pub use circuit_breaker::{
    BreakerOptions, BreakerStatus, breaker_for, breaker_for_key, breaker_key,
    is_provider_failure_status, reset_all_breakers,
};
pub use controller::{Controller, Decision};
pub use semaphore::{
    AcquireError, CancellationToken, Release, SemaphoreOptions, acquire, block, reset_semaphores,
    semaphore_key, semaphore_stats,
};
pub use stalled_tool_loop::{hash_tool_arguments, inspect_history_turns};
pub use stream_recovery::{
    length_continuation_enabled, stream_recovery_enabled, update_stream_recovery_settings,
};
