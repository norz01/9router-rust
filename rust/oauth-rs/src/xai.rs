//! The Rust port of `internal/proxy/oauth/xai.go`.
//! refreshXAI - xAI OAuth refresh using standard OAuth2 refresh_token grant.
//! xAI uses a public client (no client_secret needed).

use crate::standard::do_form_refresh;
use std::sync::Arc;

const XAI_CLIENT_ID: &str = "b1a00492-073a-47ea-816f-4c329264a828";
const XAI_TOKEN_URL: &str = "https://auth.x.ai/oauth2/token";

/// Register xAI refresher. Called from init.
pub fn register_xai() {
    crate::refresher::register(
        "xai",
        Arc::new(
            |_ctx, p: &crate::Params| -> Result<crate::TokenResult, String> {
                refresh_xai(_ctx, p)
            },
        ),
    );
}

/// refreshXAI refreshes an xAI token using standard OAuth2 refresh_token grant.
pub fn refresh_xai(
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
    .map_err(|e| format!("xAI: {}", e))
}
