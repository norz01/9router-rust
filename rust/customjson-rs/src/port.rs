//! The Rust port of `internal/customjson/`: config normalization, template
//! rendering, request building, and response extraction for custom JSON
//! compatible nodes.

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

// ---------------------------------------------------------------------------
// constants
// ---------------------------------------------------------------------------

pub const API_TYPE: &str = "custom-json";

pub const DEFAULT_METHOD: &str = "POST";
pub const DEFAULT_AUTH_HEADER: &str = "X-API-Key";
pub const DEFAULT_RESPONSE_PATH: &str = "choices[0].message.content";

pub const MAX_TEMPLATE_BYTES: usize = 64 * 1024;
pub const MAX_TEMPLATE_DEPTH: usize = 32;
pub const MAX_HEADERS: usize = 20;
pub const MAX_HEADER_VALUE_BYTES: usize = 8192;

pub const METHODS: &[&str] = &["POST", "PUT", "PATCH"];
pub const AUTH_TYPES: &[&str] = &["bearer", "api-key", "none"];
pub const VARIABLES: &[&str] = &["prompt", "messages", "model", "stream", "request"];
pub const BLOCKED_KEYS: &[&str] = &["__proto__", "prototype", "constructor"];
pub const BLOCKED_NAMES: &[&str] = &[
    "host",
    "content-length",
    "content-type",
    "connection",
    "transfer-encoding",
    "authorization",
    "cookie",
];

static HEADER_NAME_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9-]+$").unwrap());
static TOKEN_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{\{\s*([^{}]+?)\s*\}\}").unwrap());
static ARRAY_INDEX_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[(\d+)\]").unwrap());
static FIELD_PATH_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]+(?:\.[A-Za-z0-9_-]+)*$").unwrap());
static EXACT_TOKEN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\{\{\s*([^{}]+?)\s*\}\}$").unwrap());

// ---------------------------------------------------------------------------
// AuthType
// ---------------------------------------------------------------------------

/// AuthType is how the connection's secret reaches the endpoint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AuthType(pub String);

pub const AUTH_BEARER_STR: &str = "bearer";
pub const AUTH_API_KEY_STR: &str = "api-key";
pub const AUTH_NONE_STR: &str = "none";

pub fn auth_bearer() -> AuthType {
    AuthType(AUTH_BEARER_STR.to_string())
}
pub fn auth_api_key() -> AuthType {
    AuthType(AUTH_API_KEY_STR.to_string())
}
pub fn auth_none() -> AuthType {
    AuthType(AUTH_NONE_STR.to_string())
}

// ---------------------------------------------------------------------------
// Config
// ---------------------------------------------------------------------------

/// Config is the normalized, persisted configuration of a custom JSON node.
/// Only these documented fields are stored; anything else a client sends is
/// dropped by Normalize.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    pub method: String,
    pub auth_type: AuthType,
    pub auth_header: String,
    pub headers: Map<String, Value>,
    pub request_template: Map<String, Value>,
    pub response_path: String,
}

/// DefaultRequestTemplate is the template a new node starts with: the selected
/// model and the OpenAI-format chat history.
pub fn default_request_template() -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("model".to_string(), Value::String("{{model}}".to_string()));
    m.insert(
        "messages".to_string(),
        Value::String("{{messages}}".to_string()),
    );
    m.insert(
        "project_id".to_string(),
        Value::String("{{prompt}}".to_string()),
    );
    m.insert("stream".to_string(), Value::Bool(false));
    m
}

fn defaults() -> Config {
    Config {
        method: DEFAULT_METHOD.to_string(),
        auth_type: auth_bearer(),
        auth_header: DEFAULT_AUTH_HEADER.to_string(),
        headers: Map::new(),
        request_template: default_request_template(),
        response_path: DEFAULT_RESPONSE_PATH.to_string(),
    }
}

