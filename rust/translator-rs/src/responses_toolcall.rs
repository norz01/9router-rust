//! The Rust port of `internal/translator/responses_toolcall.go` and `responses_usage.go`.
//! Tool-call output item handling and usage conversion for the Responses bridge.

use crate::responses_state::{
    RESPONSES_INCOMPLETE_MAX_OUTPUT_TOKENS, RESPONSES_INCOMPLETE_TOOL_ARGUMENTS,
    RESPONSES_ITEM_CUSTOM_TOOL_CALL, RESPONSES_ITEM_FUNCTION_CALL, RESPONSES_PREFIX_CUSTOM_TOOL,
    RESPONSES_PREFIX_FUNCTION_CALL, ResponsesState,
};
use crate::types::OpenAIUsage;
use serde_json::{Value, json};

/// emitToolCall streams one tool-call fragment. Some OpenAI-compatible providers
/// split the call id and the function name across separate chunks, so the item is
/// only announced once both halves are known.
pub fn emit_tool_call(
    state: &mut ResponsesState,
    out: &mut Vec<crate::responses_state::ResponsesEvent>,
    tc: &crate::types::OpenAIToolCallStream,
) {
    let mut tc_idx = 0;
    if let Some(idx) = tc.index {
        tc_idx = idx;
    }

    let mut func_name = String::new();
    if let Some(f) = &tc.function {
        func_name = f.name.clone();
    }

    if !func_name.is_empty() {
        state.func_names.insert(tc_idx, func_name.clone());
    }
    if !tc.id.is_empty() {
        state.func_call_ids.insert(tc_idx, tc.id.clone());
    }

    let call_id = state
        .func_call_ids
        .get(&tc_idx)
        .cloned()
        .unwrap_or_default();
    if !state.func_item_added.get(&tc_idx).copied().unwrap_or(false)
        && !call_id.is_empty()
        && state
            .func_names
            .get(&tc_idx)
            .map(|s| !s.is_empty())
            .unwrap_or(false)
    {
        state.func_item_added.insert(tc_idx, true);
        let custom = state.is_custom_tool(&func_name);

        let mut item = serde_json::Map::new();
        item.insert(
            "id".to_string(),
            Value::String(tool_item_id(custom, &call_id)),
        );
        item.insert("type".to_string(), Value::String(tool_item_type(custom)));
        item.insert("call_id".to_string(), Value::String(call_id));
        item.insert("name".to_string(), Value::String(func_name.clone()));
        if custom {
            item.insert("input".to_string(), Value::String("".to_string()));
        } else {
            item.insert("arguments".to_string(), Value::String("".to_string()));
        }

        state.emit(
            out,
            "response.output_item.added",
            json!({
                "type": "response.output_item.added",
                "output_index": tc_idx,
                "item": item,
            }),
        );
    }

    state.func_args_buf.entry(tc_idx).or_default();

    if tc.function.is_none() || tc.function.as_ref().unwrap().arguments.is_empty() {
        return;
    }

    let ref_call_id = state
        .func_call_ids
        .get(&tc_idx)
        .cloned()
        .unwrap_or_else(|| tc.id.clone());
    if state.func_item_added.get(&tc_idx).copied().unwrap_or(false)
        && !ref_call_id.is_empty()
        && !state.is_custom_tool(&func_name)
    {
        state.emit(
            out,
            "response.function_call_arguments.delta",
            json!({
                "type": "response.function_call_arguments.delta",
                "item_id": format!("{}_{}", RESPONSES_PREFIX_FUNCTION_CALL, ref_call_id),
                "output_index": tc_idx,
                "delta": tc.function.as_ref().unwrap().arguments,
            }),
        );
    }
    // Custom tool input is emitted once at close, after the Chat JSON wrapper can
    // be unwrapped.
    let args_buf = state.func_args_buf.entry(tc_idx).or_default();
    args_buf.push_str(&tc.function.as_ref().unwrap().arguments);
}

