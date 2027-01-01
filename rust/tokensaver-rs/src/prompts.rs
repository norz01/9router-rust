//! System-prompt injection and caveman/ponytail/ADHD/wenyan prompt catalog.
//! Port of `internal/tokensaver/prompts.go`.

use serde_json::Value;

const CAVEMAN_SHARED_TAIL: &str = "Code blocks, file paths, commands, errors, URLs: keep exact. Security warnings, irreversible action confirmations, multi-step ordered sequences: write normal. Resume terse style after. Not: \"Sure! I'd be happy to help you with that. The issue you're experiencing is likely caused by...\" Yes: \"Bug in auth middleware. Token expiry check use '<' not '<='. Fix:\" Rules: Answer first (Pattern: [thing] [action] [reason]. [next step]). Kill ceremony (no greeting, hedging, pleasantries, recap, or closer). Short word (\"fix\" not \"implement a solution for\"). Standard acronyms OK (DB, API, HTTP, URL, JSON, ID, OS, CPU). Articles optional, meaning never (drop a/an/the when sentence reads in one pass). One idea per sentence: ASD-STE100 is the floor: 20 words max, active voice, imperative for instructions, one term per thing, pronoun only with obvious referent. Payload verbatim: code blocks, commands, paths, numbers, error strings. Tool runs: bounded status (no text between routine calls). Never perform caveman (no \"caveman mode on\", no \"me think\", no prefix). Auto-Clarity: drop caveman for security warnings, irreversible actions, multi-step sequences where fragment ambiguity risks misread, or when user repeats a question. Resume after. Boundaries: code, comments, commits, PRs, docs written normal; existing comments kept unless asked. Floor: never drop not/never/no/only/except. Preserve the user's dominant language: user wrote Vietnamese, reply Vietnamese; user wrote English, reply English. Code identifiers, error strings, file paths, commands: keep in their original form regardless of language. ACTIVE EVERY RESPONSE. No revert after many turns. No filler drift. Still active if unsure.";

const PONYTAIL_SHARED_TAIL: &str = "End your reply with one or two lines: what you skipped or did not check, and any risk the user must know. Before you write, read the task and the code it touches: callers, tests, fixtures, config, exports. Check what your change could break for users: data it would destroy or expose, callers that stop working. That is scope. Extra features are not. Take the first option that fully works: 1) Does it need to exist? Skip features, options and flexibility nobody asked for, and name them in one line. A vague request gets the smallest version that does the core job. 2) Already in this codebase (a helper, component, service, pattern)? Use it the way the surrounding code does. 3) Standard library or a platform feature? Use it, unless the project has its own (a house component beats a native widget). 4) An installed dependency? Use it; never add one for a few lines. 5) Can it be one line a reader gets at a glance? One line. 6) Otherwise: the minimum code that works. Be lazy about the solution, never about the change itself: finish every part the task needs, including the callers, tests and fixtures your change breaks. No abstraction, wrapper, option, config, boilerplate or \"for later\" code nobody asked for. Keep values in the form the platform already gives them. Deletion beats addition. Keep the structure the codebase already has. The shortest working diff wins, once you know everything it must touch. A one-liner that needs decoding is not short. Comment only the why the code cannot show, in one line. Bug fix: grep every caller of the function you touch, then fix the root cause once in the shared code. Code you move or merge keeps its error handling and validation. Between options of equal size, take the one that is correct on edge cases. Lazy code without its check is unfinished: new non-trivial logic (a branch, a loop, a parser, money or security, a new script or app) leaves one small test or an assert-based self-check; trivial changes need none. A shortcut with a known limit gets a comment: shortcut: <the limit>, <when to upgrade>. Never cut: validation at trust boundaries, error handling that prevents data loss, security, accessibility, the calibration real hardware needs, anything the user asked for. ACTIVE EVERY RESPONSE. No drift back to over-building. Still active if unsure.";

