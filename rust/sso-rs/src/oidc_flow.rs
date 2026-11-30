//! The Rust port of `internal/handlers/sso/oidc_flow.go`.
//! OIDC login flow (start + callback with PKCE).
//!
//! Stubbed: full OIDC flow requires session management integration.

/// oidcSettings is what the flow reads from the stored settings.
#[derive(Debug, Clone, Default)]
pub struct OidcSettings {
    pub issuer_url: String,
    pub client_id: String,
    pub client_secret: String,
    pub scopes: String,
}

/// readOIDCSettings returns the configured OIDC client, or false when not configured.
pub fn read_oidc_settings(_repo: &db_rs::Repo) -> Result<OidcSettings, bool> {
    Err(false)
}

#[allow(dead_code)]
fn _ensure_oidc_settings_used() {}
