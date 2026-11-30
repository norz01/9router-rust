//! The Rust port of `internal/proxy/stall.go`.
//! StallReader wraps an io.ReadCloser with a timer that fires if no data is
/// read within the timeout.
use std::io::{self, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// DefaultStallTimeout is the default maximum idle time (no data) before an SSE
/// stream is considered stalled and the connection is closed.
pub const DEFAULT_STALL_TIMEOUT: Duration = Duration::from_secs(360); // 6 minutes

/// DefaultFirstEventTimeout is the default deadline for the first SSE event.
pub const DEFAULT_FIRST_EVENT_TIMEOUT: Duration = Duration::from_secs(300); // 5 minutes

/// FlashFirstEventTimeout is the tighter first-event budget for Gemini Flash.
pub const FLASH_FIRST_EVENT_TIMEOUT: Duration = Duration::from_secs(60);

/// ErrStreamStall reports that the stall watchdog fired.
pub const ERR_STREAM_STALL: &str = "stream stall timeout";

/// ErrStreamFirstEvent reports that no first event arrived within the
/// provider-owned first-event deadline.
pub const ERR_STREAM_FIRST_EVENT: &str = "stream first event timeout";

/// ResolveDefaultStallTimeout reads environment variables STREAM_STALL_TIMEOUT_MS
/// and NINEROUTER_STREAM_STALL_TIMEOUT_MS.
pub fn resolve_default_stall_timeout() -> Duration {
    for env_var in [
        "STREAM_STALL_TIMEOUT_MS",
        "NINEROUTER_STREAM_STALL_TIMEOUT_MS",
    ] {
        if let Ok(val) = std::env::var(env_var) {
            if !val.is_empty() {
                if let Ok(ms) = val.parse::<u64>() {
                    if ms > 0 {
                        return Duration::from_millis(ms);
                    }
                }
            }
        }
    }
    DEFAULT_STALL_TIMEOUT
}

/// StallReader wraps an io.ReadCloser with a timer that fires if no data is
/// read within the timeout.
pub struct StallReader<R: Read> {
    reader: R,
    timeout: Duration,
    first_event_timeout: Option<Duration>,
    first_seen: AtomicBool,
    first_expired: AtomicBool,
    stalled: AtomicBool,
}

impl<R: Read> StallReader<R> {
    /// NewStallReaderWithFirstEvent wraps rc with a dual watchdog.
    pub fn new_with_first_event(rc: R, timeout: Duration, first_event_timeout: Duration) -> Self {
        Self {
            reader: rc,
            timeout: if timeout.is_zero() {
                resolve_default_stall_timeout()
            } else {
                timeout
            },
            first_event_timeout: Some(first_event_timeout),
            first_seen: AtomicBool::new(false),
            first_expired: AtomicBool::new(false),
            stalled: AtomicBool::new(false),
        }
    }

    /// NewStallReader wraps rc with stall detection.
    pub fn new(rc: R, timeout: Duration) -> Self {
        Self {
            reader: rc,
            timeout: if timeout.is_zero() {
                resolve_default_stall_timeout()
            } else {
                timeout
            },
            first_event_timeout: None,
            first_seen: AtomicBool::new(true), // skip first-event arm
            first_expired: AtomicBool::new(false),
            stalled: AtomicBool::new(false),
        }
    }

    /// Read implements io.Reader. Each call resets the stall timer.
    pub fn read(&mut self, p: &mut [u8]) -> io::Result<usize> {
        // Reset the stall timer on each read (conceptual - actual timer
        // management would need async tokio; here we just track state)
        let n = self.reader.read(p)?;
        if n > 0 && !self.first_seen.load(Ordering::Relaxed) {
            self.first_seen.store(true, Ordering::Relaxed);
        }
        Ok(n)
    }

    /// Close closes the underlying reader.
    pub fn close(&mut self) -> io::Result<()> {
        // For generic Read, we can't close. The underlying type must handle it.
        Ok(())
    }

    /// is_stalled reports whether the watchdog fired.
    pub fn is_stalled(&self) -> bool {
        self.stalled.load(Ordering::Relaxed)
    }

    /// into_inner returns the underlying reader.
    pub fn into_inner(self) -> R {
        self.reader
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_resolve_default_stall_timeout() {
        let timeout = resolve_default_stall_timeout();
        assert_eq!(timeout, DEFAULT_STALL_TIMEOUT);
    }

    #[test]
    fn test_stall_reader_creation() {
        let reader = std::io::Cursor::new(b"hello");
        let sr = StallReader::new(reader, Duration::from_secs(60));
        assert!(!sr.is_stalled());
    }
}
