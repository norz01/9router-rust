//! The Rust port of `internal/models/`: data types and `is_media_active` logic.

use std::collections::HashMap;

use serde::Deserialize;
use serde_json::Value;

// ---------------------------------------------------------------------------
// Meta / Setting
// ---------------------------------------------------------------------------

/// Meta represents a key-value meta record.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Meta {
    pub key: String,
    pub value: String,
}

/// Setting represents a single settings record.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Setting {
    pub id: i32,
    pub data: String,
}

// ---------------------------------------------------------------------------
// ProviderConnection
// ---------------------------------------------------------------------------

/// ProviderConnection represents an upstream provider connection.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(default)]
    pub expiry_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alert_days: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_checked: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl ProviderConnection {
    /// IsMediaActive reports whether this connection permits media routing.
    pub fn is_media_active(&self, service_kind: &[&str]) -> bool {
        is_connection_media_active(&self.data, service_kind)
    }
}

// ---------------------------------------------------------------------------
// ProviderNode
// ---------------------------------------------------------------------------

/// ProviderNode represents a deployment node / executor config.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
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
    /// IsMediaActive reports whether this node permits media routing.
    pub fn is_media_active(&self, service_kind: &[&str]) -> bool {
        is_connection_media_active(&self.data, service_kind)
    }
}

/// IsConnectionMediaActive reports whether a connection payload permits media
/// routing. Defaults to true for backward compatibility.
pub fn is_connection_media_active(data_json: &str, service_kind: &[&str]) -> bool {
    if data_json.trim().is_empty() {
        return true;
    }
    let data: Value = match serde_json::from_str(data_json) {
        Ok(v) => v,
        Err(_) => return true,
    };
    if !data.is_object() {
        return true;
    }

    // 1. Check top-level mediaEnabled
    if let Some(v) = data.get("mediaEnabled") {
        if let (b, true) = parse_media_bool(v) {
            if !b {
                return false;
            }
        }
    }
    // 2. Check top-level isMediaActive
    if let Some(v) = data.get("isMediaActive") {
        if let (b, true) = parse_media_bool(v) {
            if !b {
                return false;
            }
        }
    }

    let kind = service_kind.first().map(|s| s.trim()).unwrap_or("");

    // 3. Check top-level disabledKinds
    if is_kind_disabled(data.get("disabledKinds"), kind) {
        return false;
    }

    // 4. Check nested providerSpecificData
    if let Some(psd) = data.get("providerSpecificData").and_then(Value::as_object) {
        if let Some(v) = psd.get("mediaEnabled") {
            if let (b, true) = parse_media_bool(v) {
                if !b {
                    return false;
                }
            }
        }
        if let Some(v) = psd.get("isMediaActive") {
            if let (b, true) = parse_media_bool(v) {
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

/// parse_media_bool mirrors Go's parseMediaBool: bool / number / string.
pub fn parse_media_bool(v: &Value) -> (bool, bool) {
    match v {
        Value::Bool(b) => (*b, true),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                (i != 0, true)
            } else if let Some(f) = n.as_f64() {
                (f != 0.0, true)
            } else {
                (false, false)
            }
        }
        Value::String(s) => {
            let s = s.trim().to_lowercase();
            match s.as_str() {
                "false" | "0" => (false, true),
                "true" | "1" => (true, true),
                _ => (false, false),
            }
        }
        _ => (false, false),
    }
}

/// is_kind_disabled checks whether `kind` (or "media") is in the disabled list.
pub fn is_kind_disabled(v: Option<&Value>, kind: &str) -> bool {
    let Some(v) = v else {
        return false;
    };
    let kinds: Vec<String> = match v {
        Value::Array(arr) => arr
            .iter()
            .filter_map(|item| item.as_str().map(|s| s.to_string()))
            .collect(),
        Value::String(s) => vec![s.clone()],
        _ => return false,
    };
    for k in kinds {
        if k == "media" {
            return true;
        }
        if !kind.is_empty() && k == kind {
            return true;
        }
    }
    false
}

// ---------------------------------------------------------------------------
// ProxyPool
// ---------------------------------------------------------------------------

/// ProxyPool represents a pool of proxies.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProxyPool {
    pub id: String,
    pub is_active: i32, // 0 or 1
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_status: Option<String>,
    pub data: String,
    pub created_at: String,
    pub updated_at: String,
}

// ---------------------------------------------------------------------------
// APIKey
// ---------------------------------------------------------------------------

/// APIKey represents a client-facing authorization key.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct APIKey {
    pub id: String,
    pub key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub machine_id: Option<String>,
    pub is_active: i32, // 0 or 1
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate_limit_rpm: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate_limit_tpm: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate_limit_concurrency: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate_limit_rph: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate_limit_rpd: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_quota: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue_timeout_ms: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_limit: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lookup_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_display: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used_count: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_id: Option<String>,
    pub limit_micros: i64,
    pub limit_tokens: i64,
    #[serde(default)]
    pub budget_period: String,
    pub alert_pct: i32,
    #[serde(default)]
    pub hard_cutoff: bool,
    #[serde(default)]
    pub default_tag: String,
    pub max_budget_per_session: i64,
    pub max_iterations: i32,
    #[serde(default)]
    pub require_session_id: bool,
    pub temp_budget_increase_micros: i64,
    #[serde(default)]
    pub temp_budget_expiry: String,
}

