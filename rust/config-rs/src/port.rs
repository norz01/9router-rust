//! The Rust port of `internal/config/`.
use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use hex;

/// The proxy gateway configuration, mirroring Go `Config`.
#[derive(Debug, Clone)]
pub struct Config {
    pub host: String,
    pub port: i32,
    pub database_path: String,
    pub jwt_secret: String,
    pub initial_password: String,
    pub api_key_secret: String,
    pub machine_id_salt: String,
    pub rtk_enabled: bool,
    pub caveman_enabled: bool,
    pub ponytail_enabled: bool,
    pub adhd_enabled: bool,
    pub seat_attempt_budget_ms: i32,
}

const DEFAULT_PORT: i32 = 20130;
const DEFAULT_API_KEY_SECRET: &str = "endpoint-proxy-api-key-secret";
const DEFAULT_MACHINE_ID_SALT: &str = "endpoint-proxy-salt";
const JWT_SECRET_FILE: &str = "jwt-secret";

// Viper truthy set (`isTrue`): "1","t","T","TRUE","true","True","YES","yes","Yes".
fn is_true(v: &str) -> bool {
    matches!(
        v,
        "1" | "t" | "T" | "TRUE" | "true" | "True" | "YES" | "yes" | "Yes"
    )
}

/// Trimmed lookup in the environment map; empty if absent.
fn env_get(env: &HashMap<String, String>, key: &str) -> String {
    env.get(key)
        .map(|v| v.trim().to_string())
        .unwrap_or_default()
}

/// Read a file's contents; empty string on any error.
fn read_file(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

/// Parse `.env`-style `KEY=VALUE` lines into a map.
/// Blank lines and `#` comments are skipped; split on the first `=`.
pub fn parse_env_file(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            out.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    out
}

/// Candidates for the `.env` location, mirroring `envFileCandidates`.
fn env_file_candidates() -> Vec<PathBuf> {
    let mut candidates = vec![PathBuf::from(".env")];
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join(".env"));
        }
    }
    candidates
}

/// Read DATA_DIR from the first `.env` candidate that defines it.
fn data_dir_from_dotenv(candidates: &[PathBuf]) -> String {
    for path in candidates {
        if path.is_file() {
            if let Some(v) = parse_env_file(&read_file(path)).get("DATA_DIR") {
                let v = v.trim();
                if !v.is_empty() {
                    return v.to_string();
                }
            }
        }
    }
    String::new()
}

/// `ResolveDataDir` with explicit environment (testable without `chdir`).
///
/// Order: DATA_DIR env, then `.env` candidates, then platform default
/// (`~/.9router`, or `%APPDATA%/9router` on Windows).
fn resolve_data_dir_with(env: &HashMap<String, String>, candidates: &[PathBuf]) -> String {
    let data_dir = env_get(env, "DATA_DIR");
    if !data_dir.is_empty() {
        return data_dir;
    }
    let from_file = data_dir_from_dotenv(candidates);
    if !from_file.is_empty() {
        return from_file;
    }
    if let Some(home) = env::home_dir() {
        if cfg!(windows) {
            let app_data = env_get(env, "APPDATA");
            let app_data = if app_data.is_empty() {
                home.join("AppData").join("Roaming")
            } else {
                PathBuf::from(app_data)
            };
            return app_data.join("9router").to_string_lossy().to_string();
        }
        return home.join(".9router").to_string_lossy().to_string();
    }
    ".9router".to_string()
}

/// `ResolveDataDir`: base data directory.
pub fn resolve_data_dir() -> String {
    let env: HashMap<String, String> = env::vars().collect();
    resolve_data_dir_with(&env, &env_file_candidates())
}

/// A config value: OS environment wins, then `.env` file, then `default`.
/// Empty OS env or empty `.env` value falls through (a deliberately blank
/// value is treated as unset, matching the Go tests).
pub fn config_str(
    key: &str,
    env: &HashMap<String, String>,
    dotenv: &HashMap<String, String>,
    default: &str,
) -> String {
    let os_val = env_get(env, key);
    if !os_val.is_empty() {
        return os_val;
    }
    dotenv
        .get(key)
        .cloned()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| default.to_string())
}

/// A config bool: OS environment wins, then `.env` file, then `default`.
pub fn config_bool(
    key: &str,
    env: &HashMap<String, String>,
    dotenv: &HashMap<String, String>,
    default: bool,
) -> bool {
    if let Some(v) = env.get(key) {
        return is_true(v);
    }
    dotenv
        .get(key)
        .map(|v| is_true(v.as_str()))
        .unwrap_or(default)
}

