//! The Rust port of `internal/translator/responses_message.go`.
//! Reasoning and message output item handling for the Responses bridge.

use crate::responses_state::{
    RESPONSES_ASSISTANT_ROLE, RESPONSES_ITEM_MESSAGE, RESPONSES_ITEM_OUTPUT_TEXT,
    RESPONSES_ITEM_REASONING, RESPONSES_ITEM_SUMMARY_TEXT, RESPONSES_PREFIX_MESSAGE,
    RESPONSES_PREFIX_REASONING_ITEM, ResponsesState,
};
use serde_json::{Value, json};

/// startReasoning opens a reasoning output item on first use, so a stream that
/// reasons before answering gets its summary part announced exactly once.
pub fn start_reasoning(
    state: &mut ResponsesState,
    out: &mut Vec<crate::responses_state::ResponsesEvent>,
    idx: i32,
) {
    if !state.reasoning_id.is_empty() {
        return;
    }
    state.reasoning_id = format!(
        "{}_{}_{}",
        RESPONSES_PREFIX_REASONING_ITEM, state.response_id, idx
    );
    state.reasoning_index = idx;

    state.emit(
        out,
        "response.output_item.added",
        json!({
            "type": "response.output_item.added",
            "output_index": idx,
            "item": {
                "id": state.reasoning_id,
                "type": RESPONSES_ITEM_REASONING,
                "summary": Value::Array(vec![]),
            }
        }),
    );

    state.emit(
        out,
        "response.reasoning_summary_part.added",
        json!({
            "type": "response.reasoning_summary_part.added",
            "item_id": state.reasoning_id,
            "output_index": idx,
            "summary_index": 0,
            "part": {
                "type": RESPONSES_ITEM_SUMMARY_TEXT,
                "text": "",
            }
        }),
    );
    state.reasoning_part_added = true;
}

/// emitReasoningDelta streams a slice of reasoning text.
pub fn emit_reasoning_delta(
    state: &mut ResponsesState,
    out: &mut Vec<crate::responses_state::ResponsesEvent>,
    text: &str,
) {
    if text.is_empty() {
        return;
    }
    state.reasoning_buf.push_str(text);
    state.emit(
        out,
        "response.reasoning_summary_text.delta",
        json!({
            "type": "response.reasoning_summary_text.delta",
            "item_id": state.reasoning_id,
            "output_index": state.reasoning_index,
            "summary_index": 0,
            "delta": text,
        }),
    );
}

/// closeReasoning finalizes the reasoning item. Idempotent: the answer text and
/// the finish frame both call it.
pub fn close_reasoning(
    state: &mut ResponsesState,
    out: &mut Vec<crate::responses_state::ResponsesEvent>,
) {
    if state.reasoning_id.is_empty() || state.reasoning_done {
        return;
    }
    state.reasoning_done = true;

    state.emit(
        out,
        "response.reasoning_summary_text.done",
        json!({
            "type": "response.reasoning_summary_text.done",
            "item_id": state.reasoning_id,
            "output_index": state.reasoning_index,
            "summary_index": 0,
            "text": state.reasoning_buf,
        }),
    );

    state.emit(
        out,
        "response.reasoning_summary_part.done",
        json!({
            "type": "response.reasoning_summary_part.done",
            "item_id": state.reasoning_id,
            "output_index": state.reasoning_index,
            "summary_index": 0,
            "part": {
                "type": RESPONSES_ITEM_SUMMARY_TEXT,
                "text": state.reasoning_buf,
            }
        }),
    );

    let item = serde_json::Map::from_iter([
        ("id".to_string(), Value::String(state.reasoning_id.clone())),
        (
            "type".to_string(),
            Value::String(RESPONSES_ITEM_REASONING.to_string()),
        ),
        (
            "summary".to_string(),
            Value::Array(vec![Value::Object(serde_json::Map::from_iter([
                (
                    "type".to_string(),
                    Value::String(RESPONSES_ITEM_SUMMARY_TEXT.to_string()),
                ),
                (
                    "text".to_string(),
                    Value::String(state.reasoning_buf.clone()),
                ),
            ]))]),
        ),
    ]);

    state.emit(
        out,
        "response.output_item.done",
        json!({
            "type": "response.output_item.done",
            "output_index": state.reasoning_index,
            "item": item,
        }),
    );
    state.record_completed_output_item(state.reasoning_index, item);
}