/// Normalize validates a client-supplied configuration against the node's
/// endpoint and returns the fields that may be persisted.
pub fn normalize(raw: &[u8], endpoint: &str) -> Result<Config, String> {
    let in_val: Value = if raw.is_empty() {
        return Err("custom JSON configuration is required".to_string());
    } else {
        match serde_json::from_slice(raw) {
            Ok(v) => v,
            Err(_) => return Err("custom JSON configuration is required".to_string()),
        }
    };
    if !in_val.is_object() {
        return Err("custom JSON configuration is required".to_string());
    }
    validate_endpoint(endpoint)?;
    let mut cfg = defaults();
    overlay_string(in_val.get("method"), &mut cfg.method)?;
    overlay_auth_type(in_val.get("authType"), &mut cfg.auth_type)?;
    overlay_string(in_val.get("authHeader"), &mut cfg.auth_header)?;
    overlay_template(in_val.get("requestTemplate"), &mut cfg)?;
    overlay_headers(in_val.get("headers"), &mut cfg)?;
    overlay_response_path(in_val.get("responsePath"), &mut cfg)?;
    cfg.validate_enums()?;
    cfg.validate_auth_header()?;
    Ok(cfg)
}

impl Config {
    pub fn marshal(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }

    fn validate_enums(&self) -> Result<(), String> {
        if !METHODS.contains(&self.method.as_str()) {
            return Err("invalid custom JSON HTTP method".to_string());
        }
        if !AUTH_TYPES.contains(&self.auth_type.0.as_str()) {
            return Err("invalid custom JSON authentication type".to_string());
        }
        Ok(())
    }

    fn validate_auth_header(&mut self) -> Result<(), String> {
        if self.auth_type.0 != AUTH_NONE_STR && !HEADER_NAME_PATTERN.is_match(&self.auth_header) {
            self.auth_header = DEFAULT_AUTH_HEADER.to_string();
            return Ok(());
        }
        if !HEADER_NAME_PATTERN.is_match(&self.auth_header)
            || BLOCKED_NAMES.contains(&self.auth_type.0.as_str())
        {
            return Err("invalid API key header name".to_string());
        }
        Ok(())
    }
}

fn validate_endpoint(endpoint: &str) -> Result<(), String> {
    let trimmed = endpoint.trim();
    let u = match url::Url::parse(trimmed) {
        Ok(u) => u,
        Err(_) => return Err("a complete HTTP(S) endpoint URL is required".to_string()),
    };
    if u.host_str().is_none() || (u.scheme() != "http" && u.scheme() != "https") {
        return Err("a complete HTTP(S) endpoint URL is required".to_string());
    }
    if u.username() != "" || u.password().is_some() || trimmed.contains('#') {
        return Err("use an HTTP(S) endpoint without URL credentials or a fragment".to_string());
    }
    Ok(())
}

fn overlay_string(v: Option<&Value>, dst: &mut String) -> Result<(), String> {
    match v {
        None | Some(Value::Null) => Ok(()),
        Some(Value::String(s)) if s.is_empty() => Ok(()),
        Some(v) => {
            let s: String = serde_json::from_value(v.clone()).map_err(|_| {
                *dst = "\x00invalid".to_string();
                String::new()
            })?;
            if s.is_empty() {
                return Ok(());
            }
            *dst = s;
            Ok(())
        }
    }
}

fn overlay_auth_type(v: Option<&Value>, dst: &mut AuthType) -> Result<(), String> {
    match v {
        None | Some(Value::Null) => Ok(()),
        Some(Value::String(s)) if s.is_empty() => Ok(()),
        Some(v) => {
            let s: String = serde_json::from_value(v.clone()).map_err(|_| {
                *dst = auth_none();
                String::new()
            })?;
            if s.is_empty() {
                return Ok(());
            }
            *dst = AuthType(s);
            Ok(())
        }
    }
}

fn overlay_template(v: Option<&Value>, cfg: &mut Config) -> Result<(), String> {
    match v {
        None | Some(Value::Null) => validate_template(&cfg.request_template),
        Some(v) => {
            if !v.is_object() {
                return Err("request template must be a JSON object".to_string());
            }
            let serialized = serde_json::to_string(v)
                .map_err(|_| "request template exceeds 64 KB".to_string())?;
            if serialized.len() > MAX_TEMPLATE_BYTES {
                return Err("request template exceeds 64 KB".to_string());
            }
            let tpl: Map<String, Value> = serde_json::from_value(v.clone())
                .map_err(|_| "request template must be a JSON object".to_string())?;
            cfg.request_template = tpl;
            validate_template(&cfg.request_template)
        }
    }
}