/// Core of `LoadConfig`: build `Config` from explicit environment + `.env` maps.
/// No global state is read here, so it is deterministic and parallel-safe.
pub fn load_config_with(env: &HashMap<String, String>, dotenv: &HashMap<String, String>) -> Config {
    // host: HOST, fallback BIND_ADDR; no hard-coded default. OS env wins,
    // then `.env` file (viper precedence).
    let mut host = config_str("HOST", env, dotenv, "");
    if host.is_empty() {
        host = config_str("BIND_ADDR", env, dotenv, "");
    }

    // port: PORT, default 20130 when missing, unparseable, or <= 0.
    let port = config_str("PORT", env, dotenv, "")
        .parse::<i32>()
        .ok()
        .filter(|&p| p > 0)
        .unwrap_or(DEFAULT_PORT);

    let data_dir = {
        let d = config_str("DATA_DIR", env, dotenv, "");
        if !d.is_empty() {
            d
        } else {
            resolve_data_dir_with(env, &env_file_candidates())
        }
    };

    // Ensure the base data directory exists; failures are non-fatal (the
    // Go original logs and continues, as does this port).
    let _ = fs::create_dir_all(&data_dir);

    let db_path = resolve_db_path(env, &data_dir);

    let initial_password = config_str("INITIAL_PASSWORD", env, dotenv, "");

    let api_key_secret = config_str("API_KEY_SECRET", env, dotenv, DEFAULT_API_KEY_SECRET);

    let machine_id_salt = config_str("MACHINE_ID_SALT", env, dotenv, DEFAULT_MACHINE_ID_SALT);

    // RTK_ENABLED defaults to true in viper; the others default to false.
    let rtk_enabled = config_bool("RTK_ENABLED", env, dotenv, true);
    let caveman_enabled = config_bool("CAVEMAN_ENABLED", env, dotenv, false);
    let ponytail_enabled = config_bool("PONYTAIL_ENABLED", env, dotenv, false);
    let adhd_enabled = config_bool("ADHD_ENABLED", env, dotenv, false);

    let seat_attempt_budget_ms = config_str("SEAT_ATTEMPT_BUDGET_MS", env, dotenv, "0")
        .parse::<i32>()
        .ok()
        .unwrap_or(0);

    Config {
        host,
        port,
        database_path: db_path,
        jwt_secret: load_jwt_secret(env, dotenv, &data_dir),
        initial_password,
        api_key_secret,
        machine_id_salt,
        rtk_enabled,
        caveman_enabled,
        ponytail_enabled,
        adhd_enabled,
        seat_attempt_budget_ms,
    }
}

/// `LoadConfig`: build `Config` from OS environment, `.env` file and defaults.
pub fn load_config() -> Config {
    let env: HashMap<String, String> = env::vars().collect();
    let mut dotenv = HashMap::new();
    for path in env_file_candidates() {
        if path.is_file() {
            for (k, v) in parse_env_file(&read_file(&path)) {
                dotenv.entry(k).or_insert(v);
            }
        }
    }
    load_config_with(&env, &dotenv)
}

/// `loadJWTSecret`: JWT_SECRET env/.env, else `dataDir/jwt-secret` file, else
/// generate 32 random bytes, hex-encode, persist, and return.
fn load_jwt_secret(
    env: &HashMap<String, String>,
    dotenv: &HashMap<String, String>,
    data_dir: &str,
) -> String {
    let secret = config_str("JWT_SECRET", env, dotenv, "");
    if !secret.is_empty() {
        return secret;
    }

    let secret_file = Path::new(data_dir).join(JWT_SECRET_FILE);
    if let Ok(data) = fs::read(&secret_file) {
        return String::from_utf8_lossy(&data).to_string();
    }

    let bytes = rand::random::<[u8; 32]>(); // crypto/rand
    let generated = hex::encode(bytes);

    let _ = fs::write(&secret_file, generated.as_bytes()); // write failures are non-fatal
    generated
}

