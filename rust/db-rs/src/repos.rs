//! The Rust port of `internal/db/repos.go`.
//! Repo wraps the Database handle and groups all persistence queries.
//! Cached fields live on the Repo because the answer belongs to one database:
//! two Repos over different handles would otherwise read each other's cache.

use crate::{Database, settings::SettingsData, vault::Vault};
use std::sync::Arc;
use std::sync::{Once, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// Repo wraps the SQLite handle and groups all persistence queries.
///
/// The queries live in modules named after the table they touch, so this file
/// holds only the type every reader hangs off:
///
/// - connections.rs  providerConnections
/// - aliases.rs      kv scopes: modelAliases, customModels
/// - apikeys.rs      apiKeys
/// - combos.rs       combos
/// - providernodes.rs providerNodes
#[allow(dead_code)]
pub struct Repo {
    db: Arc<Database>,

    // active_pool_ids caches ActivePoolIDs. It lives on the Repo rather than in
    // package state because the answer belongs to one database: two Repos over
    // different handles would otherwise read each other's pool list.
    pub(crate) active_pool_ids: RwLock<Option<Vec<String>>>,
    // jb_build serialises snapshot rebuilds so concurrent first requests after
    // a write build it once.
    pub(crate) jb_build: std::sync::Mutex<()>,
    // settings_cache holds the parsed settings row.
    pub(crate) settings_cache: RwLock<Option<(String, Arc<SettingsData>)>>,
    // budget_cols_once/budget_cols cache whether the apiKeys table carries the
    // F-2 budget columns. The answer is a property of the schema, which does
    // not change while the process runs, and the probe sits on the dashboard's
    // boot path — so it runs once, like settingsCache.
    pub(crate) budget_cols_once: Once,
    pub(crate) budget_cols: RwLock<bool>,
    // vault is the optional credential vault for sealing connection secrets.
    // A disabled (None) vault means plaintext installs behave as before.
    pub(crate) vault: RwLock<Option<Vault>>,
    // jailbreak_rules caches the immutable ruleset snapshot (exact bindings,
    // presets, keyword rules, excludes). Rebuilt on first use after startup or
    // any jailbreak write; invalidated via invalidate_jailbreak_ruleset.
    pub(crate) jailbreak_rules: RwLock<Option<crate::jailbreak_keywords::JailbreakRuleSet>>,
}

impl Repo {
    /// Create a new repository instance using the provided database.
    pub fn new(db: Arc<Database>) -> Self {
        Self {
            db,
            active_pool_ids: RwLock::new(None),
            jb_build: std::sync::Mutex::new(()),
            settings_cache: RwLock::new(None),
            budget_cols_once: Once::new(),
            budget_cols: RwLock::new(false),
            vault: RwLock::new(None),
            jailbreak_rules: RwLock::new(None),
        }
    }

    /// Returns a clone of the underlying Database handle.
    pub fn db(&self) -> Arc<Database> {
        Arc::clone(&self.db)
    }

    /// Attaches a vault to the Repo. A disabled vault disables sealing.
    pub fn set_vault(&self, vault: Option<Vault>) {
        *self.vault.write().unwrap() = vault;
    }

    /// Returns the attached vault, or None when none is configured.
    pub fn vault(&self) -> Option<Vault> {
        self.vault.read().unwrap().clone()
    }

    /// Reports whether this Repo encrypts credentials (vault present and enabled).
    pub fn sealing_enabled(&self) -> bool {
        self.vault
            .read()
            .unwrap()
            .as_ref()
            .map(|v| v.enabled())
            .unwrap_or(false)
    }
}

pub fn now_utc() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs();
    let nanos = now.subsec_nanos();
    secs_to_rfc3339(secs, nanos)
}

/// Convert seconds since epoch + sub-second nanos to RFC3339 UTC string.
pub(crate) fn secs_to_rfc3339(secs: u64, _nanos: u32) -> String {
    // Days since epoch
    let mut days = secs / 86400;
    let secs_of_day = secs % 86400;

    // Calculate year from days since 1970-01-01
    let mut year = 1970;
    loop {
        let days_in_year = if is_leap_year(year) { 366 } else { 365 };
        if days < days_in_year {
            break;
        }
        days -= days_in_year;
        year += 1;
    }

    // Month lengths
    let mut month = 1;
    let month_days = [
        31,
        if is_leap_year(year) { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    for &md in &month_days {
        if days < md {
            break;
        }
        days -= md;
        month += 1;
    }
    let day = days + 1; // 0-based to 1-based

    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;

    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        year, month, day, hour, minute, second
    )
}

fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}
