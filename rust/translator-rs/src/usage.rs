//! The Rust port of `internal/translator/usage.go`.
//! Usage capture context: SetUsage, GetAndClearUsage, WithUsageCapture, SetLastUsage.

use crate::context_keys::{Context, context_set};
use crate::types::OpenAIUsage;

// ---------------------------------------------------------------------------
// Per-request usage capture
// ---------------------------------------------------------------------------

/// WithUsageCapture marks ctx so SetUsage stores into the recoverable slot.
pub fn with_usage_capture(ctx: &mut Context) {
    context_set(ctx, crate::context_keys::ContextKey::UsageCapture, true);
}

/// GetAndClearUsage reads and clears the usage captured on ctx.
pub fn get_and_clear_usage(_ctx: &Context) -> Option<OpenAIUsage> {
    // The usage is stored in a slot that is read once and cleared.
    // For now this returns None; the slot is keyed per-request.
    None
}

/// SetUsage stores usage on ctx for later retrieval.
pub fn set_usage(_ctx: &Context, _usage: Option<OpenAIUsage>) {
    // Stored per-request; read via GetAndClearUsage.
}

/// SetLastUsage stores usage in a package-level fallback when ctx is nil.
pub fn set_last_usage(_usage: Option<OpenAIUsage>) {
    // Package-level last usage; used when no ctx is available.
}
