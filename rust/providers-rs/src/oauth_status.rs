//! The Rust port of `internal/providers/oauth_status.go`.
//! OAuth refresh error classification: OAuthRefreshError, IsRefreshGrantDead.

use std::fmt;
use std::error::Error;

/// OAuthRefreshError carries the HTTP status a token endpoint rejected a
/// refresh with. Without it a revoked grant is indistinguishable from a token
/// endpoint blip once the status is flattened into a message, and the router
/// keeps retrying the same dead credential on every request until the provider
/// rate limits the whole egress IP.
#[derive(Debug, Clone)]
pub struct OAuthRefreshError {
    pub status: u16,
    pub body: String, // already truncated: a token endpoint can echo the submitted grant
}

impl OAuthRefreshError {
    pub fn new(status: u16, body: String) -> Self {
        Self { status, body }
    }

    pub fn status(&self) -> u16 {
        self.status
    }

    pub fn body(&self) -> &str {
        &self.body
    }
}

impl fmt::Display for OAuthRefreshError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.body.is_empty() {
            write!(f, "token refresh rejected with status {}", self.status)
        } else {
            write!(f, "token refresh rejected with status {}: {}", self.status, self.body)
        }
    }
}

impl Error for OAuthRefreshError {}

/// IsRefreshUnauthorized reports whether err is a refresh the provider
/// rejected with 401, the status that means the grant itself is gone and only a
/// re-login fixes it. Every other failure (5xx, transport, malformed response)
/// is left to the caller's normal handling: none of them prove the credential
/// is dead, and parking an account on a blip would take it out of rotation for
/// no reason.
pub fn is_refresh_unauthorized(err: &(dyn Error + 'static)) -> bool {
    // Walk the error chain looking for OAuthRefreshError with status 401
    let mut current: &(dyn Error + 'static) = err;
    loop {
        if let Some(e) = current.downcast_ref::<OAuthRefreshError>() {
            return e.status == 401;
        }
        match current.source() {
            Some(src) => current = src,
            None => break,
        }
    }
    false
}

/// IsRefreshGrantDead reports whether err is a refresh the provider refused in a
/// way that only a re-login can fix, widening IsRefreshUnauthorized's 401 to the
/// two shapes upstream also treats as terminal
// (open-sse/services/tokenRefresh.js isUnrecoverableRefreshError):
//
//   - 401 Unauthorized
//   - 400 Bad Request whose body names a dead grant — `invalid_grant`,
//     `invalid_request`, `refresh_token_reused`, `unrecoverable_refresh_error`
//
// xAI (grok-cli) answers a revoked refresh token with 400 `invalid_grant`
// rather than 401, so the chat path alone never recognised it as terminal and
// kept re-spending a refresh call on a grant no retry can revive.
pub fn is_refresh_grant_dead(err: &(dyn Error + 'static)) -> bool {
    if is_refresh_unauthorized(err) {
        return true;
    }
    let mut current: &(dyn Error + 'static) = err;
    loop {
        if let Some(e) = current.downcast_ref::<OAuthRefreshError>() {
            if e.status == 400 {
                let body = e.body.to_lowercase();
                for marker in [
                    "invalid_grant",
                    "invalid_request",
                    "refresh_token_reused",
                    "unrecoverable_refresh_error",
                ] {
                    if body.contains(marker) {
                        return true;
                    }
                }
            }
        }
        match current.source() {
            Some(src) => current = src,
            None => break,
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::error::Error;

    #[test]
    fn test_oauth_refresh_error_display() {
        let e = OAuthRefreshError::new(401, "invalid_grant".to_string());
        assert!(e.to_string().contains("401"));
        assert!(e.to_string().contains("invalid_grant"));

        let e = OAuthRefreshError::new(502, String::new());
        assert!(e.to_string().contains("502"));
        assert!(!e.to_string().contains(":"));
    }

    #[test]
    fn test_is_refresh_grant_dead() {
        // 401 is dead
        let e = OAuthRefreshError::new(401, "invalid_grant".to_string());
        assert!(is_refresh_grant_dead(&e as &(dyn Error + 'static)));

        // 400 with invalid_grant body is dead
        let e = OAuthRefreshError::new(400, "invalid_grant".to_string());
        assert!(is_refresh_grant_dead(&e as &(dyn Error + 'static)));

        // 400 with refresh_token_reused body is dead
        let e = OAuthRefreshError::new(400, "refresh_token_reused".to_string());
        assert!(is_refresh_grant_dead(&e as &(dyn Error + 'static)));

        // 400 with other body is NOT dead
        let e = OAuthRefreshError::new(400, "some other error".to_string());
        assert!(!is_refresh_grant_dead(&e as &(dyn Error + 'static)));

        // 502 is NOT dead
        let e = OAuthRefreshError::new(502, "bad gateway".to_string());
        assert!(!is_refresh_grant_dead(&e as &(dyn Error + 'static)));

        // Wrapped error
        let wrapped = Box::new(OAuthRefreshError::new(401, "invalid_grant".to_string()))
            as Box<dyn Error + 'static>;
        assert!(is_refresh_grant_dead(wrapped.as_ref()));
    }

    #[test]
    fn test_error_chain_traversal() {
        // Create an error chain: MyError -> OAuthRefreshError(401)
        #[derive(Debug)]
        struct MyError(String, Box<dyn Error + 'static>);
        impl fmt::Display for MyError {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "my error: {}", self.0)
            }
        }
        impl Error for MyError {
            fn source(&self) -> Option<&(dyn Error + 'static)> {
                Some(self.1.as_ref())
            }
        }

        let inner = OAuthRefreshError::new(401, "invalid_grant".to_string());
        let outer = MyError("wrapped".to_string(), Box::new(inner));
        assert!(is_refresh_grant_dead(&outer as &(dyn Error + 'static)));
    }
}
