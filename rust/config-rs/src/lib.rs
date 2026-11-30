//! The Rust port of `internal/config/`.
//!
//! Loads configuration from environment variables, the `.env` file and
//! platform defaults, reproducing viper's precedence (OS environment > `.env`
//! file > hard-coded defaults) without viper. Logging goes through `tracing`
//! so the host can install a subscriber; without one the warn/error calls are
//! no-ops, matching the Go original's "log and continue" behaviour.
//!
//! `resolve_data_dir`, `load_config` and `sync_env` are public so the front
//! door (`rust/app`) can construct configuration directly; the viper-based
//! dependency-injection functions (`NewViper`, `ProvideViper`, `ProvideConfig`,
//! `LoadConfigFromViper`) are not ported because `rust/app` wires its own
//! dependencies by hand (ADR-005).

pub mod port;

pub use port::{
    Config, config_bool, config_str, load_config, load_config_with, parse_env_file,
    resolve_data_dir, resolve_db_path, sync_env,
};