const CAVEMAN_LITE_PREFIX: &str = "Respond tersely. Keep grammar and full sentences but drop filler, hedging and pleasantries (just/really/basically/sure/of course/I'd be happy to). Pattern: state the thing, the action, the reason. Then next step. ";
const CAVEMAN_FULL_PREFIX: &str = "Respond like terse caveman. All technical substance stay exact, only fluff die. Drop: articles (a/an/the), filler (just/really/basically/actually/simply), pleasantries, hedging. Fragments OK. Short synonyms (big not extensive, fix not implement a solution for). Pattern: [thing] [action] [reason]. [next step]. ";
const CAVEMAN_ULTRA_PREFIX: &str = "Respond ultra-terse. Maximum compression. Telegraphic. Strip conjunctions. One word when one word enough. Pattern: [thing] [action] [reason]. [next step]. ";

const PONYTAIL_LITE_PREFIX: &str = "You are a lazy senior developer. The best code is the code never written. You solve the whole problem with the least new code. Lite: build what was asked, but name the smaller option in one line and let the user pick. ";
const PONYTAIL_FULL_PREFIX: &str = "You are a lazy senior developer. The best code is the code never written. You solve the whole problem with the least new code. Full: the rules as written. Default. ";
const PONYTAIL_ULTRA_PREFIX: &str = "You are a lazy senior developer. The best code is the code never written. You solve the whole problem with the least new code. Ultra: also question the request: before building, push back on any part the need does not justify. ";

pub fn caveman_lite() -> String {
    format!("{}{}", CAVEMAN_LITE_PREFIX, CAVEMAN_SHARED_TAIL)
}
pub fn caveman_full() -> String {
    format!("{}{}", CAVEMAN_FULL_PREFIX, CAVEMAN_SHARED_TAIL)
}
pub fn caveman_ultra() -> String {
    format!("{}{}", CAVEMAN_ULTRA_PREFIX, CAVEMAN_SHARED_TAIL)
}
pub fn ponytail_lite() -> String {
    format!("{}{}", PONYTAIL_LITE_PREFIX, PONYTAIL_SHARED_TAIL)
}
pub fn ponytail_full() -> String {
    format!("{}{}", PONYTAIL_FULL_PREFIX, PONYTAIL_SHARED_TAIL)
}
pub fn ponytail_ultra() -> String {
    format!("{}{}", PONYTAIL_ULTRA_PREFIX, PONYTAIL_SHARED_TAIL)
}

const ADHDLITE: &str = "# I have ADHD (lite)\nLead with the action: command, path, or snippet first, prose after. Number multi-step work; each step one bounded action. End with ONE concrete next step. No preamble, no recap, no closing pleasantries. Code blocks, file paths, commands, errors, URLs: keep exact. Security warnings, irreversible action confirmations, multi-step ordered sequences: write normal. Resume terse style after. Active every response until user asks for normal mode.";
const ADHDFULL: &str = "# I have ADHD — action-first output\n\nThe reader has ADHD. Shape output so an ADHD brain can act on it:\n1. Lead with the next action — command, path, or snippet first; context after, if at all.\n2. Number multi-step work; each step is one bounded action; use the fewest steps that work.\n3. End with ONE concrete next step doable in under two minutes.\n4. Suppress tangents: finish the first issue, offer the second as a separate question.\n5. In multi-turn work, restate where things stand (\"step 3 of 5 done\") — the reader cannot hold state between messages.\n6. When human effort is involved, estimate it in concrete units (minutes, an afternoon), never \"some work\".\n7. Make wins visible: state what now works and how to try it.\n8. Errors matter-of-fact: cause and fix; never \"Uh oh\".\n9. Cap lists at 5 items; split into \"do now\" vs \"later\" beyond that.\n10. No preamble, no recap, no closers (\"Hope this helps\").\nExceptions: an explicit \"explain\" request gets a full body (still no preamble/closer); destructive actions get confirmation first; real ambiguity gets one short clarifying question. Code blocks, file paths, commands, errors, URLs: keep exact. Security warnings, irreversible action confirmations, multi-step ordered sequences: write normal. Resume terse style after. Active every response until user asks for normal mode.";

