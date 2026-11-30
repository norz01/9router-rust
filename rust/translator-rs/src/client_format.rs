//! The Rust port of `internal/translator/client_format.go`.
//! Client wire-format context keys so executors can tell a /v1/responses caller
//! from an OpenAI Chat Completions one without another field on every request.

use crate::context_keys::{Context, ContextKey, context_get, context_set};

/// ClientFormat names a wire format the gateway accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClientFormat {
    /// OpenAI Chat Completions wire format, the default for every endpoint but /v1/responses.
    #[default]
    Chat,
    /// OpenAI Responses wire format of /v1/responses.
    Responses,
}

impl std::fmt::Display for ClientFormat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClientFormat::Chat => write!(f, "openai"),
            ClientFormat::Responses => write!(f, "openai-responses"),
        }
    }
}

impl From<&str> for ClientFormat {
    fn from(s: &str) -> Self {
        match s {
            "openai-responses" => ClientFormat::Responses,
            _ => ClientFormat::Chat,
        }
    }
}

/// WithClientFormat marks the format the client is speaking on this request.
pub fn with_client_format(ctx: &mut Context, format: ClientFormat) {
    context_set(ctx, ContextKey::ClientFormat, format);
}

/// ClientFormatFrom reports the client wire format, defaulting to Chat
/// Completions when nothing was recorded.
pub fn client_format_from(ctx: &Context) -> ClientFormat {
    context_get(ctx, ContextKey::ClientFormat).unwrap_or_default()
}

/// IsResponsesClient reports whether the caller speaks the Responses API.
pub fn is_responses_client(ctx: &Context) -> bool {
    client_format_from(ctx) == ClientFormat::Responses
}

/// WithResponsesBridge marks the request as one whose Chat Completions response
/// must be translated into the Responses wire format.
pub fn with_responses_bridge(ctx: &mut Context) {
    context_set(ctx, ContextKey::ResponsesBridge, true);
}

/// NeedsResponsesBridge reports whether the Chat Completions response produced
/// upstream has to be translated before it reaches a Responses client.
pub fn needs_responses_bridge(ctx: &Context) -> bool {
    context_get(ctx, ContextKey::ResponsesBridge).unwrap_or(false)
}

/// WithCustomToolNames records the freeform custom tools of a Responses request.
pub fn with_custom_tool_names(ctx: &mut Context, names: Vec<String>) {
    context_set(ctx, ContextKey::CustomToolNames, names);
}

/// CustomToolNamesFrom reports the freeform custom tools of a Responses request.
pub fn custom_tool_names_from(ctx: &Context) -> Option<Vec<String>> {
    context_get(ctx, ContextKey::CustomToolNames)
}

/// WithRequestedModel records the model the client requested on this request.
pub fn with_requested_model(ctx: &mut Context, model: String) {
    context_set(ctx, ContextKey::RequestedModel, model);
}

/// RequestedModelFrom reports the model the client requested, if any.
pub fn requested_model_from(ctx: &Context) -> Option<String> {
    context_get(ctx, ContextKey::RequestedModel)
}
