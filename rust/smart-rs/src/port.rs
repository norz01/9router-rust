//! The Rust port of `internal/combos/smart`.
//! Pattern rules that keep a combo's membership in step with the models the
//! gateway actually knows about. Pure logic: no database, no HTTP, no clock.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

pub const MODE_GLOB: &str = "glob";
pub const MODE_KEYWORD: &str = "keyword";
pub const MODE_REGEX: &str = "regex";

pub const EFFECT_INCLUDE: &str = "include";
pub const EFFECT_EXCLUDE: &str = "exclude";

pub const REGEX_PREFIX: &str = "re:";

pub const DEFAULT_MAX_MEMBERS: i32 = 20;

pub const KIND_LLM: &str = "llm";

// ---------------------------------------------------------------------------
// Rule
// ---------------------------------------------------------------------------

/// Rule is one stored pattern and the membership it currently owns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Rule {
    pub id: String,
    pub pattern: String,
    pub mode: String,
    pub effect: String,
    pub enabled: bool,
    pub max_members: i32,
    pub all_kinds: bool,
    /// Resolved is the snapshot of what this rule put into the combo.
    pub resolved: Vec<String>,
    /// Excluded holds ids the operator removed from the combo by hand.
    pub excluded: Vec<String>,
}

/// Candidate is one addressable model the rules may consider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// ID is the spelling a combo stores: "alias/model".
    pub id: String,
    /// Bare is the other spelling a client may write: "model".
    pub bare: String,
    /// AltID is a second qualified spelling of the same model.
    pub alt_id: String,
    pub kind: String,
    pub addable: bool,
    pub live: bool,
}

/// RulePreview reports what one rule contributes on a dry run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RulePreview {
    pub id: String,
    pub matched: i32,
    pub applied: i32,
    pub capped: bool,
}

/// PreviewResult is what a dry run reports. Nothing is written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewResult {
    pub models: Vec<String>,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub rules: Vec<RulePreview>,
}

// ---------------------------------------------------------------------------
// ruleWire / Decode
// ---------------------------------------------------------------------------

/// ruleWire is the decode shape of a rule. The fields that carry a default are
/// pointers so an absent key can be told apart from an explicit zero.
#[derive(Debug, Clone, Deserialize)]
struct RuleWire {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub pattern: String,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub effect: String,
    pub enabled: Option<bool>,
    pub max_members: Option<i32>,
    #[serde(default)]
    pub all_kinds: bool,
    #[serde(default)]
    pub resolved: Vec<String>,
    #[serde(default)]
    pub excluded: Vec<String>,
}

impl RuleWire {
    fn rule(self) -> Rule {
        let mut r = Rule {
            id: self.id.trim().to_string(),
            pattern: self.pattern.trim().to_string(),
            mode: self.mode.trim().to_string(),
            effect: self.effect.trim().to_string(),
            all_kinds: self.all_kinds,
            resolved: clean_ids(self.resolved),
            excluded: clean_ids(self.excluded),
            enabled: true,
            max_members: DEFAULT_MAX_MEMBERS,
        };
        if r.mode.is_empty() {
            r.mode = MODE_GLOB.to_string();
        }
        if r.effect.is_empty() {
            r.effect = EFFECT_INCLUDE.to_string();
        }
        r.enabled = self.enabled.unwrap_or(true);
        r.max_members = self.max_members.unwrap_or(DEFAULT_MAX_MEMBERS);
        r
    }
}

// ---------------------------------------------------------------------------
// Validate / ValidateAll
// ---------------------------------------------------------------------------

