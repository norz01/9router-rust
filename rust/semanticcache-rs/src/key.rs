//! The Rust port of `internal/semanticcache/key.go`.
//! Cache-key hashing for semantic cache entries.

use crate::types::{OpenAIContent, OpenAIContentBlock, OpenAIRequest};
use fastjson_rs::marshal;
use sha2::{Digest, Sha256};

/// BuildCacheKey generates a deterministic, collision-resistant cache key
/// incorporating tenant/session isolation, model, prompt text, tools, and temperature.
pub fn build_cache_key(session_id: &str, req: &OpenAIRequest) -> String {
    if req.messages.is_empty() {
        return String::new();
    }

    let mut h = Sha256::new();

    // Tenant / session isolation
    if !session_id.is_empty() {
        h.update(b"session:");
        h.update(session_id.as_bytes());
        h.update(b"\n");
    }

    // Model
    h.update(b"model:");
    h.update(req.model.as_bytes());
    h.update(b"\n");

    // Messages
    for m in &req.messages {
        h.update(m.role.as_bytes());
        h.update(b":");
        match &m.content {
            OpenAIContent::String(v) => {
                h.update(v.as_bytes());
            }
            OpenAIContent::Blocks(blocks) => {
                for block in blocks {
                    write_content_block(
                        &mut h,
                        block.r#type.as_deref().unwrap_or(""),
                        block.text.as_deref().unwrap_or(""),
                        &image_url_of(block),
                        &file_data_of(block),
                    );
                }
            }
            OpenAIContent::Any(el) => {
                for el_value in el {
                    if let serde_json::Value::Object(bm) = el_value {
                        let block_type = bm.get("type").and_then(|v| v.as_str()).unwrap_or("");
                        let text = bm.get("text").and_then(|v| v.as_str()).unwrap_or("");
                        let image_url = nested_string(bm, "image_url", "url");
                        let file_data = nested_string(bm, "file", "file_data");
                        write_content_block(&mut h, block_type, text, &image_url, &file_data);
                    }
                }
            }
        }
        h.update(b"\n");
    }

    // Tools
    if let Some(tools) = &req.tools
        && let Ok(tb) = marshal(tools)
    {
        h.update(b"tools:");
        h.update(&tb);
        h.update(b"\n");
    }
    if let Some(tool_choice) = &req.tool_choice
        && let Ok(tcb) = marshal(tool_choice)
    {
        h.update(b"tool_choice:");
        h.update(&tcb);
        h.update(b"\n");
    }

    // Temperature
    if let Some(temp) = req.temperature {
        h.update(format!("temp:{:.4}\n", temp).as_bytes());
    }

    // Parameters that shape the completion
    write_int_param(&mut h, "max_tokens", req.max_tokens);
    write_int_param(&mut h, "max_completion_tokens", req.max_completion_tokens);
    if let Some(ptc) = req.parallel_tool_calls {
        h.update(format!("parallel_tool_calls:{}\n", ptc).as_bytes());
    }
    if let Some(ref effort) = req.reasoning_effort {
        h.update(b"reasoning_effort:");
        h.update(effort.as_bytes());
        h.update(b"\n");
    }

    let result = h.finalize();
    hex::encode(result)
}

/// writeIntParam folds an optional integer request parameter into the hash. An
/// absent parameter is not written at all, so a request that omits the field
/// keeps a different key from one that pins it to the same number.
fn write_int_param(h: &mut Sha256, label: &str, v: Option<i32>) {
    if let Some(v) = v {
        h.update(label.as_bytes());
        h.update(b":");
        h.update(format!("{}\n", v).as_bytes());
    }
}

/// writeContentBlock folds one content block into the cache-key hash. Every
/// payload the block carries reaches the hash under a type-tagged label, so an
/// image or file block is as discriminating as its text — hashing text alone
/// makes two multimodal requests that differ only in their image bytes collide.
fn write_content_block(
    h: &mut Sha256,
    block_type: &str,
    text: &str,
    image_url: &str,
    file_data: &str,
) {
    h.update(b"block:");
    h.update(block_type.as_bytes());
    h.update(b":");
    match block_type {
        "text" | "" => {
            h.update(text.as_bytes());
        }
        _ => {
            h.update(text.as_bytes());
            h.update(b"|img=");
            h.update(image_url.as_bytes());
            h.update(b"|file=");
            h.update(file_data.as_bytes());
        }
    }
    h.update(b"\n");
}

/// imageURLOf returns the inline image URL carried by a typed content block, or
/// "" when it carries none.
fn image_url_of(block: &OpenAIContentBlock) -> String {
    block
        .image_url
        .as_ref()
        .map(|iu| iu.url.clone())
        .unwrap_or_default()
}

/// fileDataOf returns the inline file payload carried by a typed content block,
/// or "" when it carries none.
fn file_data_of(block: &OpenAIContentBlock) -> String {
    block
        .file
        .as_ref()
        .map(|f| f.file_data.clone())
        .unwrap_or_default()
}