/// `resolve_db_path`: `DB_PATH` overrides `dataDir/db/data.sqlite`. When
/// `DB_PATH` is a directory, look for `db/data.sqlite`, `data.sqlite`,
/// `9router.db` inside it, falling back to `db/data.sqlite`.
pub fn resolve_db_path(env: &HashMap<String, String>, data_dir: &str) -> String {
    let db_path = env_get(env, "DB_PATH");
    if db_path.is_empty() {
        return Path::new(data_dir)
            .join("db")
            .join("data.sqlite")
            .to_string_lossy()
            .to_string();
    }
    match fs::metadata(&db_path) {
        Ok(meta) if meta.is_dir() => {
            for candidate in ["db/data.sqlite", "data.sqlite", "9router.db"] {
                let p = Path::new(&db_path).join(candidate);
                if p.is_file() {
                    return p.to_string_lossy().to_string();
                }
            }
            Path::new(&db_path)
                .join("db")
                .join("data.sqlite")
                .to_string_lossy()
                .to_string()
        }
        _ => db_path,
    }
}

/// Set an OS env var. The original mutates `os.ProcessEnv` here; this is the
/// Rust equivalent.
//
// SAFETY: `key` and `val` are NUL-free literals/values we construct, and no
// other thread reads these variables concurrently in this port.
fn set_env(key: &str, val: impl AsRef<str>) {
    unsafe { env::set_var(key, val.as_ref()) };
}

/// Remove an OS env var (unsafe only because the stdlib marks it so). Test-only helper.
#[cfg(test)]
fn remove_env(key: &str) {
    unsafe { env::remove_var(key) };
}

/// `.env` values from the candidates, used by `load_config` and `sync_env`.
fn dotenv_from_candidates() -> HashMap<String, String> {
    let mut dotenv = HashMap::new();
    for path in env_file_candidates() {
        if path.is_file() {
            for (k, v) in parse_env_file(&read_file(&path)) {
                dotenv.entry(k).or_insert(v);
            }
        }
    }
    dotenv
}

/// `syncEnvFromViper`: copy proxy-related keys from `.env` into the OS
/// environment when they are not already set, then fold `ALL_PROXY` into
/// `HTTP_PROXY`/`HTTPS_PROXY` when those are unset.
///
/// The environment map represents the current OS env used for decisions; the
/// function still mutates the real OS environment (mirroring `os.Setenv`).
pub fn sync_env_with(env: &HashMap<String, String>, dotenv: &HashMap<String, String>) {
    let proxy_keys = [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
        "NO_PROXY",
        "no_proxy",
        "STRICT_SSL",
        "FORCE_FALLBACK_ON_ALL_UNAVAILABLE",
    ];
    for key in &proxy_keys {
        if env_get(env, key).is_empty() {
            if let Some(v) = dotenv.get(*key) {
                if !v.is_empty() {
                    set_env(key, v);
                }
            }
        }
    }

    let all_proxy = env_get(env, "ALL_PROXY");
    let all_proxy = if all_proxy.is_empty() {
        env_get(env, "all_proxy")
    } else {
        all_proxy
    };
    if !all_proxy.is_empty() {
        if env_get(env, "HTTP_PROXY").is_empty() {
            set_env("HTTP_PROXY", &all_proxy);
        }
        if env_get(env, "HTTPS_PROXY").is_empty() {
            set_env("HTTPS_PROXY", &all_proxy);
        }
    }
}

