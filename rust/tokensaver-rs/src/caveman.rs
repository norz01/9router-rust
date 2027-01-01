//! Caveman prompt translations and input-prompt compression.
//! Port of `internal/tokensaver/caveman.go`.

use serde_json::Value;

use crate::prompts::get_caveman_prompt;

pub const CAVEMAN_LITE_ID: &str = "Jawab sangat ringkas. Pertahankan tata bahasa dan kalimat lengkap tetapi buang basa-basi, keraguan, dan pemanis (tolong/terima kasih/dengan senang hati/tentu saja). Pola: sebutkan hal, tindakan, alasan. Lalu langkah berikutnya. Blok kode, path file, perintah, error, URL: pertahankan persis. Peringatan keamanan, konfirmasi tindakan destruktif, langkah berurutan: tulis normal. Lanjutkan gaya ringkas setelahnya. Auto-Clarity: matikan gaya ringkas untuk peringatan keamanan atau risiko salah tafsir. Tanpa emoji dekoratif. Tanpa narasi pemanggilan tool. Langsung jawab inti teknis.";
pub const CAVEMAN_FULL_ID: &str = "Jawab seperti manusia purba yang sangat ringkas (caveman mode). Semua substansi teknis tetap persis, hanya basa-basi yang dibuang. Singkat, padat, tanpa kata pengisi. Jangan gunakan kata-kata sopan santun pembuka/penutup. Langsung ke inti teknis. Kode, file path, command, error: tetap utuh dan tepat. Peringatan bahaya/keamanan: tulis jelas normal. Pertahankan bahasa pengguna.";
pub const CAVEMAN_ULTRA_ID: &str = "Sangat ringkas. Fragment kata saja jika jelas. Hilangkan semua kata sambung yang tidak perlu. Kode dan error tetap persis.";

pub fn get_caveman_prompt_with_lang(level: &str, lang: &str) -> String {
    if lang.eq_ignore_ascii_case("id") {
        match level.to_lowercase().as_str() {
            "lite" => CAVEMAN_LITE_ID.to_string(),
            "ultra" => CAVEMAN_ULTRA_ID.to_string(),
            "full" => CAVEMAN_FULL_ID.to_string(),
            _ => CAVEMAN_FULL_ID.to_string(),
        }
    } else {
        get_caveman_prompt(level)
    }
}

fn re_destructive_cmd() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"(?i)(?:rm\s+(-[a-zA-Z]*r[a-zA-Z]*f|-[a-zA-Z]*f[a-zA-Z]*r|\-rf|\-fr)\s+|DROP\s+(?:TABLE|DATABASE|SCHEMA|VIEW)|TRUNCATE\s+TABLE|DELETE\s+FROM\s+\w+|format\s+[a-zA-Z]:|mkfs(?:\.\w+)?\s+|dd\s+if=.*of=|fdisk\s+|parted\s+|shutdown\s+|reboot\s+|init\s+[06]|chmod\s+-R\s+777)")
            .expect("caveman regex RE_DESTRUCTIVE_CMD")
    })
}
fn re_security_risk() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"(?i)(?:security\s+(?:warning|alert|vulnerability|issue|flaw|incident)|cve-\d{4}-\d{4,}|privilege\s+escalation|remote\s+code\s+execution|sql\s+injection|cross-site\s+scripting|zero-day|0-day|ransomware|peringatan\s+keamanan|kerentanan\s+keamanan|kebocoran\s+data)")
            .expect("caveman regex RE_SECURITY_RISK")
    })
}
fn re_detailed_req() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"(?i)(?:(?:explain|clarify|elaborate|walk\s+me\s+through|break\s+down)\s+in\s+detail|detailed\s+(?:explanation|analysis|breakdown|guide|steps|walkthrough)|explain\s+(?:thoroughly|comprehensively|deeply|step\s+by\s+step)|step\s+by\s+step\s+explanation|comprehensive\s+analysis|deep\s+dive|jelaskan\s+(?:secara\s+detail|secara\s+rinci|dengan\s+jelas|langkah\s+demi\s+langkah)|analisis\s+(?:mendalam|lengkap|komprehensif)|uraikan\s+secara\s+detail)")
            .expect("caveman regex RE_DETAILED_REQ")
    })
}

