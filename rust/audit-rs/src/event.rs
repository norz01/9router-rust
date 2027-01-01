//! Event: one auditable action.
//! Port of `internal/audit/event.go`.

#![allow(non_upper_case_globals)]

use std::time::{SystemTime, UNIX_EPOCH};

use crate::entry::truncate;

// Outcome values.
pub const OutcomeSuccess: &str = "success";
pub const OutcomeFailure: &str = "failure";
pub const OutcomeDenied: &str = "denied";

// Actor types.
pub const ActorDashboard: &str = "dashboard";
pub const ActorAPIKey: &str = "api_key";
pub const ActorSystem: &str = "system";

// Severity texts, matching OpenTelemetry's severity names.
pub const SeverityInfo: &str = "INFO";
pub const SeverityWarn: &str = "WARN";
pub const SeverityError: &str = "ERROR";

// Event is one auditable action. Only Action is required; the recorder fills
// the time, id and severity.
#[derive(Clone, Debug)]
pub struct Event {
    pub time: SystemTime,
    pub tenant_id: String,
    pub action: String,
    pub outcome: String,
    pub severity: String,
    pub actor_type: String,
    pub actor_id: String,
    pub client_ip: String,
    pub user_agent: String,
    pub method: String,
    pub route: String,
    pub status_code: i32,
    pub resource_type: String,
    pub resource_id: String,
    pub request_id: String,
    pub trace_id: String,
    pub span_id: String,
    // Details are extra attributes. Never put secrets or request bodies here:
    // they are stored and exported verbatim.
    pub details: Option<serde_json::Value>,
}

impl Default for Event {
    fn default() -> Self {
        Event {
            time: UNIX_EPOCH,
            tenant_id: String::new(),
            action: String::new(),
            outcome: String::new(),
            severity: String::new(),
            actor_type: String::new(),
            actor_id: String::new(),
            client_ip: String::new(),
            user_agent: String::new(),
            method: String::new(),
            route: String::new(),
            status_code: 0,
            resource_type: String::new(),
            resource_id: String::new(),
            request_id: String::new(),
            trace_id: String::new(),
            span_id: String::new(),
            details: None,
        }
    }
}

/// OutcomeForStatus maps an HTTP status to an outcome.
pub fn outcome_for_status(status: i32) -> String {
    match status {
        401 | 403 | 429 => OutcomeDenied.to_string(),
        s if s >= 400 || s == 0 => OutcomeFailure.to_string(),
        _ => OutcomeSuccess.to_string(),
    }
}

pub fn severity_for(outcome: &str) -> String {
    match outcome {
        OutcomeFailure | OutcomeDenied => SeverityWarn.to_string(),
        _ => SeverityInfo.to_string(),
    }
}

/// ActionForRoute names an admin request after its chi route pattern:
//
//	POST   /api/keys           -> keys.create
//	PUT    /api/keys/{id}      -> keys.update
//	DELETE /api/keys/{id}      -> keys.delete
//	POST   /api/settings/endpoint -> settings.endpoint
//	GET    /api/settings/backup    -> settings.backup.read
//
// A POST to a sub-path is an RPC-style action and keeps the path as its verb;
// other methods on a sub-path get a CRUD verb suffix. resourceType is the
// first literal segment.
pub fn action_for_route(method: &str, pattern: &str) -> (String, String) {
    let pattern = pattern.strip_prefix("/api").unwrap_or(pattern);
    let lits: Vec<&str> = pattern
        .split('/')
        .filter(|seg| !seg.is_empty() && *seg != "*" && !seg.starts_with('{'))
        .collect();
    if lits.is_empty() {
        return (method.to_lowercase(), String::new());
    }
    let verb = crud_verb(method);
    let resource_type = lits[0].to_string();
    if lits.len() == 1 {
        return (format!("{}.{}", lits[0], verb), resource_type);
    }
    if method == "POST" {
        return (lits.join("."), resource_type);
    }
    (format!("{}.{}", lits.join("."), verb), resource_type)
}

pub fn crud_verb(method: &str) -> String {
    match method {
        "POST" => "create".to_string(),
        "PUT" | "PATCH" => "update".to_string(),
        "DELETE" => "delete".to_string(),
        "GET" | "HEAD" => "read".to_string(),
        _ => method.to_lowercase(),
    }
}

/// ParseTraceparent extracts the trace and parent span ids from a W3C
/// traceparent header ("00-<32 hex>-<16 hex>-<2 hex>"), so an audit record
/// joins the caller's distributed trace. Invalid or all-zero ids yield "".
pub fn parse_traceparent(h: &str) -> (String, String) {
    let parts: Vec<&str> = h.trim().split('-').collect();
    if parts.len() < 4 || parts[0].len() != 2 || parts[0] == "ff" {
        return (String::new(), String::new());
    }
    if !valid_hex_id(parts[1], 32) || !valid_hex_id(parts[2], 16) {
        return (String::new(), String::new());
    }
    (parts[1].to_lowercase(), parts[2].to_lowercase())
}

pub fn valid_hex_id(s: &str, n: usize) -> bool {
    if s.len() != n {
        return false;
    }
    match hex::decode(s) {
        Ok(b) => b.iter().any(|&c| c != 0),
        Err(_) => false,
    }
}

/// toEntry converts an Event to an Entry, filling in defaults.
pub fn to_entry(ev: &Event, tenant_id: &str) -> crate::entry::Entry {
    let now = if ev.time.duration_since(UNIX_EPOCH).unwrap_or_default() == std::time::Duration::ZERO
    {
        SystemTime::now()
    } else {
        ev.time
    };
    let outcome = if ev.outcome.is_empty() {
        OutcomeSuccess.to_string()
    } else {
        ev.outcome.clone()
    };
    let severity = if ev.severity.is_empty() {
        severity_for(&outcome)
    } else {
        ev.severity.clone()
    };
    let tenant = if ev.tenant_id.is_empty() {
        tenant_id.to_string()
    } else {
        ev.tenant_id.clone()
    };
    let detail = match &ev.details {
        Some(d) => serde_json::to_string(d).unwrap_or_else(|_| "{}".to_string()),
        None => "{}".to_string(),
    };
    crate::entry::Entry {
        id: crate::entry::new_entry_id(),
        tenant_id: tenant,
        actor: ev.actor_id.clone(),
        actor_type: ev.actor_type.clone(),
        action: ev.action.clone(),
        target: ev.resource_id.clone(),
        resource_type: ev.resource_type.clone(),
        outcome,
        severity,
        client_ip: ev.client_ip.clone(),
        user_agent: truncate(&ev.user_agent, 512),
        http_method: ev.method.clone(),
        http_route: ev.route.clone(),
        status_code: ev.status_code,
        request_id: ev.request_id.clone(),
        trace_id: ev.trace_id.clone(),
        span_id: ev.span_id.clone(),
        detail,
        chain_id: String::new(),
        chain_seq: 0,
        prev_hash: String::new(),
        hash: String::new(),
        created_at: now,
    }
}
