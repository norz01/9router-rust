//! The Rust port of `internal/proxy/executor` core.
//! Request/Executor types, registry, ForwardOpenAI, ForwardCustomJSON,
//! shared helpers, ResponsesBridge, and provider capability probes.

#![allow(clippy::collapsible_if)]
#![allow(clippy::new_without_default)]
#![allow(clippy::result_large_err)]
#![allow(dead_code)]
#![allow(clippy::empty_line_after_doc_comments)]
#![allow(clippy::needless_question_mark)]
#![allow(clippy::manual_strip)]
#![allow(clippy::needless_pass_by_value)]
#![allow(clippy::too_many_arguments)]
#![allow(clippy::type_complexity)]
#![allow(clippy::question_mark)]
#![allow(clippy::arc_with_non_send_sync)]

pub mod claude_decloak;
pub mod claude_thinking;
pub mod codex_responses_lite;
pub mod custom_json;
pub mod deepseek;
pub mod executor;
pub mod github;
pub mod guardrails;
pub mod init;
pub mod marshal_stable;
pub mod openai;
pub mod opencode_zen;
pub mod responses_bridge;
pub mod toolname_writer;
pub mod transform;
pub mod upstream_headers;

// Re-exports
pub use crate::codex_responses_lite::{CODEX_RESPONSES_LITE_HEADER, response_input_items, with_codex_lite_header};
pub use crate::executor::{default_executor, get, register, register_all};
pub use claude_decloak::decloak_claude_response_body;
pub use claude_thinking::{sanitize_claude_thinking_body, wants_thinking_summaries};
pub use custom_json::forward_custom_json;
pub use deepseek::normalize_deepseek_thinking_tool_choice;
pub use executor::{
    Executor, LeaseStore, PENDING_COMPLETION_FLUSH_TIMEOUT, Request, ResponseWriter, mark_ttft,
};
pub use github::is_copilot_responses_model;
pub use guardrails::guardrail_block_failure;
pub use marshal_stable::marshal_stable;
pub use openai::{
    SseStreamOpts, forward_openai, json_response, json_response_as_responses, sse_stream,
};
pub use opencode_zen::serves_messages_endpoint;
pub use responses_bridge::{
    ResponsesBridge, responses_bridge_close, responses_bridge_err, responses_bridge_feed,
    responses_bridge_feed_frames, responses_bridge_new, responses_bridge_openai_usage,
    responses_bridge_stop_watchdog, stream_chat_to_responses,
};
pub use toolname_writer::new_tool_name_restoring_writer;
pub use transform::{
    clamp_groq_reasoning_effort, clamp_volcengine_ark_glm5_output_tokens,
    downgrade_json_schema_to_json_object, is_groq_gpt_oss_model, is_volcengine_ark_glm5_model,
    normalize_groq_gpt_oss_request,
};
pub use upstream_headers::forward_upstream_response_headers;
