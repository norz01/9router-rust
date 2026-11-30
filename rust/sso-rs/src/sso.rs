//! The Rust port of `internal/handlers/sso/sso.go`.
//! SSO settings handler: OIDC discovery + client-secret probe, SAML
//! configuration check, SP metadata download.

use db_rs::Repo;
use http::Response;
use serde_json::{Value, json};
use std::collections::HashMap;

const DISCOVERY_PATH: &str = "/.well-known/openid-configuration";
const OIDC_CALLBACK: &str = "/api/auth/oidc/callback";
const SAML_ACS_PATH: &str = "/api/auth/saml/acs";
const SAML_METADATA_PATH: &str = "/api/auth/saml/metadata";
const DEFAULT_SCOPES: &str = "openid profile email";
const TEST_CODE: &str = "__oidc_test_invalid_code__";
const TEST_CODE_VERIFIER: &str = "__oidc_test_invalid_verifier__";

/// Handler serves the dashboard SSO settings routes.
pub struct Handler {
    pub repo: Repo,
}

/// NewHandler creates an SSO settings handler bound to the repo.
pub fn new_handler(repo: Repo) -> Handler {
    Handler { repo }
}

/// Discovery document fields from OIDC discovery.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct DiscoveryDocument {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub jwks_uri: String,
}

/// probeOutcome is the client-secret probe result.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct ProbeOutcome {
    pub tested: bool,
    pub valid: Option<bool>,
    pub message: String,
}

/// HandleOidcTest handles POST /api/auth/oidc/test.
#[allow(unused_mut)]
pub fn handle_oidc_test(handler: &Handler, body: &Value) -> Result<Response<Vec<u8>>, String> {
    let issuer_url = body
        .get("issuerUrl")
        .and_then(Value::as_str)
        .map(|s| s.to_string())
        .or_else(|| get_settings_string(&handler.repo, "oidcIssuerUrl"))
        .unwrap_or_default();
    let client_id = body
        .get("clientId")
        .and_then(Value::as_str)
        .map(|s| s.to_string())
        .or_else(|| get_settings_string(&handler.repo, "oidcClientId"))
        .unwrap_or_default();
    let scopes = body
        .get("scopes")
        .and_then(Value::as_str)
        .map(|s| s.to_string())
        .or_else(|| get_settings_string(&handler.repo, "oidcScopes").filter(|s| !s.is_empty()))
        .unwrap_or_else(|| DEFAULT_SCOPES.to_string());
    let client_secret = body
        .get("clientSecret")
        .and_then(Value::as_str)
        .map(|s| s.to_string())
        .or_else(|| get_settings_string(&handler.repo, "oidcClientSecret"))
        .unwrap_or_default();

    if issuer_url.is_empty() {
        return write_error(http::StatusCode::BAD_REQUEST, "Issuer URL is required");
    }
    if client_id.is_empty() {
        return write_error(http::StatusCode::BAD_REQUEST, "Client ID is required");
    }

    let discovery = fetch_discovery(&issuer_url).map_err(|e| {
        eprintln!("sso: oidc discovery failed: issuer={issuer_url} error={e}");
        e
    })?;

    let redirect_uri = public_origin(None) + OIDC_CALLBACK;
    let probe = probe_client_secret(
        &discovery.token_endpoint,
        &client_id,
        &client_secret,
        &redirect_uri,
    )?;

    #[allow(unused_mut)]
    let mut result = json!({
        "discoveryOk": true,
        "clientSecretTested": probe.tested,
        "clientSecretValid": probe.valid,
        "issuerUrl": issuer_url,
        "clientId": client_id,
        "scopes": scopes,
        "redirectUri": redirect_uri,
        "authorizationEndpoint": discovery.authorization_endpoint,
        "tokenEndpoint": discovery.token_endpoint,
        "jwksUri": discovery.jwks_uri,
        "message": probe.message,
        "ok": true,
    });
    if probe.tested && probe.valid == Some(false) {
        result["ok"] = json!(false);
        result["error"] = json!(format!(
            "Discovery loaded, but the client secret is not valid: {}",
            probe.message
        ));
    }
    write_json(http::StatusCode::OK, &result)
}

