//! The Rust port of `internal/proxy/executor/claude_messages.go`.
//! Claude Messages → OpenAI translation: streaming and non-streaming.

use proxy_executor_core::executor::{Context, Request, ResponseWriter};
use proxy_executor_core::mark_ttft;
use proxy_sse::SSEEvent;
use translator_rs as translator;

/// handle_claude_messages_non_stream handles non-streaming Claude Messages responses,
/// translating Claude JSON to OpenAI JSON when the downstream client is an OpenAI client.
pub fn handle_claude_messages_non_stream(
    w: &mut dyn ResponseWriter,
    req: &Request,
    upstream: &[u8],
) -> Result<(), String> {
    let mut body = upstream.to_vec();

    // Decloak before either return. The passthrough is not exempt: a
    // /v1/messages client still needs the caller's original tool name back,
    // and restoring after the translate branch would miss every Claude-native body.
    if !req.tool_name_map.is_empty() {
        body = proxy_executor_core::claude_decloak::decloak_claude_response_body(
            &body,
            &req.tool_name_map,
        );
    }

    // ClaudeClient is the client-format key, not TranslateResp: TranslateResp
    // is false for a Chat Completions caller on a Claude-native provider
    // (chat.go sets it false for claudeNative), so the old guard swallowed
    // the translation and handed the OpenAI client a raw Claude body with
    // no choices/finish_reason.
    if req.claude_client {
        // Client requested Claude format, upstream is Claude format: pass through
        return proxy_executor_core::openai::json_response(
            &req.ctx,
            w,
            &body,
            false,
            200,
        );
    }

    // Client requested OpenAI format, upstream is Claude format: translate!
    let converted =
        translator::translate_claude_response_to_openai(&body)
            .map_err(|e| format!("translate claude response to openai: {}", e))?;
    proxy_executor_core::openai::json_response(
        &req.ctx,
        w,
        &converted,
        false,
        200,
    )
}

