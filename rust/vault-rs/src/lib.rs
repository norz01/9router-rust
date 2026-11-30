//! The Rust port of `internal/vault`.

pub mod port;

pub use port::{
    decode_master_key, new_from_env, ERR_DISABLED, ERR_TAMPERED, KEY_SIZE,
    MASTER_KEY_ENV, PREVIOUS_MASTER_KEY_ENV, Vault,
};
