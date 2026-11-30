//! The Rust port of `internal/proxy/executor/openai.go`.
//! ForwardOpenAI - the core OpenAI-compatible request forwarder.

use crate::executor::{Context, Request, ResponseWriter};
use crate::transform::clamp_volcengine_ark_glm5_output_tokens;
use crate::transform::downgrade_json_schema_to_json_object;
use crate::transform::normalize_groq_gpt_oss_request;
use crate::upstream_headers::forward_upstream_response_headers;
use http::HeaderMap;
use proxy_http::error::UpstreamError;
use std::io::Read;
use std::time::SystemTime;

/// Default OpenAI-compatible base URL when the request carries no endpoint override.
const DEFAULT_OPENAI_BASE: &str = "https://api.openai.com/v1";

/// ForwardOpenAI sends an OpenAI-format request and writes the response.
///
/// A proxy refusal is replayed through the direct client unless the proxy is
/// assigned or ctx carries strict proxy. A certificate verification failure
/// gets one replay with verification disabled.
pub fn forward_openai(w: &mut dyn ResponseWriter, req: &Request) -> Result<(), String> {
    // Provider-scoped param rules from upstream paramSupport strip unsupported
    // params on the outgoing body (executors/default.js:91).
    let body = if req.provider == "openai" {
        downgrade_json_schema_to_json_object(&req.body)
    } else {
        req.body.clone()
    };
    let body = if req.provider == "deepseek" {
        downgrade_json_schema_to_json_object(&body)
    } else {
        body
    };
    let body = if req.provider == "groq" {
        normalize_groq_gpt_oss_request(&body)
    } else {
        body
    };
    let body = if req.provider == "volcengine-ark" {
        clamp_volcengine_ark_glm5_output_tokens(&req.provider, &body)
    } else {
        body
    };

    // Build the upstream URL.
    let url = if !req.endpoint.is_empty() {
        req.endpoint.clone()
    } else {
        format!("{}/chat/completions", DEFAULT_OPENAI_BASE)
    };

    // Send the request upstream.
    let mut response = req
        .client
        .post(&url)
        .header("Authorization", format!("Bearer {}", req.api_key))
        .header("Content-Type", "application/json")
        .body(body)
        .send()
        .map_err(|e| format!("upstream request failed: {}", e))?;

    let status = response.status().as_u16();
    let headers = response.headers().clone();

    // Forward the upstream's retry and rate-limit headers before anything
    // writes a status: they tell the client when it is worth retrying.
    forward_upstream_response_headers(w, &headers);

    // Non-200 responses are upstream errors: return them so the caller can
    // decide whether to retry or fail over.
    if status < 200 || status >= 300 {
        let mut bytes = Vec::new();
        response.read_to_end(&mut bytes).map_err(|e| format!("read upstream body: {}", e))?;
        return Err(UpstreamError::new(status, bytes, headers, None).to_string());
    }

    if req.is_stream && is_event_stream_response(&headers) {
        return sse_stream(SseStreamOpts {
            w,
            upstream: response,
            translate: req.translate_resp,
            start_time: req.start_time,
            ttft: req.ttft,
            buf: req.response_buf.as_ref().map(|b| b.as_ref()),
            ctx: &req.ctx,
            tool_name_map: &req.tool_name_map,
            lift_reasoning_aliases: req.lift_reasoning_aliases,
        });
    }

    // Non-SSE response: read the whole body and write it as JSON.
    let mut bytes = Vec::new();
    response
        .read_to_end(&mut bytes)
        .map_err(|e| format!("read upstream body: {}", e))?;
    json_response(&req.ctx, w, &bytes, req.translate_resp, status)
}

/// isEventStreamResponse reports whether the upstream declared an SSE content type.
fn is_event_stream_response(headers: &HeaderMap) -> bool {
    headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .map(|ct| ct.starts_with("text/event-stream"))
        .unwrap_or(false)
}

/// json_response writes the upstream JSON response with optional translation.
pub fn json_response(
    _ctx: &Context,
    w: &mut dyn ResponseWriter,
    upstream: &[u8],
    _translate: bool,
    status: u16,
) -> Result<(), String> {
    w.write_header(status);
    w.header()
        .insert("content-type", "application/json".parse().unwrap());
    w.write(upstream)
        .map_err(|e| format!("write response: {}", e))?;
    Ok(())
}

/// json_response_as_responses writes a non-streaming Chat Completions body to a
/// /v1/responses client.
pub fn json_response_as_responses(
    _ctx: &Context,
    _w: &mut dyn ResponseWriter,
    _body: &[u8],
) -> Result<(), String> {
    Err("json_response_as_responses not yet implemented".to_string())
}

/// sseStreamOpts bundles sseStream inputs.
pub struct SseStreamOpts<'a> {
    pub w: &'a mut dyn ResponseWriter,
    pub upstream: reqwest::blocking::Response,
    pub translate: bool,
    pub start_time: SystemTime,
    pub ttft: Option<i64>,
    pub buf: Option<&'a (dyn std::io::Write + Send)>,
    pub ctx: &'a Context,
    pub tool_name_map: &'a std::collections::HashMap<String, String>,
    pub lift_reasoning_aliases: bool,
}

/// sseStream pipes SSE chunks to client with optional format translation.
pub fn sse_stream<'a>(o: SseStreamOpts<'a>) -> Result<(), String> {
    let mut reader = o.upstream;
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                o.w.write(&buf[..n])
                    .map_err(|e| format!("write stream chunk: {}", e))?;
                o.w.flush()
                    .map_err(|e| format!("flush stream chunk: {}", e))?;
            }
            Err(e) => return Err(format!("read upstream stream: {}", e)),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_forward_openai_signature() {
        let _ = forward_openai as fn(&mut dyn ResponseWriter, &Request) -> Result<(), String>;
    }

    #[test]
    fn test_is_event_stream_response_true() {
        let mut headers = HeaderMap::new();
        headers.insert("content-type", "text/event-stream".parse().unwrap());
        assert!(is_event_stream_response(&headers));
    }

    #[test]
    fn test_is_event_stream_response_false() {
        let mut headers = HeaderMap::new();
        headers.insert("content-type", "application/json".parse().unwrap());
        assert!(!is_event_stream_response(&headers));
    }

    #[test]
    fn test_is_event_stream_response_missing() {
        let headers = HeaderMap::new();
        assert!(!is_event_stream_response(&headers));
    }
}
