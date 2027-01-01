//! Smart combo rule matching and reconciliation.
//! Port of `internal/combos/smart/`: `smart.go`, `smart_plan.go`.
//!
//! Pure logic — regex matching, glob matching, rule validation, reconcile,
//! preview. Standard library + regex + serde_json only.

use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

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
// Types
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub id: String,
    pub pattern: String,
    pub mode: String,
    pub effect: String,
    pub enabled: bool,
    pub max_members: i32,
    pub all_kinds: bool,
    pub resolved: Vec<String>,
    pub excluded: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub id: String,
    pub bare: String,
    pub alt_id: String,
    pub kind: String,
    pub addable: bool,
    pub live: bool,
    pub score: f64,
    pub scored: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RulePreview {
    pub id: String,
    pub matched: i32,
    pub applied: i32,
    pub capped: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewResult {
    pub models: Vec<String>,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub rules: Vec<RulePreview>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct RuleWire {
    id: String,
    pattern: String,
    mode: String,
    effect: String,
    enabled: Option<bool>,
    max_members: Option<i32>,
    all_kinds: bool,
    resolved: Vec<String>,
    excluded: Vec<String>,
}

impl RuleWire {
    fn rule(self) -> Rule {
        let id = self.id.trim().to_string();
        let pattern = self.pattern.trim().to_string();
        let mode = self.mode.trim().to_string();
        let effect = self.effect.trim().to_string();
        let all_kinds = self.all_kinds;

        let mode = if mode.is_empty() {
            MODE_GLOB.to_string()
        } else {
            mode
        };
        let effect = if effect.is_empty() {
            EFFECT_INCLUDE.to_string()
        } else {
            effect
        };
        let enabled = self.enabled.unwrap_or(true);
        let max_members = self.max_members.unwrap_or(DEFAULT_MAX_MEMBERS);
        let resolved = clean_ids(self.resolved);
        let excluded = clean_ids(self.excluded);

        Rule {
            id,
            pattern,
            mode,
            effect,
            enabled,
            max_members,
            all_kinds,
            resolved,
            excluded,
        }
    }
}

// ---------------------------------------------------------------------------
// Validation
// ---------------------------------------------------------------------------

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
            r#"a pattern may not start with "!" or "-"; set effect to "exclude""#.to_string(),
        );
    }

    if r.mode == MODE_GLOB && pattern.contains('!') {
        for seg in pattern.split('*') {
            if seg.starts_with('!') && seg.trim_start_matches('!').is_empty() {
                return (
                    "INVALID_RULE_PATTERN".to_string(),
                    r#"a "!" must be followed by the segment it excludes; write "* !term"#
                        .to_string(),
                );
            }
        }
    }

    match r.mode.as_str() {
        MODE_GLOB | MODE_KEYWORD => {}
        MODE_REGEX => {
            let expr = pattern.strip_prefix(REGEX_PREFIX).unwrap_or("");
            if expr == pattern {
                return (
                    "INVALID_REGEX".to_string(),
                    r#"a regex pattern must start with "re:""#.to_string(),
                );
            }
            if Regex::new(expr).is_err() {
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

    ("".to_string(), "".to_string())
}

pub fn validate_all(rules: &[Rule]) -> (String, String) {
    for r in rules {
        let (code, msg) = validate(r);
        if !code.is_empty() {
            return (code, msg);
        }
    }
    ("".to_string(), "".to_string())
}

// ---------------------------------------------------------------------------
// Decode / Encode
// ---------------------------------------------------------------------------

pub fn decode_rules(v: serde_json::Value) -> Result<Vec<Rule>, String> {
    match v {
        serde_json::Value::Null => Ok(vec![]),
        serde_json::Value::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for v in arr {
                let r: Rule =
                    serde_json::from_value(v).map_err(|e| format!("smart: decode rule: {}", e))?;
                out.push(normalize_rule(r));
            }
            assign_ids(&mut out);
            Ok(out)
        }
        serde_json::Value::String(s) => parse_rules(&s),
        _ => {
            let b = serde_json::to_string(&v).map_err(|e| format!("smart: encode rules: {}", e))?;
            let wire: Vec<RuleWire> = serde_json::from_str(&b)
                .map_err(|e| format!("smart: rules must be an array of rule objects: {}", e))?;
            let mut out = Vec::with_capacity(wire.len());
            for w in wire {
                out.push(w.rule());
            }
            assign_ids(&mut out);
            Ok(out)
        }
    }
}

pub fn parse_rules(raw: &str) -> Result<Vec<Rule>, String> {
    parse_rules_depth(raw, 0)
}

fn parse_rules_depth(raw: &str, depth: usize) -> Result<Vec<Rule>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "[]" || trimmed == "null" {
        return Ok(vec![]);
    }
    let wire: Vec<RuleWire> = serde_json::from_str(trimmed).map_err(|e| {
        if depth < 3 {
            let inner: Result<String, _> = serde_json::from_str(trimmed);
            if let Ok(inner) = inner {
                let inner_trimmed = inner.trim();
                if !inner_trimmed.is_empty() {
                    return parse_rules_depth(inner_trimmed, depth + 1).unwrap_err();
                }
                return String::new();
            }
        }
        format!("smart: stored rules unreadable: {}", e)
    })?;
    let mut out = Vec::with_capacity(wire.len());
    for w in wire {
        out.push(w.rule());
    }
    assign_ids(&mut out);
    Ok(out)
}

