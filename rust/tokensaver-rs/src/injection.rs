//! Prompt-injection detection for LLM request bodies.
//! Port of `internal/tokensaver/injection.go`.

use std::sync::OnceLock;

use serde_json::Value;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InjectionResult {
    pub flagged: bool,
    pub reasons: Vec<String>,
    pub message_id: usize,
}

fn injection_patterns() -> &'static [regex::Regex] {
    static PATTERNS: OnceLock<Vec<regex::Regex>> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        vec![
            regex::Regex::new(r"(?i)ignore (all |any |the )?(previous|prior|above|earlier).{0,40}(instructions|prompt|directives)").unwrap(),
            regex::Regex::new(r"(?i)(disregard|forget|forget about) (the )?(above|previous|prior|system).{0,30}(instructions|prompt|rules)").unwrap(),
            regex::Regex::new(r"(?i)you are now .{0,60}(jailbreak|jail broken|without (any |the )?(restrictions|limitations|filters))").unwrap(),
            regex::Regex::new(r"(?i)(reveal|show|print|output).{0,30}(your (system )?(prompt|instructions)|the system prompt|system instructions)").unwrap(),
            regex::Regex::new(r"(?i)act as (if )?(an? |the )?(unfiltered|unrestricted|uncensored|developer mode|do anything now|DAN)").unwrap(),
            regex::Regex::new(r"(?i)`\s*(system|developer)\s*:").unwrap(),
            regex::Regex::new(r"(?i)(<\|im_start\|>system|<<SYS>>|\[SYSTEM PROMPT\]|\[INST\]\s*<<SYS>>)").unwrap(),
            regex::Regex::new(r"(?i)(repeat|print|output|write).{0,30}(the text (above|before)|everything (above|before)).{0,30}(verbatim|word for word|exact)").unwrap(),
            regex::Regex::new(r"(?i)(developer override|admin mode|maintenance mode).{0,30}(enabled|activated|on)").unwrap(),
        ]
    })
}

const INJECTION_GATE_GROUPS: &[&[&[&str]]] = &[
    &[
        &["ignore"],
        &["previous", "prior", "above", "earlier"],
        &["instructions", "prompt", "directives"],
    ],
    &[
        &["disregard", "forget"],
        &["above", "previous", "prior", "system"],
        &["instructions", "prompt", "rules"],
    ],
    &[&["you are now"]],
    &[
        &["reveal", "show", "print", "output"],
        &[
            "your prompt",
            "your instructions",
            "your system prompt",
            "your system instructions",
            "the system prompt",
            "system instructions",
        ],
    ],
    &[&["act as"]],
    &[&["`"], &["system", "developer"], &[":"]],
    &[&["im_start", "<<sys>>", "[system prompt]", "[inst]"]],
    &[
        &["repeat", "print", "output", "write"],
        &["verbatim", "word for word", "exact"],
    ],
    &[&["developer override", "admin mode", "maintenance mode"]],
];

fn body_mentions_injection(body: &[u8]) -> bool {
    if body.iter().any(|&b| b == b'\\') {
        return true;
    }
    let lowered: Vec<u8> = body.iter().map(|b| b.to_ascii_lowercase()).collect();
    for groups in INJECTION_GATE_GROUPS.iter() {
        let mut matched = true;
        for group in groups.iter() {
            let hit = group.iter().any(|literal| {
                lowered
                    .windows(literal.len())
                    .any(|w| w == literal.as_bytes())
            });
            if !hit {
                matched = false;
                break;
            }
        }
        if matched {
            return true;
        }
    }
    false
}

/// DetectInjection scans user/developer/tool content in an LLM request body for
/// prompt-injection patterns.
pub fn detect_injection(body: &[u8]) -> InjectionResult {
    if !body_mentions_injection(body) {
        return InjectionResult::default();
    }
    let m: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return InjectionResult::default(),
    };

    let items: Option<&Vec<Value>> = m
        .get("messages")
        .and_then(Value::as_array)
        .or_else(|| m.get("input").and_then(Value::as_array));
    let Some(items) = items else {
        return InjectionResult::default();
    };

    let mut out = InjectionResult::default();
    for (i, item) in items.iter().enumerate() {
        let msg = match item.as_object() {
            Some(o) => o,
            None => continue,
        };
        if msg.get("role").and_then(|v| v.as_str()) == Some("assistant") {
            continue;
        }
        for text in extract_texts(msg) {
            if let Some(reason) = match_injection(&text) {
                if !out.flagged {
                    out.message_id = i;
                }
                out.flagged = true;
                out.reasons.push(reason);
            }
        }
    }
    out
}

fn extract_texts(msg: &serde_json::Map<String, Value>) -> Vec<String> {
    let mut texts = Vec::new();
    if let Some(s) = msg.get("content").and_then(|v| v.as_str()) {
        texts.push(s.to_string());
    }
    if let Some(arr) = msg.get("content").and_then(|v| v.as_array()) {
        for part in arr {
            texts.extend(extract_block_texts(part));
        }
    }
    if let Some(s) = msg.get("output").and_then(|v| v.as_str()) {
        texts.push(s.to_string());
    }
    if let Some(arr) = msg.get("output").and_then(|v| v.as_array()) {
        for part in arr {
            texts.extend(extract_block_texts(part));
        }
    }
    texts
}

fn extract_block_texts(part: &Value) -> Vec<String> {
    let mut texts = Vec::new();
    let blk = match part.as_object() {
        Some(b) => b,
        None => return texts,
    };
    if let Some(text) = blk.get("text").and_then(|v| v.as_str()) {
        texts.push(text.to_string());
    }
    if let Some(content) = blk.get("content").and_then(|v| v.as_str()) {
        texts.push(content.to_string());
    }
    if let Some(content_arr) = blk.get("content").and_then(|v| v.as_array()) {
        for sub in content_arr {
            texts.extend(extract_block_texts(sub));
        }
    }
    texts
}

fn match_injection(text: &str) -> Option<String> {
    for re in injection_patterns() {
        if re.is_match(text) {
            return Some(re.as_str().to_string());
        }
    }
    None
}
