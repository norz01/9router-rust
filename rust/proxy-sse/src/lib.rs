//! The Rust port of `internal/proxy` SSE streaming.
//! SSECopy, scanner, error classification, stream terminal frames.

#![allow(clippy::collapsible_if)]
#![allow(clippy::new_without_default)]
#![allow(clippy::result_large_err)]
#![allow(clippy::type_complexity)]
#![allow(clippy::question_mark)]
#![allow(dead_code)]
#![allow(clippy::empty_line_after_doc_comments)]
#![allow(clippy::needless_question_mark)]
#![allow(clippy::manual_strip)]

pub mod copy;
pub mod error;
pub mod scanner;
pub mod sse_inband;
pub mod sse_toolcall;
pub mod stream_writer;

pub use copy::{sse_copy, UpstreamFailure};
pub use error::{
    build_stream_error_bytes, classify_stream_abort, SSEClientFormat,
};
pub use scanner::{scan_stream, scan_stream_events, SSEEvent};
pub use sse_inband::{
    detect_inband_sse_error, inband_message, inband_status_code,
    is_event_error_line,
};
pub use sse_toolcall::{new_stream_tool_call_id_fill, StreamToolCallIDFill};
pub use stream_writer::{StreamWriter, write_chunk};
