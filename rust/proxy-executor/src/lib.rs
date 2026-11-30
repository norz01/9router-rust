//! The Rust port of `internal/proxy/executor`.
//! Provider executors: OpenAI, Antigravity, Claude, Codex, OpenCode, Gemini,
//! and many more. Builds on proxy-executor-core for the request/executor types
//! and registry.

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

pub mod antigravity;
pub mod bedrock;
pub mod claude;
pub mod claude_images;
pub mod claude_messages;
pub mod codex;
pub mod codex_token_params;
pub mod codex_web_search;
pub mod commandcode_identity;
pub mod commandcode_request;
pub mod completion_watchdog;
pub mod cursor_composer_thinking;
pub mod deepseek;
pub mod deepseek_web_endpoints;
pub mod free_pi;
pub mod free_pi_cooldown;
pub mod freebuff;
pub mod gemini_web_prompt;
pub mod kiro_normalize;
pub mod nvidia;
pub mod opencode;
pub mod opencode_reasoning;
pub mod opencode_retry;
pub mod opencode_retry_cooldown;
pub mod opencode_session;
pub mod output_budget;
pub mod perplexity_web;
pub mod grok_web;
pub mod qoder;
pub mod qoder_credentials;
pub mod qoder_encoding;
pub mod qoder_endpoints;
pub mod vertex;
pub mod zai;
pub mod zed_stream;

// Re-exports from proxy-executor-core
pub use proxy_executor_core::claude_decloak::decloak_claude_response_body;
pub use proxy_executor_core::claude_thinking::{
    sanitize_claude_thinking_body, wants_thinking_summaries,
};
pub use proxy_executor_core::custom_json::forward_custom_json;
pub use proxy_executor_core::deepseek::{
    deep_seek_thinking_disabled, normalize_deepseek_thinking_tool_choice,
};
pub use proxy_executor_core::github::is_copilot_responses_model;
pub use proxy_executor_core::guardrails::guardrail_block_failure;
pub use proxy_executor_core::marshal_stable;
pub use proxy_executor_core::openai::{
    SseStreamOpts, forward_openai, json_response, json_response_as_responses, sse_stream,
};
pub use proxy_executor_core::opencode_zen::serves_messages_endpoint;
pub use proxy_executor_core::responses_bridge::{
    ResponsesBridge, responses_bridge_close, responses_bridge_err, responses_bridge_feed,
    responses_bridge_feed_frames, responses_bridge_new, responses_bridge_openai_usage,
    responses_bridge_stop_watchdog, stream_chat_to_responses,
};
pub use proxy_executor_core::toolname_writer::new_tool_name_restoring_writer;
pub use proxy_executor_core::transform::{
    clamp_groq_reasoning_effort, clamp_volcengine_ark_glm5_output_tokens,
    downgrade_json_schema_to_json_object, is_groq_gpt_oss_model, is_volcengine_ark_glm5_model,
    normalize_groq_gpt_oss_request,
};
pub use proxy_executor_core::upstream_headers::forward_upstream_response_headers;
pub use proxy_executor_core::{
    CODEX_RESPONSES_LITE_HEADER, Executor, LeaseStore, Request, ResponseWriter, default_executor,
    get, mark_ttft, register, register_all, with_codex_lite_header,
};

/// RegisterAllCustom registers all provider executors with custom logic
/// (claude, codex, opencode, bedrock, vertex, etc.) that are not simple
/// OpenAI-compatible passthrough. Call this alongside
/// `proxy_executor_core::register_all()` to register every executor.
pub fn register_all_custom() {
    register("antigravity", forward_antigravity as Executor);
    register("bedrock", forward_bedrock as Executor);
    register("claude", forward_claude as Executor);
    register("codex", forward_codex as Executor);
    register("freebuff", forward_freebuff as Executor);
    register("free_pi", forward_free_pi as Executor);
    register("grok_web", forward_grok_web as Executor);
    register("nvidia", forward_nvidia as Executor);
    register("opencode", forward_opencode as Executor);
    register("perplexity_web", forward_perplexity_web as Executor);
    register("qoder", forward_qoder as Executor);
    register("vertex", forward_vertex as Executor);
    register("zai", forward_zai as Executor);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_register_all_custom_registers_all_executors() {
        register_all_custom();
        let expected = [
            "antigravity", "bedrock", "claude", "codex", "freebuff", "free_pi",
            "grok_web", "nvidia", "opencode", "perplexity_web", "qoder", "vertex",
            "zai",
        ];
        for name in expected {
            assert!(
                get(name).is_some(),
                "executor {name} should be registered by register_all_custom"
            );
        }
    }
}

// New proxy-executor modules
pub use antigravity::forward_antigravity;
pub use bedrock::forward_bedrock;
pub use claude::forward_claude;
pub use codex::forward_codex;
pub use free_pi::forward_free_pi;
pub use freebuff::forward_freebuff;
pub use vertex::forward_vertex;
pub use commandcode_identity::{
    commandcode_body_session, commandcode_prefix_key, commandcode_session_key,
    commandcode_session_uuid, commandcode_slugify,
};
pub use completion_watchdog::{CompletionWatchdog, PENDING_COMPLETION_FLUSH_TIMEOUT};
pub use cursor_composer_thinking::{ComposerThinkingDecoder, is_composer_model};
pub use deepseek_web_endpoints::{deep_seek_endpoints_for, deep_seek_origin};
pub use free_pi_cooldown::{free_pi_reset_allowed, reset_free_pi_cooldowns_for_test};
pub use gemini_web_prompt::{gemini_web_sanitize_role_line, gemini_web_strip_reasoning};
pub use nvidia::forward_nvidia;
pub use opencode::forward_opencode;
pub use opencode_reasoning::lift_reasoning_aliases_payload;
pub use opencode_reasoning::reasoning_text_from_delta_map;
pub use opencode_retry_cooldown::{
    note_open_code_retry_refused, open_code_retry_cooling_down,
    reset_open_code_retry_cooldown_for_test, reset_open_code_retry_cooldown_for_testing,
};
pub use output_budget::{
    OUTPUT_BUDGET_DEFAULT_CEILING, OUTPUT_MIN_PLAIN_TOKENS, OUTPUT_REASONING_FLOOR,
};
pub use output_budget::{
    clamp_open_code_output_budget, clamp_output_budget, include_stream_usage, output_budget_of,
};
pub use perplexity_web::forward_perplexity_web;
pub use grok_web::forward_grok_web;
pub use qoder::forward_qoder;
pub use qoder_credentials::{exchange_qoder_job_token, fetch_qoder_user_id};
pub use qoder_encoding::qoder_encode_body;
pub use qoder_endpoints::QoderEndpoints;
pub use qoder_endpoints::{qoder_endpoints_for, qoder_region_of};
pub use zai::forward_zai;
pub use zed_stream::{read_all_framed, zed_jsonl_to_sse, zed_looks_like_jsonl};
