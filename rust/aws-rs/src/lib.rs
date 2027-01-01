//! AWS SigV4 signing and credential resolution for Bedrock.
//! Port of `internal/proxy/aws/`: `sigv4.go` and `credentials.go`.

mod credentials;

pub use credentials::*;

use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

type HmacSha256 = Hmac<Sha256>;

pub const SIGV4_ALGORITHM: &str = "AWS4-HMAC-SHA256";
pub const SIGV4_TERMINATOR: &str = "aws4_request";
pub const SIGV4_KEY_PREFIX: &str = "AWS4";
pub const DATE_HEADER: &str = "x-amz-date";
pub const SECURITY_TOKEN_HEADER: &str = "x-amz-security-token";
pub const AUTHORIZATION_HEADER: &str = "Authorization";
pub const EMPTY_PAYLOAD_SHA256_HEX: &str =
    "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/// Credentials is the subset of an AWS identity the signer needs.
/// SessionToken is set for temporary credentials (STS, SSO, assumed roles)
/// and empty for long-lived IAM keys.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Credentials {
    pub access_key_id: String,
    pub secret_access_key: String,
    pub session_token: String,
}

fn escape_uri(value: &str) -> String {
    const UPPERHEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut b: Vec<u8> = Vec::with_capacity(value.len());
    for c in value.bytes() {
        if is_uri_unreserved(c) {
            b.push(c);
            continue;
        }
        b.push(b'%');
        b.push(UPPERHEX[(c >> 4) as usize]);
        b.push(UPPERHEX[(c & 0x0f) as usize]);
    }
    String::from_utf8(b).unwrap()
}

fn is_uri_unreserved(c: u8) -> bool {
    c.is_ascii_uppercase()
        || c.is_ascii_lowercase()
        || c.is_ascii_digit()
        || c == b'-'
        || c == b'_'
        || c == b'.'
        || c == b'~'
}

fn sha256_hex(s: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(s.as_bytes());
    let sum = hasher.finalize();
    hex::encode(sum)
}

