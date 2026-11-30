//! The Rust port of `internal/combos/smart`.
//! Pattern rules that keep a combo's membership in step with the models the
//! gateway actually knows about. Pure logic: no database, no HTTP, no clock.

pub mod port;

pub use port::{
    Candidate, Compiled, Plan, Rule, RulePreview, auto_members, build_plan, clean_ids, compile_all,
    compiled_matches, decode_rules, encode_rules, has_rules, match_glob, normalize_rule,
    parse_rules, preview, reconcile, validate, validate_all,
};
