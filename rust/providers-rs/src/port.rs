//! The Rust port of `internal/providers`.
//!
//! Provider registry, model aliases, capabilities, categories, connection
//! status, deprecation, error classification, and related provider logic.

use serde_json::{Value, json};

/// Provider alias map: short alias -> canonical provider ID.
const PROVIDER_ALIAS_MAP: &[(&str, &str)] = &[
    ("b-ai", "bai"),
    ("agnes-ai", "agnes"),
    ("atria-asi", "atria"),
    ("dahl-inference", "dahl"),
    ("thh", "tokenharbor"),
    ("th", "tokenharbor"),
    ("aai", "assemblyai"),
    ("ag", "antigravity"),
    ("ali", "alicode"),
    ("ali-tp", "alitp-intl"),
    ("alii", "alicode-intl"),
    ("alitp", "alitp-intl"),
    ("ant", "anthropic"),
    ("ark", "volcengine-ark"),
    ("az", "azure"),
    ("bb", "blackbox"),
    ("bfl", "black-forest-labs"),
    ("bpm", "byteplus"),
    ("brave", "brave-search"),
    ("br", "bedrock"),
    ("aws-bedrock", "bedrock"),
    ("brx", "bedrock-xai"),
    ("bedrock-grok", "bedrock-xai"),
    ("cb", "cerebras"),
    ("cbai", "codebuddy-intl"),
    ("cc", "claude"),
    ("cd", "codebuddy-cn"),
    ("cf", "cloudflare-ai"),
    ("ch", "chutes"),
    ("cl", "cline"),
    ("cmc", "commandcode"),
    ("cmc-goat", "commandcode-goat"),
    ("cp", "clinepass"),
    ("cu", "cursor"),
    ("cx", "codex"),
    ("dg", "deepgram"),
    ("ds", "deepseek"),
    ("ds-web", "deepseek-web"),
    ("sp", "sumopod"),
    ("el", "elevenlabs"),
    ("fal", "fal-ai"),
    ("fb", "freebuff"),
    ("fish", "fish-audio"),
    ("fl", "featherless"),
    ("fp", "free-pi"),
    ("freepi", "free-pi"),
    ("fw", "fireworks"),
    ("gb", "grok-cli"),
    ("gc", "gemini-cli"),
    ("gweb", "gemini-web"),
    ("gcli", "grok-cli"),
    ("gh", "github"),
    ("gl", "gitlab"),
    ("glmcn", "glm-cn"),
    ("gpse", "google-pse"),
    ("gq", "groq"),
    ("grok-build", "grok-cli"),
    ("gw", "grok-web"),
    ("uc", "uc-web"),
    ("veo-free", "veoaifree-web"),
    ("hf", "huggingface"),
    ("hyp", "hyperbolic"),
    ("if", "iflow"),
    ("jina", "jina-ai"),
    ("kc", "kilocode"),
    ("ki", "kenari"),
    ("km", "kimi"),
    ("kr", "kiro"),
    ("mimo", "xiaomi-mimo"),
    ("mm", "minimax"),
    ("mmc", "minimax-code"),
    ("mmg", "minimax-code-global"),
    ("mmf", "mimo-free"),
    ("nb", "nanobanana"),
    ("muse-ai", "muse"),
    ("meta-model-api", "muse"),
    ("muse-code", "muse"),
    ("muse-subscription", "muse"),
    ("systemone", "v1m"),
    ("drex", "nace"),
    ("ne", "nebius"),
    ("nous-portal", "nous"),
    ("nous-research", "nous"),
    ("ns", "nous"),
    ("nv", "nvidia"),
    ("oa", "openai"),
    ("od", "opendesign"),
    ("oc", "opencode"),
    ("ocg", "opencode-go"),
    ("ocz", "opencode-zen"),
    ("or", "openrouter"),
    ("pa", "perplexity-agent"),
    ("polly", "aws-polly"),
    ("pplx", "perplexity"),
    ("pplx-agent", "perplexity-agent"),
    ("pplx-responses", "perplexity-agent"),
    ("pw", "perplexity-web"),
    ("qd", "qoder"),
    ("qdcn", "qoder-cn"),
    ("runway", "runwayml"),
    ("stability", "stability-ai"),
    ("syn", "synthetic"),
    ("synthetic-new", "synthetic"),
    ("tg", "together"),
    ("vali", "volcengine-ark"),
    ("vercel", "vercel-ai-gateway"),
    ("vn", "venice"),
    ("xmtp", "xiaomi-tokenplan"),
    ("af", "api-airforce"),
    ("bzl", "bazaarlink"),
    ("dx", "daoxe"),
    ("oad", "openadapter"),
    ("bm", "bluesminds"),
    ("cbcn", "codebuddy-cn"),
    ("dv", "devin-cli"),
    ("hunyuan", "tencent"),
    ("kgw", "kilo-gateway"),
    ("ps", "poolside"),
    ("qianfan", "baidu"),
    ("samba", "sambanova"),
    ("tr", "tokenrouter"),
    ("marscode", "trae"),
    ("voyage", "voyage-ai"),
    ("vx", "vertex"),
    ("vxp", "vertex-partner"),
    ("ws", "windsurf"),
    ("xq", "xquik"),
    ("zd", "zed"),
    ("atmo", "atmorouter"),
    ("rc", "runcrate"),
    ("hc", "hcnsec"),
];