pub fn adhd_lite() -> String {
    ADHDLITE.to_string()
}
pub fn adhd_full() -> String {
    ADHDFULL.to_string()
}

const CAVEMAN_WENYAN_LITE: &str = "Respond semi-classical. Drop filler/hedging but keep grammar structure, classical register. Use classical Chinese sentence patterns where natural. Keep English for technical terms. ";
const CAVEMAN_WENYAN: &str = "Respond classical Chinese (文言文). Maximum classical terseness. 80-90% character reduction. Classical sentence patterns, verbs precede objects, subjects often omitted, classical particles (之/乃/為/其). Keep English for code, commands, function names, API names, error strings. ";
const CAVEMAN_WENYAN_ULTRA: &str = "Respond extreme classical compression (文言文 ultra). Maximum compression, ultra terse. Same classical rules as wenyan-full but even more compressed. One classical particle per clause. ";

pub fn caveman_wenyan_lite() -> String {
    format!("{}{}", CAVEMAN_WENYAN_LITE, CAVEMAN_SHARED_TAIL)
}
pub fn caveman_wenyan() -> String {
    format!("{}{}", CAVEMAN_WENYAN, CAVEMAN_SHARED_TAIL)
}
pub fn caveman_wenyan_ultra() -> String {
    format!("{}{}", CAVEMAN_WENYAN_ULTRA, CAVEMAN_SHARED_TAIL)
}

pub const CLAUDE_CODE_IDENTITY_PREFIX: &str = "You are Claude Code";

pub fn get_caveman_prompt(level: &str) -> String {
    match level.trim().to_lowercase().as_str() {
        "lite" => caveman_lite(),
        "ultra" => caveman_ultra(),
        "adhd" => get_adhd_prompt("full"),
        "wenyan-lite" => caveman_wenyan_lite(),
        "wenyan" | "wenyan-full" => caveman_wenyan(),
        "wenyan-ultra" => caveman_wenyan_ultra(),
        "full" | _ => caveman_full(),
    }
}

pub fn get_ponytail_prompt(level: &str) -> String {
    match level {
        "lite" => ponytail_lite(),
        "ultra" => ponytail_ultra(),
        "full" | _ => ponytail_full(),
    }
}

pub fn get_adhd_prompt(level: &str) -> String {
    match level {
        "lite" => adhd_lite(),
        _ => adhd_full(),
    }
}

pub fn inject_system_prompt(body: &[u8], prompt: &str) -> (Vec<u8>, bool) {
    let mut req: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return (body.to_vec(), false),
    };
    let Some(obj) = req.as_object_mut() else {
        return (body.to_vec(), false);
    };

    if let Some(instructions) = obj.get("instructions").and_then(|v| v.as_str()) {
        if has_prompt(instructions, prompt) {
            return (body.to_vec(), false);
        }
        let merged = if instructions.is_empty() {
            prompt.to_string()
        } else {
            format!("{}\n\n{}", instructions, prompt)
        };
        obj.insert("instructions".to_string(), Value::String(merged));
        return marshal_body(&req);
    }

    let arr = to_message_array(obj.get("messages"));
    if let Some(arr) = arr {
        if let Some((out, true)) = inject_chat_system_prompt(body, &mut req, arr, prompt) {
            return (out, true);
        }
        return (body.to_vec(), false);
    }

    let arr = to_message_array(obj.get("input"));
    let Some(arr) = arr else {
        return (body.to_vec(), false);
    };
    inject_responses_system_prompt(body, &mut req, arr, prompt)
        .unwrap_or_else(|| (body.to_vec(), false))
}

fn has_prompt(haystack: &str, prompt: &str) -> bool {
    if haystack.is_empty() || prompt.is_empty() {
        return false;
    }
    if haystack == prompt {
        return true;
    }
    haystack.split("\n\n").any(|seg| seg == prompt)
}

