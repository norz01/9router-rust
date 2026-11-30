//! The Rust port of `internal/proxy/stream_writer.go`.
//! StreamWriter wraps an io.Writer and handles flushing.

/// StreamWriter wraps an io.Writer and handles flushing if the writer supports it.
pub struct StreamWriter<W: std::io::Write> {
    w: W,
    flusher: Option<Box<dyn FnMut()>>,
}

impl<W: std::io::Write> StreamWriter<W> {
    /// NewStreamWriter creates a new StreamWriter.
    pub fn new(w: W) -> Self {
        Self { w, flusher: None }
    }

    /// WriteChunk writes a formatted SSE data chunk: "data: <data>\n\n"
    /// and flushes the writer if it supports flushing.
    pub fn write_chunk(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let s = format!("data: {}\n\n", String::from_utf8_lossy(data));
        let n = self.w.write(s.as_bytes())?;
        if let Some(ref mut f) = self.flusher {
            f();
        }
        Ok(n)
    }

    /// Set a flush callback.
    pub fn set_flusher<F: FnMut() + 'static>(&mut self, f: F) {
        self.flusher = Some(Box::new(f));
    }
}

/// WriteChunk is a standalone function that writes an SSE chunk to w.
pub fn write_chunk<W: std::io::Write>(w: &mut W, data: &[u8]) -> std::io::Result<usize> {
    let s = format!("data: {}\n\n", String::from_utf8_lossy(data));
    w.write(s.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_write_chunk() {
        let mut buf = Vec::new();
        let mut sw = StreamWriter::new(&mut buf);
        sw.write_chunk(b"hello").unwrap();
        let s = String::from_utf8(buf).unwrap();
        assert_eq!(s, "data: hello\n\n");
    }

    #[test]
    fn test_write_chunk_standalone() {
        let mut buf = Vec::new();
        write_chunk(&mut buf, b"test").unwrap();
        let s = String::from_utf8(buf).unwrap();
        assert_eq!(s, "data: test\n\n");
    }
}