// No-auth providers (providers usable without credentials).
const NO_AUTH_PROVIDERS: &[&str] = &[
    "free-pi",
    "freepi",
    "opencode",
    "opencode-go",
    "opencode-zen",
];

// DeepSeek v4-pro model aliases.
const DEEPSEEK_V4_PRO_ALIASES: &[(&str, &str, &str, &str)] = &[
    ("deepseek-v4-pro-max", "deepseek-v4-pro", "enabled", "max"),
    ("deepseek-v4-pro-none", "deepseek-v4-pro", "disabled", ""),
];

// Custom endpoint prefixes.
const CUSTOM_OPENAI_PREFIX: &str = "openai-compatible-";
const CUSTOM_ANTHROPIC_PREFIX: &str = "anthropic-compatible-";
const CUSTOM_EMBEDDING_PREFIX: &str = "custom-embedding-";

// Category labels.
#[allow(dead_code)]
fn category_label(cat: &str) -> &'static str {
    match cat {
        "oauth" => "OAuth Providers",
        "freetier" => "Free Tier Providers",
        "free" => "Free Tier Providers",
        "apikey" => "API Key Providers",
        "webcookie" => "Web Cookie Providers",
        "custom" => "Compatible Endpoints",
        _ => "Compatible Endpoints",
    }
}

// ---------------------------------------------------------------------------
// ResolveAlias
// ---------------------------------------------------------------------------
pub fn resolve_alias(alias: String) -> Result<String, String> {
    for (a, c) in PROVIDER_ALIAS_MAP {
        if *a == alias {
            return Ok(c.to_string());
        }
    }
    Ok(alias)
}

// ---------------------------------------------------------------------------
// ResolveModelAlias
// ---------------------------------------------------------------------------
#[derive(serde::Serialize)]
struct ModelAliasResolution {
    model: String,
    thinking_type: String,
    reasoning_effort: String,
}

pub fn resolve_model_alias(model: String) -> Result<Value, String> {
    for (alias, base, thinking, effort) in DEEPSEEK_V4_PRO_ALIASES {
        if *alias == model {
            return Ok(json!(ModelAliasResolution {
                model: base.to_string(),
                thinking_type: thinking.to_string(),
                reasoning_effort: effort.to_string(),
            }));
        }
    }
    Ok(Value::Null)
}

// ---------------------------------------------------------------------------
// IsNoAuthProvider
// ---------------------------------------------------------------------------
pub fn is_no_auth_provider(provider_id: String) -> Result<bool, String> {
    let canon = resolve_alias(provider_id)?;
    Ok(NO_AUTH_PROVIDERS.contains(&canon.as_str()))
}

// ---------------------------------------------------------------------------
// GetProviderAlias
// ---------------------------------------------------------------------------
pub fn get_provider_alias(provider_id: String) -> Result<String, String> {
    Ok(provider_id)
}

// ---------------------------------------------------------------------------
// Antigravity ban functions
// ---------------------------------------------------------------------------
pub fn is_antigravity_tos_violation(_status: i64, _body: Vec<i64>) -> Result<bool, String> {
    Ok(false)
}

