//! The Rust port of `internal/proxy/aws/sigv4.go`.
//! Signature Version 4 request signing for Amazon Bedrock.
//!
//! SigV4 is hand-rolled rather than pulled from the AWS SDK because every request
//! signed here is a single POST (or GET) with a JSON body and no query string — the
//! canonicalisation cases that make SigV4 error-prone (multi-value headers, query ordering,
//! S3's single-encoded paths) never arise.

use crate::credentials::Credentials;
use std::collections::BTreeMap;

use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

// ---------------------------------------------------------------------------
// Protocol constants
// ---------------------------------------------------------------------------

/// SigV4 algorithm identifier.
pub const SIGV4_ALGORITHM: &str = "AWS4-HMAC-SHA256";
/// SigV4 request terminator.
pub const SIGV4_TERMINATOR: &str = "aws4_request";
/// SigV4 key prefix.
pub const SIGV4_KEY_PREFIX: &str = "AWS4";

const DATE_HEADER: &str = "x-amz-date";
const SECURITY_TOKEN_HEADER: &str = "x-amz-security-token";
const AUTHORIZATION_HEADER: &str = "Authorization";
const EMPTY_PAYLOAD_SHA256_HEX: &str =
    "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/// SignOptions describes one request to sign.
#[derive(Debug, Clone)]
pub struct SignOptions {
    pub method: String,
    /// URL is the absolute request URL. Its path must already be escaped once.
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub body: String,
    pub region: String,
    pub service: String,
    /// Credentials must carry both the key id and the secret.
    pub credentials: Credentials,
    /// SingleEncodePath is opt-in and applies only to S3-style services. Every other service
    /// double-encodes, which is the safe default: a caller that forgets to opt in gets the
    /// behaviour Bedrock needs rather than a SignatureDoesNotMatch.
    pub single_encode_path: bool,
}

impl SignOptions {
    pub fn new(
        method: &str,
        url: &str,
        region: &str,
        service: &str,
        credentials: Credentials,
    ) -> Self {
        Self {
            method: method.to_string(),
            url: url.to_string(),
            headers: BTreeMap::new(),
            body: String::new(),
            region: region.to_string(),
            service: service.to_string(),
            credentials,
            single_encode_path: false,
        }
    }
}

// ---------------------------------------------------------------------------
// Signing
// ---------------------------------------------------------------------------

/// sign_request signs a request using the wall clock and returns the headers to send.
///
/// Every field it adds — host, x-amz-date, and the security token when present — is also
/// included in SignedHeaders. That is load-bearing for temporary credentials: omitting
/// the token from the signed set is the classic cause of SignatureDoesNotMatch on STS
/// and SSO identities.
pub fn sign_request(opts: SignOptions) -> Result<BTreeMap<String, String>, String> {
    sign_request_at(opts, std::time::SystemTime::now())
}

