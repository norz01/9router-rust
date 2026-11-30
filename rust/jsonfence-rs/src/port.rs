//! The Rust port of `internal/jsonfence`.
//!
//! Unwraps a ```json code fence from a model answer when the client asked for
//! machine-readable JSON.
//!
//! Two conditions guard the strip, and both are load-bearing:
//!
//!   - The request must have asked for JSON. A text request keeps the fence the
//!     model produced: stripping it there would corrupt prose that opens with a
//!     code fence.
//!   - The fenced contents must parse as JSON. A body whose contents do not
//!     parse is left exactly as the model wrote it, so a prose answer that
//!     happens to start with a fence survives verbatim.
//!
//! An unclosed fence is left alone for the same reason: what follows it is a
//! half-open JSON string the client could not parse either way.

use serde_json::Value;

/// Records whether the client asked for a JSON answer.
///
/// The Go port stores this flag in a `context.Context`; Rust threads a small
/// wrapper type instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct JsonRequested(pub bool);

/// Returns a `JsonRequested` set to true.
pub fn with() -> JsonRequested {
    JsonRequested(true)
}

/// Reports whether the client asked for a JSON answer.
pub fn requested(ctx: Option<JsonRequested>) -> bool {
    ctx.is_some_and(|c| c.0)
}

/// `last_backtick_run` returns the start index and length of the last run of
/// backticks in `s` that is at least `min_len` long, or (-1, 0) when there is
/// none.
///
/// A closing delimiter must be at least as long as the opening one: a block
/// opened with four backticks is closed by four, and a three-backtick run
/// inside it is content, not the end of the block.
fn last_backtick_run(s: &str, min_len: usize) -> (isize, usize) {
    let mut end: isize = -1;
    let mut length: usize = 0;
    let mut i = 0;
    while i < s.len() {
        if s.as_bytes()[i] != b'`' {
            i += 1;
            continue;
        }
        let start = i;
        while i < s.len() && s.as_bytes()[i] == b'`' {
            i += 1;
        }
        let run = i - start;
        if run >= min_len {
            end = start as isize;
            length = run;
        }
    }
    (end, length)
}

/// `strip` removes a ```json / ``` code fence wrapping an otherwise valid JSON
/// document. Anything that is not a fenced JSON document is returned unchanged.
pub fn strip(body: &[u8]) -> Vec<u8> {
    if body.is_empty() {
        return body.to_vec();
    }
    let s = String::from_utf8_lossy(body).trim().to_string();
    if s.is_empty() {
        return body.to_vec();
    }
    let mut fence_len = 0;
    for ch in s.chars() {
        if ch == '`' {
            fence_len += 1;
        } else {
            break;
        }
    }
    if fence_len < 3 {
        // Not a fence at all. A mid-text fence is left as the model wrote it:
        // unwrapping it would drop the prose around it.
        return body.to_vec();
    }
    // The opening line is the fence plus an optional language tag.
    let rest = match s[fence_len..].find('\n') {
        Some(i) => &s[fence_len + i + 1..],
        None => return body.to_vec(),
    };
    // The closing fence is the last ``` in the remainder. Anything after it
    // other than whitespace means the answer is not a fenced document — a
    // fenced block followed by prose — so the whole body is left as written:
    // unwrapping it would drop that prose.
    let tail = rest.trim_end_matches(['\r', '\n', ' ', '\t']);
    let (end, close_len) = last_backtick_run(tail, fence_len);
    if end < 0 {
        // Unclosed fence: the client would receive a half-open JSON string
        // either way, so the answer is left exactly as produced.
        return body.to_vec();
    }
    if !tail[(end as usize + close_len)..].trim().is_empty() {
        return body.to_vec();
    }
    let inner = rest[..end as usize].trim();
    if inner.is_empty() {
        return body.to_vec();
    }
    if serde_json::from_slice::<Value>(inner.as_bytes()).is_err() {
        return body.to_vec();
    }
    inner.as_bytes().to_vec()
}

/// `apply` unwraps a fenced body when the request asked for JSON, and is a no-op
/// for every request that did not.
pub fn apply(json_requested: bool, body: &[u8]) -> Vec<u8> {
    if !json_requested || body.is_empty() {
        return body.to_vec();
    }
    strip(body)
}

