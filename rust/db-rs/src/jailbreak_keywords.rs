//! The Rust port of `internal/db/jailbreak_keywords.go`.
//! Keyword matching rules for jailbreak presets: word, partial, and regex
//! modes, with precedence and deny-list rules.

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::jailbreak::{JailbreakDoc, JailbreakModelConfig};

/// Maximum number of keywords per preset.
pub(crate) const MAX_JAILBREAK_KEYWORDS: usize = 20;

/// Maximum characters per keyword text.
pub(crate) const MAX_JAILBREAK_KEYWORD_CHARS: usize = 200;

/// Delimiters that bound a word-mode keyword match: a match must start and end
/// on one of these or on the string edge.
pub(crate) const JAILBREAK_DELIMITERS: &str = "/-_:. ";

/// Keyword modes for JailbreakKeyword.Mode.
pub const JAILBREAK_KEYWORD_WORD: &str = ""; // whole token or token run (default)
pub const JAILBREAK_KEYWORD_PARTIAL: &str = "partial"; // case-insensitive substring
pub const JAILBREAK_KEYWORD_REGEX: &str = "regex"; // RE2-style pattern

/// JailbreakKeyword is one match rule attached to a preset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct JailbreakKeyword {
    pub text: String,
    // Mode is "", "partial" or "regex". Empty means the default word mode.
    pub mode: String,
}

/// jailbreakKeywordRule is one keyword with its pattern already compiled, so
/// no request ever compiles a regexp.
#[derive(Debug, Clone)]
pub struct JailbreakKeywordRule {
    pub preset_id: String,
    pub text: String,
    pub mode: String,
    pub re: Option<Regex>, // non-nil only for mode regex
}

pub(crate) fn new_jailbreak_keyword_rule(
    preset_id: String,
    kw: JailbreakKeyword,
) -> Result<JailbreakKeywordRule, String> {
    let rule = JailbreakKeywordRule {
        preset_id,
        text: kw.text.clone(),
        mode: kw.mode.clone(),
        re: None,
    };
    if kw.mode == JAILBREAK_KEYWORD_REGEX {
        let re = Regex::new(&format!("(?i){}", kw.text))
            .map_err(|e| format!("compile regex keyword {}: {e}", kw.text))?;
        return Ok(JailbreakKeywordRule {
            re: Some(re),
            ..rule
        });
    }
    Ok(rule)
}

impl JailbreakKeywordRule {
    /// matches reports whether id satisfies this rule. Every mode is
    /// case-insensitive.
    pub(crate) fn matches(&self, id: &str) -> bool {
        if id.is_empty() || self.text.is_empty() {
            return false;
        }
        match self.mode.as_str() {
            JAILBREAK_KEYWORD_PARTIAL => id.to_lowercase().contains(&self.text),
            JAILBREAK_KEYWORD_REGEX => self.re.as_ref().is_some_and(|re| re.is_match(id)),
            _ => jailbreak_word_match(id, &self.text),
        }
    }
}

/// jailbreakWordMatch reports whether kw occurs in id with a delimiter or a
/// string edge on both sides: "deepseek" matches "providerx/deepseek-4-pro",
/// while "seek" and "deepseekia" do not.
fn jailbreak_word_match(id: &str, kw: &str) -> bool {
    let lower = id.to_lowercase();
    let kw = kw.to_lowercase();
    if kw.is_empty() || kw.len() > lower.len() {
        return false;
    }
    let mut from = 0;
    while from <= lower.len() - kw.len() {
        if let Some(i) = lower[from..].find(&kw) {
            let start = from + i;
            let end = start + kw.len();
            if jailbreak_at_boundary(&lower, start, end) {
                return true;
            }
            from = start + 1;
        } else {
            return false;
        }
    }
    false
}

fn jailbreak_at_boundary(s: &str, start: usize, end: usize) -> bool {
    if start > 0 {
        let prev = s.as_bytes()[start - 1];
        if !is_jailbreak_delimiter(prev) {
            return false;
        }
    }
    if end < s.len() {
        let next = s.as_bytes()[end];
        if !is_jailbreak_delimiter(next) {
            return false;
        }
    }
    true
}