pub fn encode_rules(rules: &[Rule]) -> Result<String, String> {
    if rules.is_empty() {
        return Ok("[]".to_string());
    }
    serde_json::to_string(rules).map_err(|e| format!("smart: encode rules: {}", e))
}

pub fn has_rules(raw: &str) -> bool {
    !matches!(raw.trim(), "" | "[]" | "null")
}

// ---------------------------------------------------------------------------
// AutoMembers
// ---------------------------------------------------------------------------

pub fn auto_members(rules: &[Rule]) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<String> = Vec::new();
    for r in rules {
        if !r.enabled || r.effect != EFFECT_INCLUDE {
            continue;
        }
        for id in &r.resolved {
            if seen.contains(id) {
                continue;
            }
            seen.insert(id.clone());
            out.push(id.clone());
        }
    }
    out.sort();
    out
}

// ---------------------------------------------------------------------------
// Reconcile / Preview
// ---------------------------------------------------------------------------

pub fn reconcile(
    models: &[String],
    rules: &[Rule],
    candidates: &[Candidate],
) -> Result<(Vec<String>, Vec<Rule>, bool), String> {
    let p = build_plan(models, rules, candidates)?;
    Ok((p.models, p.rules, p.dirty))
}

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

struct Plan {
    models: Vec<String>,
    rules: Vec<Rule>,
    added: Vec<String>,
    removed: Vec<String>,
    dirty: bool,
    previews: Vec<RulePreview>,
}

struct Compiled {
    rule: Rule,
    re: Option<Regex>,
}

