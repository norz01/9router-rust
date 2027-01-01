//! Coverage table compression.
//! Port of `internal/tokensaver/test_coverage.go`.

use crate::config::RTKConfig;

const DEFAULT_COVERAGE_THRESHOLD: i32 = 90;
const MIN_COVERAGE_ROWS: usize = 30;

crate::lazy_re! {
    re_pytest_cov_header: &str = r"^\s*Name\s+Stmts\s+Miss\s+Cover\b",
    re_jest_cov_header: &str = r"^\s*File\s*\|.*% Stmts",
    re_pct_cell: &str = r"^(\d{1,3}(?:\.\d+)?)%$",
    re_jest_sep: &str = r"^[\s|:-]+$"
}

#[derive(Clone, Debug)]
struct CoverageRow {
    idx: usize,
    pct: f64,
}

/// command_gated_filter for the test-coverage filter (rtk stage gating).
pub fn command_gated_filter(_id: &str, _command: &str, _cfg: &RTKConfig) -> bool {
    true
}

/// compressCoverageTables collapses runs of covered rows in coverage tables.
pub fn compress_coverage_tables(s: &str, _threshold: i32) -> (String, bool) {
    let threshold = DEFAULT_COVERAGE_THRESHOLD;
    let lines: Vec<&str> = s.split('\n').collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut changed = false;
    let mut i = 0;
    while i < lines.len() {
        let mut dialect = 0usize; // 1 = pytest-cov, 2 = istanbul
        if re_pytest_cov_header().is_match(lines[i]) {
            dialect = 1;
        } else if re_jest_cov_header().is_match(lines[i]) {
            dialect = 2;
        }
        if dialect == 0 {
            out.push(lines[i].to_string());
            i += 1;
            continue;
        }
        let mut j = i + 1;
        if j < lines.len() && re_jest_sep().is_match(lines[j]) {
            j += 1;
        }
        let row_start = j;
        let mut rows: Vec<CoverageRow> = Vec::with_capacity(64);
        while j < lines.len() {
            match coverage_row_idx(dialect, &lines, j) {
                Some(pct) => {
                    rows.push(CoverageRow { idx: j, pct });
                }
                None => break,
            }
            j += 1;
        }
        out.push(lines[i].to_string());
        for k in &lines[(i + 1)..row_start] {
            out.push(k.to_string());
        }
        if rows.len() < MIN_COVERAGE_ROWS {
            for k in &lines[row_start..j] {
                out.push(k.to_string());
            }
            i = j;
            continue;
        }
        let mut ri = 0;
        let mut k = row_start;
        while k < j {
            if ri < rows.len() && rows[ri].idx == k {
                out.push(lines[k].to_string());
                if rows[ri].pct >= threshold as f64 {
                    let mut e = ri;
                    while e + 1 < rows.len() && rows[e + 1].pct >= threshold as f64 {
                        e += 1;
                    }
                    out.push(format!(
                        "... ({} files ≥ {}% elided)",
                        e - ri + 1,
                        threshold
                    ));
                    changed = true;
                    k = rows[e].idx + 1;
                    ri = e + 1;
                } else {
                    ri += 1;
                    k += 1;
                }
            } else {
                out.push(lines[k].to_string());
                k += 1;
            }
        }
        i = j;
    }
    if !changed {
        return (s.to_string(), false);
    }
    (out.join("\n"), true)
}

fn coverage_row_idx(dialect: usize, lines: &[&str], j: usize) -> Option<f64> {
    let l = lines[j];
    if dialect == 1 {
        let fields: Vec<&str> = l.split_whitespace().collect();
        if fields.len() < 4 || fields.first() == Some(&"TOTAL") {
            return None;
        }
        for f in &fields {
            if let Some(m) = re_pct_cell().captures(f) {
                if let Ok(pct) = m.get(1).map_or("", |m| m.as_str()).parse::<f64>() {
                    return Some(pct);
                }
            }
        }
        return None;
    }
    // istanbul
    let trimmed = l.trim();
    if trimmed.is_empty() || re_jest_sep().is_match(l) || !l.contains('|') {
        return None;
    }
    let cells: Vec<&str> = l.split('|').collect();
    if cells.len() < 5 {
        return None;
    }
    if cells[0].trim_start().starts_with("All files") {
        return Some(-1.0);
    }
    let cell1 = cells[1].trim().trim_end_matches('%');
    if let Ok(pct) = cell1.parse::<f64>() {
        return Some(pct);
    }
    None
}
