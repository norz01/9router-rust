//! The Rust port of `internal/proxy/executor/guardrails.go`.
//! guardrailBlockFailure converts a policy refusal into the failure the routing
//! layer sees.

use http::HeaderMap;
use proxy_http::error::UpstreamError;
use std::error::Error;
use std::fmt;

/// guardrailBlockFailure converts a policy refusal into the failure the routing
/// layer sees.
//
// Its status is deliberately not one of the 502s the unusable-upstream helpers
// use. 502 is in providers.RetryableStatusCodes, so a blocked answer would lock
// the account it came from and hand the very content the policy refused to the
// next connection or model. A policy decision is not an upstream fault: the
// upstream served correctly and the answer was still refused, so no other
// account will do better and none of them should see it.
//
// 451 is also outside that set, so the fallback layer surfaces it as-is rather
// than failing the turn over.
pub fn guardrail_block_failure(err: &(dyn Error + 'static)) -> UpstreamError {
    if !errors_is_err_blocked(err) {
        return upstream_error_from_err(err);
    }
    let body = serde_json::to_vec(&serde_json::json!({
        "error": {
            "message": format!("{}.", blocked_message()),
            "type": "guardrail_error",
            "code": 451,
        }
    }))
    .unwrap_or_else(|_| {
        format!(
            "{{\"error\":{{\"message\":\"{}\",\"type\":\"guardrail_error\",\"code\":451}}}}",
            blocked_message()
        )
        .into_bytes()
    });
    UpstreamError::new(451, body, HeaderMap::new(), None)
}

fn errors_is_err_blocked(err: &(dyn Error + 'static)) -> bool {
    // Walk the error chain looking for ErrBlocked
    let mut current: &dyn Error = err;
    loop {
        if current.is::<ErrBlocked>() {
            return true;
        }
        match current.source() {
            Some(src) => current = src,
            None => break,
        }
    }
    false
}

fn upstream_error_from_err(err: &dyn Error) -> UpstreamError {
    UpstreamError::new(502, err.to_string().into_bytes(), HeaderMap::new(), None)
}

pub fn blocked_message() -> &'static str {
    "upstream refused by guardrail policy"
}

#[derive(Debug)]
pub struct ErrBlocked;

impl fmt::Display for ErrBlocked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("guardrail blocked")
    }
}

impl Error for ErrBlocked {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_guardrail_block_failure() {
        let err = ErrBlocked;
        let result = guardrail_block_failure(&err);
        assert_eq!(result.status_code(), 451);
    }

    #[test]
    fn test_guardrail_block_failure_non_blocked() {
        let err = std::io::Error::new(std::io::ErrorKind::Other, "some error");
        let result = upstream_error_from_err(&err);
        assert_eq!(result.status_code(), 502);
    }
}
