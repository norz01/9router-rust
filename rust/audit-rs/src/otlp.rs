//! OTLP configuration and exporter for audit log export.
//! Port of `internal/audit/otlp.go`.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicI64, Ordering};
use std::thread;
use std::time::{Duration, SystemTime};

use crate::entry::Entry;
use crate::otlp_encode::encode;
use crate::recorder::{Exporter, ExporterStats};

const SCOPE_NAME: &str = "9router/proxy/internal/audit";
const DEFAULT_SERVICE_NAME: &str = "9router-go";

/// OTLPConfig configures an OTLPExporter. Build it with ResolveOTLPConfig.
#[derive(Clone, Debug)]
pub struct OTLPConfig {
    pub url: String,
    pub headers: HashMap<String, String>,
    pub gzip: bool,
    pub timeout: Duration,
    pub batch_size: i32,
    pub flush_interval: Duration,
    pub max_retries: i32,
    pub queue_size: i32,
    pub resource: HashMap<String, String>,
    pub scope: String,
    pub scope_version: String,
}

impl Default for OTLPConfig {
    fn default() -> Self {
        OTLPConfig {
            url: String::new(),
            headers: HashMap::new(),
            gzip: true,
            timeout: Duration::from_secs(10),
            batch_size: 256,
            flush_interval: Duration::from_secs(2),
            max_retries: 3,
            queue_size: 8192,
            resource: HashMap::new(),
            scope: SCOPE_NAME.to_string(),
            scope_version: String::new(),
        }
    }
}

/// ResolveOTLPConfig builds an OTLPConfig from the standard OTel environment
/// variables. ok is false when no logs endpoint is configured (export off);
/// err explains a configuration that cannot work.
pub fn resolve_otlp_config(
    version: &str,
    instance_id: &str,
    getenv: &dyn Fn(&str) -> String,
) -> (
    OTLPConfig,
    bool,
    Result<(), Box<dyn std::error::Error + Send + Sync>>,
) {
    let mut endpoint = getenv("OTEL_EXPORTER_OTLP_LOGS_ENDPOINT");
    if endpoint.is_empty() {
        let base = getenv("OTEL_EXPORTER_OTLP_ENDPOINT");
        if !base.is_empty() {
            endpoint = logs_url(&base);
        }
    }
    if endpoint.is_empty() {
        return (OTLPConfig::default(), false, Ok(()));
    }
    // Validate scheme
    if !(endpoint.starts_with("http://") || endpoint.starts_with("https://")) {
        return (
            OTLPConfig::default(),
            false,
            Err(Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("audit: invalid OTLP endpoint {}", endpoint),
            ))),
        );
    }
    if getenv("OTEL_EXPORTER_OTLP_LOGS_PROTOCOL") == "grpc"
        || (getenv("OTEL_EXPORTER_OTLP_LOGS_PROTOCOL").is_empty()
            && getenv("OTEL_EXPORTER_OTLP_PROTOCOL") == "grpc")
    {
        return (
            OTLPConfig::default(),
            false,
            Err(Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "audit: OTLP export supports http/json and http/protobuf endpoints only; OTEL_EXPORTER_OTLP_PROTOCOL=grpc is set — set OTEL_EXPORTER_OTLP_LOGS_ENDPOINT to the collector's HTTP port (4318)",
            ))),
        );
    }

    let mut headers = parse_kv(&getenv("OTEL_EXPORTER_OTLP_HEADERS"));
    for (k, v) in parse_kv(&getenv("OTEL_EXPORTER_OTLP_LOGS_HEADERS")) {
        headers.insert(k, v);
    }
    let mut resource = parse_kv(&getenv("OTEL_RESOURCE_ATTRIBUTES"));
    if !getenv("OTEL_SERVICE_NAME").is_empty() {
        resource.insert("service.name".to_string(), getenv("OTEL_SERVICE_NAME"));
    } else if resource
        .get("service.name")
        .map(|v| v.is_empty())
        .unwrap_or(true)
    {
        resource.insert("service.name".to_string(), DEFAULT_SERVICE_NAME.to_string());
    }
    if !version.is_empty()
        && resource
            .get("service.version")
            .map(|v| v.is_empty())
            .unwrap_or(true)
    {
        resource.insert("service.version".to_string(), version.to_string());
    }
    if !instance_id.is_empty()
        && resource
            .get("service.instance.id")
            .map(|v| v.is_empty())
            .unwrap_or(true)
    {
        resource.insert("service.instance.id".to_string(), instance_id.to_string());
    }

    (
        OTLPConfig {
            url: endpoint.clone(),
            headers,
            gzip: true,
            timeout: Duration::from_secs(10),
            batch_size: 256,
            flush_interval: Duration::from_secs(2),
            max_retries: 3,
            queue_size: 8192,
            resource,
            scope: SCOPE_NAME.to_string(),
            scope_version: version.to_string(),
        },
        true,
        Ok(()),
    )
}

