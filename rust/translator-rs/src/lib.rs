//! The Rust port of `internal/translator`.
//! Claude <-> OpenAI request/response translation for the 9router gateway.
//!
//! Ported incrementally. Current coverage:
//! - types: OpenAIUsage, OpenAIChunk, OpenAIResponse, ClaudeMessage, OpenAIRequest, etc.
//! - client_format: context keys for client format, responses bridge, custom tool names
//! - response: ParseResponseUsage, ParseClaudeUsage, CachedTokensFromJSON, ResolveTokensCounts,
//!   AccumulateClaudeStreamUsage, claude_stop_reason, claude_final_usage, claude_terminal_events,
//!   extract_reasoning_text
//! - stream: TranslateOpenAIToClaudeStreamSession, EnsureStreamClosed, flush_deferred_terminal,
//!   new_session_key, clear_stream_state, get_stream_usage, DSML detection, stream_text,
//!   stop_thinking_block, stop_text_block
//! - translate: IsClaudeMessageBody, UnwrapClineEnvelope, TranslateOpenAIToClaude,
//!   SanitizeClaudeToolID, uncloak_tool_name, sanitize_tool_args, safe_tool_call_input,
//!   extract_dsml_from_content
//! - usage: SetUsage, GetAndClearUsage, WithUsageCapture, SetLastUsage (stubs)
//! - responses_state: ResponsesState, InitResponsesState, FormatResponsesSSE, SetCustomToolNames
//! - responses_message: start_reasoning, emit_reasoning_delta, close_reasoning, emit_text_content,
//!   close_message, message_item_id
//! - responses_toolcall: emit_tool_call, close_tool_call, tool_item_id, tool_item_type,
//!   extract_custom_tool_input, to_responses_usage
//! - responses_stream: TranslateOpenAIToResponses, FlushResponses, ChatResponseToResponses,
//!   ParseResponsesUsage

pub mod claude_response;
pub mod client_format;
pub mod context_keys;
pub mod response;
pub mod responses_json;
pub mod responses_message;
pub mod responses_state;
pub mod responses_stream;
pub mod responses_toolcall;
pub mod responses_usage;
pub mod stream;
pub mod translate;
pub mod types;
pub mod usage;

pub use claude_response::{
    ClaudeStreamToolCall, ClaudeToOpenAIStreamState, claude_cache_creation_from_map,
    translate_claude_chunk_to_openai, translate_claude_response_to_openai, usage_int,
};
pub use client_format::{
    ClientFormat, client_format_from, custom_tool_names_from, is_responses_client,
    needs_responses_bridge, requested_model_from, with_client_format, with_custom_tool_names,
    with_requested_model, with_responses_bridge,
};
pub use context_keys::Context;
pub use response::{
    accumulate_claude_stream_usage, cached_tokens_from_json, claude_final_usage,
    claude_stop_reason, claude_terminal_events, extract_reasoning_text, normalize_claude_usage,
    parse_claude_usage, parse_response_usage, resolve_tokens_counts,
};
pub use responses_json::chat_response_to_responses;
pub use responses_message::{
    close_message, close_reasoning, emit_reasoning_delta, emit_text_content, message_item_id,
    start_reasoning,
};
pub use responses_state::{ResponsesEvent, ResponsesState, ResponsesUsage, init_responses_state};
pub use responses_stream::{flush_responses, translate_openai_to_responses};
pub use responses_toolcall::{
    close_tool_call, emit_tool_call, extract_custom_tool_input, to_responses_usage, tool_item_id,
    tool_item_type,
};
pub use responses_usage::parse_responses_usage;
pub use stream::{
    clear_stream_state, ensure_stream_closed, flush_deferred_terminal, new_session_key,
    prompt_estimate_for, seed_stream_prompt_estimate, stop_text_block, stop_thinking_block,
    translate_openai_to_claude_stream_session,
};
pub use translate::{
    DSMLToolRequest, extract_dsml_from_content, is_claude_message_body, safe_tool_call_input,
    sanitize_claude_tool_id, sanitize_tool_args, translate_openai_to_claude, uncloak_tool_name,
    unwrap_cline_envelope,
};
pub use types::*;
pub use usage::{get_and_clear_usage, set_last_usage, set_usage, with_usage_capture};
