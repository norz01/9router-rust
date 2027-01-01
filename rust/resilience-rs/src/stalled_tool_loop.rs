//! Stalled tool loop detector.
//! Port of `internal/resilience/stalled_tool_loop.go`.

use sha2::Digest;

use std::collections::HashMap;
use std::sync::RwLock;
use std::time::SystemTime;

const DEFAULT_STALLED_TOOL_LOOP_THRESHOLD: i32 = 3;
const DEFAULT_STALLED_TOOL_LOOP_WINDOW_SECS: u64 = 15 * 60;
/// Represents the identity of a tool invocation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolCallSignature {
    pub name: String,
    pub payload_hash: String,
    pub raw_arguments: String,
}

/// Represents the intervention message or error returned when a stalled tool
/// loop is detected.
#[derive(Clone, Debug)]
pub struct StalledLoopIntervention {
    pub tool_name: String,
    pub call_count: i32,
    pub message: String,
    pub intervention: String,
}

impl StalledLoopIntervention {
    pub fn format_assistant_intervention(&self) -> String {
        format!(
            "System Intervention [StalledToolLoopDetected]: You have called tool {:?} {} consecutive times with identical arguments without state progression. Stop spinning. Evaluate why prior attempts produced no new state, alter your arguments or approach, or summarize your findings to the user.",
            self.tool_name, self.call_count,
        )
    }
}

/// Stores a single tool call attempt in a session.
#[derive(Clone, Debug)]
pub struct ToolCallRecord {
    pub signature: ToolCallSignature,
    pub timestamp: SystemTime,
}

/// Stores the consecutive tool calls for a session.
#[derive(Clone, Debug)]
pub struct SessionToolHistory {
    pub last_tool_hash: String,
    pub last_tool_name: String,
    pub consecutive_count: i32,
    pub last_updated: SystemTime,
    pub history: Vec<ToolCallRecord>,
}

/// Tracks repeated tool calls per session or conversation.
pub struct StalledToolLoopDetector {
    mu: RwLock<StalledToolLoopDetectorState>,
}

struct StalledToolLoopDetectorState {
    threshold: i32,
    ttl: std::time::Duration,
    sessions: HashMap<String, SessionToolHistory>,
}

/// Configures the detector.
#[derive(Clone, Debug)]
pub struct StalledToolLoopOptions {
    pub threshold: i32,
    pub ttl: std::time::Duration,
}

impl Default for StalledToolLoopOptions {
    fn default() -> Self {
        StalledToolLoopOptions {
            threshold: DEFAULT_STALLED_TOOL_LOOP_THRESHOLD,
            ttl: std::time::Duration::from_secs(DEFAULT_STALLED_TOOL_LOOP_WINDOW_SECS),
        }
    }
}

impl StalledToolLoopDetector {
    pub fn new(opts: StalledToolLoopOptions) -> Self {
        let threshold = if opts.threshold <= 0 {
            DEFAULT_STALLED_TOOL_LOOP_THRESHOLD
        } else {
            opts.threshold
        };
        let ttl = if opts.ttl.is_zero() {
            std::time::Duration::from_secs(DEFAULT_STALLED_TOOL_LOOP_WINDOW_SECS)
        } else {
            opts.ttl
        };
        StalledToolLoopDetector {
            mu: RwLock::new(StalledToolLoopDetectorState {
                threshold,
                ttl,
                sessions: HashMap::new(),
            }),
        }
    }

