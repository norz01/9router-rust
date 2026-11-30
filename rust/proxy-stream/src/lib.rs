//! The Rust port of `internal/proxy` stream layer.
//! SSE peeking, content peeking, stream writer, stall reader, empty-body detection.

#![allow(clippy::collapsible_if)]
#![allow(clippy::new_without_default)]
#![allow(clippy::result_large_err)]
#![allow(dead_code)]
#![allow(clippy::empty_line_after_doc_comments)]
#![allow(clippy::needless_question_mark)]
#![allow(clippy::manual_strip)]

pub mod content_peeker;
pub mod error;
pub mod peek;
pub mod stall;
pub mod writer;

pub use content_peeker::{StreamContentPeeker, has_sse_content};
pub use error::{
    UpstreamFailure, ZeroContentError, carries_value, empty_upstream_error, error_envelope_message,
    error_envelope_status, is_zero_content_response, looks_like_sse, missing_completion,
    no_completion_in_stream, terminal_output_status,
};
pub use peek::{DEFAULT_PEEK_BYTES, MAX_PEEK_BYTES, peek_first_stream_event};
pub use stall::{
    DEFAULT_FIRST_EVENT_TIMEOUT, DEFAULT_STALL_TIMEOUT, ERR_STREAM_FIRST_EVENT, ERR_STREAM_STALL,
    FLASH_FIRST_EVENT_TIMEOUT, StallReader, resolve_default_stall_timeout,
};
pub use writer::{StreamWriter, write_chunk};