// ---------------------------------------------------------------------------
// Combo
// ---------------------------------------------------------------------------

/// ComboModel represents an individual model within a combo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComboModel {
    pub model: String,
    pub weight: i32,
}

impl ComboModel {
    fn deserialize_value(value: &Value) -> Result<Self, serde_json::Error> {
        // 1. Plain string
        if let Some(s) = value.as_str() {
            return Ok(ComboModel {
                model: s.to_string(),
                weight: 1,
            });
        }
        // 2. Object shape
        let raw: RawComboModel = serde_json::from_value(value.clone())?;
        let model = if !raw.model.is_empty() {
            raw.model
        } else if !raw.full_model.is_empty() {
            raw.full_model
        } else if !raw.name.is_empty() {
            raw.name
        } else if !raw.id.is_empty() {
            raw.id
        } else {
            String::new()
        };
        let weight = match raw.weight {
            Some(w) => w.clamp(0, 1000),
            None => 1,
        };
        Ok(ComboModel { model, weight })
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
struct RawComboModel {
    model: String,
    full_model: String,
    name: String,
    id: String,
    weight: Option<i32>,
}

impl<'de> Deserialize<'de> for ComboModel {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        ComboModel::deserialize_value(&value).map_err(serde::de::Error::custom)
    }
}

/// Combo represents a multi-model routing combinated alias.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Combo {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub models: String, // JSON string representing model selection details
    pub strategy: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub match_rules: String,
    #[serde(default)]
    pub custom_prompt: String,
    #[serde(default)]
    pub auto_members: Vec<String>,
}

impl Combo {
    /// ParsedModels parses the combo's `models` JSON into ComboModels.
    pub fn parsed_models(&self) -> Vec<ComboModel> {
        if self.models.trim().is_empty() {
            return Vec::new();
        }
        serde_json::from_str::<Vec<ComboModel>>(&self.models).unwrap_or_default()
    }

    /// ModelNames returns the model names in order.
    pub fn model_names(&self) -> Vec<String> {
        self.parsed_models()
            .iter()
            .map(|m| m.model.clone())
            .collect()
    }

    /// ModelWeights returns model -> weight.
    pub fn model_weights(&self) -> HashMap<String, i32> {
        let mut weights = HashMap::new();
        for m in self.parsed_models() {
            if !m.model.is_empty() {
                weights.insert(m.model, m.weight);
            }
        }
        weights
    }
}

// ---------------------------------------------------------------------------
// KV
// ---------------------------------------------------------------------------

/// KV represents a scoped key-value store entry.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct KV {
    pub scope: String,
    pub key: String,
    pub value: String,
}

// ---------------------------------------------------------------------------
// UsageHistory
// ---------------------------------------------------------------------------

/// UsageHistory represents logged usage metrics for a request.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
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
    pub tokens: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meta: Option<String>,
}

// ---------------------------------------------------------------------------
// UsageDaily
// ---------------------------------------------------------------------------

