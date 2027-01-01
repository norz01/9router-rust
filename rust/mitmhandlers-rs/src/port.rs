//! The Rust port of `internal/mitm/handlers/`: Antigravity/Codex/Copilot/Cursor/Kiro
//! MITM request handlers.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Read;

use reqwest::blocking::Client;
use serde_json::Value;

// ---------------------------------------------------------------------------
// constants
// ---------------------------------------------------------------------------

pub const ANTIGRAVITY_IDE_VERSION: &str = "2.33.0";
pub const ANTIGRAVITY_UA_BARE_PREFIX: &str = "antigravity/";
pub const ANTIGRAVITY_UA_HUB_PREFIX: &str = "antigravity/hub/";

thread_local! {
    static PROXY_BASE: RefCell<String> = RefCell::new("http://localhost:20130".to_string());
}

pub fn proxy_base() -> String {
    PROXY_BASE.with(|p| p.borrow().clone())
}

pub fn set_proxy_base_for_test(base: &str) {
    PROXY_BASE.with(|p| *p.borrow_mut() = base.to_string());
}

// ---------------------------------------------------------------------------
// request / response types
// ---------------------------------------------------------------------------

/// An incoming HTTP request, as seen by a MITM handler.
#[derive(Clone, Debug, Default)]
pub struct IncomingRequest {
    pub method: String,
    pub uri: String,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

/// An outgoing HTTP response to send back to the MITM client.
#[derive(Clone, Debug)]
pub struct OutgoingResponse {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

// ---------------------------------------------------------------------------
// RewriteAntigravityUserAgent
// ---------------------------------------------------------------------------

/// Replaces the version component of an Antigravity User-Agent while preserving
/// both the "hub/" prefix (if present) and any platform suffix.
pub fn rewrite_antigravity_user_agent(user_agent: &str, version: &str) -> String {
    if user_agent.is_empty() {
        return user_agent.to_string();
    }
    if let Some(rest) = user_agent.strip_prefix(ANTIGRAVITY_UA_HUB_PREFIX) {
        return format!(
            "{}{}{}",
            ANTIGRAVITY_UA_HUB_PREFIX,
            version,
            trailing_suffix(rest)
        );
    }
    if let Some(rest) = user_agent.strip_prefix(ANTIGRAVITY_UA_BARE_PREFIX) {
        return format!(
            "{}{}{}",
            ANTIGRAVITY_UA_BARE_PREFIX,
            version,
            trailing_suffix(rest)
        );
    }
    user_agent.to_string()
}

/// Returns the portion of `rest` after the first space, mirroring Go's
/// `trailingSuffix(userAgent, prefix)` where `rest` is already the post-prefix
/// slice.
fn trailing_suffix(rest: &str) -> String {
    if let Some(idx) = rest.find(' ') {
        rest[idx..].to_string()
    } else {
        String::new()
    }
}

// ---------------------------------------------------------------------------
// response piping helpers
// ---------------------------------------------------------------------------

/// PipeSSE copies streaming SSE chunks from upstream to the client response.
pub fn pipe_sse(
    upstream_status: u16,
    upstream_headers: &[(String, String)],
    body: &[u8],
) -> OutgoingResponse {
    let mut headers = HashMap::new();
    headers.insert("Content-Type".to_string(), "text/event-stream".to_string());
    headers.insert("Cache-Control".to_string(), "no-cache".to_string());
    for (k, v) in upstream_headers {
        if k != "content-type" && k != "cache-control" {
            headers.insert(k.clone(), v.clone());
        }
    }
    OutgoingResponse {
        status: upstream_status,
        headers,
        body: body.to_vec(),
    }
}

/// PipeJSON copies a non-streaming JSON response from upstream to the client.
pub fn pipe_json(
    upstream_status: u16,
    upstream_headers: &[(String, String)],
    body: &[u8],
) -> OutgoingResponse {
    let mut headers = HashMap::new();
    headers.insert("Content-Type".to_string(), "application/json".to_string());
    for (k, v) in upstream_headers {
        if k != "content-type" {
            headers.insert(k.clone(), v.clone());
        }
    }
    OutgoingResponse {
        status: upstream_status,
        headers,
        body: body.to_vec(),
    }
}

/// SendError writes a JSON error response to the MITM client.
pub fn send_error(status: u16, msg: &str) -> OutgoingResponse {
    let body = serde_json::to_vec(&serde_json::json!({
        "error": {
            "message": msg,
            "type": "mitm_error",
            "code": status,
        }
    }))
    .unwrap_or_else(|_| {
        br#"{"error":{"message":"mitm error","type":"mitm_error","code":500}}"#.to_vec()
    });
    let mut headers = HashMap::new();
    headers.insert("Content-Type".to_string(), "application/json".to_string());
    OutgoingResponse {
        status,
        headers,
        body,
    }
}

// ---------------------------------------------------------------------------
// FetchRouter
// ---------------------------------------------------------------------------

/// Sends a request body to the 9router proxy endpoint and returns the response.
pub fn fetch_router(
    _ctx: &(),
    body: &[u8],
    endpoint: &str,
    headers: &[(String, String)],
    api_key: &str,
) -> Result<reqwest::blocking::Response, reqwest::Error> {
    let client = Client::builder()
        .timeout(std::time::Duration::from_secs(300))
        .build()?;
    let url = format!("{}{endpoint}", proxy_base());
    let mut request = client.post(&url).body(body.to_vec());
    request = request.header("Content-Type", "application/json");
    if !api_key.is_empty() {
        request = request.header("Authorization", format!("Bearer {api_key}"));
    }
    for (k, v) in headers {
        let k_lower = k.to_lowercase();
        if k_lower == "authorization" && !api_key.is_empty() {
            continue; // api_key already set
        }
        request = request.header(k, v);
    }
    request.send()
}

// ---------------------------------------------------------------------------
// HandleAntigravity
// ---------------------------------------------------------------------------

/// Intercepts Antigravity Gemini-native requests and forwards to 9router.
pub fn handle_antigravity(req: &mut IncomingRequest) -> Result<OutgoingResponse, String> {
    let request_url = &req.uri;
    let is_generation =
        request_url.contains(":generateContent") || request_url.contains(":streamGenerateContent");

    let mut req_body: Value = serde_json::from_slice(&req.body)
        .map_err(|e| format!("invalid Antigravity request body: {e}"))?;

    // Apply IDE version override only for generation endpoints
    if is_generation {
        let incoming_ua = req.headers.get("User-Agent").cloned().unwrap_or_default();
        if !incoming_ua.is_empty() {
            req.headers.insert(
                "User-Agent".to_string(),
                rewrite_antigravity_user_agent(&incoming_ua, ANTIGRAVITY_IDE_VERSION),
            );
        } else {
            req.headers.insert(
                "User-Agent".to_string(),
                format!("antigravity/{ANTIGRAVITY_IDE_VERSION}"),
            );
        }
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
            req_body["model"] = Value::String(format!("antigravity/{model}"));
        }
    }
    req_body["userAgent"] = Value::String("antigravity".to_string());