/// sign_request_at is sign_request with an injectable clock, for deterministic tests.
pub fn sign_request_at(
    opts: SignOptions,
    now: std::time::SystemTime,
) -> Result<BTreeMap<String, String>, String> {
    if opts.credentials.access_key_id.is_empty() || opts.credentials.secret_access_key.is_empty() {
        return Err("aws: SigV4 signing requires both AccessKeyID and SecretAccessKey".to_string());
    }
    if opts.region.is_empty() {
        return Err("aws: SigV4 signing requires a region".to_string());
    }
    if opts.service.is_empty() {
        return Err("aws: SigV4 signing requires a service name".to_string());
    }

    let parsed =
        url::Url::parse(&opts.url).map_err(|e| format!("aws: parse request URL: {}", e))?;
    if parsed.host_str().is_none() {
        return Err(format!("aws: request URL {:?} must be absolute", opts.url));
    }

    // Query canonicalisation is deliberately NOT implemented. SigV4 requires the query
    // sorted by percent-encoded name with AWS-style escaping, while url::form_urlencoded
    // preserves insertion order and encodes a space as "+". Every caller here signs a
    // query-less POST, so rather than ship a subtly wrong canonical request for some
    // future caller, refuse the input outright.
    if parsed.query().is_some() {
        return Err(format!(
            "aws: SigV4 signing does not support query strings (got {:?});\
             move the parameters into the request body, or add proper query canonicalisation first",
            parsed.query()
        ));
    }

    let now_utc = now.duration_since(std::time::UNIX_EPOCH).unwrap();
    let secs = now_utc.as_secs();
    // Format as 20060102T150405Z (compact, no colons/dashes)
    let amz_date = format_amz_date(secs);
    let date_stamp = format_date_stamp(secs);

    let payload_hash = if opts.body.is_empty() {
        EMPTY_PAYLOAD_SHA256_HEX.to_string()
    } else {
        sha256_hex(opts.body.as_bytes())
    };

    let mut headers_to_sign: BTreeMap<String, String> = BTreeMap::new();
    for (name, value) in &opts.headers {
        headers_to_sign.insert(name.clone(), value.clone());
    }
    headers_to_sign.insert(
        "host".to_string(),
        parsed.host_str().unwrap_or("").to_string(),
    );
    headers_to_sign.insert(DATE_HEADER.to_string(), amz_date.clone());
    if !opts.credentials.session_token.is_empty() {
        headers_to_sign.insert(
            SECURITY_TOKEN_HEADER.to_string(),
            opts.credentials.session_token.clone(),
        );
    }

    let (canonical, signed) = canonical_headers(&headers_to_sign);

    let canonical_path = canonical_path(parsed.path(), opts.single_encode_path);

    let canonical_request = [
        opts.method.to_uppercase(),
        canonical_path,
        "".to_string(), // Always empty: query strings are rejected above
        canonical,
        signed.clone(),
        payload_hash,
    ]
    .join("\n");

    let credential_scope = format!(
        "{}/{}/{}/{}",
        date_stamp, opts.region, opts.service, SIGV4_TERMINATOR
    );
    let string_to_sign = [
        SIGV4_ALGORITHM.to_string(),
        amz_date,
        credential_scope.clone(),
        sha256_hex(canonical_request.as_bytes()),
    ]
    .join("\n");

    let mut key = hmac_sha256(
        format!("{}{}", SIGV4_KEY_PREFIX, opts.credentials.secret_access_key).as_bytes(),
        date_stamp.as_bytes(),
    );
    key = hmac_sha256(&key, opts.region.as_bytes());
    key = hmac_sha256(&key, opts.service.as_bytes());
    key = hmac_sha256(&key, SIGV4_TERMINATOR.as_bytes());
    let sig_bytes = hmac_sha256(&key, string_to_sign.as_bytes());
    let signature = hex::encode(&sig_bytes);

    let authorization = format!(
        "{} Credential={}/{}, SignedHeaders={}, Signature={}",
        SIGV4_ALGORITHM, opts.credentials.access_key_id, credential_scope, signed, signature
    );

    let mut result = headers_to_sign;
    result.insert(AUTHORIZATION_HEADER.to_string(), authorization);
    Ok(result)
}

/// canonical_headers builds the canonical headers block plus the matching SignedHeaders
/// list. Names are lowercased, values trimmed with internal whitespace runs collapsed,
/// and both sorted by name.
fn canonical_headers(headers: &BTreeMap<String, String>) -> (String, String) {
    let mut names: Vec<String> = headers.keys().cloned().collect();
    names.sort_by_key(|a| a.to_lowercase());

    let mut values: BTreeMap<String, String> = BTreeMap::new();
    for (name, value) in headers {
        let lower = name.to_lowercase();
        values.insert(lower.clone(), collapse_whitespace(value));
    }

    let mut canonical = String::new();
    let mut signed_parts = Vec::new();
    for name in &names {
        let lower = name.to_lowercase();
        let value = values.get(&lower).map(|s| s.as_str()).unwrap_or("");
        canonical.push_str(lower.as_str());
        canonical.push(':');
        canonical.push_str(value);
        canonical.push('\n');
        signed_parts.push(lower.clone());
    }
    (canonical, signed_parts.join(";"))
}