    pub fn record_tool_call(
        &self,
        session_key: &str,
        tool_name: &str,
        raw_args: &str,
    ) -> Option<StalledLoopIntervention> {
        if session_key.is_empty() || tool_name.is_empty() {
            return None;
        }

        let mut d = self.mu.write().unwrap();
        let now = SystemTime::now();
        let ttl = d.ttl;

        // Cleanup expired sessions.
        d.sessions.retain(|_, sess| {
            now.duration_since(sess.last_updated)
                .unwrap_or(std::time::Duration::MAX)
                <= ttl
        });

        let sig_hash = hash_tool_arguments(raw_args);
        let full_key = format!("{}:{}", tool_name, sig_hash);

        let need_new = d.sessions.get(session_key).is_none_or(|s| {
            now.duration_since(s.last_updated)
                .unwrap_or(std::time::Duration::MAX)
                > d.ttl
        });

        if need_new {
            let sess = SessionToolHistory {
                last_tool_hash: full_key.clone(),
                last_tool_name: tool_name.to_string(),
                consecutive_count: 1,
                last_updated: now,
                history: vec![ToolCallRecord {
                    signature: ToolCallSignature {
                        name: tool_name.to_string(),
                        payload_hash: sig_hash.clone(),
                        raw_arguments: raw_args.to_string(),
                    },
                    timestamp: now,
                }],
            };
            d.sessions.insert(session_key.to_string(), sess);
            return None;
        }

        let mut sess = d.sessions.get(session_key).unwrap().clone();
        sess.last_updated = now;

        if sess.last_tool_hash == full_key {
            sess.consecutive_count += 1;
        } else {
            sess.last_tool_hash = full_key.clone();
            sess.last_tool_name = tool_name.to_string();
            sess.consecutive_count = 1;
        }

        sess.history.push(ToolCallRecord {
            signature: ToolCallSignature {
                name: tool_name.to_string(),
                payload_hash: sig_hash,
                raw_arguments: raw_args.to_string(),
            },
            timestamp: now,
        });

        if sess.consecutive_count >= d.threshold {
            let mut intervention = StalledLoopIntervention {
                tool_name: tool_name.to_string(),
                call_count: sess.consecutive_count,
                message: format!(
                    "stalled tool loop detected: tool {:?} called {} consecutive times with identical arguments",
                    tool_name, sess.consecutive_count
                ),
                intervention: String::new(),
            };
            intervention.intervention = intervention.format_assistant_intervention();
            d.sessions.insert(session_key.to_string(), sess);
            return Some(intervention);
        }

        d.sessions.insert(session_key.to_string(), sess);
        None
    }

    pub fn reset_session(&self, session_key: &str) {
        if session_key.is_empty() {
            return;
        }
        let mut d = self.mu.write().unwrap();
        d.sessions.remove(session_key);
    }

    pub fn get_consecutive_count(&self, session_key: &str) -> i32 {
        let d = self.mu.read().unwrap();
        d.sessions
            .get(session_key)
            .map(|s| s.consecutive_count)
            .unwrap_or(0)
    }
}

/// Normalizes and hashes tool arguments payload.
pub fn hash_tool_arguments(args: &str) -> String {
    let clean = args.trim();
    let mut hasher = sha2::Sha256::new();
    hasher.update(clean.as_bytes());
    let result = hasher.finalize();
    hex::encode(result)
}

