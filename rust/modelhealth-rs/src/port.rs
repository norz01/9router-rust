//! The Rust port of `internal/modelhealth`.
//!
//! Model health tracking: failure counting, disable thresholds, and config
//! defaults for the model health loop.

use serde_json::{json, Value};

/// Default interval in minutes.
pub const DEFAULT_INTERVAL_MIN: i64 = 60;
/// Default failure threshold.
pub const DEFAULT_THRESHOLD: i64 = 3;
/// Maximum interval in minutes.
pub const MAX_INTERVAL_MIN: i64 = 1440;
/// Maximum threshold.
pub const MAX_THRESHOLD: i64 = 100;
/// Minimum threshold.
pub const MIN_THRESHOLD: i64 = 2;

/// `Default` returns the default configuration: disabled, 60-minute interval,
/// threshold of 3, history scope, auto-enable off.
pub fn default() -> Result<Value, String> {
    Ok(json!({
        "enabled": false,
        "intervalMin": DEFAULT_INTERVAL_MIN,
        "threshold": DEFAULT_THRESHOLD,
        "scope": "history",
        "autoEnable": false
    }))
}

/// `ShouldDisable` reports whether the failure count has reached the threshold.
pub fn should_disable(f: Value, threshold: i64) -> Result<bool, String> {
    let count = f.get("count").and_then(|v| v.as_i64()).unwrap_or(0);
    Ok(count >= threshold)
}

/// `ResetLoopForTest` resets the loop state for testing. No-op in this port
/// since loop state is managed by the caller.
pub fn reset_loop_for_test() -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default() {
        let cfg = default().unwrap();
        assert_eq!(cfg.get("enabled").and_then(|v| v.as_bool()), Some(false));
        assert_eq!(cfg.get("intervalMin").and_then(|v| v.as_i64()), Some(60));
        assert_eq!(cfg.get("threshold").and_then(|v| v.as_i64()), Some(3));
        assert_eq!(cfg.get("scope").and_then(|v| v.as_str()), Some("history"));
        assert_eq!(cfg.get("autoEnable").and_then(|v| v.as_bool()), Some(false));
    }

    #[test]
    fn test_should_disable_at_threshold() {
        let f = json!({"count": 3});
        assert!(should_disable(f, 3).unwrap());
    }

    #[test]
    fn test_should_disable_below_threshold() {
        let f = json!({"count": 2});
        assert!(!should_disable(f, 3).unwrap());
    }

    #[test]
    fn test_should_disable_above_threshold() {
        let f = json!({"count": 5});
        assert!(should_disable(f, 3).unwrap());
    }

    #[test]
    fn test_should_disable_no_count() {
        let f = json!({});
        assert!(!should_disable(f, 3).unwrap());
    }

    #[test]
    fn test_reset_loop_for_test() {
        assert!(reset_loop_for_test().is_ok());
    }
}
