//! The Rust port of `internal/proxy/executor/kiro_normalize.go`.
//! Kiro model ID normalization and integrity gate.

use regex::Regex;
use std::env;

/// anthropicSnapshotSuffix matches Anthropic date-suffixed snapshot ids
/// (claude-sonnet-4-5-20250929); Kiro only accepts the dotted alias.
static ANTHROPIC_SNAPSHOT_SUFFIX: &str = r"-\d{8}$";

/// normalizeKiroUpstreamModelId folds an Anthropic model id onto the Kiro
/// upstream alias. Kiro's GenerateAssistantResponse answers anything but the
/// dotted alias with 400 INVALID_MODEL_ID, and clients speaking the Anthropic
/// Messages API (Claude Code, cc-switch) send the dash-dated spelling, so the
/// raw id has to be folded before the request leaves this process. Matching is
/// keyword-based rather than an exact-id table so snapshot suffixes and minor
/// revisions do not fall through; unknown ids pass through untouched so
/// operators can still reach models Kiro adds ahead of this list.
pub fn normalize_kiro_upstream_model_id(model: &str) -> String {
    if model.is_empty() {
        return model.to_string();
    }
    let re = Regex::new(ANTHROPIC_SNAPSHOT_SUFFIX).unwrap();
    let id = re.replace_all(model, "").to_lowercase();

    if id.contains("sonnet") {
        return if id.contains("5.5") || id.contains("5-5") {
            "claude-sonnet-5.5".to_string()
        } else if id.contains("4.6") || id.contains("4-6") {
            "claude-sonnet-4.6".to_string()
        } else if id.contains("sonnet-5") || id.contains("sonnet.5") {
            "claude-sonnet-5".to_string()
        } else if id.contains("4.5") || id.contains("4-5") {
            "claude-sonnet-4.5".to_string()
        } else if id.contains("sonnet-4") || id.contains("sonnet.4") {
            "claude-sonnet-4".to_string()
        } else {
            "claude-sonnet-4.5".to_string()
        };
    }
    if id.contains("fable") {
        return "claude-fable-5".to_string();
    }
    if id.contains("opus") {
        return if id.contains("5.5") || id.contains("5-5") {
            "claude-opus-5.5".to_string()
        } else if id.contains("opus-5") || id.contains("opus.5") || id.contains("opus 5") {
            "claude-opus-5".to_string()
        } else if id.contains("4.8") || id.contains("4-8") {
            "claude-opus-4.8".to_string()
        } else if id.contains("4.7") || id.contains("4-7") {
            "claude-opus-4.7".to_string()
        } else if id.contains("4.5") || id.contains("4-5") {
            "claude-opus-4.5".to_string()
        } else {
            "claude-opus-4.6".to_string()
        };
    }
    if id.contains("haiku") {
        return if id.contains("5.5") || id.contains("5-5") {
            "claude-haiku-5.5".to_string()
        } else {
            "claude-haiku-4.5".to_string()
        };
    }
    if id == "auto" {
        return "auto".to_string();
    }
    if id.contains("deepseek") {
        return "deepseek-3.2".to_string();
    }
    if id.contains("glm") {
        return "glm-5".to_string();
    }
    if id.contains("minimax") {
        return if id.contains("2.5") || id.contains("2-5") {
            "minimax-m2.5".to_string()
        } else {
            "minimax-m2.1".to_string()
        };
    }
    if id.contains("qwen") {
        return "qwen3-coder-next".to_string();
    }
    if id.contains("kimi") {
        return "kimi-k3".to_string();
    }
    if id.contains("gpt") {
        return if id.contains("terra") {
            "gpt-5.6-terra".to_string()
        } else if id.contains("luna") {
            "gpt-5.6-luna".to_string()
        } else if id.contains("sol") || id.contains("5.6") || id.contains("5-6") {
            "gpt-5.6-sol".to_string()
        } else {
            model.to_string()
        };
    }
    model.to_string()
}

/// kiroIntegrityGateEnv turns off the full-turn integrity pass.
const KIRO_INTEGRITY_GATE_ENV: &str = "KIRO_INTEGRITY_GATE";