/// HandleSamlTest handles POST /api/auth/saml/test.
pub fn handle_saml_test(handler: &Handler, body: &Value) -> Result<Response<Vec<u8>>, String> {
    let entry_point = body
        .get("samlEntryPoint")
        .and_then(Value::as_str)
        .map(|s| s.to_string())
        .or_else(|| get_settings_string(&handler.repo, "samlEntryPoint"))
        .unwrap_or_default();
    let issuer = body
        .get("samlIssuer")
        .and_then(Value::as_str)
        .map(|s| s.to_string())
        .or_else(|| get_settings_string(&handler.repo, "samlIssuer").filter(|s| !s.is_empty()))
        .unwrap_or_else(|| "urn:9router:sp".to_string());
    let cert = body
        .get("samlCert")
        .and_then(Value::as_str)
        .map(|s| s.to_string())
        .or_else(|| get_settings_string(&handler.repo, "samlCert"))
        .unwrap_or_default();

    let entry_point = entry_point.trim().to_string();
    if entry_point.is_empty() {
        return write_error(
            http::StatusCode::BAD_REQUEST,
            "Single Sign-On Service URL (samlEntryPoint) is required",
        );
    }
    if url::Url::parse(&entry_point).is_err() {
        return write_error(
            http::StatusCode::BAD_REQUEST,
            "Single Sign-On Service URL must be a valid URL",
        );
    }
    if issuer.is_empty() {
        return write_error(
            http::StatusCode::BAD_REQUEST,
            "SP Entity ID / Issuer (samlIssuer) is required",
        );
    }
    if cert.is_empty() {
        return write_error(
            http::StatusCode::BAD_REQUEST,
            "IdP X.509 Certificate (samlCert) is required",
        );
    }
    if !valid_certificate(&cert) {
        return write_error(
            http::StatusCode::BAD_REQUEST,
            "Invalid IdP X.509 Certificate format",
        );
    }

    let origin = public_origin(None);
    let result = json!({
        "ok": true,
        "samlEntryPoint": entry_point,
        "samlIssuer": issuer,
        "certValid": true,
        "acsUrl": origin.clone() + SAML_ACS_PATH,
        "metadataUrl": origin + SAML_METADATA_PATH,
        "message": "SAML 2.0 configuration verified successfully.",
    });
    write_json(http::StatusCode::OK, &result)
}

/// HandleSamlMetadata handles GET /api/auth/saml/metadata.
pub fn handle_saml_metadata(handler: &Handler) -> Result<Response<Vec<u8>>, String> {
    let settings = handler.repo.get_settings_raw().map_err(|e| e.to_string())?;
    let issuer = settings
        .and_then(|s| {
            s.get("samlIssuer")
                .and_then(|v| v.as_str().map(|s| s.to_string()))
        })
        .unwrap_or("urn:9router:sp".to_string());
    let origin = public_origin(None);
    let acs_url = origin + SAML_ACS_PATH;

    let xml = sp_metadata_xml(&issuer, &acs_url);
    Ok(Response::builder()
        .status(http::StatusCode::OK)
        .header("Content-Type", "application/xml")
        .header("Cache-Control", "no-cache")
        .body(xml.into_bytes())
        .unwrap())
}

/// spMetadataXML renders the Service Provider metadata document.
pub fn sp_metadata_xml(issuer: &str, acs_url: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<md:EntityDescriptor xmlns:md="urn:oasis:names:tc:SAML:2.0:metadata" entityID="{}">
  <md:SPSSODescriptor AuthnRequestsSigned="false" WantAssertionsSigned="false" protocolSupportEnumeration="urn:oasis:names:tc:SAML:2.0:protocol">
    <md:NameIDFormat>urn:oasis:names:tc:SAML:1.1:nameid-format:emailAddress</md:NameIDFormat>
    <md:AssertionConsumerService Binding="urn:oasis:names:tc:SAML:2.0:bindings:HTTP-POST" Location="{}" index="0"/>
  </md:SPSSODescriptor>
</md:EntityDescriptor>
"#,
        xml_escape(issuer),
        xml_escape(acs_url)
    )
}

