//! Hexdump row compression.
//! Port of `internal/tokensaver/hexdump.go`.

const HEXDUMP_MIN_RUN: usize = 10;
const HEXDUMP_EDGE_LINES: usize = 4;

crate::lazy_re! {
    re_hexdump_row: &str = r"^([0-9a-fA-F]{4,16}):?[ \t]+(\S.*)$",
}

/// command_gated_filter for the hexdump filter (used by rtk stage gating).
pub fn command_gated_filter(_id: &str, _command: &str, _cfg: &crate::config::RTKConfig) -> bool {
    // Hexdump filter is gated by command in Go; kept simple here.
    true
}

/// collapseHexdumpRows collapses runs of identical-payload hexdump rows.
pub fn collapse_hexdump_rows(s: &str) -> (String, bool) {
    let lines: Vec<&str> = s.split('\n').collect();
    let n = lines.len();
    if n < HEXDUMP_MIN_RUN {
        return (s.to_string(), false);
    }
    let exempt = |k: usize| k < HEXDUMP_EDGE_LINES || k >= n - HEXDUMP_EDGE_LINES;
    let mut out: Vec<String> = Vec::with_capacity(n);
    let mut changed = false;
    let mut i = 0;
    while i < n {
        let m = match re_hexdump_row().captures(lines[i]) {
            Some(m) => m,
            None => {
                out.push(lines[i].to_string());
                i += 1;
                continue;
            }
        };
        if exempt(i) {
            out.push(lines[i].to_string());
            i += 1;
            continue;
        }
        let key = m.get(2).map_or("", |m| m.as_str());
        let mut j = i + 1;
        while j < n {
            if exempt(j) {
                break;
            }
            let m2 = match re_hexdump_row().captures(lines[j]) {
                Some(m) => m,
                None => break,
            };
            if m2.get(2).map_or("", |m| m.as_str()) != key {
                break;
            }
            j += 1;
        }
        out.push(lines[i].to_string());
        if j - i >= HEXDUMP_MIN_RUN {
            let first_off = m.get(1).map_or("", |m| m.as_str());
            let last_off = offset_of(lines[j - 1]);
            out.push(format!(
                "... (rows 0x{}-0x{} identical to previous)",
                hex_offset(first_off),
                hex_offset(&last_off)
            ));
            changed = true;
            i = j;
        } else {
            for k in &lines[(i + 1)..j] {
                out.push(k.to_string());
            }
            i = j;
        }
    }
    if !changed {
        return (s.to_string(), false);
    }
    (out.join("\n"), true)
}

/// offsetOf returns the offset column of a dump row.
fn offset_of(line: &str) -> String {
    re_hexdump_row()
        .captures(line)
        .and_then(|m| m.get(1).map(|m| m.as_str().to_string()))
        .unwrap_or_default()
}

/// hexOffset normalizes an offset column.
fn hex_offset(tok: &str) -> String {
    let t = tok.trim_start_matches('0');
    if t.is_empty() {
        "0".to_string()
    } else {
        t.to_string()
    }
}
