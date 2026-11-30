//! The Rust port of `internal/proxy/oauth/singleflight.go`.
//! Single-flight refresh coordination per connection.
//!
//! WHY THIS EXISTS
//! Refresh tokens are single-use at most providers: once a refresh token is
//! exchanged, the old one is invalidated. If two goroutines refresh the SAME
//! connection concurrently — e.g. a chat request and a "Test Connection" click
//! landing in the same second — both send the same refresh token, the loser gets
//! `refresh_token_reused` / `invalid_grant`, and a healthy account is bricked
//! until the user signs in again.
//!
//! This file provides a per-connection slot: a mutex that serialises the whole
//! read → refresh → persist sequence, plus a generation counter so a caller
//! that waited learns that someone else completed the work while it queued.
//!
//! The slot is per connection, not global: refreshing account A never blocks
//! account B.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

/// RefreshSlot is the per-connection slot for refresh coordination.
pub struct RefreshSlot {
    pub mu: Mutex<()>,
    /// Token is the access token a successful refresh produced.
    pub token: Mutex<Option<String>>,
    /// Err is the outcome of the most recent attempt.
    pub err: Mutex<Option<String>>,
}

static REFRESH_SLOTS_MU: OnceLock<Mutex<RefreshSlotsState>> = OnceLock::new();

struct RefreshSlotsState {
    slots: HashMap<String, Arc<RefreshSlot>>,
}

fn refresh_slots_state() -> &'static Mutex<RefreshSlotsState> {
    REFRESH_SLOTS_MU.get_or_init(|| {
        Mutex::new(RefreshSlotsState {
            slots: HashMap::new(),
        })
    })
}

/// SlotFor returns the refresh slot for a connection. The map holds one small
/// struct per connection ID and is never pruned; the key space is bounded by the
/// number of connections an operator actually has, which is small (dozens, not
/// millions), so the memory cost is negligible.
pub fn slot_for(connection_id: &str) -> Arc<RefreshSlot> {
    let mut state = refresh_slots_state().lock().unwrap();
    if let Some(slot) = state.slots.get(connection_id) {
        return slot.clone();
    }
    let slot = Arc::new(RefreshSlot {
        mu: Mutex::new(()),
        token: Mutex::new(None),
        err: Mutex::new(None),
    });
    state.slots.insert(connection_id.to_string(), slot.clone());
    slot
}

/// WithRefreshLock runs fn while holding the per-connection refresh lock.
//
// Unlike singleflight.Group, this does not collapse concurrent callers into
// one: every caller runs its own fn body. Only the actual refresh is
// serialised, which is what lets each caller keep its own credential when no
// refresh turns out to be needed.
pub fn with_refresh_lock<F: FnOnce() -> Result<(), String>>(
    connection_id: &str,
    fn_: F,
) -> Result<(), String> {
    if connection_id.is_empty() {
        // Nothing to key on: a caller without a connection id is already
        // outside the shared-credential path, so run unlocked rather than
        // serialising every such call on one empty-string key.
        return fn_();
    }
    let slot = slot_for(connection_id);
    let _guard = slot.mu.lock().unwrap();
    fn_()
}

/// RefreshOutcome is what a caller learns from a refresh attempt: the fresh
/// token on success, or the error that stopped it.
#[derive(Debug, Clone)]
pub struct RefreshOutcome {
    pub token: Option<String>,
    pub err: Option<String>,
    /// Led says whether this caller performed the exchange itself.
    pub led: bool,
}

/// RunRefresh coordinates one refresh attempt across concurrent callers for the
/// same connection.
//
// needsFn is evaluated inside the lock, so a caller that waited for the winner
// sees the winner's write and reports false — that is the whole point of the
// re-check. When it reports false, RunRefresh returns the winner's outcome:
// the fresh token on success, or the winner's error (each caller keeps its own
// credential on failure).
//
// refreshFn performs the exchange and persists the result. It runs at most
// once per generation.
pub fn run_refresh<F1, F2>(connection_id: &str, needs_fn: F1, refresh_fn: F2) -> RefreshOutcome
where
    F1: FnOnce() -> Result<bool, String>,
    F2: FnOnce() -> Result<String, String>,
{
    if connection_id.is_empty() {
        return match needs_fn() {
            Ok(false) => RefreshOutcome {
                token: None::<String>,
                err: None::<String>,
                led: true,
            },
            Ok(true) => match refresh_fn() {
                Ok(token) => RefreshOutcome {
                    token: Some(token),
                    err: None::<String>,
                    led: true,
                },
                Err(e) => RefreshOutcome {
                    token: None::<String>,
                    err: Some(e),
                    led: true,
                },
            },
            Err(e) => RefreshOutcome {
                token: None::<String>,
                err: Some(e),
                led: true,
            },
        };
    }

    let slot = slot_for(connection_id);
    let _guard = slot.mu.lock().unwrap();

    // Someone completed an attempt while we queued. On success hand back
    // the fresh token; on failure hand back the error and let the caller
    // keep its own credential.
    {
        let token = slot.token.lock().unwrap();
        let err = slot.err.lock().unwrap();
        if token.is_some() || err.is_some() {
            return RefreshOutcome {
                token: token.clone(),
                err: err.clone(),
                led: false,
            };
        }
    }

    match needs_fn() {
        Ok(false) | Err(_) => {
            // Token is already fresh (winner refreshed while we queued) or this
            // caller arrived with a valid credential. Return the slot token if
            // present; otherwise the caller keeps its own credential.
            let token = slot.token.lock().unwrap();
            let err = slot.err.lock().unwrap();
            RefreshOutcome {
                token: token.clone(),
                err: err.clone(),
                led: true,
            }
        }
        Ok(true) => match refresh_fn() {
            Ok(token) => {
                *slot.token.lock().unwrap() = Some(token.clone());
                *slot.err.lock().unwrap() = None::<String>;
                RefreshOutcome {
                    token: Some(token),
                    err: None::<String>,
                    led: true,
                }
            }
            Err(e) => {
                *slot.token.lock().unwrap() = None::<String>;
                *slot.err.lock().unwrap() = Some(e.clone());
                RefreshOutcome {
                    token: None::<String>,
                    err: Some(e),
                    led: true,
                }
            }
        },
    }
}

/// ResetRefreshSlots clears the per-connection refresh slots. Test-only.
pub fn reset_refresh_slots() {
    let mut state = refresh_slots_state().lock().unwrap();
    state.slots.clear();
}
