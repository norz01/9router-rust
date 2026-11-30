//! The Rust port of `internal/proxy/executor/opencode_retry_cooldown.go`.
//! openCodeRetryCooldown is how long a refusal suppresses the replay after a
//! full-shape retry was itself refused.

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// openCodeRetryCooldown is how long a refusal suppresses the replay after a
/// full-shape retry was itself refused.
//
// Upstream's penalty is per egress IP, so replaying on the next request cannot
// succeed and only deepens the penalty. A short window keeps a genuinely
// transient refusal recoverable (its retry still runs on the first request)
// while stopping every subsequent request from re-burning a useless call.
//
// A var so tests can shrink it.
static OPEN_CODE_RETRY_COOLDOWN: Duration = Duration::from_secs(30);

static OPEN_CODE_RETRY_COOLDOWN_STATE: OnceLock<Mutex<OpenCodeRetryCooldownState>> =
    OnceLock::new();

struct OpenCodeRetryCooldownState {
    refused_until: SystemTime,
}

fn open_code_retry_cooldown_state() -> &'static Mutex<OpenCodeRetryCooldownState> {
    OPEN_CODE_RETRY_COOLDOWN_STATE.get_or_init(|| {
        Mutex::new(OpenCodeRetryCooldownState {
            refused_until: UNIX_EPOCH,
        })
    })
}

/// openCodeRetryCoolingDown reports whether a refused replay recently failed, so
/// the replay must be skipped. Expiry is lazy (checked on read), so no
/// background goroutine runs for this — the same pattern as the stable-session
/// cache in internal/proxy/opencode.go.
pub fn open_code_retry_cooling_down(now: SystemTime) -> bool {
    let state = open_code_retry_cooldown_state().lock().unwrap();
    now < state.refused_until
}

/// noteOpenCodeRetryRefused records that a replay was refused, starting the
/// cooldown window. It extends an existing window rather than shortening it, so
/// concurrent refusals cannot race the deadline backwards.
pub fn note_open_code_retry_refused(now: SystemTime) {
    let mut state = open_code_retry_cooldown_state().lock().unwrap();
    let until = now + OPEN_CODE_RETRY_COOLDOWN;
    if until > state.refused_until {
        state.refused_until = until;
    }
}

/// resetOpenCodeRetryCooldownForTest clears the cooldown. Test-only seam: the
/// state is process-global, so without it a test that ends on a refused replay
/// leaks the window into the next one, which then fails on the cooldown rather
/// than on the behaviour it asserts. Mirrors resetFreePiCooldownsForTest.
pub fn reset_open_code_retry_cooldown_for_test() {
    let mut state = open_code_retry_cooldown_state().lock().unwrap();
    state.refused_until = UNIX_EPOCH;
}

/// ResetOpenCodeRetryCooldownForTesting clears the refusal-retry cooldown.
///
/// Exported for the integration suite, which boots the real router in another
/// package and therefore cannot reach the unexported seam. The cooldown is
/// process-global, so a test that runs after one which ended on a refused replay
/// would otherwise start inside a live window and assert the wrong attempt count.
/// Production code must never call this.
pub fn reset_open_code_retry_cooldown_for_testing() {
    reset_open_code_retry_cooldown_for_test();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    fn reset_state() {
        reset_open_code_retry_cooldown_for_test();
    }

    #[test]
    fn test_open_code_retry_cooling_down_not_cooling() {
        reset_state();
        let now = UNIX_EPOCH;
        assert!(!open_code_retry_cooling_down(now));
    }

    #[test]
    fn test_open_code_retry_cooling_down_is_cooling() {
        reset_state();
        let now = UNIX_EPOCH;
        note_open_code_retry_refused(now);
        assert!(open_code_retry_cooling_down(now));
    }

    #[test]
    fn test_open_code_retry_cooling_down_expired() {
        reset_state();
        let now = UNIX_EPOCH;
        note_open_code_retry_refused(now);
        let later = now + OPEN_CODE_RETRY_COOLDOWN + Duration::from_secs(1);
        assert!(!open_code_retry_cooling_down(later));
    }

    #[test]
    fn test_open_code_retry_cooling_down_extends_window() {
        reset_state();
        let now = UNIX_EPOCH;
        note_open_code_retry_refused(now);
        let mid = now + Duration::from_secs(15);
        note_open_code_retry_refused(mid);
        let later = now + OPEN_CODE_RETRY_COOLDOWN - Duration::from_secs(5);
        assert!(open_code_retry_cooling_down(later));
    }

    #[test]
    fn test_reset_open_code_retry_cooldown_for_test() {
        reset_state();
        let now = UNIX_EPOCH;
        note_open_code_retry_refused(now);
        assert!(open_code_retry_cooling_down(now));
        reset_open_code_retry_cooldown_for_test();
        assert!(!open_code_retry_cooling_down(now));
    }
}