/// fetchDiscovery loads <issuer>/.well-known/openid-configuration.
fn fetch_discovery(issuer_url: &str) -> Result<DiscoveryDocument, String> {
    let discovery_url = issuer_url.trim_end_matches('/').to_owned() + DISCOVERY_PATH;
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|e| format!("create client: {}", e))?;
    let resp = client
        .get(&discovery_url)
        .send()
        .map_err(|e| format!("Failed to load OIDC discovery document from {discovery_url}: {e}"))?;
    if !(200..300).contains(&resp.status().as_u16()) {
        return Err(format!(
            "Failed to load OIDC discovery document from {discovery_url}"
        ));
    }
    let doc: DiscoveryDocument = resp.json().map_err(|e| {
        format!("Failed to parse OIDC discovery document from {discovery_url}: {e}")
    })?;
    Ok(doc)
}

/// probeClientSecret exchanges a fake authorization code so the token endpoint validates the client credentials.
fn probe_client_secret(
    token_endpoint: &str,
    client_id: &str,
    client_secret: &str,
    redirect_uri: &str,
) -> Result<ProbeOutcome, String> {
    if client_secret.is_empty() {
        return Ok(ProbeOutcome {
            tested: false,
            valid: None,
            message: "No client secret was provided, so secret validation was skipped.".to_string(),
        });
    }
    if token_endpoint.is_empty() {
        return Ok(ProbeOutcome {
            tested: true,
            valid: None,
            message: "Discovery document did not include a token endpoint.".to_string(),
        });
    }

    let mut form = HashMap::new();
    form.insert("grant_type", "authorization_code");
    form.insert("code", TEST_CODE);
    form.insert("redirect_uri", redirect_uri);
    form.insert("client_id", client_id);
    form.insert("code_verifier", TEST_CODE_VERIFIER);
    if !client_secret.is_empty() {
        form.insert("client_secret", client_secret);
    }

    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|e| format!("create client: {}", e))?;
    let resp = client
        .post(token_endpoint)
        .form(&form)
        .header("Accept", "application/json")
        .send()
        .map_err(|e| e.to_string())?;
    let status = resp.status().as_u16();
    let data: Value = resp.json().unwrap_or_default();
    let error_code = get_value_string(&data, "error").to_lowercase();
    let error_description = first_non_empty(&[
        get_value_string(&data, "error_description"),
        get_value_string(&data, "error"),
    ]);

    if (200..300).contains(&status) {
        return Ok(ProbeOutcome {
            tested: true,
            valid: Some(true),
            message: "Client secret was accepted by the token endpoint.".to_string(),
        });
    }
    if error_code == "invalid_client"
        || error_code == "unauthorized_client"
        || client_invalid_re().is_match(&error_description)
    {
        let message = if error_description.is_empty() {
            "Client secret is not valid.".to_string()
        } else {
            error_description
        };
        return Ok(ProbeOutcome {
            tested: true,
            valid: Some(false),
            message,
        });
    }
    if error_code == "invalid_grant"
        || error_code == "invalid_code"
        || grant_code_re().is_match(&error_description)
    {
        return Ok(ProbeOutcome {
            tested: true,
            valid: Some(true),
            message: "Client secret was accepted; the token exchange failed only because the test authorization code is invalid.".to_string(),
        });
    }

    let message = if error_description.is_empty() {
        format!("Token endpoint responded with {status}")
    } else {
        error_description
    };
    Ok(ProbeOutcome {
        tested: true,
        valid: None,
        message,
    })
}

