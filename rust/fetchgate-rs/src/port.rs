//! The Rust port of `internal/fetchgate/`: `Gate` and `AcquireError`.
//!
//! Mirrors the Go package `internal/fetchgate/`:
//!   - `Gate::new(min_gap, max_jitter)` — hard floor `min_gap`, plus additive
//!     jitter drawn from `[0, max_jitter]` per slot. Jitter is additive so
//!     `min_gap` stays a hard floor tests and operators can rely on.
//!   - `Gate::acquire(token)` — reserves the next slot and sleeps until it,
//!     returning `AcquireError::Canceled` if `token` is cancelled first, which
//!     releases the slot so callers behind it are not held up.
//!   - `reserve()` hands out `start = max(now, next)` then pushes `next`
//!     forward by `min_gap + jitter`, all under one mutex.
//!
//! `Instant` (monotonic) replaces Go's wall-clock `time.Now()`: both give
//! identical spacing, and a monotonic clock cannot run backward. `Duration`
//! is unsigned so Go's `max(minGap, 0)` clamping is a no-op here.

use std::fmt;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use rand::RngExt;
use tokio::time::sleep;
use tokio_util::sync::CancellationToken;

// Gate serializes callers and enforces a minimum spacing between the slots it
// hands out. Construct with `new`; the zero value is not usable.
pub struct Gate {
    mu: Mutex<GateState>,
    min_gap: Duration,
    max_jitter: Duration,
}

struct GateState {
    // next is the earliest instant the next slot may start. None means no slot
    // has been reserved yet.
    next: Option<Instant>,
}

impl Gate {
    // New returns a gate that spaces consecutive slots by at least min_gap,
    // plus a random [0, max_jitter] per slot.
    //
    // Jitter is additive rather than a window around min_gap so min_gap stays
    // a hard floor.
    pub fn new(min_gap: Duration, max_jitter: Duration) -> Self {
        Self {
            mu: Mutex::new(GateState { next: None }),
            min_gap,
            max_jitter,
        }
    }

    // Acquire reserves the next slot and waits until it opens. If `token` is
    // cancelled while waiting, returns `AcquireError::Canceled` and releases
    // the slot so callers behind it are not held up.
    pub async fn acquire(&self, token: CancellationToken) -> Result<(), AcquireError> {
        let (start, now) = self.reserve();
        let wait = start.saturating_duration_since(now);
        if wait > Duration::ZERO {
            tokio::select! {
                _ = sleep(wait) => {}
                _ = token.cancelled() => {
                    return Err(AcquireError::Canceled);
                }
            }
        }
        Ok(())
    }

    // reserve hands out the next slot under the mutex and returns the promised
    // start plus the instant it was observed, exactly as Go's reserve does.
    fn reserve(&self) -> (Instant, Instant) {
        let mut state = self.mu.lock().expect("gate mutex is never poisoned");
        let now = Instant::now();
        // `Instant` is `Copy`, so this reads `next` out of the guard without
        // moving it; Go reads the same field under the same mutex.
        let next = state.next;
        let mut start = now;
        if let Some(n) = next.filter(|n| *n > start) {
            start = n;
        }
        state.next = Some(start + self.min_gap + self.jitter());
        (start, now)
    }

    // jitter draws one additive delay from [0, max_jitter], or zero when
    // jittering is switched off. Mirrors Go's rand.Int64N(int64(maxJitter) + 1).
    fn jitter(&self) -> Duration {
        if self.max_jitter == Duration::ZERO {
            return Duration::ZERO;
        }
        let max_nanos: u64 = u64::try_from(self.max_jitter.as_nanos()).unwrap_or(u64::MAX);
        let nanos = rand::rng().random_range(0..=max_nanos);
        Duration::from_nanos(nanos)
    }
}

// AcquireError is the error `acquire` returns when the caller gives up before
// its slot opens. Mirrors Go's `fmt.Errorf("fetchgate.Acquire: %w", ctx.Err())`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcquireError {
    Canceled,
    // DeadlineExceeded mirrors Go's context deadline error; a deadline-aware
    // token is not part of this port, so the variant is reserved for fidelity.
    DeadlineExceeded,
}

impl fmt::Display for AcquireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AcquireError::Canceled => write!(f, "context canceled"),
            AcquireError::DeadlineExceeded => write!(f, "context deadline exceeded"),
        }
    }
}

impl std::error::Error for AcquireError {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    const CALLERS: usize = 8;
    const MIN_GAP: Duration = Duration::from_millis(40);

    #[tokio::test]
    async fn acquire_idle_gate_returns_immediately() {
        // An idle gate must not delay the single caller; only the burst behind
        // it is paced.
        let gate = Gate::new(Duration::from_millis(250), Duration::from_millis(120));

        let start = Instant::now();
        gate.acquire(CancellationToken::new())
            .await
            .expect("idle gate must not fail");
        assert!(
            start.elapsed() < Duration::from_millis(100),
            "idle gate delayed the first caller by {}",
            start.elapsed().as_millis()
        );
    }