/// emitTextContent streams answer text, lazily opening the message item and its
/// content part so a tool-only turn never announces an empty message.
pub fn emit_text_content(
    state: &mut ResponsesState,
    out: &mut Vec<crate::responses_state::ResponsesEvent>,
    idx: i32,
    content: &str,
) {
    if !state.msg_item_added.get(&idx).copied().unwrap_or(false) {
        state.msg_item_added.insert(idx, true);
        state.emit(
            out,
            "response.output_item.added",
            json!({
                "type": "response.output_item.added",
                "output_index": idx,
                "item": {
                    "id": message_item_id(state, idx),
                    "type": RESPONSES_ITEM_MESSAGE,
                    "content": Value::Array(vec![]),
                    "role": RESPONSES_ASSISTANT_ROLE,
                }
            }),
        );
    }

    if !state.msg_content_added.get(&idx).copied().unwrap_or(false) {
        state.msg_content_added.insert(idx, true);
        state.emit(
            out,
            "response.content_part.added",
            json!({
                "type": "response.content_part.added",
                "item_id": message_item_id(state, idx),
                "output_index": idx,
                "content_index": 0,
                "part": {
                    "type": RESPONSES_ITEM_OUTPUT_TEXT,
                    "annotations": Value::Array(vec![]),
                    "logprobs": Value::Array(vec![]),
                    "text": "",
                }
            }),
        );
    }

    state.emit(
        out,
        "response.output_text.delta",
        json!({
            "type": "response.output_text.delta",
            "item_id": message_item_id(state, idx),
            "output_index": idx,
            "content_index": 0,
            "delta": content,
            "logprobs": Value::Array(vec![]),
        }),
    );

    *state.msg_text_buf.entry(idx).or_default() += content;
}

/// closeMessage finalizes the message item carrying the buffered answer text.
pub fn close_message(
    state: &mut ResponsesState,
    out: &mut Vec<crate::responses_state::ResponsesEvent>,
    idx: i32,
) {
    if !state.msg_item_added.get(&idx).copied().unwrap_or(false)
        || state.msg_item_done.get(&idx).copied().unwrap_or(false)
    {
        return;
    }
    state.msg_item_done.insert(idx, true);

    let full_text = state.msg_text_buf.get(&idx).cloned().unwrap_or_default();

    state.emit(
        out,
        "response.output_text.done",
        json!({
            "type": "response.output_text.done",
            "item_id": message_item_id(state, idx),
            "output_index": idx,
            "content_index": 0,
            "text": full_text,
            "logprobs": Value::Array(vec![]),
        }),
    );

    state.emit(
        out,
        "response.content_part.done",
        json!({
            "type": "response.content_part.done",
            "item_id": message_item_id(state, idx),
            "output_index": idx,
            "content_index": 0,
            "part": {
                "type": RESPONSES_ITEM_OUTPUT_TEXT,
                "annotations": Value::Array(vec![]),
                "logprobs": Value::Array(vec![]),
                "text": full_text,
            }
        }),
    );

    let item = serde_json::Map::from_iter([
        ("id".to_string(), Value::String(message_item_id(state, idx))),
        (
            "type".to_string(),
            Value::String(RESPONSES_ITEM_MESSAGE.to_string()),
        ),
        (
            "content".to_string(),
            Value::Array(vec![Value::Object(serde_json::Map::from_iter([
                (
                    "type".to_string(),
                    Value::String(RESPONSES_ITEM_OUTPUT_TEXT.to_string()),
                ),
                ("annotations".to_string(), Value::Array(vec![])),
                ("logprobs".to_string(), Value::Array(vec![])),
                ("text".to_string(), Value::String(full_text.clone())),
            ]))]),
        ),
        (
            "role".to_string(),
            Value::String(RESPONSES_ASSISTANT_ROLE.to_string()),
        ),
    ]);

    state.emit(
        out,
        "response.output_item.done",
        json!({
            "type": "response.output_item.done",
            "output_index": idx,
            "item": item,
        }),
    );
    state.record_completed_output_item(idx, item);
}

pub fn message_item_id(state: &ResponsesState, idx: i32) -> String {
    format!("{}_{}_{}", RESPONSES_PREFIX_MESSAGE, state.response_id, idx)
}