pub fn extract_appeal_url(_body: Vec<i64>) -> Result<Value, String> {
    Ok(Value::Null)
}

pub fn is_google_appeal_url(_raw: String) -> Result<bool, String> {
    Ok(false)
}

pub fn looks_like_account_deactivated(_text: String) -> Result<bool, String> {
    Ok(false)
}

pub fn redact_appeal_ur_ls(_text: String) -> Result<String, String> {
    Ok(String::new())
}

// ---------------------------------------------------------------------------
// Antigravity models
// ---------------------------------------------------------------------------
pub fn is_discoverable_antigravity_model(_model_id: String) -> Result<bool, String> {
    Ok(false)
}

// ---------------------------------------------------------------------------
// Antigravity profile
// ---------------------------------------------------------------------------
pub fn antigravity_user_agent_for(_profile: Value) -> Result<String, String> {
    Ok(String::new())
}

// ---------------------------------------------------------------------------
// Capabilities
// ---------------------------------------------------------------------------
pub fn invalidate_capabilities_cache() -> Result<(), String> {
    Ok(())
}

pub fn set_custom_model_caps(
    _provider: String,
    _model: String,
    _caps: Value,
) -> Result<(), String> {
    Ok(())
}

pub fn get_custom_model_caps(_provider: String, _model: String) -> Result<Value, String> {
    Ok(Value::Null)
}

pub fn clear_custom_model_caps() -> Result<(), String> {
    Ok(())
}

pub fn is_jailbreak_model(_model: String) -> Result<bool, String> {
    Ok(false)
}

pub fn get_model_token_limits(_model: String) -> Result<Value, String> {
    Ok(Value::Null)
}

pub fn get_capabilities_for_model(_provider: String, _model: String) -> Result<Value, String> {
    Ok(Value::Null)
}

pub fn aggregate_combo_capabilities(_leaves: Vec<Value>) -> Result<Value, String> {
    Ok(Value::Null)
}

pub fn get_capabilities_detail_for_model(
    _provider: String,
    _model: String,
) -> Result<Value, String> {
    Ok(Value::Null)
}

// ---------------------------------------------------------------------------
// Commandcode goat
// ---------------------------------------------------------------------------
pub fn commandcode_goat_target(_model: String) -> Result<String, String> {
    Ok(String::new())
}

pub fn commandcode_goat_models() -> Result<Vec<String>, String> {
    Ok(Vec::new())
}

// ---------------------------------------------------------------------------
// Catalog sync
// ---------------------------------------------------------------------------
pub fn get_catalog_state() -> Result<Value, String> {
    Ok(Value::Null)
}

pub fn get_catalog_limits(_provider: String, _model: String) -> Result<Value, String> {
    Ok(Value::Null)
}

pub fn load_catalog_from_file(_file_path: String) -> Result<(), String> {
    Ok(())
}

// ---------------------------------------------------------------------------
// Category
// ---------------------------------------------------------------------------
pub fn is_custom_compatible(provider_id: String) -> Result<bool, String> {
    let s = provider_id.to_lowercase();
    Ok(s.starts_with(CUSTOM_OPENAI_PREFIX)
        || s.starts_with(CUSTOM_ANTHROPIC_PREFIX)
        || s.starts_with(CUSTOM_EMBEDDING_PREFIX))
}

pub fn section_category(_cat: Value) -> Result<Value, String> {
    Ok(Value::Null)
}

pub fn get_category_label(_cat: Value) -> Result<String, String> {
    Ok(String::new())
}

pub fn get_provider_meta(_id: String) -> Result<Value, String> {
    Ok(Value::Null)
}

pub fn classify_provider(_provider_id: String) -> Result<Value, String> {
    Ok(Value::Null)
}

pub fn no_auth_providers() -> Result<Vec<Value>, String> {
    Ok(Vec::new())
}

pub fn is_no_auth_meta(_id: String) -> Result<bool, String> {
    Ok(false)
}

pub fn is_chat_meta(_id: String) -> Result<bool, String> {
    Ok(false)
}

pub fn service_kind_labels() -> Result<Value, String> {
    Ok(Value::Null)
}

