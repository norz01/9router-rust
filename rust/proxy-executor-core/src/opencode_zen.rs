//! The Rust port of `internal/proxy/executor/opencode_zen.go`.
//! ServesMessagesEndpoint reports whether a provider/model serves Messages API.
//! stripOpenCodePrefix removes the provider prefix a caller may have typed
//! ("ocz/muse-spark-1.3") plus the thinking suffix, leaving the bare model id
//! upstream receives.

pub fn serves_messages_endpoint(_provider: &str, _model: &str) -> bool {
    false
}

/// stripOpenCodePrefix removes the provider prefix a caller may have typed
/// ("ocz/muse-spark-1.3") plus the thinking suffix, leaving the bare model id
/// upstream receives.
pub fn strip_open_code_prefix(model: &str, prefixes: &[&str]) -> String {
    let mut clean = model.to_string();
    for p in prefixes {
        let prefix = format!("{p}/");
        if clean.starts_with(&prefix) {
            clean = clean[prefix.len()..].to_string();
        }
    }
    for p in ["opencode-go/", "opencode/", "oc/"] {
        if clean.starts_with(p) {
            clean = clean[p.len()..].to_string();
        }
    }
    if let Some(paren_idx) = clean.find('(') {
        clean = clean[..paren_idx].to_string();
    }
    clean.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_serves_messages_endpoint() {
        assert!(!serves_messages_endpoint("opencode", "model"));
    }

    #[test]
    fn test_strip_open_code_prefix_no_prefix() {
        assert_eq!(
            strip_open_code_prefix("muse-spark-1.3", &[]),
            "muse-spark-1.3"
        );
    }

    #[test]
    fn test_strip_open_code_prefix_single_prefix() {
        assert_eq!(
            strip_open_code_prefix("ocz/muse-spark-1.3", &["ocz"]),
            "muse-spark-1.3"
        );
    }

    #[test]
    fn test_strip_open_code_prefix_multiple_prefixes() {
        assert_eq!(
            strip_open_code_prefix("opencode-go/muse-spark-1.3", &["opencode-go/"]),
            "muse-spark-1.3"
        );
    }

    #[test]
    fn test_strip_open_code_prefix_thinking_suffix() {
        assert_eq!(
            strip_open_code_prefix("muse-spark-1.3(high)", &[]),
            "muse-spark-1.3"
        );
    }

    #[test]
    fn test_strip_open_code_prefix_trim_space() {
        assert_eq!(
            strip_open_code_prefix("  muse-spark-1.3  ", &[]),
            "muse-spark-1.3"
        );
    }

    #[test]
    fn test_strip_open_code_prefix_opencode_prefixes() {
        assert_eq!(
            strip_open_code_prefix("opencode/muse-spark-1.3", &[]),
            "muse-spark-1.3"
        );
        assert_eq!(
            strip_open_code_prefix("oc/muse-spark-1.3", &[]),
            "muse-spark-1.3"
        );
    }
}
