//! Executor wiring for the axum front door.
//! Routes chat/completions requests to the registered proxy-executor
//! executors instead of falling back to the Go original.

use axum::{
    body::Body,
    extract::{Request, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
    Router,
};
use axum::http::header;
use proxy_executor_core::executor::{Context, Request as ExecutorRequest, ResponseWriter};
use proxy_executor_core::{default_executor, get, register_all};
use proxy_executor::register_all_custom;
use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::SystemTime;

use crate::original::Original;

// ---------------------------------------------------------------------------
// Axum ResponseWriter adapter
// ---------------------------------------------------------------------------

/// Captures the executor's output so it can be turned into an axum Response.
struct AxumResponseWriter {
    status: Option<u16>,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl Default for AxumResponseWriter {
    fn default() -> Self {
        Self {
            status: None,
            headers: HeaderMap::new(),
            body: Vec::new(),
        }
    }
}

impl ResponseWriter for AxumResponseWriter {
    fn header(&mut self) -> &mut HeaderMap {
        &mut self.headers
    }

    fn write_header(&mut self, status_code: u16) {
        self.status = Some(status_code);
    }

    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.body.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Request construction from axum Request
// ---------------------------------------------------------------------------

/// Builds a proxy-executor-core Request from an axum HTTP request.
fn build_executor_request(
    parts: &mut axum::http::request::Parts,
    body: Vec<u8>,
    provider: &str,
) -> ExecutorRequest {
    // Extract API key from Authorization header
    let api_key = parts
        .headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("")
        .to_string();

    // Determine if streaming from Accept header
    let is_stream = parts
        .headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.contains("text/event-stream"))
        .unwrap_or(false);

    // Endpoint override (e.g. Azure)
    let endpoint = parts
        .headers
        .get("x-endpoint-override")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();

    ExecutorRequest {
        ctx: Context::new(),
        client: reqwest::blocking::Client::builder()
            .no_proxy()
            .build()
            .unwrap_or_default(),
        provider: provider.to_string(),
        api_key,
        body,
        is_stream,
        claude_client: false,
        translate_resp: false,
        connection_id: String::new(),
        auth_type: String::new(),
        session_id: String::new(),
        conn_data: HashMap::new(),
        leases: None,
        model_name: String::new(),
        endpoint,
        tool_name_map: HashMap::new(),
        upstream_claude: false,
        lift_reasoning_aliases: false,
        response_buf: None,
        start_time: SystemTime::now(),
        ttft: None,
    }
}

// ---------------------------------------------------------------------------
// Handler
// ---------------------------------------------------------------------------

/// Handles a chat/completions request by dispatching to the registered
/// executor. Falls back to the default OpenAI-compatible executor when no
/// provider-specific executor is registered.
async fn chat_completions(
    State(_original): State<Original>,
    req: Request,
) -> Response {
    let (mut parts, body) = req.into_parts();
    let body_bytes = match axum::body::to_bytes(body, usize::MAX).await {
        Ok(b) => b.to_vec(),
        Err(_) => {
            return (
                StatusCode::BAD_REQUEST,
                "front door: unreadable request body",
            )
                .into_response();
        }
    };

    // Determine provider from the x-provider header, defaulting to openai.
    let provider = parts
        .headers
        .get("x-provider")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("openai")
        .to_string();

    let executor_req = build_executor_request(&mut parts, body_bytes, &provider);

    // Look up the executor; fall back to the default OpenAI-compatible one.
    let executor = get(&provider).unwrap_or(default_executor());

    // Run the synchronous executor in a blocking thread pool.
    let result = tokio::task::spawn_blocking(move || {
        let mut writer = AxumResponseWriter::default();
        let exec_result = executor(&mut writer, &executor_req);
        (writer.status, writer.headers, writer.body, exec_result)
    })
    .await;

    match result {
        Ok((status, headers, body, Ok(()))) => {
            let status = status.unwrap_or(StatusCode::OK.as_u16());
            let mut builder = Response::builder().status(status);
            for (name, value) in &headers {
                builder = builder.header(name, value);
            }
            builder.body(Body::from(body)).unwrap_or_default()
        }
        Ok((_, _, _, Err(e))) => {
            // Executor returned an error.
            let status = StatusCode::BAD_GATEWAY;
            (status, format!("executor error: {e}")).into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("executor panic: {e}"),
        )
            .into_response(),
    }
}

// ---------------------------------------------------------------------------
// Router
// ---------------------------------------------------------------------------

/// Ensures all executors are registered exactly once.
static REGISTRATION: LazyLock<()> = LazyLock::new(|| {
    register_all();
    register_all_custom();
});

fn ensure_registered() {
    let _ = &*REGISTRATION;
}

pub fn router() -> Router<Original> {
    ensure_registered();

    axum::Router::new()
        .route(
            "/v1/chat/completions",
            post(chat_completions),
        )
        .fallback(crate::original::proxy)
}
