use std::alloc::{alloc as rust_alloc, dealloc as rust_dealloc, Layout};
use std::fmt::Write as _;
use std::ptr::NonNull;
use std::slice;
use std::sync::Mutex;

const CONTEXT_LINES: usize = 3;
const MAX_JSON_LINES: usize = 500;
const MAX_MYERS_D: usize = 4096;
const MAX_INPUT_BYTES: usize = 4 * 1024 * 1024;
const NONE: usize = usize::MAX;

static RESULT: Mutex<Vec<u8>> = Mutex::new(Vec::new());

// ---------------------------------------------------------------------------
// WASM ABI (zero imports)
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn alloc(len: usize) -> *mut u8 {
    if len == 0 {
        return NonNull::dangling().as_ptr();
    }
    let Ok(layout) = Layout::from_size_align(len, 1) else {
        return std::ptr::null_mut();
    };
    // SAFETY: layout has non-zero size and alignment 1.
    unsafe { rust_alloc(layout) }
}

#[no_mangle]
pub extern "C" fn dealloc(ptr: *mut u8, len: usize) {
    if len == 0 || ptr.is_null() {
        return;
    }
    if let Ok(layout) = Layout::from_size_align(len, 1) {
        // SAFETY: caller passes pointer and length previously returned by `alloc`.
        unsafe { rust_dealloc(ptr, layout) };
    }
}

#[no_mangle]
pub extern "C" fn result_ptr() -> *const u8 {
    let guard = RESULT.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_empty() {
        NonNull::dangling().as_ptr()
    } else {
        guard.as_ptr()
    }
}

#[no_mangle]
pub extern "C" fn result_len() -> usize {
    RESULT.lock().unwrap_or_else(|e| e.into_inner()).len()
}

#[no_mangle]
pub extern "C" fn wasm_run(ptr: *const u8, len: usize, opt_ptr: *const u8, opt_len: usize) {
    let json = match (read_input(ptr, len), read_input(opt_ptr, opt_len)) {
        (Ok(a), Ok(b)) => diff_to_json(a, b),
        (Err((code, msg)), _) | (_, Err((code, msg))) => error_json(code, msg),
    };
    let mut guard = RESULT.lock().unwrap_or_else(|e| e.into_inner());
    *guard = json.into_bytes();
}

fn read_input<'a>(ptr: *const u8, len: usize) -> Result<&'a str, (&'static str, &'static str)> {
    if len == 0 {
        return Ok("");
    }
    if ptr.is_null() {
        return Err(("invalid_pointer", "Null input pointer with non-zero length."));
    }
    if len > MAX_INPUT_BYTES {
        return Err(("input_too_large", "Input exceeds maximum supported size."));
    }
    // SAFETY: host allocated `len` valid bytes via `alloc`.
    let bytes = unsafe { slice::from_raw_parts(ptr, len) };
    std::str::from_utf8(bytes).map_err(|_| ("invalid_utf8", "Input must be valid UTF-8."))
}

// ---------------------------------------------------------------------------
// Core diff types & Myers O(ND) linear-space algorithm
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Eq,
    Del,
    Add,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffRow<'a> {
    pub op: Op,
    pub old_line: Option<usize>,
    pub new_line: Option<usize>,
    pub text: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiffStats {
    pub added: usize,
    pub removed: usize,
    pub unchanged: usize,
    pub hunks: usize,
    pub similarity: u8,
}

#[derive(Debug, Clone)]
pub struct DiffReport<'a> {
    pub title: String,
    pub description: String,
    pub output: String,
    pub notes: Vec<String>,
    pub stats: DiffStats,
    pub rows: Vec<DiffRow<'a>>,
    pub used_fallback: bool,
}

struct MiddleSnake {
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
}

fn split_lines(text: &str) -> Vec<&str> {
    text.lines().collect()
}

/// Linear-space Myers O(ND) divide-and-conquer diff with bounded `MAX_MYERS_D` fallback.
/// Uses O(N + M) worst-case memory (capped at ~65 KB scratch) so WASM never OOMs.
pub fn diff_lines<'a>(old_lines: &[&'a str], new_lines: &[&'a str]) -> (Vec<(Op, &'a str)>, bool) {
    let mut ops = Vec::with_capacity(old_lines.len().max(new_lines.len()));
    let mut vf = Vec::new();
    let mut vb = Vec::new();
    let mut used_fallback = false;
    diff_recursive(
        old_lines,
        new_lines,
        &mut vf,
        &mut vb,
        &mut ops,
        &mut used_fallback,
    );
    canonicalize_ops(&mut ops);
    (ops, used_fallback)
}

