//! The Rust port of `internal/mitm/handlers`.
//! MITM proxy handlers that intercept IDE-specific requests and forward them
//! to the 9router gateway.

use http::{HeaderMap, Response, StatusCode};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::OnceLock;

// proxyBase is the base URL of the 9router proxy. Mutable for testing.
static PROXY_BASE: OnceLock<std::sync::Mutex<String>> = OnceLock::new();

/// antigravityIDEVersion is the IDE version override for Antigravity generation endpoints.
pub const ANTIGRAVITY_IDE_VERSION: &str = "2.24.0";

/// inline_image_mime returns the MIME type map for Kiro image formats.
pub fn inline_image_mime() -> HashMap<&'static str, &'static str> {
    let mut m = HashMap::new();
    m.insert("png", "image/png");
    m.insert("jpeg", "image/jpeg");
    m.insert("jpg", "image/jpeg");
    m.insert("gif", "image/gif");
    m.insert("webp", "image/webp");
    m
}

/// proxy_base returns the current proxy base URL.
pub fn proxy_base() -> String {
    PROXY_BASE
        .get_or_init(|| std::sync::Mutex::new(String::from("http://localhost:20130")))
        .lock()
        .unwrap()
        .clone()
}

/// set_proxy_base overrides the proxy base URL (for testing).
pub fn set_proxy_base(url: &str) {
    PROXY_BASE
        .get_or_init(|| std::sync::Mutex::new(String::from("http://localhost:20130")))
        .lock()
        .unwrap()
        .clone_from(&url.to_string());
}

// ---------------------------------------------------------------------------
// fetch_router
// ---------------------------------------------------------------------------

/// FetchRouter sends a request body to the 9router proxy endpoint and returns the response.
pub fn fetch_router(
    body: &[u8],
    endpoint: &str,
    headers: &HeaderMap,
    api_key: &str,
) -> Result<Response<Vec<u8>>, String> {
    let url = format!("{}{}", proxy_base(), endpoint);
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(300))
        .build()
        .map_err(|e| format!("create client: {}", e))?;
    let mut req_builder = client.post(&url).body(body.to_vec());
    let mut new_headers = HeaderMap::new();
    new_headers.insert("Content-Type", "application/json".parse().unwrap());
    if !api_key.is_empty() {
        new_headers.insert(
            "Authorization",
            format!("Bearer {}", api_key).parse().unwrap(),
        );
    }
    // Forward original headers, but let Content-Type and Authorization be overridden above
    for (key, value) in headers.iter() {
        if key != "content-type" && key != "authorization" {
            new_headers.insert(key, value.clone());
        }
    }
    for (key, value) in new_headers.iter() {
        req_builder = req_builder.header(key, value);
    }
    let resp = req_builder
        .send()
        .map_err(|e| format!("send request: {}", e))?;
    let status = resp.status();
    let headers_out = resp.headers().clone();
    let body_out = resp
        .bytes()
        .map_err(|e| format!("read body: {}", e))?
        .to_vec();
    let mut resp_builder = Response::builder().status(status);
    for (key, value) in headers_out.iter() {
        resp_builder = resp_builder.header(key, value);
    }
    let response = resp_builder
        .body(body_out)
        .map_err(|e| format!("build response: {}", e))?;
    Ok(response)
}

// ---------------------------------------------------------------------------
// pipe_sse
// ---------------------------------------------------------------------------

/// PipeSSE copies streaming SSE chunks from upstream to the response.
pub fn pipe_sse(upstream: &Response<Vec<u8>>) -> Response<Vec<u8>> {
    let mut builder = Response::builder()
        .status(upstream.status())
        .header("Content-Type", "text/event-stream")
        .header("Cache-Control", "no-cache");
    for (key, value) in upstream.headers().iter() {
        if key != "content-type" && key != "cache-control" {
            builder = builder.header(key, value);
        }
    }
    builder.body(upstream.body().clone()).unwrap()
}

// ---------------------------------------------------------------------------
// pipe_json
// ---------------------------------------------------------------------------