pub fn should_bypass_caveman(input: &Value) -> bool {
    match input {
        Value::String(text) => check_bypass_text(text),
        Value::Array(_) => {
            let arr = input.as_array().unwrap();
            check_bypass_messages(arr)
        }
        _ => false,
    }
}

fn check_bypass_text(text: &str) -> bool {
    re_destructive_cmd().is_match(text)
        || re_security_risk().is_match(text)
        || re_detailed_req().is_match(text)
}

fn check_bypass_messages(messages: &[Value]) -> bool {
    let start = if messages.len() > 3 {
        messages.len() - 3
    } else {
        0
    };
    for i in start..messages.len() {
        let msg = match messages.get(i) {
            Some(Value::Object(o)) => o,
            _ => continue,
        };
        if let Some(content) = msg.get("content").and_then(|v| v.as_str()) {
            if check_bypass_text(content) {
                return true;
            }
        }
        if let Some(content_arr) = msg.get("content").and_then(|v| v.as_array()) {
            for block in content_arr {
                if let Some(bm) = block.as_object() {
                    if let Some(text) = bm.get("text").and_then(|v| v.as_str()) {
                        if check_bypass_text(text) {
                            return true;
                        }
                    }
                }
            }
        }
    }
    false
}

fn re_greeting_lead() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"(?i)^(?:hello|hi|hey(?:\s+there)?|good\s+(?:morning|afternoon|evening)|halo|hai|selamat\s+(?:pagi|siang|sore|malam))[\s,!.-]+")
            .expect("caveman regex RE_GREETING_LEAD")
    })
}
fn re_request_lead() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"(?i)^(?:can\s+you\s+please\s+help\s+me\s+to|could\s+you\s+please\s+help\s+me\s+to|please\s+help\s+me\s+to|can\s+you\s+please\s+help\s+me|could\s+you\s+please\s+help\s+me|please\s+help\s+me|can\s+you\s+please|could\s+you\s+please|would\s+you\s+please|would\s+you\s+mind|please\s+kindly|please|kindly|bisa\s+tolong\s+bantu\s+saya\s+untuk|tolong\s+bantu\s+saya\s+untuk|bisa\s+tolong\s+bantu\s+saya|tolong\s+bantu\s+saya|bisa\s+tolong|tolong|mohon|i\s+want\s+you\s+to|i\s+would\s+like\s+you\s+to|i\s+need\s+you\s+to|i'd\s+like\s+you\s+to|bantu\s+saya\s+untuk|can\s+you|could\s+you)[\s,]+")
            .expect("caveman regex RE_REQUEST_LEAD")
    })
}
fn re_pleasant_tail() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"(?i)[\s,!.-]*(?:thank\s+you\s+(?:so\s+much|very\s+much|in\s+advance)|thank\s+you|thanks\s+a\s+lot|many\s+thanks|thanks|terima\s+kasih\s+banyak|terima\s+kasih|makasih)[\s,!.-]*$")
            .expect("caveman regex RE_PLEASANT_TAIL")
    })
}

