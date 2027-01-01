//! RTK configuration: limits, categories, and per-filter toggles.
//! Port of `internal/tokensaver/rtk.go` configuration surface.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// RawCap is upstream's RAW_CAP (10 MiB). Outputs larger than this are skipped
/// or truncated.
pub const RawCap: usize = 10 * 1024 * 1024;

/// SmartTruncMin is upstream's SMART_TRUNCATE_MIN_LINES (250). A dump with
/// fewer lines than this is not truncated; exactly 250 IS truncated (`<`
/// comparison upstream).
pub const SmartTruncMin: usize = 250;

/// SmartTruncHead / SmartTruncTail are upstream's head/tail keep counts.
pub const SmartTruncHead: usize = 120;
pub const SmartTruncTail: usize = 60;

/// buildLaneMinSavePct is the min-save percent for build lanes (30).
pub const build_lane_min_save_pct: i32 = 30;

/// devserverMinStreamLines is the shortest devserver stream the filter touches (100).
pub const devserver_min_stream_lines: usize = 100;
/// devserverCollapseRunMin is the run length before collapse (50).
pub const devserver_collapse_run_min: usize = 50;

/// MinCompressSize is the smallest payload worth compressing (500 bytes).
pub const MinCompressSize: usize = 500;

/// RTKConfig defines settings for RTK tool output compression.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RTKConfig {
    #[serde(rename = "mode", skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>, // "simple" | "advance"
    #[serde(rename = "intensity", skip_serializing_if = "Option::is_none")]
    pub intensity: Option<String>, // "minimal" | "standard" | "aggressive"
    #[serde(rename = "maxLines", skip_serializing_if = "Option::is_none")]
    pub max_lines: Option<usize>, // default 250 (SmartTruncMin)
    #[serde(rename = "maxChars", skip_serializing_if = "Option::is_none")]
    pub max_chars: Option<usize>, // default 10MB (RawCap)
    #[serde(rename = "deduplicate", skip_serializing_if = "Option::is_none")]
    pub deduplicate: Option<bool>, // default true
    #[serde(rename = "categories", skip_serializing_if = "Option::is_none")]
    pub categories: Option<HashMap<String, bool>>, // git, build, test, package, docker, system
    #[serde(rename = "filters", skip_serializing_if = "Option::is_none")]
    pub filters: Option<HashMap<String, bool>>, // per-filter ID toggle overrides
    #[serde(rename = "rawRetention", skip_serializing_if = "Option::is_none")]
    pub raw_retention: Option<String>, // "never" | "failures" | "always"
}

impl RTKConfig {
    pub fn max_lines(&self) -> usize {
        self.max_lines.unwrap_or(SmartTruncMin)
    }
    pub fn max_chars(&self) -> usize {
        self.max_chars.unwrap_or(RawCap)
    }
}

/// DefaultRTKConfig returns the default configuration for RTK.
pub fn default_rtk_config() -> RTKConfig {
    let mut categories = HashMap::new();
    for cat in ["git", "build", "test", "package", "docker", "system"] {
        categories.insert(cat.to_string(), true);
    }
    RTKConfig {
        mode: Some("simple".to_string()),
        intensity: Some("standard".to_string()),
        max_lines: Some(SmartTruncMin),
        max_chars: Some(RawCap),
        deduplicate: Some(true),
        categories: Some(categories),
        filters: None,
        raw_retention: Some("never".to_string()),
    }
}

/// resolveLimits resolves maxLines/maxChars from config + intensity.
pub fn resolve_limits(cfg: &RTKConfig) -> (usize, usize) {
    let mut max_lines = cfg.max_lines();
    let mut max_chars = cfg.max_chars();
    match cfg.intensity.as_deref() {
        Some("minimal") => {
            max_lines *= 2;
            max_chars *= 2;
        }
        Some("aggressive") => {
            max_lines /= 2;
            if max_lines < SmartTruncHead + SmartTruncTail {
                max_lines = SmartTruncHead + SmartTruncTail;
            }
            max_chars /= 2;
            if max_chars < 100_000 {
                max_chars = 100_000;
            }
        }
        _ => {}
    }
    (max_lines, max_chars)
}

/// isCatEnabled reports whether a category is enabled per config.
pub fn is_cat_enabled(cfg: &RTKConfig, cat: &str) -> bool {
    let Some(categories) = &cfg.categories else {
        return true;
    };
    match categories.get(cat) {
        Some(enabled) => *enabled,
        None => true,
    }
}

/// filterEnabledByID reports whether a filter is enabled by ID override.
pub fn filter_enabled_by_id(cfg: &RTKConfig, id: &str) -> bool {
    let Some(filters) = &cfg.filters else {
        return true;
    };
    match filters.get(id) {
        Some(enabled) => *enabled,
        None => true,
    }
}