/// nestedString reads obj[key][subkey] as a string, returning "" when either
/// level is absent or not a string.
fn nested_string(
    obj: &serde_json::Map<String, serde_json::Value>,
    key: &str,
    subkey: &str,
) -> String {
    obj.get(key)
        .and_then(|v| v.as_object())
        .and_then(|inner| inner.get(subkey))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

/// ExtractPromptText extracts a normalized text representation of the prompt.
pub fn extract_prompt_text(req: &OpenAIRequest) -> String {
    let mut b = String::new();
    for m in &req.messages {
        b.push_str(&m.role);
        b.push(':');
        match &m.content {
            OpenAIContent::String(v) => {
                b.push_str(v);
            }
            OpenAIContent::Blocks(blocks) => {
                for block in blocks {
                    if block.r#type.as_deref() == Some("text")
                        && let Some(t) = &block.text
                    {
                        b.push_str(t);
                    }
                }
            }
            OpenAIContent::Any(el) => {
                for el_value in el {
                    if let serde_json::Value::Object(bm) = el_value
                        && bm.get("type").and_then(|v| v.as_str()) == Some("text")
                        && let Some(t) = bm.get("text").and_then(|v| v.as_str())
                    {
                        b.push_str(t);
                    }
                }
            }
        }
        b.push('\n');
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{OpenAIContent, OpenAIContentBlock, OpenAIMessage, OpenAIRequest};

    fn image_only_request(url: &str) -> OpenAIRequest {
        OpenAIRequest {
            model: "gpt-4o".to_string(),
            messages: vec![OpenAIMessage {
                role: "user".to_string(),
                content: OpenAIContent::Blocks(vec![OpenAIContentBlock {
                    r#type: Some("image_url".to_string()),
                    text: None,
                    image_url: Some(crate::types::OpenAIImageUrl {
                        url: url.to_string(),
                    }),
                    file: None,
                }]),
            }],
            tools: None,
            tool_choice: None,
            temperature: None,
            max_tokens: None,
            max_completion_tokens: None,
            parallel_tool_calls: None,
            reasoning_effort: None,
            stream: None,
        }
    }

    // Two multimodal requests that differ only in their image bytes must not share
    // a cache key.
    #[test]
    fn test_build_cache_key_separates_non_text_content() {
        let a = build_cache_key("", &image_only_request("data:image/png;base64,AAAAAAAA"));
        let b = build_cache_key("", &image_only_request("data:image/png;base64,BBBBBBBB"));

        assert_ne!(a, b, "different image payloads produced the same cache key");
        assert_eq!(
            a,
            build_cache_key("", &image_only_request("data:image/png;base64,AAAAAAAA")),
            "cache key is not deterministic for identical input"
        );
    }

    #[test]
    fn test_build_cache_key_separates_file_payloads() {
        let with_file = |data: &str| OpenAIRequest {
            model: "gpt-4o".to_string(),
            messages: vec![OpenAIMessage {
                role: "user".to_string(),
                content: OpenAIContent::Blocks(vec![OpenAIContentBlock {
                    r#type: Some("file".to_string()),
                    text: None,
                    image_url: None,
                    file: Some(crate::types::OpenAIFile {
                        file_data: data.to_string(),
                    }),
                }]),
            }],
            tools: None,
            tool_choice: None,
            temperature: None,
            max_tokens: None,
            max_completion_tokens: None,
            parallel_tool_calls: None,
            reasoning_effort: None,
            stream: None,
        };

        assert_ne!(
            build_cache_key("", &with_file("AAA")),
            build_cache_key("", &with_file("BBB")),
            "different file payloads produced the same cache key"
        );
    }

    #[test]
    fn test_build_cache_key_separates_response_shaping_parameters() {
        let base = || OpenAIRequest {
            model: "gpt-4o".to_string(),
            messages: vec![OpenAIMessage {
                role: "user".to_string(),
                content: OpenAIContent::String("hello".to_string()),
            }],
            tools: None,
            tool_choice: None,
            temperature: None,
            max_tokens: None,
            max_completion_tokens: None,
            parallel_tool_calls: None,
            reasoning_effort: None,
            stream: None,
        };
        let with_int = |v: i32| {
            let mut r = base();
            r.max_tokens = Some(v);
            r
        };

        let cases = [
            ("max_tokens differs", with_int(16), with_int(4096)),
            ("max_tokens set versus omitted", with_int(16), base()),
        ];

        for (name, a, b) in cases {
            assert_ne!(
                build_cache_key("", &a),
                build_cache_key("", &b),
                "{} : requests that produce different completions share a cache key",
                name
            );
        }

        let max_completion = |v: i32| {
            let mut r = base();
            r.max_completion_tokens = Some(v);
            r
        };
        assert_ne!(
            build_cache_key("", &max_completion(16)),
            build_cache_key("", &max_completion(4096)),
            "max_completion_tokens does not reach the cache key"
        );

        let effort = |e: &str| {
            let mut r = base();
            r.reasoning_effort = Some(e.to_string());
            r
        };
        assert_ne!(
            build_cache_key("", &effort("low")),
            build_cache_key("", &effort("high")),
            "reasoning_effort does not reach the cache key"
        );

        let parallel = |v: bool| {
            let mut r = base();
            r.parallel_tool_calls = Some(v);
            r
        };
        assert_ne!(
            build_cache_key("", &parallel(true)),
            build_cache_key("", &parallel(false)),
            "parallel_tool_calls does not reach the cache key"
        );

        // A request that changes nothing must keep producing the same key
        assert_eq!(
            build_cache_key("", &base()),
            build_cache_key("", &base()),
            "cache key is not stable for identical requests"
        );
    }

    #[test]
    fn test_extract_prompt_text() {
        let req = OpenAIRequest {
            model: "gpt-4o".to_string(),
            messages: vec![
                OpenAIMessage {
                    role: "system".to_string(),
                    content: OpenAIContent::String("You are a helpful assistant.".to_string()),
                },
                OpenAIMessage {
                    role: "user".to_string(),
                    content: OpenAIContent::String("Hello!".to_string()),
                },
            ],
            tools: None,
            tool_choice: None,
            temperature: None,
            max_tokens: None,
            max_completion_tokens: None,
            parallel_tool_calls: None,
            reasoning_effort: None,
            stream: None,
        };
        let text = extract_prompt_text(&req);
        assert_eq!(text, "system:You are a helpful assistant.\nuser:Hello!\n");
    }
}
