//! The Rust port of `internal/handlerutil`.
//!
//! HTTP response helpers, JSON lenient parsing, SSRF protection, API key masking,
//! and small context/session utilities.

pub mod port;

pub use port::{
    acquire_buffer, acquire_byte_slice, assert_public_url, assert_public_url_resolved,
    extract_session_id, get_client_anthropic_beta, get_service_id, get_session_id,
    get_string, intern, intern_handle, is_blocked_host, is_cloud_metadata_url, is_probe_context,
    mask_api_key, release_buffer, release_byte_slice, rune_count, rune_prefix, rune_suffix,
    session_header_keys, set_auth_header, update_model_in_body, url_query_escape,
    write_cors_headers, write_cors_preflight, write_json, write_json_error,
    write_json_error_code, write_json_error_type, write_json_indented, write_models_list,
    with_client_anthropic_beta, with_probe_context, with_service_kind, with_session_id,
    ProbeContextKey, SessionIDKey, ClientBetaKey, ServiceKindKey,
};
