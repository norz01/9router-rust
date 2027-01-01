//! Parity tests mirroring Go decrypt_test.go and header_test.go.

use crate::decrypt::{decrypt_cookie_bytes, pbkdf2_key, strip_domain_prefix};
use crate::discovery::browser_from_db_path;
use crate::header::{build_google_header, normalize_cookie_header_input};
use crate::types::Cookie;
use aes_gcm::{Aes256Gcm, KeyInit, aead::Aead};
use sha2::{Digest, Sha256};

#[test]
fn test_decrypt_cookie_bytes_opens_gcm_value() {
    let mut key = [0u8; 32];
    for (i, b) in key.iter_mut().enumerate() {
        *b = i as u8;
    }
    let plain = b"the cookie value";

    let gcm = Aes256Gcm::new_from_slice(&key).unwrap();
    let nonce = [1u8; 12];
    let sealed = gcm.encrypt(&nonce.into(), plain.as_slice()).unwrap();
    let mut sealed_full = b"v11".to_vec();
    sealed_full.extend_from_slice(&nonce);
    sealed_full.extend_from_slice(&sealed);

    let got = decrypt_cookie_bytes(&sealed_full, &key, &[]).unwrap();
    assert_eq!(&got, plain);
}

#[test]
fn test_decrypt_cookie_bytes_refuses_wrong_key() {
    let mut key = [0u8; 32];
    let mut other = [0u8; 32];
    for (i, k) in key.iter_mut().enumerate() {
        *k = i as u8;
    }
    for (i, o) in other.iter_mut().enumerate() {
        *o = (i + 1) as u8;
    }

    let gcm = Aes256Gcm::new_from_slice(&key).unwrap();
    let nonce = [1u8; 12];
    let sealed = gcm.encrypt(&nonce.into(), b"secret".as_slice()).unwrap();
    let mut sealed_full = b"v11".to_vec();
    sealed_full.extend_from_slice(&nonce);
    sealed_full.extend_from_slice(&sealed);

    let got = decrypt_cookie_bytes(&sealed_full, &other, &[]);
    assert!(
        got.is_none(),
        "decrypt_cookie_bytes should return None for wrong key"
    );
}

#[test]
fn test_strip_domain_prefix_removes_host_binding() {
    let host = ".google.com";
    let mut hasher = Sha256::new();
    hasher.update(host.as_bytes());
    let sum = hasher.finalize();
    let value = b"the value";

    let input = [&sum[..], value].concat();
    let got = strip_domain_prefix(&input, host);
    assert_eq!(&got, value);
}

#[test]
fn test_strip_domain_prefix_keeps_value_without_binding() {
    let value = b"a value from an older browser";
    let got = strip_domain_prefix(value, ".google.com");
    assert_eq!(&got, value);
}

#[test]
fn test_pbkdf2_key() {
    let key1 = pbkdf2_key("password", 32);
    let key2 = pbkdf2_key("password", 32);
    assert_eq!(key1, key2);
    assert_eq!(key1.len(), 32);

    let key16 = pbkdf2_key("password", 16);
    assert_eq!(key16.len(), 16);
}

#[test]
fn test_browser_from_db_path() {
    let tests = [
        (
            "/home/u/.config/google-chrome/Default/Network/Cookies",
            "chrome",
        ),
        (
            "/home/u/.config/BraveSoftware/Brave-Browser/Default/Cookies",
            "brave",
        ),
        (
            "/home/u/AppData/Local/Microsoft/Edge/User Data/Default/Cookies",
            "edge",
        ),
        ("/home/u/.config/chromium/Default/Cookies", "chromium"),
        ("/home/u/.config/vivaldi/Default/Cookies", "vivaldi"),
    ];
    for (path, want) in tests.iter() {
        let got = browser_from_db_path(path);
        assert_eq!(
            got, *want,
            "browser_from_db_path({}) = {:?}, want {:?}",
            path, got, want
        );
    }
}