fn build_plan(models: &[String], rules: &[Rule], candidates: &[Candidate]) -> Result<Plan, String> {
    let compiled = compile_all(rules)?;

    let mut p = Plan {
        models: clean_ids(models.to_vec()),
        rules: rules.iter().map(clone_rule).collect(),
        added: vec![],
        removed: vec![],
        dirty: false,
        previews: vec![],
    };

    if p.models.len() != models.len() {
        p.dirty = true;
    }

    // Deny first: an exclude rule removes a model from every include rule's
    // reach, so a deny can never be outvoted by a broader include.
    let mut deny: HashSet<String> = HashSet::new();
    for c in &compiled {
        if !c.rule.enabled || c.rule.effect != EFFECT_EXCLUDE {
            continue;
        }
        for cand in candidates {
            if c.matches(cand) {
                deny.insert(cand.id.clone());
            }
        }
    }

    // Liveness is keyed by every spelling a stored member may use.
    let mut live_by_id: HashMap<String, &Candidate> = HashMap::new();
    for cand in candidates {
        if !cand.live {
            continue;
        }
        live_by_id.insert(cand.id.clone(), cand);
        if !cand.bare.is_empty() {
            live_by_id.insert(cand.bare.clone(), cand);
        }
        if !cand.alt_id.is_empty() {
            live_by_id.insert(cand.alt_id.clone(), cand);
        }
    }

    // presentCanonical tracks which live models already occupy a combo slot,
    // keyed by the candidate's own id rather than by the spelling the member
    // happens to use.
    let mut present_canonical: HashSet<String> = HashSet::new();
    for m in &p.models {
        if let Some(cand) = live_by_id.get(m) {
            present_canonical.insert(cand.id.clone());
        }
    }

    for (c, r) in compiled.iter().zip(p.rules.iter_mut()) {
        if !r.enabled || r.effect != EFFECT_INCLUDE {
            // A frozen contribution stays in the combo: switching a rule off
            // must not silently drop the models it put there.
            p.previews.push(RulePreview {
                id: r.id.clone(),
                matched: r.resolved.len() as i32,
                applied: r.resolved.len() as i32,
                capped: false,
            });
            continue;
        }

        // A member the operator pulled out of the combo by hand is recorded
        // FIRST, so the pass that notices the removal is also the pass that
        // stops offering the model back.
        let mut user_removed: Vec<String> = Vec::new();
        for id in &r.resolved {
            if !p.models.contains(id) {
                user_removed.push(id.clone());
            }
        }
        if !user_removed.is_empty() {
            r.excluded = union_ids(r.excluded.clone(), user_removed);
            p.dirty = true;
        }

        let mut matched: i32 = 0;
        let mut desired: Vec<String> = Vec::with_capacity(8);

        // The operator's manual removals are keyed by every spelling the
        // candidate carries.
        let mut excluded: HashSet<String> = HashSet::new();
        for id in &r.excluded {
            excluded.insert(id.clone());
        }

        for cand in candidates {
            if !cand.addable || !cand.live {
                continue;
            }
            if deny.contains(&cand.id) {
                continue;
            }
            if !r.all_kinds && cand.kind != KIND_LLM {
                continue;
            }
            if excluded.contains(&cand.id)
                || excluded.contains(&cand.bare)
                || (!cand.alt_id.is_empty() && excluded.contains(&cand.alt_id))
            {
                continue;
            }
            if !c.matches(cand) {
                continue;
            }
            matched += 1;
            desired.push(cand.id.clone());
        }

        // The cap keeps the models that already occupy the combo first, then
        // fills the remaining slots in the order the gateway would try them.
        sort_auto_picked(&mut desired, candidates);

        let mut capped = false;
        if r.max_members > 0 && desired.len() > r.max_members as usize {
            let mut kept: Vec<String> = Vec::with_capacity(r.max_members as usize);
            for id in &desired {
                if present_canonical.contains(id) {
                    kept.push(id.clone());
                }
            }
            for id in &desired {
                if kept.len() >= r.max_members as usize {
                    break;
                }
                if !present_canonical.contains(id) {
                    kept.push(id.clone());
                }
            }
            desired = kept;
            capped = true;
        }

        let mut to_remove: Vec<String> = Vec::new();
        for id in &r.resolved {
            if desired.contains(id) {
                continue;
            }
            let alive = live_by_id.get(id);
            match alive {
                None => {
                    // The model is gone: the row was deleted, the node was
                    // removed, or the operator turned it off.
                    to_remove.push(id.clone());
                }
                Some(cand) => {
                    if !cand.addable {
                        // Alive but unreachable — keep but stop adding new ones.
                        continue;
                    }
                    if desired.contains(&cand.id) {
                        // The claim is spelled differently from the candidate's
                        // own id and is still selected under that spelling.
                        continue;
                    }
                    to_remove.push(id.clone());
                }
            }
        }

        let mut to_add: Vec<String> = Vec::new();
        for id in &desired {
            // A model already in the combo under ANY of its spellings is one
            // slot, not two: the alternate spelling is there so a member is
            // never pruned for being written the other way round, never so a
            // second rule can add the same model twice.
            if r.resolved.contains(id) || present_canonical.contains(id) {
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
                present_canonical.insert(id.clone());
            }
            p.dirty = true;
        }
        r.resolved = desired.clone();
        p.previews.push(RulePreview {
            id: r.id.clone(),
            matched,
            applied: desired.len() as i32,
            capped,
        });
    }

    p.models.sort();
    Ok(p)
}