/// Scans conversation messages to detect if the tail of the conversation
/// contains N consecutive identical tool calls or results without progress.
/// Works statelessly on a single request payload history.
pub fn inspect_history_turns(
    messages: &[serde_json::Value],
    threshold: usize,
) -> Option<StalledLoopIntervention> {
    let threshold = if threshold == 0 {
        DEFAULT_STALLED_TOOL_LOOP_THRESHOLD as usize
    } else {
        threshold
    };
    if messages.len() < threshold {
        return None;
    }

    let mut extracted_calls: Vec<ToolCallSignature> = Vec::new();

    for msg in messages {
        let role = msg.get("role").and_then(|v| v.as_str()).unwrap_or("");

        if role == "user" {
            // In Claude format, tool_result blocks are sent inside a user
            // message. Only an actual human text turn resets the loop counter.
            let is_only_tool_result = if let Some(content) = msg.get("content") {
                if let Some(blocks) = content.as_array() {
                    if !blocks.is_empty() {
                        let mut has_human_text = false;
                        for block in blocks {
                            if let Some(bm) = block.as_object() {
                                let typ = bm.get("type").and_then(|v| v.as_str());
                                if typ == Some("text") {
                                    if let Some(txt) = bm.get("text").and_then(|v| v.as_str()) {
                                        if !txt.trim().is_empty() {
                                            has_human_text = true;
                                            break;
                                        }
                                    }
                                    // text is nil or non-string -> not a human turn
                                }
                            }
                        }
                        !has_human_text
                    } else {
                        false
                    }
                } else {
                    false
                }
            } else {
                false
            };

            if !is_only_tool_result {
                // A real human user turn resets consecutive tool loop state.
                extracted_calls.clear();
            }
            continue;
        }

        if role == "assistant" {
            // Check tool_calls (OpenAI format).
            if let Some(tool_calls) = msg.get("tool_calls").and_then(|v| v.as_array()) {
                for tc in tool_calls {
                    if let Some(tc_map) = tc.as_object() {
                        let name = tc_map
                            .get("function")
                            .and_then(|f| f.as_object())
                            .and_then(|f| f.get("name").and_then(|v| v.as_str()))
                            .or_else(|| tc_map.get("name").and_then(|v| v.as_str()))
                            .unwrap_or("");
                        if name.is_empty() {
                            continue;
                        }
                        let args = tc_map
                            .get("function")
                            .and_then(|f| f.as_object())
                            .and_then(|f| f.get("arguments").and_then(|v| v.as_str()))
                            .or_else(|| tc_map.get("arguments").and_then(|v| v.as_str()))
                            .unwrap_or("");
                        extracted_calls.push(ToolCallSignature {
                            name: name.to_string(),
                            payload_hash: hash_tool_arguments(args),
                            raw_arguments: args.to_string(),
                        });
                    }
                }
            }

            // Check content blocks for tool_use (Claude format).
            if let Some(content) = msg.get("content").and_then(|v| v.as_array()) {
                for block in content {
                    if let Some(bm) = block.as_object() {
                        if bm.get("type").and_then(|v| v.as_str()) == Some("tool_use") {
                            let name = bm.get("name").and_then(|v| v.as_str()).unwrap_or("");
                            if name.is_empty() {
                                continue;
                            }
                            let args_str = match bm.get("input") {
                                Some(serde_json::Value::String(s)) => s.clone(),
                                Some(v) => {
                                    serde_json::to_string(v).unwrap_or_else(|_| v.to_string())
                                }
                                None => String::new(),
                            };
                            extracted_calls.push(ToolCallSignature {
                                name: name.to_string(),
                                payload_hash: hash_tool_arguments(&args_str),
                                raw_arguments: args_str,
                            });
                        }
                    }
                }
            }
        }
    }

    if extracted_calls.len() < threshold {
        return None;
    }

    // Examine tail of extractedCalls for identical consecutive calls.
    let n = extracted_calls.len();
    let last = &extracted_calls[n - 1];
    let mut consecutive = 1usize;

    for i in (0..n - 1).rev() {
        let cur = &extracted_calls[i];
        if cur.name == last.name && cur.payload_hash == last.payload_hash {
            consecutive += 1;
            if consecutive >= threshold {
                let mut intervention = StalledLoopIntervention {
                    tool_name: last.name.clone(),
                    call_count: consecutive as i32,
                    message: format!(
                        "stalled tool loop detected: tool {:?} called {} consecutive times with identical arguments",
                        last.name, consecutive
                    ),
                    intervention: String::new(),
                };
                intervention.intervention = intervention.format_assistant_intervention();
                return Some(intervention);
            }
        } else {
            break;
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn test_stalled_tool_loop_detector_consecutive_identical_calls() {
        let d = StalledToolLoopDetector::new(StalledToolLoopOptions {
            threshold: 3,
            ttl: Duration::from_secs(15 * 60),
        });
        let session_id = "sess-123";

        let res1 = d.record_tool_call(session_id, "bash", r#"{"command":"cat file.txt"}"#);
        assert!(
            res1.is_none(),
            "expected nil intervention on call 1, got {:?}",
            res1
        );
        assert_eq!(d.get_consecutive_count(session_id), 1, "expected count 1");

        let res2 = d.record_tool_call(session_id, "bash", r#"{"command":"cat file.txt"}"#);
        assert!(
            res2.is_none(),
            "expected nil intervention on call 2, got {:?}",
            res2
        );
        assert_eq!(d.get_consecutive_count(session_id), 2, "expected count 2");

        let res3 = d.record_tool_call(session_id, "bash", r#"{"command":"cat file.txt"}"#);
        assert!(res3.is_some(), "expected intervention on call 3, got nil");
        let res3 = res3.unwrap();
        assert_eq!(
            res3.tool_name, "bash",
            "expected tool_name 'bash', got {}",
            res3.tool_name
        );
        assert_eq!(
            res3.call_count, 3,
            "expected call_count 3, got {}",
            res3.call_count
        );
        assert!(
            !res3.intervention.is_empty(),
            "expected non-empty intervention message"
        );
    }

    #[test]
    fn test_stalled_tool_loop_detector_reset_on_different_tool_or_args() {
        let d = StalledToolLoopDetector::new(StalledToolLoopOptions {
            threshold: 3,
            ttl: Duration::from_secs(15 * 60),
        });
        let session_id = "sess-456";

        d.record_tool_call(session_id, "bash", r#"{"command":"ls"}"#);
        d.record_tool_call(session_id, "bash", r#"{"command":"ls"}"#);
        assert_eq!(d.get_consecutive_count(session_id), 2, "expected count 2");

        let res3 = d.record_tool_call(session_id, "bash", r#"{"command":"ls -la"}"#);
        assert!(
            res3.is_none(),
            "expected nil intervention on different args, got {:?}",
            res3
        );
        assert_eq!(d.get_consecutive_count(session_id), 1, "expected count 1");

        let res4 = d.record_tool_call(session_id, "read_file", r#"{"path":"main.go"}"#);
        assert!(
            res4.is_none(),
            "expected nil intervention on different tool, got {:?}",
            res4
        );
        assert_eq!(d.get_consecutive_count(session_id), 1, "expected count 1");
    }

    #[test]
    fn test_stalled_tool_loop_detector_reset_session() {
        let d = StalledToolLoopDetector::new(StalledToolLoopOptions {
            threshold: 3,
            ttl: Duration::from_secs(15 * 60),
        });
        let session_id = "sess-reset";

        d.record_tool_call(session_id, "bash", r#"{"cmd":"pwd"}"#);
        d.record_tool_call(session_id, "bash", r#"{"cmd":"pwd"}"#);
        assert_eq!(d.get_consecutive_count(session_id), 2, "expected count 2");

        d.reset_session(session_id);
        assert_eq!(
            d.get_consecutive_count(session_id),
            0,
            "expected count 0 after reset"
        );

        d.record_tool_call(session_id, "bash", r#"{"cmd":"pwd"}"#);
        assert_eq!(
            d.get_consecutive_count(session_id),
            1,
            "expected count 1 after fresh call"
        );
    }

    #[test]
    fn test_stalled_tool_loop_detector_ttl_expiry() {
        let d = StalledToolLoopDetector::new(StalledToolLoopOptions {
            threshold: 3,
            ttl: Duration::from_millis(50),
        });
        let session_id = "sess-ttl";

        d.record_tool_call(session_id, "bash", r#"{"cmd":"pwd"}"#);
        d.record_tool_call(session_id, "bash", r#"{"cmd":"pwd"}"#);
        assert_eq!(d.get_consecutive_count(session_id), 2, "expected count 2");

        thread::sleep(Duration::from_millis(70));

        let res = d.record_tool_call(session_id, "bash", r#"{"cmd":"pwd"}"#);
        assert!(
            res.is_none(),
            "expected nil intervention after TTL expiry, got {:?}",
            res
        );
        assert_eq!(
            d.get_consecutive_count(session_id),
            1,
            "expected count 1 after TTL expiry"
        );
    }

    #[test]
    fn test_inspect_history_turns_openai_tool_calls() {
        // detects 3 consecutive identical assistant tool calls
        {
            let messages = serde_json::from_str::<Vec<serde_json::Value>>(
                r#"[
                    {"role": "user", "content": "run tests"},
                    {"role": "assistant", "tool_calls": [{"function": {"name": "bash", "arguments": "{\"command\":\"go test ./...\"}"}}]},
                    {"role": "tool", "content": "FAIL"},
                    {"role": "assistant", "tool_calls": [{"function": {"name": "bash", "arguments": "{\"command\":\"go test ./...\"}"}}]},
                    {"role": "tool", "content": "FAIL"},
                    {"role": "assistant", "tool_calls": [{"function": {"name": "bash", "arguments": "{\"command\":\"go test ./...\"}"}}]}
                ]"#,
            )
            .unwrap();

            let res = inspect_history_turns(&messages, 3);
            assert!(res.is_some(), "expected loop detection, got nil");
            let res = res.unwrap();
            assert_eq!(
                res.tool_name, "bash",
                "expected 'bash', got {}",
                res.tool_name
            );
            assert_eq!(
                res.call_count, 3,
                "expected 3 calls, got {}",
                res.call_count
            );
        }

        // user message in between resets count
        {
            let messages = serde_json::from_str::<Vec<serde_json::Value>>(
                r#"[
                    {"role": "assistant", "tool_calls": [{"function": {"name": "bash", "arguments": "{\"command\":\"ls\"}"}}]},
                    {"role": "tool", "content": "a.txt"},
                    {"role": "assistant", "tool_calls": [{"function": {"name": "bash", "arguments": "{\"command\":\"ls\"}"}}]},
                    {"role": "user", "content": "please continue"},
                    {"role": "assistant", "tool_calls": [{"function": {"name": "bash", "arguments": "{\"command\":\"ls\"}"}}]}
                ]"#,
            )
            .unwrap();

            let res = inspect_history_turns(&messages, 3);
            assert!(
                res.is_none(),
                "expected nil intervention when user intervening turn, got {:?}",
                res
            );
        }

        // different tool arguments do not trigger loop
        {
            let messages = serde_json::from_str::<Vec<serde_json::Value>>(
                r#"[
                    {"role": "assistant", "tool_calls": [{"function": {"name": "bash", "arguments": "{\"command\":\"ls\"}"}}]},
                    {"role": "tool", "content": "a.txt"},
                    {"role": "assistant", "tool_calls": [{"function": {"name": "bash", "arguments": "{\"command\":\"cat a.txt\"}"}}]},
                    {"role": "tool", "content": "hello"},
                    {"role": "assistant", "tool_calls": [{"function": {"name": "bash", "arguments": "{\"command\":\"rm a.txt\"}"}}]}
                ]"#,
            )
            .unwrap();

            let res = inspect_history_turns(&messages, 3);
            assert!(
                res.is_none(),
                "expected nil intervention on different args, got {:?}",
                res
            );
        }
    }

    #[test]
    fn test_inspect_history_turns_claude_tool_use() {
        let messages = serde_json::from_str::<Vec<serde_json::Value>>(
            r#"[
                {"role": "assistant", "content": [{"type": "tool_use", "id": "tool_1", "name": "view_file", "input": "{\"path\":\"config.json\"}"}]},
                {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "tool_1", "content": "not found"}]},
                {"role": "assistant", "content": [{"type": "tool_use", "id": "tool_2", "name": "view_file", "input": "{\"path\":\"config.json\"}"}]},
                {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "tool_2", "content": "not found"}]},
                {"role": "assistant", "content": [{"type": "tool_use", "id": "tool_3", "name": "view_file", "input": "{\"path\":\"config.json\"}"}]}
            ]"#,
        )
        .unwrap();

        let res = inspect_history_turns(&messages, 3);
        assert!(
            res.is_some(),
            "expected loop detection for Claude tool_use, got nil"
        );
        let res = res.unwrap();
        assert_eq!(
            res.tool_name, "view_file",
            "expected 'view_file', got {}",
            res.tool_name
        );
        assert_eq!(
            res.call_count, 3,
            "expected call count 3, got {}",
            res.call_count
        );
    }

    #[test]
    fn test_inspect_history_turns_non_string_text_block_no_panic() {
        let messages = serde_json::from_str::<Vec<serde_json::Value>>(
            r#"[
                {"role": "assistant", "content": [{"type": "tool_use", "id": "tool_1", "name": "view_file", "input": "{\"path\":\"config.json\"}"}]},
                {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "tool_1", "content": "not found"}, {"type": "text", "text": null}]},
                {"role": "assistant", "content": [{"type": "tool_use", "id": "tool_2", "name": "view_file", "input": "{\"path\":\"config.json\"}"}]},
                {"role": "user", "content": [{"type": "text", "text": 42}]},
                {"role": "assistant", "content": [{"type": "tool_use", "id": "tool_3", "name": "view_file", "input": "{\"path\":\"config.json\"}"}]}
            ]"#,
        )
        .unwrap();

        let res = inspect_history_turns(&messages, 3);
        assert!(res.is_some(), "expected loop detection, got nil");
        let res = res.unwrap();
        assert_eq!(
            res.tool_name, "view_file",
            "expected 'view_file', got {}",
            res.tool_name
        );
        assert_eq!(
            res.call_count, 3,
            "expected call count 3, got {}",
            res.call_count
        );
    }
}
