//! The Rust port of `internal/proxy/executor/custom_json.go`.
//! ForwardCustomJSON serves a custom JSON node.

use crate::executor::{Request, ResponseWriter};

/// ForwardCustomJSON serves a custom JSON node. The endpoint answers one JSON
/// document, so the reply is lifted out of it and re-presented as an OpenAI
/// Chat Completion.
pub fn forward_custom_json(w: &mut dyn ResponseWriter, req: &Request) -> Result<(), String> {
    let _ = (w, req);
    Err("ForwardCustomJSON not yet implemented".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_forward_custom_json_signature() {
        let _ = forward_custom_json as fn(&mut dyn ResponseWriter, &Request) -> Result<(), String>;
    }
}
