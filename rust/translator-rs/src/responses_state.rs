//! The Rust port of `internal/translator/responses_state.go`.
//! ResponsesState carries per-stream translation state for one upstream Chat
//! Completions stream being replayed as Responses API events.

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

// Responses API item type discriminators. Mirrors upstream
// open-sse/translator/schema/blocks.js RESPONSES_ITEM.
pub const RESPONSES_ITEM_MESSAGE: &str = "message";
pub const RESPONSES_ITEM_FUNCTION_CALL: &str = "function_call";
pub const RESPONSES_ITEM_CUSTOM_TOOL_CALL: &str = "custom_tool_call";
pub const RESPONSES_ITEM_REASONING: &str = "reasoning";
pub const RESPONSES_ITEM_OUTPUT_TEXT: &str = "output_text";
pub const RESPONSES_ITEM_SUMMARY_TEXT: &str = "summary_text";
pub const RESPONSES_ASSISTANT_ROLE: &str = "assistant";
pub const RESPONSES_PREFIX_FUNCTION_CALL: &str = "fc";
pub const RESPONSES_PREFIX_CUSTOM_TOOL: &str = "ctc";
pub const RESPONSES_PREFIX_MESSAGE: &str = "msg";
pub const RESPONSES_PREFIX_REASONING_ITEM: &str = "rs";

// Responses API terminal statuses.
pub const RESPONSES_STATUS_COMPLETED: &str = "completed";
pub const RESPONSES_STATUS_INCOMPLETE: &str = "incomplete";

// responsesIncompleteToolArguments is the incomplete_details.reason reported
// when a tool call closed with arguments that do not parse as JSON.
pub const RESPONSES_INCOMPLETE_TOOL_ARGUMENTS: &str = "tool_call_arguments_incomplete";

// responsesIncompleteMaxOutputTokens is upstream's own reason for a turn the
// output limit cut short, used when finish_reason says the truncation was
// "length" rather than a dropped stream.
pub const RESPONSES_INCOMPLETE_MAX_OUTPUT_TOKENS: &str = "max_output_tokens";

/// ResponsesEvent is one server-sent event of the OpenAI Responses API stream:
/// the wire `event:` name plus the JSON object that follows in `data:`.
#[derive(Debug, Clone)]
pub struct ResponsesEvent {
    pub event: String,
    pub data: serde_json::Map<String, serde_json::Value>,
}

/// ResponsesInputDetails carries Responses-shaped prompt token detail.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ResponsesInputDetails {
    pub cached_tokens: i32,
}

/// ResponsesOutputDetails carries Responses-shaped completion token detail.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ResponsesOutputDetails {
    pub reasoning_tokens: i32,
}

/// ResponsesUsage is the usage shape the Responses API expects.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ResponsesUsage {
    pub input_tokens: i32,
    pub output_tokens: i32,
    pub total_tokens: i32,
    #[serde(skip_serializing_if = "is_zero")]
    pub prompt_tokens: i32,
    #[serde(skip_serializing_if = "is_zero")]
    pub completion_tokens: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_tokens_details: Option<ResponsesInputDetails>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_tokens_details: Option<ResponsesInputDetails>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_tokens_details: Option<ResponsesOutputDetails>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completion_tokens_details: Option<ResponsesOutputDetails>,
    #[serde(skip_serializing_if = "is_zero")]
    pub cached_tokens: i32,
    #[serde(skip_serializing_if = "is_zero")]
    pub cache_read_input_tokens: i32,
}

fn is_zero(v: &i32) -> bool {
    *v == 0
}

/// ResponsesState carries the per-stream translation state for one upstream
/// Chat Completions stream being replayed as Responses API events.
#[derive(Debug, Clone, Default)]
pub struct ResponsesState {
    pub seq: i64,
    pub response_id: String,
    pub created: i64,
    pub model: String,
    pub started: bool,
    pub completed: bool,

    /// FlushReachesUs is true when this translator sits on the direct route and
    /// therefore does see the terminal null chunk.
    pub flush_reaches_us: bool,

    /// CompletionPending reports that finish_reason closed the answer but
    /// response.completed is still being held back waiting for the usage
    /// trailer.
    pub completion_pending: bool,

    /// Incomplete records the reason the turn cannot be reported as completed.
    pub incomplete: String,

    /// FinishReason is the upstream Chat finish_reason of the chunk that closed
    /// the answer.
    pub finish_reason: String,

    pub msg_text_buf: HashMap<i32, String>,
    pub msg_item_added: HashMap<i32, bool>,
    pub msg_content_added: HashMap<i32, bool>,
    pub msg_item_done: HashMap<i32, bool>,

    pub reasoning_id: String,
    pub reasoning_index: i32,
    pub reasoning_buf: String,
    pub reasoning_part_added: bool,
    pub reasoning_done: bool,
    pub in_thinking: bool,