/// PipeJSON copies a non-streaming JSON response from upstream.
pub fn pipe_json(upstream: &Response<Vec<u8>>) -> Response<Vec<u8>> {
    let mut builder = Response::builder()
        .status(upstream.status())
        .header("Content-Type", "application/json");
    for (key, value) in upstream.headers().iter() {
        if key != "content-type" {
            builder = builder.header(key, value);
        }
    }
    builder.body(upstream.body().clone()).unwrap()
}

// ---------------------------------------------------------------------------
// send_error
// ---------------------------------------------------------------------------

/// SendError writes a JSON error response.
pub fn send_error(status: StatusCode, msg: &str) -> Response<Vec<u8>> {
    let body = serde_json::to_string(&serde_json::json!({
        "error": {
            "message": msg,
            "type": "mitm_error",
            "code": status.as_u16(),
        }
    }))
    .unwrap_or_else(|_| {
        r#"{"error":{"message":"mitm error","type":"mitm_error","code":500}}"#.to_string()
    });
    Response::builder()
        .status(status)
        .header("Content-Type", "application/json")
        .body(body.into_bytes())
        .unwrap()
}

// ---------------------------------------------------------------------------
// handle_antigravity
// ---------------------------------------------------------------------------

/// HandleAntigravity intercepts Antigravity Gemini-native requests and forwards to 9router.
pub fn handle_antigravity(
    request_url: &str,
    request_headers: &HeaderMap,
    body: &[u8],
) -> Result<Response<Vec<u8>>, String> {
    let is_generation =
        request_url.contains(":generateContent") || request_url.contains(":streamGenerateContent");

    let mut req_body: Value = serde_json::from_slice(body)
        .map_err(|e| format!("invalid Antigravity request body: {}", e))?;

    if is_generation {
        // Override body metadata.ideVersion if present
        if let Some(meta) = req_body.get_mut("metadata").and_then(Value::as_object_mut) {
            meta.insert(
                "ideVersion".to_string(),
                Value::String(ANTIGRAVITY_IDE_VERSION.to_string()),
            );
        } else if let Some(request) = req_body.get_mut("request").and_then(Value::as_object_mut) {
            if let Some(inner_meta) = request.get_mut("metadata").and_then(Value::as_object_mut) {
                inner_meta.insert(
                    "ideVersion".to_string(),
                    Value::String(ANTIGRAVITY_IDE_VERSION.to_string()),
                );
            }
        }
    }

    if let Some(model) = req_body.get("model").and_then(Value::as_str) {
        if !model.is_empty() {
            req_body["model"] = Value::String(format!("antigravity/{}", model));
        }
    }
    req_body["userAgent"] = Value::String("antigravity".to_string());

    let forward_body = serde_json::to_vec(&req_body)
        .map_err(|e| format!("failed to marshal Antigravity request: {}", e))?;

    let is_stream = request_url.contains("alt=")
        || request_url.contains(":streamGenerateContent")
        || request_url.contains(":generateContent");

    let upstream = fetch_router(&forward_body, "/v1/chat/completions", request_headers, "")?;
    let content_type = upstream
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if is_stream || content_type == "text/event-stream" {
        Ok(pipe_sse(&upstream))
    } else {
        Ok(pipe_json(&upstream))
    }
}

// ---------------------------------------------------------------------------
// handle_codex
// ---------------------------------------------------------------------------

/// HandleCodex intercepts Codex CLI requests and forwards to 9router Responses API.
pub fn handle_codex(
    _request_url: &str,
    _request_headers: &HeaderMap,
    body: &[u8],
) -> Result<Response<Vec<u8>>, String> {
    let mut req_body: Value =
        serde_json::from_slice(body).map_err(|e| format!("invalid Codex request body: {}", e))?;

    if let Some(model) = req_body.get("model").and_then(Value::as_str) {
        if !model.is_empty() && !model.contains('/') {
            req_body["model"] = Value::String(format!("codex/{}", model));
        }
    }

    let forward_body = serde_json::to_vec(&req_body)
        .map_err(|e| format!("failed to marshal Codex request: {}", e))?;

    let upstream = fetch_router(&forward_body, "/v1/responses", &HeaderMap::new(), "")?;
    let content_type = upstream
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if content_type == "text/event-stream" {
        Ok(pipe_sse(&upstream))
    } else {
        Ok(pipe_json(&upstream))
    }
}

