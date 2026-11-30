//! The Rust port of `internal/resilience`.
//!
//! Provider-level admission control: a circuit breaker that stops hammering a
//! provider that is failing, and a per-account semaphore that caps concurrent
//! requests so one account cannot trigger a 429 cascade.

pub mod port;

pub use port::{
    Breaker, BreakerOptions, BreakerStatus, Controller, Decision, SemaphoreOptions, SemaphoreStat,
    StalledLoopIntervention, StalledToolLoopDetector, StalledToolLoopOptions, State,
    ToolCallSignature, all_breaker_statuses, breaker_for, breaker_for_key, breaker_key,
    controller_admit, controller_block_account, controller_breaker_status, controller_default,
    controller_new, controller_report_failure, controller_report_success, controller_reserve,
    controller_reset, controller_statuses, is_provider_failure_status, reset_all_breakers,
    reset_semaphores, semaphore_acquire, semaphore_block, semaphore_key, semaphore_stats,
};