/// `apply_contents` unwraps fenced text inside a chat completion's message
/// contents, in addition to the whole body.
///
/// The whole-body case is the exception: a provider that returns the fenced
/// document as the entire response. The common case is a model that wraps its
/// answer in a fence while the envelope stays well-formed, so a client that
/// asked for JSON receives `{"city":...}` in `content` rather than a fenced
/// block it has to unwrap itself.
///
/// Only a content whose fenced text parses as JSON is unwrapped; anything else
/// is left exactly as the model wrote it. A body that is not a chat completion
/// is returned unchanged.
pub fn apply_contents(json_requested: bool, body: &[u8]) -> Vec<u8> {
    if !json_requested || body.is_empty() {
        return body.to_vec();
    }
    let body = strip(body);
    let mut probe: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return body,
    };
    let choices = match probe.get("choices").and_then(|c| c.as_array()) {
        Some(c) if !c.is_empty() => c,
        _ => return body,
    };
    let mut changed = false;
    let mut new_choices = Vec::with_capacity(choices.len());
    for choice in choices {
        let mut new_choice = choice.clone();
        if let Some(message) = choice.get("message").and_then(|m| m.as_object()) {
            let mut new_message = message.clone();
            if let Some(content) = message.get("content").and_then(|c| c.as_str()) {
                if !content.is_empty() {
                    let stripped = strip(content.as_bytes());
                    let stripped_str = String::from_utf8_lossy(&stripped).to_string();
                    if stripped_str != content {
                        new_message.insert("content".to_string(), Value::String(stripped_str));
                        changed = true;
                    }
                }
            }
            if let Some(obj) = new_choice.as_object_mut() {
                obj.insert(
                    "message".to_string(),
                    Value::Object(new_message.into_iter().collect()),
                );
            }
        }
        new_choices.push(new_choice);
    }
    if !changed {
        return body;
    }
    // Write the rewritten contents back into the untouched top-level map.
    if let Some(obj) = probe.as_object_mut() {
        obj.insert("choices".to_string(), Value::Array(new_choices));
        return serde_json::to_vec(&probe).unwrap_or(body);
    }
    body
}