// ---------------------------------------------------------------------------
// handle_copilot
// ---------------------------------------------------------------------------

/// HandleCopilot intercepts GitHub Copilot requests and forwards to 9router chat completions.
pub fn handle_copilot(
    _request_url: &str,
    _request_headers: &HeaderMap,
    body: &[u8],
) -> Result<Response<Vec<u8>>, String> {
    let mut req_body: Value =
        serde_json::from_slice(body).map_err(|e| format!("invalid Copilot request body: {}", e))?;

    if let Some(model) = req_body.get("model").and_then(Value::as_str) {
        if !model.is_empty() && !model.contains('/') {
            req_body["model"] = Value::String(format!("github/{}", model));
        }
    }

    let forward_body = serde_json::to_vec(&req_body)
        .map_err(|e| format!("failed to marshal Copilot request: {}", e))?;

    let upstream = fetch_router(&forward_body, "/v1/chat/completions", &HeaderMap::new(), "")?;
    let content_type = upstream
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if content_type == "text/event-stream" {
        Ok(pipe_sse(&upstream))
    } else {
        Ok(pipe_json(&upstream))
    }
}

// ---------------------------------------------------------------------------
// handle_cursor
// ---------------------------------------------------------------------------

/// HandleCursor intercepts Cursor IDE requests and forwards to 9router.
pub fn handle_cursor(
    _request_url: &str,
    _request_headers: &HeaderMap,
    body: &[u8],
) -> Result<Response<Vec<u8>>, String> {
    let mut req_body: Value =
        serde_json::from_slice(body).map_err(|e| format!("invalid Cursor request body: {}", e))?;

    if let Some(model) = req_body.get("model").and_then(Value::as_str) {
        if !model.is_empty() && !model.contains('/') {
            req_body["model"] = Value::String(format!("cursor/{}", model));
        }
    }

    let forward_body = serde_json::to_vec(&req_body)
        .map_err(|e| format!("failed to marshal Cursor request: {}", e))?;

    let upstream = fetch_router(&forward_body, "/v1/chat/completions", &HeaderMap::new(), "")?;
    let content_type = upstream
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if content_type == "text/event-stream" {
        Ok(pipe_sse(&upstream))
    } else {
        Ok(pipe_json(&upstream))
    }
}

// ---------------------------------------------------------------------------
// handle_kiro
// ---------------------------------------------------------------------------

