//! The Rust port of `internal/translator/types.go`.
//! Core types for Claude <-> OpenAI request/response translation.

use serde_json::Value;
use std::time::SystemTime;

/// StreamState holds translation state for a single SSE stream.
#[derive(Debug, Clone, Default)]
pub struct StreamState {
    pub created_at: Option<SystemTime>,
    pub message_start_sent: bool,
    pub message_id: String,
    pub model: String,
    pub next_block_index: i32,
    pub text_block_started: bool,
    pub text_block_closed: bool,
    pub text_block_index: i32,
    pub thinking_block_started: bool,
    pub thinking_block_index: i32,
    pub tool_calls: std::collections::HashMap<i32, ToolCallState>,
    pub tool_arg_buffers: std::collections::HashMap<i32, String>,
    /// DSMLBuffer accumulates response content that may contain DeepSeek DSML
    /// tool invocation blocks across stream chunks.
    pub dsml_buffer: String,
    /// DSMLBuffered records that a DSML marker was seen and buffered content is
    /// being held back until finish rather than streamed as raw text.
    pub dsml_buffered: bool,
    /// DSMLEmitted is the number of DSML tool calls already emitted as tool_use
    /// blocks, so a re-parse of the growing buffer does not re-emit them.
    pub dsml_emitted: i32,
    /// DSMLCleanedLen is how many bytes of the cleaned buffer have already been
    /// streamed as text, so cleaned text is never streamed twice.
    pub dsml_cleaned_len: i32,
    pub finish_reason: String,
    pub usage: Option<OpenAIUsage>,
    /// TerminalSent records that the terminal message_delta + message_stop
    /// pair actually went out.
    pub terminal_sent: bool,
    /// PromptEstimate is the request-body token estimate popped from
    /// SeedStreamPromptEstimate when message_start went out.
    pub prompt_estimate: i32,
}

/// ToolCallState holds partial tool call info during streaming.
#[derive(Debug, Clone, Default)]
pub struct ToolCallState {
    pub id: String,
    pub name: String,
    pub block_index: i32,
}

/// OpenAIUsage tracks token counts.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct OpenAIUsage {
    #[serde(default)]
    pub prompt_tokens: i32,
    #[serde(default)]
    pub completion_tokens: i32,
    #[serde(default)]
    pub cached_tokens: i32,
    #[serde(default)]
    pub cache_creation_input_tokens: i32,
    /// Anthropic splits a cache write by the window it was billed at.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_creation_5m_input_tokens: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_creation_1h_input_tokens: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_tokens_details: Option<PromptTokensDetails>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completion_tokens_details: Option<CompletionTokensDetails>,
    /// PromptCacheIncluded is not serialized (marked `json:"-"` in Go).
    #[serde(skip)]
    pub prompt_cache_included: bool,
}

/// claudeCacheCreation is Anthropic's per-window split of a cache write.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct ClaudeCacheCreation {
    pub ephemeral_5m: i32,
    pub ephemeral_1h: i32,
}

impl ClaudeCacheCreation {
    /// apply copies the split onto u. Safe on a nil receiver equivalent (Option).
    pub fn apply(&self, u: &mut OpenAIUsage) {
        u.cache_creation_5m_input_tokens = Some(self.ephemeral_5m);
        u.cache_creation_1h_input_tokens = Some(self.ephemeral_1h);
    }
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct PromptTokensDetails {
    pub cached_tokens: i32,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct CompletionTokensDetails {
    pub reasoning_tokens: i32,
}

impl OpenAIUsage {
    pub fn get_cached_tokens(&self) -> i32 {
        if self.cached_tokens > 0 {
            return self.cached_tokens;
        }
        if let Some(details) = &self.prompt_tokens_details
            && details.cached_tokens > 0
        {
            return details.cached_tokens;
        }
        0
    }

    pub fn reasoning_tokens(&self) -> i32 {
        if let Some(details) = &self.completion_tokens_details {
            return details.reasoning_tokens;
        }
        0
    }
}

/// OpenAIChunk represents a single SSE chunk from an OpenAI-compatible stream.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct OpenAIChunk {
    pub id: String,
    pub model: String,
    pub choices: Vec<OpenAIChoice>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<OpenAIUsage>,
}

/// OpenAIChoice holds one choice from an OpenAI stream chunk.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct OpenAIChoice {
    pub index: i32,
    pub delta: OpenAIDelta,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finish_reason: Option<String>,
}

/// OpenAIResponse represents a non-streaming OpenAI-compatible response.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct OpenAIResponse {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub model: String,
    pub choices: Vec<OpenAIResponseChoice>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<OpenAIUsage>,
}

/// OpenAIResponseChoice holds one choice from a non-streaming OpenAI response.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct OpenAIResponseChoice {
    pub index: i32,
    pub message: OpenAIRespMsg,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finish_reason: Option<String>,
}

/// OpenAIRespMsg holds the message in a non-streaming OpenAI response choice.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct OpenAIRespMsg {
    pub role: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub reasoning_content: String,
    #[serde(default)]
    pub reason_result: String,
    #[serde(default)]
    pub reasoning: String,
    #[serde(default)]
    pub tool_calls: Vec<OpenAIToolCallStream>,
}

