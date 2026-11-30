//! The Rust port of `internal/proxy/aws`.
//! AWS credential resolution and Signature Version 4 signing for Amazon Bedrock.
//!
//! SigV4 is hand-rolled rather than pulled from the AWS SDK because every request
//! signed here is a single POST (or GET) with a JSON body and no query string — the
//! canonicalisation cases that make SigV4 error-prone (multi-value headers, query ordering,
//! S3's single-encoded paths) never arise. The credentials resolver is where the SDK's
//! value actually lives: it is what makes `aws sso login --profile X` work.

#![allow(clippy::collapsible_if)]
#![allow(clippy::manual_range_contains)]
#![allow(clippy::redundant_closure)]
#![allow(clippy::unnecessary_sort_by)]
#![allow(clippy::needless_borrows_for_generic_args)]

pub mod credentials;
pub mod sigv4;

pub use credentials::{
    CredentialMode, Credentials, DEFAULT_REGION, Loader, NO_EXPIRY_TTL, ProfileInput,
    REFRESH_LEAD_MS, RESOLVE_TIMEOUT, Resolved, Resolver, StaticInput,
};
pub use sigv4::SignOptions;
pub use sigv4::{
    SIGV4_ALGORITHM, SIGV4_KEY_PREFIX, SIGV4_TERMINATOR, redact_signed_headers, sign_request,
    sign_request_at,
};