/// closeToolCall finalizes one tool call, defaulting to an empty argument object
/// so the item is still well-formed when the provider never sent arguments.
pub fn close_tool_call(
    state: &mut ResponsesState,
    out: &mut Vec<crate::responses_state::ResponsesEvent>,
    idx: i32,
) {
    let call_id = state.func_call_ids.get(&idx).cloned().unwrap_or_default();
    if call_id.is_empty() || state.func_item_done.get(&idx).copied().unwrap_or(false) {
        return;
    }

    let args = state.func_args_buf.get(&idx).cloned().unwrap_or_default();
    let args = if args.is_empty() {
        "{}".to_string()
    } else {
        args
    };
    let custom = state.is_custom_tool(state.func_names.get(&idx).map(|s| s.as_str()).unwrap_or(""));
    if !custom && state.incomplete.is_empty() && !is_valid_json(&args) {
        state.incomplete = RESPONSES_INCOMPLETE_TOOL_ARGUMENTS.to_string();
        if state.finish_reason == "length" {
            state.incomplete = RESPONSES_INCOMPLETE_MAX_OUTPUT_TOKENS.to_string();
        }
    }

    if custom {
        let input = extract_custom_tool_input(&args);
        state.emit(
            out,
            "response.custom_tool_call_input.delta",
            json!({
                "type": "response.custom_tool_call_input.delta",
                "item_id": format!("{}_{}", RESPONSES_PREFIX_CUSTOM_TOOL, call_id),
                "output_index": idx,
                "delta": input,
            }),
        );
        state.emit(
            out,
            "response.custom_tool_call_input.done",
            json!({
                "type": "response.custom_tool_call_input.done",
                "item_id": format!("{}_{}", RESPONSES_PREFIX_CUSTOM_TOOL, call_id),
                "output_index": idx,
                "input": input,
            }),
        );
    } else {
        state.emit(
            out,
            "response.function_call_arguments.done",
            json!({
                "type": "response.function_call_arguments.done",
                "item_id": format!("{}_{}", RESPONSES_PREFIX_FUNCTION_CALL, call_id),
                "output_index": idx,
                "arguments": args,
            }),
        );
    }

    let input_for_item = if custom {
        extract_custom_tool_input(&args)
    } else {
        args.clone()
    };
    let mut item = serde_json::Map::new();
    item.insert(
        "id".to_string(),
        Value::String(tool_item_id(custom, &call_id)),
    );
    item.insert("type".to_string(), Value::String(tool_item_type(custom)));
    item.insert("call_id".to_string(), Value::String(call_id));
    item.insert(
        "name".to_string(),
        Value::String(state.func_names.get(&idx).cloned().unwrap_or_default()),
    );
    if custom {
        item.insert("input".to_string(), Value::String(input_for_item));
    } else {
        item.insert("arguments".to_string(), Value::String(args));
    }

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

    state.func_item_done.insert(idx, true);
    state.func_args_done.insert(idx, true);
}

pub fn tool_item_id(custom: bool, call_id: &str) -> String {
    let prefix = if custom {
        RESPONSES_PREFIX_CUSTOM_TOOL
    } else {
        RESPONSES_PREFIX_FUNCTION_CALL
    };
    format!("{}_{}", prefix, call_id)
}

pub fn tool_item_type(custom: bool) -> String {
    if custom {
        RESPONSES_ITEM_CUSTOM_TOOL_CALL.to_string()
    } else {
        RESPONSES_ITEM_FUNCTION_CALL.to_string()
    }
}

/// extractCustomToolInput unwraps the {"input":"..."} envelope that Chat
/// Completions uses to carry a custom tool's freeform argument.
pub fn extract_custom_tool_input(arguments_text: &str) -> String {
    let parsed: serde_json::Value = match serde_json::from_str(arguments_text) {
        Ok(v) => v,
        Err(_) => return arguments_text.to_string(),
    };
    if let Some(input) = parsed.get("input").and_then(|v| v.as_str()) {
        return input.to_string();
    }
    arguments_text.to_string()
}

/// toResponsesUsage converts an upstream Chat usage block into the Responses shape.
pub fn to_responses_usage(u: &OpenAIUsage) -> Option<crate::responses_state::ResponsesUsage> {
    let out = crate::responses_state::ResponsesUsage {
        input_tokens: u.prompt_tokens,
        output_tokens: u.completion_tokens,
        total_tokens: u.prompt_tokens + u.completion_tokens,
        prompt_tokens: u.prompt_tokens,
        completion_tokens: u.completion_tokens,
        input_tokens_details: if u.get_cached_tokens() > 0 {
            Some(crate::responses_state::ResponsesInputDetails {
                cached_tokens: u.get_cached_tokens(),
            })
        } else {
            None
        },
        prompt_tokens_details: None,
        output_tokens_details: if u.reasoning_tokens() > 0 {
            Some(crate::responses_state::ResponsesOutputDetails {
                reasoning_tokens: u.reasoning_tokens(),
            })
        } else {
            None
        },
        completion_tokens_details: None,
        cached_tokens: u.get_cached_tokens(),
        cache_read_input_tokens: 0,
    };
    Some(out)
}

/// is_valid_json reports whether s parses as a JSON value.
fn is_valid_json(s: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(s).is_ok()
}