fn hmac_sha256(key: &[u8], data: &str) -> Vec<u8> {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(data.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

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

/// SignOptions describes one request to sign.
#[derive(Clone, Debug)]
pub struct SignOptions {
    pub method: String,
    /// URL is the absolute request URL. Its path must already be escaped once.
    pub url: String,
    pub headers: HashMap<String, String>,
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

fn canonical_headers(headers: &HashMap<String, String>) -> (String, String) {
    let mut raw_names: Vec<&str> = headers.keys().map(|s| s.as_str()).collect();
    raw_names.sort();

    let mut names: Vec<String> = Vec::with_capacity(headers.len());
    let mut values: HashMap<String, String> = HashMap::with_capacity(headers.len());
    for name in &raw_names {
        let lower = name.to_lowercase();
        let norm: String = headers[*name]
            .split_whitespace()
            .collect::<Vec<&str>>()
            .join(" ");
        if let Some(existing) = values.get_mut(&lower) {
            existing.push(',');
            existing.push_str(&norm);
        } else {
            names.push(lower.clone());
            values.insert(lower, norm);
        }
    }
    names.sort();

    let mut b = String::new();
    for name in &names {
        b.push_str(name);
        b.push(':');
        b.push_str(&values[name]);
        b.push('\n');
    }
    (b, names.join(";"))
}

/// SignRequest signs a request using the wall clock and returns the headers to send.
pub fn sign_request(opts: SignOptions) -> Result<HashMap<String, String>, String> {
    let now = SystemTime::now();
    sign_request_at(opts, now)
}

/// SignRequestAt is SignRequest with an injectable clock, for deterministic tests.
pub fn sign_request_at(
    opts: SignOptions,
    now: SystemTime,
) -> Result<HashMap<String, String>, String> {
    sign_request_at_inner(opts, now)
}

fn sign_request_at_inner(
    opts: SignOptions,
    now: SystemTime,
) -> Result<HashMap<String, String>, String> {
    if opts.credentials.access_key_id.is_empty() || opts.credentials.secret_access_key.is_empty() {
        return Err("aws: SigV4 signing requires both AccessKeyID and SecretAccessKey".to_string());
    }
    if opts.region.is_empty() {
        return Err("aws: SigV4 signing requires a region".to_string());
    }
    if opts.service.is_empty() {
        return Err("aws: SigV4 signing requires a service name".to_string());
    }

    let parsed = match url::Url::parse(&opts.url) {
        Ok(p) => p,
        Err(_) => {
            return Err(format!("aws: request URL {:?} must be absolute", opts.url));
        }
    };
    if parsed.scheme().is_empty() || parsed.host().is_none() {
        return Err(format!("aws: request URL {:?} must be absolute", opts.url));
    }

    // Query canonicalisation is deliberately NOT implemented. SigV4 requires the query
    // sorted by percent-encoded name with AWS-style escaping, while url::Url preserves
    // insertion order and encodes a space as "+". Every caller here signs a query-less
    // POST, so rather than ship a subtly wrong canonical request for some future caller,
    // refuse the input outright.
    if parsed.query().is_some() {
        return Err(format!(
            "aws: SigV4 signing does not support query strings (got {:?}); move the parameters into the request body, or add proper query canonicalisation first",
            parsed.query()
        ));
    }

    let now_utc = now.duration_since(UNIX_EPOCH).unwrap();
    let secs = now_utc.as_secs();
    let datetime = format_datetime(secs);
    let date_stamp = &datetime[..8];

    let payload_hash = if opts.body.is_empty() {
        EMPTY_PAYLOAD_SHA256_HEX.to_string()
    } else {
        sha256_hex(&opts.body)
    };

    let mut headers_to_sign: HashMap<String, String> =
        HashMap::with_capacity(opts.headers.len() + 3);
    for (name, value) in &opts.headers {
        let lower = name.to_lowercase();
        if lower == "host"
            || lower == DATE_HEADER
            || lower == AUTHORIZATION_HEADER
            || (!opts.credentials.session_token.is_empty() && lower == SECURITY_TOKEN_HEADER)
        {
            continue;
        }
        headers_to_sign.insert(name.clone(), value.clone());
    }
    headers_to_sign.insert("host".to_string(), parsed.host_str().unwrap().to_string());
    headers_to_sign.insert(DATE_HEADER.to_string(), datetime.clone());
    if !opts.credentials.session_token.is_empty() {
        headers_to_sign.insert(
            SECURITY_TOKEN_HEADER.to_string(),
            opts.credentials.session_token.clone(),
        );
    }
    let (canonical, signed) = canonical_headers(&headers_to_sign);

    let canonical_request = [
        opts.method.to_uppercase(),
        canonical_path(parsed.path(), opts.single_encode_path),
        // Always empty: the guard above rejects any URL carrying a query string.
        String::new(),
        canonical,
        signed.clone(),
        payload_hash,
    ]
    .join("\n");

    let credential_scope = [date_stamp, &opts.region, &opts.service, SIGV4_TERMINATOR].join("/");
    let string_to_sign = [
        SIGV4_ALGORITHM.to_string(),
        datetime.clone(),
        credential_scope.clone(),
        sha256_hex(&canonical_request),
    ]
    .join("\n");

    let mut key = hmac_sha256(
        format!("{SIGV4_KEY_PREFIX}{}", opts.credentials.secret_access_key).as_bytes(),
        date_stamp,
    );
    key = hmac_sha256(&key, &opts.region);
    key = hmac_sha256(&key, &opts.service);
    key = hmac_sha256(&key, SIGV4_TERMINATOR);
    let signature = hex::encode(hmac_sha256(&key, &string_to_sign));

    headers_to_sign.insert(
        AUTHORIZATION_HEADER.to_string(),
        format!(
            "{SIGV4_ALGORITHM} Credential={}/{credential_scope}, SignedHeaders={signed}, Signature={signature}",
            opts.credentials.access_key_id
        ),
    );
    Ok(headers_to_sign)
}

/// RedactSignedHeaders returns a copy of the signed headers that is safe to write to a
/// request log. The session token is a credential and the signature can replay this exact
/// request, so both are removed; the key id and signed-header list stay for debugging.
pub fn redact_signed_headers(headers: &HashMap<String, String>) -> HashMap<String, String> {
    let mut redacted: HashMap<String, String> = HashMap::with_capacity(headers.len());
    for (name, value) in headers {
        if name.eq_ignore_ascii_case(AUTHORIZATION_HEADER) {
            if let Some(idx) = value.find("Signature=") {
                redacted.insert(
                    name.clone(),
                    format!("{}Signature=<redacted>", &value[..idx]),
                );
            } else {
                redacted.insert(name.clone(), value.clone());
            }
        } else if name.eq_ignore_ascii_case(SECURITY_TOKEN_HEADER) {
            redacted.insert(name.clone(), "<redacted>".to_string());
        } else {
            redacted.insert(name.clone(), value.clone());
        }
    }
    redacted
}

fn format_datetime(secs: u64) -> String {
    // Format as YYYYMMDD\THHMMSSZ
    let secs_since_epoch = secs;
    let days = secs_since_epoch / 86400;
    let seconds_of_day = secs_since_epoch % 86400;
    let hour = seconds_of_day / 3600;
    let minute = (seconds_of_day % 3600) / 60;
    let second = seconds_of_day % 60;

    // Compute date from days since epoch (1970-01-01)
    // Using a simple algorithm: days since 0000-03-01
    let d = days + 719468; // days from 0000-03-01 to 1970-01-01
    let era = d / 146097;
    let doe = d - era * 146097; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d_day = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    let year = if m <= 2 { y + 1 } else { y };

    format!("{year:04}{m:02}{d_day:02}T{hour:02}{minute:02}{second:02}Z")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const PIN_ACCESS_KEY_ID: &str = "AKIDEXAMPLE";
    const PIN_SECRET_ACCESS_KEY: &str = "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY";

    const PIN_IAM_AUTHZ: &str = "AWS4-HMAC-SHA256 \
        Credential=AKIDEXAMPLE/20150830/us-east-1/iam/aws4_request, \
        SignedHeaders=content-length;content-type;host;x-amz-date, \
        Signature=afcae41d2eaf39c1b479fff3b5ae64d6806f975e7b6efb60038301a42c8dcb14";

    const PIN_BEDROCK_AUTHZ: &str = "AWS4-HMAC-SHA256 \
        Credential=AKIDEXAMPLE/20150830/us-east-1/bedrock/aws4_request, \
        SignedHeaders=content-type;host;x-amz-date, \
        Signature=53d28679a943780f541a376e6ae08bb2b10379169a756a881a166d63132c94ab";

    fn pinned_signing_time() -> SystemTime {
        // 2015-08-30T12:36:00Z
        UNIX_EPOCH + Duration::from_secs(1440938160)
    }

    fn pin_credentials() -> Credentials {
        Credentials {
            access_key_id: PIN_ACCESS_KEY_ID.to_string(),
            secret_access_key: PIN_SECRET_ACCESS_KEY.to_string(),
            session_token: String::new(),
        }
    }

    fn iam_sign_options() -> SignOptions {
        SignOptions {
            method: "POST".to_string(),
            url: "https://iam.amazonaws.com/".to_string(),
            headers: HashMap::from([
                (
                    "Content-Type".to_string(),
                    "application/x-www-form-urlencoded; charset=utf-8".to_string(),
                ),
                ("Content-Length".to_string(), "35".to_string()),
            ]),
            body: "Action=ListUsers&Version=2010-05-08".to_string(),
            region: "us-east-1".to_string(),
            service: "iam".to_string(),
            credentials: pin_credentials(),
            single_encode_path: false,
        }
    }

    fn bedrock_sign_options() -> SignOptions {
        SignOptions {
            method: "POST".to_string(),
            url: "https://bedrock-runtime.us-east-1.amazonaws.com/model/us.anthropic.claude-sonnet-4-20250514-v1%3A0/invoke-with-response-stream".to_string(),
            headers: HashMap::from([("Content-Type".to_string(), "application/json".to_string())]),
            body: r#"{"anthropic_version":"bedrock-2023-05-31","messages":[]}"#.to_string(),
            region: "us-east-1".to_string(),
            service: "bedrock".to_string(),
            credentials: pin_credentials(),
            single_encode_path: false,
        }
    }

    #[test]
    fn test_sign_request_pinned_signatures() {
        let tests: Vec<(&str, SignOptions, &str)> = vec![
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
            let headers =
                sign_request_at(opts, pinned_signing_time()).expect("SignRequestAt() error");
            let got = headers.get("Authorization").cloned().unwrap_or_default();
            assert_eq!(
                got, want,
                "Authorization for {name}\n  got: {got:?}\n want: {want:?}"
            );
        }
    }

    #[test]
    fn test_sign_request_date_header() {
        let headers = sign_request_at(iam_sign_options(), pinned_signing_time())
            .expect("SignRequestAt() error");
        let got = headers.get("x-amz-date").cloned().unwrap_or_default();
        assert_eq!(got, "20150830T123600Z", "x-amz-date = {got:?}");
    }

    #[test]
    fn test_sign_request_signs_session_token() {
        let mut opts = bedrock_sign_options();
        opts.credentials.session_token = "FwoGZXIvYXdzEExample".to_string();

        let headers = sign_request_at(opts, pinned_signing_time()).expect("SignRequestAt() error");
        let got = headers
            .get("x-amz-security-token")
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            got,
            "FwoGZXIvYXdzEExample".to_string(),
            "x-amz-security-token = {got:?}"
        );

        let authz = headers.get("Authorization").cloned().unwrap_or_default();
        assert!(
            authz.contains("SignedHeaders=content-type;host;x-amz-date;x-amz-security-token"),
            "Authorization does not sign the session token: {authz:?}"
        );
    }

    #[test]
    fn test_sign_request_host_is_signed() {
        let headers = sign_request_at(bedrock_sign_options(), pinned_signing_time())
            .expect("SignRequestAt() error");
        let got = headers.get("host").cloned().unwrap_or_default();
        assert_eq!(
            got, "bedrock-runtime.us-east-1.amazonaws.com",
            "host = {got:?}"
        );
    }

    #[test]
    fn test_sign_request_path_encoding_switch_is_live() {
        let doubled = bedrock_sign_options();
        let mut single = bedrock_sign_options();
        single.single_encode_path = true;

        let doubled_headers =
            sign_request_at(doubled, pinned_signing_time()).expect("SignRequestAt(doubled) error");
        let single_headers =
            sign_request_at(single, pinned_signing_time()).expect("SignRequestAt(single) error");
        assert_ne!(
            doubled_headers.get("Authorization"),
            single_headers.get("Authorization"),
            "single- and double-encoded path produced identical signatures; the switch is dead code"
        );
    }

    #[test]
    fn test_sign_request_rejects_bad_input() {
        type MutateFn = Box<dyn Fn(&mut SignOptions)>;
        let tests: Vec<(&str, MutateFn, &str)> = vec![
            (
                "missing secret access key",
                Box::new(|o: &mut SignOptions| {
                    o.credentials = Credentials {
                        access_key_id: "AKIA".to_string(),
                        secret_access_key: String::new(),
                        session_token: String::new(),
                    };
                }),
                "AccessKeyID and SecretAccessKey",
            ),
            (
                "missing access key id",
                Box::new(|o: &mut SignOptions| {
                    o.credentials = Credentials {
                        access_key_id: String::new(),
                        secret_access_key: "secret".to_string(),
                        session_token: String::new(),
                    };
                }),
                "AccessKeyID and SecretAccessKey",
            ),
            (
                "missing region",
                Box::new(|o: &mut SignOptions| {
                    o.region = String::new();
                }),
                "requires a region",
            ),
            (
                "missing service",
                Box::new(|o: &mut SignOptions| {
                    o.service = String::new();
                }),
                "requires a service name",
            ),
            (
                "relative URL",
                Box::new(|o: &mut SignOptions| {
                    o.url = "/model/x/invoke".to_string();
                }),
                "must be absolute",
            ),
            (
                "query string",
                Box::new(|o: &mut SignOptions| {
                    o.url = o.url.clone() + "?b=2&a=a%20b";
                }),
                "does not support query strings",
            ),
        ];

        for (_name, mutate, want_err) in tests {
            let mut opts = iam_sign_options();
            mutate(&mut opts);
            let result = sign_request_at(opts, pinned_signing_time());
            assert!(
                result.is_err(),
                "SignRequestAt() succeeded, want error containing {want_err:?}"
            );
            let err = result.unwrap_err();
            assert!(
                err.contains(want_err),
                "error = {err:?}, want it to contain {want_err:?}"
            );
        }
    }

    #[test]
    fn test_escape_uri() {
        let tests = vec![
            (
                "bedrock model id keeps dots and dashes, escapes the colon",
                "us.anthropic.claude-sonnet-4-20250514-v1:0",
                "us.anthropic.claude-sonnet-4-20250514-v1%3A0",
            ),
            (
                "escapes the sub-delimiters AWS escapes",
                "a!b'c(d)e*f",
                "a%21b%27c%28d%29e%2Af",
            ),
            (
                "leaves the unreserved set alone",
                "abcXYZ019-_.~",
                "abcXYZ019-_.~",
            ),
            (
                "escapes a space as percent twenty, never plus",
                "a b",
                "a%20b",
            ),
        ];

        for (name, input, want) in tests {
            let got = escape_uri(input);
            assert_eq!(got, want, "escapeURI({input:?}) for {name}");
        }
    }

    #[test]
    fn test_canonical_headers() {
        let mut headers = HashMap::new();
        headers.insert("X-Amz-Date".to_string(), "  20150830T123600Z  ".to_string());
        headers.insert("Content-Type".to_string(), "application/json".to_string());
        headers.insert(
            "HOST".to_string(),
            "bedrock-runtime.us-east-1.amazonaws.com".to_string(),
        );
        headers.insert("X-Custom".to_string(), "a   b\t\tc".to_string());
        headers.insert("Empty-Content".to_string(), "".to_string());

        let (canonical, signed) = canonical_headers(&headers);

        let want_signed = "content-type;empty-content;host;x-amz-date;x-custom";
        assert_eq!(
            signed, want_signed,
            "SignedHeaders = {signed:?}, want {want_signed:?}"
        );
        let want_canonical = "content-type:application/json\n\
            empty-content:\n\
            host:bedrock-runtime.us-east-1.amazonaws.com\n\
            x-amz-date:20150830T123600Z\n\
            x-custom:a b c\n";
        assert_eq!(
            canonical, want_canonical,
            "canonicalHeaders = {canonical:?}, want {want_canonical:?}"
        );
    }

    #[test]
    fn test_redact_signed_headers() {
        let mut opts = bedrock_sign_options();
        opts.credentials.session_token = "FwoGZXIvYXdzEExample".to_string();
        let signed = sign_request_at(opts, pinned_signing_time()).expect("SignRequestAt() error");

        let redacted = redact_signed_headers(&signed);

        assert!(
            !redacted
                .get("Authorization")
                .unwrap()
                .contains(PIN_BEDROCK_AUTHZ),
            "Authorization still carries the live signature"
        );
        assert!(
            redacted
                .get("Authorization")
                .unwrap()
                .contains("Signature=<redacted>"),
            "Authorization = {:?}, want the signature replaced",
            redacted.get("Authorization")
        );
        assert!(
            redacted
                .get("Authorization")
                .unwrap()
                .contains(PIN_ACCESS_KEY_ID),
            "Authorization lost the access key id"
        );
        assert!(
            redacted
                .get("Authorization")
                .unwrap()
                .contains("SignedHeaders=content-type;host;x-amz-date"),
            "Authorization lost the signed-header list"
        );
        assert_eq!(
            redacted.get("x-amz-security-token").unwrap(),
            "<redacted>",
            "x-amz-security-token = {:?}",
            redacted.get("x-amz-security-token")
        );
        assert_eq!(
            signed.get("x-amz-security-token").unwrap(),
            "FwoGZXIvYXdzEExample",
            "RedactSignedHeaders mutated its input"
        );
    }

    #[test]
    fn test_sign_request_uses_wall_clock() {
        let opts = bedrock_sign_options();
        let headers = sign_request(opts).expect("SignRequest() error");
        let amz_date = headers.get("x-amz-date").cloned().unwrap_or_default();
        assert!(!amz_date.is_empty(), "SignRequest() omitted x-amz-date");

        let now = SystemTime::now();
        let now_secs = now.duration_since(UNIX_EPOCH).unwrap().as_secs();
        let now_str = format_datetime(now_secs);
        let got_date = &amz_date[..8];
        assert_eq!(
            got_date,
            &now_str[..8],
            "x-amz-date date part {got_date} not today {now_str}"
        );

        let authz = headers.get("Authorization").cloned().unwrap_or_default();
        assert!(
            authz.starts_with(&format!(
                "{SIGV4_ALGORITHM} Credential={PIN_ACCESS_KEY_ID}/"
            )),
            "Authorization = {authz:?}, want the pinned credential scope prefix"
        );
    }
}
