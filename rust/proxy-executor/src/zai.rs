//! The Rust port of `internal/proxy/executor/zai.go`.
//! ForwardZai forwards to Z.ai (z.ai / bigmodel.cn) without touching the
//! body: the unified thinking pass (internal/thinking, applied at the chat
//! dispatch choke point) already rewrote the client's thinking request into
//! the zai dialect before the body reached this executor. Keeping the
//! registration for the glm/glm-cn lanes so those providers keep their exact
//! transport path.

use crate::{Request, ResponseWriter, forward_openai};

/// ForwardZai forwards to Z.ai (z.ai / bigmodel.cn) without touching the
/// body: the unified thinking pass (internal/thinking, applied at the chat
/// dispatch choke point) already rewrote the client's thinking request into
/// the zai dialect before the body reached this executor. Keeping the
/// registration for the glm/glm-cn lanes so those providers keep their exact
/// transport path.
pub fn forward_zai(w: &mut dyn ResponseWriter, req: &Request) -> Result<(), String> {
    forward_openai(w, req)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_forward_zai_delegates_to_forward_openai() {
        // forward_zai simply delegates to forward_openai; the test verifies
        // it exists and is callable. The actual forwarding behavior is
        // tested via forward_openai tests in proxy-executor-core.
        let _ = forward_zai as fn(&mut dyn ResponseWriter, &Request) -> Result<(), String>;
    }
}
