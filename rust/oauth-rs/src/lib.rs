//! The Rust port of `internal/proxy/oauth`.
//! Per-provider OAuth token refresh with registry, dedup cache, singleflight,
//! and background refresh.

#![allow(clippy::collapsible_if)]
#![allow(clippy::new_without_default)]
#![allow(clippy::result_large_err)]
#![allow(dead_code)]
#![allow(clippy::empty_line_after_doc_comments)]
#![allow(clippy::needless_question_mark)]
#![allow(clippy::question_mark)]
#![allow(clippy::manual_strip)]
#![allow(clippy::needless_pass_by_value)]
#![allow(clippy::too_many_arguments)]
#![allow(clippy::type_complexity)]

pub mod background;
pub mod claude;
pub mod dedup;
pub mod grokcli;
pub mod init;
pub mod kiro;
pub mod minimax_code;
pub mod nous;
pub mod refresher;
pub mod singleflight;
pub mod standard;
pub mod xai;
pub mod zcode;

// Re-exports
pub use background::{
    ConnectionNeedingRefresh, DEFAULT_BACKGROUND_EXPIRES_IN, select_connections_needing_refresh,
    start_background_refresh,
};
pub use claude::refresh_claude;
pub use dedup::{
    cache_key, copy_token_result, dedup_refresh, get_cached_refresh, reset_refresh_cache,
    store_refresh,
};
pub use grokcli::refresh_grok_cli;
pub use init::{
    build_connection_update, is_access_token_only_provider, register_all, sync_mirrored_api_key,
};
pub use kiro::refresh_kiro;
pub use minimax_code::{
    copy_minimax_token_result, refresh_minimax_code, reset_minimax_code_refresh_cache,
};
pub use nous::{mint_nous_agent_key, refresh_nous};
pub use refresher::{
    Params, Refresher, TokenResult, params, refresh, register, string_map, token_result, unregister,
};
pub use singleflight::{
    RefreshOutcome, RefreshSlot, reset_refresh_slots, run_refresh, slot_for, with_refresh_lock,
};
pub use standard::{do_form_refresh, new_standard_refresher, truncate_body};
pub use xai::refresh_xai;
pub use zcode::{first_n, refresh_zcode, refresh_zcode_jwt};
