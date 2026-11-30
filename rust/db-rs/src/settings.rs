//! The Rust port of `internal/db/settings.go` (minimal — core types and GetSettings).
//! Settings management methods on Repo.

use crate::Repo;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct ComboStrategy {
    #[serde(default)]
    pub strategy: String,
    #[serde(default)]
    pub sticky_limit: i32,
    #[serde(default)]
    pub judge_model: String,
    #[serde(default)]
    pub weights: HashMap<String, i32>,
    #[serde(default)]
    pub first_token_timeout_ms: i32,
    #[serde(default)]
    pub first_token_grace_ms: Option<i32>,
    #[serde(default)]
    pub smart_policy: String,
    #[serde(default)]
    pub session_sticky: Option<bool>,
    #[serde(default)]
    pub confidence_threshold: Option<f64>,
    #[serde(default)]
    pub router_model: String,
    #[serde(default)]
    pub respect_stored_order: bool,
    #[serde(default)]
    pub fallback_combos: Vec<String>,
    #[serde(default)]
    pub budget_calls: i32,
    #[serde(default)]
    pub budget_window_ms: i32,
    #[serde(default)]
    pub context_window_mode: String,
}

/// SettingsData represents the parsed settings row (id = 1).
#[derive(Debug, Clone, Deserialize, Default)]
pub struct SettingsData {
    pub rtk_enabled: bool,
    pub rtk_mode: String,
    pub rtk_intensity: String,
    pub rtk_max_lines: i32,
    pub rtk_max_chars: i32,
    pub rtk_deduplicate: bool,
    pub rtk_categories: HashMap<String, bool>,
    pub rtk_filters: HashMap<String, bool>,
    pub rtk_raw_retention: String,
    pub caveman_enabled: bool,
    pub caveman_mode: String,
    pub caveman_level: String,
    pub caveman_auto_clarity: bool,
    pub caveman_language: String,
    pub caveman_input_mode: bool,
    pub caveman_preserve_keywords: String,
    pub ponytail_enabled: bool,
    pub ponytail_level: String,
    pub adhd_enabled: bool,
    pub adhd_level: String,
    pub system_prompt_enabled: bool,
    pub system_prompt_prefix: String,
    pub system_prompt_suffix: String,
    pub headroom_url: String,
    pub headroom_enabled: bool,
    pub headroom_autostart: bool,
    pub headroom_engine: String,
    pub headroom_code_aware: bool,
    pub headroom_kompress: bool,
    pub headroom_timeout_ms: i32,
    pub semantic_cache_enabled: bool,
    pub semantic_cache_ttl: i32,
    pub semantic_cache_max_entries: i32,
    pub claude_cache_ttl: String,
    pub auto_update: bool,
    pub fallback_strategy: String,
    pub sticky_round_robin_limit: i32,
    pub force_fallback: bool,
    pub combo_strategy: String,
    pub combo_sticky_round_robin_limit: i32,
    pub seat_attempt_budget_ms: i32,
    pub combo_strategies: HashMap<String, ComboStrategy>,
    pub provider_strategies: HashMap<String, serde_json::Value>,
    pub capacity_adapter: HashMap<String, serde_json::Value>,
    pub provider_overrides: HashMap<String, serde_json::Value>,
    pub enable_observability: bool,
    pub observability_mode: String,
    pub retention_days: i32,
    pub max_request_records: i32,
    pub usage_history_retention_days: i32,
    pub provider_thinking: HashMap<String, serde_json::Value>,
    pub uptime_kuma_enabled: bool,
    pub uptime_kuma_push_url: String,
    pub uptime_kuma_interval: i32,
}

/// cachedSettings holds one parsed settings row and the raw content it was parsed from.
#[derive(Debug, Clone)]
pub struct CachedSettings {
    pub raw: String,
    pub value: Arc<SettingsData>,
}

