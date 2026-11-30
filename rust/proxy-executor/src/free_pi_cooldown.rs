//! The Rust port of `internal/proxy/executor/free_pi_cooldown.go`.
//! --- reset cooldown -------------------------------------------------------

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};

const FREE_PI_RESET_COOLDOWN: Duration = Duration::from_secs(180); // 3 minutes
const FREE_PI_COOLDOWN_ENTRIES: usize = 256;

struct FreePiCooldownEntry {
    at: SystemTime,
}

static FREE_PI_COOLDOWN_MU: OnceLock<Mutex<FreePiCooldownState>> = OnceLock::new();

struct FreePiCooldownState {
    entries: HashMap<String, FreePiCooldownEntry>,
}

fn free_pi_cooldown_state() -> &'static Mutex<FreePiCooldownState> {
    FREE_PI_COOLDOWN_MU.get_or_init(|| {
        Mutex::new(FreePiCooldownState {
            entries: HashMap::with_capacity(FREE_PI_COOLDOWN_ENTRIES),
        })
    })
}

/// freePiResetAllowed reports whether an automatic reset may run now, and
/// records the attempt when it may. Recording at decision time (not after the
/// call) means a failing reset still counts against the cooldown, so a broken
/// upstream cannot be hammered.
pub fn free_pi_reset_allowed(account_key: &str, now: SystemTime) -> bool {
    let mut state = free_pi_cooldown_state().lock().unwrap();

    free_pi_prune_cooldowns_locked(&mut state, now);

    if let Some(e) = state.entries.get(account_key) {
        if now.duration_since(e.at).unwrap_or(Duration::ZERO) < FREE_PI_RESET_COOLDOWN {
            return false;
        }
    }
    state
        .entries
        .insert(account_key.to_string(), FreePiCooldownEntry { at: now });
    true
}

/// freePiPruneCooldownsLocked drops expired entries so the map cannot grow
/// without bound. Callers must hold freePiCooldownMu.
fn free_pi_prune_cooldowns_locked(state: &mut FreePiCooldownState, now: SystemTime) {
    if state.entries.len() < FREE_PI_COOLDOWN_ENTRIES {
        state.entries.retain(|_, e| {
            now.duration_since(e.at).unwrap_or(Duration::ZERO) < FREE_PI_RESET_COOLDOWN
        });
        return;
    }
    // At the cap: expire everything stale, and if that was not enough, drop the
    // oldest entry. Forgetting one cooldown can at worst allow one extra reset
    // for an account that will not be seen again soon.
    state
        .entries
        .retain(|_, e| now.duration_since(e.at).unwrap_or(Duration::ZERO) < FREE_PI_RESET_COOLDOWN);
    if state.entries.len() >= FREE_PI_COOLDOWN_ENTRIES {
        let oldest_key = state
            .entries
            .iter()
            .min_by_key(|(_, e)| e.at)
            .map(|(k, _)| k.clone());
        if let Some(k) = oldest_key {
            state.entries.remove(&k);
        }
    }
}

/// resetFreePiCooldownsForTest clears the cooldown bookkeeping. Test-only seam:
/// the map is process-global, so tests would otherwise leak state into each
/// other and start failing on the cooldown rather than the behaviour.
pub fn reset_free_pi_cooldowns_for_test() {
    let mut state = free_pi_cooldown_state().lock().unwrap();
    state.entries = HashMap::with_capacity(FREE_PI_COOLDOWN_ENTRIES);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    static TEST_MUTEX: Mutex<()> = Mutex::new(());

    fn reset_state() {
        reset_free_pi_cooldowns_for_test();
    }

    #[test]
    fn test_free_pi_reset_allowed_first_time() {
        let _lock = TEST_MUTEX.lock().unwrap();
        reset_state();
        let now = UNIX_EPOCH;
        assert!(free_pi_reset_allowed("acct-first", now));
    }

    #[test]
    fn test_free_pi_reset_allowed_within_cooldown() {
        let _lock = TEST_MUTEX.lock().unwrap();
        reset_state();
        let now = UNIX_EPOCH;
        free_pi_reset_allowed("acct-within", now);
        assert!(!free_pi_reset_allowed("acct-within", now));
    }

    #[test]
    fn test_free_pi_reset_allowed_after_cooldown() {
        let _lock = TEST_MUTEX.lock().unwrap();
        reset_state();
        let now = UNIX_EPOCH;
        free_pi_reset_allowed("acct-after", now);
        let later = now + FREE_PI_RESET_COOLDOWN + Duration::from_secs(1);
        assert!(free_pi_reset_allowed("acct-after", later));
    }

    #[test]
    fn test_free_pi_reset_allowed_different_accounts() {
        let _lock = TEST_MUTEX.lock().unwrap();
        reset_state();
        let now = UNIX_EPOCH;
        assert!(free_pi_reset_allowed("acct-diff-1", now));
        assert!(free_pi_reset_allowed("acct-diff-2", now));
        assert!(!free_pi_reset_allowed("acct-diff-1", now));
    }

    #[test]
    fn test_reset_free_pi_cooldowns_for_test() {
        let _lock = TEST_MUTEX.lock().unwrap();
        reset_state();
        let now = UNIX_EPOCH;
        free_pi_reset_allowed("acct-reset", now);
        assert!(!free_pi_reset_allowed("acct-reset", now));
        reset_free_pi_cooldowns_for_test();
        assert!(free_pi_reset_allowed("acct-reset", now));
    }
}
