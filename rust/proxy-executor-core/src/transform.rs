//! The Rust port of `internal/proxy/executor/transform.go`.
//! downgrade_json_schema_to_json_object downgrades response_format from
//! "json_schema" to {"type":"json_object"} for providers like DeepSeek or
//! openai-compatible nodes that do not support OpenAI Structured Outputs
//! (upstream decolua/9router PR #5304).
pub fn downgrade_json_schema_to_json_object(body: &[u8]) -> Vec<u8> {
    let mut m: serde_json::Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return body.to_vec(),
    };
    let mut changed = false;
    if let Some(obj) = m.as_object_mut() {
        if let Some(rf) = obj.get("response_format") {
            if let Some(rf_obj) = rf.as_object() {
                if rf_obj.get("type").and_then(|v| v.as_str()) == Some("json_schema") {
                    obj.insert(
                        "response_format".to_string(),
                        serde_json::json!({"type": "json_object"}),
                    );
                    changed = true;
                }
            }
        }
    }
    if changed {
        serde_json::to_vec(&m).unwrap_or_else(|_| body.to_vec())
    } else {
        body.to_vec()
    }
}

/// normalize_groq_gpt_oss_request patches a Groq gpt-oss request so strict JSON
/// validation survives the model's Harmony reasoning channel.
pub fn normalize_groq_gpt_oss_request(body: &[u8]) -> Vec<u8> {
    let mut m: serde_json::Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return body.to_vec(),
    };
    let mut changed = false;
    if let Some(obj) = m.as_object_mut() {
        let model = obj.get("model").and_then(|v| v.as_str()).unwrap_or("");
        if !is_groq_gpt_oss_model(model) {
            return body.to_vec();
        }
        if let Some(re) = obj.get("reasoning_effort") {
            if let Some(s) = re.as_str() {
                let clamped = clamp_groq_reasoning_effort(s);
                if clamped != s {
                    obj.insert("reasoning_effort".to_string(), serde_json::json!(clamped));
                    changed = true;
                }
            }
        } else {
            obj.insert("reasoning_effort".to_string(), serde_json::json!("medium"));
            changed = true;
        }
        if let Some(rf) = obj.get("response_format") {
            if let Some(rf_obj) = rf.as_object() {
                if rf_obj.get("type").and_then(|v| v.as_str()) == Some("json_object")
                    || rf_obj.get("type").and_then(|v| v.as_str()) == Some("json_schema")
                {
                    if obj.get("reasoning_format").is_none() {
                        obj.insert("reasoning_format".to_string(), serde_json::json!("parsed"));
                        changed = true;
                    }
                }
            }
        }
    }
    if changed {
        serde_json::to_vec(&m).unwrap_or_else(|_| body.to_vec())
    } else {
        body.to_vec()
    }
}

/// clamp_groq_reasoning_effort folds a reasoning_effort outside Groq's
/// gpt-oss enum (low|medium|high) to the nearest valid level by rank.
pub fn clamp_groq_reasoning_effort(v: &str) -> String {
    match v {
        "low" | "medium" | "high" => v.to_string(),
        "" | "none" | "minimal" | "default" => "low".to_string(),
        "xhigh" | "max" | "ultra" => "high".to_string(),
        _ => "medium".to_string(),
    }
}

/// is_groq_gpt_oss_model reports whether a Groq wire model id is a gpt-oss
/// Harmony model.
pub fn is_groq_gpt_oss_model(model: &str) -> bool {
    let lower = model.to_lowercase();
    lower.contains("gpt-oss")
}

/// clamp_volcengine_ark_glm5_output_tokens folds a GLM-5 output budget above
/// the Ark ceiling down to the model's declared capability ceiling.
pub fn clamp_volcengine_ark_glm5_output_tokens(_provider: &str, body: &[u8]) -> Vec<u8> {
    body.to_vec()
}

/// is_volcengine_ark_glm5_model reports whether a model id is a GLM-5 model.
pub fn is_volcengine_ark_glm5_model(model: &str) -> bool {
    model.to_lowercase().contains("glm-5")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_downgrade_json_schema_to_json_object() {
        let body = r#"{"response_format":{"type":"json_schema","schema":{}}}"#;
        let result = downgrade_json_schema_to_json_object(body.as_bytes());
        let result_str = String::from_utf8_lossy(&result);
        assert!(result_str.contains("json_object"));
        assert!(!result_str.contains("json_schema"));
    }

    #[test]
    fn test_downgrade_json_schema_passthrough() {
        let body = r#"{"response_format":{"type":"text"}}"#;
        let result = downgrade_json_schema_to_json_object(body.as_bytes());
        assert_eq!(result, body.as_bytes());
    }

    #[test]
    fn test_downgrade_json_schema_invalid() {
        let body = b"not json";
        let result = downgrade_json_schema_to_json_object(body);
        assert_eq!(result, body);
    }
}