    let forward_body = serde_json::to_vec(&req_body)
        .map_err(|e| format!("failed to marshal Antigravity request: {e}"))?;

    let is_stream = request_url.contains(":streamGenerateContent")
        || request_url.contains(":generateContent")
        || request_url.contains("alt=");

    let upstream_headers: Vec<(String, String)> = req
        .headers
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let api_key = req
        .headers
        .get("Authorization")
        .cloned()
        .unwrap_or_default();
    let mut upstream = fetch_router(
        &(),
        &forward_body,
        "/v1/chat/completions",
        &upstream_headers,
        &api_key,
    )
    .map_err(|e| format!("failed to reach router: {e}"))?;
    let upstream_status = upstream.status().as_u16();
    let upstream_headers: Vec<(String, String)> = upstream
        .headers()
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
        .collect();
    let mut upstream_body = Vec::new();
    upstream
        .read_to_end(&mut upstream_body)
        .map_err(|e| format!("failed to read upstream body: {e}"))?;

    if is_stream
        || upstream_headers
            .iter()
            .any(|(k, v)| k == "content-type" && v == "text/event-stream")
    {
        Ok(pipe_sse(upstream_status, &upstream_headers, &upstream_body))
    } else {
        Ok(pipe_json(
            upstream_status,
            &upstream_headers,
            &upstream_body,
        ))
    }
}

// ---------------------------------------------------------------------------
// HandleCodex
// ---------------------------------------------------------------------------

pub fn handle_codex(req: &IncomingRequest) -> Result<OutgoingResponse, String> {
    let mut req_body: Value = serde_json::from_slice(&req.body)
        .map_err(|e| format!("invalid Codex request body: {e}"))?;

    if let Some(model) = req_body.get("model").and_then(Value::as_str) {
        if !model.is_empty() && !model.contains('/') {
            req_body["model"] = Value::String(format!("codex/{model}"));
        }
    }
    let forward_body = serde_json::to_vec(&req_body)
        .map_err(|e| format!("failed to marshal Codex request: {e}"))?;

    let mut upstream = fetch_router(&(), &forward_body, "/v1/responses", &[], "")
        .map_err(|e| format!("failed to reach router: {e}"))?;
    let upstream_status = upstream.status().as_u16();
    let upstream_headers: Vec<(String, String)> = upstream
        .headers()
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
        .collect();
    let mut upstream_body = Vec::new();
    upstream
        .read_to_end(&mut upstream_body)
        .map_err(|e| format!("{e}"))?;

    if upstream_headers
        .iter()
        .any(|(k, v)| k == "content-type" && v == "text/event-stream")
    {
        Ok(pipe_sse(upstream_status, &upstream_headers, &upstream_body))
    } else {
        Ok(pipe_json(
            upstream_status,
            &upstream_headers,
            &upstream_body,
        ))
    }
}

// ---------------------------------------------------------------------------
// HandleCopilot
// ---------------------------------------------------------------------------

pub fn handle_copilot(req: &IncomingRequest) -> Result<OutgoingResponse, String> {
    let mut req_body: Value = serde_json::from_slice(&req.body)
        .map_err(|e| format!("invalid Copilot request body: {e}"))?;

    if let Some(model) = req_body.get("model").and_then(Value::as_str) {
        if !model.is_empty() && !model.contains('/') {
            req_body["model"] = Value::String(format!("github/{model}"));
        }
    }
    let forward_body = serde_json::to_vec(&req_body)
        .map_err(|e| format!("failed to marshal Copilot request: {e}"))?;

    let mut upstream = fetch_router(&(), &forward_body, "/v1/chat/completions", &[], "")
        .map_err(|e| format!("failed to reach router: {e}"))?;
    let upstream_status = upstream.status().as_u16();
    let upstream_headers: Vec<(String, String)> = upstream
        .headers()
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
        .collect();
    let mut upstream_body = Vec::new();
    upstream
        .read_to_end(&mut upstream_body)
        .map_err(|e| format!("{e}"))?;

    if upstream_headers
        .iter()
        .any(|(k, v)| k == "content-type" && v == "text/event-stream")
    {
        Ok(pipe_sse(upstream_status, &upstream_headers, &upstream_body))
    } else {
        Ok(pipe_json(
            upstream_status,
            &upstream_headers,
            &upstream_body,
        ))
    }
}

// ---------------------------------------------------------------------------
// HandleCursor
// ---------------------------------------------------------------------------

pub fn handle_cursor(req: &IncomingRequest) -> Result<OutgoingResponse, String> {
    let mut req_body: Value = serde_json::from_slice(&req.body)
        .map_err(|e| format!("invalid Cursor request body: {e}"))?;

    if let Some(model) = req_body.get("model").and_then(Value::as_str) {
        if !model.is_empty() && !model.contains('/') {
            req_body["model"] = Value::String(format!("cursor/{model}"));
        }
    }
    let forward_body = serde_json::to_vec(&req_body)
        .map_err(|e| format!("failed to marshal Cursor request: {e}"))?;

    let mut upstream = fetch_router(&(), &forward_body, "/v1/chat/completions", &[], "")
        .map_err(|e| format!("failed to reach router: {e}"))?;
    let upstream_status = upstream.status().as_u16();
    let upstream_headers: Vec<(String, String)> = upstream
        .headers()
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
        .collect();
    let mut upstream_body = Vec::new();
    upstream
        .read_to_end(&mut upstream_body)
        .map_err(|e| format!("{e}"))?;

    if upstream_headers
        .iter()
        .any(|(k, v)| k == "content-type" && v == "text/event-stream")
    {
        Ok(pipe_sse(upstream_status, &upstream_headers, &upstream_body))
    } else {
        Ok(pipe_json(
            upstream_status,
            &upstream_headers,
            &upstream_body,
        ))
    }
}

// ---------------------------------------------------------------------------
// HandleKiro
// ---------------------------------------------------------------------------

static INLINE_IMAGE_MIME: &[(&str, &str)] = &[
    ("png", "image/png"),
    ("jpeg", "image/jpeg"),
    ("jpg", "image/jpeg"),
    ("gif", "image/gif"),
    ("webp", "image/webp"),
];

pub fn handle_kiro(req: &IncomingRequest) -> Result<OutgoingResponse, String> {
    let mut req_body: Value =
        serde_json::from_slice(&req.body).map_err(|e| format!("invalid Kiro request body: {e}"))?;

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

        // PR #4109: normalize user turns carrying only tool results
        if let Some(uim) = obj
            .get_mut("userInputMessage")
            .and_then(Value::as_object_mut)
        {
            let content = uim.get("content").and_then(Value::as_str).unwrap_or("");
            if content.trim().is_empty() {
                let mut has_tool_results = false;
                if let Some(ctx) = uim
                    .get_mut("userInputMessageContext")
                    .and_then(|v| v.as_object_mut())
                {
                    if let Some(tr) = ctx.get("toolResults").and_then(Value::as_array) {
                        if !tr.is_empty() {
                            has_tool_results = true;
                        }
                    }
                }
                uim["content"] = if has_tool_results {
                    Value::String("Tool results provided.".to_string())
                } else {
                    Value::String("continue".to_string())
                };
            }

            // Fix(kiro): preserve inline images in OpenAI MITM
            if let Some(images_raw) = uim.get("images").and_then(Value::as_array) {
                if !images_raw.is_empty() {
                    let mut image_parts: Vec<Value> = Vec::new();
                    for img_raw in images_raw {
                        let img = match img_raw.as_object() {
                            Some(i) => i,
                            None => continue,
                        };
                        let format = img.get("format").and_then(Value::as_str).unwrap_or("");
                        let mime = INLINE_IMAGE_MIME
                            .iter()
                            .find(|(f, _)| f.eq_ignore_ascii_case(format))
                            .map(|(_, m)| *m);
                        let Some(mime) = mime else {
                            continue;
                        };
                        let source = match img.get("source").and_then(Value::as_object) {
                            Some(s) => s,
                            None => continue,
                        };
                        let b = source.get("bytes").and_then(Value::as_str).unwrap_or("");
                        if b.is_empty() {
                            continue;
                        }
                        image_parts.push(serde_json::json!({
                            "type": "image_url",
                            "image_url": {
                                "url": format!("data:{mime};base64,{b}"),
                            }
                        }));
                    }
                    if !image_parts.is_empty() {
                        let text = uim
                            .get("content")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        let mut content: Vec<Value> = Vec::new();
                        if !text.is_empty() {
                            content.push(serde_json::json!({"type": "text", "text": text}));
                        }
                        content.extend(image_parts.clone());
                        if req_body
                            .as_object()
                            .map(|m| !m.contains_key("messages"))
                            .unwrap_or(true)
                        {
                            req_body["messages"] =
                                serde_json::json!([{"role": "user", "content": content}]);
                        } else if let Some(msgs) =
                            req_body.get_mut("messages").and_then(Value::as_array_mut)
                        {
                            if !msgs.is_empty() {
                                if let Some(last) = msgs.last_mut().and_then(Value::as_object_mut) {
                                    if last.get("role").and_then(Value::as_str) == Some("user") {
                                        let mut existing: Vec<Value> = match last.get("content") {
                                            Some(Value::String(c)) if !c.trim().is_empty() => {
                                                vec![serde_json::json!({"type": "text", "text": c})]
                                            }
                                            Some(Value::Array(arr)) => arr.clone(),
                                            _ => Vec::new(),
                                        };
                                        existing.extend(image_parts.clone());
                                        last["content"] = Value::Array(existing);
                                    } else {
                                        msgs.push(
                                            serde_json::json!({"role": "user", "content": content}),
                                        );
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
                }
            }
        }
    }

    if let Some(model) = req_body.get("model").and_then(Value::as_str) {
        if !model.is_empty() && !model.contains('/') {
            req_body["model"] = Value::String(format!("kiro/{model}"));
        }
    }
    let forward_body = serde_json::to_vec(&req_body)
        .map_err(|e| format!("failed to marshal Kiro request: {e}"))?;

    let mut upstream = fetch_router(&(), &forward_body, "/v1/chat/completions", &[], "")
        .map_err(|e| format!("failed to reach router: {e}"))?;
    let upstream_status = upstream.status().as_u16();
    let upstream_headers: Vec<(String, String)> = upstream
        .headers()
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
        .collect();
    let mut upstream_body = Vec::new();
    upstream
        .read_to_end(&mut upstream_body)
        .map_err(|e| format!("{e}"))?;

    if upstream_headers
        .iter()
        .any(|(k, v)| k == "content-type" && v == "text/event-stream")
    {
        Ok(pipe_sse(upstream_status, &upstream_headers, &upstream_body))
    } else {
        Ok(pipe_json(
            upstream_status,
            &upstream_headers,
            &upstream_body,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    struct TestServer {
        port: u16,
        _thread: Option<std::thread::JoinHandle<()>>,
        captured: Arc<Mutex<Vec<u8>>>,
    }

    impl TestServer {
        fn new(response_body: &str) -> Self {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                response_body.len(),
                response_body
            );
            let captured = Arc::new(Mutex::new(Vec::new()));
            let captured_clone = captured.clone();
            let thread = std::thread::spawn(move || {
                for stream in listener.incoming().take(20) {
                    let Ok(mut s) = stream else {
                        continue;
                    };
                    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
                    // Single read is enough for localhost test requests
                    let mut buf = [0u8; 65536];
                    let n = s.read(&mut buf).unwrap_or(0);
                    captured_clone.lock().unwrap().extend_from_slice(&buf[..n]);
                    let _ = s.write_all(response.as_bytes());
                    let _ = s.shutdown(std::net::Shutdown::Both);
                }
            });
            Self {
                port,
                _thread: Some(thread),
                captured,
            }
        }

        fn url(&self) -> String {
            format!("http://127.0.0.1:{}", self.port)
        }

        fn captured(&self) -> Vec<u8> {
            self.captured.lock().unwrap().clone()
        }
    }

    #[test]
    fn test_rewrite_antigravity_user_agent() {
        let cases = [
            (
                "antigravity/hub/2.32.2 darwin/arm64",
                "2.33.0",
                "antigravity/hub/2.33.0 darwin/arm64",
            ),
            (
                "antigravity/2.32.2 linux/x64",
                "2.33.0",
                "antigravity/2.33.0 linux/x64",
            ),
            ("antigravity/2.32.2", "2.33.0", "antigravity/2.33.0"),
            ("antigravity/hub/2.11.0", "2.33.0", "antigravity/hub/2.33.0"),
            ("curl/7.68.0", "2.33.0", "curl/7.68.0"),
            ("", "2.33.0", ""),
        ];
        for (ua, version, expected) in cases {
            assert_eq!(
                rewrite_antigravity_user_agent(ua, version),
                expected,
                "rewrite_antigravity_user_agent({ua:?}, {version:?})"
            );
        }
    }

    fn antigravity_req(uri: &str, body: &str, ua: &str) -> IncomingRequest {
        let mut headers = HashMap::new();
        headers.insert("User-Agent".to_string(), ua.to_string());
        headers.insert("Content-Type".to_string(), "application/json".to_string());
        IncomingRequest {
            method: "POST".to_string(),
            uri: uri.to_string(),
            headers,
            body: body.as_bytes().to_vec(),
        }
    }

    #[test]
    fn test_handle_antigravity_catalog_preserve() {
        set_proxy_base_for_test("");
        let server = TestServer::new(r#"{"choices":[{"message":{"content":"ok"}}]}"#);
        set_proxy_base_for_test(&server.url());

        // Catalog request: fetchAvailableModels should preserve version
        let mut req = antigravity_req(
            "/v1internal:fetchAvailableModels",
            r#"{"model":"test","metadata":{"ideVersion":"2.11.0"}}"#,
            "antigravity/2.11.0",
        );
        let resp = handle_antigravity(&mut req).expect("handle should succeed");
        assert_eq!(resp.status, 200);

        let parsed: Value = serde_json::from_slice(&resp.body).unwrap();
        if let Some(meta) = parsed.get("metadata").and_then(Value::as_object) {
            assert_ne!(
                meta.get("ideVersion").and_then(Value::as_str),
                Some("2.33.0"),
                "catalog request should preserve 2.11.0"
            );
        }

        // Generation request should override
        let mut req2 = antigravity_req(
            "/v1internal:streamGenerateContent?alt=sse",
            r#"{"model":"gemini-3.8-flash","metadata":{"ideVersion":"2.11.0"}}"#,
            "antigravity/2.11.0",
        );
        let resp2 = handle_antigravity(&mut req2).expect("handle should succeed");
        let parsed2: Value = serde_json::from_slice(&resp2.body).unwrap();
        if let Some(meta) = parsed2.get("metadata").and_then(Value::as_object) {
            assert_eq!(
                meta.get("ideVersion").and_then(Value::as_str),
                Some("2.33.0"),
                "generation should override to 2.33.0"
            );
        }
        assert_eq!(
            req2.headers.get("User-Agent").unwrap(),
            "antigravity/2.33.0",
            "generation should override User-Agent"
        );
    }

    #[test]
    fn test_handle_kiro_remove_system_prompt() {
        set_proxy_base_for_test("");
        let server = TestServer::new(r#"{"choices":[{"message":{"content":"ok"}}]}"#);
        set_proxy_base_for_test(&server.url());

        let mut headers = HashMap::new();
        headers.insert("Content-Type".to_string(), "application/json".to_string());
        let req = IncomingRequest {
            method: "POST".to_string(),
            uri: "/v1/chat/completions".to_string(),
            headers,
            body: br#"{"model":"test-model","systemPrompt":"should be removed","messages":[{"role":"user","content":"hi"}]}"#
                .to_vec(),
        };

        let resp = handle_kiro(&req).expect("handle should succeed");
        assert_eq!(resp.status, 200);

        let captured = server.captured();
        assert!(!captured.is_empty(), "expected captured forwarded body");
        // Find the JSON body (after HTTP headers terminated by \r\n\r\n)
        let sep = captured.windows(4).position(|w| w == b"\r\n\r\n");
        let json_body = sep.map(|i| &captured[i + 4..]).unwrap_or(&captured);
        let parsed: Value = serde_json::from_slice(json_body).unwrap();
        assert!(
            !parsed.as_object().unwrap().contains_key("systemPrompt"),
            "systemPrompt should be removed"
        );
        assert_eq!(
            parsed.get("model").and_then(Value::as_str),
            Some("kiro/test-model")
        );
    }

    #[test]
    fn test_handle_kiro_inline_images() {
        set_proxy_base_for_test("");
        let server = TestServer::new(r#"{"choices":[{"message":{"content":"ok"}}]}"#);
        set_proxy_base_for_test(&server.url());

        let mut headers = HashMap::new();
        headers.insert("Content-Type".to_string(), "application/json".to_string());
        let req = IncomingRequest {
            method: "POST".to_string(),
            uri: "/v1/chat/completions".to_string(),
            headers,
            body: br#"{"model":"test-model","userInputMessage":{"content":"hello","images":[{"format":"png","source":{"bytes":"iVBORw0KGgoAAAANSUhEUgAAAAEAAAAB"}}]}}"#
                .to_vec(),
        };

        let resp = handle_kiro(&req).expect("handle should succeed");
        assert_eq!(resp.status, 200);

        let captured = server.captured();
        assert!(!captured.is_empty(), "expected captured forwarded body");
        let sep = captured.windows(4).position(|w| w == b"\r\n\r\n");
        let json_body = sep.map(|i| &captured[i + 4..]).unwrap_or(&captured);
        let parsed: Value = serde_json::from_slice(json_body).unwrap();
        let msgs = parsed.get("messages").and_then(Value::as_array).unwrap();
        assert!(!msgs.is_empty());
        let first = msgs[0].as_object().unwrap();
        let content = first.get("content").and_then(Value::as_array).unwrap();
        let found_image = content.iter().any(|c| {
            c.as_object()
                .map(|m| m.get("type") == Some(&Value::String("image_url".to_string())))
                .unwrap_or(false)
                && c.as_object()
                    .and_then(|m| m.get("image_url"))
                    .and_then(|iu| iu.get("url").and_then(Value::as_str))
                    .map(|u| u.starts_with("data:image/png;base64,"))
                    .unwrap_or(false)
        });
        assert!(found_image, "expected image_url with base64");
        // Original images should be removed from userInputMessage
        if let Some(uim) = parsed.get("userInputMessage").and_then(Value::as_object) {
            assert!(!uim.contains_key("images"), "images should be removed");
        }
    }

    #[test]
    fn test_send_error() {
        let resp = send_error(400, "bad request");
        assert_eq!(resp.status, 400);
        let parsed: Value = serde_json::from_slice(&resp.body).unwrap();
        assert_eq!(
            parsed
                .get("error")
                .and_then(Value::as_object)
                .and_then(|e| e.get("message").and_then(Value::as_str)),
            Some("bad request")
        );
        assert_eq!(
            parsed
                .get("error")
                .and_then(Value::as_object)
                .and_then(|e| e.get("type").and_then(Value::as_str)),
            Some("mitm_error")
        );
    }
}