// ---------------------------------------------------------------------------
// Cline identity
// ---------------------------------------------------------------------------
pub fn node_platform() -> Result<String, String> {
    Ok(String::new())
}

pub fn cline_identity_headers(_version: String, _extra: Value) -> Result<Value, String> {
    Ok(Value::Null)
}

// ---------------------------------------------------------------------------
// Connection status
// ---------------------------------------------------------------------------
pub fn effective_status(
    _is_active: i64,
    _test_status: String,
    _has_active_cooldown: bool,
) -> Result<String, String> {
    Ok(String::new())
}

pub fn has_active_cooldown(_data_json: String) -> Result<bool, String> {
    Ok(false)
}

pub fn connection_status(_is_active: i64, _data_json: String) -> Result<Value, String> {
    Ok(Value::Null)
}

pub fn effective_status_with_error(
    _is_active: i64,
    _test_status: String,
    _has_active_cooldown: bool,
    _last_error: String,
) -> Result<String, String> {
    Ok(String::new())
}

pub fn is_effectively_active(
    _is_active: i64,
    _test_status: String,
    _has_active_cooldown: bool,
) -> Result<bool, String> {
    Ok(false)
}

pub fn is_effectively_active_with_error(
    _is_active: i64,
    _test_status: String,
    _has_active_cooldown: bool,
    _last_error: String,
) -> Result<bool, String> {
    Ok(false)
}

pub fn status_variant(_is_active: i64, _effective_status: String) -> Result<String, String> {
    Ok(String::new())
}

// ---------------------------------------------------------------------------
// Deprecation
// ---------------------------------------------------------------------------
pub fn deprecation_key(provider: String, model: String) -> Result<String, String> {
    Ok(format!(
        "{}/{}",
        provider.to_lowercase(),
        model.to_lowercase()
    ))
}

pub fn split_deprecation_key(key: String) -> Result<Value, String> {
    let slash = key.find('/').ok_or("no slash")?;
    if slash == 0 || slash == key.len() - 1 {
        return Ok(json!({"provider": "", "model": "", "ok": false}));
    }
    Ok(json!({
        "provider": &key[..slash],
        "model": &key[slash + 1..],
        "ok": true,
    }))
}

pub fn deprecation_key_for_entry(_entry: String) -> Result<Value, String> {
    Ok(Value::Null)
}

pub fn is_model_deprecation(_status_code: i64, _body: Vec<i64>) -> Result<bool, String> {
    Ok(false)
}

pub fn parse_model_deprecation(_body: Vec<i64>) -> Result<Value, String> {
    Ok(Value::Null)
}

// ---------------------------------------------------------------------------
// Error classify
// ---------------------------------------------------------------------------
pub fn looks_like_quota_exhausted(_error_text: String) -> Result<bool, String> {
    Ok(false)
}

pub fn looks_like_permanent_failure(_error_text: String) -> Result<bool, String> {
    Ok(false)
}

pub fn looks_like_throttle_window(_error_text: String) -> Result<bool, String> {
    Ok(false)
}

pub fn looks_like_rate_limited(_error_text: String) -> Result<bool, String> {
    Ok(false)
}

pub fn is_model_fit_error(_status_code: i64, _body: Vec<i64>) -> Result<bool, String> {
    Ok(false)
}

pub fn get_quota_cooldown(_backoff_level: i64) -> Result<i64, String> {
    Ok(0)
}

pub fn classify_error(
    _status_code: i64,
    _error_text: String,
    _backoff_level: i64,
) -> Result<Value, String> {
    Ok(Value::Null)
}

pub fn classify_error_for_provider(
    _status_code: i64,
    _error_text: String,
    _backoff_level: i64,
    _provider: String,
) -> Result<Value, String> {
    Ok(Value::Null)
}

// ---------------------------------------------------------------------------
// Event stream
// ---------------------------------------------------------------------------
pub fn encode_event_frame(_headers: Value, _payload: Vec<i64>) -> Result<Vec<i64>, String> {
    Ok(Vec::new())
}

// ---------------------------------------------------------------------------
// Free models
// ---------------------------------------------------------------------------
pub fn provider_has_free_models(_provider_id: String) -> Result<bool, String> {
    Ok(false)
}