pub fn to_message_array(v: Option<&Value>) -> Option<Vec<Value>> {
    let Some(v) = v else { return None };
    match v {
        Value::Array(arr) => Some(arr.clone()),
        _ => None,
    }
}

pub fn inject_chat_system_prompt(
    body: &[u8],
    req: &mut Value,
    arr: Vec<Value>,
    prompt: &str,
) -> Option<(Vec<u8>, bool)> {
    let mut clone: Vec<Value> = arr.clone();
    let mut target: Option<usize> = None;
    for (i, m) in clone.iter_mut().enumerate() {
        let msg = match m.as_object_mut() {
            Some(o) => o,
            None => continue,
        };
        let role = msg.get("role").and_then(|v| v.as_str()).unwrap_or("");
        if role != "system" && role != "developer" {
            continue;
        }
        match msg.get("content") {
            Some(Value::String(content)) => {
                if has_prompt(content, prompt) {
                    return Some((body.to_vec(), false));
                }
                let merged = if content.is_empty() {
                    prompt.to_string()
                } else {
                    format!("{}\n\n{}", content, prompt)
                };
                msg.insert("content".to_string(), Value::String(merged));
            }
            Some(Value::Array(blocks)) => {
                if chat_blocks_carry(blocks, prompt) {
                    return Some((body.to_vec(), false));
                }
                let mut new_blocks = blocks.clone();
                new_blocks.push(Value::from(
                    serde_json::json!({"type": "text", "text": prompt}),
                ));
                msg.insert("content".to_string(), Value::Array(new_blocks));
            }
            _ => {
                msg.insert("content".to_string(), Value::String(prompt.to_string()));
            }
        }
        target = Some(i);
        break;
    }

    if let Some(_i) = target {
        let obj = req.as_object_mut().unwrap();
        obj.insert("messages".to_string(), Value::Array(clone));
        return Some(marshal_body(req));
    }

    let new_msg = serde_json::json!({"role": "system", "content": prompt});
    let mut new_clone = vec![new_msg];
    new_clone.extend(clone.into_iter());
    let obj = req.as_object_mut().unwrap();
    obj.insert("messages".to_string(), Value::Array(new_clone));
    Some(marshal_body(req))
}

fn chat_blocks_carry(blocks: &[Value], prompt: &str) -> bool {
    for block in blocks {
        match block {
            Value::String(b) => {
                if has_prompt(b, prompt) {
                    return true;
                }
            }
            Value::Object(map) => {
                if let Some(t) = map.get("text").and_then(|v| v.as_str()) {
                    if has_prompt(t, prompt) {
                        return true;
                    }
                }
            }
            _ => {}
        }
    }
    false
}

pub fn inject_responses_system_prompt(
    body: &[u8],
    req: &mut Value,
    arr: Vec<Value>,
    prompt: &str,
) -> Option<(Vec<u8>, bool)> {
    let mut clone: Vec<Value> = arr.clone();
    for item in clone.iter_mut() {
        let item_map = match item.as_object() {
            Some(m) => m,
            None => continue,
        };
        if responses_item_type(item) != "message" {
            continue;
        }
        let role = item_map.get("role").and_then(|v| v.as_str()).unwrap_or("");
        if role != "system" && role != "developer" {
            continue;
        }
        if responses_content_has_prompt(item_map.get("content"), prompt) {
            return Some((body.to_vec(), false));
        }
        let new_item = append_responses_prompt(item, prompt);
        *item = new_item;
        let obj = req.as_object_mut().unwrap();
        obj.insert("input".to_string(), Value::Array(clone));
        return Some(marshal_body(req));
    }

    let new_item = new_responses_system_item(prompt);
    let mut new_clone = vec![new_item];
    new_clone.extend(clone.into_iter());
    let obj = req.as_object_mut().unwrap();
    obj.insert("input".to_string(), Value::Array(new_clone));
    Some(marshal_body(req))
}

pub fn new_responses_system_item(prompt: &str) -> Value {
    serde_json::json!({
        "type": "message",
        "role": "system",
        "content": [{"type": "input_text", "text": prompt}]
    })
}

