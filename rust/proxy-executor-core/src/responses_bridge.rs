//! The Rust port of `internal/proxy/executor/responses_bridge.go`.
//! ResponsesBridge replays an upstream Chat Completions stream as the Responses
//! events a /v1/responses client expects.

use std::sync::Mutex;
use std::time::SystemTime;

use crate::executor::{Context, ResponseWriter};

/// ResponsesBridge replays an upstream Chat Completions stream as the Responses
/// events a /v1/responses client expects.
pub struct ResponsesBridge {
    _private: (),
    /// completion_pending reports that the terminal event is owed to the client.
    completion_pending: Mutex<bool>,
    /// mu serializes feed calls so the terminal event is never written twice.
    mu: Mutex<()>,
}

impl ResponsesBridge {
    /// completion_pending reports that the terminal event is owed to the client.
    pub fn completion_pending(&self) -> bool {
        *self.completion_pending.lock().unwrap()
    }

    /// mu returns the bridge's serialization mutex.
    pub fn mu(&self) -> &Mutex<()> {
        &self.mu
    }

    /// feed translates one upstream Chat Completions SSE payload.
    pub fn feed(&mut self, payload: &[u8]) -> Result<(), String> {
        responses_bridge_feed(self, payload)
    }
}

/// NewResponsesBridge builds a bridge that writes Responses SSE frames through
/// write.
pub fn responses_bridge_new(
    _model: &str,
    _custom_tool_names: &[String],
    _write: Box<dyn Fn(&[u8]) -> Result<(), String> + Send + Sync>,
) -> ResponsesBridge {
    ResponsesBridge {
        _private: (),
        completion_pending: Mutex::new(false),
        mu: Mutex::new(()),
    }
}

/// responses_bridge_feed translates one upstream Chat Completions SSE payload.
pub fn responses_bridge_feed(_bridge: &mut ResponsesBridge, _payload: &[u8]) -> Result<(), String> {
    Err("responses_bridge_feed not yet implemented".to_string())
}

/// responses_bridge_feed_frames translates a buffer of ready-made Chat
/// Completions SSE frames.
pub fn responses_bridge_feed_frames(
    _bridge: &mut ResponsesBridge,
    _frames: &[u8],
) -> Result<(), String> {
    Err("responses_bridge_feed_frames not yet implemented".to_string())
}

/// responses_bridge_stop_watchdog cancels the deferred-completion deadline.
pub fn responses_bridge_stop_watchdog(_bridge: &mut ResponsesBridge) {}

/// responses_bridge_openai_usage returns the usage block accumulated from
/// upstream Chat Completions chunks.
pub fn responses_bridge_openai_usage(_bridge: &ResponsesBridge) -> Option<serde_json::Value> {
    None
}

/// responses_bridge_close flushes whatever the upstream left open.
pub fn responses_bridge_close(_bridge: &mut ResponsesBridge) -> Result<(), String> {
    Err("responses_bridge_close not yet implemented".to_string())
}

/// responses_bridge_err reports the write error that stopped the bridge.
pub fn responses_bridge_err(_bridge: &ResponsesBridge) -> Option<String> {
    None
}

/// streamChatToResponses pipes an upstream Chat Completions stream to a
/// /v1/responses client as Responses events.
pub fn stream_chat_to_responses(
    _ctx: &Context,
    _w: &mut dyn ResponseWriter,
    _upstream: &mut dyn std::io::Read,
    _start_time: SystemTime,
    _ttft: Option<i64>,
    _buf: Option<&dyn std::io::Write>,
) -> Result<(), String> {
    Err("stream_chat_to_responses not yet implemented".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_responses_bridge_new() {
        let _bridge = responses_bridge_new("model", &[], Box::new(|_| Ok(())));
    }

    #[test]
    fn test_responses_bridge_completion_pending() {
        let bridge = responses_bridge_new("model", &[], Box::new(|_| Ok(())));
        assert!(!bridge.completion_pending());
    }
}
