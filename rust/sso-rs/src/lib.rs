//! The Rust port of `internal/handlers/sso`.
//! SSO settings handler: OIDC discovery + client-secret probe, SAML
//! configuration check, SP metadata download, and OIDC/SAML login flows.

pub mod oidc_flow;
pub mod oidc_jwt;
pub mod saml_flow;
pub mod sso;

pub use sso::{Handler, new_handler};