fn validate_template(tpl: &Map<String, Value>) -> Result<(), String> {
    let _ = visit(Value::Object(tpl.clone()), 0, &|s: String| {
        let remainder = replace_tokens(&s, &|path: String| {
            let parts = match path_parts(&path) {
                Ok(p) => p,
                Err(e) => return Err(e),
            };
            if parts.is_empty() || !VARIABLES.contains(&parts[0].as_str()) {
                return Err(format!("unknown template variable: {path}"));
            }
            Ok(String::new())
        })?;
        if remainder.contains("{{") || remainder.contains("}}") {
            return Err("invalid template placeholder".to_string());
        }
        Ok(Value::String(s))
    })?;
    Ok(())
}

fn overlay_headers(v: Option<&Value>, cfg: &mut Config) -> Result<(), String> {
    match v {
        None | Some(Value::Null) => Ok(()),
        Some(v) => {
            if !v.is_object() {
                return Err(
                    "custom headers must be a JSON object with at most 20 entries".to_string(),
                );
            }
            let headers: Map<String, Value> = serde_json::from_value(v.clone()).map_err(|_| {
                "custom headers must be a JSON object with at most 20 entries".to_string()
            })?;
            if headers.len() > MAX_HEADERS {
                return Err(
                    "custom headers must be a JSON object with at most 20 entries".to_string(),
                );
            }
            let mut out = Map::new();
            for (name, raw) in headers.iter() {
                if !HEADER_NAME_PATTERN.is_match(name)
                    || BLOCKED_NAMES.iter().any(|b| b.eq_ignore_ascii_case(name))
                    || BLOCKED_KEYS.contains(&name.as_str())
                {
                    return Err(format!("header cannot be configured: {name}"));
                }
                let value = match raw.as_str() {
                    Some(s) => s.to_string(),
                    None => return Err(format!("invalid header value: {name}")),
                };
                if value.contains('\r')
                    || value.contains('\n')
                    || value.len() > MAX_HEADER_VALUE_BYTES
                {
                    return Err(format!("invalid header value: {name}"));
                }
                out.insert(name.clone(), Value::String(value));
            }
            cfg.headers = out;
            Ok(())
        }
    }
}

fn overlay_response_path(v: Option<&Value>, cfg: &mut Config) -> Result<(), String> {
    const MSG: &str = "response field path is required (use $ for the entire JSON response)";
    match v {
        None | Some(Value::Null) => {}
        Some(v) => {
            let s: String = serde_json::from_value(v.clone()).map_err(|_| MSG.to_string())?;
            cfg.response_path = s;
        }
    }
    cfg.response_path = cfg.response_path.trim().to_string();
    if cfg.response_path.is_empty() {
        return Err(MSG.to_string());
    }
    let _ = path_parts(&cfg.response_path)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// path handling
// ---------------------------------------------------------------------------

fn path_parts(path: &str) -> Result<Vec<String>, String> {
    let path = path.trim();
    if path == "$" {
        return Ok(Vec::new());
    }
    let without_prefix = path.strip_prefix("$.").unwrap_or(path);
    let normalized = ARRAY_INDEX_RE.replace_all(without_prefix, ".$1");
    if !FIELD_PATH_RE.is_match(&normalized) {
        return Err(format!("invalid field path: {path}"));
    }
    let parts: Vec<String> = normalized.split('.').map(|s| s.to_string()).collect();
    if parts.iter().any(|p| BLOCKED_KEYS.contains(&p.as_str())) {
        return Err("unsafe field path".to_string());
    }
    Ok(parts)
}

fn read_path<'a>(value: &'a Value, parts: &[String]) -> (Option<&'a Value>, bool) {
    let mut current: &'a Value = value;
    for key in parts.iter() {
        match current {
            Value::Object(node) => match node.get(key) {
                Some(next) => current = next,
                None => return (None, false),
            },
            Value::Array(node) => {
                let i: usize = match key.parse() {
                    Ok(i) => i,
                    Err(_) => return (None, false),
                };
                if i >= node.len() {
                    return (None, false);
                }
                current = &node[i];
            }
            _ => return (None, false),
        }
    }
    (Some(current), true)
}

fn visit(
    value: Value,
    depth: usize,
    fn_: &dyn Fn(String) -> Result<Value, String>,
) -> Result<Value, String> {
    if depth > MAX_TEMPLATE_DEPTH {
        return Err("request template is nested too deeply".to_string());
    }
    match value {
        Value::String(s) => fn_(s),
        Value::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr.into_iter() {
                let rendered = visit(item, depth + 1, fn_)?;
                out.push(rendered);
            }
            Ok(Value::Array(out))
        }
        Value::Object(obj) => {
            let mut out = Map::new();
            for (key, item) in obj.into_iter() {
                if BLOCKED_KEYS.contains(&key.as_str()) {
                    return Err("unsafe template key".to_string());
                }
                let rendered = visit(item, depth + 1, fn_)?;
                out.insert(key, rendered);
            }
            Ok(Value::Object(out))
        }
        other => Ok(other),
    }
}