/// Validate reports the first problem with a rule as a stable code plus a
/// human-readable message. An empty code means the rule is usable.
pub fn validate(r: &Rule) -> (String, String) {
    let pattern = r.pattern.trim();
    if pattern.is_empty() {
        return (
            "EMPTY_PATTERN".to_string(),
            "a rule needs a pattern".to_string(),
        );
    }
    if pattern.starts_with('!') || pattern.starts_with('-') {
        return (
            "INVALID_RULE_PATTERN".to_string(),
            r#"a pattern may not start with "!" or "-"; set effect to "exclude" instead"#
                .to_string(),
        );
    }
    if r.mode == MODE_GLOB && pattern.contains('!') {
        for seg in pattern.split('*') {
            if seg.starts_with('!') && seg.trim_start_matches('!').is_empty() {
                return (
                    "INVALID_RULE_PATTERN".to_string(),
                    r#"a "!" must be followed by the segment it excludes; write "* !term""#
                        .to_string(),
                );
            }
        }
    }
    match r.mode.as_str() {
        MODE_GLOB | MODE_KEYWORD => {}
        MODE_REGEX => {
            let (_, expr) = pattern.split_once(REGEX_PREFIX).unwrap_or(("", pattern));
            if expr.is_empty() || expr == pattern {
                return (
                    "INVALID_REGEX".to_string(),
                    r#"a regex pattern must start with "re:""#.to_string(),
                );
            }
            if regex::Regex::new(expr).is_err() {
                return (
                    "INVALID_REGEX".to_string(),
                    format!("regex does not compile: {}", expr),
                );
            }
        }
        _ => {
            return (
                "INVALID_RULE_MODE".to_string(),
                r#"mode must be one of "glob", "keyword", "regex""#.to_string(),
            );
        }
    }
    match r.effect.as_str() {
        EFFECT_INCLUDE | EFFECT_EXCLUDE => {}
        _ => {
            return (
                "INVALID_RULE_EFFECT".to_string(),
                r#"effect must be "include" or "exclude""#.to_string(),
            );
        }
    }
    if r.max_members < 0 {
        return (
            "INVALID_RULE_LIMIT".to_string(),
            "maxMembers may not be negative (0 means unlimited)".to_string(),
        );
    }
    (String::new(), String::new())
}

/// ValidateAll reports the first problem in a rule list.
pub fn validate_all(rules: &[Rule]) -> (String, String) {
    for r in rules {
        let (code, msg) = validate(r);
        if !code.is_empty() {
            return (code, msg);
        }
    }
    (String::new(), String::new())
}

// ---------------------------------------------------------------------------
// DecodeRules / ParseRules / EncodeRules / HasRules
// ---------------------------------------------------------------------------

/// DecodeRules reads a rule list from a request body: a JSON array of rule
/// objects, the raw JSON string the column holds, or nil for "no rules".
/// Ids are assigned to rules that arrive without one.
pub fn decode_rules(v: serde_json::Value) -> Result<Vec<Rule>, String> {
    match v {
        serde_json::Value::Null => Ok(Vec::new()),
        serde_json::Value::Array(arr) => {
            let mut out: Vec<Rule> = Vec::with_capacity(arr.len());
            for v in arr {
                let r: Rule =
                    serde_json::from_value(v).map_err(|e| format!("smart: invalid rule: {}", e))?;
                out.push(normalize_rule(r));
            }
            assign_ids(&mut out);
            Ok(out)
        }
        serde_json::Value::String(s) => parse_rules(&s),
        _ => {
            let b = serde_json::to_vec(&v).map_err(|e| format!("smart: encode rules: {}", e))?;
            let wire: Vec<RuleWire> = serde_json::from_slice(&b)
                .map_err(|e| format!("smart: rules must be an array of rule objects: {}", e))?;
            let mut out: Vec<Rule> = Vec::with_capacity(wire.len());
            for w in wire {
                out.push(w.rule());
            }
            assign_ids(&mut out);
            Ok(out)
        }
    }
}

/// ParseRules reads the stored column. A blank column, "[]" and "null" all mean
/// no rules. Older rows stored the rules column as a double-encoded JSON string;
/// when direct unmarshaling fails, unquoting is attempted recursively up to 3 levels.
pub fn parse_rules(raw: &str) -> Result<Vec<Rule>, String> {
    parse_rules_depth(raw, 0)
}

