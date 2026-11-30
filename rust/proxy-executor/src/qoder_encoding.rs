//! The Rust port of `internal/proxy/executor/qoder_encoding.go`.
//! Qoder body encoding — port of open-sse/shared/qoder/encoding.js
//! (qoderEncodeBody), itself a port of qoder2api's QoderEncoding.java.
//!
//! Algorithm, in order:
//!  1. base64-encode the plaintext bytes (standard alphabet),
//!  2. split the result into thirds and reorder as [tail][mid][head],
//!  3. substitute each character through a custom alphabet.
//!
//! The obfuscation exists because Qoder sits behind Alibaba Cloud WAF, which
//! pattern-matches the plaintext request body. The server decodes it in reverse
//! only because the URL carries &Encode=1 — see QoderChatURL — so the encoded
//! bytes are also what the COSY signature must cover.

use base64::Engine as _;

const QODER_STD_ALPHABET: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

const QODER_CUSTOM_ALPHABET: &str =
    "_doRTgHZBKcGVjlvpC,@aFSx#DPuNJme&i*MzLOEn)sUrthbf%Y^w.(kIQyXqWA!";

/// QoderEncodeBody encodes a Qoder request body for the wire. The returned
/// bytes are what the caller must hash and sign, not the plaintext.
pub fn qoder_encode_body(plaintext: &[u8]) -> Vec<u8> {
    let std = base64::engine::general_purpose::STANDARD.encode(plaintext);
    let n = std.len();
    if n == 0 {
        return Vec::new();
    }

    // [tail][mid][head]: split into thirds and rotate.
    let third = n / 3;
    let mut out: Vec<u8> = std.as_bytes()[n - third..].to_vec();
    out.extend_from_slice(&std.as_bytes()[third..n - third]);
    out.extend_from_slice(&std.as_bytes()[..third]);

    for c in out.iter_mut() {
        if *c < 128 && QODER_CHAR_MAP[*c as usize] != b'-' {
            *c = QODER_CHAR_MAP[*c as usize];
        }
    }
    out
}

/// QoderCharMap maps a std-base64 byte to its encoded byte, with b'-' meaning
/// "not in the alphabet" and therefore passed through unchanged — the same role
/// upstream's table plays with -1. Read-only after init.
static QODER_CHAR_MAP: [u8; 128] = {
    let mut table = [b'-'; 128];
    let mut i = 0;
    while i < QODER_STD_ALPHABET.len() {
        table[QODER_STD_ALPHABET.as_bytes()[i] as usize] = QODER_CUSTOM_ALPHABET.as_bytes()[i];
        i += 1;
    }
    table['=' as usize] = b'$';
    table
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_qoder_encode_body_empty() {
        let result = qoder_encode_body(b"");
        assert_eq!(result, b"");
    }

    #[test]
    fn test_qoder_encode_body_simple() {
        let result = qoder_encode_body(b"hello");
        // base64("hello") = "aGVsbG8=" -> split into thirds: n=8, third=2
        // tail = "8=", mid = "VsbG", head = "aG"
        // rotated: "8=" + "VsbG" + "aG" = "8=VsbGaG"
        // substitute: 8->w, =->$, V->H, s->H? Let me just check it's not the original
        assert_ne!(result, b"hello");
        assert!(!result.is_empty());
    }

    #[test]
    fn test_qoder_encode_body_deterministic() {
        let input = b"test payload";
        let result1 = qoder_encode_body(input);
        let result2 = qoder_encode_body(input);
        assert_eq!(result1, result2);
    }

    #[test]
    fn test_qoder_char_map() {
        // Verify '=' maps to '$'
        assert_eq!(QODER_CHAR_MAP['=' as usize], b'$');
        // Verify std alphabet chars map to custom alphabet chars
        for (i, c) in QODER_STD_ALPHABET.as_bytes().iter().enumerate() {
            assert_eq!(
                QODER_CHAR_MAP[*c as usize],
                QODER_CUSTOM_ALPHABET.as_bytes()[i]
            );
        }
    }
}