#[test]
fn test_normalize_cookie_header_input() {
    let tests = [
        (
            "JSON array of cookie objects",
            r#"[{"name":"hatch_sess","value":"abc==","domain":".muse.ai","path":"/"},{"name":"hatch_gw","value":"gw1"}]"#,
            "hatch_sess=abc==; hatch_gw=gw1",
            false,
        ),
        (
            "cookies object export",
            r#"{"cookies":[{"name":"hatch_sess","value":"abc=="},{"name":"hatch_gw","value":"gw1"}]}"#,
            "hatch_sess=abc==; hatch_gw=gw1",
            false,
        ),
        (
            "ordinary header preserved",
            "hatch_sess=abc==; hatch_gw=gw1",
            "hatch_sess=abc==; hatch_gw=gw1",
            false,
        ),
        (
            "bearer prefix stripped",
            "Bearer hatch_sess=abc==",
            "hatch_sess=abc==",
            false,
        ),
        (
            "cookie label stripped",
            "Cookie: hatch_sess=abc==",
            "hatch_sess=abc==",
            false,
        ),
        ("empty array normalizes to empty header", "[]", "", false),
        (
            "empty cookies object normalizes to empty header",
            r#"{"cookies":[]}"#,
            "",
            false,
        ),
        ("empty input stays empty", "", "", false),
        (
            "malformed JSON",
            r##"[{"name":"hatch_sess","value":"#"##,
            "",
            true,
        ),
        (
            "cookies field not an array",
            r#"{"cookies":"not an array"}"#,
            "",
            true,
        ),
        (
            "cookie entry missing value",
            r#"{"cookies":[{"name":"hatch_sess"}]}"#,
            "",
            true,
        ),
        (
            "cookie entry missing name",
            r#"[{"value":"abc"}]"#,
            "",
            true,
        ),
        ("non-object entry", r#"["hatch_sess=abc"]"#, "", true),
    ];

    for (name, raw, want, want_err) in tests.iter() {
        let got = normalize_cookie_header_input(raw);
        let got_err = got.is_err();
        assert_eq!(
            got_err, *want_err,
            "NormalizeCookieHeaderInput({}) error = {:?}, wantErr {}",
            name, got, want_err
        );
        if !got_err {
            assert_eq!(
                got.as_ref().unwrap(),
                *want,
                "NormalizeCookieHeaderInput({}) = {:?}, want {:?}",
                name,
                got,
                want
            );
        }
    }
}

#[test]
fn test_build_google_header() {
    let cookies = vec![
        Cookie {
            host: ".google.com".to_string(),
            name: "NID".to_string(),
            value: "nid-value".to_string(),
            expires_at: 0,
        },
        Cookie {
            host: ".google.com".to_string(),
            name: "__Secure-1PSIDTS".to_string(),
            value: "ts-value".to_string(),
            expires_at: 0,
        },
        Cookie {
            host: ".google.com".to_string(),
            name: "__Secure-1PSID".to_string(),
            value: "psid-value".to_string(),
            expires_at: 0,
        },
        Cookie {
            host: ".google.com".to_string(),
            name: "SID".to_string(),
            value: "sid-value".to_string(),
            expires_at: 0,
        },
        Cookie {
            host: ".google.com".to_string(),
            name: "COMPASS".to_string(),
            value: "compass-value".to_string(),
            expires_at: 0,
        },
    ];
    let got = build_google_header(&cookies);
    let want = "SID=sid-value; __Secure-1PSID=psid-value; __Secure-1PSIDTS=ts-value; NID=nid-value";
    assert_eq!(
        got, want,
        "build_google_header() = {:?}, want {:?}",
        got, want
    );
}

#[test]
fn test_build_google_header_prefers_wide_host() {
    let cookies = vec![
        Cookie {
            host: ".google.com".to_string(),
            name: "SID".to_string(),
            value: "the-wide-one".to_string(),
            expires_at: 0,
        },
        Cookie {
            host: "accounts.google.com".to_string(),
            name: "SID".to_string(),
            value: "the-narrow-one".to_string(),
            expires_at: 0,
        },
    ];
    let got = build_google_header(&cookies);
    assert!(
        got.contains("SID=the-wide-one"),
        "build_google_header() = {:?}, want the wide host cookie",
        got
    );
}

#[test]
fn test_build_google_header_skips_empty() {
    let got = build_google_header(&[
        Cookie {
            host: ".google.com".to_string(),
            name: "SID".to_string(),
            value: "".to_string(),
            expires_at: 0,
        },
        Cookie {
            host: ".google.com".to_string(),
            name: "NID".to_string(),
            value: "nid-value".to_string(),
            expires_at: 0,
        },
    ]);
    assert!(
        !got.contains("SID="),
        "build_google_header() = {:?}, want no empty cookie",
        got
    );
    assert_eq!(got, "NID=nid-value");
}
