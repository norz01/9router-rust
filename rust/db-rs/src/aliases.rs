//! The Rust port of `internal/db/aliases.go`.
//! Model alias and custom model KV-store methods on Repo.

use crate::{JsonValue, Repo};
use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer};
use std::collections::HashMap;
use std::fmt;

/// parse_json_string helper unquotes/unmarshals a JSON string if it is
/// JSON-encoded. Otherwise, it returns the string as-is.
pub(crate) fn parse_json_string(raw: &str) -> String {
    // Check if it looks like a JSON string representation (enclosed in quotes)
    if raw.starts_with('"')
        && raw.ends_with('"')
        && let Ok(val) = serde_json::from_str::<String>(raw)
    {
        return val;
    }
    raw.to_string()
}

/// GetModelAlias retrieves the target model string for a given alias.
/// It parses the stored JSON value correctly (removing JSON string quotes if present).
impl Repo {
    pub fn get_model_alias(&self, alias: &str) -> crate::Result<String> {
        let result = self.db().query_params(
            "SELECT value FROM kv WHERE scope = 'modelAliases' AND key = ? LIMIT 1",
            &[JsonValue::String(alias.to_string())],
        )?;
        if result.row_count() == 0 {
            return Ok(String::new());
        }
        let row = &result.rows().next().unwrap()[0];
        let raw_val = match row {
            crate::GraphValue::Text(s) => s.to_string(),
            _ => String::new(),
        };
        Ok(parse_json_string(&raw_val))
    }

    /// GetModelAliases returns all model aliases as a key-value map.
    pub fn get_model_aliases(&self) -> crate::Result<HashMap<String, String>> {
        let result = self
            .db()
            .query("SELECT key, value FROM kv WHERE scope = 'modelAliases'")?;
        let mut aliases = HashMap::new();
        for row in result.rows() {
            let key = match &row[0] {
                crate::GraphValue::Text(s) => s.to_string(),
                _ => continue,
            };
            let raw_val = match &row[1] {
                crate::GraphValue::Text(s) => s.to_string(),
                _ => continue,
            };
            aliases.insert(key, parse_json_string(&raw_val));
        }
        Ok(aliases)
    }
}

/// CustomModel represents a user-defined model stored in kv scope customModels.
//
// ContextWindow and MaxOutput are the operator's own declaration of what the
// endpoint can actually take. Zero means "not declared": a provider node's
// model id is usually an open-source name that matches no capability pattern,
// so without these fields /v1/models had nothing better than a substring guess
// or the 128k floor.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CustomModel {
    pub provider_alias: String,
    pub id: String,
    pub r#type: String,
    pub name: String,
    #[serde(deserialize_with = "deserialize_caps")]
    pub caps: HashMap<String, bool>,
    #[serde(default)]
    pub context_window: i32,
    #[serde(default)]
    pub max_output: i32,
}

/// Deserialize `caps` tolerantly: non-boolean values are dropped rather than
/// failing the whole row. A bridge-added row with "thinkingFormat":"effort"
/// is the real-world case — decoding straight into HashMap<String,bool> fails
/// on that value, and serde stops at the failing member, leaving every field
/// after caps zero. Only boolean flags are capabilities.
fn deserialize_caps<'de, D>(deserializer: D) -> Result<HashMap<String, bool>, D::Error>
where
    D: Deserializer<'de>,
{
    struct CapsVisitor;

    impl<'de> Visitor<'de> for CapsVisitor {
        type Value = HashMap<String, bool>;

        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            formatter.write_str("a map of capability flags")
        }

        fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
        where
            A: de::MapAccess<'de>,
        {
            let mut caps = HashMap::new();
            while let Some((key, value)) = map.next_entry::<String, serde_json::Value>()? {
                if let Some(flag) = value.as_bool() {
                    caps.insert(key, flag);
                }
                // Non-boolean values are silently dropped
            }
            Ok(caps)
        }
    }

    deserializer.deserialize_map(CapsVisitor)
}

impl Repo {
    /// GetCustomModels returns all custom models from kv scope customModels.
    pub fn get_custom_models(&self) -> crate::Result<Vec<CustomModel>> {
        let result = self
            .db()
            .query("SELECT key, value FROM kv WHERE scope = 'customModels'")?;
        let mut out = Vec::new();
        for row in result.rows() {
            let key = match &row[0] {
                crate::GraphValue::Text(s) => s.to_string(),
                _ => continue,
            };
            let raw = match &row[1] {
                crate::GraphValue::Text(s) => s.to_string(),
                _ => continue,
            };
            let mut cm: CustomModel = match serde_json::from_str(&raw) {
                Ok(cm) => cm,
                Err(_) => continue,
            };

            // Fallback parse from key if fields are missing in JSON value:
            // key format in Next.js: <providerAlias>|<modelId>|<kind> or <providerAlias>/<modelId>/<kind>
            if cm.provider_alias.is_empty() || cm.id.is_empty() {
                let parts: Vec<&str> = key.split('|').collect();
                let parts = if parts.len() < 2 {
                    key.split('/').collect()
                } else {
                    parts
                };
                if parts.len() >= 2 {
                    if cm.provider_alias.is_empty() {
                        cm.provider_alias = parts[0].to_string();
                    }
                    if cm.id.is_empty() {
                        cm.id = parts[1].to_string();
                    }
                    if cm.r#type.is_empty() && parts.len() >= 3 {
                        cm.r#type = parts[2].to_string();
                    }
                }
            }

            if cm.id.is_empty() || cm.provider_alias.is_empty() {
                continue;
            }
            out.push(cm);
        }
        Ok(out)
    }
}

/// split_custom_model_key splits the "<alias>|<modelId>|<kind>" kv key. Rows the
/// upstream dashboard wrote with "/" separators keep the remainder in rest, so
/// the reassembled key is byte-identical apart from its alias.
pub fn split_custom_model_key(key: &str) -> (String, String, bool) {
    if let Some(i) = key.find('|')
        && i > 0
    {
        return (key[..i].to_string(), key[i..].to_string(), true);
    }
    if let Some(i) = key.find('/')
        && i > 0
    {
        return (key[..i].to_string(), key[i..].to_string(), true);
    }
    (String::new(), String::new(), false)
}