fn is_jailbreak_delimiter(c: u8) -> bool {
    JAILBREAK_DELIMITERS.as_bytes().contains(&c)
}

/// NormalizeJailbreakKeywords validates a preset's keywords and returns the
/// canonical form to store. Word and partial keywords are lowercased because
/// matching is case-insensitive; a regex is kept byte-for-byte, since
/// lowercasing would corrupt escapes and character classes such as \D or
/// [^A-Z].
pub(crate) fn normalize_jailbreak_keywords(
    in_kws: &[JailbreakKeyword],
) -> Result<Vec<JailbreakKeyword>, String> {
    if in_kws.is_empty() {
        return Ok(Vec::new());
    }
    if in_kws.len() > MAX_JAILBREAK_KEYWORDS {
        return Err(format!(
            "too many keywords: {} (max {})",
            in_kws.len(),
            MAX_JAILBREAK_KEYWORDS
        ));
    }
    let mut out: Vec<JailbreakKeyword> = Vec::with_capacity(in_kws.len());
    let mut seen: std::collections::HashSet<String> =
        std::collections::HashSet::with_capacity(in_kws.len());
    for kw in in_kws {
        let mut text = kw.text.trim().to_string();
        if text.is_empty() {
            return Err("keyword text is empty".to_string());
        }
        if text.len() > MAX_JAILBREAK_KEYWORD_CHARS {
            return Err(format!(
                "keyword {text:?} is too long: {} chars (max {})",
                text.len(),
                MAX_JAILBREAK_KEYWORD_CHARS
            ));
        }
        match kw.mode.as_str() {
            JAILBREAK_KEYWORD_WORD | JAILBREAK_KEYWORD_PARTIAL => {
                text = text.to_lowercase();
            }
            JAILBREAK_KEYWORD_REGEX => {
                // Validate compilation; keep text verbatim.
                Regex::new(&format!("(?i){text}"))
                    .map_err(|e| format!("invalid regex keyword {text:?}: {e}"))?;
            }
            _ => {
                return Err(format!(
                    "unknown keyword mode {:?} (want word, partial or regex)",
                    kw.mode
                ));
            }
        }
        let key = format!("{}\x00{}", kw.mode, text);
        if seen.contains(&key) {
            continue;
        }
        seen.insert(key);
        out.push(JailbreakKeyword {
            text,
            mode: kw.mode.clone(),
        });
    }
    Ok(out)
}

/// jailbreakRuleset is the whole jailbreak configuration in one immutable
/// snapshot: exact bindings, presets by id, the flattened include rules, and
/// the exclude rules — global and per preset.
#[derive(Debug, Clone, Default)]
pub struct JailbreakRuleSet {
    pub exact: std::collections::HashMap<String, JailbreakModelConfig>,
    pub presets: std::collections::HashMap<String, JailbreakDoc>,
    pub rules: Vec<JailbreakKeywordRule>, // include rules, ordered by preset id
    // excludes apply to every preset. A match here means no injection at all,
    // whatever an exact binding or a keyword says.
    pub excludes: Vec<JailbreakKeywordRule>,
    // presetExcludes are the per-preset deny lists, keyed by preset id.
    pub preset_excludes: std::collections::HashMap<String, Vec<JailbreakKeywordRule>>,
}

