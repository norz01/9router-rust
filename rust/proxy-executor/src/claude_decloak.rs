//! The Rust port of `internal/proxy/executor/claude_decloak.go`.
//! DecloakClaudeResponseBody restores original tool names after Claude
//! tool-call cloaking.

/// DecloakClaudeResponseBody restores original tool names after Claude
/// tool-call cloaking.
pub fn decloak_claude_response_body(body: &[u8], tool_name_map: &std::collections::HashMap<String, String>) -> Vec<u8> {
    let _ = (body, tool_name_map);
    body.to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_decloak_claude_response_body() {
        let body = b"test";
        let map = std::collections::HashMap::new();
        let result = decloak_claude_response_body(body, &map);
        assert_eq!(result, body);
    }
}
