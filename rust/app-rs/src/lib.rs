//! The Rust port of `internal/app/params.go`.
//! CLIParams holds command-line flags and environment overrides.

/// CLIParams holds command-line flags and environment overrides.
#[derive(Debug, Clone, Default)]
pub struct CLIParams {
    pub rtk: bool,
    pub rtk_set: bool,
    pub caveman: bool,
    pub caveman_set: bool,
    pub ponytail: bool,
    pub ponytail_set: bool,
    pub adhd: bool,
    pub adhd_set: bool,
    pub auto_update: bool,
    pub no_injection_guard: bool,
}

/// DefaultCLIParams creates CLIParams using default environment variables.
pub fn default_cli_params() -> CLIParams {
    CLIParams {
        rtk: std::env::var("RTK_ENABLED").unwrap_or_default() != "false",
        rtk_set: std::env::var("RTK_ENABLED").is_ok(),
        caveman: std::env::var("CAVEMAN_ENABLED").unwrap_or_default() == "true",
        caveman_set: std::env::var("CAVEMAN_ENABLED").is_ok(),
        ponytail: std::env::var("PONYTAIL_ENABLED").unwrap_or_default() == "true",
        ponytail_set: std::env::var("PONYTAIL_ENABLED").is_ok(),
        adhd: std::env::var("ADHD_ENABLED").unwrap_or_default() == "true",
        adhd_set: std::env::var("ADHD_ENABLED").is_ok(),
        auto_update: std::env::var("AUTO_UPDATE").unwrap_or_default() == "true",
        no_injection_guard: std::env::var("INJECTION_GUARD_DISABLED").unwrap_or_default() == "true",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static TEST_MUTEX: Mutex<()> = Mutex::new(());

    fn env_lock() -> std::sync::MutexGuard<'static, ()> {
        TEST_MUTEX.lock().unwrap()
    }

    #[test]
    fn test_default_cli_params_default_env() {
        let _lock = env_lock();
        // Remove all relevant env vars
        for key in [
            "RTK_ENABLED",
            "CAVEMAN_ENABLED",
            "PONYTAIL_ENABLED",
            "ADHD_ENABLED",
            "AUTO_UPDATE",
            "INJECTION_GUARD_DISABLED",
        ] {
            unsafe { std::env::remove_var(key) };
        }
        let params = default_cli_params();
        assert!(params.rtk); // RTK_ENABLED != "false" when unset -> true
        assert!(!params.rtk_set);
        assert!(!params.caveman);
        assert!(!params.caveman_set);
        assert!(!params.ponytail);
        assert!(!params.ponytail_set);
        assert!(!params.adhd);
        assert!(!params.adhd_set);
        assert!(!params.auto_update);
        assert!(!params.no_injection_guard);
    }

    #[test]
    fn test_default_cli_params_all_true() {
        let _lock = env_lock();
        unsafe {
            std::env::set_var("RTK_ENABLED", "true");
            std::env::set_var("CAVEMAN_ENABLED", "true");
            std::env::set_var("PONYTAIL_ENABLED", "true");
            std::env::set_var("ADHD_ENABLED", "true");
            std::env::set_var("AUTO_UPDATE", "true");
            std::env::set_var("INJECTION_GUARD_DISABLED", "true");
        }
        let params = default_cli_params();
        assert!(params.rtk);
        assert!(params.rtk_set);
        assert!(params.caveman);
        assert!(params.caveman_set);
        assert!(params.ponytail);
        assert!(params.ponytail_set);
        assert!(params.adhd);
        assert!(params.adhd_set);
        assert!(params.auto_update);
        assert!(params.no_injection_guard);
    }

    #[test]
    fn test_default_cli_params_rtk_false() {
        let _lock = env_lock();
        unsafe {
            std::env::set_var("RTK_ENABLED", "false");
            std::env::remove_var("CAVEMAN_ENABLED");
            std::env::remove_var("PONYTAIL_ENABLED");
            std::env::remove_var("ADHD_ENABLED");
            std::env::remove_var("AUTO_UPDATE");
            std::env::remove_var("INJECTION_GUARD_DISABLED");
        }
        let params = default_cli_params();
        assert!(!params.rtk); // RTK_ENABLED == "false" -> false
        assert!(params.rtk_set);
        assert!(!params.caveman);
        assert!(!params.auto_update);
    }
}