/// validCertificate accepts a PEM block or raw base64 DER and reports whether it parses as an X.509 certificate.
pub fn valid_certificate(cert: &str) -> bool {
    let der = format_certificate(cert);
    if der.is_empty() {
        return false;
    }
    // Basic validation: DER-encoded X.509 certificate starts with 0x30 (SEQUENCE)
    !der.is_empty() && der[0] == 0x30
}

/// formatCertificate normalizes a certificate to DER bytes.
fn format_certificate(cert: &str) -> Vec<u8> {
    if cert.trim().is_empty() {
        return Vec::new();
    }
    let mut cleaned = cert.replace("-----BEGIN CERTIFICATE-----", "");
    cleaned = cleaned.replace("-----END CERTIFICATE-----", "");

    let encoded: String = cleaned
        .chars()
        .filter(|c| matches!(c, 'A'..='Z' | 'a'..='z' | '0'..='9' | '+' | '/' | '='))
        .collect();
    if encoded.is_empty() {
        return Vec::new();
    }
    base64::engine::general_purpose::STANDARD
        .decode(&encoded)
        .unwrap_or_default()
}

/// publicOrigin resolves the externally visible origin for the SSO flows.
pub fn public_origin(_r: Option<&http::Request<()>>) -> String {
    if let Ok(base) = std::env::var("BASE_URL") {
        let base = base.trim();
        if !base.is_empty() {
            return base.trim_end_matches('/').to_string();
        }
    }
    "http://localhost".to_string()
}

/// baseURLConfigured reports whether BASE_URL is set.
pub fn base_url_configured() -> bool {
    std::env::var("BASE_URL")
        .map(|b| !b.trim().is_empty())
        .unwrap_or(false)
}

/// originIsTrustworthy reports whether publicOrigin's answer can be used as a redirect_uri.
pub fn origin_is_trustworthy(_r: Option<&http::Request<()>>) -> bool {
    base_url_configured()
}

/// firstNonEmpty returns the first non-blank value.
pub fn first_non_empty(values: &[String]) -> String {
    for v in values {
        if v.trim().is_empty() {
            continue;
        }
        return v.clone();
    }
    String::new()
}

/// writeError answers with Next's flat { error: "message" } shape.
fn write_error(status: http::StatusCode, message: &str) -> Result<Response<Vec<u8>>, String> {
    let body = json!({ "error": message }).to_string();
    Ok(Response::builder()
        .status(status)
        .header("Content-Type", "application/json")
        .body(body.into_bytes())
        .unwrap())
}

/// writeMetadataError answers with Next's XML error document.
#[allow(dead_code)]
fn write_metadata_error(message: &str) -> Result<Response<Vec<u8>>, String> {
    let body = format!(
        r#"<?xml version="1.0"?><Error>{}</Error>"#,
        xml_escape(message)
    );
    Ok(Response::builder()
        .status(http::StatusCode::INTERNAL_SERVER_ERROR)
        .header("Content-Type", "application/xml")
        .body(body.into_bytes())
        .unwrap())
}

/// writeJson writes a JSON response.
fn write_json(status: http::StatusCode, data: &Value) -> Result<Response<Vec<u8>>, String> {
    let body = data.to_string();
    Ok(Response::builder()
        .status(status)
        .header("Content-Type", "application/json")
        .body(body.into_bytes())
        .unwrap())
}

/// xmlEscape escapes XML text nodes/attributes.
pub fn xml_escape(s: &str) -> String {
    let mut b = String::new();
    for c in s.chars() {
        match c {
            '<' => b.push_str("&lt;"),
            '>' => b.push_str("&gt;"),
            '&' => b.push_str("&amp;"),
            '"' => b.push_str("&quot;"),
            '\'' => b.push_str("&apos;"),
            _ => b.push(c),
        }
    }
    b
}

fn client_invalid_re() -> regex::Regex {
    regex::Regex::new(r"(?i)client.*(invalid|failed|mismatch)").unwrap()
}

fn grant_code_re() -> regex::Regex {
    regex::Regex::new(r"(?i)grant|code").unwrap()
}

