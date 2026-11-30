//! The Rust port of `internal/budget`.
//!
//! Enforces a per-period spend ceiling for one API key. Money is integer
//! micros everywhere; the float conversion happens exactly once, in
//! [`format_micros`], and no float reaches the comparison that refuses a
//! request.

use std::fmt;

use time::OffsetDateTime;
use time::Duration;

use handlerutil_rs::mask_api_key;

/// Period is one budget window.
pub type Period = String;

pub const PERIOD_DAILY: &str = "daily";
pub const PERIOD_WEEKLY: &str = "weekly";
pub const PERIOD_MONTHLY: &str = "monthly";
pub const PERIOD_TOTAL: &str = "total";

/// Window is the resolved [start, end) interval a period covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window {
    /// Since is the inclusive usageHistory timestamp floor. Empty means
    /// unbounded, which is what PeriodTotal uses.
    pub since: String,
    /// Until is the exclusive ceiling, used only to detect that a window has
    /// rolled over between two reads.
    pub until: String,
    /// ResetAt is when the window next rolls. Zero for PeriodTotal.
    pub reset_at: OffsetDateTime,
}

/// Spend is one key's measured consumption inside its period window.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Spend {
    /// Micros is the period spend in USD micros.
    pub micros: i64,
    /// Tokens is prompt+completion tokens inside the window.
    pub tokens: i64,
}

/// Limits is the budget half of a resolved policy. Zero values mean "no
/// budget on this axis".
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Limits {
    pub limit_micros: i64,
    pub limit_tokens: i64,
    pub period: Period,
    pub alert_pct: i32,
    pub hard_cutoff: bool,
}

/// Reports whether any budget axis is configured.
impl Limits {
    pub fn armed(&self) -> bool {
        self.limit_micros > 0 || self.limit_tokens > 0
    }
}

/// ResolveWindow maps a period onto the interval it covers, measured from now.
///
/// An unknown or empty period resolves to monthly rather than to unbounded:
/// a typo in a plan must not silently disable the ceiling it was written for.
pub fn resolve_window(period: &Period, now: OffsetDateTime) -> Window {
    match period.as_str() {
        PERIOD_DAILY => {
            let start = start_of_day(now);
            Window {
                since: start.format(RFC3339).unwrap().to_string(),
                until: start
                    .saturating_add(Duration::days(1))
                    .format(RFC3339)
                    .unwrap()
                    .to_string(),
                reset_at: start.saturating_add(Duration::days(1)),
            }
        }
        PERIOD_WEEKLY => {
            // Weeks start Monday. time 0.3: Weekday::number_from_monday() returns 1..=7.
            let start = start_of_day(now);
            let offset = (start.weekday().number_from_monday() as i64 + 6) % 7;
            let start = start.saturating_sub(Duration::days(offset));
            Window {
                since: start.format(RFC3339).unwrap().to_string(),
                until: start
                    .saturating_add(Duration::days(7))
                    .format(RFC3339)
                    .unwrap()
                    .to_string(),
                reset_at: start.saturating_add(Duration::days(7)),
            }
        }
        PERIOD_MONTHLY => {
            let start = start_of_month(now);
            Window {
                since: start.format(RFC3339).unwrap().to_string(),
                until: start
                    .saturating_add(Duration::days(30))
                    .format(RFC3339)
                    .unwrap()
                    .to_string(),
                reset_at: start.saturating_add(Duration::days(30)),
            }
        }
        PERIOD_TOTAL => Window {
            since: String::new(),
            until: String::new(),
            reset_at: OffsetDateTime::UNIX_EPOCH,
        },
        _ => resolve_window(&PERIOD_MONTHLY.to_string(), now),
    }
}

/// Reader is the ledger read the engine needs.
pub trait Reader {
    fn spend_for_key_since(
        &self,
        _ctx: &Context,
        raw_key: &str,
        since: &str,
    ) -> Result<Spend, String>;
}

/// Context is a placeholder for request context (Go's context.Context).
#[derive(Debug, Clone, Copy, Default)]
pub struct Context;

/// SpendFor measures one key's consumption inside its period window.
pub fn spend_for_key_since(
    _ctx: &Context,
    r: &dyn Reader,
    raw_key: &str,
    w: &Window,
) -> Result<Spend, String> {
    if raw_key.is_empty() {
        return Ok(Spend::default());
    }
    r.spend_for_key_since(_ctx, raw_key, &w.since)
}