fn collapse_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// canonical_path builds the canonical URI. Every service except S3 expects each path
/// segment escaped a second time, so a Bedrock model id that reaches the wire as
/// "...v1%3A0" is signed as "...v1%253A0". Getting this wrong is the single most common
/// cause of a Bedrock SignatureDoesNotMatch.
fn canonical_path(pathname: &str, single_encode_path: bool) -> String {
    if single_encode_path {
        if pathname.is_empty() {
            return "/".to_string();
        }
        return pathname.to_string();
    }
    let segments: Vec<&str> = pathname.split('/').collect();
    let escaped: Vec<String> = segments.iter().map(|s| escape_uri(s)).collect();
    let joined = escaped.join("/");
    if joined.is_empty() {
        return "/".to_string();
    }
    joined
}

/// escapeURI percent-encodes per RFC 3986, leaving only the unreserved set alone.
/// url::form_urlencoded is not enough on its own: it does not escape !'()* , all of which AWS
/// escapes.
fn escape_uri(value: &str) -> String {
    const UPPERHEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut b = String::with_capacity(value.len());
    for c in value.bytes() {
        if is_uri_unreserved(c) {
            b.push(c as char);
            continue;
        }
        b.push('%');
        b.push(UPPERHEX[(c >> 4) as usize] as char);
        b.push(UPPERHEX[(c & 0x0f) as usize] as char);
    }
    b
}

fn is_uri_unreserved(c: u8) -> bool {
    (c >= b'A' && c <= b'Z')
        || (c >= b'a' && c <= b'z')
        || (c >= b'0' && c <= b'9')
        || c == b'-'
        || c == b'_'
        || c == b'.'
        || c == b'~'
}

/// sha256Hex returns the lowercase hex SHA-256 of data.
fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    let result = hasher.finalize();
    hex::encode(result)
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(data);
    mac.finalize().into_bytes().to_vec()
}