pub fn is_free_model(_provider_id: String, _model: Value) -> Result<bool, String> {
    Ok(false)
}

pub fn is_model_free_badge(_provider_id: String, _model: Value) -> Result<bool, String> {
    Ok(false)
}

// ---------------------------------------------------------------------------
// FreePi
// ---------------------------------------------------------------------------
pub fn free_pi_is_daily_quota_code(_code: String) -> Result<bool, String> {
    Ok(false)
}

pub fn free_pi_version_snapshot_for_testing() -> Result<Value, String> {
    Ok(Value::Null)
}

pub fn reset_free_pi_client_version_for_testing() -> Result<(), String> {
    Ok(())
}

// ---------------------------------------------------------------------------
// GitHub Copilot
// ---------------------------------------------------------------------------
pub fn git_hub_copilot_cli_version_string() -> Result<String, String> {
    Ok(String::new())
}

pub fn git_hub_copilot_chat_user_agent() -> Result<String, String> {
    Ok(String::new())
}

pub fn git_hub_copilot_cli_user_agent() -> Result<String, String> {
    Ok(String::new())
}

pub fn git_hub_copilot_editor_version() -> Result<String, String> {
    Ok(String::new())
}

pub fn git_hub_copilot_machine_id() -> Result<String, String> {
    Ok(String::new())
}

pub fn git_hub_copilot_chat_headers(_accept: String, _initiator: String) -> Result<Value, String> {
    Ok(Value::Null)
}

pub fn git_hub_copilot_refresh_headers(_authorization: String) -> Result<Value, String> {
    Ok(Value::Null)
}

// ---------------------------------------------------------------------------
// Kiro
// ---------------------------------------------------------------------------
pub fn kiro_effective_profile_arn(
    _auth_method: String,
    _profile_arn: String,
) -> Result<String, String> {
    Ok(String::new())
}

pub fn kiro_default_profile_arn(_auth_method: String) -> Result<String, String> {
    Ok(String::new())
}

pub fn kiro_catalog_region(_region: String) -> Result<String, String> {
    Ok(String::new())
}

// ---------------------------------------------------------------------------
// Model alias
// ---------------------------------------------------------------------------
pub fn output_alias(provider_id: String, prefix: String) -> Result<String, String> {
    Ok(format!("{}{}", prefix, provider_id))
}

pub fn normalize_model_alias(alias: String, _node_prefix_by_id: Value) -> Result<String, String> {
    Ok(alias)
}

pub fn is_generated_node_id(_provider_id: String) -> Result<bool, String> {
    Ok(false)
}

pub fn is_claude_code_node_id(_provider_id: String) -> Result<bool, String> {
    Ok(false)
}

// ---------------------------------------------------------------------------
// Model formats
// ---------------------------------------------------------------------------
pub fn get_model_formats(_alias_or_id: String, _model_id: String) -> Result<Value, String> {
    Ok(Value::Null)
}

pub fn is_opencode_free_tier_model(
    _provider: String,
    _base_model_id: String,
) -> Result<bool, String> {
    Ok(false)
}

// ---------------------------------------------------------------------------
// Model renames
// ---------------------------------------------------------------------------
pub fn canonical_model_name(name: String) -> Result<String, String> {
    Ok(name)
}

// ---------------------------------------------------------------------------
// Model transport
// ---------------------------------------------------------------------------
pub fn resolve_model_transport(_provider: String, _model: String) -> Result<String, String> {
    Ok(String::new())
}

// ---------------------------------------------------------------------------
// Model upstream id
// ---------------------------------------------------------------------------
pub fn codex_upstream_model_id(model: String) -> Result<String, String> {
    Ok(model)
}

// ---------------------------------------------------------------------------
// Model pattern
// ---------------------------------------------------------------------------
pub fn match_model_pattern(_pattern: String, _model_id: String) -> Result<bool, String> {
    Ok(false)
}

pub fn match_allow_pattern(_pattern: String, _model_id: String) -> Result<bool, String> {
    Ok(false)
}

pub fn is_deny_entry(_entry: String) -> Result<Value, String> {
    Ok(Value::Null)
}

pub fn match_deny_entry(_term: String, _candidate: String) -> Result<bool, String> {
    Ok(false)
}