/// Decision is what the engine concluded about one request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    /// Refuse is true when the request must not be served.
    pub refuse: bool,
    /// Alerting is true when the spend has crossed the alert threshold.
    pub alerting: bool,
    /// Axis names which budget refused: "cost" or "tokens".
    pub axis: String,
    /// Spend is what was measured.
    pub spend: Spend,
    /// Limits is the budget that refused.
    pub limits: Limits,
    /// ResetAt is when the window rolls.
    pub reset_at: OffsetDateTime,
}

/// Check measures one key's spend and decides whether the request may proceed.
pub fn check(
    ctx: &Context,
    r: &dyn Reader,
    raw_key: &str,
    limits: &Limits,
    now: OffsetDateTime,
) -> Decision {
    if !limits.armed() || raw_key.is_empty() {
        return Decision::default();
    }
    let w = resolve_window(&limits.period, now);
    match spend_for_key_since(ctx, r, raw_key, &w) {
        Ok(spend) => decide(spend, limits, w.reset_at),
        Err(_) => Decision::default(), // fail open
    }
}

/// decide applies the measured spend to the configured limits.
fn decide(spend: Spend, limits: &Limits, reset_at: OffsetDateTime) -> Decision {
    let mut out = Decision {
        spend,
        limits: limits.clone(),
        reset_at,
        ..Default::default()
    };
    if limits.limit_micros > 0 && out.spend.micros >= limits.limit_micros {
        if limits.hard_cutoff {
            out.refuse = true;
            out.axis = "cost".to_string();
            return out;
        }
        out.alerting = true;
    }
    if limits.limit_tokens > 0 && out.spend.tokens >= limits.limit_tokens {
        if limits.hard_cutoff {
            out.refuse = true;
            out.axis = "tokens".to_string();
            return out;
        }
        out.alerting = true;
    }
    if !out.alerting
        && limits.alert_pct > 0
        && (pct_reached(out.spend.micros, limits.limit_micros, limits.alert_pct)
            || pct_reached(
                out.spend.tokens,
                limits.limit_tokens,
                limits.alert_pct,
            ))
    {
        out.alerting = true;
    }
    out
}

/// pctReached reports whether spent has reached pct percent of limit.
fn pct_reached(spent: i64, limit: i64, pct: i32) -> bool {
    if limit <= 0 || pct <= 0 {
        return false;
    }
    spent * 100 >= limit * i64::from(pct)
}

/// ErrNoReader is returned by helpers that need a ledger reader and were given
/// none.
#[derive(Debug)]
pub struct ErrNoReader;

impl fmt::Display for ErrNoReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "budget: no ledger reader configured")
    }
}

impl std::error::Error for ErrNoReader {}

/// FormatMicros renders USD micros as a decimal string for a refusal body.
pub fn format_micros(micros: i64) -> String {
    format!("{:.2}", micros as f64 / 1_000_000.0)
}

/// Masked is the attribution shape the ledger read matches on.
pub fn masked(raw_key: &str) -> String {
    mask_api_key(raw_key)
}

/// Status is the operator-facing state of a budget.
pub type Status = String;

pub const STATUS_OK: &str = "ok";
pub const STATUS_APPROACHING: &str = "approaching";
pub const STATUS_EXHAUSTED: &str = "exhausted";

/// Assessment is the operator's view of one key's budget.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assessment {
    pub limits: Limits,
    pub spend: Spend,
    pub remaining_micros: i64,
    pub remaining_tokens: i64,
    pub status: Status,
    pub reset_at: String,
}

/// Assess measures one key's spend in its window and reports the operator's
/// view of the budget.
pub fn assess(
    ctx: &Context,
    r: &dyn Reader,
    raw_key: &str,
    limits: &Limits,
    now: OffsetDateTime,
) -> Result<Assessment, String> {
    let mut out = Assessment {
        limits: limits.clone(),
        ..Default::default()
    };
    if !limits.armed() {
        return Ok(out);
    }
    let w = resolve_window(&limits.period, now);
    match spend_for_key_since(ctx, r, raw_key, &w) {
        Ok(spend) => {
            out.spend = spend;
            if w.reset_at != OffsetDateTime::UNIX_EPOCH {
                out.reset_at = w.reset_at.to_utc().format(RFC3339).unwrap().to_string();
            }
            if limits.limit_micros > 0 {
                out.remaining_micros = limits.limit_micros - out.spend.micros;
                if out.remaining_micros < 0 {
                    out.remaining_micros = 0;
                }
            }
            if limits.limit_tokens > 0 {
                out.remaining_tokens = limits.limit_tokens - out.spend.tokens;
                if out.remaining_tokens < 0 {
                    out.remaining_tokens = 0;
                }
            }
            let d = decide(out.spend.clone(), &out.limits, w.reset_at);
            out.status = if d.refuse {
                STATUS_EXHAUSTED.to_string()
            } else if d.alerting {
                STATUS_APPROACHING.to_string()
            } else {
                STATUS_OK.to_string()
            };
            Ok(out)
        }
        Err(err) => Err(err),
    }
}

