//! The Rust port of `internal/proxy/executor/init.go`.
//! RegisterAll registers all built-in executors.

use crate::executor::{Executor, register};
use crate::openai::forward_openai;

/// RegisterAll registers all built-in executors.
///
/// OpenAI-compatible providers (simple passthrough) are registered here with
/// `forward_openai`. Providers with custom logic (claude, codex, opencode,
/// bedrock, vertex, etc.) are registered via `proxy-executor::register_all_custom()`.
pub fn register_all() {
    // OpenAI-compatible providers — simple passthrough to forward_openai
    register("openai", forward_openai as Executor);
    register("anthropic", forward_openai as Executor);
    register("deepseek", forward_openai as Executor);
    register("groq", forward_openai as Executor);
    register("openrouter", forward_openai as Executor);
    register("cerebras", forward_openai as Executor);
    register("together", forward_openai as Executor);
    register("mistral", forward_openai as Executor);
    register("perplexity", forward_openai as Executor);
    register("xai", forward_openai as Executor);
    register("cohere", forward_openai as Executor);
    register("ollama", forward_openai as Executor);
    register("siliconflow", forward_openai as Executor);
    register("cloudflare-ai", forward_openai as Executor);
    register("blackbox", forward_openai as Executor);
    register("featherless", forward_openai as Executor);
    register("hyperbolic", forward_openai as Executor);
    register("kilocode", forward_openai as Executor);
    register("nanobanana", forward_openai as Executor);
    register("opencode-go", forward_openai as Executor);
    register("opencode-zen", forward_openai as Executor);
    register("vercel-ai-gateway", forward_openai as Executor);
    register("volcengine-ark", forward_openai as Executor);
    register("xiaomi-mimo", forward_openai as Executor);
    register("xiaomi-tokenplan", forward_openai as Executor);
    register("chutes", forward_openai as Executor);
    register("cline", forward_openai as Executor);
    register("alicode", forward_openai as Executor);
    register("alicode-intl", forward_openai as Executor);
    register("byteplus", forward_openai as Executor);
    register("codebuddy-cn", forward_openai as Executor);
    register("codebuddy-intl", forward_openai as Executor);
    register("gitlab", forward_openai as Executor);
    register("glm-cn", forward_openai as Executor);
    register("glm", forward_openai as Executor);
    register("zcode", forward_openai as Executor);
    register("nebius", forward_openai as Executor);
    register("minimax", forward_openai as Executor);
    register("kimi", forward_openai as Executor);
    register("clinepass", forward_openai as Executor);
    register("ollama-local", forward_openai as Executor);
    register("minimax-cn", forward_openai as Executor);
    register("muse", forward_openai as Executor);
    register("kimi-coding", forward_openai as Executor);
    register("perplexity-agent", forward_openai as Executor);
    register("grok-cli", forward_openai as Executor);
    register("iflow", forward_openai as Executor);
    register("kimchi", forward_openai as Executor);
    register("kiro", forward_openai as Executor);
    register("azure", forward_openai as Executor);
    register("commandcode", forward_openai as Executor);
    register("commandcode-goat", forward_openai as Executor);
    register("qoder-cn", forward_openai as Executor);
    register("alims-intl", forward_openai as Executor);
    register("api-airforce", forward_openai as Executor);
    register("baidu", forward_openai as Executor);
    register("bazaarlink", forward_openai as Executor);
    register("bluesminds", forward_openai as Executor);
    register("devin-cli", forward_openai as Executor);
    register("kilo-gateway", forward_openai as Executor);
    register("llm7", forward_openai as Executor);
    register("morph", forward_openai as Executor);
    register("poolside", forward_openai as Executor);
    register("sambanova", forward_openai as Executor);
    register("tencent", forward_openai as Executor);
    register("tokenrouter", forward_openai as Executor);
    register("dahl", forward_openai as Executor);
    register("atria", forward_openai as Executor);
    register("agnes", forward_openai as Executor);
    register("sumopod", forward_openai as Executor);
    register("tokenharbor", forward_openai as Executor);
    register("bai", forward_openai as Executor);
    register("vercel-ai-gateway", forward_openai as Executor);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_register_all() {
        register_all();
        // Verify that openai executor is registered
        assert!(crate::executor::get("openai").is_some());
        // Verify a few OpenAI-compatible providers are registered
        assert!(crate::executor::get("anthropic").is_some());
        assert!(crate::executor::get("groq").is_some());
        assert!(crate::executor::get("deepseek").is_some());
        assert!(crate::executor::get("mistral").is_some());
    }
}
