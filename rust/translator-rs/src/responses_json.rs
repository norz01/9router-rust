//! The Rust port of `internal/translator/responses_json.go`.
//! ChatResponseToResponses turns a non-streaming Chat Completions body into the
//! Response object a /v1/responses client expects.

use crate::responses_state::init_responses_state;
use crate::responses_stream::{flush_responses, translate_openai_to_responses};
use crate::types::{OpenAIChoice, OpenAIChunk, OpenAIDelta, OpenAIResponse};
use serde_json::Value;

/// ChatResponseToResponses turns a non-streaming Chat Completions body into the
/// Response object a /v1/responses client expects.
pub fn chat_response_to_responses(body: &[u8]) -> Result<Vec<u8>, String> {
    let chat: OpenAIResponse = serde_json::from_slice(body)
        .map_err(|e| format!("translator.ChatResponseToResponses: {}", e))?;

    let mut state = init_responses_state(&chat.model, false);
    let chunk = synthetic_chunk(&chat);
    let mut events = translate_openai_to_responses(Some(&chunk), &mut state);
    events.extend(flush_responses(&mut state));

    let response = completed_response(&events);
    let response = response.ok_or_else(|| {
        "translator.ChatResponseToResponses: no response.completed produced".to_string()
    })?;
    let out = serde_json::to_vec(&response)
        .map_err(|e| format!("translator.ChatResponseToResponses: {}", e))?;
    Ok(out)
}

/// syntheticChunk folds a whole Chat Completions answer into the one chunk shape
/// the streaming translator consumes.
fn synthetic_chunk(chat: &OpenAIResponse) -> OpenAIChunk {
    let mut chunk = OpenAIChunk {
        id: chat.id.clone(),
        model: chat.model.clone(),
        choices: Vec::new(),
        usage: chat.usage.clone(),
    };
    if !chat.choices.is_empty() {
        let choice = &chat.choices[0];
        chunk.choices = vec![OpenAIChoice {
            index: choice.index,
            delta: OpenAIDelta {
                role: choice.message.role.clone(),
                content: choice.message.content.clone(),
                reasoning_content: choice.message.reasoning_content.clone(),
                reason_result: choice.message.reason_result.clone(),
                reasoning: choice.message.reasoning.clone(),
                reasoning_details: Vec::new(),
                tool_calls: choice.message.tool_calls.clone(),
            },
            finish_reason: choice.finish_reason.clone(),
        }];
    }
    chunk
}

/// completedResponse picks the terminal Response object out of the replayed events.
pub fn completed_response(events: &[crate::responses_state::ResponsesEvent]) -> Option<Value> {
    for ev in events {
        if ev.event != "response.completed" && ev.event != "response.incomplete" {
            continue;
        }
        if let Some(serde_json::Value::Object(response)) = ev.data.get("response") {
            return Some(Value::Object(response.clone()));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_chat_response_to_responses_basic() {
        let body = br#"{
            "id": "chatcmpl_abc",
            "model": "gpt-4",
            "choices": [{
                "index": 0,
                "message": {
                    "role": "assistant",
                    "content": "Hello, world!"
                },
                "finish_reason": "stop"
            }],
            "usage": {
                "prompt_tokens": 10,
                "completion_tokens": 5
            }
        }"#;
        let result = chat_response_to_responses(body);
        assert!(result.is_ok());
        let response = result.unwrap();
        let parsed: Value = serde_json::from_slice(&response).unwrap();
        assert_eq!(parsed["object"], "response");
        assert_eq!(parsed["status"], "completed");
        assert_eq!(parsed["usage"]["prompt_tokens"], 10);
        assert_eq!(parsed["usage"]["completion_tokens"], 5);
    }

    #[test]
    fn test_chat_response_to_responses_invalid_json() {
        let body = b"not json";
        let result = chat_response_to_responses(body);
        assert!(result.is_err());
    }

    #[test]
    fn test_chat_response_to_responses_with_tool_call() {
        let body = br#"{
            "id": "chatcmpl_def",
            "model": "gpt-4",
            "choices": [{
                "index": 0,
                "message": {
                    "role": "assistant",
                    "content": "",
                    "tool_calls": [{
                        "id": "call_123",
                        "type": "function",
                        "function": {
                            "name": "my_tool",
                            "arguments": "{\"query\": \"hello\"}"
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }]
        }"#;
        let result = chat_response_to_responses(body);
        assert!(result.is_ok());
        let response = result.unwrap();
        let parsed: Value = serde_json::from_slice(&response).unwrap();
        assert_eq!(parsed["status"], "completed");
        let output = parsed["output"].as_array().unwrap();
        assert_eq!(output.len(), 1);
        assert_eq!(output[0]["type"], "function_call");
    }

    #[test]
    fn test_completed_response_from_events() {
        use crate::responses_state::ResponsesEvent;
        let mut state = init_responses_state("gpt-4", true);
        let mut events: Vec<ResponsesEvent> = Vec::new();
        state.emit(
            &mut events,
            "response.completed",
            serde_json::Value::Object(
                serde_json::json!({
                    "type": "response.completed",
                    "response": {
                        "id": "resp_123",
                        "status": "completed"
                    }
                })
                .as_object()
                .unwrap()
                .clone(),
            ),
        );
        let result = completed_response(&events);
        assert!(result.is_some());
        let response = result.unwrap();
        assert_eq!(response["id"], "resp_123");
        assert_eq!(response["status"], "completed");
    }

    #[test]
    fn test_completed_response_no_terminal() {
        use crate::responses_state::ResponsesEvent;
        let mut state = init_responses_state("gpt-4", true);
        let mut events: Vec<ResponsesEvent> = Vec::new();
        state.emit(
            &mut events,
            "response.created",
            serde_json::Value::Object(
                serde_json::json!({
                    "type": "response.created",
                    "response": {"id": "resp_123"}
                })
                .as_object()
                .unwrap()
                .clone(),
            ),
        );
        let result = completed_response(&events);
        assert!(result.is_none());
    }
}