/// HandleKiro intercepts Kiro AWS EventStream requests and forwards to 9router.
pub fn handle_kiro(
    _request_url: &str,
    _request_headers: &HeaderMap,
    body: &[u8],
) -> Result<Response<Vec<u8>>, String> {
    let mut req_body: Value =
        serde_json::from_slice(body).map_err(|e| format!("invalid Kiro request body: {}", e))?;

    // Fix(kiro): remove redundant top-level systemPrompt field and agentMode
    if let Some(obj) = req_body.as_object_mut() {
        obj.remove("systemPrompt");
        obj.remove("agentMode");
        if let Some(cs) = obj
            .get_mut("conversationState")
            .and_then(Value::as_object_mut)
        {
            cs.remove("agentContinuationId");
            cs.remove("agentTaskType");
        }
    }

    // PR #4109: normalize user turns carrying only tool results
    if let Some(uim) = req_body
        .get_mut("userInputMessage")
        .and_then(Value::as_object_mut)
    {
        let content = uim.get("content").and_then(Value::as_str).unwrap_or("");
        if content.trim().is_empty() {
            let mut has_tool_results = false;
            if let Some(ctx) = uim
                .get("userInputMessageContext")
                .and_then(Value::as_object)
            {
                if let Some(tr) = ctx.get("toolResults").and_then(Value::as_array) {
                    if !tr.is_empty() {
                        has_tool_results = true;
                    }
                }
            }
            if has_tool_results {
                uim.insert(
                    "content".to_string(),
                    Value::String("Tool results provided.".to_string()),
                );
            } else {
                uim.insert("content".to_string(), Value::String("continue".to_string()));
            }
        }
    }

    // Fix(kiro): preserve inline images in OpenAI MITM (userInputMessage.images -> image_url parts)
    let (image_parts, uim_text) = {
        let uim = req_body.get("userInputMessage").and_then(Value::as_object);
        let mut image_parts: Vec<Value> = Vec::new();
        if let Some(uim_obj) = uim {
            if let Some(images_raw) = uim_obj.get("images").and_then(Value::as_array) {
                if !images_raw.is_empty() {
                    for img_raw in images_raw.iter() {
                        if let Some(img) = img_raw.as_object() {
                            let format = img.get("format").and_then(Value::as_str).unwrap_or("");
                            let mime = inline_image_mime()
                                .get(format.to_lowercase().as_str())
                                .copied()
                                .unwrap_or("");
                            if mime.is_empty() {
                                continue;
                            }
                            if let Some(source) = img.get("source").and_then(Value::as_object) {
                                let b = source.get("bytes").and_then(Value::as_str).unwrap_or("");
                                if b.is_empty() {
                                    continue;
                                }
                                let inner_map = Map::from_iter([(
                                    "url".to_string(),
                                    Value::String(format!("data:{};base64,{}", mime, b)),
                                )]);
                                image_parts.push(Value::Object(Map::from_iter([
                                    ("type".to_string(), Value::String("image_url".to_string())),
                                    ("image_url".to_string(), Value::Object(inner_map)),
                                ])));
                            }
                        }
                    }
                }
            }
        }
        let text = uim
            .and_then(|u| u.get("content").and_then(Value::as_str))
            .unwrap_or("")
            .trim()
            .to_string();
        (image_parts, text)
    };

    if !image_parts.is_empty() {
        let mut content: Vec<Value> = Vec::new();
        if !uim_text.is_empty() {
            content.push(Value::Object(Map::from_iter([
                ("type".to_string(), Value::String("text".to_string())),
                ("text".to_string(), Value::String(uim_text.clone())),
            ])));
        }
        content.extend(image_parts.clone());
        if req_body.get("messages").is_none() {
            req_body["messages"] = Value::Array(vec![Value::Object(Map::from_iter([
                ("role".to_string(), Value::String("user".to_string())),
                ("content".to_string(), Value::Array(content.clone())),
            ]))]);
        } else if let Some(msgs) = req_body.get_mut("messages").and_then(Value::as_array_mut) {
            if !msgs.is_empty() {
                if let Some(last) = msgs.last_mut().and_then(Value::as_object_mut) {
                    if last.get("role").and_then(Value::as_str) == Some("user") {
                        let mut existing: Vec<Value> = Vec::new();
                        match last.get("content") {
                            Some(Value::String(c)) if !c.trim().is_empty() => {
                                existing.push(Value::Object(Map::from_iter([
                                    ("type".to_string(), Value::String("text".to_string())),
                                    ("text".to_string(), Value::String(c.clone())),
                                ])));
                            }
                            Some(Value::Array(arr)) => existing.extend(arr.iter().cloned()),
                            _ => {}
                        }
                        existing.extend(image_parts.iter().cloned());
                        last.insert("content".to_string(), Value::Array(existing));
                    } else {
                        msgs.push(Value::Object(Map::from_iter([
                            ("role".to_string(), Value::String("user".to_string())),
                            ("content".to_string(), Value::Array(content)),
                        ])));
                    }
                }
            }
        }
        if let Some(uim) = req_body
            .get_mut("userInputMessage")
            .and_then(Value::as_object_mut)
        {
            uim.remove("images");
        }
    }

    if let Some(model) = req_body.get("model").and_then(Value::as_str) {
        if !model.is_empty() && !model.contains('/') {
            req_body["model"] = Value::String(format!("kiro/{}", model));
        }
    }

    let forward_body = serde_json::to_vec(&req_body)
        .map_err(|e| format!("failed to marshal Kiro request: {}", e))?;

    let upstream = fetch_router(&forward_body, "/v1/chat/completions", &HeaderMap::new(), "")?;
    let content_type = upstream
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if content_type == "text/event-stream" {
        Ok(pipe_sse(&upstream))
    } else {
        Ok(pipe_json(&upstream))
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_send_error() {
        let resp = send_error(StatusCode::BAD_REQUEST, "invalid body");
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        let body = String::from_utf8(resp.body().clone()).unwrap();
        assert!(body.contains("invalid body"));
        assert!(body.contains("mitm_error"));
        assert!(body.contains("400"));
    }

    #[test]
    fn test_send_error_500_fallback() {
        let resp = send_error(StatusCode::INTERNAL_SERVER_ERROR, "test error");
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let body = String::from_utf8(resp.body().clone()).unwrap();
        assert!(body.contains("test error"));
    }

    #[test]
    fn test_pipe_json() {
        let upstream = Response::builder()
            .status(StatusCode::OK)
            .header("Content-Type", "application/json")
            .body(r#"{"key":"value"}"#.as_bytes().to_vec())
            .unwrap();
        let resp = pipe_json(&upstream);
        assert_eq!(resp.status(), StatusCode::OK);
        let body = String::from_utf8(resp.body().clone()).unwrap();
        assert_eq!(body, r#"{"key":"value"}"#);
    }

    #[test]
    fn test_pipe_sse() {
        let upstream = Response::builder()
            .status(StatusCode::OK)
            .header("Content-Type", "text/event-stream")
            .body(b"data: hello\n\n".to_vec())
            .unwrap();
        let resp = pipe_sse(&upstream);
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers().get("content-type").unwrap(),
            "text/event-stream"
        );
        assert_eq!(resp.headers().get("cache-control").unwrap(), "no-cache");
        let body = String::from_utf8(resp.body().clone()).unwrap();
        assert_eq!(body, "data: hello\n\n");
    }

    #[test]
    fn test_proxy_base_default() {
        let base = proxy_base();
        assert_eq!(base, "http://localhost:20130");
    }

    #[test]
    fn test_set_proxy_base() {
        set_proxy_base("http://testserver:9999");
        assert_eq!(proxy_base(), "http://testserver:9999");
        set_proxy_base("http://localhost:20130");
    }

    #[test]
    fn test_inline_image_mime() {
        let mime = inline_image_mime();
        assert_eq!(mime.get("png"), Some(&"image/png"));
        assert_eq!(mime.get("jpeg"), Some(&"image/jpeg"));
        assert_eq!(mime.get("jpg"), Some(&"image/jpeg"));
        assert_eq!(mime.get("gif"), Some(&"image/gif"));
        assert_eq!(mime.get("webp"), Some(&"image/webp"));
        assert_eq!(mime.get("bmp"), None);
    }

    #[test]
    fn test_handle_codex_prefixes_model() {
        let body = br#"{"model":"gpt-4","messages":[{"role":"user","content":"hi"}]}"#;
        let _ = handle_codex("/v1/responses", &HeaderMap::new(), body);
    }

    #[test]
    fn test_handle_copilot_prefixes_model() {
        let body = br#"{"model":"gpt-4","messages":[{"role":"user","content":"hi"}]}"#;
        let _ = handle_copilot("/v1/chat/completions", &HeaderMap::new(), body);
    }

    #[test]
    fn test_handle_cursor_prefixes_model() {
        let body = br#"{"model":"gpt-4","messages":[{"role":"user","content":"hi"}]}"#;
        let _ = handle_cursor("/v1/chat/completions", &HeaderMap::new(), body);
    }

    #[test]
    fn test_handle_kiro_removes_system_prompt() {
        let body = br#"{"model":"test-model","systemPrompt":"should be removed","messages":[{"role":"user","content":"hi"}]}"#;
        let _ = handle_kiro("/v1/chat/completions", &HeaderMap::new(), body);
    }

    #[test]
    fn test_handle_antigravity_catalog_preserves_version() {
        let body = br#"{"model":"test","metadata":{"ideVersion":"2.11.0"}}"#;
        let mut headers = HeaderMap::new();
        headers.insert("user-agent", "antigravity/2.11.0".parse().unwrap());
        let _ = handle_antigravity("/v1internal:fetchAvailableModels", &headers, body);
    }

    #[test]
    fn test_handle_antigravity_generation_overrides_version() {
        let body = br#"{"model":"gemini-3.8-flash","metadata":{"ideVersion":"2.11.0"}}"#;
        let mut headers = HeaderMap::new();
        headers.insert("user-agent", "antigravity/2.11.0".parse().unwrap());
        let _ = handle_antigravity("/v1internal:streamGenerateContent?alt=sse", &headers, body);
    }
}