fn logs_url(base: &str) -> String {
    let base = base.trim().trim_end_matches('/');
    if base.ends_with("/v1/logs") {
        base.to_string()
    } else {
        format!("{}/v1/logs", base)
    }
}

fn parse_kv(s: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for pair in s.split(',') {
        if let Some(idx) = pair.find('=') {
            let k = pair[..idx].trim();
            if k.is_empty() {
                continue;
            }
            let v = pair[idx + 1..].trim();
            // URL-decode the value
            let decoded: std::borrow::Cow<str> =
                urlencoding::decode(v).unwrap_or_else(|_| v.to_string().into());
            out.insert(k.to_string(), decoded.trim().to_string());
        }
    }
    out
}

/// OTLPExporter ships committed audit rows to an OTLP/HTTP logs endpoint as
/// JSON. Synchronous implementation: enqueue sends immediately.
pub struct OTLPExporter {
    cfg: OTLPConfig,
    client: reqwest::blocking::Client,
    resource: Vec<crate::otlp_encode::OtlpKeyValue>,
    scope: crate::otlp_encode::OtlpScope,
    exported: AtomicI64,
    failed: AtomicI64,
    dropped: AtomicI64,
    last_err: Mutex<String>,
    last_ok: Mutex<Option<SystemTime>>,
}

impl OTLPExporter {
    pub fn new(cfg: OTLPConfig) -> Self {
        let batch_size = if cfg.batch_size <= 0 {
            256
        } else {
            cfg.batch_size
        };
        let timeout = if cfg.timeout <= Duration::ZERO {
            Duration::from_secs(10)
        } else {
            cfg.timeout
        };
        let max_retries = if cfg.max_retries <= 0 {
            3
        } else {
            cfg.max_retries
        };
        let scope = if cfg.scope.is_empty() {
            SCOPE_NAME.to_string()
        } else {
            cfg.scope.clone()
        };
        let client = reqwest::blocking::Client::builder()
            .timeout(timeout)
            .build()
            .unwrap();
        let resource = crate::otlp_encode::string_attrs(&cfg.resource);
        let exporter_scope = crate::otlp_encode::OtlpScope {
            name: scope,
            version: cfg.scope_version.clone(),
        };
        OTLPExporter {
            cfg: OTLPConfig {
                batch_size,
                timeout,
                max_retries,
                ..cfg
            },
            client,
            resource,
            scope: exporter_scope,
            exported: AtomicI64::new(0),
            failed: AtomicI64::new(0),
            dropped: AtomicI64::new(0),
            last_err: Mutex::new(String::new()),
            last_ok: Mutex::new(None),
        }
    }

    pub fn endpoint(&self) -> String {
        self.cfg.url.clone()
    }

    pub fn enqueue(&self, entries: &[Entry]) {
        // Send immediately (synchronous) so tests can verify export behavior
        for e in entries {
            self.export_single(e);
        }
    }

