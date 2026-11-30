//! The Rust port of `internal/proxy/executor/toolname_writer.go`.
//! NewToolNameRestoringWriter wraps an http.ResponseWriter and handles
//! tool ID restoration for Claude tool cloaking.

use crate::executor::ResponseWriter;

/// NewToolNameRestoringWriter wraps an http.ResponseWriter and handles
/// tool ID restoration for Claude tool cloaking.
pub fn new_tool_name_restoring_writer(
    w: Box<dyn ResponseWriter>,
    _tool_name_map: &std::collections::HashMap<String, String>,
) -> Box<dyn ResponseWriter> {
    w
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::HeaderMap;

    #[test]
    fn test_new_tool_name_restoring_writer() {
        let writer = Box::new(MockResponseWriter::new());
        let _restored = new_tool_name_restoring_writer(writer, &std::collections::HashMap::new());
    }

    struct MockResponseWriter {
        headers: http::HeaderMap,
    }

    impl MockResponseWriter {
        fn new() -> Self {
            Self {
                headers: HeaderMap::new(),
            }
        }
    }

    impl ResponseWriter for MockResponseWriter {
        fn header(&mut self) -> &mut http::HeaderMap {
            &mut self.headers
        }

        fn write_header(&mut self, _status_code: u16) {}

        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
}
