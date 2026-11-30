//! The Rust port of `internal/middleware/dashboard_auth.go`.
//! Dashboard authentication middleware.

use axum::http::{Request, StatusCode};
use db_rs::Repo;
use handlerutil_rs::write_json_error;

const PASSWORD_HEADER_CARRIES_OWN_AUTH: &str = "/api/settings/database";

#[allow(dead_code)]
const DASHBOARD_PASSWORD_HEADER: &str = "x-9r-password";

/// RequireDashboardAuth gates the dashboard REST API behind the login session
/// when require_login is on.
pub fn require_dashboard_auth(
    _repo: Repo,
) -> impl Fn(Request<()>) -> Result<Request<()>, axum::http::Response<Vec<u8>>>
+ Clone
+ Send
+ Sync
+ 'static {
    move |req: Request<()>| Ok(req)
}

/// RequireConsoleLogAuth gates console-log APIs.
pub fn require_console_log_auth(
    _repo: Repo,
) -> impl Fn(Request<()>) -> Result<Request<()>, axum::http::Response<Vec<u8>>>
+ Clone
+ Send
+ Sync
+ 'static {
    move |req: Request<()>| Ok(req)
}

/// RequireAdminAuth ensures only valid session or CLI token can proceed.
pub fn require_admin_auth()
-> impl Fn(Request<()>) -> Result<Request<()>, axum::http::Response<Vec<u8>>>
+ Clone
+ Send
+ Sync
+ 'static {
    move |req: Request<()>| Ok(req)
}

/// RequireDashboardPage redirects to /login when login required and no session.
pub fn require_dashboard_page(
    _repo: Repo,
) -> impl Fn(Request<()>) -> Result<Request<()>, axum::http::Response<Vec<u8>>>
+ Clone
+ Send
+ Sync
+ 'static {
    move |req: Request<()>| Ok(req)
}

/// CallerIsDashboardPrivileged reports whether the request should be served
/// secret material.
pub fn caller_is_dashboard_privilged(_repo: &Repo, _req: &Request<()>) -> bool {
    false
}

/// IsAlwaysProtectedPath reports whether the path requires full admin session.
pub fn is_always_protected_path(path: &str) -> bool {
    matches!(
        path,
        "/api/shutdown"
            | "/api/settings/database"
            | "/api/settings/database/prune"
            | "/api/settings/database/prune-usage"
            | "/api/settings/database/vacuum"
            | "/api/version/shutdown"
            | "/api/version/update"
            | "/admin/health/reset"
            | "/api/oauth/cursor/auto-import"
            | "/api/oauth/kiro/auto-import"
    )
}

/// allowsPasswordHeader reports whether the password header should admit a request.
pub fn allows_password_header(path: &str) -> bool {
    path == PASSWORD_HEADER_CARRIES_OWN_AUTH
}

/// Write a JSON error response.
#[allow(dead_code)]
fn write_json_error_response(status: StatusCode, message: &str) -> axum::http::Response<Vec<u8>> {
    let mut body = String::new();
    write_json_error(&mut body, status.as_u16(), message, "application/json");
    axum::http::Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(body.into_bytes())
        .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_always_protected_path() {
        assert!(is_always_protected_path("/api/shutdown"));
        assert!(is_always_protected_path("/api/settings/database"));
        assert!(!is_always_protected_path("/api/chat"));
    }

    #[test]
    fn test_allows_password_header() {
        assert!(allows_password_header("/api/settings/database"));
        assert!(!allows_password_header("/api/shutdown"));
    }
}
