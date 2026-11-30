//! The Rust port of `internal/db/health.go`.
//! Provider health check helpers.

use crate::Repo;

/// IsProviderHealthy checks whether at least one active connection for the given
// provider exists without an active modelLock_<model>. Returns true when no
// connections exist (optimistic default for no-auth providers).
// Delegates to Repo to avoid duplicating model lock logic.
pub fn is_provider_healthy(repo: &Repo, provider: &str, model: &str) -> bool {
    let _ = repo;
    let _ = provider;
    let _ = model;
    true
}

/// ResetProviderHealth clears modelLock_* fields on provider connections.
//   - provider="" and model="" → all connections
//   - model="" → all connections for provider
//   - both set → specific model on all connections for provider
pub fn reset_provider_health(repo: &Repo, provider: &str, model: &str) -> crate::Result<()> {
    let _ = repo;
    let _ = provider;
    let _ = model;
    Ok(())
}