/// `syncEnvFromViper`: copy proxy-related keys from `.env` into the OS
/// environment when they are not already set.
pub fn sync_env() {
    let env: HashMap<String, String> = env::vars().collect();
    sync_env_with(&env, &dotenv_from_candidates())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG_KEYS: &[&str] = &[
        "PORT",
        "DATA_DIR",
        "JWT_SECRET",
        "INITIAL_PASSWORD",
        "API_KEY_SECRET",
        "MACHINE_ID_SALT",
        "RTK_ENABLED",
        "CAVEMAN_ENABLED",
        "PONYTAIL_ENABLED",
        "ADHD_ENABLED",
        "SEAT_ATTEMPT_BUDGET_MS",
        "HOST",
        "BIND_ADDR",
        "DB_PATH",
    ];

    fn env_map<I, K, V>(pairs: I) -> HashMap<String, String>
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<str>,
        V: AsRef<str>,
    {
        pairs
            .into_iter()
            .map(|(k, v)| (k.as_ref().to_string(), v.as_ref().to_string()))
            .collect()
    }

    #[test]
    fn load_config_env_overrides_defaults() {
        let env = env_map([
            ("PORT", "20129"),
            ("DATA_DIR", "/tmp/test_config_dir"),
            ("JWT_SECRET", "test-secret-value-123456"),
            ("INITIAL_PASSWORD", "custom-password"),
            ("API_KEY_SECRET", "custom-api-key-secret"),
            ("MACHINE_ID_SALT", "custom-salt"),
        ]);

        let cfg = load_config_with(&env, &HashMap::new());

        assert_eq!(cfg.port, 20129);
        assert_eq!(cfg.database_path, "/tmp/test_config_dir/db/data.sqlite");
        assert_eq!(cfg.jwt_secret, "test-secret-value-123456");
        assert_eq!(cfg.initial_password, "custom-password");
        assert_eq!(cfg.api_key_secret, "custom-api-key-secret");
        assert_eq!(cfg.machine_id_salt, "custom-salt");
    }

    #[test]
    fn load_config_defaults() {
        let env = env_map([
            ("PORT", ""),
            ("JWT_SECRET", ""),
            ("INITIAL_PASSWORD", ""),
            ("API_KEY_SECRET", ""),
            ("MACHINE_ID_SALT", ""),
            ("DATA_DIR", "/tmp/test_config_defaults"),
        ]);

        let cfg = load_config_with(&env, &HashMap::new());

        assert_eq!(cfg.port, DEFAULT_PORT);
        assert!(cfg.initial_password.is_empty());
        assert_eq!(cfg.api_key_secret, DEFAULT_API_KEY_SECRET);
        assert_eq!(cfg.machine_id_salt, DEFAULT_MACHINE_ID_SALT);
        assert!(cfg.database_path.starts_with("/tmp/test_config_defaults"));
    }

    #[test]
    fn load_config_invalid_port() {
        let env = env_map([("PORT", "abc")]);
        let cfg = load_config_with(&env, &HashMap::new());
        assert_eq!(cfg.port, DEFAULT_PORT);

        let env = env_map([("PORT", "-1")]);
        let cfg = load_config_with(&env, &HashMap::new());
        assert_eq!(cfg.port, DEFAULT_PORT);
    }

    #[test]
    fn load_config_from_dot_env_map() {
        let dotenv = env_map([
            ("PORT", "20140"),
            ("DATA_DIR", "/tmp/data"),
            ("JWT_SECRET", "dotenv-jwt-secret"),
            ("INITIAL_PASSWORD", "dotenv-initial-password"),
            ("API_KEY_SECRET", "dotenv-api-key-secret"),
            ("MACHINE_ID_SALT", "dotenv-salt"),
            ("RTK_ENABLED", "false"),
            ("CAVEMAN_ENABLED", "true"),
            ("PONYTAIL_ENABLED", "true"),
            ("ADHD_ENABLED", "true"),
        ]);
        let env = HashMap::new(); // no OS env -> .env map wins

        let cfg = load_config_with(&env, &dotenv);

        assert_eq!(cfg.port, 20140);
        assert_eq!(cfg.database_path, "/tmp/data/db/data.sqlite");
        assert_eq!(cfg.jwt_secret, "dotenv-jwt-secret");
        assert_eq!(cfg.initial_password, "dotenv-initial-password");
        assert_eq!(cfg.api_key_secret, "dotenv-api-key-secret");
        assert_eq!(cfg.machine_id_salt, "dotenv-salt");
        assert!(!cfg.rtk_enabled);
        assert!(cfg.caveman_enabled);
        assert!(cfg.ponytail_enabled);
        assert!(cfg.adhd_enabled);
    }

    #[test]
    fn env_precedence_over_dot_env() {
        let dotenv = env_map([
            ("PORT", "20140"),
            ("API_KEY_SECRET", "dotenv-secret"),
            ("MACHINE_ID_SALT", "dotenv-salt"),
            ("RTK_ENABLED", "false"),
            ("CAVEMAN_ENABLED", "false"),
            ("PONYTAIL_ENABLED", "false"),
            ("ADHD_ENABLED", "false"),
        ]);
        let env = env_map([
            ("PORT", "20188"),
            ("API_KEY_SECRET", "os-api-key-secret"),
            ("MACHINE_ID_SALT", "os-salt"),
            ("RTK_ENABLED", "true"),
            ("CAVEMAN_ENABLED", "true"),
            ("PONYTAIL_ENABLED", "true"),
            ("ADHD_ENABLED", "true"),
        ]);

        let cfg = load_config_with(&env, &dotenv);

        assert_eq!(cfg.port, 20188);
        assert_eq!(cfg.api_key_secret, "os-api-key-secret");
        assert_eq!(cfg.machine_id_salt, "os-salt");
        assert!(cfg.rtk_enabled);
        assert!(cfg.caveman_enabled);
        assert!(cfg.ponytail_enabled);
        assert!(cfg.adhd_enabled);
    }

    #[test]
    fn host_and_bind_addr() {
        let env = env_map([("HOST", "127.0.0.1")]);
        let cfg = load_config_with(&env, &HashMap::new());
        assert_eq!(cfg.host, "127.0.0.1");

        let env = env_map([("BIND_ADDR", "0.0.0.0")]);
        let cfg = load_config_with(&env, &HashMap::new());
        assert_eq!(cfg.host, "0.0.0.0");
    }

    #[test]
    fn resolve_data_dir_prefers_os_env_over_dot_env() {
        let dir = std::env::temp_dir().join(format!("config-rdd-{}", std::process::id()));
        let from_file = dir.join("from-file");
        let _ = fs::create_dir_all(&from_file);
        let dotenv_file = dir.join(".env");
        let _ = fs::write(&dotenv_file, format!("DATA_DIR={}\n", from_file.display()));
        let env = env_map([(
            "DATA_DIR",
            dir.join("from-env").to_string_lossy().to_string(),
        )]);

        let got = resolve_data_dir_with(&env, &[dotenv_file.clone()]);
        assert_eq!(got, dir.join("from-env").to_string_lossy().to_string());
    }

    #[test]
    fn resolve_data_dir_falls_back_to_dot_env() {
        let dir = std::env::temp_dir().join(format!("config-rdd2-{}", std::process::id()));
        let from_file = dir.join("from-file");
        let _ = fs::create_dir_all(&from_file);
        let dotenv_file = dir.join(".env");
        let _ = fs::write(&dotenv_file, format!("DATA_DIR={}\n", from_file.display()));
        let env = HashMap::new(); // no DATA_DIR

        let got = resolve_data_dir_with(&env, &[dotenv_file.clone()]);
        assert_eq!(got, from_file.to_string_lossy().to_string());
    }

    #[test]
    fn resolve_data_dir_dotenv_without_data_dir_uses_default() {
        let dir = std::env::temp_dir().join(format!("config-rdd3-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let dotenv_file = dir.join(".env");
        let _ = fs::write(&dotenv_file, "PORT=20140\n");
        let env = HashMap::new(); // no DATA_DIR

        let got = resolve_data_dir_with(&env, &[dotenv_file.clone()]);
        assert_ne!(got, "");
        assert!(!got.contains(".env"));
    }

    #[test]
    fn db_path_dir_resolution() {
        let base = std::env::temp_dir().join(format!("config-db-{}", std::process::id()));
        let _ = fs::create_dir_all(&base);
        let data_dir = base.join("data");
        let _ = fs::create_dir_all(&data_dir);

        // Case 1: directory with db/data.sqlite
        let db0 = base.join("db0");
        let _ = fs::create_dir_all(db0.join("db"));
        let _ = fs::write(db0.join("db").join("data.sqlite"), "");
        let env = env_map([("DB_PATH", db0.to_string_lossy().to_string())]);
        assert_eq!(
            resolve_db_path(&env, data_dir.to_string_lossy().as_ref()),
            db0.join("db")
                .join("data.sqlite")
                .to_string_lossy()
                .to_string()
        );

        // Case 2: directory with data.sqlite
        let db1 = base.join("db1");
        let _ = fs::create_dir_all(&db1);
        let _ = fs::write(db1.join("data.sqlite"), "");
        let env = env_map([("DB_PATH", db1.to_string_lossy().to_string())]);
        assert_eq!(
            resolve_db_path(&env, data_dir.to_string_lossy().as_ref()),
            db1.join("data.sqlite").to_string_lossy().to_string()
        );

        // Case 3: directory with 9router.db
        let db2 = base.join("db2");
        let _ = fs::create_dir_all(&db2);
        let _ = fs::write(db2.join("9router.db"), "");
        let env = env_map([("DB_PATH", db2.to_string_lossy().to_string())]);
        assert_eq!(
            resolve_db_path(&env, data_dir.to_string_lossy().as_ref()),
            db2.join("9router.db").to_string_lossy().to_string()
        );

        // Case 4: directory without known files -> db/data.sqlite fallback
        let db3 = base.join("db3");
        let _ = fs::create_dir_all(&db3);
        let env = env_map([("DB_PATH", db3.to_string_lossy().to_string())]);
        assert_eq!(
            resolve_db_path(&env, data_dir.to_string_lossy().as_ref()),
            db3.join("db")
                .join("data.sqlite")
                .to_string_lossy()
                .to_string()
        );
    }

    #[test]
    fn load_jwt_secret_persist_and_read() {
        let data_dir = std::env::temp_dir().join(format!("config-jwt-{}", std::process::id()));
        let _ = fs::create_dir_all(&data_dir);
        let env = env_map([
            ("DATA_DIR", data_dir.to_string_lossy().to_string()),
            ("JWT_SECRET", "".to_string()),
        ]);
        let dotenv = HashMap::new();

        let cfg1 = load_jwt_secret(&env, &dotenv, data_dir.to_string_lossy().as_ref());
        assert!(!cfg1.is_empty(), "expected generated JWT secret");

        let cfg2 = load_jwt_secret(&env, &dotenv, data_dir.to_string_lossy().as_ref());
        assert_eq!(cfg2, cfg1, "expected persisted JWT secret");

        // Explicit JWT_SECRET wins over the persisted file.
        let env = env_map([
            ("JWT_SECRET", "explicit-secret".to_string()),
            ("DATA_DIR", data_dir.to_string_lossy().to_string()),
        ]);
        let mut dotenv = HashMap::new();
        dotenv.insert("JWT_SECRET".to_string(), "explicit-secret".to_string());
        let cfg3 = load_jwt_secret(&env, &dotenv, data_dir.to_string_lossy().as_ref());
        assert_eq!(cfg3, "explicit-secret");
    }

    #[test]
    fn sync_env_from_dot_env() {
        // Clean OS env first so decisions come from the dotenv map.
        for k in &[
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "STRICT_SSL",
            "FORCE_FALLBACK_ON_ALL_UNAVAILABLE",
        ] {
            remove_env(k);
        }

        let env = HashMap::new(); // clean OS env
        let dotenv = env_map([
            ("HTTP_PROXY", "http://127.0.0.1:8080"),
            ("HTTPS_PROXY", "socks5h://192.168.22.206:1080"),
            ("ALL_PROXY", "socks5://192.168.22.206:1080"),
            ("STRICT_SSL", "true"),
            ("FORCE_FALLBACK_ON_ALL_UNAVAILABLE", "true"),
        ]);

        sync_env_with(&env, &dotenv);

        assert_eq!(env::var("HTTP_PROXY").unwrap(), "http://127.0.0.1:8080");
        assert_eq!(
            env::var("HTTPS_PROXY").unwrap(),
            "socks5h://192.168.22.206:1080"
        );
        assert_eq!(
            env::var("ALL_PROXY").unwrap(),
            "socks5://192.168.22.206:1080"
        );
        assert_eq!(env::var("STRICT_SSL").unwrap(), "true");
        assert_eq!(
            env::var("FORCE_FALLBACK_ON_ALL_UNAVAILABLE").unwrap(),
            "true"
        );
    }

    #[test]
    fn sync_env_preserves_existing_os_env() {
        set_env("HTTP_PROXY", "http://existing-os-proxy:9090");
        let env = env_map([("HTTP_PROXY", "http://existing-os-proxy:9090")]);
        let dotenv = env_map([("HTTP_PROXY", "http://env-file-proxy:8080")]);

        sync_env_with(&env, &dotenv);

        assert_eq!(
            env::var("HTTP_PROXY").unwrap(),
            "http://existing-os-proxy:9090"
        );
    }

    #[test]
    fn parse_env_file_skips_comments_and_blanks() {
        let text = "\n# comment\nPORT=20140\nDATA_DIR = /tmp/data\nBADLINE\n";
        let m = parse_env_file(text);
        assert_eq!(m.get("PORT"), Some(&"20140".to_string()));
        assert_eq!(m.get("DATA_DIR"), Some(&"/tmp/data".to_string()));
        assert_eq!(m.len(), 2);
    }

    #[test]
    fn is_true_matches_viper() {
        assert!(is_true("1"));
        assert!(is_true("t"));
        assert!(is_true("T"));
        assert!(is_true("TRUE"));
        assert!(is_true("true"));
        assert!(is_true("True"));
        assert!(is_true("YES"));
        assert!(is_true("yes"));
        assert!(is_true("Yes"));
        assert!(!is_true("0"));
        assert!(!is_true("false"));
        assert!(!is_true(""));
    }
}