const RFC3339: &[time::format_description::FormatItem<'_>] =
    time::macros::format_description!("[year]-[month]-[day]T[hour]:[minute]:[second]Z");

fn start_of_day(now: OffsetDateTime) -> OffsetDateTime {
    now.date().midnight().assume_utc()
}

fn start_of_month(now: OffsetDateTime) -> OffsetDateTime {
    now.date()
        .replace_day(1)
        .expect("valid day")
        .midnight()
        .assume_utc()
}

impl Default for Decision {
    fn default() -> Self {
        Self {
            refuse: false,
            alerting: false,
            axis: String::new(),
            spend: Spend::default(),
            limits: Limits {
                limit_micros: 0,
                limit_tokens: 0,
                period: String::new(),
                alert_pct: 0,
                hard_cutoff: false,
            },
            reset_at: OffsetDateTime::UNIX_EPOCH,
        }
    }
}

impl Default for Assessment {
    fn default() -> Self {
        Self {
            limits: Limits {
                limit_micros: 0,
                limit_tokens: 0,
                period: String::new(),
                alert_pct: 0,
                hard_cutoff: false,
            },
            spend: Spend::default(),
            remaining_micros: 0,
            remaining_tokens: 0,
            status: String::new(),
            reset_at: String::new(),
        }
    }
}

impl Default for Window {
    fn default() -> Self {
        Self {
            since: String::new(),
            until: String::new(),
            reset_at: OffsetDateTime::UNIX_EPOCH,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now_utc() -> OffsetDateTime {
        let date = time::Date::from_calendar_date(2026, time::Month::November, 4).unwrap();
        let time = time::Time::from_hms(14, 30, 0).unwrap();
        OffsetDateTime::new_utc(date, time)
    }

    #[test]
    fn test_resolve_window_daily() {
        let now = now_utc();
        let w = resolve_window(&PERIOD_DAILY.to_string(), now);
        assert_eq!(w.since, "2026-11-04T00:00:00Z");
        assert_eq!(w.until, "2026-11-05T00:00:00Z");
    }

    #[test]
    fn test_resolve_window_weekly() {
        let now = now_utc();
        let w = resolve_window(&PERIOD_WEEKLY.to_string(), now);
        assert_eq!(w.since, "2026-11-02T00:00:00Z");
        assert_eq!(w.until, "2026-11-09T00:00:00Z");
    }

    #[test]
    fn test_resolve_window_monthly() {
        let now = now_utc();
        let w = resolve_window(&PERIOD_MONTHLY.to_string(), now);
        assert_eq!(w.since, "2026-11-01T00:00:00Z");
        assert_eq!(w.until, "2026-12-01T00:00:00Z");
    }

    #[test]
    fn test_resolve_window_total() {
        let now = now_utc();
        let w = resolve_window(&PERIOD_TOTAL.to_string(), now);
        assert_eq!(w.since, "");
        assert_eq!(w.until, "");
    }

    #[test]
    fn test_resolve_window_unknown_falls_back_to_monthly() {
        let now = now_utc();
        let w = resolve_window(&"yerly".to_string(), now);
        assert_eq!(w.since, "2026-11-01T00:00:00Z");
        assert_eq!(w.until, "2026-12-01T00:00:00Z");
    }

    #[test]
    fn test_sunday_rolls_back() {
        let sunday = OffsetDateTime::new_utc(
            time::Date::from_calendar_date(2026, time::Month::November, 8).unwrap(),
            time::Time::from_hms(9, 0, 0).unwrap(),
        );
        let w = resolve_window(&PERIOD_WEEKLY.to_string(), sunday);
        assert_eq!(w.since, "2026-11-02T00:00:00Z");
    }

    #[test]
    fn test_limits_armed() {
        assert!(!Limits::default().armed());
        assert!(Limits {
            limit_micros: 1_000_000,
            ..Default::default()
        }
        .armed());
        assert!(Limits {
            limit_tokens: 1000,
            ..Default::default()
        }
        .armed());
        assert!(!Limits {
            alert_pct: 80,
            ..Default::default()
        }
        .armed());
    }

    #[test]
    fn test_decide_under_both_ceilings_passes() {
        let reset = OffsetDateTime::new_utc(
            time::Date::from_calendar_date(2026, time::Month::December, 1).unwrap(),
            time::Time::from_hms(0, 0, 0).unwrap(),
        );
        let limits = Limits {
            limit_micros: 1_000_000,
            limit_tokens: 1000,
            period: PERIOD_MONTHLY.to_string(),
            alert_pct: 80,
            hard_cutoff: false,
        };
        let d = decide(
            Spend {
                micros: 500_000,
                tokens: 400,
            },
            &limits,
            reset,
        );
        assert!(!d.refuse);
        assert!(!d.alerting);
        assert_eq!(d.axis, "");
    }

    #[test]
    fn test_decide_hard_cutoff_refuses() {
        let reset = OffsetDateTime::new_utc(
            time::Date::from_calendar_date(2026, time::Month::December, 1).unwrap(),
            time::Time::from_hms(0, 0, 0).unwrap(),
        );
        let limits = Limits {
            limit_micros: 1_000_000,
            period: PERIOD_MONTHLY.to_string(),
            hard_cutoff: true,
            ..Default::default()
        };
        let d = decide(
            Spend {
                micros: 1_500_000,
                tokens: 10,
            },
            &limits,
            reset,
        );
        assert!(d.refuse);
        assert_eq!(d.axis, "cost");
    }

    #[test]
    fn test_pct_reached() {
        assert!(pct_reached(800, 1000, 80));
        assert!(!pct_reached(799, 1000, 80));
        assert!(!pct_reached(800, 0, 80));
        assert!(!pct_reached(800, 1000, 0));
    }

    #[test]
    fn test_format_micros() {
        assert_eq!(format_micros(0), "0.00");
        assert_eq!(format_micros(1_000_000), "1.00");
        assert_eq!(format_micros(1_500_000), "1.50");
    }

    #[test]
    fn test_masked() {
        let m = masked("sk-abcdefghijklmnop");
        assert!(m.contains("***"));
        assert!(!m.contains("sk-abcdefghijklmnop"));
    }

    #[test]
    fn test_check_unarmed_costs_no_read() {
        let r = StubReader {
            spend: Spend {
                micros: 9_999_999,
                ..Default::default()
            },
            calls: std::cell::Cell::new(0),
            err: None,
        };
        let d = check(
            &Context::default(),
            &r,
            "sk-test",
            &Limits::default(),
            now_utc(),
        );
        assert!(!d.refuse);
        assert!(!d.alerting);
        assert_eq!(r.calls.get(), 0);
    }

    #[test]
    fn test_check_read_failure_fails_open() {
        let r = StubReader {
            spend: Spend::default(),
            err: Some("db down".to_string()),
            calls: std::cell::Cell::new(0),
        };
        let limits = Limits {
            limit_micros: 1,
            hard_cutoff: true,
            ..Default::default()
        };
        let d = check(
            &Context::default(),
            &r,
            "sk-test",
            &limits,
            now_utc(),
        );
        assert!(!d.refuse);
        assert_eq!(r.calls.get(), 1);
    }

    #[test]
    fn test_assess_read_failure_propagates() {
        let r = StubReader {
            spend: Spend::default(),
            err: Some("db down".to_string()),
            calls: std::cell::Cell::new(0),
        };
        let limits = Limits {
            limit_micros: 1_000_000,
            period: PERIOD_MONTHLY.to_string(),
            hard_cutoff: true,
            ..Default::default()
        };
        let result = assess(&Context::default(), &r, "sk-test", &limits, now_utc());
        assert!(result.is_err());
    }
}

#[allow(dead_code)]
struct StubReader {
    spend: Spend,
    err: Option<String>,
    calls: std::cell::Cell<i32>,
}

impl Reader for StubReader {
    fn spend_for_key_since(
        &self,
        _ctx: &Context,
        _raw_key: &str,
        _since: &str,
    ) -> Result<Spend, String> {
        self.calls.set(self.calls.get() + 1);
        if let Some(ref err) = self.err {
            return Err(err.clone());
        }
        Ok(self.spend.clone())
    }
}