/// `wants` reports whether a request body asked for a structured answer, which is
/// the only case where stripping a code fence is safe.
///
/// `response_format` is read from the raw body rather than a typed field so an
/// unknown or future shape does not fail the request: a body carrying
/// `{"response_format":{"type":"json_schema","json_schema":{...}}}` and one
/// carrying `{"response_format":"json_object"}` are both honoured, and a
/// malformed one is simply not.
pub fn wants(body: &[u8]) -> bool {
    let probe: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return false,
    };
    let response_format = match probe.get("response_format") {
        Some(v) => v,
        None => return false,
    };
    if response_format.is_null() {
        return false;
    }
    let trimmed = match response_format.as_str() {
        Some(s) => s.trim().to_string(),
        None => match serde_json::to_string(response_format) {
            Ok(s) => s,
            Err(_) => return false,
        },
    };
    if trimmed.is_empty() || trimmed == "null" {
        return false;
    }
    // The string form: "json_object" asks for JSON, "text" (the default) does
    // not, and any other vendor string is left alone.
    if !trimmed.starts_with('{') && !trimmed.starts_with('[') {
        return trimmed.contains("json");
    }
    // Object form: parse the `type` field.
    let typed: Value = match serde_json::from_str(&trimmed) {
        Ok(v) => v,
        Err(_) => return false,
    };
    let type_field = typed.get("type").and_then(|v| v.as_str());
    type_field.is_some_and(|t| t == "json_object" || t == "json_schema")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fence(inner: &str) -> String {
        format!("```json\n{inner}\n```")
    }

    fn envelope(content: &str) -> String {
        format!(
            r#"{{"choices":[{{"message":{{"content":{content}}}}}]}}"#,
            content = serde_json::to_string(content).unwrap()
        )
    }

    #[test]
    fn test_wants() {
        let cases = vec![
            (
                "json_object object form",
                r#"{"response_format":{"type":"json_object"}}"#,
                true,
            ),
            (
                "json_schema object form",
                r#"{"response_format":{"type":"json_schema","json_schema":{}}}"#,
                true,
            ),
            ("string form", r#"{"response_format":"json_object"}"#, true),
            (
                "string form json_schema",
                r#"{"response_format":"json_schema"}"#,
                true,
            ),
            (
                "text default",
                r#"{"response_format":{"type":"text"}}"#,
                false,
            ),
            ("string text", r#"{"response_format":"text"}"#, false),
            ("absent", r#"{"messages":[]}"#, false),
            ("null", r#"{"response_format":null}"#, false),
            ("empty string", r#"{"response_format":""}"#, false),
            ("empty object", r#"{"response_format":{}}"#, false),
            (
                "malformed object",
                "{\"response_format\":{\"type\":\"",
                false,
            ),
            (
                "unknown vendor string",
                r#"{"response_format":"yaml"}"#,
                false,
            ),
        ];
        for (name, body, want) in cases {
            let got = wants(body.as_bytes());
            assert_eq!(got, want, "Wants({}) = {}, want {}", name, got, want);
        }
    }

    #[test]
    fn test_strip() {
        let cases = vec![
            (
                "fenced json object",
                "```json\n{\"city\":\"Bandung\"}\n```",
                "{\"city\":\"Bandung\"}",
            ),
            ("fenced json array", "```json\n[1,2,3]\n```", "[1,2,3]"),
            (
                "bare fence without language tag",
                "```\n{\"a\":1}\n```",
                "{\"a\":1}",
            ),
            (
                "uppercase language tag",
                "```JSON\n{\"a\":1}\n```",
                "{\"a\":1}",
            ),
            (
                "surrounding whitespace",
                "\n\n```json\n{\"a\":1}\n```\n\n",
                "{\"a\":1}",
            ),
            (
                "nested fence inside the json",
                "```json\n{\"snippet\":\"```\\ncode\\n```\"}\n```",
                "{\"snippet\":\"```\\ncode\\n```\"}",
            ),
            (
                "prose is left alone",
                "Here is the answer:\n```json\n{\"a\":1}\n```",
                "Here is the answer:\n```json\n{\"a\":1}\n```",
            ),
            (
                "unclosed fence is left alone",
                "```json\n{\"a\":1}",
                "```json\n{\"a\":1}",
            ),
            ("empty fence is left alone", "```json\n```", "```json\n```"),
            (
                "non-json fence contents are left alone",
                "```json\nnot json at all\n```",
                "```json\nnot json at all\n```",
            ),
            ("plain json is untouched", "{\"a\":1}", "{\"a\":1}"),
            (
                "fence with prose after is left alone",
                "```json\n{\"a\":1}\n```\nHope that helps",
                "```json\n{\"a\":1}\n```\nHope that helps",
            ),
            (
                "four backtick fence",
                "````json\n{\"a\":1}\n````",
                "{\"a\":1}",
            ),
            (
                "five backtick fence",
                "`````json\n{\"a\":1}\n`````",
                "{\"a\":1}",
            ),
            (
                "short closing run inside a long block is content",
                "````json\n{\"snippet\":\"```\\ncode\\n```\"}\n````",
                "{\"snippet\":\"```\\ncode\\n```\"}",
            ),
            (
                "four backtick fence with prose after is left alone",
                "````json\n{\"a\":1}\n````\nHope that helps",
                "````json\n{\"a\":1}\n````\nHope that helps",
            ),
            (
                "unclosed four backtick fence is left alone",
                "````json\n{\"a\":1}",
                "````json\n{\"a\":1}",
            ),
            (
                "two backticks is not a fence",
                "``json\n{\"a\":1}\n``",
                "``json\n{\"a\":1}\n``",
            ),
        ];
        for (name, body, want) in cases {
            let got = String::from_utf8(strip(body.as_bytes())).unwrap();
            assert_eq!(
                got, want,
                "Strip({:?}) = {:?}, want {:?} ({})",
                body, got, want, name
            );
        }
    }

    #[test]
    fn test_apply_gate() {
        let fenced = b"```json\n{\"a\":1}\n```";
        let fenced_str = String::from_utf8_lossy(fenced).to_string();
        // Without the context flag, the fence is kept.
        let got = apply(false, fenced);
        assert_eq!(
            String::from_utf8(got).unwrap(),
            fenced_str,
            "Apply without the context flag stripped the fence"
        );
        // With the context flag, the fence is unwrapped.
        let got = apply(true, fenced);
        assert_eq!(
            String::from_utf8(got).unwrap(),
            "{\"a\":1}",
            "Apply with the context flag did not unwrap"
        );
        // Empty body.
        let got = apply(true, b"");
        assert!(got.is_empty(), "Apply on an empty body should be empty");
        // Non-JSON-requested context keeps the fence.
        let got = apply(false, fenced);
        assert_eq!(
            String::from_utf8(got).unwrap(),
            fenced_str,
            "Apply on a non-JSON-requested context stripped the fence"
        );
    }

    #[test]
    fn test_apply_contents() {
        let ctx = true;

        // unwraps a fence inside message.content
        let body = envelope(&fence("{\"city\":\"Bandung\"}"));
        let got = String::from_utf8(apply_contents(ctx, body.as_bytes())).unwrap();
        let want = envelope("{\"city\":\"Bandung\"}");
        assert_eq!(got, want, "ApplyContents did not unwrap fence in content");

        // leaves prose content alone
        let body = envelope(&format!("Here is the answer:\n{}", fence("{\"a\":1}")));
        let got = String::from_utf8(apply_contents(ctx, body.as_bytes())).unwrap();
        assert_eq!(got, body, "ApplyContents rewrote prose content");

        // leaves a non-JSON fence inside content alone
        let body = envelope(&fence("not json"));
        let got = String::from_utf8(apply_contents(ctx, body.as_bytes())).unwrap();
        assert_eq!(got, body, "ApplyContents rewrote a non-JSON fence");

        // leaves plain content alone
        let body = envelope("{\"a\":1}");
        let got = String::from_utf8(apply_contents(ctx, body.as_bytes())).unwrap();
        assert_eq!(got, body, "ApplyContents rewrote plain content");

        // leaves a non-chat body alone
        let body = format!(
            r#"{{"result":{}}}"#,
            serde_json::to_string(&fence("{\"a\":1}")).unwrap()
        );
        let got = String::from_utf8(apply_contents(ctx, body.as_bytes())).unwrap();
        assert_eq!(got, body, "ApplyContents rewrote a non-chat body");

        // unwraps every choice
        let body = format!(
            r#"{{"choices":[{{"message":{{"content":{content1}}}}},{{"message":{{"content":{content2}}}}}]}}"#,
            content1 = serde_json::to_string(&fence("{\"a\":1}")).unwrap(),
            content2 = serde_json::to_string(&fence("{\"b\":2}")).unwrap(),
        );
        let got = String::from_utf8(apply_contents(ctx, body.as_bytes())).unwrap();
        let want = r#"{"choices":[{"message":{"content":"{\"a\":1}"}},{"message":{"content":"{\"b\":2}"}}]}"#;
        assert_eq!(got, want, "ApplyContents did not unwrap every choice");

        // unwraps a whole-body fence too
        let got = String::from_utf8(apply_contents(ctx, fence("{\"a\":1}").as_bytes())).unwrap();
        assert_eq!(got, "{\"a\":1}", "ApplyContents did not unwrap whole body");

        // no-op without the context flag
        let body = envelope(&fence("{\"a\":1}"));
        let got = String::from_utf8(apply_contents(false, body.as_bytes())).unwrap();
        assert_eq!(got, body, "ApplyContents rewrote without the context flag");

        // preserves the rest of the envelope
        let body = format!(
            r#"{{"id":"x","usage":{{"total_tokens":12}},"choices":[{{"message":{{"content":{content}}},"finish_reason":"stop"}}]}}"#,
            content = serde_json::to_string(&fence("{\"a\":1}")).unwrap(),
        );
        let got = String::from_utf8(apply_contents(ctx, body.as_bytes())).unwrap();
        for want in [
            r#""id":"x""#,
            r#""total_tokens":12"#,
            r#""finish_reason":"stop""#,
            r#""content":"{\"a\":1}""#,
        ] {
            assert!(got.contains(want), "ApplyContents lost {}: {}", want, got);
        }
    }

    #[test]
    fn test_strip_does_not_mutate_input() {
        let body = b"```json\n{\"a\":1}\n```";
        let before = String::from_utf8_lossy(body).to_string();
        strip(body);
        let after = String::from_utf8_lossy(body).to_string();
        assert_eq!(after, before, "Strip mutated its input");
    }
}
