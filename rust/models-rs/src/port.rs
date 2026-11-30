//! The Rust port of `internal/models`.
//! Shared data types: connections, combos, API keys, usage history, and media-active checks.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

// ---------------------------------------------------------------------------
// Meta
// ---------------------------------------------------------------------------

/// Meta represents a key-value meta record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Meta {
    pub key: String,
    pub value: String,
}

// ---------------------------------------------------------------------------
// Setting
// ---------------------------------------------------------------------------

/// Setting represents a single settings record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Setting {
    pub id: i32,
    pub data: String, // JSON string representation of the settings data
}

// ---------------------------------------------------------------------------
// ProviderConnection
// ---------------------------------------------------------------------------

/// ProviderConnection represents an upstream provider connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ProviderConnection {
    pub id: String,
    pub provider: String,
    pub auth_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<i32>,
    pub is_active: i32, // 0 or 1
    pub data: String,   // JSON string representing additional provider config
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub consecutive_use_count: Option<i32>,
    pub created_at: String,
    pub updated_at: String,
}

impl ProviderConnection {
    /// IsMediaActive reports whether the connection is active and eligible for media routing.
    pub fn is_media_active(&self, service_kind: Option<&str>) -> bool {
        if self.is_active != 1 {
            return false;
        }
        is_connection_media_active(&self.data, service_kind)
    }
}

// ---------------------------------------------------------------------------
// ProviderNode
// ---------------------------------------------------------------------------

/// ProviderNode represents a deployment node / executor config.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderNode {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r#type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub data: String, // JSON string representing node details
    pub created_at: String,
    pub updated_at: String,
}

impl ProviderNode {
    /// IsMediaActive reports whether the provider node is eligible for media routing.
    pub fn is_media_active(&self, service_kind: Option<&str>) -> bool {
        is_connection_media_active(&self.data, service_kind)
    }
}

// ---------------------------------------------------------------------------
// IsConnectionMediaActive
// ---------------------------------------------------------------------------

/// IsConnectionMediaActive reports whether a connection payload permits media routing.
///
/// When service_kind is provided, it also checks against disabled_kinds.
/// Returns false if media_enabled or is_media_active is explicitly false, or if
/// disabled_kinds contains the requested service_kind or "media".
/// Defaults to true for backward compatibility.
pub fn is_connection_media_active(data_json: &str, service_kind: Option<&str>) -> bool {
    if data_json.trim().is_empty() {
        return true;
    }
    let data: serde_json::Value = match serde_json::from_str(data_json) {
        Ok(v) => v,
        Err(_) => return true,
    };

    // 1. Check top-level mediaEnabled
    if let Some(v) = data.get("mediaEnabled") {
        if let Some(b) = parse_media_bool(v) {
            if !b {
                return false;
            }
        }
    }
    // 2. Check top-level isMediaActive
    if let Some(v) = data.get("isMediaActive") {
        if let Some(b) = parse_media_bool(v) {
            if !b {
                return false;
            }
        }
    }

    let kind = service_kind.unwrap_or("").trim();

    // 3. Check top-level disabledKinds
    if is_kind_disabled(data.get("disabledKinds"), kind) {
        return false;
    }

    // 4. Check nested providerSpecificData
    if let Some(psd) = data.get("providerSpecificData").and_then(|v| v.as_object()) {
        if let Some(v) = psd.get("mediaEnabled") {
            if let Some(b) = parse_media_bool(v) {
                if !b {
                    return false;
                }
            }
        }
        if let Some(v) = psd.get("isMediaActive") {
            if let Some(b) = parse_media_bool(v) {
                if !b {
                    return false;
                }
            }
        }
        if is_kind_disabled(psd.get("disabledKinds"), kind) {
            return false;
        }
    }

    true
}

fn parse_media_bool(v: &serde_json::Value) -> Option<bool> {
    match v {
        serde_json::Value::Bool(b) => Some(*b),
        serde_json::Value::Number(n) => n.as_i64().map(|i| i != 0),
        serde_json::Value::String(s) => {
            let s = s.trim().to_lowercase();
            match s.as_str() {
                "false" | "0" => Some(false),
                "true" | "1" => Some(true),
                _ => None,
            }
        }
        _ => None,
    }
}

fn is_kind_disabled(v: Option<&serde_json::Value>, kind: &str) -> bool {
    let v = match v {
        Some(v) => v,
        None => return false,
    };

    let kinds: Vec<&str> = match v {
        serde_json::Value::Array(arr) => arr.iter().filter_map(|item| item.as_str()).collect(),
        _ => return false,
    };

    for k in &kinds {
        if *k == "media" {
            return true;
        }
        if !kind.is_empty() && *k == kind {
            return true;
        }
    }
    false
}