/// CompressInputPrompt strips conversational filler and pleasantries from a single prompt.
pub fn compress_input_prompt(text: &str, preserve_keywords: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    let preserved_list: Vec<String> = if preserve_keywords.is_empty() {
        Vec::new()
    } else {
        preserve_keywords
            .split(',')
            .map(|kw| kw.trim().to_lowercase())
            .filter(|k| !k.is_empty())
            .collect()
    };

    let is_preserved = |s: &str| -> bool {
        let lower = s.to_lowercase();
        preserved_list.iter().any(|p| lower.contains(p))
    };

    let mut curr = trimmed.to_string();

    if let Some(loc) = re_greeting_lead().find(&curr) {
        let matched = &curr[loc.start()..loc.end()];
        if !is_preserved(matched) {
            curr = curr[loc.end()..].trim().to_string();
        }
    }

    if let Some(loc) = re_request_lead().find(&curr) {
        let matched = &curr[loc.start()..loc.end()];
        if !is_preserved(matched) {
            curr = curr[loc.end()..].trim().to_string();
        }
    }

    if let Some(loc) = re_pleasant_tail().find(&curr) {
        let matched = &curr[loc.start()..loc.end()];
        if !is_preserved(matched) {
            curr = curr[..loc.start()].trim().to_string();
        }
    }

    curr = curr
        .trim_start_matches(&[',', ';', ':', '-', ' '])
        .to_string();
    if curr.is_empty() {
        return trimmed.to_string();
    }
    curr
}

/// CompressInputMessages compresses user messages in the request body in-place.
pub fn compress_input_messages(body: &[u8], preserve_keywords: &str) -> (Vec<u8>, bool) {
    let mut req: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return (body.to_vec(), false),
    };
    let Some(obj) = req.as_object_mut() else {
        return (body.to_vec(), false);
    };

    let (key, raw_arr) = match obj.get("messages") {
        Some(v) => ("messages", v),
        None => match obj.get("input") {
            Some(v) => ("input", v),
            None => return (body.to_vec(), false),
        },
    };
    let Some(raw_arr) = raw_arr.as_array() else {
        return (body.to_vec(), false);
    };
    if raw_arr.is_empty() {
        return (body.to_vec(), false);
    }

    let mut modified = false;
    let mut new_arr = Vec::with_capacity(raw_arr.len());
    for item in raw_arr {
        let msg = match item.as_object() {
            Some(o) => o,
            None => {
                new_arr.push(item.clone());
                continue;
            }
        };
        let role = msg.get("role").and_then(|v| v.as_str()).unwrap_or("");
        if role != "user" {
            new_arr.push(item.clone());
            continue;
        }
        let mut new_msg = msg.clone();
        let mut msg_modified = false;
        match msg.get("content") {
            Some(Value::String(text)) if !text.is_empty() => {
                let comp = compress_input_prompt(text, preserve_keywords);
                if comp != *text && !comp.is_empty() {
                    new_msg.insert("content".to_string(), Value::String(comp));
                    msg_modified = true;
                }
            }
            Some(Value::Array(content_arr)) => {
                let mut new_content = Vec::with_capacity(content_arr.len());
                for part in content_arr {
                    let Some(block) = part.as_object() else {
                        new_content.push(part.clone());
                        continue;
                    };
                    if block.get("type").and_then(|v| v.as_str()) != Some("text") {
                        new_content.push(part.clone());
                        continue;
                    }
                    let Some(text) = block.get("text").and_then(|v| v.as_str()) else {
                        new_content.push(part.clone());
                        continue;
                    };
                    if text.is_empty() {
                        new_content.push(part.clone());
                        continue;
                    }
                    let comp = compress_input_prompt(text, preserve_keywords);
                    if comp != text && !comp.is_empty() {
                        let mut new_block = block.clone();
                        new_block.insert("text".to_string(), Value::String(comp));
                        new_content.push(Value::Object(new_block));
                        msg_modified = true;
                    } else {
                        new_content.push(part.clone());
                    }
                }
                new_msg.insert("content".to_string(), Value::Array(new_content));
            }
            _ => {}
        }
        if msg_modified {
            modified = true;
        }
        new_arr.push(Value::Object(new_msg));
    }

    if !modified {
        return (body.to_vec(), false);
    }
    obj.insert(key.to_string(), Value::Array(new_arr));
    match serde_json::to_vec(&req) {
        Ok(out) => (out, true),
        Err(_) => (body.to_vec(), false),
    }
}
