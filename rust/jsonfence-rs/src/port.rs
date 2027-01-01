//! The Rust port of `internal/jsonfence/`: `strip`, `wants`, `apply` and
//! `apply_contents`.
//!
//! Mirrors the Go package `internal/jsonfence/`:
//!   - `strip(body)` removes a ```json / ``` code fence wrapping a valid JSON
//!     document; anything else comes back unchanged. The opening backtick run
//!     is measured, not assumed to be three.
//!   - `wants(body)` reads `response_format` from a raw request body.
//!   - `apply(requested, body)` strips when the request asked for JSON.
//!   - `apply_contents(requested, body)` additionally unwraps fenced text
//!     inside chat-completion `content` fields, preserving the rest of the
//!     envelope.
//!
//! The Go functions take `[]byte` and return `[]byte`; here they take
//! `&[u8]` and return `Cow<[u8]>`, so an unchanged body is not copied — the
//! same zero-copy behavior as Go returning the original slice. None of them
//! mutate their input.
//!
//! The Go context flag (`With`/`Requested`) becomes a `requested: bool`
//! parameter: Go's `context.Context` has no direct Rust equivalent, and the
//! flag is the only part of the context these functions inspect.

use std::borrow::Cow;

use serde::Deserialize;
use serde_json::Map;
use serde_json::Value;

/// ASCII whitespace, as Go's `strings.TrimSpace` trims for the ASCII bodies
/// this stripper sees.
fn is_ws(b: u8) -> bool {
    matches!(b, b'\t' | b'\n' | b'\x0b' | b'\x0c' | b'\r' | b' ')
}

fn trim_space(s: &[u8]) -> &[u8] {
    let mut s = s;
    while !s.is_empty() && is_ws(s[0]) {
        s = &s[1..];
    }
    while !s.is_empty() && is_ws(s[s.len() - 1]) {
        s = &s[..s.len() - 1];
    }
    s
}

/// The last backtick run in `s` whose length is at least `min_len`, mirroring
/// Go's `lastBacktickRun`.
fn last_backtick_run(s: &[u8], min_len: usize) -> Option<(usize, usize)> {
    let mut found: Option<(usize, usize)> = None;
    let mut i = 0;
    while i < s.len() {
        if s[i] != b'`' {
            i += 1;
            continue;
        }
        let start = i;
        while i < s.len() && s[i] == b'`' {
            i += 1;
        }
        let run = i - start;
        if run >= min_len {
            found = Some((start, run));
        }
    }
    found
}

/// Strip removes a code fence wrapping an otherwise valid JSON document.
pub fn strip(body: &[u8]) -> Cow<'_, [u8]> {
    if body.is_empty() {
        return Cow::Borrowed(body);
    }

    let s = trim_space(body);

    // The opening run of backticks, measured rather than assumed to be three.
    let mut fence_len = 0;
    while fence_len < s.len() && s[fence_len] == b'`' {
        fence_len += 1;
    }
    if fence_len < 3 {
        // Not a fence at all.
        return Cow::Borrowed(body);
    }

    // The opening line is the fence plus an optional language tag.
    let rest = match s[fence_len..].iter().position(|&b| b == b'\n') {
        Some(i) => &s[fence_len + i + 1..],
        None => return Cow::Borrowed(body),
    };

    // The closing fence is the last run of at least `fence_len` backticks.
    let mut tail = rest;
    while !tail.is_empty() && is_ws(tail[tail.len() - 1]) {
        tail = &tail[..tail.len() - 1];
    }
    let Some((end, close_len)) = last_backtick_run(tail, fence_len) else {
        // Unclosed fence: leave the answer exactly as produced.
        return Cow::Borrowed(body);
    };
    if !trim_space(&tail[end + close_len..]).is_empty() {
        // A fenced block followed by prose: unwrapping would drop the prose.
        return Cow::Borrowed(body);
    }

    let inner = trim_space(&rest[..end]);
    if inner.is_empty() {
        return Cow::Borrowed(body);
    }
    if serde_json::from_slice::<Value>(inner).is_err() {
        return Cow::Borrowed(body);
    }
    Cow::Owned(inner.to_vec())
}

/// Wants reports whether a request body asked for a structured answer.
pub fn wants(body: &[u8]) -> bool {
    let value: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return false,
    };
    let Some(fmt) = value.get("response_format") else {
        return false;
    };
    match fmt {
        Value::Null => false,
        Value::String(s) => !s.is_empty() && s.contains("json"),
        Value::Object(_) => matches!(
            fmt.get("type").and_then(Value::as_str),
            Some("json_object") | Some("json_schema")
        ),
        _ => serde_json::to_string(fmt)
            .map(|raw| raw.contains("json"))
            .unwrap_or(false),
    }
}

/// Apply unwraps a fenced body when the request asked for JSON.
pub fn apply(requested: bool, body: &[u8]) -> Cow<'_, [u8]> {
    if !requested || body.is_empty() {
        return Cow::Borrowed(body);
    }
    Cow::Owned(strip(body).into_owned())
}

