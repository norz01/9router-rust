//! The Rust port of `internal/proxy/oauth/grokcli.go`.
//! refreshGrokCLI - Grok CLI OAuth refresh using xAI public client.

use crate::standard::do_form_refresh;
use std::sync::Arc;

const XAI_CLIENT_ID: &str = "b1a00492-073a-47ea-816f-4c329264a828";
const XAI_TOKEN_URL: &str = "https://auth.x.ai/oauth2/token";

/// Register Grok CLI refresher. Called from init.
pub fn register_grok_cli() {
    crate::refresher::register(
        "grok-cli",
        Arc::new(
            |_ctx, p: &crate::Params| -> Result<crate::TokenResult, String> {
                refresh_grok_cli(_ctx, p)
            },
        ),
    );
}

/// refreshGrokCLI refreshes a Grok CLI OAuth token.
/// Uses same xAI public client (no client_secret needed).
pub fn refresh_grok_cli(
    _ctx: &dyn std::any::Any,
    p: &crate::Params,
) -> Result<crate::TokenResult, String> {
    do_form_refresh(
        _ctx,
        &p.client,
        XAI_TOKEN_URL,
        XAI_CLIENT_ID,
        None,
        &p.refresh_token,
    )
    .map_err(|e| format!("grok-cli: {}", e))
}
