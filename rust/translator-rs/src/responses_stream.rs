//! The Rust port of `internal/translator/responses_stream.go`.
//! TranslateOpenAIToResponses replays one upstream Chat Completions chunk as a
//! slice of Responses API events.

use crate::responses_message::{
    close_message, close_reasoning, emit_reasoning_delta, emit_text_content, start_reasoning,
};
use crate::responses_state::{
    RESPONSES_STATUS_COMPLETED, RESPONSES_STATUS_INCOMPLETE, ResponsesEvent, ResponsesState,
};
use crate::responses_toolcall::{close_tool_call, emit_tool_call, to_responses_usage};
use crate::types::{OpenAIChoice, OpenAIChunk, OpenAIDelta};
use serde_json::{Value, json};

/// TranslateOpenAIToResponses replays one upstream Chat Completions chunk as a
/// slice of Responses API events. A None chunk flushes whatever is still open,
/// which is how the terminal event gets emitted once the upstream stream ends.
pub fn translate_openai_to_responses(
    chunk: Option<&OpenAIChunk>,
    s: &mut ResponsesState,
) -> Vec<ResponsesEvent> {
    match chunk {
        None => flush_responses(s),
        Some(c) => {
            // Usage is captured before the choices guard: the last OpenAI chunk carries
            // usage together with an empty choices array, and dropping it would leave
            // the client without a token count.
            if let Some(usage) = &c.usage {
                s.usage = to_responses_usage(usage);
                s.raw_usage = Some(usage.clone());
            }

            if c.choices.is_empty() {
                return Vec::new();
            }

            let mut out: Vec<ResponsesEvent> = Vec::new();

            if !s.started {
                s.started = true;
                if !c.id.is_empty() {
                    s.response_id = format!("resp_{}", c.id);
                }

                s.emit(
                    &mut out,
                    "response.created",
                    json!({
                        "type": "response.created",
                        "response": {
                            "id": s.response_id,
                            "object": "response",
                            "created_at": s.created,
                            "status": "in_progress",
                            "background": false,
                            "error": null,
                            "output": Value::Array(vec![]),
                        }
                    }),
                );

                s.emit(
                    &mut out,
                    "response.in_progress",
                    json!({
                        "type": "response.in_progress",
                        "response": {
                            "id": s.response_id,
                            "object": "response",
                            "created_at": s.created,
                            "status": "in_progress",
                        }
                    }),
                );
            }

            let choice = &c.choices[0];
            let delta = &choice.delta;

            if let Some(reasoning_text) = extract_reasoning_text(delta)
                && !reasoning_text.is_empty()
            {
                start_reasoning(s, &mut out, choice.index);
                emit_reasoning_delta(s, &mut out, &reasoning_text);
            }

            translate_content(s, &mut out, choice.clone(), delta.clone());

            // Tool calls close the answer first: they always follow the text.
            if !delta.tool_calls.is_empty() {
                close_reasoning(s, &mut out);
                close_message(s, &mut out, choice.index);
                for tc in &delta.tool_calls {
                    emit_tool_call(s, &mut out, tc);
                }
            }

            if let Some(finish_reason) = &choice.finish_reason
                && !finish_reason.is_empty()
            {
                // Remembered before the items close.
                s.finish_reason = finish_reason.clone();
                for idx in sorted_keys(&s.msg_item_added) {
                    close_message(s, &mut out, idx);
                }
                close_reasoning(s, &mut out);
                for idx in sorted_keys(&s.func_call_ids) {
                    close_tool_call(s, &mut out, idx);
                }
                // Completing here would freeze the payload before a trailing
                // chunk is parsed, so when usage is still unknown the completion
                // is deferred to the flush.
                if s.usage.is_some() || !s.flush_reaches_us {
                    send_completed(s, &mut out);
                }
                s.completion_pending = !s.completed;
            }

            out
        }
    }
}