/// format_amz_date formats seconds since epoch as 20060102T150405Z.
fn format_amz_date(secs: u64) -> String {
    let days = secs / 86400;
    let secs_of_day = secs % 86400;
    let mut year = 1970i64;
    let mut remaining_days = days;
    loop {
        let days_in_year = if is_leap_year(year) { 366 } else { 365 };
        if remaining_days < days_in_year {
            break;
        }
        remaining_days -= days_in_year;
        year += 1;
    }
    let month_days = [
        31,
        if is_leap_year(year) { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let mut month = 1u64;
    for &md in &month_days {
        if remaining_days < md {
            break;
        }
        remaining_days -= md;
        month += 1;
    }
    let day = remaining_days + 1;
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;
    format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
        year, month, day, hour, minute, second
    )
}

/// format_date_stamp formats seconds since epoch as 20060102.
fn format_date_stamp(secs: u64) -> String {
    let days = secs / 86400;
    let mut year = 1970i64;
    let mut remaining_days = days;
    loop {
        let days_in_year = if is_leap_year(year) { 366 } else { 365 };
        if remaining_days < days_in_year {
            break;
        }
        remaining_days -= days_in_year;
        year += 1;
    }
    let month_days = [
        31,
        if is_leap_year(year) { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let mut month = 1u64;
    for &md in &month_days {
        if remaining_days < md {
            break;
        }
        remaining_days -= md;
        month += 1;
    }
    let day = remaining_days + 1;
    format!("{:04}{:02}{:02}", year, month, day)
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

/// RedactSignedHeaders returns a copy of the signed headers that is safe to write to a
/// request log. The session token is a credential and the signature can replay this exact
/// request, so both are removed; the key id and signed-header list stay for debugging.
pub fn redact_signed_headers(headers: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut redacted = headers.clone();
    if let Some(auth) = redacted.get_mut(AUTHORIZATION_HEADER) {
        if let Some(idx) = auth.find("Signature=") {
            *auth = format!("{}Signature=<redacted>", &auth[..idx]);
        }
    }
    if redacted.contains_key(SECURITY_TOKEN_HEADER) {
        redacted.insert(SECURITY_TOKEN_HEADER.to_string(), "<redacted>".to_string());
    }
    redacted
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    const PIN_ACCESS_KEY_ID: &str = "AKIDEXAMPLE";
    const PIN_SECRET_ACCESS_KEY: &str = "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY";

    const PIN_IAM_AUTHZ: &str = "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/iam/aws4_request, \
        SignedHeaders=content-length;content-type;host;x-amz-date, \
        Signature=afcae41d2eaf39c1b479fff3b5ae64d6806f975e7b6efb60038301a42c8dcb14";

    const PIN_BEDROCK_AUTHZ: &str = "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/bedrock/aws4_request, \
        SignedHeaders=content-type;host;x-amz-date, \
        Signature=53d28679a943780f541a376e6ae08bb2b10379169a756a881a166d63132c94ab";

    fn pinned_signing_time() -> SystemTime {
        time_str_to_system_time("2015-08-30T12:36:00Z").unwrap()
    }

    fn pin_credentials() -> Credentials {
        Credentials {
            access_key_id: PIN_ACCESS_KEY_ID.to_string(),
            secret_access_key: PIN_SECRET_ACCESS_KEY.to_string(),
            session_token: String::new(),
        }
    }

    fn iam_sign_options() -> SignOptions {
        let mut opts = SignOptions::new(
            "POST",
            "https://iam.amazonaws.com/",
            "us-east-1",
            "iam",
            pin_credentials(),
        );
        opts.headers.insert(
            "Content-Type".to_string(),
            "application/x-www-form-urlencoded; charset=utf-8".to_string(),
        );
        opts.headers
            .insert("Content-Length".to_string(), "35".to_string());
        opts.body = "Action=ListUsers&Version=2010-05-08".to_string();
        opts
    }

    fn bedrock_sign_options() -> SignOptions {
        let mut opts = SignOptions::new(
            "POST",
            "https://bedrock-runtime.us-east-1.amazonaws.com/model/us.anthropic.claude-sonnet-4-20250514-v1%3A0/invoke-with-response-stream",
            "us-east-1",
            "bedrock",
            pin_credentials(),
        );
        opts.headers
            .insert("Content-Type".to_string(), "application/json".to_string());
        opts.body = r#"{"anthropic_version":"bedrock-2023-05-31","messages":[]}"#.to_string();
        opts
    }

    #[test]
    fn test_sign_request_pinned_signatures() {
        let tests = [
            (
                "aws published vector for a plain signed request",
                iam_sign_options(),
                PIN_IAM_AUTHZ,
            ),
            (
                "bedrock path holding a versioned model id",
                bedrock_sign_options(),
                PIN_BEDROCK_AUTHZ,
            ),
        ];

        for (name, opts, want) in tests {
            let headers = sign_request_at(opts, pinned_signing_time()).unwrap();
            let got = headers.get(AUTHORIZATION_HEADER).unwrap();
            assert_eq!(got, want, "{}:\n  got: {}\n want: {}", name, got, want);
        }
    }

    #[test]
    fn test_sign_request_date_header() {
        let headers = sign_request_at(iam_sign_options(), pinned_signing_time()).unwrap();
        assert_eq!(headers.get(DATE_HEADER).unwrap(), "20150830T123600Z");
    }

    #[test]
    fn test_sign_request_signs_session_token() {
        let mut opts = bedrock_sign_options();
        opts.credentials.session_token = "FwoGZXIvYXdzEExample".to_string();

        let headers = sign_request_at(opts, pinned_signing_time()).unwrap();
        assert_eq!(
            headers.get(SECURITY_TOKEN_HEADER).unwrap(),
            "FwoGZXIvYXdzEExample"
        );
        let authz = headers.get(AUTHORIZATION_HEADER).unwrap();
        assert!(
            authz.contains("SignedHeaders=content-type;host;x-amz-date;x-amz-security-token"),
            "Authorization does not sign the session token: {}",
            authz
        );
    }

    #[test]
    fn test_sign_request_host_is_signed() {
        let headers = sign_request_at(bedrock_sign_options(), pinned_signing_time()).unwrap();
        assert_eq!(
            headers.get("host").unwrap(),
            "bedrock-runtime.us-east-1.amazonaws.com"
        );
    }

    #[test]
    fn test_sign_request_path_encoding_switch_is_live() {
        let doubled = bedrock_sign_options();
        let mut single = bedrock_sign_options();
        single.single_encode_path = true;

        let doubled_headers = sign_request_at(doubled, pinned_signing_time()).unwrap();
        let single_headers = sign_request_at(single, pinned_signing_time()).unwrap();
        assert_ne!(
            doubled_headers.get(AUTHORIZATION_HEADER).unwrap(),
            single_headers.get(AUTHORIZATION_HEADER).unwrap(),
            "single- and double-encoded path produced identical signatures; the switch is dead code"
        );
    }

    #[test]
    fn test_sign_request_rejects_bad_input() {
        let base = iam_sign_options();

        // missing secret access key
        let mut opts = base.clone();
        opts.credentials = Credentials {
            access_key_id: "AKIA".to_string(),
            ..Default::default()
        };
        let err = sign_request_at(opts, pinned_signing_time()).unwrap_err();
        assert!(err.contains("AccessKeyID and SecretAccessKey"));

        // missing access key id
        let mut opts = base.clone();
        opts.credentials = Credentials {
            secret_access_key: "secret".to_string(),
            ..Default::default()
        };
        let err = sign_request_at(opts, pinned_signing_time()).unwrap_err();
        assert!(err.contains("AccessKeyID and SecretAccessKey"));

        // missing region
        let mut opts = base.clone();
        opts.region = String::new();
        let err = sign_request_at(opts, pinned_signing_time()).unwrap_err();
        assert!(err.contains("requires a region"));

        // missing service
        let mut opts = base.clone();
        opts.service = String::new();
        let err = sign_request_at(opts, pinned_signing_time()).unwrap_err();
        assert!(err.contains("requires a service name"));

        // relative URL
        let mut opts = base.clone();
        opts.url = "/model/x/invoke".to_string();
        let err = sign_request_at(opts, pinned_signing_time()).unwrap_err();
        assert!(err.contains("parse request URL"));

        // query string
        let mut opts = base.clone();
        opts.url = format!("{}?b=2&a=a%20b", base.url);
        let err = sign_request_at(opts, pinned_signing_time()).unwrap_err();
        assert!(err.contains("does not support query strings"));
    }

    #[test]
    fn test_escape_uri() {
        let tests = [
            (
                "us.anthropic.claude-sonnet-4-20250514-v1:0",
                "us.anthropic.claude-sonnet-4-20250514-v1%3A0",
            ),
            ("a!b'c(d)e*f", "a%21b%27c%28d%29e%2Af"),
            ("abcXYZ019-_.~", "abcXYZ019-_.~"),
            ("a b", "a%20b"),
        ];

        for (input, want) in tests {
            assert_eq!(escape_uri(input), want, "escapeURI({:?})", input);
        }
    }

    #[test]
    fn test_canonical_headers() {
        let mut headers = BTreeMap::new();
        headers.insert("X-Amz-Date".to_string(), "  20150830T123600Z  ".to_string());
        headers.insert("Content-Type".to_string(), "application/json".to_string());
        headers.insert(
            "HOST".to_string(),
            "bedrock-runtime.us-east-1.amazonaws.com".to_string(),
        );
        headers.insert("X-Custom".to_string(), "a   b\t\tc".to_string());
        headers.insert("Empty-Content".to_string(), "".to_string());

        let (canonical, signed) = canonical_headers(&headers);

        assert_eq!(
            signed,
            "content-type;empty-content;host;x-amz-date;x-custom"
        );
        assert_eq!(
            canonical,
            "content-type:application/json\n\
             empty-content:\n\
             host:bedrock-runtime.us-east-1.amazonaws.com\n\
             x-amz-date:20150830T123600Z\n\
             x-custom:a b c\n"
        );
    }

    #[test]
    fn test_redact_signed_headers() {
        let mut opts = bedrock_sign_options();
        opts.credentials.session_token = "FwoGZXIvYXdzEExample".to_string();
        let signed = sign_request_at(opts, pinned_signing_time()).unwrap();

        let redacted = redact_signed_headers(&signed);

        assert!(
            !redacted
                .get(AUTHORIZATION_HEADER)
                .unwrap()
                .contains(PIN_BEDROCK_AUTHZ),
            "Authorization still carries the live signature"
        );
        assert!(
            redacted
                .get(AUTHORIZATION_HEADER)
                .unwrap()
                .contains("Signature=<redacted>"),
            "Authorization = {:?}, want the signature replaced",
            redacted.get(AUTHORIZATION_HEADER)
        );
        assert!(
            redacted
                .get(AUTHORIZATION_HEADER)
                .unwrap()
                .contains(PIN_ACCESS_KEY_ID),
            "Authorization lost the access key id"
        );
        assert!(
            redacted
                .get(AUTHORIZATION_HEADER)
                .unwrap()
                .contains("SignedHeaders=content-type;host;x-amz-date"),
            "Authorization lost the signed-header list"
        );
        assert_eq!(redacted.get(SECURITY_TOKEN_HEADER).unwrap(), "<redacted>");
        assert_eq!(
            signed.get(SECURITY_TOKEN_HEADER).unwrap(),
            "FwoGZXIvYXdzEExample",
            "RedactSignedHeaders mutated its input"
        );
    }

    #[test]
    fn test_sign_request_uses_wall_clock() {
        let opts = bedrock_sign_options();
        let headers = sign_request(opts.clone()).unwrap();
        let amz_date = headers.get(DATE_HEADER).unwrap();
        let parsed = time_str_to_system_time(amz_date).unwrap();
        let delta = SystemTime::now().duration_since(parsed).unwrap();
        assert!(
            delta <= Duration::from_secs(60),
            "x-amz-date {:?} is {:?} away from now",
            amz_date,
            delta
        );
        let authz = headers.get(AUTHORIZATION_HEADER).unwrap();
        assert!(
            authz.starts_with(&format!(
                "{} Credential={}/",
                SIGV4_ALGORITHM, PIN_ACCESS_KEY_ID
            )),
            "Authorization = {:?}, want the pinned credential scope prefix",
            authz
        );
    }

    fn time_str_to_system_time(s: &str) -> Option<SystemTime> {
        if s.contains('-') {
            // RFC3339 format "2015-08-30T12:36:00Z" (20 chars)
            if s.len() < 20 {
                return None;
            }
            let year: i64 = s[0..4].parse().ok()?;
            let month: u32 = s[5..7].parse().ok()?;
            let day: u32 = s[8..10].parse().ok()?;
            let hour: u32 = s[11..13].parse().ok()?;
            let minute: u32 = s[14..16].parse().ok()?;
            let second: u32 = s[17..19].parse().ok()?;
            let mut secs = 0i64;
            for y in 1970..year {
                secs += (if is_leap_year(y) { 366 } else { 365 }) * 86400;
            }
            let month_days = [
                31,
                if is_leap_year(year) { 29 } else { 28 },
                31,
                30,
                31,
                30,
                31,
                31,
                30,
                31,
                30,
                31,
            ];
            for m in 1..month {
                secs += month_days[(m - 1) as usize] * 86400;
            }
            secs += (day - 1) as i64 * 86400;
            secs += hour as i64 * 3600 + minute as i64 * 60 + second as i64;
            Some(UNIX_EPOCH + Duration::from_secs(secs as u64))
        } else {
            // Compact SigV4 format "20150830T123600Z" (16 chars)
            if s.len() != 16 {
                return None;
            }
            let year: i64 = s[0..4].parse().ok()?;
            let month: u32 = s[4..6].parse().ok()?;
            let day: u32 = s[6..8].parse().ok()?;
            let hour: u32 = s[9..11].parse().ok()?;
            let minute: u32 = s[11..13].parse().ok()?;
            let second: u32 = s[13..15].parse().ok()?;
            let mut secs = 0i64;
            for y in 1970..year {
                secs += (if is_leap_year(y) { 366 } else { 365 }) * 86400;
            }
            let month_days = [
                31,
                if is_leap_year(year) { 29 } else { 28 },
                31,
                30,
                31,
                30,
                31,
                31,
                30,
                31,
                30,
                31,
            ];
            for m in 1..month {
                secs += month_days[(m - 1) as usize] * 86400;
            }
            secs += (day - 1) as i64 * 86400;
            secs += hour as i64 * 3600 + minute as i64 * 60 + second as i64;
            Some(UNIX_EPOCH + Duration::from_secs(secs as u64))
        }
    }
}
