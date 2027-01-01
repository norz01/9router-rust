//! Stream recovery feature flags.
//! Port of `internal/resilience/stream_recovery.go`.

#![allow(non_upper_case_globals)]

use std::sync::atomic::{AtomicBool, Ordering};

/// Env var that forces the holdback-retry feature on or off.
pub const EnvStreamRecovery: &str = "STREAM_RECOVERY_ENABLED";
/// Env var that forces the bounded length continuation on or off.
pub const EnvLengthContinuation: &str = "STREAM_LENGTH_CONTINUATION_ENABLED";

static STREAM_RECOVERY_LIVE: AtomicBool = AtomicBool::new(false);
static LENGTH_CONTINUATION_LIVE: AtomicBool = AtomicBool::new(false);

/// Applies the database values; a set env var wins.
pub fn update_stream_recovery_settings(stream_recovery: bool, length_continuation: bool) {
    let sr = std::env::var(EnvStreamRecovery)
        .ok()
        .map(|v| env_truthy(&v))
        .unwrap_or(stream_recovery);
    let lc = std::env::var(EnvLengthContinuation)
        .ok()
        .map(|v| env_truthy(&v))
        .unwrap_or(length_continuation);
    STREAM_RECOVERY_LIVE.store(sr, Ordering::SeqCst);
    LENGTH_CONTINUATION_LIVE.store(lc, Ordering::SeqCst);
}

/// Reports whether the transparent holdback retry of truncated upstream
/// streams is on.
pub fn stream_recovery_enabled() -> bool {
    if let Ok(v) = std::env::var(EnvStreamRecovery) {
        env_truthy(&v)
    } else {
        STREAM_RECOVERY_LIVE.load(Ordering::SeqCst)
    }
}

/// Reports whether the bounded length continuation is on.
pub fn length_continuation_enabled() -> bool {
    if let Ok(v) = std::env::var(EnvLengthContinuation) {
        env_truthy(&v)
    } else {
        LENGTH_CONTINUATION_LIVE.load(Ordering::SeqCst)
    }
}

fn env_truthy(v: &str) -> bool {
    matches!(
        v.trim().to_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_update_stream_recovery_settings_env_wins() {
        // Save env state
        let prev_sr = std::env::var(EnvStreamRecovery).ok();
        let prev_lc = std::env::var(EnvLengthContinuation).ok();

        // Remove env vars to start clean
        unsafe {
            std::env::remove_var(EnvStreamRecovery);
            std::env::remove_var(EnvLengthContinuation);
        }

        // Reset atomics
        update_stream_recovery_settings(false, false);

        // Test 1: database opt-in
        update_stream_recovery_settings(true, true);
        assert!(
            stream_recovery_enabled(),
            "stream recovery not enabled after opt-in"
        );
        assert!(
            length_continuation_enabled(),
            "length continuation not enabled after opt-in"
        );

        // Test 2: env override to off
        unsafe {
            std::env::set_var(EnvStreamRecovery, "0");
            std::env::set_var(EnvLengthContinuation, "off");
        }
        update_stream_recovery_settings(true, true);
        assert!(
            !stream_recovery_enabled(),
            "env override to off ignored for stream recovery"
        );
        assert!(
            !length_continuation_enabled(),
            "env override to off ignored for length continuation"
        );

        // Test 3: env override to on for stream recovery only
        unsafe {
            std::env::set_var(EnvStreamRecovery, "1");
        }
        update_stream_recovery_settings(false, false);
        assert!(
            stream_recovery_enabled(),
            "env override to on ignored for stream recovery"
        );
        assert!(
            !length_continuation_enabled(),
            "unrelated env leaked across flags"
        );

        // Restore env
        unsafe {
            match prev_sr {
                Some(v) => std::env::set_var(EnvStreamRecovery, &v),
                None => std::env::remove_var(EnvStreamRecovery),
            }
            match prev_lc {
                Some(v) => std::env::set_var(EnvLengthContinuation, &v),
                None => std::env::remove_var(EnvLengthContinuation),
            }
        }

        // Reset atomics
        update_stream_recovery_settings(false, false);
    }
}
