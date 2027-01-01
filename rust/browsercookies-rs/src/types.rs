//! Types: Cookie and Result.
//! Port of `internal/browsercookies/rows.go` type definitions.

/// Result is what a read of a browser's cookies found.
#[derive(Clone, Debug, Default)]
pub struct Result {
    /// Header is the session in the canonical wire order.
    pub header: String,
    /// Cookies are the rows that were read, one per cookie.
    pub cookies: Vec<Cookie>,
    /// Decrypted is how many cookies were unsealed.
    pub decrypted: i32,
    /// Plain is how many cookies were stored unencrypted.
    pub plain: i32,
    /// Failed is how many cookies were sealed and could not be unsealed.
    pub failed: i32,
    /// KeyFound reports whether the encryption key was found at all.
    pub key_found: bool,
    /// Expired names the long-lived session cookies that are already expired
    /// or expire within the given window.
    pub expired: Vec<String>,
}

/// Cookie is one row of a browser's cookie database.
#[derive(Clone, Debug)]
pub struct Cookie {
    pub host: String,
    pub name: String,
    pub value: String,
    pub expires_at: i64,
}

pub const long_lived_session_cookies: [&str; 7] = [
    "SID",
    "HSID",
    "SSID",
    "APISID",
    "SAPISID",
    "__Secure-1PSID",
    "__Secure-3PSID",
];

/// ExpiringSessionCookies names the long-lived session cookies that are
/// expired, or expire within the window.
pub fn expiring_session_cookies(result: &Result, within: i64) -> Vec<String> {
    let mut wanted = std::collections::HashSet::new();
    for &name in long_lived_session_cookies.iter() {
        wanted.insert(name.to_string());
    }
    let cutoff = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
        + within;
    let mut out = Vec::new();
    for cookie in &result.cookies {
        if !wanted.contains(&cookie.name) || cookie.expires_at <= 0 {
            continue;
        }
        if cookie.expires_at <= cutoff {
            out.push(cookie.name.clone());
        }
    }
    out
}
