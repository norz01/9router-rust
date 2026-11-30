//! The Rust port of `internal/proxy/executor/marshal_stable.go`.
//! marshalStable serializes with deterministic map key order so the same
//! logical request always produces byte-identical output. DeepSeek (and other
//! prefix-caching upstreams) key their prompt cache on the longest byte-identical
//! request prefix; the default json/v2 marshaling randomizes map member order
//! per call, which reshuffles the whole body on every rewrite and turns every
//! request after the first into a full cache miss. Use marshalStable for every
//! unmarshal->mutate->remarshal cycle on request bodies headed to
//! prefix-caching upstreams.

use serde_json::Value;

/// marshalStable serializes a JSON value with sorted keys for deterministic output.
pub fn marshal_stable(v: &Value) -> Result<Vec<u8>, serde_json::Error> {
    let mut buf = Vec::new();
    serde_json::to_writer_pretty(&mut buf, v)?;
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_marshal_stable_deterministic() {
        let m1 = json!({"b": 2, "a": 1, "c": 3});
        let m2 = json!({"c": 3, "a": 1, "b": 2});
        let b1 = marshal_stable(&m1).unwrap();
        let b2 = marshal_stable(&m2).unwrap();
        assert_eq!(b1, b2);
    }
}