/// translate_content turns the answer text of one chunk into events, splitting any
/// inline thinking block out as reasoning on the way through.
fn translate_content(
    s: &mut ResponsesState,
    out: &mut Vec<ResponsesEvent>,
    choice: OpenAIChoice,
    delta: OpenAIDelta,
) {
    let mut content = delta.content.clone();
    if content.is_empty() {
        return;
    }

    // Handle ``` thinking block markers
    if content.contains("```") {
        let parts: Vec<&str> = content.split("```").collect();
        if parts.len() >= 2 {
            s.in_thinking = true;
            if !parts[0].is_empty() {
                start_reasoning(s, out, choice.index);
                emit_reasoning_delta(s, out, parts[0]);
            }
            // Close reasoning after the first block
            close_reasoning(s, out);
            s.in_thinking = false;
            content = parts[1..].join("```");
        }
    }

    if s.in_thinking && !content.is_empty() {
        emit_reasoning_delta(s, out, &content);
        return;
    }

    if !content.is_empty() {
        // The answer starts, so thinking is over.
        close_reasoning(s, out);
        emit_text_content(s, out, choice.index, &content);
    }
}

/// FlushResponses closes every open item and emits the terminal response.completed.
pub fn flush_responses(s: &mut ResponsesState) -> Vec<ResponsesEvent> {
    if s.completed {
        return Vec::new();
    }

    let mut out: Vec<ResponsesEvent> = Vec::new();
    for idx in sorted_keys(&s.msg_item_added) {
        close_message(s, &mut out, idx);
    }
    close_reasoning(s, &mut out);
    for idx in sorted_keys(&s.func_call_ids) {
        close_tool_call(s, &mut out, idx);
    }
    send_completed(s, &mut out);
    out
}

/// sendCompleted emits the terminal event carrying the finished Response object.
fn send_completed(s: &mut ResponsesState, out: &mut Vec<ResponsesEvent>) {
    if s.completed {
        return;
    }
    s.completed = true;

    let (status, event) = if !s.incomplete.is_empty() {
        (
            RESPONSES_STATUS_INCOMPLETE.to_string(),
            "response.incomplete".to_string(),
        )
    } else {
        (
            RESPONSES_STATUS_COMPLETED.to_string(),
            "response.completed".to_string(),
        )
    };

    let mut response = serde_json::Map::new();
    response.insert("id".to_string(), Value::String(s.response_id.clone()));
    response.insert("object".to_string(), Value::String("response".to_string()));
    response.insert("created_at".to_string(), Value::Number(s.created.into()));
    response.insert("status".to_string(), Value::String(status));
    response.insert("background".to_string(), Value::Bool(false));
    response.insert("error".to_string(), Value::Null);
    response.insert(
        "output".to_string(),
        Value::Array(
            s.collect_completed_output_items()
                .into_iter()
                .map(Value::Object)
                .collect(),
        ),
    );
    if !s.incomplete.is_empty() {
        response.insert(
            "incomplete_details".to_string(),
            Value::Object(serde_json::Map::from_iter([(
                "reason".to_string(),
                Value::String(s.incomplete.clone()),
            )])),
        );
    }
    if let Some(usage) = &s.usage {
        response.insert(
            "usage".to_string(),
            serde_json::to_value(usage).unwrap_or(Value::Null),
        );
    }

    s.emit(
        out,
        &event,
        json!({
            "type": event,
            "response": response,
        }),
    );
}

fn sorted_keys<V>(m: &std::collections::HashMap<i32, V>) -> Vec<i32> {
    let mut keys: Vec<i32> = m.keys().copied().collect();
    keys.sort();
    keys
}