fn parse_rules_depth(raw: &str, depth: i32) -> Result<Vec<Rule>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "[]" || trimmed == "null" {
        return Ok(Vec::new());
    }
    let wire: Result<Vec<RuleWire>, _> = serde_json::from_str(trimmed);
    match wire {
        Ok(wire) => {
            let mut out: Vec<Rule> = Vec::with_capacity(wire.len());
            for w in wire {
                out.push(w.rule());
            }
            assign_ids(&mut out);
            Ok(out)
        }
        Err(_) => {
            if depth < 3 {
                let inner: Result<String, _> = serde_json::from_str(trimmed);
                if let Ok(inner) = inner {
                    let inner_trimmed = inner.trim();
                    if !inner_trimmed.is_empty() {
                        return parse_rules_depth(inner_trimmed, depth + 1);
                    }
                    return Ok(Vec::new());
                }
            }
            Err("smart: stored rules unreadable: raw column not valid JSON".to_string())
        }
    }
}

/// EncodeRules writes the column form. An empty list encodes as "[]" so the
/// early-out query and the default agree.
pub fn encode_rules(rules: &[Rule]) -> Result<String, String> {
    if rules.is_empty() {
        return Ok("[]".to_string());
    }
    serde_json::to_string(rules).map_err(|e| format!("smart: encode rules: {}", e))
}

/// HasRules reports whether a stored column carries anything, without parsing
/// it.
pub fn has_rules(raw: &str) -> bool {
    !matches!(raw.trim(), "" | "[]" | "null")
}

// ---------------------------------------------------------------------------
// AutoMembers
// ---------------------------------------------------------------------------

