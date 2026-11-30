//! The Rust port of `internal/handlers/sso/oidc_jwt.go`.
//! ID-token verification (RS256 JWS with JWKS caching).

use crate::sso::DiscoveryDocument;

/// oidcSigningKeys returns the issuer's RSA signing keys, cached by JWKS URI.
/// Stubbed: full RS256 verification requires an RSA/JWKS crypto dependency.
pub fn oidc_signing_keys(
    _jwks_uri: &str,
) -> Result<std::collections::HashMap<String, String>, String> {
    Err("oidc_signing_keys not yet implemented (needs RSA/JWKS crypto dependency)".to_string())
}

#[allow(dead_code)]
fn _ensure_discovery_used(_d: &DiscoveryDocument) {}
