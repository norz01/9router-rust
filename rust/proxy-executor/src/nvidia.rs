//! The Rust port of `internal/proxy/executor/nvidia.go`.
//! ForwardNvidia normalizes assistant reasoning aliases before forwarding
//! to NVIDIA NIM, avoiding NIM's duplicate-field 400 when clients send both.
//! Port of upstream open-sse/translator/concerns/paramSupport.js (PR #5247).

use crate::{Request, ResponseWriter};

/// ForwardNvidia normalizes assistant reasoning aliases before forwarding
/// to NVIDIA NIM, avoiding NIM's duplicate-field 400 when clients send both.
pub fn forward_nvidia(w: &mut dyn ResponseWriter, req: &Request) -> Result<(), String> {
    let body = if !req.body.is_empty() {
        normalize_nvidia_reasoning(&req.body)
    } else {
        req.body.clone()
    };
    let req = Request {
        ctx: req.ctx.clone(),
        client: req.client.clone(),
        provider: req.provider.clone(),
        api_key: req.api_key.clone(),
        body,
        is_stream: req.is_stream,
        claude_client: req.claude_client,
        translate_resp: req.translate_resp,
        connection_id: req.connection_id.clone(),
        auth_type: req.auth_type.clone(),
        session_id: req.session_id.clone(),
        conn_data: req.conn_data.clone(),
        leases: req.leases.clone(),
        model_name: req.model_name.clone(),
        endpoint: req.endpoint.clone(),
        tool_name_map: req.tool_name_map.clone(),
        upstream_claude: req.upstream_claude,
        lift_reasoning_aliases: req.lift_reasoning_aliases,
        response_buf: None,
        start_time: req.start_time,
        ttft: req.ttft,
    };
    super::forward_openai(w, &req)
}

/// normalizeNvidiaReasoning normalizes assistant-message `reasoning` aliases
/// to `reasoning_content` and removes `reasoning` to prevent duplicate-field
/// deserialization errors in NVIDIA NIM.
fn normalize_nvidia_reasoning(raw: &[u8]) -> Vec<u8> {
    let mut body: serde_json::Value = match serde_json::from_slice(raw) {
        Ok(v) => v,
        Err(_) => return raw.to_vec(),
    };

    let mut modified = false;
    if let Some(msgs) = body.get_mut("messages").and_then(|v| v.as_array_mut()) {
        for item in msgs.iter_mut() {
            let msg = match item.as_object_mut() {
                Some(m) => m,
                None => continue,
            };
            let role = msg.get("role").and_then(|v| v.as_str()).unwrap_or("");
            if role != "assistant" {
                continue;
            }

            let alias_val = msg.get("reasoning");
            if alias_val.is_none() {
                continue;
            }

            let canonical_val = msg.get("reasoning_content");
            let canonical_empty = canonical_val
                .is_none_or(|v| v.is_null() || v.as_str().is_none_or(|s| s.trim().is_empty()));

            if canonical_empty {
                msg.insert("reasoning_content".to_string(), alias_val.cloned().unwrap());
            }
            msg.remove("reasoning");
            modified = true;
        }
    }

    if !modified {
        return raw.to_vec();
    }

    serde_json::to_vec(&body).unwrap_or_else(|_| raw.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_nvidia_reasoning() {
        let body = r#"{"messages":[{"role":"assistant","reasoning":"thinking about it","content":"hello"}]}"#;
        let result = normalize_nvidia_reasoning(body.as_bytes());
        let result_str = String::from_utf8_lossy(&result);
        assert!(result_str.contains("reasoning_content"));
        assert!(!result_str.contains("\"reasoning\""));
    }

    #[test]
    fn test_normalize_nvidia_reasoning_no_alias() {
        let body = r#"{"messages":[{"role":"assistant","content":"hello"}]}"#;
        let result = normalize_nvidia_reasoning(body.as_bytes());
        assert_eq!(result, body.as_bytes());
    }

    #[test]
    fn test_normalize_nvidia_reasoning_non_assistant() {
        let body = r#"{"messages":[{"role":"user","reasoning":"thinking","content":"hello"}]}"#;
        let result = normalize_nvidia_reasoning(body.as_bytes());
        assert_eq!(result, body.as_bytes());
    }
}