/// AutoMembers is the set of models the rules currently own: the union of every
/// enabled include rule's snapshot.
pub fn auto_members(rules: &[Rule]) -> Vec<String> {
    let mut seen: HashMap<String, bool> = HashMap::new();
    let mut out: Vec<String> = Vec::with_capacity(rules.len());
    for r in rules {
        if !r.enabled || r.effect != EFFECT_INCLUDE {
            continue;
        }
        for id in &r.resolved {
            if seen.contains_key(id) {
                continue;
            }
            seen.insert(id.clone(), true);
            out.push(id.clone());
        }
    }
    out.sort();
    out
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

pub fn normalize_rule(mut r: Rule) -> Rule {
    if r.mode.trim().is_empty() {
        r.mode = MODE_GLOB.to_string();
    }
    if r.effect.trim().is_empty() {
        r.effect = EFFECT_INCLUDE.to_string();
    }
    if r.max_members == 0 {
        r.max_members = DEFAULT_MAX_MEMBERS;
    }
    r.pattern = r.pattern.trim().to_string();
    r.resolved = clean_ids(r.resolved);
    r.excluded = clean_ids(r.excluded);
    r
}

pub fn assign_ids(rules: &mut [Rule]) {
    for (i, r) in rules.iter_mut().enumerate() {
        if r.id.is_empty() {
            r.id = format!("r{}", i + 1);
        }
    }
}

pub fn clone_rule(r: &Rule) -> Rule {
    let mut out = r.clone();
    out.resolved = r.resolved.clone();
    out.excluded = r.excluded.clone();
    out
}

pub fn clean_ids(ids: Vec<String>) -> Vec<String> {
    if ids.is_empty() {
        return Vec::new();
    }
    let mut seen: HashMap<String, bool> = HashMap::with_capacity(ids.len());
    let mut out: Vec<String> = Vec::with_capacity(ids.len());
    for id in ids {
        let id = id.trim().to_string();
        if id.is_empty() || seen.contains_key(&id) {
            continue;
        }
        seen.insert(id.clone(), true);
        out.push(id);
    }
    out
}

pub fn union_ids(a: &[String], b: &[String]) -> Vec<String> {
    let mut combined: Vec<String> = a.to_vec();
    combined.extend_from_slice(b);
    clean_ids(combined)
}

pub fn remove_ids(ids: &[String], drop: &[String]) -> Vec<String> {
    if drop.is_empty() {
        return ids.to_vec();
    }
    let mut out: Vec<String> = Vec::with_capacity(ids.len());
    for id in ids {
        if drop.contains(id) {
            continue;
        }
        out.push(id.clone());
    }
    out
}

// ---------------------------------------------------------------------------
// Compiled / match functions
// ---------------------------------------------------------------------------

/// compiled is a rule with its regex already built.
#[derive(Debug, Clone)]
pub struct Compiled {
    pub rule: Rule,
    pub re: Option<regex::Regex>,
}

/// compileAll compiles each regex pattern once.
pub fn compile_all(rules: &[Rule]) -> Result<Vec<Compiled>, String> {
    let mut out: Vec<Compiled> = Vec::with_capacity(rules.len());
    for r in rules {
        let mut c = Compiled {
            rule: clone_rule(r),
            re: None,
        };
        if r.mode == MODE_REGEX {
            let expr = r.pattern.trim().trim_start_matches(REGEX_PREFIX);
            let re = regex::Regex::new(&format!("^(?:{})$", expr))
                .map_err(|e| format!("smart: rule {}: regex: {}", r.id, e))?;
            c.re = Some(re);
        }
        out.push(c);
    }
    Ok(out)
}

/// matches reports whether the rule's pattern selects the candidate.
pub fn compiled_matches(c: &Compiled, cand: &Candidate) -> bool {
    match c.rule.mode.as_str() {
        MODE_REGEX => {
            if let Some(re) = &c.re {
                if re.is_match(&cand.id) || re.is_match(&cand.bare) {
                    return true;
                }
                return !cand.alt_id.is_empty() && re.is_match(&cand.alt_id);
            }
            false
        }
        MODE_KEYWORD => {
            let term = c.rule.pattern.trim().to_lowercase();
            if cand.id.to_lowercase().contains(&term) || cand.bare.to_lowercase().contains(&term) {
                return true;
            }
            !cand.alt_id.is_empty() && cand.alt_id.to_lowercase().contains(&term)
        }
        _ => {
            if match_glob(&c.rule.pattern, &cand.id) || match_glob(&c.rule.pattern, &cand.bare) {
                return true;
            }
            !cand.alt_id.is_empty() && match_glob(&c.rule.pattern, &cand.alt_id)
        }
    }
}

/// matchGlob reports whether a model id matches an allowlist glob.
pub fn match_glob(pattern: &str, model_id: &str) -> bool {
    let pattern = pattern.trim();
    let target = model_id.trim();
    if pattern.is_empty() || target.is_empty() {
        return false;
    }
    if !pattern.contains('*') {
        return pattern.to_lowercase() == target.to_lowercase();
    }
    if pattern == "*" {
        return true;
    }
    let mut negatives: Vec<String> = Vec::new();
    let mut positives: Vec<String> = Vec::new();
    for part in pattern.split('*') {
        if part.starts_with('!') {
            negatives.push(part.trim_start_matches('!').to_string());
        } else {
            positives.push(part.to_string());
        }
    }
    if !negatives.is_empty() {
        let lower = target.to_lowercase();
        for neg in &negatives {
            if neg.is_empty() {
                continue;
            }
            if lower.contains(&neg.to_lowercase()) {
                return false;
            }
        }
    }
    if positives.is_empty() || (positives.len() == 1 && positives[0].is_empty()) {
        return false;
    }
    let mut b = String::new();
    b.push_str("(?i)^");
    for (i, part) in positives.iter().enumerate() {
        if i > 0 {
            b.push_str(".*");
        }
        b.push_str(&regex::escape(part));
    }
    b.push('$');
    regex::Regex::new(&b)
        .map(|re| re.is_match(target))
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Reconcile / Preview / buildPlan
// ---------------------------------------------------------------------------

/// plan is one reconcile pass over a combo.
#[derive(Debug, Clone)]
pub struct Plan {
    pub models: Vec<String>,
    pub rules: Vec<Rule>,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub dirty: bool,
    pub previews: Vec<RulePreview>,
}

/// Reconcile applies the rules to one combo's membership and reports the new
/// model list, the new rule list (snapshots refreshed) and whether anything
/// changed.
pub fn reconcile(
    models: &[String],
    rules: &[Rule],
    candidates: &[Candidate],
) -> Result<(Vec<String>, Vec<Rule>, bool, String), String> {
    let p = build_plan(models, rules, candidates)?;
    Ok((p.models, p.rules, p.dirty, String::new()))
}

/// Preview is Reconcile without the write: it reports what would change.
pub fn preview(
    models: &[String],
    rules: &[Rule],
    candidates: &[Candidate],
) -> Result<PreviewResult, String> {
    let p = build_plan(models, rules, candidates)?;
    Ok(PreviewResult {
        models: p.models,
        added: p.added,
        removed: p.removed,
        rules: p.previews,
    })
}

pub fn build_plan(
    models: &[String],
    rules: &[Rule],
    candidates: &[Candidate],
) -> Result<Plan, String> {
    let compiled = compile_all(rules)?;
    let mut p = Plan {
        models: clean_ids(models.to_vec()),
        rules: rules.to_vec(),
        added: Vec::new(),
        removed: Vec::new(),
        dirty: false,
        previews: Vec::new(),
    };
    if p.models.len() != models.len() {
        p.dirty = true;
    }

    // Deny first: an exclude rule removes a model from every include rule's
    // reach, so a deny can never be outvoted by a broader include.
    let mut deny: HashMap<String, bool> = HashMap::new();
    for c in &compiled {
        if !c.rule.enabled || c.rule.effect != EFFECT_EXCLUDE {
            continue;
        }
        for cand in candidates {
            if compiled_matches(c, cand) {
                deny.insert(cand.id.clone(), true);
            }
        }
    }

    // Liveness is keyed by every spelling a stored member may use.
    let mut live_by_id: HashMap<String, Candidate> = HashMap::with_capacity(candidates.len() * 2);
    for cand in candidates {
        if !cand.live {
            continue;
        }
        live_by_id.insert(cand.id.clone(), cand.clone());
        if !cand.bare.is_empty() {
            live_by_id.insert(cand.bare.clone(), cand.clone());
        }
        if !cand.alt_id.is_empty() {
            live_by_id.insert(cand.alt_id.clone(), cand.clone());
        }
    }

    // presentCanonical tracks which live models already occupy a combo slot.
    let mut present_canonical: HashMap<String, bool> = HashMap::with_capacity(p.models.len());
    for m in &p.models {
        if let Some(cand) = live_by_id.get(m) {
            present_canonical.insert(cand.id.clone(), true);
        }
    }

    for i in 0..compiled.len() {
        let c = &compiled[i];
        let r = &mut p.rules[i];
        if !r.enabled || r.effect != EFFECT_INCLUDE {
            p.previews.push(RulePreview {
                id: r.id.clone(),
                matched: r.resolved.len() as i32,
                applied: r.resolved.len() as i32,
                capped: false,
            });
            continue;
        }

        // Manual removals recorded first.
        let mut user_removed: Vec<String> = Vec::new();
        for id in &r.resolved {
            if !p.models.contains(id) {
                user_removed.push(id.clone());
            }
        }
        if !user_removed.is_empty() {
            r.excluded = union_ids(&r.excluded, &user_removed);
            p.dirty = true;
        }

        let mut matched: i32 = 0;
        let mut desired: Vec<String> = Vec::with_capacity(8);
        let mut excluded: HashMap<String, bool> = HashMap::new();
        for id in &r.excluded {
            excluded.insert(id.clone(), true);
        }
        for cand in candidates {
            if !cand.addable || !cand.live {
                continue;
            }
            if deny.contains_key(&cand.id) {
                continue;
            }
            if !r.all_kinds && cand.kind != KIND_LLM {
                continue;
            }
            if excluded.contains_key(&cand.id)
                || excluded.contains_key(&cand.bare)
                || (!cand.alt_id.is_empty() && excluded.contains_key(&cand.alt_id))
            {
                continue;
            }
            if !compiled_matches(c, cand) {
                continue;
            }
            matched += 1;
            desired.push(cand.id.clone());
        }
        // The cap keeps existing members first, then fills remaining slots.
        desired.sort();
        let mut capped = false;
        if r.max_members > 0 && (desired.len() as i32) > r.max_members {
            let mut kept: Vec<String> = Vec::with_capacity(r.max_members as usize);
            for id in &desired {
                if present_canonical.contains_key(id) {
                    kept.push(id.clone());
                }
            }
            for id in &desired {
                if kept.len() >= r.max_members as usize {
                    break;
                }
                if !present_canonical.contains_key(id) {
                    kept.push(id.clone());
                }
            }
            desired = kept;
            capped = true;
        }

        let mut to_remove: Vec<String> = Vec::new();
        let mut to_add: Vec<String> = Vec::new();
        for id in &r.resolved {
            if desired.contains(id) {
                continue;
            }
            if let Some(cand) = live_by_id.get(id) {
                if !cand.live {
                    to_remove.push(id.clone());
                    continue;
                }
                if !cand.addable {
                    continue;
                }
                if desired.contains(&cand.id) {
                    continue;
                }
                to_remove.push(id.clone());
            } else {
                to_remove.push(id.clone());
            }
        }
        for id in &desired {
            if r.resolved.contains(id) || present_canonical.contains_key(id) {
                continue;
            }
            to_add.push(id.clone());
        }
        if !to_remove.is_empty() {
            p.models = remove_ids(&p.models, &to_remove);
            p.removed.extend(to_remove);
            p.dirty = true;
        }
        if !to_add.is_empty() {
            p.models.extend(to_add.clone());
            p.added.extend(to_add.clone());
            for id in &to_add {
                present_canonical.insert(id.clone(), true);
            }
            p.dirty = true;
        }
        let applied_len = desired.len() as i32;
        r.resolved = desired;
        p.previews.push(RulePreview {
            id: r.id.clone(),
            matched,
            applied: applied_len,
            capped,
        });
    }
    Ok(p)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn cand(id: &str, kind: &str, addable: bool, live: bool) -> Candidate {
        let (alias, bare) = if let Some((a, b)) = id.split_once('/') {
            (a.to_string(), b.to_string())
        } else {
            (id.to_string(), id.to_string())
        };
        Candidate {
            id: id.to_string(),
            bare,
            alt_id: alias,
            kind: kind.to_string(),
            addable,
            live,
        }
    }

    #[test]
    fn test_validate() {
        let cases = vec![
            (
                "glob",
                Rule {
                    pattern: "kenari/deepseek*".to_string(),
                    mode: MODE_GLOB.to_string(),
                    effect: EFFECT_INCLUDE.to_string(),
                    max_members: 20,
                    ..Default::default()
                },
                "",
            ),
            (
                "keyword",
                Rule {
                    pattern: "deepseek".to_string(),
                    mode: MODE_KEYWORD.to_string(),
                    effect: EFFECT_INCLUDE.to_string(),
                    max_members: 20,
                    ..Default::default()
                },
                "",
            ),
            (
                "regex",
                Rule {
                    pattern: r"re:^kenari/deepseek-v\d+$".to_string(),
                    mode: MODE_REGEX.to_string(),
                    effect: EFFECT_INCLUDE.to_string(),
                    max_members: 20,
                    ..Default::default()
                },
                "",
            ),
            (
                "empty pattern",
                Rule {
                    pattern: "  ".to_string(),
                    mode: MODE_GLOB.to_string(),
                    effect: EFFECT_INCLUDE.to_string(),
                    ..Default::default()
                },
                "EMPTY_PATTERN",
            ),
            (
                "bang sigil",
                Rule {
                    pattern: "!deepseek".to_string(),
                    mode: MODE_GLOB.to_string(),
                    effect: EFFECT_INCLUDE.to_string(),
                    ..Default::default()
                },
                "INVALID_RULE_PATTERN",
            ),
            (
                "regex without prefix",
                Rule {
                    pattern: "^kenari/".to_string(),
                    mode: MODE_REGEX.to_string(),
                    effect: EFFECT_INCLUDE.to_string(),
                    ..Default::default()
                },
                "INVALID_REGEX",
            ),
            (
                "unknown mode",
                Rule {
                    pattern: "x".to_string(),
                    mode: "sql".to_string(),
                    effect: EFFECT_INCLUDE.to_string(),
                    ..Default::default()
                },
                "INVALID_RULE_MODE",
            ),
            (
                "negative limit",
                Rule {
                    pattern: "x".to_string(),
                    mode: MODE_GLOB.to_string(),
                    effect: EFFECT_INCLUDE.to_string(),
                    max_members: -1,
                    ..Default::default()
                },
                "INVALID_RULE_LIMIT",
            ),
        ];
        for (name, rule, want_code) in cases {
            let (code, _) = validate(&rule);
            assert_eq!(
                code, want_code,
                "{} Validate code = {:?}, want {:?}",
                name, code, want_code
            );
        }
    }

    #[test]
    fn test_parse_rules_defaults() {
        for raw in ["", "   ", "[]", "null"] {
            let rules = parse_rules(raw).unwrap();
            assert!(rules.is_empty(), "ParseRules({:?}) should be empty", raw);
        }
        let rules = parse_rules(r#"[{"pattern":"deepseek"}]"#).unwrap();
        assert_eq!(rules.len(), 1);
        let r = &rules[0];
        assert!(r.enabled, "omitted enabled must read as enabled");
        assert_eq!(
            r.max_members, DEFAULT_MAX_MEMBERS,
            "MaxMembers should be default"
        );
        assert_eq!(r.mode, MODE_GLOB);
        assert_eq!(r.effect, EFFECT_INCLUDE);
        assert_eq!(r.id, "r1");
    }

    #[test]
    fn test_match_modes() {
        let built = compile_all(&[
            Rule {
                id: "glob".to_string(),
                mode: MODE_GLOB.to_string(),
                pattern: "kenari/deepseek*".to_string(),
                ..Default::default()
            },
            Rule {
                id: "globstar".to_string(),
                mode: MODE_GLOB.to_string(),
                pattern: "*deepseek*".to_string(),
                ..Default::default()
            },
            Rule {
                id: "keyword".to_string(),
                mode: MODE_KEYWORD.to_string(),
                pattern: "DEEPSEEK".to_string(),
                ..Default::default()
            },
            Rule {
                id: "regex".to_string(),
                mode: MODE_REGEX.to_string(),
                pattern: r"re:^kenari/deepseek-v\d+$".to_string(),
                ..Default::default()
            },
        ])
        .unwrap();
        let by_id: HashMap<String, Compiled> =
            built.into_iter().map(|c| (c.rule.id.clone(), c)).collect();

        let cases = vec![
            (
                "glob",
                cand("kenari/deepseek-v4", KIND_LLM, true, true),
                true,
            ),
            (
                "glob",
                cand("other/deepseek-v4", KIND_LLM, true, true),
                false,
            ),
            (
                "globstar",
                cand("other/deepseek-v4", KIND_LLM, true, true),
                true,
            ),
            (
                "keyword",
                cand("kenari/deepseek-v4", KIND_LLM, true, true),
                true,
            ),
            ("keyword", cand("kenari/glm-5", KIND_LLM, true, true), false),
            (
                "regex",
                cand("kenari/deepseek-v4", KIND_LLM, true, true),
                true,
            ),
            (
                "regex",
                cand("kenari/deepseek-v4-preview", KIND_LLM, true, true),
                false,
            ),
        ];
        for (rule_id, candidate, want) in cases {
            let c = &by_id[rule_id];
            let got = compiled_matches(c, &candidate);
            assert_eq!(
                got, want,
                "{}.matches({}) = {:?}, want {:?}",
                rule_id, candidate.id, got, want
            );
        }
    }

    #[test]
    fn test_reconcile_adds_matching_model() {
        let rules = vec![Rule {
            id: "r1".to_string(),
            pattern: "kenari/deepseek*".to_string(),
            mode: MODE_GLOB.to_string(),
            effect: EFFECT_INCLUDE.to_string(),
            enabled: true,
            max_members: 20,
            ..Default::default()
        }];
        let candidates = vec![cand("kenari/deepseek-v4", KIND_LLM, true, true)];

        let (models, got, changed, _) = reconcile(&Vec::new(), &rules, &candidates).unwrap();
        assert!(changed, "a matching model must change the combo");
        assert_eq!(models, vec!["kenari/deepseek-v4"]);
        assert_eq!(got[0].resolved, vec!["kenari/deepseek-v4".to_string()]);

        let (again, _, changed, _) = reconcile(&models, &got, &candidates).unwrap();
        assert!(!changed, "reconcile is not idempotent");
        assert_eq!(again, models);
    }

    #[test]
    fn test_reconcile_prunes_dead_member() {
        let rules = vec![Rule {
            id: "r1".to_string(),
            pattern: "kenari/deepseek*".to_string(),
            mode: MODE_GLOB.to_string(),
            effect: EFFECT_INCLUDE.to_string(),
            enabled: true,
            max_members: 20,
            resolved: vec!["kenari/deepseek-v4".to_string()],
            ..Default::default()
        }];
        let (models, got, changed, _) =
            reconcile(&vec!["kenari/deepseek-v4".to_string()], &rules, &Vec::new()).unwrap();
        assert!(changed && models.is_empty(), "dead member should be pruned");
        assert!(
            got[0].resolved.is_empty(),
            "snapshot should not claim dead model"
        );
    }

    #[test]
    fn test_reconcile_exclude_wins() {
        let rules = vec![
            Rule {
                id: "r1".to_string(),
                pattern: "ds/*".to_string(),
                mode: MODE_GLOB.to_string(),
                effect: EFFECT_INCLUDE.to_string(),
                enabled: true,
                max_members: 20,
                ..Default::default()
            },
            Rule {
                id: "r2".to_string(),
                pattern: "*preview*".to_string(),
                mode: MODE_GLOB.to_string(),
                effect: EFFECT_EXCLUDE.to_string(),
                enabled: true,
                max_members: 20,
                ..Default::default()
            },
        ];
        let candidates = vec![
            cand("ds/chat", KIND_LLM, true, true),
            cand("ds/chat-preview", KIND_LLM, true, true),
        ];
        let (models, _, _, _) = reconcile(&Vec::new(), &rules, &candidates).unwrap();
        assert_eq!(models, vec!["ds/chat"], "deny should win");
    }

    #[test]
    fn test_auto_members() {
        let rules = vec![
            Rule {
                id: "r1".to_string(),
                pattern: "a/*".to_string(),
                mode: MODE_GLOB.to_string(),
                effect: EFFECT_INCLUDE.to_string(),
                enabled: true,
                resolved: vec!["a/1".to_string(), "a/2".to_string()],
                ..Default::default()
            },
            Rule {
                id: "r2".to_string(),
                pattern: "b/*".to_string(),
                mode: MODE_GLOB.to_string(),
                effect: EFFECT_INCLUDE.to_string(),
                enabled: false,
                resolved: vec!["b/1".to_string()],
                ..Default::default()
            },
            Rule {
                id: "r3".to_string(),
                pattern: "c/*".to_string(),
                mode: MODE_GLOB.to_string(),
                effect: EFFECT_EXCLUDE.to_string(),
                enabled: true,
                ..Default::default()
            },
        ];
        let got = auto_members(&rules);
        assert_eq!(
            got,
            vec!["a/1".to_string(), "a/2".to_string()],
            "AutoMembers should only include enabled include rule's claim"
        );
    }

    #[test]
    fn test_match_glob_segment_negation() {
        let cases = vec![
            ("*!deepseek*", "ds/glm-5", true),
            ("*!deepseek*", "ds/deepseek-chat", false),
            ("ds/*!preview*", "ds/chat", true),
            ("ds/*!preview*", "ds/chat-preview", false),
            ("ds/*", "ds/chat", true),
            ("ds/*", "oc/chat", false),
            ("ds/deep!seek*", "ds/deep!seek-chat", true),
            ("ds/deep!seek*", "ds/deepseek-chat", false),
        ];
        for (pattern, target, want) in cases {
            let got = match_glob(pattern, target);
            assert_eq!(
                got, want,
                "match_glob({}, {}) = {:?}, want {:?}",
                pattern, target, got, want
            );
        }
    }
}