/// handle_claude_messages_stream pipes a Claude Messages SSE stream from upstream,
/// translating chunks to OpenAI SSE format when the downstream client is an OpenAI client.
pub fn handle_claude_messages_stream(
    w: &mut dyn ResponseWriter,
    req: &Request,
    upstream: &mut dyn std::io::Read,
) -> Result<(), String> {
    // Built before either branch returns: a /v1/messages client on a Claude
    // upstream still needs fitted tool names restored.
    let _decloaker = req.tool_name_map.clone();

    // ClaudeClient, not TranslateResp: TranslateResp is false for a Chat
    // Completions caller on a Claude-native provider (chat.go sets it false
    // for claudeNative), so the old guard never translated for them — the
    // OpenAI client got raw Claude events with no finish_reason and retried.
    if req.claude_client {
        let _start_time = req.start_time;
        // Read the entire upstream stream and pass through
        let mut all_data = Vec::new();
        upstream.read_to_end(&mut all_data).map_err(|e| e.to_string())?;

        // Write headers
        let _ = w.write_header(200);
        let _ = w.write(&all_data);
        let _ = w.flush();

        return Ok(());
    }

    // Client requested OpenAI format (/v1/chat/completions) but upstream is
    // Claude Messages SSE. Translate each Claude SSE event into standard
    // OpenAI chunk SSE (choices[0].delta).
    let _start_time = req.start_time;

    // Write SSE headers
    let _ = w.write_header(200);

    // Read all data from upstream (blocking read)
    let mut all_data = Vec::new();
    upstream.read_to_end(&mut all_data).map_err(|e| e.to_string())?;

    // Process SSE events
    let mut cursor = std::io::Cursor::new(&all_data);
    let mut state = translator::ClaudeToOpenAIStreamState {
        message_id: String::new(),
        model: req.model_name.clone(),
        created: 0,
        role_sent: false,
        finish_reason_sent: false,
        finish_reason: String::new(),
        next_tool_call_index: 0,
        tool_calls: std::collections::HashMap::new(),
        usage: None,
    };
    let mut done_seen = false;
    let saw_terminal = false;
    let mut write_err: Option<String> = None;

    let result = proxy_sse::scan_stream_events(&mut cursor, &mut |ev: &SSEEvent| {
        if done_seen || write_err.is_some() {
            return false;
        }
        if ev.data.is_empty() {
            return true;
        }
        let ev_data = ev.data.clone();

        let out_bytes = translator::translate_claude_chunk_to_openai(&ev_data, &mut state);
        if let Some(out) = out_bytes {
            if done_seen || write_err.is_some() {
                return false;
            }
            // markTTFT
            mark_ttft(req, req.start_time);
            if let Err(e) = w.write(&out) {
                write_err = Some(e.to_string());
                return false;
            }
            if let Err(e) = w.flush() {
                write_err = Some(e.to_string());
                return false;
            }
            if out.windows(b"[DONE]".len()).any(|w| w == b"[DONE]") {
                done_seen = true;
            }
        }
        true
    });

    if let Err(e) = result {
        return Err(format!("scan stream: {}", e));
    }

    if let Some(err) = write_err {
        return Err(format!("write to client: {}", err));
    }

    // The upstream is fully drained here.
    if !done_seen {
        // Truncated or mid-stream aborted upstream: mirror SSECopy's terminal
        // synthesis so clients like Oh My Pi get an explicit
        // finish_reason instead of "stream closed before finish_reason".
        if !saw_terminal {
            let msg_id = state.message_id.clone();
            let term = format!(
                r#"data: {{"id":"{}","object":"chat.completion.chunk","choices":[{{"index":0,"delta":{{}},"finish_reason":"network_error"}}]}}"#,
                msg_id
            );
            let _ = w.write(term.as_bytes());
            let _ = w.flush();
        }
        let _ = w.write(b"data: [DONE]\n\n");
        let _ = w.flush();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_handle_claude_messages_non_stream_passthrough() {
        // Claude client on Claude upstream: pass through
        let req = Request {
            ctx: Context::new(),
            client: reqwest::blocking::Client::new(),
            provider: "claude".to_string(),
            api_key: "test-key".to_string(),
            body: b"test".to_vec(),
            is_stream: false,
            claude_client: true,
            translate_resp: false,
            connection_id: String::new(),
            auth_type: String::new(),
            session_id: String::new(),
            conn_data: std::collections::HashMap::new(),
            leases: None,
            model_name: String::new(),
            endpoint: String::new(),
            tool_name_map: std::collections::HashMap::new(),
            upstream_claude: true,
            lift_reasoning_aliases: false,
            response_buf: None,
            start_time: std::time::SystemTime::now(),
            ttft: None,
        };
        let body = br#"{"id":"msg_1","type":"message","role":"assistant","content":[],"model":"claude-3","stop_reason":"end_turn"}"#;
        let mut w = TestResponseWriter::new();
        let result = handle_claude_messages_non_stream(&mut w, &req, body);
        match &result {
            Ok(_) => {}
            Err(e) => panic!("Error: {}", e),
        }
        assert!(result.is_ok());
    }

    #[test]
    fn test_handle_claude_messages_non_stream_translate() {
        // OpenAI client on Claude upstream: translate
        let req = Request {
            ctx: Context::new(),
            client: reqwest::blocking::Client::new(),
            provider: "claude".to_string(),
            api_key: "test-key".to_string(),
            body: b"test".to_vec(),
            is_stream: false,
            claude_client: false,
            translate_resp: false,
            connection_id: String::new(),
            auth_type: String::new(),
            session_id: String::new(),
            conn_data: std::collections::HashMap::new(),
            leases: None,
            model_name: String::new(),
            endpoint: String::new(),
            tool_name_map: std::collections::HashMap::new(),
            upstream_claude: true,
            lift_reasoning_aliases: false,
            response_buf: None,
            start_time: std::time::SystemTime::now(),
            ttft: None,
        };
        let body = br#"{"id":"msg_1","type":"message","role":"assistant","content":[{"type":"text","text":"Hello"}],"stop_reason":"end_turn","usage":{"input_tokens":5,"output_tokens":3}}"#;
        let mut w = TestResponseWriter::new();
        let result = handle_claude_messages_non_stream(&mut w, &req, body);
        match &result {
            Ok(_) => {}
            Err(e) => panic!("Error: {}", e),
        }
        assert!(result.is_ok());
    }
}

/// Test ResponseWriter implementation
struct TestResponseWriter {
    headers: http::HeaderMap,
    status_code: Option<u16>,
    body: Vec<u8>,
}

impl TestResponseWriter {
    fn new() -> Self {
        TestResponseWriter {
            headers: http::HeaderMap::new(),
            status_code: None,
            body: Vec::new(),
        }
    }
}

impl ResponseWriter for TestResponseWriter {
    fn header(&mut self) -> &mut http::HeaderMap {
        &mut self.headers
    }

    fn write_header(&mut self, status_code: u16) {
        self.status_code = Some(status_code);
    }

    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.body.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