impl JailbreakRuleSet {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// excluded reports whether any exclude rule denies this request: the
    /// global list always, plus presetID's own list when presetID is
    /// non-empty. Every candidate id is checked.
    pub(crate) fn excluded(&self, preset_id: &str, ids: &[String]) -> bool {
        for id in ids {
            if id.is_empty() {
                continue;
            }
            for rule in &self.excludes {
                if rule.matches(id) {
                    return true;
                }
            }
            if preset_id.is_empty() {
                continue;
            }
            if let Some(rules) = self.preset_excludes.get(preset_id) {
                for rule in rules {
                    if rule.matches(id) {
                        return true;
                    }
                }
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_jailbreak_keywords_nil() {
        let got = normalize_jailbreak_keywords(&[]).unwrap();
        assert!(got.is_empty());
    }

    #[test]
    fn test_normalize_jailbreak_keywords_word_lowercased() {
        let in_kws = vec![JailbreakKeyword {
            text: "  DeepSeek  ".to_string(),
            mode: String::new(),
        }];
        let got = normalize_jailbreak_keywords(&in_kws).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].text, "deepseek");
        assert_eq!(got[0].mode, "");
    }

    #[test]
    fn test_normalize_jailbreak_keywords_partial_lowercased() {
        let in_kws = vec![JailbreakKeyword {
            text: "SEEK".to_string(),
            mode: "partial".to_string(),
        }];
        let got = normalize_jailbreak_keywords(&in_kws).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].text, "seek");
        assert_eq!(got[0].mode, "partial");
    }

    #[test]
    fn test_normalize_jailbreak_keywords_regex_verbatim() {
        let in_kws = vec![JailbreakKeyword {
            text: "^Deep\\\\Seek$".to_string(),
            mode: "regex".to_string(),
        }];
        let got = normalize_jailbreak_keywords(&in_kws).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].text, "^Deep\\\\Seek$");
        assert_eq!(got[0].mode, "regex");
    }

    #[test]
    fn test_normalize_jailbreak_keywords_duplicates_collapse() {
        let in_kws = vec![
            JailbreakKeyword {
                text: "deepseek".to_string(),
                mode: String::new(),
            },
            JailbreakKeyword {
                text: "DeepSeek".to_string(),
                mode: String::new(),
            },
            JailbreakKeyword {
                text: "seek".to_string(),
                mode: "partial".to_string(),
            },
            JailbreakKeyword {
                text: "seek".to_string(),
                mode: "partial".to_string(),
            },
        ];
        let got = normalize_jailbreak_keywords(&in_kws).unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].text, "deepseek");
        assert_eq!(got[1].text, "seek");
        assert_eq!(got[1].mode, "partial");
    }

    #[test]
    fn test_normalize_jailbreak_keywords_empty_text() {
        let in_kws = vec![JailbreakKeyword {
            text: "   ".to_string(),
            mode: String::new(),
        }];
        let err = normalize_jailbreak_keywords(&in_kws).unwrap_err();
        assert!(err.contains("keyword text is empty"));
    }

    #[test]
    fn test_normalize_jailbreak_keywords_unknown_mode() {
        let in_kws = vec![JailbreakKeyword {
            text: "deepseek".to_string(),
            mode: "fuzzy".to_string(),
        }];
        let err = normalize_jailbreak_keywords(&in_kws).unwrap_err();
        assert!(err.contains("unknown keyword mode"));
    }

    #[test]
    fn test_normalize_jailbreak_keywords_bad_regex() {
        let in_kws = vec![JailbreakKeyword {
            text: "(unclosed".to_string(),
            mode: "regex".to_string(),
        }];
        let err = normalize_jailbreak_keywords(&in_kws).unwrap_err();
        assert!(err.contains("invalid regex keyword"));
    }

    #[test]
    fn test_normalize_jailbreak_keywords_too_many() {
        let in_kws: Vec<JailbreakKeyword> = (0..MAX_JAILBREAK_KEYWORDS + 1)
            .map(|_| JailbreakKeyword {
                text: "rule".to_string(),
                mode: String::new(),
            })
            .collect();
        let err = normalize_jailbreak_keywords(&in_kws).unwrap_err();
        assert!(err.contains("too many keywords"));
    }

    #[test]
    fn test_jailbreak_word_match() {
        let cases = vec![
            ("deepseek", "deepseek", true),
            ("providera/deepseek", "deepseek", true),
            ("providerx/deepseek-4-pro", "deepseek", true),
            ("tkh/mimo-v2.6-flash:free", "mimo", true),
            ("providerx/deepseek-4-pro", "deepseek-4", true),
            ("providera/deepseek", "providera/deepseek", true),
            ("deepseekia", "deepseek", false),
            ("notdeepseek", "deepseek", false),
            ("deepseek", "seek", false),
            ("openai/gpt-4o", "deepseek", false),
            ("deepseek", "", false),
        ];
        for (id, kw, want) in cases {
            assert_eq!(
                jailbreak_word_match(id, kw),
                want,
                "jailbreak_word_match({id:?}, {kw:?})"
            );
        }
    }

    #[test]
    fn test_jailbreak_word_match_case_insensitive() {
        assert!(jailbreak_word_match("providerx/DeepSeek-4-Pro", "deepseek"));
        assert!(jailbreak_word_match("providerx/deepseek-4-pro", "DeepSeek"));
    }

    #[test]
    fn test_jailbreak_keyword_rule_word_mode() {
        let rule = new_jailbreak_keyword_rule(
            "p".to_string(),
            JailbreakKeyword {
                text: "deepseek".to_string(),
                mode: String::new(),
            },
        )
        .unwrap();
        assert!(rule.matches("providerx/deepseek-4-pro"));
        assert!(!rule.matches("deepseekia"));
    }

    #[test]
    fn test_jailbreak_keyword_rule_partial_mode() {
        let rule = new_jailbreak_keyword_rule(
            "p".to_string(),
            JailbreakKeyword {
                text: "seek".to_string(),
                mode: "partial".to_string(),
            },
        )
        .unwrap();
        assert!(rule.matches("deepseek"));
        assert!(rule.matches("DEEPSEEK"));
        assert!(!rule.matches("gpt-4o"));
    }

    #[test]
    fn test_jailbreak_keyword_rule_regex_mode() {
        let rule = new_jailbreak_keyword_rule(
            "p".to_string(),
            JailbreakKeyword {
                text: "^deepseek".to_string(),
                mode: "regex".to_string(),
            },
        )
        .unwrap();
        assert!(rule.matches("deepseek-v4"));
        assert!(!rule.matches("providerx/deepseek"));
        // Case-insensitive by default
        assert!(rule.matches("DeepSeek-V4"));
        // (?-i) opts out of case-insensitivity
        let rule2 = new_jailbreak_keyword_rule(
            "p".to_string(),
            JailbreakKeyword {
                text: "(?-i)Deepseek".to_string(),
                mode: "regex".to_string(),
            },
        )
        .unwrap();
        assert!(!rule2.matches("deepseek-v4"));
        assert!(rule2.matches("Deepseek-v4"));
    }

    #[test]
    fn test_jailbreak_keyword_rule_rejects_bad_regex() {
        let err = new_jailbreak_keyword_rule(
            "p".to_string(),
            JailbreakKeyword {
                text: "(unclosed".to_string(),
                mode: "regex".to_string(),
            },
        )
        .unwrap_err();
        assert!(err.contains("compile regex keyword"));
    }

    #[test]
    fn test_jailbreak_rule_set_excluded() {
        let mut rs = JailbreakRuleSet::new();
        rs.excludes.push(
            new_jailbreak_keyword_rule(
                "".to_string(),
                JailbreakKeyword {
                    text: "blocked".to_string(),
                    mode: String::new(),
                },
            )
            .unwrap(),
        );
        rs.preset_excludes.insert(
            "preset1".to_string(),
            vec![
                new_jailbreak_keyword_rule(
                    "preset1".to_string(),
                    JailbreakKeyword {
                        text: "restricted".to_string(),
                        mode: String::new(),
                    },
                )
                .unwrap(),
            ],
        );

        // Global exclude matches
        assert!(rs.excluded("", &["providerx/blocked-model".to_string()]));
        // Global exclude does not match non-blocked
        assert!(!rs.excluded("", &["providerx/ok-model".to_string()]));
        // Preset exclude matches
        assert!(rs.excluded("preset1", &["providerx/restricted-model".to_string()]));
        // Preset exclude does not match when preset_id is empty
        assert!(!rs.excluded("", &["providerx/restricted-model".to_string()]));
        // Empty id is skipped
        assert!(!rs.excluded("", &["".to_string()]));
    }
}