/// kiroIntegrityGateEnabled reports whether a Kiro turn is buffered to the end
/// before its tool calls are emitted.
//
// The gate exists because Kiro fragments one tool call across frames, so the
// arguments are only complete at end of stream. Buffering costs the whole
// turn's latency before the client sees a tool call, which a latency-critical
// setup may prefer to trade away: KIRO_INTEGRITY_GATE=off emits what has
// arrived instead (upstream open-sse/executors/kiro.js execute()).
pub fn kiro_integrity_gate_enabled() -> bool {
    kiro_integrity_gate_enabled_for(
        env::var(KIRO_INTEGRITY_GATE_ENV)
            .ok()
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_lowercase()
            .as_str(),
    )
}

/// kiro_integrity_gate_enabled_for is the env-agnostic core: given a
// normalized env value, decide whether the Kiro integrity gate is on.
// Kept separate from env reading so tests can exercise it without racing
// on the process-global environment.
pub fn kiro_integrity_gate_enabled_for(val: &str) -> bool {
    !matches!(val, "off" | "0" | "false" | "no" | "disabled")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_kiro_upstream_model_id_empty() {
        assert_eq!(normalize_kiro_upstream_model_id(""), "");
    }

    #[test]
    fn test_normalize_kiro_upstream_model_id_sonnet_5_5() {
        assert_eq!(
            normalize_kiro_upstream_model_id("claude-sonnet-5.5-20250929"),
            "claude-sonnet-5.5"
        );
        assert_eq!(
            normalize_kiro_upstream_model_id("claude-sonnet-5-5"),
            "claude-sonnet-5.5"
        );
    }

    #[test]
    fn test_normalize_kiro_upstream_model_id_sonnet_4_5() {
        assert_eq!(
            normalize_kiro_upstream_model_id("claude-sonnet-4.5"),
            "claude-sonnet-4.5"
        );
        assert_eq!(
            normalize_kiro_upstream_model_id("claude-sonnet-4-5-20250929"),
            "claude-sonnet-4.5"
        );
    }

    #[test]
    fn test_normalize_kiro_upstream_model_id_opus() {
        assert_eq!(
            normalize_kiro_upstream_model_id("claude-opus-5.5"),
            "claude-opus-5.5"
        );
        assert_eq!(
            normalize_kiro_upstream_model_id("claude-opus-4.5"),
            "claude-opus-4.5"
        );
    }

    #[test]
    fn test_normalize_kiro_upstream_model_id_haiku() {
        assert_eq!(
            normalize_kiro_upstream_model_id("claude-haiku-5.5"),
            "claude-haiku-5.5"
        );
        assert_eq!(
            normalize_kiro_upstream_model_id("claude-haiku-4.5"),
            "claude-haiku-4.5"
        );
    }

    #[test]
    fn test_normalize_kiro_upstream_model_id_auto() {
        assert_eq!(normalize_kiro_upstream_model_id("auto"), "auto");
    }

    #[test]
    fn test_normalize_kiro_upstream_model_id_deepseek() {
        assert_eq!(
            normalize_kiro_upstream_model_id("deepseek-chat"),
            "deepseek-3.2"
        );
    }

    #[test]
    fn test_normalize_kiro_upstream_model_id_unknown() {
        assert_eq!(
            normalize_kiro_upstream_model_id("some-unknown-model"),
            "some-unknown-model"
        );
    }

    #[test]
    fn test_normalize_kiro_upstream_model_id_snapshot_suffix_stripped() {
        assert_eq!(
            normalize_kiro_upstream_model_id("claude-sonnet-4-5-20250929"),
            "claude-sonnet-4.5"
        );
    }

    #[test]
    fn test_kiro_integrity_gate_enabled_default() {
        // Default (empty) is enabled
        assert!(kiro_integrity_gate_enabled_for(""));
    }

    #[test]
    fn test_kiro_integrity_gate_enabled_on() {
        assert!(kiro_integrity_gate_enabled_for("on"));
    }

    #[test]
    fn test_kiro_integrity_gate_enabled_off() {
        assert!(!kiro_integrity_gate_enabled_for("off"));
    }

    #[test]
    fn test_kiro_integrity_gate_enabled_false() {
        assert!(!kiro_integrity_gate_enabled_for("false"));
    }

    #[test]
    fn test_kiro_integrity_gate_enabled_no() {
        assert!(!kiro_integrity_gate_enabled_for("no"));
    }

    #[test]
    fn test_kiro_integrity_gate_enabled_disabled() {
        assert!(!kiro_integrity_gate_enabled_for("disabled"));
    }

    #[test]
    fn test_kiro_integrity_gate_enabled_0() {
        assert!(!kiro_integrity_gate_enabled_for("0"));
    }
}