fn diff_recursive<'a>(
    a: &[&'a str],
    b: &[&'a str],
    vf: &mut Vec<usize>,
    vb: &mut Vec<usize>,
    out: &mut Vec<(Op, &'a str)>,
    used_fallback: &mut bool,
) {
    // Strip common prefix
    let mut prefix = 0;
    let min_len = a.len().min(b.len());
    while prefix < min_len && a[prefix] == b[prefix] {
        prefix += 1;
    }
    for &line in &a[..prefix] {
        out.push((Op::Eq, line));
    }
    let a = &a[prefix..];
    let b = &b[prefix..];

    // Strip common suffix
    let mut suffix = 0;
    let min_rem = a.len().min(b.len());
    while suffix < min_rem && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix] {
        suffix += 1;
    }
    let a_mid = &a[..a.len() - suffix];
    let b_mid = &b[..b.len() - suffix];

    if a_mid.is_empty() {
        for &line in b_mid {
            out.push((Op::Add, line));
        }
    } else if b_mid.is_empty() {
        for &line in a_mid {
            out.push((Op::Del, line));
        }
    } else if let Some(snake) = find_middle_snake(a_mid, b_mid, vf, vb) {
        diff_recursive(&a_mid[..snake.x0], &b_mid[..snake.y0], vf, vb, out, used_fallback);
        for &line in &a_mid[snake.x0..snake.x1] {
            out.push((Op::Eq, line));
        }
        diff_recursive(&a_mid[snake.x1..], &b_mid[snake.y1..], vf, vb, out, used_fallback);
    } else {
        // Edit distance exceeded MAX_MYERS_D * 2; emit clean replace block without OOMing.
        *used_fallback = true;
        for &line in a_mid {
            out.push((Op::Del, line));
        }
        for &line in b_mid {
            out.push((Op::Add, line));
        }
    }

    for &line in &a[a.len() - suffix..] {
        out.push((Op::Eq, line));
    }
}

fn find_middle_snake(
    a: &[&str],
    b: &[&str],
    vf: &mut Vec<usize>,
    vb: &mut Vec<usize>,
) -> Option<MiddleSnake> {
    let n = a.len();
    let m = b.len();
    debug_assert!(n > 0 && m > 0 && a[0] != b[0] && a[n - 1] != b[m - 1]);

    let max_d = ((n + m + 1) / 2).min(MAX_MYERS_D);
    let buf_len = 2 * max_d + 3;
    let offset = (max_d + 1) as isize;

    if vf.len() < buf_len {
        vf.resize(buf_len, NONE);
        vb.resize(buf_len, NONE);
    }
    vf[..buf_len].fill(NONE);
    vb[..buf_len].fill(NONE);

    let delta = n as isize - m as isize;
    let odd = (delta & 1) != 0;

    // d = 0 (common prefix/suffix already stripped, so both snakes have length 0)
    vf[offset as usize] = 0;
    vb[offset as usize] = 0;

    for d in 1..=(max_d as isize) {
        // Forward step
        let mut k = -d;
        while k <= d {
            let from_down = if k < d {
                let px = vf[(offset + k + 1) as usize];
                if px != NONE && (px as isize - k) <= m as isize {
                    Some(px)
                } else {
                    None
                }
            } else {
                None
            };
            let from_right = if k > -d {
                let px = vf[(offset + k - 1) as usize];
                if px != NONE && px < n {
                    Some(px + 1)
                } else {
                    None
                }
            } else {
                None
            };

            let sx = match (from_down, from_right) {
                (Some(xd), Some(xr)) => xd.max(xr),
                (Some(xd), None) => xd,
                (None, Some(xr)) => xr,
                (None, None) => {
                    vf[(offset + k) as usize] = NONE;
                    k += 2;
                    continue;
                }
            };
            let sy = (sx as isize - k) as usize;
            let (mut x, mut y) = (sx, sy);
            while x < n && y < m && a[x] == b[y] {
                x += 1;
                y += 1;
            }
            vf[(offset + k) as usize] = x;

            if odd {
                let c = delta - k;
                if c >= -(d - 1) && c <= d - 1 {
                    let u = vb[(offset + c) as usize];
                    if u != NONE && x + u >= n {
                        return Some(MiddleSnake {
                            x0: sx,
                            y0: sy,
                            x1: x,
                            y1: y,
                        });
                    }
                }
            }
            k += 2;
        }

        // Reverse step
        let mut c = -d;
        while c <= d {
            let from_down = if c < d {
                let pu = vb[(offset + c + 1) as usize];
                if pu != NONE && (pu as isize - c) <= m as isize {
                    Some(pu)
                } else {
                    None
                }
            } else {
                None
            };
            let from_right = if c > -d {
                let pu = vb[(offset + c - 1) as usize];
                if pu != NONE && pu < n {
                    Some(pu + 1)
                } else {
                    None
                }
            } else {
                None
            };

            let su = match (from_down, from_right) {
                (Some(ud), Some(ur)) => ud.max(ur),
                (Some(ud), None) => ud,
                (None, Some(ur)) => ur,
                (None, None) => {
                    vb[(offset + c) as usize] = NONE;
                    c += 2;
                    continue;
                }
            };
            let sv = (su as isize - c) as usize;
            let (mut u, mut v) = (su, sv);
            while u < n && v < m && a[n - 1 - u] == b[m - 1 - v] {
                u += 1;
                v += 1;
            }
            vb[(offset + c) as usize] = u;

            if !odd {
                let k = delta - c;
                if k >= -d && k <= d {
                    let x_fwd = vf[(offset + k) as usize];
                    if x_fwd != NONE && x_fwd + u >= n {
                        return Some(MiddleSnake {
                            x0: n - u,
                            y0: m - v,
                            x1: n - su,
                            y1: m - sv,
                        });
                    }
                }
            }
            c += 2;
        }
    }

    None
}

/// Ensure deletions always precede insertions inside every contiguous change block.
fn canonicalize_ops(ops: &mut [(Op, &str)]) {
    let mut i = 0;
    while i < ops.len() {
        if ops[i].0 == Op::Eq {
            i += 1;
            continue;
        }
        let start = i;
        while i < ops.len() && ops[i].0 != Op::Eq {
            i += 1;
        }
        ops[start..i].sort_by_key(|(op, _)| match op {
            Op::Del => 0u8,
            Op::Add => 1u8,
            Op::Eq => 2u8,
        });
    }
}

// ---------------------------------------------------------------------------
// Unified diff formatting, hunk grouping & report assembly
// ---------------------------------------------------------------------------

struct HunkRange {
    start: usize,
    end: usize, // inclusive index into rows
}

fn group_hunks(rows: &[DiffRow<'_>]) -> Vec<HunkRange> {
    let mut hunks: Vec<HunkRange> = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        if row.op == Op::Eq {
            continue;
        }
        let start = i.saturating_sub(CONTEXT_LINES);
        let end = (i + CONTEXT_LINES).min(rows.len() - 1);
        if let Some(last) = hunks.last_mut() {
            if start <= last.end + 1 {
                last.end = last.end.max(end);
                continue;
            }
        }
        hunks.push(HunkRange { start, end });
    }
    hunks
}

pub fn compute_diff<'a>(original: &'a str, modified: &'a str) -> DiffReport<'a> {
    let old_lines = split_lines(original);
    let new_lines = split_lines(modified);
    let (ops, used_fallback) = diff_lines(&old_lines, &new_lines);

    let mut rows = Vec::with_capacity(ops.len());
    let mut old_ln = 0usize;
    let mut new_ln = 0usize;
    let mut added = 0usize;
    let mut removed = 0usize;
    let mut unchanged = 0usize;

    for (op, text) in ops {
        match op {
            Op::Eq => {
                old_ln += 1;
                new_ln += 1;
                unchanged += 1;
                rows.push(DiffRow {
                    op,
                    old_line: Some(old_ln),
                    new_line: Some(new_ln),
                    text,
                });
            }
            Op::Del => {
                old_ln += 1;
                removed += 1;
                rows.push(DiffRow {
                    op,
                    old_line: Some(old_ln),
                    new_line: None,
                    text,
                });
            }
            Op::Add => {
                new_ln += 1;
                added += 1;
                rows.push(DiffRow {
                    op,
                    old_line: None,
                    new_line: Some(new_ln),
                    text,
                });
            }
        }
    }

    let total_lines = old_lines.len() + new_lines.len();
    let similarity = if total_lines == 0 {
        100u8
    } else {
        (((2 * unchanged) as u128 * 100 + (total_lines as u128 / 2)) / total_lines as u128)
            .min(100) as u8
    };

    let hunks = group_hunks(&rows);
    let hunk_count = hunks.len();

    let (output, mut notes) = if added == 0 && removed == 0 {
        ("No differences — both inputs are identical.".to_string(), Vec::new())
    } else {
        let mut out = String::from("--- a\n+++ b\n");
        let mut notes = Vec::with_capacity(hunk_count);

        for (idx, h) in hunks.iter().enumerate() {
            let slice = &rows[h.start..=h.end];
            let mut old_count = 0usize;
            let mut new_count = 0usize;
            let mut old_start = None;
            let mut new_start = None;
            let mut h_added = 0usize;
            let mut h_removed = 0usize;

            for r in slice {
                match r.op {
                    Op::Eq => {
                        if old_start.is_none() {
                            old_start = r.old_line;
                        }
                        if new_start.is_none() {
                            new_start = r.new_line;
                        }
                        old_count += 1;
                        new_count += 1;
                    }
                    Op::Del => {
                        if old_start.is_none() {
                            old_start = r.old_line;
                        }
                        old_count += 1;
                        h_removed += 1;
                    }
                    Op::Add => {
                        if new_start.is_none() {
                            new_start = r.new_line;
                        }
                        new_count += 1;
                        h_added += 1;
                    }
                }
            }

            // Standard unified diff coordinates: 0 when side count is 0 at file start.
            let old_s = old_start.unwrap_or_else(|| {
                rows[..h.start]
                    .iter()
                    .rev()
                    .find_map(|r| r.old_line)
                    .unwrap_or(0)
            });
            let new_s = new_start.unwrap_or_else(|| {
                rows[..h.start]
                    .iter()
                    .rev()
                    .find_map(|r| r.new_line)
                    .unwrap_or(0)
            });

            let _ = writeln!(out, "@@ -{},{} +{},{} @@", old_s, old_count, new_s, new_count);
            for r in slice {
                let prefix = match r.op {
                    Op::Eq => ' ',
                    Op::Del => '-',
                    Op::Add => '+',
                };
                out.push(prefix);
                out.push_str(r.text);
                out.push('\n');
            }

            let (range_start, range_end) = if old_count > 0 {
                (old_s, old_s + old_count - 1)
            } else {
                (new_s, new_s + new_count - 1)
            };
            notes.push(format!(
                "Hunk {} (L{}..L{}): +{} / -{}",
                idx + 1,
                range_start,
                range_end,
                h_added,
                h_removed
            ));
        }

        if out.ends_with('\n') {
            out.pop();
        }
        (out, notes)
    };

    if used_fallback {
        notes.push("Large edit distance exceeded Myers cap; used block fallback.".to_string());
    }

    let title = if added == 0 && removed == 0 {
        let unit = if unchanged == 1 { "line" } else { "lines" };
        format!("Identical · {} {}", unchanged, unit)
    } else {
        let h_unit = if hunk_count == 1 { "hunk" } else { "hunks" };
        format!("+{} added · -{} removed · {} {}", added, removed, hunk_count, h_unit)
    };

    let u_unit = if unchanged == 1 { "line" } else { "lines" };
    let description = format!("{}% similar · {} unchanged {}", similarity, unchanged, u_unit);

    DiffReport {
        title,
        description,
        output,
        notes,
        stats: DiffStats {
            added,
            removed,
            unchanged,
            hunks: hunk_count,
            similarity,
        },
        rows,
        used_fallback,
    }
}

// ---------------------------------------------------------------------------
// Zero-dependency JSON serialization
// ---------------------------------------------------------------------------

pub fn diff_to_json(original: &str, modified: &str) -> String {
    let report = compute_diff(original, modified);
    let mut s = String::with_capacity(report.output.len() + 512);
    s.push_str("{\"ok\":true,\"item\":{\"title\":");
    push_json_str(&mut s, &report.title);
    s.push_str(",\"description\":");
    push_json_str(&mut s, &report.description);
    s.push_str(",\"output\":");
    push_json_str(&mut s, &report.output);
    s.push_str(",\"notes\":[");
    for (i, note) in report.notes.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        push_json_str(&mut s, note);
    }
    let _ = write!(
        s,
        "],\"stats\":{{\"added\":{},\"removed\":{},\"unchanged\":{},\"hunks\":{},\"similarity\":{}}},\"lines\":[",
        report.stats.added,
        report.stats.removed,
        report.stats.unchanged,
        report.stats.hunks,
        report.stats.similarity
    );

    for (i, row) in report.rows.iter().take(MAX_JSON_LINES).enumerate() {
        if i > 0 {
            s.push(',');
        }
        let op_str = match row.op {
            Op::Eq => "eq",
            Op::Add => "add",
            Op::Del => "del",
        };
        s.push_str("{\"op\":\"");
        s.push_str(op_str);
        s.push_str("\",\"old_line\":");
        push_opt_usize(&mut s, row.old_line);
        s.push_str(",\"new_line\":");
        push_opt_usize(&mut s, row.new_line);
        s.push_str(",\"text\":");
        push_json_str(&mut s, row.text);
        s.push('}');
    }
    s.push_str("]}}");
    s
}

