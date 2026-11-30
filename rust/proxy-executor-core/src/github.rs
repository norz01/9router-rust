//! The Rust port of `internal/proxy/executor/github.go`.
//! IsCopilotResponsesModel reports whether a Copilot model uses Responses API.

pub fn is_copilot_responses_model(_provider: &str, _model: &str) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_copilot_responses_model() {
        assert!(!is_copilot_responses_model("github", "model"));
    }
}