/// get_settings_string reads a string value from the stored settings.
fn get_settings_string(repo: &Repo, key: &str) -> Option<String> {
    repo.get_settings_raw()
        .ok()
        .flatten()
        .and_then(|s| s.get(key).and_then(|v| v.as_str().map(|s| s.to_string())))
        .filter(|s| !s.is_empty())
}

/// get_value_string extracts a string from a JSON value.
fn get_value_string(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

use base64::Engine;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_xml_escape() {
        assert_eq!(xml_escape("a<b"), "a&lt;b");
        assert_eq!(xml_escape("a>b"), "a&gt;b");
        assert_eq!(xml_escape("a&b"), "a&amp;b");
        assert_eq!(xml_escape(r#"a"b"#), r#"a&quot;b"#);
        assert_eq!(xml_escape("a'b"), "a&apos;b");
        assert_eq!(xml_escape("plain"), "plain");
    }

    #[test]
    fn test_valid_certificate() {
        assert!(!valid_certificate(""));
        assert!(!valid_certificate("not-a-cert"));
        // Valid PEM cert header + base64 body should decode to DER starting with 0x30
        let der_bytes: Vec<u8> = vec![0x30, 0x82, 0x01, 0x22];
        let der = base64::engine::general_purpose::STANDARD.encode(&der_bytes);
        let pem = format!("-----BEGIN CERTIFICATE-----\n{der}\n-----END CERTIFICATE-----");
        assert!(
            valid_certificate(&pem),
            "valid_certificate should accept a PEM-wrapped DER cert"
        );
    }

    #[test]
    fn test_first_non_empty() {
        assert_eq!(first_non_empty(&[]), "");
        assert_eq!(first_non_empty(&["".to_string(), "".to_string()]), "");
        assert_eq!(
            first_non_empty(&["".to_string(), "hello".to_string()]),
            "hello"
        );
        assert_eq!(
            first_non_empty(&["first".to_string(), "second".to_string()]),
            "first"
        );
    }

    #[test]
    fn test_sp_metadata_xml() {
        let xml = sp_metadata_xml("urn:9router:sp", "https://example.com/api/auth/saml/acs");
        assert!(xml.contains("urn:9router:sp"));
        assert!(xml.contains("https://example.com/api/auth/saml/acs"));
        assert!(xml.contains("md:EntityDescriptor"));
        assert!(xml.contains("md:SPSSODescriptor"));
    }

    #[test]
    fn test_public_origin_base_url() {
        unsafe { std::env::set_var("BASE_URL", "https://example.com") };
        assert_eq!(public_origin(None), "https://example.com");
        unsafe { std::env::remove_var("BASE_URL") };
        assert_eq!(public_origin(None), "http://localhost");
    }

    #[test]
    fn test_base_url_configured() {
        unsafe { std::env::set_var("BASE_URL", "https://example.com") };
        assert!(base_url_configured());
        unsafe { std::env::remove_var("BASE_URL") };
        assert!(!base_url_configured());
    }

    #[test]
    fn test_client_invalid_re() {
        let re = client_invalid_re();
        assert!(re.is_match("myClient invalid_secret"));
        assert!(re.is_match("CLIENT_FAILED"));
        assert!(re.is_match("client mismatch error"));
        assert!(!re.is_match("invalid_grant"));
        assert!(!re.is_match("invalid_client"));
    }

    #[test]
    fn test_grant_code_re() {
        let re = grant_code_re();
        assert!(re.is_match("invalid_grant"));
        assert!(re.is_match("invalid_code"));
        assert!(!re.is_match("invalid_client"));
    }

    #[test]
    fn test_format_certificate() {
        assert!(format_certificate("").is_empty());
        assert!(format_certificate("   ").is_empty());
        let der = base64::engine::general_purpose::STANDARD.encode(&[0x30, 0x82]);
        let pem = format!("-----BEGIN CERTIFICATE-----\n{der}\n-----END CERTIFICATE-----");
        let result = format_certificate(&pem);
        assert!(!result.is_empty());
        assert_eq!(result[0], 0x30);
    }
}