/// ApplyContents unwraps fenced text inside chat-completion message contents,
// preserving the rest of the envelope.
pub fn apply_contents(requested: bool, body: &[u8]) -> Cow<'_, [u8]> {
    if !requested || body.is_empty() {
        return Cow::Borrowed(body);
    }
    let body = strip(body).into_owned();

    #[derive(Deserialize)]
    struct Probe {
        choices: Vec<ProbeChoice>,
    }
    #[derive(Deserialize)]
    struct ProbeChoice {
        message: Option<ProbeMessage>,
    }
    #[derive(Deserialize)]
    struct ProbeMessage {
        content: Option<Value>,
    }

    let probe: Probe = match serde_json::from_slice(&body) {
        Ok(p) => p,
        Err(_) => return Cow::Owned(body),
    };
    if probe.choices.is_empty() {
        return Cow::Owned(body);
    }

    let mut top: Map<String, Value> = match serde_json::from_slice(&body) {
        Ok(Value::Object(m)) => m,
        _ => return Cow::Owned(body),
    };
    let Some(choices_text) = top
        .get("choices")
        .map(serde_json::to_string)
        .and_then(|result| result.ok())
    else {
        return Cow::Owned(body);
    };
    let Ok(mut choices_raw) = serde_json::from_str::<Vec<Value>>(&choices_text) else {
        return Cow::Owned(body);
    };
    if choices_raw.len() != probe.choices.len() {
        return Cow::Owned(body);
    }

    let mut changed = false;
    for (i, pc) in probe.choices.iter().enumerate() {
        let Some(msg) = &pc.message else {
            continue;
        };
        let Some(Value::String(text)) = msg.content.as_ref() else {
            continue;
        };
        let stripped = strip(text.as_bytes());
        let decoded: Cow<str> = match &stripped {
            Cow::Borrowed(b) => match std::str::from_utf8(b) {
                Ok(s) => Cow::Borrowed(s),
                Err(_) => Cow::Borrowed(text.as_str()),
            },
            Cow::Owned(b) => String::from_utf8_lossy(b),
        };
        if decoded.as_ref() == text.as_str() {
            continue;
        }
        let Some(choice) = choices_raw.get_mut(i) else {
            continue;
        };
        let Some(choice_map) = choice.as_object_mut() else {
            continue;
        };
        if choice_map.get("message").is_none() {
            continue;
        }
        let mut message = Map::new();
        message.insert("content".to_string(), Value::String(decoded.into_owned()));
        choice_map.insert("message".to_string(), Value::Object(message));
        changed = true;
    }

    if !changed {
        return Cow::Owned(body);
    }

    let new_choices = serde_json::to_string(&choices_raw).expect("choices serialize");
    let Ok(new_choices_value) = serde_json::from_str::<Value>(&new_choices) else {
        return Cow::Owned(body);
    };
    top.insert("choices".to_string(), new_choices_value);

    match serde_json::to_vec(&top) {
        Ok(out) => Cow::Owned(out),
        Err(_) => Cow::Owned(body),
    }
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

    fn lossy(cow: Cow<'_, [u8]>) -> String {
        String::from_utf8_lossy(&cow).into_owned()
    }

    #[test]
    fn wants_matches_go_table() {
        let cases = [
            (r#"{"response_format":{"type":"json_object"}}"#, true),
            (
                r#"{"response_format":{"type":"json_schema","json_schema":{}}}"#,
                true,
            ),
            (r#"{"response_format":"json_object"}"#, true),
            (r#"{"response_format":"json_schema"}"#, true),
            (r#"{"response_format":{"type":"text"}}"#, false),
            (r#"{"response_format":"text"}"#, false),
            (r#"{"messages":[]}"#, false),
            (r#"{"response_format":null}"#, false),
            (r#"{"response_format":""}"#, false),
            (r#"{"response_format":{}}"#, false),
            (r#"{"response_format":"yaml"}"#, false),
        ];
        for (body, want) in cases {
            assert_eq!(
                wants(body.as_bytes()),
                want,
                "Wants({body}) = {}, want {}",
                wants(body.as_bytes()),
                want
            );
        }
        // A malformed body is simply not a JSON answer.
        assert!(!wants(br#"{"response_format":{"type":"}"#));
    }

    #[test]
    fn strip_matches_go_table() {
        let cases = [
            (
                "```json\n{\"city\":\"Bandung\"}\n```",
                r#"{"city":"Bandung"}"#,
            ),
            ("```json\n[1,2,3]\n```", "[1,2,3]"),
            ("```\n{\"a\":1}\n```", r#"{"a":1}"#),
            ("```JSON\n{\"a\":1}\n```", r#"{"a":1}"#),
            ("\n\n```json\n{\"a\":1}\n```\n\n", r#"{"a":1}"#),
            // A fence whose JSON content itself contains a fence.
            (
                "```json\n{\"snippet\":\"```\\ncode\\n```\"}\n```",
                r#"{"snippet":"```\ncode\n```"}"#,
            ),
            (
                "Here is the answer:\n```json\n{\"a\":1}\n```",
                "Here is the answer:\n```json\n{\"a\":1}\n```",
            ),
            ("```json\n{\"a\":1}", "```json\n{\"a\":1}"),
            ("```json\n```", "```json\n```"),
            (
                "```json\nnot json at all\n```",
                "```json\nnot json at all\n```",
            ),
            (r#"{"a":1}"#, r#"{"a":1}"#),
            (
                "```json\n{\"a\":1}\n```\nHope that helps",
                "```json\n{\"a\":1}\n```\nHope that helps",
            ),
            ("````json\n{\"a\":1}\n````", r#"{"a":1}"#),
            ("`````json\n{\"a\":1}\n`````", r#"{"a":1}"#),
            (
                "````json\n{\"snippet\":\"```\\ncode\\n```\"}\n````",
                r#"{"snippet":"```\ncode\n```"}"#,
            ),
            (
                "````json\n{\"a\":1}\n````\nHope that helps",
                "````json\n{\"a\":1}\n````\nHope that helps",
            ),
            ("``json\n{\"a\":1}\n``", "``json\n{\"a\":1}\n``"),
        ];
        for (body, want) in cases {
            let got = lossy(strip(body.as_bytes()));
            assert_eq!(got, want, "Strip({body:?}) = {got:?}, want {want:?}");
        }
    }

    #[test]
    fn apply_gate() {
        let fenced = b"```json\n{\"a\":1}\n```";
        assert_eq!(lossy(apply(false, fenced)), String::from_utf8_lossy(fenced));
        assert_eq!(lossy(apply(true, fenced)), r#"{"a":1}"#);
        assert!(apply(true, b"").into_owned().is_empty());
        assert_eq!(lossy(apply(false, fenced)), String::from_utf8_lossy(fenced));
    }

    #[test]
    fn apply_contents_matches_go_table() {
        let requested = true;

        // unwraps a fence inside message.content
        let body = envelope(&fence(r#"{"city":"Bandung"}"#));
        let got = lossy(apply_contents(requested, body.as_bytes()));
        assert_eq!(got, envelope(r#"{"city":"Bandung"}"#));

        // leaves prose content alone
        let body = envelope(&format!("Here is the answer:\n{}", fence(r#"{"a":1}"#)));
        assert_eq!(lossy(apply_contents(requested, body.as_bytes())), body);

        // leaves a non-JSON fence inside content alone
        let body = envelope(&fence("not json"));
        assert_eq!(lossy(apply_contents(requested, body.as_bytes())), body);

        // leaves plain content alone
        let body = envelope(r#"{"a":1}"#);
        assert_eq!(lossy(apply_contents(requested, body.as_bytes())), body);

        // leaves a non-chat body alone
        let body = format!(
            r#"{{"result":{}"#,
            serde_json::to_string(&fence(r#"{"a":1}"#)).unwrap()
        ) + "}";
        assert_eq!(lossy(apply_contents(requested, body.as_bytes())), body);

        // unwraps every choice
        let body = format!(
            r#"{{"choices":[{{"message":{{"content":{a}}}}},{{"message":{{"content":{b}}}}}]}}"#,
            a = serde_json::to_string(&fence(r#"{"a":1}"#)).unwrap(),
            b = serde_json::to_string(&fence(r#"{"b":2}"#)).unwrap(),
        );
        let got = lossy(apply_contents(requested, body.as_bytes()));
        assert_eq!(
            got,
            r#"{"choices":[{"message":{"content":"{\"a\":1}"}},{"message":{"content":"{\"b\":2}"}}]}"#
        );

        // unwraps a whole-body fence too
        let got = lossy(apply_contents(requested, fence(r#"{"a":1}"#).as_bytes()));
        assert_eq!(got, r#"{"a":1}"#);

        // no-op without the context flag
        let body = envelope(&fence(r#"{"a":1}"#));
        assert_eq!(lossy(apply_contents(false, body.as_bytes())), body);

        // preserves the rest of the envelope
        let body = format!(
            r#"{{"id":"x","usage":{{"total_tokens":12}},"choices":[{{"message":{{"content":{content}}},"finish_reason":"stop"}}]}}"#,
            content = serde_json::to_string(&fence(r#"{"a":1}"#)).unwrap()
        );
        let got = lossy(apply_contents(requested, body.as_bytes()));
        for want in [
            r#""id":"x""#,
            r#""total_tokens":12"#,
            r#""finish_reason":"stop""#,
            r#""content":"{\"a\":1}""#,
        ] {
            assert!(got.contains(want), "ApplyContents() lost {want}: {got}");
        }
    }
}