fn replace_tokens(
    s: &str,
    fn_: &dyn Fn(String) -> Result<String, String>,
) -> Result<String, String> {
    let mut first_err: Option<String> = None;
    let out = TOKEN_PATTERN.replace_all(s, |caps: &regex::Captures| {
        if first_err.is_some() {
            return String::new();
        }
        let path = caps.get(1).map_or("", |m| m.as_str());
        match fn_(path.to_string()) {
            Ok(repl) => repl,
            Err(e) => {
                first_err = Some(e.to_string());
                String::new()
            }
        }
    });
    match first_err {
        Some(e) => Err(e),
        None => Ok(out.to_string()),
    }
}

// ---------------------------------------------------------------------------
// BuildRequest
// ---------------------------------------------------------------------------

/// BuildRequest renders the node's request template from a translated OpenAI
/// chat request. A string that is exactly one placeholder takes the value's own
/// JSON type; an embedded placeholder is interpolated as text.
pub fn build_request(cfg: &Config, model: &str, body: &[u8]) -> Result<Vec<u8>, String> {
    let mut request: Map<String, Value> = Map::new();
    if !body.is_empty() {
        match serde_json::from_slice::<Map<String, Value>>(body) {
            Ok(m) => request = m,
            Err(e) => return Err(format!("customjson.BuildRequest: {e}")),
        }
    }
    let messages_arr = request
        .get("messages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_else(Vec::new);
    let vars: Map<String, Value> = {
        let mut m = Map::new();
        m.insert(
            "prompt".to_string(),
            Value::String(latest_user_text(&messages_arr)),
        );
        m.insert("messages".to_string(), Value::Array(messages_arr));
        m.insert("model".to_string(), Value::String(model.to_string()));
        m.insert("stream".to_string(), Value::Bool(false));
        m.insert("request".to_string(), Value::Object(request));
        m
    };
    let vars_value = Value::Object(vars.clone().into_iter().collect());

    let resolve = |path: &str| -> Result<Value, String> {
        let path = path.trim();
        let parts = path_parts(path)?;
        let (v, found) = read_path(&vars_value, &parts);
        if !found {
            return Err(format!("missing template value: {path}"));
        }
        Ok(v.cloned().unwrap_or(Value::Null))
    };

    let rendered = visit(
        Value::Object(cfg.request_template.clone().into_iter().collect()),
        0,
        &|s: String| {
            if let Some(caps) = EXACT_TOKEN_RE.captures(&s) {
                return resolve(&caps[1]);
            }
            replace_tokens(&s, &|path: String| {
                let v = resolve(&path)?;
                Ok(text_of(&v))
            })
            .map(Value::String)
        },
    )?;

    serde_json::to_vec(&rendered).map_err(|e| format!("customjson.BuildRequest: {e}"))
}

fn latest_user_text(messages: &[Value]) -> String {
    for raw in messages.iter().rev() {
        let msg = match raw.as_object() {
            Some(m) => m,
            None => continue,
        };
        if msg.get("role").and_then(Value::as_str) != Some("user") {
            continue;
        }
        match msg.get("content") {
            Some(Value::String(content)) => return content.clone(),
            Some(Value::Array(content)) => {
                let mut texts: Vec<String> = Vec::new();
                for p in content.iter() {
                    let part = match p.as_object() {
                        Some(p) => p,
                        None => continue,
                    };
                    if part.get("type").and_then(Value::as_str) != Some("text") {
                        continue;
                    }
                    let text = part.get("text").and_then(Value::as_str).unwrap_or("");
                    texts.push(text.to_string());
                }
                return texts.join("\n");
            }
            _ => return String::new(),
        }
    }
    String::new()
}

fn text_of(v: &Value) -> String {
    if let Value::String(s) = v {
        return s.clone();
    }
    serde_json::to_string(v).unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Headers
// ---------------------------------------------------------------------------

/// Headers builds the outbound headers: the node's custom headers, JSON
/// content negotiation, and the connection's secret in the configured place.
pub fn headers(cfg: &Config, api_key: &str) -> Result<Map<String, Value>, String> {
    if cfg.auth_type.0 != AUTH_NONE_STR && api_key.is_empty() {
        return Err("API key is required for this custom JSON endpoint".to_string());
    }
    let mut headers: Map<String, Value> = cfg.headers.clone();
    headers.insert(
        "Content-Type".to_string(),
        Value::String("application/json".to_string()),
    );
    headers.insert(
        "Accept".to_string(),
        Value::String("application/json".to_string()),
    );
    match cfg.auth_type.0.as_str() {
        "bearer" => {
            headers.insert(
                "Authorization".to_string(),
                Value::String(format!("Bearer {api_key}")),
            );
        }
        "api-key" => {
            headers.retain(|name, _| !name.eq_ignore_ascii_case(&cfg.auth_header));
            headers.insert(cfg.auth_header.clone(), Value::String(api_key.to_string()));
        }
        _ => {}
    }
    Ok(headers)
}

// ---------------------------------------------------------------------------
// ExtractText
// ---------------------------------------------------------------------------

/// ExtractText lifts the reply out of the endpoint's JSON response. Strings are
/// returned verbatim; any other value is returned as its JSON encoding.
pub fn extract_text(cfg: &Config, data: &[u8]) -> Result<String, String> {
    let decoded: Value =
        serde_json::from_slice(data).map_err(|_| "invalid JSON response".to_string())?;
    let parts = path_parts(&cfg.response_path)?;
    let (v, found) = read_path(&decoded, &parts);
    if !found || v.is_none() {
        return Err(format!("response field not found: {}", cfg.response_path));
    }
    Ok(text_of(v.unwrap()))
}

// ---------------------------------------------------------------------------
// IsConnection / FromConnection
// ---------------------------------------------------------------------------

/// IsConnection reports whether a connection's providerSpecificData selects a
/// custom JSON endpoint.
pub fn is_connection(psd: &Map<String, Value>) -> bool {
    psd.get("apiType").and_then(Value::as_str) == Some(API_TYPE)
}

/// FromConnection reads and re-validates the configuration a connection
/// carries, returning it with the endpoint it applies to.
pub fn from_connection(psd: &Map<String, Value>) -> Result<(Config, String), String> {
    let endpoint = psd
        .get("baseUrl")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let raw = match serde_json::to_value(psd.get("customJson")) {
        Ok(v) => v,
        Err(e) => return Err(format!("customjson.FromConnection: {e}")),
    };
    let raw_bytes =
        serde_json::to_vec(&raw).map_err(|e| format!("customjson.FromConnection: {e}"))?;
    let cfg = normalize(&raw_bytes, &endpoint)?;
    Ok((cfg, endpoint.trim().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Map;

    const TEST_ENDPOINT: &str = "https://api.example.com/api/run?version=2";

    fn raw_config_of(overrides: &[(&str, Value)]) -> Value {
        let mut cfg: Map<String, Value> = Map::new();
        cfg.insert("method".to_string(), Value::String("POST".to_string()));
        cfg.insert("authType".to_string(), Value::String("bearer".to_string()));
        cfg.insert(
            "authHeader".to_string(),
            Value::String("X-API-Key".to_string()),
        );
        cfg.insert(
            "headers".to_string(),
            Value::Object(Map::from_iter([(
                "X-App".to_string(),
                Value::String("9router".to_string()),
            )])),
        );
        cfg.insert(
            "requestTemplate".to_string(),
            Value::Object(Map::from_iter([
                (
                    "project_id".to_string(),
                    Value::String("{{prompt}}".to_string()),
                ),
                (
                    "history".to_string(),
                    Value::String("{{messages}}".to_string()),
                ),
                ("model".to_string(), Value::String("{{model}}".to_string())),
                (
                    "stream".to_string(),
                    Value::String("{{stream}}".to_string()),
                ),
            ])),
        );
        cfg.insert(
            "responsePath".to_string(),
            Value::String("data.answers[0].text".to_string()),
        );
        for (k, v) in overrides {
            cfg.insert(k.to_string(), v.clone());
        }
        Value::Object(cfg)
    }

    fn must_normalize(raw: &Value) -> Config {
        normalize(
            serde_json::to_string(raw).unwrap().as_bytes(),
            TEST_ENDPOINT,
        )
        .unwrap()
    }

    #[test]
    fn test_build_request_preserves_types_and_interpolates_text() {
        let content = "Example \"input\"\n基础";
        let body = r#"{"messages":[{"role":"user","content":"Example \"input\"\n基础"}],"project_id":"demo-project"}"#;
        let cfg = must_normalize(&raw_config_of(&[(
            "requestTemplate",
            Value::Object(Map::from_iter([
                (
                    "project_id".to_string(),
                    Value::String("{{prompt}}".to_string()),
                ),
                (
                    "history".to_string(),
                    Value::String("{{messages}}".to_string()),
                ),
                ("model".to_string(), Value::String("{{model}}".to_string())),
                (
                    "stream".to_string(),
                    Value::String("{{stream}}".to_string()),
                ),
                (
                    "name".to_string(),
                    Value::String("{{request.project_id}}".to_string()),
                ),
                (
                    "greeting".to_string(),
                    Value::String("Input: {{ prompt }}".to_string()),
                ),
                ("enabled".to_string(), Value::Bool(true)),
                ("limit".to_string(), Value::Number(3.into())),
            ])),
        )]));
        let out = build_request(&cfg, "assistant", body.as_bytes()).unwrap();
        let got: Map<String, Value> = serde_json::from_slice(&out).unwrap();
        let want: Map<String, Value> = Map::from_iter([
            ("project_id".to_string(), Value::String(content.to_string())),
            (
                "history".to_string(),
                Value::Array(vec![Value::Object(Map::from_iter([
                    ("role".to_string(), Value::String("user".to_string())),
                    ("content".to_string(), Value::String(content.to_string())),
                ]))]),
            ),
            ("model".to_string(), Value::String("assistant".to_string())),
            ("stream".to_string(), Value::Bool(false)),
            (
                "name".to_string(),
                Value::String("demo-project".to_string()),
            ),
            (
                "greeting".to_string(),
                Value::String(format!("Input: {content}")),
            ),
            ("enabled".to_string(), Value::Bool(true)),
            ("limit".to_string(), Value::Number(3.into())),
        ]);
        assert_eq!(got, want);
    }

    #[test]
    fn test_build_request_uses_latest_user_text_parts() {
        let body = r#"{"messages":[{"role":"user","content":"old"},{"role":"user","content":[{"type":"text","text":"hello"},{"type":"image_url","image_url":{}},{"type":"text","text":"world"}]},{"role":"assistant","content":"reply"}]}"#;
        let cfg = must_normalize(&Value::Object(Map::new()));
        let out = build_request(&cfg, "assistant", body.as_bytes()).unwrap();
        let got: Map<String, Value> = serde_json::from_slice(&out).unwrap();
        assert_eq!(
            got.get("project_id").and_then(Value::as_str),
            Some("hello\nworld")
        );
    }

    #[test]
    fn test_build_request_default_template() {
        let cfg = must_normalize(&Value::Object(Map::new()));
        let out = build_request(
            &cfg,
            "chat-model",
            br#"{"messages":[{"role":"user","content":"hello"}]}"#,
        )
        .unwrap();
        let got: Map<String, Value> = serde_json::from_slice(&out).unwrap();
        let want: Map<String, Value> = Map::from_iter([
            ("model".to_string(), Value::String("chat-model".to_string())),
            (
                "messages".to_string(),
                Value::Array(vec![Value::Object(Map::from_iter([
                    ("role".to_string(), Value::String("user".to_string())),
                    ("content".to_string(), Value::String("hello".to_string())),
                ]))]),
            ),
            ("project_id".to_string(), Value::String("hello".to_string())),
            ("stream".to_string(), Value::Bool(false)),
        ]);
        assert_eq!(got, want);

        let text = extract_text(
            &cfg,
            br#"{"choices":[{"message":{"content":"hello back"}}]}"#,
        )
        .unwrap();
        assert_eq!(text, "hello back");
    }

    #[test]
    fn test_build_request_missing_variable_fails() {
        let cfg = must_normalize(&Value::Object(Map::from_iter([(
            "requestTemplate".to_string(),
            Value::Object(Map::from_iter([(
                "project_id".to_string(),
                Value::String("{{request.missing}}".to_string()),
            )])),
        )])));
        let result = build_request(&cfg, "x", br#"{"messages":[]}"#);
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("missing template value"));
    }

    #[test]
    fn test_normalize_rejects_invalid_configuration() {
        let tests: &[(&str, &str, Value)] = &[
            ("template array", "requestTemplate", Value::Array(vec![])),
            (
                "unknown variable",
                "requestTemplate",
                Value::Object(Map::from_iter([(
                    "x".to_string(),
                    Value::String("{{secret}}".to_string()),
                )])),
            ),
            (
                "unsafe request path",
                "requestTemplate",
                Value::Object(Map::from_iter([(
                    "x".to_string(),
                    Value::String("{{request.__proto__}}".to_string()),
                )])),
            ),
            (
                "unsafe template key",
                "requestTemplate",
                Value::Object(Map::from_iter([(
                    "__proto__".to_string(),
                    Value::Object(Map::from_iter([(
                        "polluted".to_string(),
                        Value::Bool(true),
                    )])),
                )])),
            ),
            (
                "unclosed placeholder",
                "requestTemplate",
                Value::Object(Map::from_iter([(
                    "x".to_string(),
                    Value::String("{{prompt}".to_string()),
                )])),
            ),
            (
                "wildcard response path",
                "responsePath",
                Value::String("data.*".to_string()),
            ),
            (
                "unsafe response path",
                "responsePath",
                Value::String("constructor".to_string()),
            ),
            (
                "empty response path",
                "responsePath",
                Value::String("  ".to_string()),
            ),
            (
                "authorization header",
                "headers",
                Value::Object(Map::from_iter([(
                    "Authorization".to_string(),
                    Value::String("secret".to_string()),
                )])),
            ),
            (
                "header injection",
                "headers",
                Value::Object(Map::from_iter([(
                    "X-App".to_string(),
                    Value::String("x\r\ny".to_string()),
                )])),
            ),
            ("method", "method", Value::String("TRACE".to_string())),
            (
                "auth type",
                "authType",
                Value::String("unknown".to_string()),
            ),
        ];
        for (field, field_name, value) in tests {
            let result = normalize(
                serde_json::to_string(&raw_config_of(&[(field_name, value.clone())]))
                    .unwrap()
                    .as_bytes(),
                TEST_ENDPOINT,
            );
            assert!(result.is_err(), "Normalize accepted {field} = {value:?}");
        }
    }

    #[test]
    fn test_normalize_deeply_nested_template() {
        let mut nested: Value = Value::String("{{prompt}}".to_string());
        for _ in 0..=MAX_TEMPLATE_DEPTH {
            nested = Value::Object(Map::from_iter([("x".to_string(), nested)]));
        }
        let result = normalize(
            serde_json::to_string(&raw_config_of(&[("requestTemplate", nested)]))
                .unwrap()
                .as_bytes(),
            TEST_ENDPOINT,
        );
        assert!(
            result.is_err(),
            "Normalize accepted a template nested too deeply"
        );
    }

    #[test]
    fn test_normalize_missing_configuration() {
        let result = normalize(
            serde_json::to_string(&Value::Null).unwrap().as_bytes(),
            TEST_ENDPOINT,
        );
        assert!(result.is_err(), "Normalize accepted null");
    }

    #[test]
    fn test_normalize_rejects_invalid_endpoint() {
        for endpoint in [
            "",
            "file:///etc/passwd",
            "https://user:secret@example.com",
            "javascript:alert(1)",
            "https://example.com/#fragment",
        ] {
            let result = normalize(
                serde_json::to_string(&raw_config_of(&[]))
                    .unwrap()
                    .as_bytes(),
                endpoint,
            );
            assert!(result.is_err(), "Normalize accepted endpoint {endpoint}");
        }
    }

    #[test]
    fn test_normalize_drops_undocumented_fields() {
        let cfg = must_normalize(&raw_config_of(&[(
            "script",
            Value::String("alert(1)".to_string()),
        )]));
        let marshaled = cfg.marshal();
        let marshaled_str = serde_json::to_string(&marshaled).unwrap();
        assert!(
            !marshaled_str.contains("script"),
            "stored config kept an undocumented field: {marshaled_str}"
        );
    }

    #[test]
    fn test_extract_text() {
        let cfg = must_normalize(&raw_config_of(&[(
            "responsePath",
            Value::String("data.answers[0].text".to_string()),
        )]));
        let result = extract_text(&cfg, br#"{"data":{"answers":[{"text":"OK"}]}}"#);
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), "OK");

        let whole = Config {
            response_path: "$".to_string(),
            ..defaults()
        };
        for raw in [r#"false"#, r#"0"#, r#"{"project":"demo-project"}"#] {
            let result = extract_text(&whole, serde_json::to_string(&raw).unwrap().as_bytes());
            assert!(result.is_ok());
            assert_eq!(result.unwrap(), raw);
        }
        for raw in [
            r#"{}"#,
            r#"{"data":{"answers":[{"text":null}]}}"#,
            r#"<html>"#,
        ] {
            let result = extract_text(&cfg, serde_json::to_string(&raw).unwrap().as_bytes());
            assert!(
                result.is_err(),
                "ExtractText({raw}) succeeded, want error: {result:?}"
            );
        }
    }

    #[test]
    #[allow(clippy::type_complexity)]
    fn test_headers() {
        let tests: &[(&str, Config, &str, Map<String, Value>, bool)] = &[
            (
                "bearer",
                Config {
                    auth_type: auth_bearer(),
                    headers: Map::from_iter([(
                        "X-App".to_string(),
                        Value::String("9router".to_string()),
                    )]),
                    ..defaults()
                },
                "secret",
                Map::from_iter([
                    ("X-App".to_string(), Value::String("9router".to_string())),
                    (
                        "Content-Type".to_string(),
                        Value::String("application/json".to_string()),
                    ),
                    (
                        "Accept".to_string(),
                        Value::String("application/json".to_string()),
                    ),
                    (
                        "Authorization".to_string(),
                        Value::String("Bearer secret".to_string()),
                    ),
                ]),
                false,
            ),
            (
                "api key replaces a same-named custom header",
                Config {
                    auth_type: auth_api_key(),
                    auth_header: "X-Service-Key".to_string(),
                    headers: Map::from_iter([(
                        "x-service-key".to_string(),
                        Value::String("stale".to_string()),
                    )]),
                    ..defaults()
                },
                "secret",
                Map::from_iter([
                    (
                        "Content-Type".to_string(),
                        Value::String("application/json".to_string()),
                    ),
                    (
                        "Accept".to_string(),
                        Value::String("application/json".to_string()),
                    ),
                    (
                        "X-Service-Key".to_string(),
                        Value::String("secret".to_string()),
                    ),
                ]),
                false,
            ),
            (
                "none sends no credential",
                Config {
                    auth_type: auth_none(),
                    ..defaults()
                },
                "",
                Map::from_iter([
                    (
                        "Content-Type".to_string(),
                        Value::String("application/json".to_string()),
                    ),
                    (
                        "Accept".to_string(),
                        Value::String("application/json".to_string()),
                    ),
                ]),
                false,
            ),
            (
                "key required",
                Config {
                    auth_type: auth_bearer(),
                    ..defaults()
                },
                "",
                Map::new(),
                true,
            ),
        ];
        for (_name, cfg, api_key, want, want_err) in tests {
            let result = headers(cfg, api_key);
            assert_eq!(
                result.is_err(),
                *want_err,
                "Headers error = {result:?}, wantErr {want_err}"
            );
            if !*want_err {
                assert_eq!(
                    result.as_ref().unwrap(),
                    &want.clone(),
                    "Headers = {result:?}, want {want:?}"
                );
            }
        }
    }

    #[test]
    fn test_from_connection() {
        let mut psd: Map<String, Value> = Map::new();
        psd.insert("apiType".to_string(), Value::String(API_TYPE.to_string()));
        psd.insert(
            "baseUrl".to_string(),
            Value::String(TEST_ENDPOINT.to_string()),
        );
        let mut cj: Map<String, Value> = Map::new();
        cj.insert("authType".to_string(), Value::String("none".to_string()));
        cj.insert(
            "responsePath".to_string(),
            Value::String("answer".to_string()),
        );
        psd.insert("customJson".to_string(), Value::Object(cj));
        assert!(is_connection(&psd));
        let (cfg, endpoint) = from_connection(&psd).unwrap();
        assert_eq!(endpoint, TEST_ENDPOINT);
        assert_eq!(cfg.auth_type, auth_none());
        assert_eq!(cfg.response_path, "answer");
        assert!(!is_connection(&Map::from_iter([(
            "apiType".to_string(),
            Value::String("chat".to_string())
        ),])));
    }
}