/// DefaultSettings returns fallback settings.
pub fn default_settings() -> SettingsData {
    SettingsData {
        rtk_enabled: true,
        rtk_mode: "simple".to_string(),
        rtk_intensity: "standard".to_string(),
        rtk_max_lines: 250,
        rtk_max_chars: 10 * 1024 * 1024,
        rtk_deduplicate: true,
        rtk_categories: HashMap::from([
            ("git".to_string(), true),
            ("build".to_string(), true),
            ("test".to_string(), true),
            ("package".to_string(), true),
            ("docker".to_string(), true),
            ("system".to_string(), true),
        ]),
        rtk_raw_retention: "never".to_string(),
        caveman_enabled: false,
        caveman_mode: "simple".to_string(),
        caveman_level: "full".to_string(),
        caveman_auto_clarity: true,
        caveman_language: "en".to_string(),
        caveman_input_mode: false,
        caveman_preserve_keywords: "".to_string(),
        ponytail_enabled: false,
        ponytail_level: "full".to_string(),
        adhd_enabled: false,
        adhd_level: "full".to_string(),
        system_prompt_enabled: false,
        system_prompt_prefix: "".to_string(),
        system_prompt_suffix: "".to_string(),
        headroom_url: "http://localhost:8787".to_string(),
        headroom_autostart: false,
        headroom_engine: "builtin".to_string(),
        headroom_kompress: true,
        headroom_timeout_ms: 3000,
        semantic_cache_enabled: false,
        semantic_cache_ttl: 1440,
        semantic_cache_max_entries: 1000,
        auto_update: false,
        capacity_adapter: HashMap::from([
            (
                "vision".to_string(),
                serde_json::json!({"Enabled": true, "RoundRobin": false, "Models": []}),
            ),
            (
                "pdf".to_string(),
                serde_json::json!({"Enabled": false, "RoundRobin": false, "Models": []}),
            ),
            (
                "audioInput".to_string(),
                serde_json::json!({"Enabled": true, "RoundRobin": false, "Models": []}),
            ),
            (
                "videoInput".to_string(),
                serde_json::json!({"Enabled": false, "RoundRobin": false, "Models": []}),
            ),
        ]),
        ..Default::default()
    }
}

/// parse_settings parses a settings JSON blob into SettingsData.
/// Returns (settings, ok) where ok is false if the blob is unreadable.
pub fn parse_settings(raw: &str) -> (SettingsData, bool) {
    let s: SettingsData = match serde_json::from_str(raw) {
        Ok(s) => s,
        Err(_) => return (SettingsData::default(), false),
    };
    (s, true)
}

/// clone_settings copies the settings struct so a caller that replaces a field
/// cannot poison the cached value.
#[allow(dead_code)]
fn clone_settings(s: &SettingsData) -> SettingsData {
    s.clone()
}

impl Repo {
    /// GetSettings reads settings row id = 1 from SQLite settings table.
    /// A read that fails is an error. A row that does not exist yet returns
    /// DefaultSettings (fresh install).
    pub fn get_settings(&self) -> crate::Result<SettingsData> {
        let result = self
            .db()
            .query_params("SELECT data FROM settings WHERE id = 1", &[])?;
        if result.row_count() == 0 {
            return Ok(default_settings());
        }
        let row = &result.rows().next().unwrap()[0];
        let raw_data = match row {
            crate::GraphValue::Text(s) => s.to_string(),
            _ => String::new(),
        };

        // Check cache
        let cache = self.settings_cache.read().unwrap();
        if let Some((cached_raw, cached_value)) = cache.as_ref()
            && cached_raw == &raw_data
        {
            return Ok((**cached_value).clone());
        }
        drop(cache);

        let (settings, ok) = parse_settings(&raw_data);
        if !ok {
            return Err(crate::Error::Db(
                "parse settings: the stored settings row is not readable".to_string(),
            ));
        }

        let settings = Arc::new(settings);
        let mut cache = self.settings_cache.write().unwrap();
        *cache = Some((raw_data, Arc::clone(&settings)));

        Ok((*settings).clone())
    }

    /// resolveComboStrategy picks the strategy for one combo: a per-combo
    /// override wins, then the global default, then "fallback".
    pub fn resolve_combo_strategy(combo: &mut models_rs::Combo, settings: &SettingsData) {
        combo.strategy = "fallback".to_string();
        if let Some(cs) = settings.combo_strategies.get(&combo.name)
            && !cs.strategy.is_empty()
        {
            combo.strategy = cs.strategy.clone();
            return;
        }
        if !settings.combo_strategy.is_empty() {
            combo.strategy = settings.combo_strategy.clone();
        }
    }

    /// GetSettingsRaw reads the settings row id = 1 as raw JSON.
    pub fn get_settings_raw(&self) -> crate::Result<Option<Value>> {
        let result = self.db().query_params("SELECT data FROM settings WHERE id = 1", &[])?;
        if result.row_count() == 0 {
            return Ok(None);
        }
        let row = &result.rows().next().unwrap()[0];
        let raw_data = match row {
            crate::GraphValue::Text(s) => s.to_string(),
            _ => return Ok(None),
        };
        let v: Value = serde_json::from_str(&raw_data)
            .map_err(|e| crate::Error::Db(format!("parse settings raw: {e}")))?;
        Ok(Some(v))
    }
}
