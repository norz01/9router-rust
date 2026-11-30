//! The Rust port of `internal/handlers/sso/saml_flow.go`.
//! SAML 2.0 SP-initiated login flow.
//!
//! Stubbed: full SAML XML signature verification requires XML crypto
//! dependencies (equivalent of beevik/etree + goxmldsig).

/// parseSAMLcert accepts a PEM certificate and returns an X.509 certificate.
/// Stubbed: returns an error until a pure-Rust X.509 dependency is added.
pub fn parse_saml_cert(_raw: &str) -> Result<(), String> {
    Err("parse_saml_cert not yet implemented (needs pure-Rust X.509 dependency)".to_string())
}

/// verifySAMLAssertion validates a SAML assertion signature and reads identity.
/// Stubbed: returns an error until XML signature verification is available.
pub fn verify_saml_assertion(
    _raw: &[u8],
    _cfg: &crate::saml_flow::SamlSettings,
    _acs_url: &str,
    _expected_request_id: &str,
) -> Result<crate::saml_flow::SamlProfile, String> {
    Err("verify_saml_assertion not yet implemented (needs XML Signature dependency)".to_string())
}

#[derive(Debug, Clone, Default)]
pub struct SamlSettings {
    pub entry_point: String,
    pub issuer: String,
    pub cert: String,
    pub email_attribute: String,
    pub name_attribute: String,
}

#[derive(Debug, Clone, Default)]
pub struct SamlProfile {
    pub name_id: String,
    pub email: String,
    pub name: String,
}
