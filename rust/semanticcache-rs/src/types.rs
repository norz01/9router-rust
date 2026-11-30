//! The Rust port of `internal/semanticcache/types.go`.
//! Core types for the semantic cache.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::SystemTime;

/// Entry represents a cached chat completion response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub key: String,
    pub model: String,
    pub response_body: Vec<u8>,
    pub content_type: String,
    pub stored_at: SystemTime,
    pub hit_count: i64,
    pub tokens_saved: i64,
}

/// EntryMeta represents metadata of a cached entry for the dashboard and API.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EntryMeta {
    pub id: String,
    pub signature: String,
    pub model: String,
    pub hit_count: i64,
    pub tokens_saved: i64,
    pub created_at: String,
    pub expires_at: String,
}

/// Stats represents overall semantic cache metrics.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Stats {
    pub memory_entries: i32,
    pub db_entries: i32,
    pub hits: i64,
    pub misses: i64,
    pub hit_rate: String,
    pub tokens_saved: i64,
}

/// Config configures semantic/prompt cache behavior.
#[derive(Debug, Clone)]
pub struct Config {
    pub enabled: bool,
    pub similarity_threshold: f64,
    pub ttl: std::time::Duration,
    pub max_entries: i32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: false,
            similarity_threshold: 0.95,
            ttl: std::time::Duration::from_secs(24 * 3600),
            max_entries: 1000,
        }
    }
}

// ---------------------------------------------------------------------------
// Minimal OpenAI request types mirrored from the translator package.
// These are the fields the semantic cache actually reads: Model, Messages,
// Tools, ToolChoice, Temperature, MaxTokens, MaxCompletionTokens,
// ParallelToolCalls, ReasoningEffort, Stream.
// ---------------------------------------------------------------------------

/// OpenAIRequest mirrors the fields of translator.OpenAIRequest that the
/// semantic cache reads for cache-key construction and storage.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenAIRequest {
    pub model: String,
    pub messages: Vec<OpenAIMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_choice: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_completion_tokens: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parallel_tool_calls: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream: Option<bool>,
}

/// OpenAIMessage mirrors translator.OpenAIMessage.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenAIMessage {
    pub role: String,
    pub content: OpenAIContent,
}

/// OpenAIContent mirrors the `any` Content field of translator.OpenAIMessage,
/// which can be a string, a typed content-block array, or an untyped array.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum OpenAIContent {
    String(String),
    Blocks(Vec<OpenAIContentBlock>),
    Any(Vec<Value>),
}

/// OpenAIContentBlock mirrors translator.OpenAIContentBlock.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenAIContentBlock {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r#type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_url: Option<OpenAIImageUrl>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<OpenAIFile>,
}

/// OpenAIImageUrl mirrors translator.OpenAIImageUrl.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenAIImageUrl {
    pub url: String,
}

/// OpenAIFile mirrors translator.OpenAIFile.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenAIFile {
    pub file_data: String,
}