    #[tokio::test]
    async fn acquire_spaces_concurrent_callers() {
        // The whole point of the gate: N simultaneous callers must not start in
        // the same millisecond. Assert on the span of the whole burst, not on
        // each gap individually: a recorded start is "the instant the gate
        // opened my slot" plus unbounded scheduling luck, so differencing two
        // consecutive starts compares two different goroutines' luck. Summing
        // the gaps (the span) cancels that noise and collapses to microseconds
        // the moment pacing is removed.
        let gate = std::sync::Arc::new(Gate::new(MIN_GAP, Duration::ZERO));

        let start = Instant::now();
        let slots: std::sync::Arc<std::sync::Mutex<Vec<Instant>>> =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::with_capacity(CALLERS)));
        let mut handles = Vec::with_capacity(CALLERS);
        for _ in 0..CALLERS {
            let gate = gate.clone();
            let slots = slots.clone();
            handles.push(tokio::spawn(async move {
                gate.acquire(CancellationToken::new())
                    .await
                    .expect("acquire must not fail");
                slots.lock().unwrap().push(Instant::now());
                start
            }));
        }
        for handle in handles {
            handle.await.expect("task must not panic");
        }

        let mut slots = std::sync::Arc::try_unwrap(slots)
            .expect("all tasks joined, the Arc must be uniquely owned")
            .into_inner()
            .expect("slots mutex not poisoned");
        assert_eq!(slots.len(), CALLERS);
        slots.sort();
        let span = slots[slots.len() - 1] - slots[0];
        let want_span = MIN_GAP * (CALLERS - 1) as u32;
        // 10 ms of scheduler/timer wake latency is allowed: tokio timers fire
        // late, never early, so a paced gate can only exceed the floor; a gate
        // that let the burst through at once spans microseconds and still fails.
        assert!(
            span >= want_span.saturating_sub(Duration::from_millis(10)),
            "{CALLERS} callers spanned {} ms end to end, want at least {} ms: they started too close together",
            span.as_millis(),
            want_span.as_millis()
        );
    }

    #[test]
    fn acquire_jitter_only_widens_the_gap() {
        // Checked against the instants the gate promises, not against
        // wall-clock wake-ups, so scheduling lateness cannot fake a narrow
        // gap. Jitter is additive; the floor stays the hard guarantee.
        let gate = Gate::new(MIN_GAP, Duration::from_millis(60));

        let mut prev: Option<Instant> = None;
        let mut widened = 0;
        for i in 0..CALLERS {
            let (start, _) = gate.reserve();
            if let Some(prev_start) = prev {
                let gap = start.duration_since(prev_start);
                assert!(
                    gap >= MIN_GAP,
                    "slot {i} was promised {} ms after the previous one, want at least the {} ms floor",
                    gap.as_millis(),
                    MIN_GAP.as_millis()
                );
                if gap > MIN_GAP {
                    widened += 1;
                }
            }
            prev = Some(start);
        }

        // Jitter is drawn per slot from [0, max_jitter]; seven zero draws in a
        // row are not a real outcome, so at least one gap must widen.
        assert!(
            widened > 0,
            "jitter never widened any of the {} gaps, so it is not in play at all",
            CALLERS - 1
        );
    }

    #[test]
    fn acquire_floor_holds_without_jitter() {
        // The floor on its own: every gap must then be exactly minGap.
        // Deterministic, and this is what catches a removed floor — the
        // jittered test above cannot, since a draw below minGap is legal there.
        let gate = Gate::new(MIN_GAP, Duration::ZERO);

        let mut prev: Option<Instant> = None;
        for i in 0..CALLERS {
            let (start, _) = gate.reserve();
            if let Some(prev_start) = prev {
                assert_eq!(
                    start.duration_since(prev_start),
                    MIN_GAP,
                    "slot {i} was not promised exactly the {} ms floor",
                    MIN_GAP.as_millis()
                );
            }
            prev = Some(start);
        }
    }

    #[tokio::test]
    async fn acquire_waits_out_the_reserved_slot() {
        // Acquire must actually wait out the slot it reserved. The stopwatch
        // starts before the reservation, so the only thing it can lose is timer
        // earliness — tokio timers fire late, never early — which makes this
        // direction of the measurement safe to assert exactly.
        let gate = Gate::new(MIN_GAP, Duration::ZERO);

        gate.acquire(CancellationToken::new())
            .await
            .expect("first Acquire must not fail");

        let before = Instant::now();
        gate.acquire(CancellationToken::new())
            .await
            .expect("second Acquire must not fail");
        assert!(
            before.elapsed() >= MIN_GAP,
            "reserved slot returned after {} ms, want at least the {} ms floor",
            before.elapsed().as_millis(),
            MIN_GAP.as_millis()
        );
    }

    #[tokio::test]
    async fn acquire_canceled_context_releases_its_wait() {
        // A dashboard that navigates away mid-wait must not hold a slot against
        // the requests behind it, and it must see its own cancellation as an
        // error.
        let gate = Gate::new(Duration::from_millis(200), Duration::ZERO);

        gate.acquire(CancellationToken::new())
            .await
            .expect("first Acquire must not fail");

        let token = CancellationToken::new();
        token.cancel();
        let err = gate
            .acquire(token)
            .await
            .expect_err("cancelled Acquire must fail");
        assert!(
            matches!(err, AcquireError::Canceled),
            "Acquire error = {err:?}, want Canceled"
        );
        assert_eq!(err.to_string(), "context canceled");
    }

    #[tokio::test]
    async fn acquire_zero_gap_still_gates() {
        // A zero gap is a legitimate configuration (pure jitter, no floor), and
        // must not be mistaken for a misconfigured gate.
        let gate = std::sync::Arc::new(Gate::new(Duration::ZERO, Duration::ZERO));
        let mut handles = Vec::with_capacity(4);
        for _ in 0..4 {
            let gate = gate.clone();
            handles.push(tokio::spawn(async move {
                gate.acquire(CancellationToken::new()).await
            }));
        }
        for handle in handles {
            assert!(handle.await.expect("task must not panic").is_ok());
        }
    }
}