    fn export_single(&self, entry: &Entry) {
        let body = match encode(
            &crate::otlp_encode::OtlpResource {
                attributes: self.resource.clone(),
            },
            &self.scope,
            std::slice::from_ref(entry),
        ) {
            Ok(b) => b,
            Err(err) => {
                self.failed.fetch_add(1, Ordering::SeqCst);
                *self.last_err.lock().unwrap() = format!("encode error: {}", err);
                return;
            }
        };

        let mut backoff = Duration::from_millis(500);
        for attempt in 0.. {
            match post(&self.client, &self.cfg, &body) {
                Ok(_) => {
                    self.exported.fetch_add(1, Ordering::SeqCst);
                    *self.last_err.lock().unwrap() = String::new();
                    *self.last_ok.lock().unwrap() = Some(SystemTime::now());
                    return;
                }
                Err((_retry_after, err)) => {
                    if attempt >= self.cfg.max_retries as usize {
                        self.failed.fetch_add(1, Ordering::SeqCst);
                        *self.last_err.lock().unwrap() = err.to_string();
                        return;
                    }
                    thread::sleep(backoff);
                    backoff = (backoff * 2).min(Duration::from_secs(8));
                }
            }
        }
    }

    pub fn stop(&self, _deadline: Duration) {
        // Synchronous implementation: nothing async to drain.
    }

    pub fn stats(&self) -> ExporterStats {
        ExporterStats {
            endpoint: self.cfg.url.clone(),
            queued: 0,
            exported: self.exported.load(Ordering::SeqCst),
            failed: self.failed.load(Ordering::SeqCst),
            dropped: self.dropped.load(Ordering::SeqCst),
            last_error: self.last_err.lock().unwrap().clone(),
            last_ok: *self.last_ok.lock().unwrap(),
        }
    }
}

impl Exporter for OTLPExporter {
    fn enqueue(&self, entries: &[Entry]) {
        self.enqueue(entries);
    }

    fn stop(&self, deadline: Duration) {
        self.stop(deadline);
    }
}

#[derive(Debug)]
struct PermanentError(String);
impl std::fmt::Display for PermanentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}
impl std::error::Error for PermanentError {}

fn post(
    client: &reqwest::blocking::Client,
    cfg: &OTLPConfig,
    body: &[u8],
) -> Result<Duration, (Duration, Box<dyn std::error::Error + Send + Sync>)> {
    let (_body_bytes, content_encoding) = if cfg.gzip {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        use std::io::Write;
        encoder.write_all(body).unwrap();
        let compressed = encoder.finish().unwrap();
        (compressed, Some("gzip"))
    } else {
        (body.to_vec(), None)
    };

    let mut req_builder = client.post(&cfg.url);
    req_builder = req_builder.header("Content-Type", "application/json");
    if let Some(ce) = content_encoding {
        req_builder = req_builder.header("Content-Encoding", ce);
    }
    for (k, v) in &cfg.headers {
        req_builder = req_builder.header(k, v);
    }

    let resp = req_builder.send().map_err(|e| {
        (
            Duration::ZERO,
            Box::new(e) as Box<dyn std::error::Error + Send + Sync>,
        )
    })?;

    let status = resp.status();
    let retry_after = resp
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .map(parse_retry_after)
        .unwrap_or(Duration::ZERO);

    if status.is_success() {
        Ok(Duration::ZERO)
    } else if status == 429 || status == 502 || status == 503 || status == 504 {
        Err((
            retry_after,
            Box::new(PermanentError(format!("collector returned {}", status))),
        ))
    } else {
        Err((
            Duration::ZERO,
            Box::new(PermanentError(format!("collector returned {}", status))),
        ))
    }
}

fn parse_retry_after(v: &str) -> Duration {
    if v.is_empty() {
        return Duration::ZERO;
    }
    if let Ok(secs) = v.trim().parse::<u64>() {
        if secs > 0 {
            return Duration::from_secs(secs);
        }
    }
    Duration::ZERO
}
