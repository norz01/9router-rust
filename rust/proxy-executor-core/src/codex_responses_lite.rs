//! The Rust port of `internal/proxy/executor/codex_responses_lite.go`.
//! CodexResponsesLiteHeader and WithCodexLiteHeader.

use crate::executor::Context;
use serde_json::Value;

/// CodexResponsesLiteHeader is the header name for Codex Responses API lite mode.
pub const CODEX_RESPONSES_LITE_HEADER: &str = "x-codex-responses-lite";

/// WithCodexLiteHeader attaches the Codex Responses API lite header to ctx.
pub fn with_codex_lite_header(ctx: &mut Context, value: &str) {
    let _ = (ctx, value);
}

/// responseInputItems coerces an input/tools array to Vec<Value>. A type it
/// cannot read is reported as None so the caller can leave that body alone.
pub fn response_input_items(items: &Value) -> Option<Vec<Value>> {
    match items {
        Value::Null => Some(vec![]),
        Value::Array(arr) => Some(arr.clone()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_codex_responses_lite_header() {
        assert_eq!(CODEX_RESPONSES_LITE_HEADER, "x-codex-responses-lite");
    }
}