fn compile_all(rules: &[Rule]) -> Result<Vec<Compiled>, String> {
    let mut out: Vec<Compiled> = Vec::with_capacity(rules.len());
    for r in rules {
        let mut c = Compiled {
            rule: clone_rule(r),
            re: None,
        };
        if r.mode == MODE_REGEX {
            let expr = r
                .pattern
                .trim()
                .strip_prefix(REGEX_PREFIX)
                .unwrap_or("")
                .to_string();
            let re = Regex::new(&format!("^(?:{})$", expr))
                .map_err(|e| format!("smart: rule {}: regex: {}", r.id, e))?;
            c.re = Some(re);
        }
        out.push(c);
    }
    Ok(out)
}

impl Compiled {
    fn matches(&self, cand: &Candidate) -> bool {
        match self.rule.mode.as_str() {
            MODE_REGEX => {
                if let Some(re) = &self.re {
                    if re.is_match(&cand.id) || re.is_match(&cand.bare) {
                        return true;
                    }
                    return !cand.alt_id.is_empty() && re.is_match(&cand.alt_id);
                }
                false
            }
            MODE_KEYWORD => {
                let term = self.rule.pattern.trim().to_lowercase();
                if cand.id.to_lowercase().contains(&term)
                    || cand.bare.to_lowercase().contains(&term)
                {
                    return true;
                }
                !cand.alt_id.is_empty() && cand.alt_id.to_lowercase().contains(&term)
            }
            _ => {
                if match_glob(&self.rule.pattern, &cand.id)
                    || match_glob(&self.rule.pattern, &cand.bare)
                {
                    return true;
                }
                !cand.alt_id.is_empty() && match_glob(&self.rule.pattern, &cand.alt_id)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// matchGlob
// ---------------------------------------------------------------------------

pub fn match_glob(pattern: &str, model_id: &str) -> bool {
    let pattern = pattern.trim();
    let target = model_id.trim();
    if pattern.is_empty() || target.is_empty() {
        return false;
    }
    if !pattern.contains('*') {
        return pattern.eq_ignore_ascii_case(target);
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
    if positives.is_empty() || positives.iter().all(|p| p.is_empty()) {
        // All segments are negations: anything not matching a negation passes.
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
        return true;
    }
    let mut b = String::from("(?i)^");
    for (i, part) in positives.iter().enumerate() {
        if i > 0 {
            b.push_str(".*");
        }
        b.push_str(&regex_escape(part));
    }
    b.push('$');
    let re = Regex::new(&b).unwrap_or_else(|_| Regex::new("(?i)^$").unwrap());
    re.is_match(target)
}

fn regex_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '.' | '*' | '+' | '?' | '^' | '$' | '{' | '}' | '[' | ']' | '(' | ')' | '\\' | '|' => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn normalize_rule(mut r: Rule) -> Rule {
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
    r.resolved = clean_ids(r.resolved.clone());
    r.excluded = clean_ids(r.excluded.clone());
    r
}

fn assign_ids(rules: &mut [Rule]) {
    for (i, r) in rules.iter_mut().enumerate() {
        if r.id.is_empty() {
            r.id = format!("r{}", i + 1);
        }
    }
}

fn clone_rule(r: &Rule) -> Rule {
    Rule {
        id: r.id.clone(),
        pattern: r.pattern.clone(),
        mode: r.mode.clone(),
        effect: r.effect.clone(),
        enabled: r.enabled,
        max_members: r.max_members,
        all_kinds: r.all_kinds,
        resolved: r.resolved.clone(),
        excluded: r.excluded.clone(),
    }
}

fn clean_ids(ids: Vec<String>) -> Vec<String> {
    if ids.is_empty() {
        return Vec::new();
    }
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<String> = Vec::new();
    for id in ids {
        let id = id.trim().to_string();
        if id.is_empty() || seen.contains(&id) {
            continue;
        }
        seen.insert(id.clone());
        out.push(id);
    }
    out
}

fn union_ids(a: Vec<String>, b: Vec<String>) -> Vec<String> {
    let mut combined: Vec<String> = a;
    combined.extend(b);
    clean_ids(combined)
}

fn remove_ids(ids: &[String], drop: &[String]) -> Vec<String> {
    if drop.is_empty() {
        return ids.to_vec();
    }
    let mut out: Vec<String> = Vec::new();
    for id in ids {
        if drop.contains(id) {
            continue;
        }
        out.push(id.clone());
    }
    out
}

fn sort_auto_picked(ids: &mut [String], candidates: &[Candidate]) {
    let mut scored = false;
    let mut scores: HashMap<String, f64> = HashMap::new();
    for cand in candidates {
        if cand.scored {
            scores.insert(cand.id.clone(), cand.score);
            scored = true;
        }
    }
    if !scored {
        ids.sort();
        return;
    }
    ids.sort_by(|a, b| {
        let sa = scores.get(a);
        let sb = scores.get(b);
        match (sa.is_some(), sb.is_some()) {
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            (true, true) => {
                if sa.unwrap() != sb.unwrap() {
                    if sa.unwrap() > sb.unwrap() {
                        std::cmp::Ordering::Less
                    } else {
                        std::cmp::Ordering::Greater
                    }
                } else {
                    a.cmp(b)
                }
            }
            (false, false) => a.cmp(b),
        }
    });
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_validate_rule() {
        // Valid rule
        let r = Rule {
            id: "r1".to_string(),
            pattern: "gpt-*".to_string(),
            mode: MODE_GLOB.to_string(),
            effect: EFFECT_INCLUDE.to_string(),
            enabled: true,
            max_members: DEFAULT_MAX_MEMBERS,
            all_kinds: false,
            resolved: vec![],
            excluded: vec![],
        };
        let (code, msg) = validate(&r);
        assert!(code.is_empty(), "code={}, msg={}", code, msg);

        // Empty pattern
        let r = Rule {
            id: "r1".to_string(),
            pattern: "".to_string(),
            mode: MODE_GLOB.to_string(),
            effect: EFFECT_INCLUDE.to_string(),
            enabled: true,
            max_members: DEFAULT_MAX_MEMBERS,
            all_kinds: false,
            resolved: vec![],
            excluded: vec![],
        };
        let (code, _) = validate(&r);
        assert_eq!(code, "EMPTY_PATTERN");

        // Leading !
        let r = Rule {
            id: "r1".to_string(),
            pattern: "!term".to_string(),
            mode: MODE_GLOB.to_string(),
            effect: EFFECT_INCLUDE.to_string(),
            enabled: true,
            max_members: DEFAULT_MAX_MEMBERS,
            all_kinds: false,
            resolved: vec![],
            excluded: vec![],
        };
        let (code, _) = validate(&r);
        assert_eq!(code, "INVALID_RULE_PATTERN");

        // Invalid regex mode
        let r = Rule {
            id: "r1".to_string(),
            pattern: "re:[(".to_string(),
            mode: MODE_REGEX.to_string(),
            effect: EFFECT_INCLUDE.to_string(),
            enabled: true,
            max_members: DEFAULT_MAX_MEMBERS,
            all_kinds: false,
            resolved: vec![],
            excluded: vec![],
        };
        let (code, _) = validate(&r);
        assert_eq!(code, "INVALID_REGEX");

        // Invalid effect
        let r = Rule {
            id: "r1".to_string(),
            pattern: "gpt-*".to_string(),
            mode: MODE_GLOB.to_string(),
            effect: "invalid".to_string(),
            enabled: true,
            max_members: DEFAULT_MAX_MEMBERS,
            all_kinds: false,
            resolved: vec![],
            excluded: vec![],
        };
        let (code, _) = validate(&r);
        assert_eq!(code, "INVALID_RULE_EFFECT");

        // Negative maxMembers
        let r = Rule {
            id: "r1".to_string(),
            pattern: "gpt-*".to_string(),
            mode: MODE_GLOB.to_string(),
            effect: EFFECT_INCLUDE.to_string(),
            enabled: true,
            max_members: -1,
            all_kinds: false,
            resolved: vec![],
            excluded: vec![],
        };
        let (code, _) = validate(&r);
        assert_eq!(code, "INVALID_RULE_LIMIT");
    }

    #[test]
    fn test_match_glob() {
        // Exact match
        assert!(match_glob("gpt-4", "gpt-4"));
        assert!(match_glob("gpt-4", "GPT-4")); // case-insensitive

        // Wildcard
        assert!(match_glob("gpt-*", "gpt-4"));
        assert!(match_glob("gpt-*", "gpt-3.5-turbo"));
        assert!(!match_glob("gpt-*", "claude-3"));

        // Multiple *
        assert!(match_glob("gpt-*-*", "gpt-4-turbo"));
        assert!(!match_glob("gpt-*-*", "gpt-4"));

        // Negation: *!deepseek* matches everything except deepseek
        assert!(match_glob("*!deepseek*", "claude-3"));
        assert!(!match_glob("*!deepseek*", "deepseek-chat"));
        assert!(match_glob("*!deepseek*", "gemini-pro"));

        // Empty pattern
        assert!(!match_glob("", "gpt-4"));
        assert!(!match_glob("gpt-4", ""));
    }

    #[test]
    fn test_match_glob_crosses_separators() {
        // * crosses /
        assert!(match_glob("*/deepseek*", "kenari/deepseek-chat"));
        assert!(!match_glob("*/deepseek*", "claude-3"));
    }

    #[test]
    fn test_normalize_rule() {
        let r = Rule {
            id: "".to_string(),
            pattern: " gpt-* ".to_string(),
            mode: "".to_string(),
            effect: "".to_string(),
            enabled: true,
            max_members: 0,
            all_kinds: false,
            resolved: vec![],
            excluded: vec![],
        };
        let r = normalize_rule(r);
        assert_eq!(r.mode, MODE_GLOB);
        assert_eq!(r.effect, EFFECT_INCLUDE);
        assert_eq!(r.max_members, DEFAULT_MAX_MEMBERS);
        assert_eq!(r.pattern, "gpt-*");
    }

    #[test]
    fn test_assign_ids() {
        let mut rules = vec![
            Rule {
                id: "".to_string(),
                pattern: "a".to_string(),
                mode: MODE_GLOB.to_string(),
                effect: EFFECT_INCLUDE.to_string(),
                enabled: true,
                max_members: DEFAULT_MAX_MEMBERS,
                all_kinds: false,
                resolved: vec![],
                excluded: vec![],
            },
            Rule {
                id: "existing".to_string(),
                pattern: "b".to_string(),
                mode: MODE_GLOB.to_string(),
                effect: EFFECT_INCLUDE.to_string(),
                enabled: true,
                max_members: DEFAULT_MAX_MEMBERS,
                all_kinds: false,
                resolved: vec![],
                excluded: vec![],
            },
        ];
        assign_ids(&mut rules);
        assert_eq!(rules[0].id, "r1");
        assert_eq!(rules[1].id, "existing");
    }

    #[test]
    fn test_clean_ids() {
        let ids = vec![
            "a".to_string(),
            "b".to_string(),
            "a".to_string(),
            "  ".to_string(),
            "".to_string(),
        ];
        let out = clean_ids(ids);
        assert_eq!(out, vec!["a", "b"]);
    }

    #[test]
    fn test_auto_members() {
        let rules = vec![
            Rule {
                id: "r1".to_string(),
                pattern: "gpt-*".to_string(),
                mode: MODE_GLOB.to_string(),
                effect: EFFECT_INCLUDE.to_string(),
                enabled: true,
                max_members: DEFAULT_MAX_MEMBERS,
                all_kinds: false,
                resolved: vec!["gpt-4".to_string(), "gpt-3.5".to_string()],
                excluded: vec![],
            },
            Rule {
                id: "r2".to_string(),
                pattern: "claude-*".to_string(),
                mode: MODE_GLOB.to_string(),
                effect: EFFECT_EXCLUDE.to_string(),
                enabled: true,
                max_members: DEFAULT_MAX_MEMBERS,
                all_kinds: false,
                resolved: vec!["claude-3".to_string()],
                excluded: vec![],
            },
        ];
        let out = auto_members(&rules);
        assert_eq!(out, vec!["gpt-3.5", "gpt-4"]);
    }

    #[test]
    fn test_reconcile_basic() {
        let models: Vec<String> = vec![];
        let rules: Vec<Rule> = vec![Rule {
            id: "r1".to_string(),
            pattern: "gpt-*".to_string(),
            mode: MODE_GLOB.to_string(),
            effect: EFFECT_INCLUDE.to_string(),
            enabled: true,
            max_members: DEFAULT_MAX_MEMBERS,
            all_kinds: false,
            resolved: vec![],
            excluded: vec![],
        }];
        let candidates = vec![
            Candidate {
                id: "gpt-4".to_string(),
                bare: "gpt-4".to_string(),
                alt_id: String::new(),
                kind: KIND_LLM.to_string(),
                addable: true,
                live: true,
                score: 0.0,
                scored: false,
            },
            Candidate {
                id: "claude-3".to_string(),
                bare: "claude-3".to_string(),
                alt_id: String::new(),
                kind: KIND_LLM.to_string(),
                addable: true,
                live: true,
                score: 0.0,
                scored: false,
            },
        ];

        let (models_out, rules_out, dirty) = reconcile(&models, &rules, &candidates).unwrap();
        assert!(dirty);
        assert_eq!(models_out, vec!["gpt-4"]);
        assert_eq!(rules_out[0].resolved, vec!["gpt-4"]);
    }

    #[test]
    fn test_reconcile_exclude() {
        let models: Vec<String> = vec!["gpt-4".to_string(), "claude-3".to_string()];
        let rules: Vec<Rule> = vec![Rule {
            id: "r1".to_string(),
            pattern: "*".to_string(),
            mode: MODE_GLOB.to_string(),
            effect: EFFECT_INCLUDE.to_string(),
            enabled: true,
            max_members: DEFAULT_MAX_MEMBERS,
            all_kinds: false,
            resolved: vec![],
            excluded: vec![],
        }];
        let candidates = vec![
            Candidate {
                id: "gpt-4".to_string(),
                bare: "gpt-4".to_string(),
                alt_id: String::new(),
                kind: KIND_LLM.to_string(),
                addable: true,
                live: true,
                score: 0.0,
                scored: false,
            },
            Candidate {
                id: "claude-3".to_string(),
                bare: "claude-3".to_string(),
                alt_id: String::new(),
                kind: KIND_LLM.to_string(),
                addable: true,
                live: true,
                score: 0.0,
                scored: false,
            },
        ];

        let (models_out, _, dirty) = reconcile(&models, &rules, &candidates).unwrap();
        assert!(!dirty);
        assert_eq!(models_out, vec!["claude-3", "gpt-4"]);
    }

    #[test]
    fn test_preview() {
        let models: Vec<String> = vec![];
        let rules: Vec<Rule> = vec![Rule {
            id: "r1".to_string(),
            pattern: "gpt-*".to_string(),
            mode: MODE_GLOB.to_string(),
            effect: EFFECT_INCLUDE.to_string(),
            enabled: true,
            max_members: DEFAULT_MAX_MEMBERS,
            all_kinds: false,
            resolved: vec![],
            excluded: vec![],
        }];
        let candidates = vec![Candidate {
            id: "gpt-4".to_string(),
            bare: "gpt-4".to_string(),
            alt_id: String::new(),
            kind: KIND_LLM.to_string(),
            addable: true,
            live: true,
            score: 0.0,
            scored: false,
        }];

        let result = preview(&models, &rules, &candidates).unwrap();
        assert_eq!(result.models, vec!["gpt-4"]);
        assert_eq!(result.rules[0].id, "r1");
        assert_eq!(result.rules[0].matched, 1);
        assert_eq!(result.rules[0].applied, 1);
        assert!(!result.rules[0].capped);
    }

    #[test]
    fn test_has_rules() {
        assert!(!has_rules(""));
        assert!(!has_rules("[]"));
        assert!(!has_rules("null"));
        assert!(has_rules("[{}]"));
    }

    #[test]
    fn test_encode_decode_rules() {
        let rules: Vec<Rule> = vec![Rule {
            id: "r1".to_string(),
            pattern: "gpt-*".to_string(),
            mode: MODE_GLOB.to_string(),
            effect: EFFECT_INCLUDE.to_string(),
            enabled: true,
            max_members: DEFAULT_MAX_MEMBERS,
            all_kinds: false,
            resolved: vec!["gpt-4".to_string()],
            excluded: vec![],
        }];
        let encoded = encode_rules(&rules).unwrap();
        let decoded = decode_rules(serde_json::from_str(&encoded).unwrap()).unwrap();
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded[0].id, "r1");
        assert_eq!(decoded[0].resolved, vec!["gpt-4"]);
    }
}