fn error_json(code: &str, message: &str) -> String {
    let mut s = String::with_capacity(code.len() + message.len() + 48);
    s.push_str("{\"ok\":false,\"error\":{\"code\":");
    push_json_str(&mut s, code);
    s.push_str(",\"message\":");
    push_json_str(&mut s, message);
    s.push_str("}}");
    s
}

fn push_opt_usize(out: &mut String, val: Option<usize>) {
    match val {
        Some(n) => {
            let _ = write!(out, "{}", n);
        }
        None => out.push_str("null"),
    }
}

fn push_json_str(out: &mut String, input: &str) {
    out.push('"');
    for ch in input.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn verify_reconstruction(old: &str, new: &str, report: &DiffReport<'_>) {
        let recon_old: Vec<&str> = report
            .rows
            .iter()
            .filter(|r| r.op != Op::Add)
            .map(|r| r.text)
            .collect();
        let recon_new: Vec<&str> = report
            .rows
            .iter()
            .filter(|r| r.op != Op::Del)
            .map(|r| r.text)
            .collect();
        assert_eq!(recon_old, split_lines(old));
        assert_eq!(recon_new, split_lines(new));
    }

    fn dp_edit_distance(a: &[&str], b: &[&str]) -> usize {
        let n = a.len();
        let m = b.len();
        let mut dp = vec![vec![0usize; m + 1]; n + 1];
        for i in 0..=n {
            dp[i][0] = i;
        }
        for j in 0..=m {
            dp[0][j] = j;
        }
        for i in 1..=n {
            for j in 1..=m {
                if a[i - 1] == b[j - 1] {
                    dp[i][j] = dp[i - 1][j - 1];
                } else {
                    dp[i][j] = 1 + dp[i - 1][j].min(dp[i][j - 1]);
                }
            }
        }
        dp[n][m]
    }

    #[test]
    fn identical_texts() {
        let text = "alpha\nbeta\ngamma\n";
        let report = compute_diff(text, text);
        verify_reconstruction(text, text, &report);
        assert_eq!(report.stats.added, 0);
        assert_eq!(report.stats.removed, 0);
        assert_eq!(report.stats.unchanged, 3);
        assert_eq!(report.stats.hunks, 0);
        assert_eq!(report.stats.similarity, 100);
        assert_eq!(report.title, "Identical · 3 lines");
        assert_eq!(report.output, "No differences — both inputs are identical.");
        assert!(report.notes.is_empty());
    }

    #[test]
    fn empty_inputs() {
        let both_empty = compute_diff("", "");
        assert_eq!(both_empty.stats.similarity, 100);
        assert_eq!(both_empty.stats.unchanged, 0);
        assert_eq!(both_empty.title, "Identical · 0 lines");
        assert_eq!(both_empty.output, "No differences — both inputs are identical.");

        let pure_ins = compute_diff("", "one\ntwo");
        verify_reconstruction("", "one\ntwo", &pure_ins);
        assert_eq!(pure_ins.stats.added, 2);
        assert_eq!(pure_ins.stats.removed, 0);
        assert_eq!(pure_ins.stats.hunks, 1);
        assert_eq!(pure_ins.stats.similarity, 0);
        assert!(pure_ins.output.starts_with("--- a\n+++ b\n@@ -0,0 +1,2 @@\n+one\n+two"));

        let pure_del = compute_diff("one\ntwo", "");
        verify_reconstruction("one\ntwo", "", &pure_del);
        assert_eq!(pure_del.stats.added, 0);
        assert_eq!(pure_del.stats.removed, 2);
        assert_eq!(pure_del.stats.hunks, 1);
        assert_eq!(pure_del.stats.similarity, 0);
        assert!(pure_del.output.starts_with("--- a\n+++ b\n@@ -1,2 +0,0 @@\n-one\n-two"));
    }

    #[test]
    fn pure_insertions_and_deletions() {
        let a = "l1\nl2\nl3\nl4\nl5";
        let b = "l1\nl2\ninserted_a\ninserted_b\nl3\nl4\nl5";
        let ins = compute_diff(a, b);
        verify_reconstruction(a, b, &ins);
        assert_eq!(ins.stats.added, 2);
        assert_eq!(ins.stats.removed, 0);
        assert_eq!(ins.stats.unchanged, 5);
        assert_eq!(ins.stats.hunks, 1);
        assert!(ins.output.contains("@@ -1,5 +1,7 @@"));

        let del = compute_diff(b, a);
        verify_reconstruction(b, a, &del);
        assert_eq!(del.stats.added, 0);
        assert_eq!(del.stats.removed, 2);
        assert_eq!(del.stats.unchanged, 5);
        assert_eq!(del.stats.hunks, 1);
        assert!(del.output.contains("@@ -1,7 +1,5 @@"));
    }

    #[test]
    fn mixed_multiple_hunks() {
        let mut a_lines: Vec<String> = (1..=20).map(|i| format!("line {}", i)).collect();
        let mut b_lines = a_lines.clone();
        b_lines[2] = "line 3 modified".to_string();
        b_lines.insert(3, "line 3b added".to_string());
        b_lines.remove(16); // removes "line 16" (was index 15 before insert)
        a_lines[18] = "line 19 old".to_string();

        let a = a_lines.join("\n");
        let b = b_lines.join("\n");
        let report = compute_diff(&a, &b);
        verify_reconstruction(&a, &b, &report);

        assert_eq!(report.stats.hunks, 2);
        assert_eq!(report.notes.len(), 2);
        assert!(report.notes[0].starts_with("Hunk 1 ("));
        assert!(report.notes[1].starts_with("Hunk 2 ("));
        assert_eq!(report.output.matches("@@ -").count(), 2);
    }

    #[test]
    fn crlf_normalization() {
        let a = "fn main() {\r\n    println!(\"hi\");\r\n}\r\n";
        let b = "fn main() {\n    println!(\"hi\");\n}\n";
        let report = compute_diff(a, b);
        assert_eq!(report.stats.added, 0);
        assert_eq!(report.stats.removed, 0);
        assert_eq!(report.stats.unchanged, 3);
        assert_eq!(report.stats.similarity, 100);
        assert_eq!(report.output, "No differences — both inputs are identical.");
    }

    #[test]
    fn unicode_and_json_escaping() {
        let a = "hello \"world\"\t\\\n日本語 🦀\ncontrol\x07char";
        let b = "hello \"rust\"\t\\\n日本語 🦀\nemoji 🚀✨";
        let report = compute_diff(a, b);
        verify_reconstruction(a, b, &report);
        assert_eq!(report.stats.unchanged, 1);
        assert_eq!(report.stats.added, 2);
        assert_eq!(report.stats.removed, 2);

        let json = diff_to_json(a, b);
        assert!(json.starts_with("{\"ok\":true,\"item\":{"));
        assert!(json.contains("\\\"world\\\""));
        assert!(json.contains("\\t\\\\"));
        assert!(json.contains("\\u0007"));
        assert!(json.contains("日本語 🦀"));
        assert!(json.contains("🚀✨"));
    }

    #[test]
    fn large_2000_line_diff_performance_and_line_cap() {
        let a_lines: Vec<String> = (0..2000).map(|i| format!("const row_{} = {};", i, i)).collect();
        let mut b_lines = a_lines.clone();
        // Modify 100 scattered lines + insert 40 + delete 30
        for i in (0..2000).step_by(20) {
            b_lines[i] = format!("const row_{} = {}; // updated", i, i * 2);
        }
        for i in 0..30 {
            b_lines.remove(i * 10);
        }
        for i in 0..40 {
            b_lines.insert(i * 15, format!("// inserted line {}", i));
        }

        let a = a_lines.join("\n");
        let b = b_lines.join("\n");

        let start = Instant::now();
        let report = compute_diff(&a, &b);
        let elapsed = start.elapsed();

        verify_reconstruction(&a, &b, &report);
        assert!(!report.used_fallback);
        assert!(
            elapsed.as_millis() < 500,
            "2000-line diff took too long: {:?}",
            elapsed
        );

        let json = diff_to_json(&a, &b);
        assert!(report.rows.len() > MAX_JSON_LINES);
        // Verify JSON lines array is capped at MAX_JSON_LINES (500)
        let lines_section = json.split("\"lines\":[").nth(1).unwrap();
        let row_count = lines_section.matches("{\"op\":").count();
        assert_eq!(row_count, MAX_JSON_LINES);
    }

    #[test]
    fn myers_matches_exact_dp_on_random_inputs() {
        let tokens = ["a", "b", "c", "d"];
        let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = || -> usize {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed as usize
        };

        for _ in 0..2000 {
            let n = next() % 14;
            let m = next() % 14;
            let a: Vec<&str> = (0..n).map(|_| tokens[next() % tokens.len()]).collect();
            let b: Vec<&str> = (0..m).map(|_| tokens[next() % tokens.len()]).collect();

            let (ops, fallback) = diff_lines(&a, &b);
            assert!(!fallback);

            // Check reconstruction
            let ra: Vec<&str> = ops.iter().filter(|(o, _)| *o != Op::Add).map(|(_, s)| *s).collect();
            let rb: Vec<&str> = ops.iter().filter(|(o, _)| *o != Op::Del).map(|(_, s)| *s).collect();
            assert_eq!(ra, a);
            assert_eq!(rb, b);

            // Check edit distance optimality against exact O(NM) DP
            let myers_dist = ops.iter().filter(|(o, _)| *o != Op::Eq).count();
            let exact_dist = dp_edit_distance(&a, &b);
            assert_eq!(myers_dist, exact_dist, "a={:?}, b={:?}", a, b);
        }
    }

    #[test]
    fn wasm_abi_roundtrip_and_invalid_utf8() {
        let a = "foo\nbar";
        let b = "foo\nbaz";
        let a_ptr = alloc(a.len());
        let b_ptr = alloc(b.len());
        unsafe {
            std::ptr::copy_nonoverlapping(a.as_ptr(), a_ptr, a.len());
            std::ptr::copy_nonoverlapping(b.as_ptr(), b_ptr, b.len());
            wasm_run(a_ptr, a.len(), b_ptr, b.len());
            let res = std::str::from_utf8(slice::from_raw_parts(result_ptr(), result_len()))
                .unwrap()
                .to_string();
            assert!(res.contains("\"ok\":true"));
            assert!(res.contains("+1 added · -1 removed · 1 hunk"));
            dealloc(a_ptr, a.len());
            dealloc(b_ptr, b.len());

            // Invalid UTF-8
            let bad = [0xffu8, 0xfe];
            let bad_ptr = alloc(bad.len());
            std::ptr::copy_nonoverlapping(bad.as_ptr(), bad_ptr, bad.len());
            wasm_run(bad_ptr, bad.len(), std::ptr::null(), 0);
            let err = std::str::from_utf8(slice::from_raw_parts(result_ptr(), result_len()))
                .unwrap()
                .to_string();
            assert!(err.contains("\"ok\":false"));
            assert!(err.contains("invalid_utf8"));
            dealloc(bad_ptr, bad.len());
        }
    }
}