    pub func_args_buf: HashMap<i32, String>,
    pub func_names: HashMap<i32, String>,
    pub func_call_ids: HashMap<i32, String>,
    pub func_item_added: HashMap<i32, bool>,
    pub func_args_done: HashMap<i32, bool>,
    pub func_item_done: HashMap<i32, bool>,

    pub custom_tool_names: HashMap<String, bool>,

    pub usage: Option<ResponsesUsage>,
    pub raw_usage: Option<crate::types::OpenAIUsage>,

    pub completed_output_items: HashMap<i32, serde_json::Map<String, serde_json::Value>>,
}

/// InitResponsesState builds the translation state for one stream.
pub fn init_responses_state(model: &str, flush_reaches_us: bool) -> ResponsesState {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    ResponsesState {
        created: now.as_secs() as i64,
        model: model.to_string(),
        response_id: format!("resp_{}", now.as_millis()),
        flush_reaches_us,
        reasoning_index: -1,
        ..Default::default()
    }
}

/// emit appends one event, stamping it with the next sequence number.
impl ResponsesState {
    pub fn emit(
        &mut self,
        out: &mut Vec<ResponsesEvent>,
        event_type: &str,
        data: serde_json::Value,
    ) {
        self.seq += 1;
        let mut data_map = match data {
            serde_json::Value::Object(m) => m,
            _ => serde_json::Map::new(),
        };
        data_map.insert(
            "sequence_number".to_string(),
            serde_json::Value::Number(self.seq.into()),
        );
        out.push(ResponsesEvent {
            event: event_type.to_string(),
            data: data_map,
        });
    }

    /// FormatResponsesSSE renders one event as an SSE frame.
    pub fn format_responses_sse(ev: &ResponsesEvent) -> String {
        format_sse_event(&ev.event, &ev.data)
    }

    /// FormatResponsesFailedSSE formats a terminal response.failed event.
    pub fn format_responses_failed_sse(
        err_data: &serde_json::Map<String, serde_json::Value>,
    ) -> String {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let mut data = serde_json::Map::new();
        data.insert(
            "type".to_string(),
            serde_json::Value::String("response.failed".to_string()),
        );
        let mut response = serde_json::Map::new();
        response.insert(
            "id".to_string(),
            serde_json::Value::String(format!("resp_{}", now.as_millis())),
        );
        response.insert(
            "status".to_string(),
            serde_json::Value::String("failed".to_string()),
        );
        response.insert(
            "error".to_string(),
            serde_json::Value::Object(err_data.clone()),
        );
        data.insert("response".to_string(), serde_json::Value::Object(response));
        format_sse_event("response.failed", &data)
    }

    /// SetCustomToolNames marks which function names are freeform custom tools.
    pub fn set_custom_tool_names(&mut self, names: &[String]) {
        self.custom_tool_names = HashMap::with_capacity(names.len());
        for name in names {
            self.custom_tool_names.insert(name.clone(), true);
            let trimmed = name.trim_start_matches("functions.");
            self.custom_tool_names.insert(trimmed.to_string(), true);
        }
    }

    /// isCustomTool reports whether a function name is a freeform custom tool.
    pub fn is_custom_tool(&self, name: &str) -> bool {
        if name.is_empty() {
            return false;
        }
        self.custom_tool_names.contains_key(name)
            || self
                .custom_tool_names
                .contains_key(name.trim_start_matches("functions."))
    }

    /// recordCompletedOutputItem remembers a finished item for response.completed.
    pub fn record_completed_output_item(
        &mut self,
        output_index: i32,
        item: serde_json::Map<String, serde_json::Value>,
    ) {
        self.completed_output_items.insert(output_index, item);
    }

    /// collectCompletedOutputItems returns the recorded items ordered by output_index.
    pub fn collect_completed_output_items(
        &self,
    ) -> Vec<serde_json::Map<String, serde_json::Value>> {
        if self.completed_output_items.is_empty() {
            return Vec::new();
        }
        let mut keys: Vec<i32> = self.completed_output_items.keys().copied().collect();
        keys.sort();
        keys.iter()
            .filter_map(|k| self.completed_output_items.get(k).cloned())
            .collect()
    }
}

/// sorted_int_keys returns map keys ascending.
#[allow(dead_code)]
fn sorted_int_keys<V>(m: &HashMap<i32, V>) -> Vec<i32> {
    let mut keys: Vec<i32> = m.keys().copied().collect();
    keys.sort();
    keys
}

fn format_sse_event(event_type: &str, data: &serde_json::Map<String, serde_json::Value>) -> String {
    let payload = serde_json::to_string(data).unwrap_or_default();
    format!("event: {}\ndata: {}\n\n", event_type, payload)
}