/// extract_reasoning_text pulls reasoning out of a Chat delta.
fn extract_reasoning_text(delta: &OpenAIDelta) -> Option<String> {
    if !delta.reasoning_content.is_empty() {
        return Some(delta.reasoning_content.clone());
    }
    if !delta.reason_result.is_empty() {
        return Some(delta.reason_result.clone());
    }
    if !delta.reasoning.is_empty() {
        return Some(delta.reasoning.clone());
    }
    let mut b = String::new();
    for detail in &delta.reasoning_details {
        if !detail.text.is_empty() {
            b.push_str(&detail.text);
        } else if !detail.content.is_empty() {
            b.push_str(&detail.content);
        }
    }
    if b.is_empty() { None } else { Some(b) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::responses_state::init_responses_state;
    use crate::types::OpenAIUsage;

    #[test]
    fn test_init_responses_state() {
        let state = init_responses_state("gpt-4", true);
        assert_eq!(state.model, "gpt-4");
        assert!(state.flush_reaches_us);
        assert!(!state.started);
        assert!(!state.completed);
        assert!(state.response_id.starts_with("resp_"));
        assert!(state.created > 0);
    }

    #[test]
    fn test_translate_openai_to_responses_basic() {
        let mut state = init_responses_state("gpt-4", true);
        let chunk = OpenAIChunk {
            id: "chatcmpl_123".to_string(),
            model: "gpt-4".to_string(),
            choices: vec![OpenAIChoice {
                index: 0,
                delta: OpenAIDelta {
                    role: "assistant".to_string(),
                    content: "Hello".to_string(),
                    reasoning_content: String::new(),
                    reason_result: String::new(),
                    reasoning: String::new(),
                    reasoning_details: Vec::new(),
                    tool_calls: Vec::new(),
                },
                finish_reason: None,
            }],
            usage: None,
        };

        let events = translate_openai_to_responses(Some(&chunk), &mut state);
        assert!(!events.is_empty());
        assert!(events.iter().any(|e| e.event == "response.created"));
        assert!(events.iter().any(|e| e.event == "response.in_progress"));
        assert!(
            events
                .iter()
                .any(|e| e.event == "response.output_item.added")
        );
        assert!(
            events
                .iter()
                .any(|e| e.event == "response.output_text.delta")
        );
    }

    #[test]
    fn test_translate_openai_to_responses_flush() {
        let mut state = init_responses_state("gpt-4", true);
        // First send a chunk to start the stream
        let chunk = OpenAIChunk {
            id: "chatcmpl_456".to_string(),
            model: "gpt-4".to_string(),
            choices: vec![OpenAIChoice {
                index: 0,
                delta: OpenAIDelta {
                    role: "assistant".to_string(),
                    content: "Hello".to_string(),
                    reasoning_content: String::new(),
                    reason_result: String::new(),
                    reasoning: String::new(),
                    reasoning_details: Vec::new(),
                    tool_calls: Vec::new(),
                },
                finish_reason: Some("stop".to_string()),
            }],
            usage: Some(OpenAIUsage {
                prompt_tokens: 10,
                completion_tokens: 5,
                cached_tokens: 0,
                cache_creation_input_tokens: 0,
                cache_creation_5m_input_tokens: None,
                cache_creation_1h_input_tokens: None,
                prompt_tokens_details: None,
                completion_tokens_details: None,
                prompt_cache_included: true,
            }),
        };
        let events = translate_openai_to_responses(Some(&chunk), &mut state);
        // Completion was already sent during chunk processing (usage was provided)
        assert!(!events.is_empty());
        assert!(events.iter().any(|e| e.event == "response.completed"));
        assert!(state.completed);
        // Flush after completion returns empty
        let flush_events = flush_responses(&mut state);
        assert!(flush_events.is_empty());
    }

    #[test]
    fn test_translate_openai_to_responses_none_chunk() {
        let mut state = init_responses_state("gpt-4", true);
        let events = translate_openai_to_responses(None, &mut state);
        // Flushing a fresh state emits response.completed
        assert!(!events.is_empty());
        assert!(events.iter().any(|e| e.event == "response.completed"));
        assert!(state.completed);
    }

    #[test]
    fn test_translate_openai_to_responses_empty_choices() {
        let mut state = init_responses_state("gpt-4", true);
        let chunk = OpenAIChunk {
            id: "chatcmpl_789".to_string(),
            model: "gpt-4".to_string(),
            choices: Vec::new(),
            usage: Some(OpenAIUsage {
                prompt_tokens: 5,
                completion_tokens: 3,
                cached_tokens: 0,
                cache_creation_input_tokens: 0,
                cache_creation_5m_input_tokens: None,
                cache_creation_1h_input_tokens: None,
                prompt_tokens_details: None,
                completion_tokens_details: None,
                prompt_cache_included: true,
            }),
        };
        let events = translate_openai_to_responses(Some(&chunk), &mut state);
        // Usage was captured even though choices are empty
        assert!(state.usage.is_some());
        assert!(events.is_empty());
    }

    #[test]
    fn test_sorted_keys() {
        let mut m = std::collections::HashMap::new();
        m.insert(3, true);
        m.insert(1, true);
        m.insert(2, true);
        let keys = sorted_keys(&m);
        assert_eq!(keys, vec![1, 2, 3]);
    }
}