// ---------------------------------------------------------------------------
// ProxyPool
// ---------------------------------------------------------------------------

/// ProxyPool represents a pool of proxies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyPool {
    pub id: String,
    pub is_active: i32, // 0 or 1
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_status: Option<String>,
    pub data: String, // JSON string representing proxy credentials and checks
    pub created_at: String,
    pub updated_at: String,
}

// ---------------------------------------------------------------------------
// APIKey
// ---------------------------------------------------------------------------

/// APIKey represents a client-facing authorization key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct APIKey {
    pub id: String,
    pub key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub machine_id: Option<String>,
    pub is_active: i32, // 0 or 1
    pub created_at: String,
    // F-1 Rate Limiting
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate_limit_rpm: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate_limit_tpm: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate_limit_concurrency: Option<i32>,
    // F-1b Budget & queue
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_quota: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue_timeout_ms: Option<i32>,
    // ContextLimit
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_limit: Option<i32>,
    // F-6 Argon2id hashing
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lookup_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_display: Option<String>,
    // F-14 Time-limit + resale metadata
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used_count: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<String>,
    // F-3 Plans
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_id: Option<String>,
    // F-2 Budget
    pub limit_micros: i64,
    pub limit_tokens: i64,
    pub budget_period: String,
    pub alert_pct: i32,
    pub hard_cutoff: bool,
}

// ---------------------------------------------------------------------------
// Combo
// ---------------------------------------------------------------------------

/// Combo represents a multi-model routing combinated alias.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Combo {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub models: String,   // JSON string representing model selection details
    pub strategy: String, // routing strategy: "fallback", "round-robin", "capacity", "fusion"
    pub created_at: String,
    pub updated_at: String,
    /// MatchRules is the raw JSON of the combo's smart rules.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub match_rules: Option<String>,
    /// CustomPrompt is the combo's own system prompt.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_prompt: Option<String>,
    /// AutoMembers is derived, never stored.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_members: Option<Vec<String>>,
}

impl Combo {
    /// ParsedModels parses the combo's Models JSON string into []ComboModel.
    pub fn parsed_models(&self) -> Vec<ComboModel> {
        if self.models.trim().is_empty() {
            return Vec::new();
        }
        serde_json::from_str(&self.models).unwrap_or_default()
    }

    /// ModelNames returns the list of model name strings from combo.Models.
    pub fn model_names(&self) -> Vec<String> {
        let cms = self.parsed_models();
        if cms.is_empty() {
            return Vec::new();
        }
        cms.iter().map(|m| m.model.clone()).collect()
    }

    /// ModelWeights returns a map of model name to weight from combo.Models.
    pub fn model_weights(&self) -> HashMap<String, i32> {
        let cms = self.parsed_models();
        if cms.is_empty() {
            return HashMap::new();
        }
        let mut weights = HashMap::with_capacity(cms.len());
        for m in &cms {
            if !m.model.is_empty() {
                weights.insert(m.model.clone(), m.weight);
            }
        }
        weights
    }
}

// ---------------------------------------------------------------------------
// ComboModel
// ---------------------------------------------------------------------------

/// ComboModel represents an individual model within a combo, optionally carrying
/// an integer weight for weighted round-robin routing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ComboModel {
    pub model: String,
    #[serde(skip_serializing_if = "is_default_weight")]
    pub weight: i32,
}

fn is_default_weight(w: &i32) -> bool {
    *w == 1
}

// Custom deserialization: accepts either a plain string or an object.
impl<'de> Deserialize<'de> for ComboModel {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let v = serde_json::Value::deserialize(deserializer)?;
        ComboModel::from_value(&v).map_err(serde::de::Error::custom)
    }
}

// Since serde doesn't support fallback deserialization easily, we provide a
// standalone from_value constructor that inspects a serde_json::Value.
impl ComboModel {
    /// Deserialize from a serde_json::Value, supporting both plain string
    /// ("provider/model") and object ({"model": "...", "weight": 2}).
    pub fn from_value(v: &serde_json::Value) -> serde_json::Result<Self> {
        match v {
            serde_json::Value::String(s) => Ok(ComboModel {
                model: s.clone(),
                weight: 1,
            }),
            serde_json::Value::Object(obj) => {
                let model = obj
                    .get("model")
                    .and_then(|v| v.as_str())
                    .or_else(|| obj.get("fullModel").and_then(|v| v.as_str()))
                    .or_else(|| obj.get("name").and_then(|v| v.as_str()))
                    .or_else(|| obj.get("id").and_then(|v| v.as_str()))
                    .unwrap_or("");
                let model = model.to_string();

                let weight = obj.get("weight").and_then(|v| v.as_i64()).map_or(1, |w| {
                    let w = w as i32;
                    w.clamp(0, 1000)
                });

                Ok(ComboModel { model, weight })
            }
            _ => Err(serde::de::Error::custom("expected a string or object")),
        }
    }