/// UsageDaily represents aggregated usage per day.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UsageDaily {
    pub date_key: String,
    pub data: String,
}

// ---------------------------------------------------------------------------
// RequestDetail
// ---------------------------------------------------------------------------

/// RequestDetail represents the cached payload/response logs of requests.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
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
    pub data: String,
}

impl Combo {
    #[allow(dead_code)]
    fn default_for_test() -> Self {
        Combo {
            id: String::new(),
            name: String::new(),
            kind: None,
            models: String::new(),
            strategy: String::new(),
            created_at: String::new(),
            updated_at: String::new(),
            match_rules: String::new(),
            custom_prompt: String::new(),
            auto_members: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combo_model_plain_string() {
        let m: ComboModel = serde_json::from_str(r#""openai/gpt-4o""#).unwrap();
        assert_eq!(m.model, "openai/gpt-4o");
        assert_eq!(m.weight, 1);
    }

    #[test]
    fn combo_model_object_with_weight() {
        let m: ComboModel =
            serde_json::from_str(r#"{"model":"openai/gpt-4o","weight":3}"#).unwrap();
        assert_eq!(m.model, "openai/gpt-4o");
        assert_eq!(m.weight, 3);
    }

    #[test]
    fn combo_model_weight_clamped() {
        let m: ComboModel = serde_json::from_str(r#"{"model":"m1","weight":-5}"#).unwrap();
        assert_eq!(m.weight, 0);
        let m: ComboModel = serde_json::from_str(r#"{"model":"m1","weight":9999}"#).unwrap();
        assert_eq!(m.weight, 1000);
    }

    #[test]
    fn combo_model_full_model() {
        let m: ComboModel =
            serde_json::from_str(r#"{"fullModel":"openai/gpt-4o","weight":2}"#).unwrap();
        assert_eq!(m.model, "openai/gpt-4o");
        assert_eq!(m.weight, 2);
    }

    #[test]
    fn combo_parsed_models() {
        let c = Combo {
            models: r#"[{"model":"fast","weight":3},"default",{"model":"disabled","weight":0}]"#
                .to_string(),
            ..Combo::default_for_test()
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
    fn is_connection_media_active_defaults_true() {
        assert!(is_connection_media_active("", &[]));
        assert!(is_connection_media_active("not json", &[]));
    }

    #[test]
    fn is_connection_media_active_disabled() {
        assert!(!is_connection_media_active(
            r#"{"mediaEnabled":false}"#,
            &[]
        ));
        assert!(!is_connection_media_active(
            r#"{"isMediaActive":false}"#,
            &[]
        ));
        assert!(is_connection_media_active(r#"{"mediaEnabled":true}"#, &[]));
    }

    #[test]
    fn is_connection_media_active_disabled_kinds() {
        assert!(
            !is_connection_media_active(r#"{"disabledKinds":["media"]}"#, &["tts"]),
            "disabledKinds media blocks any kind"
        );
        assert!(
            !is_connection_media_active(r#"{"disabledKinds":["tts"]}"#, &["tts"]),
            "disabledKinds tts blocks tts"
        );
        assert!(
            is_connection_media_active(r#"{"disabledKinds":["tts"]}"#, &["asr"]),
            "disabledKinds tts does not block asr"
        );
    }

    #[test]
    fn parse_media_bool_table() {
        assert_eq!(parse_media_bool(&Value::Bool(true)), (true, true));
        assert_eq!(parse_media_bool(&Value::Bool(false)), (false, true));
        assert_eq!(
            parse_media_bool(&Value::Number(serde_json::Number::from(1))),
            (true, true)
        );
        assert_eq!(
            parse_media_bool(&Value::Number(serde_json::Number::from(0))),
            (false, true)
        );
        assert_eq!(
            parse_media_bool(&Value::String("true".into())),
            (true, true)
        );
        assert_eq!(
            parse_media_bool(&Value::String("false".into())),
            (false, true)
        );
        assert_eq!(
            parse_media_bool(&Value::String("yes".into())),
            (false, false)
        );
        assert_eq!(parse_media_bool(&Value::Null), (false, false));
    }
}
