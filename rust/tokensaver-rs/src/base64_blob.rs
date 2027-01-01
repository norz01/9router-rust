//! Base64 blob collapsing.
//! Port of `internal/tokensaver/base64_blob.go`.

const min_base64_run: usize = 512;

fn re_data_url_base64() -> regex::Regex {
    regex::Regex::new(&format!(
        r"data:([a-zA-Z0-9.+-]+);base64,([A-Za-z0-9+/]{{{},}}={{0,2}})",
        min_base64_run
    ))
    .unwrap()
}

fn re_base64_run() -> regex::Regex {
    regex::Regex::new(&format!(r"[A-Za-z0-9+/]{{{},}}={{0,2}}", min_base64_run)).unwrap()
}

/// collapseBase64Blobs replaces base64 runs with elision markers.
pub fn collapse_base64_blobs(s: &str) -> Option<String> {
    if !re_base64_run().is_match(s) {
        return None;
    }
    let mut out = re_data_url_base64()
        .replace_all(s, |caps: &regex::Captures| {
            let sub = caps.get(2).map_or("", |m| m.as_str());
            format!(
                "data:{};base64,… ({} base64 chars elided)",
                &caps[1],
                sub.len()
            )
        })
        .to_string();
    let before = out.len();
    out = re_base64_run()
        .replace_all(&out, |caps: &regex::Captures| {
            let m = caps.get(0).unwrap();
            format!("… ({} base64 chars elided)", m.as_str().len())
        })
        .to_string();
    if out.len() >= before {
        return None;
    }
    Some(out)
}
