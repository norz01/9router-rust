//! Controller pairing the per-provider breaker with the per-account semaphore.
//! Port of `internal/resilience/controller.go`.

use std::time::Duration;

use crate::circuit_breaker::{
    BreakerOptions, BreakerStatus, breaker_for_key, is_provider_failure_status,
};
use crate::semaphore::{CancellationToken, Release, SemaphoreOptions, acquire, semaphore_key};
use crate::stalled_tool_loop::{StalledToolLoopDetector, StalledToolLoopOptions};

/// The single entry point the request path uses. It pairs the per-provider
/// breaker with the per-account semaphore so a caller does not have to know
/// which registry to consult or how to build either key.
///
/// The two layers answer different questions and both must pass before a
/// request goes out:
///
///   - the breaker asks "is this provider healthy at all?" — provider-scoped,
///     so one dead provider stops every account's traffic to it;
///   - the semaphore asks "may THIS account take another concurrent request?"
///     — account-scoped, so one busy account does not throttle the others.
pub struct Controller {
    pub breaker: BreakerOptions,
    pub semaphore: SemaphoreOptions,
    pub tool_loop: StalledToolLoopDetector,
}

impl Controller {
    pub fn new(breaker: BreakerOptions, semaphore: SemaphoreOptions) -> Self {
        Controller {
            breaker,
            semaphore,
            tool_loop: StalledToolLoopDetector::new(StalledToolLoopOptions::default()),
        }
    }

    pub fn default_controller() -> Self {
        Self::new(BreakerOptions::default(), SemaphoreOptions::default())
    }
}

/// What `Admit` reports.
#[derive(Clone, Debug)]
pub struct Decision {
    /// Whether the request may proceed to the upstream.
    pub allowed: bool,
    /// How long until the provider's breaker admits a probe. Zero when the
    /// breaker is not the reason for the refusal.
    pub retry_after: Duration,
    /// Names the layer that refused, for logs and the dashboard.
    pub reason: String,
}

impl Controller {
    pub fn admit(&self, provider: &str, _account_key: &str, proxy_hash: &str) -> Decision {
        let b = breaker_for_key(provider, proxy_hash, self.breaker.clone());
        if !b.allow() {
            return Decision {
                allowed: false,
                retry_after: b.retry_after(),
                reason: "breaker".to_string(),
            };
        }
        Decision {
            allowed: true,
            retry_after: Duration::ZERO,
            reason: String::new(),
        }
    }

    /// Reserves a slot on the account semaphore after passing the breaker.
    /// Returns the release function and whether the reservation succeeded.
    pub fn reserve(
        &self,
        provider: &str,
        account_key: &str,
        proxy_hash: &str,
    ) -> (Option<Release>, bool) {
        let d = self.admit(provider, account_key, proxy_hash);
        if !d.allowed {
            return (None, false);
        }
        let cancel_token = CancellationToken::new();
        match acquire(
            &cancel_token,
            &semaphore_key(provider, account_key, proxy_hash),
            self.semaphore.clone(),
        ) {
            Ok(release) => (Some(release), true),
            Err(_) => (None, false),
        }
    }

    /// Records a successful upstream call against the provider breaker and
    /// releases the account slot.
    pub fn report_success(
        &self,
        provider: &str,
        _account_key: &str,
        proxy_hash: &str,
        release: Option<Release>,
    ) {
        if let Some(r) = release {
            r.release();
        }
        breaker_for_key(provider, proxy_hash, self.breaker.clone()).record_success();
    }

    /// Records a failed upstream call against the provider breaker and
    /// releases the account slot. `status` is the HTTP status, or 0 for a
    /// transport error — both count.
    ///
    /// A status that is NOT a provider-level failure (401, 429, a plain 400)
    /// must not be reported here: those say something about the account or the
    /// request, and charging them to the breaker would trip it for every
    /// healthy account.
    pub fn report_failure(
        &self,
        provider: &str,
        _account_key: &str,
        proxy_hash: &str,
        release: Option<Release>,
        status: i32,
    ) {
        if let Some(r) = release {
            r.release();
        }
        if status != 0 && !is_provider_failure_status(status) {
            return;
        }
        breaker_for_key(provider, proxy_hash, self.breaker.clone()).record_failure();
    }

    /// Holds an account's gate for the given duration, used when the upstream
    /// answers 429 so queued and future requests wait instead of piling on.
    pub fn block_account(&self, provider: &str, _account_key: &str, proxy_hash: &str, d: Duration) {
        crate::semaphore::block(&semaphore_key(provider, _account_key, proxy_hash), d);
    }

    pub fn breaker_status(&self, provider: &str) -> BreakerStatus {
        breaker_for_key(provider, "", self.breaker.clone()).status()
    }

    pub fn reset(&mut self) {
        crate::circuit_breaker::reset_all_breakers();
        crate::semaphore::reset_semaphores();
        self.tool_loop = StalledToolLoopDetector::new(StalledToolLoopOptions::default());
    }

    pub fn statuses(&self) -> (Vec<BreakerStatus>, Vec<crate::semaphore::SemaphoreStat>) {
        (
            crate::circuit_breaker::all_breaker_statuses(),
            crate::semaphore::semaphore_stats(),
        )
    }
}
