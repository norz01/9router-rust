//! The Rust port of `internal/proxy/retry.go`.
//! Transient upstream retry policy with per-seat attempt budget.

use crate::client::{Context, ProxyError, resolve_seat_budget};
use std::collections::HashMap;
use std::io;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tokio::time::sleep;

// ---------------------------------------------------------------------------
// Policy
// ---------------------------------------------------------------------------

/// transient_retry_policy is the Go form of upstream's DEFAULT_RETRY_CONFIG
/// (open-sse/config/runtimeConfig.js:78-83): how many extra attempts a
/// temporarily-unavailable upstream gets, and how long to wait between them.
///
///	502: 3 attempts @3s   503: 3 attempts @2s   504: 2 attempts @3s
///
/// 429 is deliberately absent. Upstream sets its attempts to 0 there so a
/// throttled credential is handed to the next account instead of being retried
/// against the same window, and this gateway keeps that contract: a 429 belongs
/// to the account-fallback path, not here.
pub fn transient_retry_policy() -> HashMap<u16, (i32, Duration)> {
    let mut m = HashMap::new();
    m.insert(
        http::StatusCode::BAD_GATEWAY.as_u16(),
        (3, Duration::from_secs(3)),
    );
    m.insert(
        http::StatusCode::SERVICE_UNAVAILABLE.as_u16(),
        (3, Duration::from_secs(2)),
    );
    m.insert(
        http::StatusCode::GATEWAY_TIMEOUT.as_u16(),
        (2, Duration::from_secs(3)),
    );
    m
}

#[derive(Debug, Clone, Copy)]
pub struct TransientRetry {
    pub attempts: i32,
    pub delay: Duration,
}

// ---------------------------------------------------------------------------
// retry_transient_upstream
// ---------------------------------------------------------------------------

/// retry_transient_upstream repeats a failed transient attempt per
/// [`transient_retry_policy`], bounded by per-seat attempt budget.
///
/// `send` is called once initially, then again for each retry while the error
/// is an UpstreamError whose status code is in the policy. Returns the first
/// successful response or the last error.
pub async fn retry_transient_upstream<F, Fut>(
    ctx: &Context,
    mut send: F,
) -> Result<reqwest::Response, ProxyError>
where
    F: FnMut(&Context) -> Fut,
    Fut: std::future::Future<Output = Result<reqwest::Response, ProxyError>>,
{
    let seat_budget_ms = resolve_seat_budget(ctx);
    let start_time = Instant::now();

    let mut resp = send(ctx).await;
    let ue = match &resp {
        Err(ProxyError::Upstream(e)) => Some(e.status_code()),
        _ => None,
    };

    let policy = match ue.and_then(|code| transient_retry_policy().get(&code).copied()) {
        Some((attempts, delay)) => TransientRetry { attempts, delay },
        None => return resp,
    };

    for _attempt in 1..=policy.attempts {
        let elapsed = start_time.elapsed().as_millis() as i64;
        let wait_ms = policy.delay.as_millis() as i64;

        if seat_budget_ms > 0 && elapsed + wait_ms > seat_budget_ms {
            return resp;
        }

        if let Err(_wait_err) = sleep_ctx(ctx, policy.delay).await {
            return resp;
        }

        resp = send(ctx).await;
        match &resp {
            Err(ProxyError::Upstream(e)) => {
                let code = e.status_code();
                if transient_retry_policy().get(&code).is_some() {
                    continue;
                }
                return resp;
            }
            _ => return resp,
        }
    }

    resp
}

// ---------------------------------------------------------------------------
// sleep_ctx
// ---------------------------------------------------------------------------

/// sleep_ctx waits for d, or returns early when ctx ends.
pub async fn sleep_ctx(ctx: &Context, d: Duration) -> Result<(), io::Error> {
    if d.is_zero() {
        if ctx.cancelled() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "context cancelled",
            ));
        }
        return Ok(());
    }
    let cancelled = ctx.cancelled.clone();
    tokio::select! {
        _ = sleep(d) => Ok(()),
        _ = async move {
            while !cancelled.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        } => Err(io::Error::new(io::ErrorKind::Interrupted, "context cancelled")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_transient_retry_policy() {
        let policy = transient_retry_policy();
        assert_eq!(policy.get(&502), Some(&(3, Duration::from_secs(3))));
        assert_eq!(policy.get(&503), Some(&(3, Duration::from_secs(2))));
        assert_eq!(policy.get(&504), Some(&(2, Duration::from_secs(3))));
        assert!(!policy.contains_key(&429));
    }
}
