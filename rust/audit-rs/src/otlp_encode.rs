//! OTLP/JSON encoding for audit log export.
//! Port of `internal/audit/otlp_encode.go`.

#![allow(non_upper_case_globals)]

use crate::entry::Entry;
use crate::event::SeverityWarn;

const EventNamePrefix: &str = "keirouter.audit.";

/// The structs below are the subset of the OTLP logs data model emitted here,
/// in the protobuf JSON mapping OTLP/HTTP uses: lowerCamelCase field names,
/// 64-bit integers as decimal strings, trace/span ids as hex.

#[derive(Clone, Debug, serde::Serialize)]
pub struct OtlpLogsData {
    pub resource_logs: Vec<OtlpResourceLogs>,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct OtlpResourceLogs {
    pub resource: OtlpResource,
    pub scope_logs: Vec<OtlpScopeLogs>,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct OtlpResource {
    pub attributes: Vec<OtlpKeyValue>,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct OtlpScopeLogs {
    pub scope: OtlpScope,
    pub log_records: Vec<OtlpLogRecord>,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct OtlpScope {
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub version: String,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct OtlpLogRecord {
    pub time_unix_nano: String,
    pub observed_time_unix_nano: String,
    pub severity_number: i32,
    pub severity_text: String,
    pub event_name: String,
    pub body: OtlpAnyValue,
    pub attributes: Vec<OtlpKeyValue>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub trace_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub span_id: String,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct OtlpKeyValue {
    pub key: String,
    pub value: OtlpAnyValue,
}

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum OtlpAnyValue {
    StringValue(String),
    IntValue(String),
    BoolValue(bool),
    DoubleValue(f64),
}

/// strVal creates a string attribute value.
pub fn str_val(s: String) -> OtlpAnyValue {
    OtlpAnyValue::StringValue(s)
}

/// intVal creates an integer attribute value (decimal string).
pub fn int_val(n: i64) -> OtlpAnyValue {
    OtlpAnyValue::IntValue(n.to_string())
}

/// string_attrs converts a map to sorted OTLP key values.
pub fn string_attrs(m: &std::collections::HashMap<String, String>) -> Vec<OtlpKeyValue> {
    let mut keys: Vec<&String> = m.keys().collect();
    keys.sort();
    keys.iter()
        .map(|k| OtlpKeyValue {
            key: k.to_string(),
            value: str_val(m[*k].clone()),
        })
        .collect()
}

/// severity_number maps severity text to OTLP severity number.
pub fn severity_number(text: &str) -> i32 {
    match text {
        SeverityWarn => 13,
        _ => 9, // INFO and ERROR both map to default
    }
}

/// summary is the human-readable record body, e.g.
/// "dashboard session:1a2b keys.delete key_123 -> success".
pub fn summary(en: &Entry) -> String {
    let mut b = String::new();
    if !en.actor_type.is_empty() {
        b.push_str(&en.actor_type);
        b.push(' ');
    }
    if !en.actor.is_empty() {
        b.push_str(&en.actor);
        b.push(' ');
    }
    b.push_str(&en.action);
    if !en.target.is_empty() {
        b.push(' ');
        b.push_str(&en.target);
    }
    b.push_str(" -> ");
    b.push_str(&en.outcome);
    b
}

/// log_record maps an audit row onto an OTLP log record.
pub fn log_record(en: &Entry, observed_unix_nano: String) -> OtlpLogRecord {
    let event_name = format!("{}{}", EventNamePrefix, en.action);
    let mut attrs: Vec<OtlpKeyValue> = Vec::with_capacity(20);

    let add = |attrs: &mut Vec<OtlpKeyValue>, k: &str, v: &str| {
        if !v.is_empty() {
            attrs.push(OtlpKeyValue {
                key: k.to_string(),
                value: str_val(v.to_string()),
            });
        }
    };

    add(&mut attrs, "event.name", &event_name);
    add(&mut attrs, "log.record.uid", &en.id);
    add(&mut attrs, "keirouter.audit.action", &en.action);
    add(&mut attrs, "keirouter.audit.outcome", &en.outcome);
    add(&mut attrs, "keirouter.tenant.id", &en.tenant_id);
    add(&mut attrs, "user.id", &en.actor);
    add(&mut attrs, "keirouter.audit.actor.type", &en.actor_type);
    add(
        &mut attrs,
        "keirouter.audit.resource.type",
        &en.resource_type,
    );
    add(&mut attrs, "keirouter.audit.resource.id", &en.target);
    add(&mut attrs, "client.address", &en.client_ip);
    add(&mut attrs, "user_agent.original", &en.user_agent);
    add(&mut attrs, "http.request.method", &en.http_method);
    add(&mut attrs, "http.route", &en.http_route);
    if en.status_code > 0 {
        attrs.push(OtlpKeyValue {
            key: "http.response.status_code".to_string(),
            value: int_val(en.status_code as i64),
        });
    }
    add(&mut attrs, "keirouter.request.id", &en.request_id);
    add(&mut attrs, "keirouter.audit.chain.id", &en.chain_id);
    if en.chain_seq > 0 {
        attrs.push(OtlpKeyValue {
            key: "keirouter.audit.chain.seq".to_string(),
            value: int_val(en.chain_seq),
        });
    }
    add(&mut attrs, "keirouter.audit.hash", &en.hash);
    if !en.detail.is_empty() && en.detail != "{}" {
        if let Ok(details) =
            serde_json::from_str::<std::collections::HashMap<String, String>>(&en.detail)
        {
            for kv in string_attrs(&details) {
                attrs.push(OtlpKeyValue {
                    key: format!("keirouter.audit.detail.{}", kv.key),
                    value: kv.value,
                });
            }
        }
    }

    let mut trace_id = String::new();
    let mut span_id = String::new();
    if crate::event::valid_hex_id(&en.trace_id, 32) {
        trace_id = en.trace_id.clone();
        if crate::event::valid_hex_id(&en.span_id, 16) {
            span_id = en.span_id.clone();
        }
    }

    OtlpLogRecord {
        time_unix_nano: en
            .created_at
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
            .to_string(),
        observed_time_unix_nano: observed_unix_nano,
        severity_number: severity_number(&en.severity),
        severity_text: en.severity.clone(),
        event_name,
        body: str_val(summary(en)),
        attributes: attrs,
        trace_id,
        span_id,
    }
}

/// encode serializes a batch of entries into OTLP/JSON bytes.
pub fn encode(
    resource: &OtlpResource,
    scope: &OtlpScope,
    batch: &[Entry],
) -> Result<Vec<u8>, Box<dyn std::error::Error + Send + Sync>> {
    let observed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        .to_string();
    let records: Vec<OtlpLogRecord> = batch
        .iter()
        .map(|e| log_record(e, observed.clone()))
        .collect();
    let data = OtlpLogsData {
        resource_logs: vec![OtlpResourceLogs {
            resource: resource.clone(),
            scope_logs: vec![OtlpScopeLogs {
                scope: scope.clone(),
                log_records: records,
            }],
        }],
    };
    Ok(serde_json::to_vec(&data)?)
}
