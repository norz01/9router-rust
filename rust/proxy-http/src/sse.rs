//! The Rust port of `internal/proxy/sse.go`.
//! SSE headers and heartbeat writer for streaming responses.

use std::io;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use http::HeaderMap;

// DefaultHeartbeatInterval is the default period for sending SSE keep-alive
// ping comments. Set to 15 seconds so strict clients (Oh My Pi / Cline / Roo)
// with 30-60s idle timeouts never consider the stream stalled during prolonged
// thinking/reasoning phases.
pub const DEFAULT_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);

/// WriteSSEHeaders sets standard SSE headers on the response and writes HTTP 200.
pub fn write_sse_headers(headers: &mut HeaderMap) -> bool {
    headers.insert(http::header::CONTENT_TYPE, "text/event-stream".parse().unwrap());
    headers.insert(http::header::CACHE_CONTROL, "no-cache".parse().unwrap());
    headers.insert(http::header::CONNECTION, "keep-alive".parse().unwrap());
    true
}

/// HeartbeatWriter wraps a writer to periodically emit SSE keep-alive
/// comments (": keep-alive\n\n") when no data has been written for the interval.
/// Thread-safe: synchronizes concurrent writes and flushes.
pub struct HeartbeatWriter<W> {
    w: W,
    interval: Duration,
    last_write: Mutex<SystemTime>,
    mu: Mutex<()>,
    done: Mutex<bool>,
}

impl<W: std::io::Write + Send> HeartbeatWriter<W> {
    /// Create a new HeartbeatWriter wrapping w with the given interval.
    /// If interval is 0, uses DEFAULT_HEARTBEAT_INTERVAL.
    pub fn new(w: W, mut interval: Duration) -> Self {
        if interval == Duration::ZERO {
            interval = DEFAULT_HEARTBEAT_INTERVAL;
        }
        HeartbeatWriter {
            w,
            interval,
            last_write: Mutex::new(SystemTime::now()),
            mu: Mutex::new(()),
            done: Mutex::new(false),
        }
    }

    /// Get a reference to the inner writer.
    pub fn inner(&self) -> &W {
        &self.w
    }

    /// Get a mutable reference to the inner writer.
    pub fn inner_mut(&mut self) -> &mut W {
        &mut self.w
    }

    /// Write data through the heartbeat writer, updating the last write time.
    pub fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let _mu = self.mu.lock().unwrap();
        let mut last = self.last_write.lock().unwrap();
        *last = SystemTime::now();
        self.w.write(buf)
    }

    /// Flush the underlying writer.
    pub fn flush(&mut self) -> io::Result<()> {
        let _mu = self.mu.lock().unwrap();
        self.w.flush()
    }

    /// Close the heartbeat writer.
    pub fn close(&mut self) -> io::Result<()> {
        let mut done = self.done.lock().unwrap();
        *done = true;
        Ok(())
    }

    /// Check if the writer is done (closed).
    pub fn is_done(&self) -> bool {
        *self.done.lock().unwrap()
    }

    /// Check if a heartbeat should be sent (time since last write >= interval).
    pub fn should_heartbeat(&self) -> bool {
        let last = self.last_write.lock().unwrap();
        last.elapsed().unwrap_or(Duration::ZERO) >= self.interval
    }
}

impl<W: std::io::Write + Send> std::io::Write for HeartbeatWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_write_sse_headers() {
        let mut headers = HeaderMap::new();
        write_sse_headers(&mut headers);
        assert_eq!(
            headers.get("content-type").unwrap(),
            "text/event-stream"
        );
        assert_eq!(
            headers.get("cache-control").unwrap(),
            "no-cache"
        );
        assert_eq!(
            headers.get("connection").unwrap(),
            "keep-alive"
        );
    }

    #[test]
    fn test_heartbeat_writer_write() {
        let mut buf = Vec::new();
        let mut hw = HeartbeatWriter::new(&mut buf, Duration::from_secs(15));
        hw.write(b"test data").unwrap();
        assert_eq!(&buf, b"test data");
    }

    #[test]
    fn test_heartbeat_writer_flush() {
        let mut buf = Vec::new();
        let mut hw = HeartbeatWriter::new(&mut buf, Duration::from_secs(15));
        hw.write(b"test").unwrap();
        hw.flush().unwrap();
        assert_eq!(&buf, b"test");
    }

    #[test]
    fn test_heartbeat_writer_close() {
        let mut buf = Vec::new();
        let mut hw = HeartbeatWriter::new(&mut buf, Duration::from_secs(15));
        hw.write(b"test").unwrap();
        hw.close().unwrap();
        assert!(hw.is_done());
    }

    #[test]
    fn test_default_heartbeat_interval() {
        assert_eq!(DEFAULT_HEARTBEAT_INTERVAL, Duration::from_secs(15));
    }

    #[test]
    fn test_should_heartbeat() {
        let mut buf = Vec::new();
        let hw = HeartbeatWriter::new(&mut buf, Duration::from_secs(1));
        // Immediately after creation, should_heartbeat should be false
        assert!(!hw.should_heartbeat());
    }
}