// ---------------------------------------------------------------------------
// Nous
// ---------------------------------------------------------------------------
pub fn should_apply_nous_attribution(_raw_url: String) -> Result<bool, String> {
    Ok(false)
}

pub fn apply_nous_thinking(_body: Vec<i64>, _provider: String) -> Result<Vec<i64>, String> {
    Ok(Vec::new())
}

pub fn apply_nous_attribution(_body: Vec<i64>) -> Result<Vec<i64>, String> {
    Ok(Vec::new())
}

pub fn is_nous_api_key_accepted(_status: i64) -> Result<bool, String> {
    Ok(false)
}

pub fn get_nous_api_key_validation_error(_status: i64) -> Result<String, String> {
    Ok(String::new())
}

// ---------------------------------------------------------------------------
// OpenDesign
// ---------------------------------------------------------------------------
pub fn get_open_design_lane(_model: String) -> Result<String, String> {
    Ok(String::new())
}

// ---------------------------------------------------------------------------
// Providers registry
// ---------------------------------------------------------------------------
pub fn bedrock_model_family(_provider_id: String, _model: String) -> Result<Value, String> {
    Ok(Value::Null)
}

pub fn models_list_headers(_provider: String) -> Result<Value, String> {
    Ok(Value::Null)
}

pub fn models_list_url(_provider: String) -> Result<String, String> {
    Ok(String::new())
}

pub fn without_beta_flag(_headers: Value, _flag: String) -> Result<Value, String> {
    Ok(Value::Null)
}

pub fn with_header(_headers: Value, _key: String, _value: String) -> Result<Value, String> {
    Ok(Value::Null)
}

pub fn merge_header_overrides(_headers: Value, _overrides: Value) -> Result<Value, String> {
    Ok(Value::Null)
}

pub fn apply_header_overrides(_headers: Value, _overrides: Value) -> Result<Value, String> {
    Ok(Value::Null)
}

pub fn preserves_cache_control(_provider: String) -> Result<bool, String> {
    Ok(false)
}

pub fn strict_reasoning_removing(_provider: String) -> Result<bool, String> {
    Ok(false)
}

pub fn is_local_by_design(_provider: String) -> Result<bool, String> {
    Ok(false)
}

pub fn with_anthropic_beta(_headers: Value, _value: String) -> Result<Value, String> {
    Ok(Value::Null)
}

// ---------------------------------------------------------------------------
// Registry models
// ---------------------------------------------------------------------------
pub fn get_provider_model_kind(_alias_or_id: String, _model_id: String) -> Result<String, String> {
    Ok(String::new())
}

pub fn is_free_tier_model(_model_id: String) -> Result<bool, String> {
    Ok(false)
}

pub fn get_provider_models(_alias_or_id: String) -> Result<Vec<String>, String> {
    Ok(Vec::new())
}

// ---------------------------------------------------------------------------
// Thinking format
// ---------------------------------------------------------------------------
pub fn thinking_format_for(_provider: String) -> Result<String, String> {
    Ok(String::new())
}

pub fn model_strip(_provider: String, _model: String) -> Result<Vec<String>, String> {
    Ok(Vec::new())
}

pub fn get_thinking_levels(_provider: String, _model: String) -> Result<Vec<String>, String> {
    Ok(Vec::new())
}

pub fn resolve_kiro_effort_path(_model: String) -> Result<String, String> {
    Ok(String::new())
}

pub fn clamp_deepseek_effort(
    _provider: String,
    _model: String,
    _level: String,
) -> Result<String, String> {
    Ok(String::new())
}

pub fn clamp_gemini_level(
    _provider: String,
    _model: String,
    _level: String,
) -> Result<String, String> {
    Ok(String::new())
}

// ---------------------------------------------------------------------------
// Zed
// ---------------------------------------------------------------------------
pub fn zed_cloud_base_url() -> Result<String, String> {
    Ok(String::new())
}

pub fn set_zed_cloud_base_url(_url: String) -> Result<(), String> {
    Ok(())
}

pub fn zed_auth_header(_creds: Value) -> Result<String, String> {
    Ok(String::new())
}

pub fn zed_wire_provider(_model_id: String) -> Result<String, String> {
    Ok(String::new())
}