/// OpenAIReasoningDetail is one entry of reasoning_details. Vendors disagree on
/// the shape: some send a bare string, others an object carrying text or content.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct OpenAIReasoningDetail {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub content: String,
}

/// OpenAIDelta holds the per-chunk delta in an OpenAI stream.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct OpenAIDelta {
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub reasoning_content: String,
    #[serde(default)]
    pub reason_result: String,
    #[serde(default)]
    pub reasoning: String,
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub reasoning_details: Vec<OpenAIReasoningDetail>,
    #[serde(default)]
    pub tool_calls: Vec<OpenAIToolCallStream>,
}

/// OpenAIToolCallStream holds a streaming tool call fragment.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct OpenAIToolCallStream {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index: Option<i32>,
    #[serde(default)]
    #[serde(skip_serializing_if = "String::is_empty")]
    pub id: String,
    #[serde(default)]
    #[serde(skip_serializing_if = "String::is_empty")]
    pub r#type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub function: Option<OpenAIFunctionStream>,
}

/// OpenAIFunctionStream holds a streaming function call fragment.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct OpenAIFunctionStream {
    #[serde(default)]
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default)]
    #[serde(skip_serializing_if = "String::is_empty")]
    pub arguments: String,
}

/// Claude System Prompt block
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ClaudeSystemBlock {
    pub r#type: String,
    pub text: String,
}

/// ClaudeContentBlock represents one content block in a Claude message.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ClaudeContentBlock {
    pub r#type: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub thinking: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<ClaudeImageSource>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    pub input: Value,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tool_use_id: String,
    pub content: Value,
}

/// ClaudeImageSource holds base64 image data.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ClaudeImageSource {
    pub r#type: String,
    pub media_type: String,
    pub data: String,
}

/// ClaudeMessage is a single message in a Claude request.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ClaudeMessage {
    pub role: String,
    pub content: Value,
}

/// ClaudeTool describes a tool in a Claude request.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ClaudeTool {
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub input_schema: Value,
    /// Strict is not an Anthropic-native field; it is carried through translation
    /// so a client instruction survives a Claude<->OpenAI hop.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strict: Option<bool>,
}

/// ClaudeToolChoice represents the tool_choice field.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ClaudeToolChoice {
    pub r#type: String,
    /// DisableParallelToolUse is Claude's single-tool-call policy: the model may
    /// emit at most one tool call per turn.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disable_parallel_tool_use: Option<bool>,
    pub name: String,
}

/// ClaudeThinking represents the thinking configuration in a Claude request.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ClaudeThinking {
    pub r#type: String,
    pub budget: i32,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ClaudeOutputConfig {
    pub effort: String,
}

/// ClaudeRequest is the full Claude /v1/messages request body.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ClaudeRequest {
    pub model: String,
    pub messages: Vec<ClaudeMessage>,
    #[serde(skip_serializing_if = "Value::is_null")]
    pub system: Value,
    pub temperature: Option<f64>,
    pub max_tokens: Option<i32>,
    pub thinking: Option<ClaudeThinking>,
    pub output_config: Option<ClaudeOutputConfig>,
    pub tools: Vec<ClaudeTool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_choice: Option<Value>,
    pub stream: bool,
}

/// OpenAIRequest is the translated OpenAI-compatible request body.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct OpenAIRequest {
    pub model: String,
    pub messages: Vec<OpenAIMessage>,
    pub temperature: Option<f64>,
    pub max_tokens: Option<i32>,
    pub max_completion_tokens: Option<i32>,
    pub tools: Vec<OpenAITool>,
    pub tool_choice: Option<Value>,
    pub parallel_tool_calls: Option<bool>,
    pub reasoning_effort: String,
    pub stream: bool,
}

/// OpenAIMessage is a single message in OpenAI format.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct OpenAIMessage {
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<OpenAIMessageContent>,
    pub reasoning_content: String,
    pub tool_calls: Vec<OpenAIToolCall>,
    pub tool_call_id: String,
}

/// OpenAIMessageContent mirrors the `any` Content field of translator.OpenAIMessage:
/// string or []OpenAIContentBlock.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(untagged)]
pub enum OpenAIMessageContent {
    Str(String),
    Blocks(Vec<OpenAIContentBlock>),
}

/// OpenAIContentBlock holds one content block (text or image_url).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct OpenAIContentBlock {
    pub r#type: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_url: Option<OpenAIImageUrl>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<OpenAIFile>,
}

/// OpenAIFile holds inline file/document data.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct OpenAIFile {
    pub file_data: String,
}

/// OpenAIImageUrl holds a data URL for inline images.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct OpenAIImageUrl {
    pub url: String,
}

/// OpenAIToolCall represents a tool call in OpenAI format.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct OpenAIToolCall {
    pub id: String,
    pub r#type: String,
    pub function: OpenAIFunctionCall,
}

/// OpenAIFunctionCall holds a function call in OpenAI format.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct OpenAIFunctionCall {
    pub name: String,
    pub arguments: String,
}

/// OpenAITool describes a tool definition in OpenAI format.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct OpenAITool {
    pub r#type: String,
    pub function: OpenAIFunction,
}

/// OpenAIFunction holds the function definition for an OpenAI tool.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct OpenAIFunction {
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub parameters: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strict: Option<bool>,
}