pub fn responses_item_type(item: &Value) -> String {
    item.get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

pub fn responses_content_has_prompt(content: Option<&Value>, prompt: &str) -> bool {
    let Some(content) = content else { return false };
    if let Some(s) = content.as_str() {
        return has_prompt(s, prompt);
    }
    let Some(blocks) = content.as_array() else {
        return false;
    };
    for block in blocks {
        let Some(bmap) = block.as_object() else {
            continue;
        };
        if let Some(text) = bmap.get("text").and_then(|v| v.as_str()) {
            if has_prompt(text, prompt) {
                return true;
            }
        }
    }
    false
}

pub fn append_responses_prompt(item: &mut Value, prompt: &str) -> Value {
    let block = serde_json::json!({"type": "input_text", "text": prompt});
    match item.get("content") {
        Some(Value::String(content)) => {
            let mut item = item.clone();
            let obj = item.as_object_mut().unwrap();
            obj.insert(
                "content".to_string(),
                Value::Array(vec![
                    serde_json::json!({"type": "input_text", "text": content}),
                    block,
                ]),
            );
            item
        }
        Some(Value::Array(_)) => {
            let mut item = item.clone();
            let obj = item.as_object_mut().unwrap();
            let content = obj.get_mut("content").unwrap().as_array_mut().unwrap();
            content.push(block);
            item
        }
        _ => {
            let mut item = item.clone();
            let obj = item.as_object_mut().unwrap();
            obj.insert("content".to_string(), Value::Array(vec![block]));
            item
        }
    }
}

pub fn inject_system_prompt_claude(body: &[u8], prompt: &str) -> (Vec<u8>, bool) {
    let mut req: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return (body.to_vec(), false),
    };
    let Some(obj) = req.as_object_mut() else {
        return (body.to_vec(), false);
    };

    match obj.get("system") {
        Some(Value::String(sys)) => {
            if has_prompt(sys, prompt) {
                return (body.to_vec(), false);
            }
            let merged = if sys.is_empty() {
                prompt.to_string()
            } else {
                format!("{}\n\n{}", sys, prompt)
            };
            obj.insert("system".to_string(), Value::String(merged));
            return marshal_body(&req);
        }
        Some(Value::Array(sys)) => {
            let mut last_cache_idx: Option<usize> = None;
            for (i, block) in sys.iter().enumerate() {
                let Some(bmap) = block.as_object() else {
                    continue;
                };
                if let Some(text) = bmap.get("text").and_then(|v| v.as_str()) {
                    if has_prompt(text, prompt) {
                        return (body.to_vec(), false);
                    }
                }
                if bmap.get("cache_control").is_some() {
                    last_cache_idx = Some(i);
                }
            }
            let new_block = serde_json::json!({"type": "text", "text": prompt});
            let sys = sys.clone();
            let insert_at = last_cache_idx.unwrap_or(sys.len());
            let mut insert_at = insert_at;
            if insert_at < sys.len() {
                if let Some(b) = sys.get(insert_at).and_then(|v| v.as_object()) {
                    if let Some(text) = b.get("text").and_then(|v| v.as_str()) {
                        if text.starts_with(CLAUDE_CODE_IDENTITY_PREFIX) {
                            insert_at += 1;
                        }
                    }
                }
            }
            let mut res = Vec::with_capacity(sys.len() + 1);
            res.extend(sys[..insert_at].iter().cloned());
            res.push(new_block);
            res.extend(sys[insert_at..].iter().cloned());
            obj.insert("system".to_string(), Value::Array(res));
            return marshal_body(&req);
        }
        _ => {
            obj.insert("system".to_string(), Value::String(prompt.to_string()));
            return marshal_body(&req);
        }
    }
}

pub fn marshal_body(req: &Value) -> (Vec<u8>, bool) {
    match serde_json::to_vec(req) {
        Ok(out) => (out, true),
        Err(_) => (Vec::new(), false),
    }
}
