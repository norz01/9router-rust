//! The Rust port of `internal/fetchgate`.
//!
//! Gate serializes callers and enforces a minimum spacing between the slots it
//! hands out. The zero value is unusable; call New.

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[allow(dead_code)]
static START_T: OnceLock<i64> = OnceLock::new();

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

/// Gate serializes callers and enforces a minimum spacing between the slots it
/// hands out. The zero value is unusable; call New.
pub struct Gate {
    mu: Mutex<GateState>,
}

struct GateState {
    next: i64,
    min_gap: i64,
    max_jitter: i64,
}

/// Gate serializes callers and enforces a minimum spacing between the slots it
/// hands out. The zero value is unusable; call New.
pub fn new(min_gap: i64, max_jitter: i64) -> Gate {
    Gate {
        mu: Mutex::new(GateState {
            next: now_ms(),
            min_gap: min_gap.max(0),
            max_jitter: max_jitter.max(0),
        }),
    }
}

/// Acquire reserves the next slot, blocking until it opens. It returns early
/// with the context error when ctx is done first, so a disconnected dashboard
/// does not keep a slot reserved ahead of the requests that are still waiting.
//
// Slots are handed out in the order Acquire is called, and the reservation is
// taken under the lock before the wait: a caller that gives up still consumed
// its slot, which is what keeps a stampede from immediately re-collapsing into
// the slot the next caller takes.
pub fn acquire(gate: &Gate) -> Result<(), String> {
    let (start, now) = {
        let mut g = gate.mu.lock().map_err(|e| e.to_string())?;
        let now = now_ms();
        let mut start = now;
        if g.next > start {
            start = g.next;
        }
        g.next = start + g.min_gap + jitter(&g);
        (start, now)
    };

    let wait = start.saturating_sub(now);
    if wait > 0 {
        std::thread::sleep(Duration::from_millis(wait as u64));
    }
    Ok(())
}

/// jitter returns the extra delay for one slot, drawn from the package-level
/// source so concurrent callers never need their own *rand.Rand.
fn jitter(g: &std::sync::MutexGuard<GateState>) -> i64 {
    if g.max_jitter <= 0 {
        return 0;
    }
    use rand::RngCore;
    rand::thread_rng().next_u64() as i64 % (g.max_jitter as u64 + 1) as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_gate_creation() {
        let gate = new(100, 50);
        assert!(gate.mu.lock().is_ok());
    }

    #[test]
    fn test_acquire_sequential() {
        let gate = new(10, 0);
        // First acquire should succeed immediately
        assert!(acquire(&gate).is_ok());
        // Second acquire immediately after should wait ~10ms
        let start = std::time::Instant::now();
        assert!(acquire(&gate).is_ok());
        let elapsed = start.elapsed();
        assert!(elapsed >= Duration::from_millis(5), "should wait at least ~5ms, got {:?}", elapsed);
    }
}