    /// Deserialize from raw bytes.
    pub fn from_bytes(data: &[u8]) -> serde_json::Result<Self> {
        let v: serde_json::Value = serde_json::from_slice(data)?;
        Self::from_value(&v)
    }
}

// ---------------------------------------------------------------------------
// KV
// ---------------------------------------------------------------------------

/// KV represents a scoped key-value store entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KV {
    pub scope: String,
    pub key: String,
    pub value: String,
}

// ---------------------------------------------------------------------------
// UsageHistory
// ---------------------------------------------------------------------------

/// UsageHistory represents logged usage metrics for a request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageHistory {
    pub id: i64,
    pub timestamp: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    pub prompt_tokens: i32,
    pub completion_tokens: i32,
    pub cost: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tokens: Option<String>, // JSON metadata on pricing / raw details
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meta: Option<String>, // Extra metadata JSON
}

// ---------------------------------------------------------------------------
// UsageDaily
// ---------------------------------------------------------------------------

/// UsageDaily represents aggregated usage per day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageDaily {
    pub date_key: String,
    pub data: String, // JSON string representing daily stats details
}

// ---------------------------------------------------------------------------
// RequestDetail
// ---------------------------------------------------------------------------

/// RequestDetail represents the cached payload/response logs of requests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestDetail {
    pub id: String,
    pub timestamp: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    pub data: String, // JSON representation of request/response payload
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_combo_model_from_value_plain_string() {
        let v = serde_json::json!("openai/gpt-4o");
        let cm = ComboModel::from_value(&v).unwrap();
        assert_eq!(cm.model, "openai/gpt-4o");
        assert_eq!(cm.weight, 1);
    }

    #[test]
    fn test_combo_model_from_value_object() {
        let v = serde_json::json!({"model": "openai/gpt-4o", "weight": 3});
        let cm = ComboModel::from_value(&v).unwrap();
        assert_eq!(cm.model, "openai/gpt-4o");
        assert_eq!(cm.weight, 3);
    }

    #[test]
    fn test_combo_model_from_value_weight_unset_defaults_to_1() {
        let v = serde_json::json!({"model": "anthropic/claude-3-5-sonnet"});
        let cm = ComboModel::from_value(&v).unwrap();
        assert_eq!(cm.model, "anthropic/claude-3-5-sonnet");
        assert_eq!(cm.weight, 1);
    }

    #[test]
    fn test_combo_model_from_value_zero_weight() {
        let v = serde_json::json!({"model": "deepseek/chat", "weight": 0});
        let cm = ComboModel::from_value(&v).unwrap();
        assert_eq!(cm.model, "deepseek/chat");
        assert_eq!(cm.weight, 0);
    }

    #[test]
    fn test_combo_model_from_value_full_model() {
        let v = serde_json::json!({"fullModel": "openai/gpt-4o", "weight": 2});
        let cm = ComboModel::from_value(&v).unwrap();
        assert_eq!(cm.model, "openai/gpt-4o");
        assert_eq!(cm.weight, 2);
    }

    #[test]
    fn test_combo_model_from_value_negative_weight_clamped_to_0() {
        let v = serde_json::json!({"model": "m1", "weight": -5});
        let cm = ComboModel::from_value(&v).unwrap();
        assert_eq!(cm.model, "m1");
        assert_eq!(cm.weight, 0);
    }

    #[test]
    fn test_combo_model_from_value_weight_above_1000_clamped_to_1000() {
        let v = serde_json::json!({"model": "m1", "weight": 9999});
        let cm = ComboModel::from_value(&v).unwrap();
        assert_eq!(cm.model, "m1");
        assert_eq!(cm.weight, 1000);
    }

    #[test]
    fn test_combo_parsed_models() {
        let c = Combo {
            models: r#"[{"model":"fast","weight":3},"default",{"model":"disabled","weight":0}]"#
                .to_string(),
            ..Default::default()
        };

        let cms = c.parsed_models();
        assert_eq!(cms.len(), 3);
        assert_eq!(cms[0].model, "fast");
        assert_eq!(cms[0].weight, 3);
        assert_eq!(cms[1].model, "default");
        assert_eq!(cms[1].weight, 1);
        assert_eq!(cms[2].model, "disabled");
        assert_eq!(cms[2].weight, 0);

        let names = c.model_names();
        assert_eq!(names, vec!["fast", "default", "disabled"]);

        let weights = c.model_weights();
        assert_eq!(weights.get("fast"), Some(&3));
        assert_eq!(weights.get("default"), Some(&1));
        assert_eq!(weights.get("disabled"), Some(&0));
    }

    #[test]
    fn test_is_connection_media_active_defaults_true() {
        assert!(is_connection_media_active("", None));
        assert!(is_connection_media_active("{}", None));
    }

    #[test]
    fn test_is_connection_media_active_media_enabled_false() {
        assert!(!is_connection_media_active(
            r#"{"mediaEnabled": false}"#,
            None
        ));
    }

    #[test]
    fn test_is_connection_media_active_media_enabled_true() {
        assert!(is_connection_media_active(
            r#"{"mediaEnabled": true}"#,
            None
        ));
    }

    #[test]
    fn test_is_connection_media_active_is_media_active_false() {
        assert!(!is_connection_media_active(
            r#"{"isMediaActive": false}"#,
            None
        ));
    }

    #[test]
    fn test_is_connection_media_active_disabled_kinds_media() {
        assert!(!is_connection_media_active(
            r#"{"disabledKinds": ["media"]}"#,
            None
        ));
        assert!(!is_connection_media_active(
            r#"{"disabledKinds": ["media"]}"#,
            Some("image")
        ));
    }

    #[test]
    fn test_is_connection_media_active_disabled_kinds_specific() {
        assert!(!is_connection_media_active(
            r#"{"disabledKinds": ["image"]}"#,
            Some("image")
        ));
        assert!(is_connection_media_active(
            r#"{"disabledKinds": ["image"]}"#,
            Some("video")
        ));
    }

    #[test]
    fn test_is_connection_media_active_nested_provider_specific_data() {
        assert!(!is_connection_media_active(
            r#"{"providerSpecificData": {"mediaEnabled": false}}"#,
            None
        ));
        assert!(is_connection_media_active(
            r#"{"providerSpecificData": {"mediaEnabled": true}}"#,
            None
        ));
    }

    #[test]
    fn test_provider_connection_is_media_active_inactive() {
        let c = ProviderConnection {
            is_active: 0,
            data: "{}".to_string(),
            ..Default::default()
        };
        assert!(!c.is_media_active(None));
    }

    #[test]
    fn test_provider_connection_is_media_active_active() {
        let c = ProviderConnection {
            is_active: 1,
            data: "{}".to_string(),
            ..Default::default()
        };
        assert!(c.is_media_active(None));
    }

    #[test]
    fn test_provider_node_is_media_active_nil() {
        let n: Option<ProviderNode> = None;
        assert!(!n.map_or(false, |n| n.is_media_active(None)));
    }

    #[test]
    fn test_parse_media_bool_variants() {
        assert_eq!(parse_media_bool(&serde_json::json!(true)), Some(true));
        assert_eq!(parse_media_bool(&serde_json::json!(false)), Some(false));
        assert_eq!(parse_media_bool(&serde_json::json!(1)), Some(true));
        assert_eq!(parse_media_bool(&serde_json::json!(0)), Some(false));
        assert_eq!(parse_media_bool(&serde_json::json!("true")), Some(true));
        assert_eq!(parse_media_bool(&serde_json::json!("false")), Some(false));
        assert_eq!(parse_media_bool(&serde_json::json!("1")), Some(true));
        assert_eq!(parse_media_bool(&serde_json::json!("0")), Some(false));
        assert_eq!(parse_media_bool(&serde_json::json!("yes")), None);
    }
}

// ---------------------------------------------------------------------------
// Batch
// ---------------------------------------------------------------------------

/// Batch represents a batch processing job.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Batch {
    pub id: String,
    pub input_file_id: String,
    pub endpoint: String,
    pub completion_window: String,
    pub status: String,
    pub output_file_id: Option<String>,
    pub error_file_id: Option<String>,
    pub created_at: i64,
    pub completed_at: Option<i64>,
    pub cancelled_at: Option<i64>,
    pub metadata: Option<serde_json::Value>,
}

/// BatchFilter for listing batches.
#[derive(Debug, Clone, Default)]
pub struct BatchFilter {
    pub limit: i32,
    pub after: String,
    pub status: String,
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------
