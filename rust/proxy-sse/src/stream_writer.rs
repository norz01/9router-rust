//! The Rust port of `internal/proxy/stream_writer.go`.
//! StreamWriter wraps an io.Writer and handles flushing if the writer supports it.

use std::io::Write;

/// StreamWriter wraps an io.Writer and handles flushing if the writer supports it.
pub struct StreamWriter<W: Write> {
    w: W,
}

impl<W: Write> StreamWriter<W> {
    /// NewStreamWriter creates a new StreamWriter.
    pub fn new(w: W) -> Self {
        StreamWriter { w }
    }

    /// WriteChunk writes a formatted SSE data chunk: "data: <data>\n\n"
    /// and flushes the writer if it supports flushing.
    pub fn write_chunk(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let mut n = 0;
        n += self.w.write(b"data: ")?;
        n += self.w.write(data)?;
        n += self.w.write(b"\n\n")?;
        self.w.flush()?;
        Ok(n)
    }
}

/// write_chunk is a standalone function that writes an SSE chunk to w and flushes if w supports flushing.
pub fn write_chunk(w: &mut dyn Write, data: &[u8]) -> std::io::Result<usize> {
    let mut n = 0;
    n += w.write(b"data: ")?;
    n += w.write(data)?;
    n += w.write(b"\n\n")?;
    w.flush()?;
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_stream_writer_write_chunk() {
        let mut buf = Vec::new();
        let mut sw = StreamWriter::new(&mut buf);
        let n = sw.write_chunk(b"hello").unwrap();
        let result = String::from_utf8_lossy(&buf);
        assert_eq!(result, "data: hello\n\n");
        assert_eq!(n, result.len());
    }

    #[test]
    fn test_write_chunk_standalone() {
        let mut buf = Vec::new();
        let n = write_chunk(&mut buf, b"test").unwrap();
        let result = String::from_utf8_lossy(&buf);
        assert_eq!(result, "data: test\n\n");
        assert_eq!(n, result.len());
    }

    #[test]
    fn test_write_chunk_empty() {
        let mut buf = Vec::new();
        let n = write_chunk(&mut buf, b"").unwrap();
        let result = String::from_utf8_lossy(&buf);
        assert_eq!(result, "data: \n\n");
        assert_eq!(n, result.len());
    }

    #[test]
    fn test_stream_writer_multiple_chunks() {
        let mut buf = Vec::new();
        let mut sw = StreamWriter::new(&mut buf);
        sw.write_chunk(b"chunk1").unwrap();
        sw.write_chunk(b"chunk2").unwrap();
        let result = String::from_utf8_lossy(&buf);
        assert_eq!(result, "data: chunk1\n\ndata: chunk2\n\n");
    }
}
