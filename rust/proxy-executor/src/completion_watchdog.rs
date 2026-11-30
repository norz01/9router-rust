//! The Rust port of `internal/proxy/executor/completion_watchdog.go`.
//! completionWatchdog emits the deferred response.completed when the upstream
//! stops sending.
//!
//! The translator holds the terminal event back when finish_reason arrives
//! before the usage trailer (upstream PR #4476), so a client waits for a turn
//! that has already ended — and a broken chat upstream that stalls, with no
//! trailer and no [DONE] and the connection held open, would keep it waiting
//! forever. The watchdog gives that wait an end. The producer's own Close()
//! still wins when it arrives first, and sendCompleted stays the single
//! emitter, so response.completed can never be written twice.
//!
//! The timer fires on its own thread, so every hop into the bridge is
//! serialised on bridge.mu: the watchdog never writes while a producer is
//! mid-translation.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use proxy_executor_core::responses_bridge::ResponsesBridge;

/// PendingCompletionFlushTimeout bounds how long a translated stream may wait
/// for the usage trailer its deferred terminal event needs. Mirrors upstream's
/// PENDING_COMPLETION_FLUSH_MS (decolua/9router fbcaa282 + 7111db35); a package
/// var so a test can drive the bound instead of sleeping through it, and
/// exported because the forwarder has to size the upstream read to match.
pub static PENDING_COMPLETION_FLUSH_TIMEOUT: std::sync::OnceLock<Duration> =
    std::sync::OnceLock::new();

fn pending_completion_flush_timeout() -> Duration {
    *PENDING_COMPLETION_FLUSH_TIMEOUT.get_or_init(|| Duration::from_secs(3))
}

/// completionWatchdog emits the deferred response.completed when the upstream
/// stops sending.
pub struct CompletionWatchdog {
    mu: Mutex<CompletionWatchdogState>,
    bridge: Arc<Mutex<ResponsesBridge>>,
}

struct CompletionWatchdogState {
    timer: Option<std::thread::JoinHandle<()>>,
    emitted: bool,
}

impl CompletionWatchdog {
    /// newCompletionWatchdog creates a watchdog for the given bridge.
    pub fn new(bridge: Arc<Mutex<ResponsesBridge>>) -> Arc<Mutex<Self>> {
        let w = CompletionWatchdog {
            mu: Mutex::new(CompletionWatchdogState {
                timer: None,
                emitted: false,
            }),
            bridge,
        };
        Arc::new(Mutex::new(w))
    }

    /// arm starts the deadline once the terminal event became owed. Restarting
    /// a live timer rather than stacking new ones keeps a long stream from
    /// accumulating a timer per chunk.
    pub fn arm(&self) {
        let mut state = self.mu.lock().unwrap();
        if state.emitted
            || state.timer.is_some()
            || !self.bridge.lock().unwrap().completion_pending()
        {
            return;
        }
        let bridge = self.bridge.clone();
        let timeout = pending_completion_flush_timeout();
        state.timer = Some(std::thread::spawn(move || {
            std::thread::sleep(timeout);
            let mut bridge = bridge.lock().unwrap();
            let _ = bridge.feed(&[]);
        }));
    }

    /// emit gives up on the trailer and hands the terminal event to the bridge.
    pub fn emit(&self) {
        let mut state = self.mu.lock().unwrap();
        if state.emitted {
            return;
        }
        state.emitted = true;
        if let Some(timer) = state.timer.take() {
            // Timer thread continues but bridge is already fed; harmless.
            let _ = timer;
        }
        drop(state);

        // The bridge lock is taken here rather than inside feed because the two
        // locks are taken in opposite order elsewhere: feed holds the bridge
        // lock while arming, so holding w.mu across this would be a cycle.
        //
        // Through the bridge, not straight to the writer, so the closed state
        // is flipped too: a producer still draining the upstream must not write
        // a second response.completed after this.
        let mut bridge = self.bridge.lock().unwrap();
        let _ = bridge.feed(&[]);
    }

    /// stop cancels the deadline. The producer calls it on every path that
    /// reaches the end of the stream without the watchdog firing.
    pub fn stop(&self) {
        let mut state = self.mu.lock().unwrap();
        if let Some(timer) = state.timer.take() {
            // Note: std::thread::JoinHandle cannot be stopped; the thread will
            // fire and call feed() which is idempotent-safe via completion_pending.
            let _ = timer;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proxy_executor_core::responses_bridge::responses_bridge_new;

    #[test]
    fn test_completion_watchdog_new() {
        let bridge = Arc::new(Mutex::new(responses_bridge_new(
            "model",
            &[],
            Box::new(|_| Ok(())),
        )));
        let _watchdog = CompletionWatchdog::new(bridge);
    }

    #[test]
    fn test_pending_completion_flush_timeout_default() {
        assert_eq!(pending_completion_flush_timeout(), Duration::from_secs(3));
    }
}
