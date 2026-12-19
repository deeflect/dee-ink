//! Native multi-threaded read-only source-code regex extractor & ReDoS sweeper.
//! Pure stdlib (`std::fs`, `std::thread::scope`) — zero external crates.
#![cfg(not(target_arch = "wasm32"))]

use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Instant;

use crate::ast::Flags;
use crate::nfa::compile;
use crate::parser::parse_regex;
use crate::redos::{analyze, Severity};

const MAX_FILE_BYTES: u64 = 1_048_576; // 1 MiB safety cap per source file

const SKIP_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "dist",
    "build",
    "target",
    ".next",
    ".astro",
    ".wrangler",
    ".vercel",
    ".venv",
    "venv",
    "site-packages",
    "__pycache__",
    ".cache",
    ".turbo",
    "coverage",
    "vendor",
    ".worktrees",
    "out",
    ".svelte-kit",
    ".cloudflare",
    ".offload",
    "storybook-static",
    ".parcel-cache",
    ".output",
    ".repos",
    "dist-electron",
    "dist-core",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    JsLike,
    Python,
    Rust,
}

#[derive(Debug, Clone)]
pub struct ExtractedRegex {
    pub file: String,
    pub line: usize,
    pub col: usize,
    pub source_kind: &'static str, // "js_literal" | "js_regexp" | "py_re" | "rs_regex"
    pub pattern: String,
    pub flags: String,
}

#[derive(Debug, Clone)]
pub struct AuditedRegex {
    pub repo: String,
    pub file: String,
    pub line: usize,
    pub col: usize,
    pub source_kind: &'static str,
    pub pattern: String,
    pub flags: String,
    pub severity: Severity,
    pub complexity: String,
    pub rule: String,
    pub subpattern: String,
    pub explanation: String,
    pub witness_pump: String,
    pub witness_suffix: String,
    pub safe_rewrite: String,
    pub rewrite_pattern: String,
    pub nfa_eda_confirmed: bool,
    pub parse_error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct RepoStats {
    pub repo: String,
    pub root: String,
    pub files_scanned: usize,
    pub bytes_scanned: u64,
    pub patterns_total: usize,
    pub safe_count: usize,
    pub polynomial_count: usize,
    pub exponential_count: usize,
    pub parse_error_count: usize,
}

#[derive(Debug, Clone)]
pub struct ScanResult {
    pub threads: usize,
    pub elapsed_ms: f64,
    pub total_files: usize,
    pub total_bytes: u64,
    pub total_patterns: usize,
    pub safe_count: usize,
    pub polynomial_count: usize,
    pub exponential_count: usize,
    pub parse_error_count: usize,
    pub patterns_per_sec: f64,
    pub mb_per_sec: f64,
    pub repos: Vec<RepoStats>,
    pub findings: Vec<AuditedRegex>,
}

pub fn classify_ext(path: &Path) -> Option<SourceKind> {
    let name = path.file_name()?.to_str()?;
    if name.ends_with(".min.js")
        || name.ends_with(".min.mjs")
        || name.ends_with(".bundle.js")
        || name.ends_with(".d.ts")
    {
        return None;
    }
    let ext = path.extension()?.to_str()?;
    match ext {
        "js" | "mjs" | "cjs" | "ts" | "tsx" | "jsx" | "astro" | "svelte" | "vue" => {
            Some(SourceKind::JsLike)
        }
        "py" => Some(SourceKind::Python),
        "rs" => Some(SourceKind::Rust),
        _ => None,
    }
}

pub fn collect_source_files(root: &Path) -> Vec<(PathBuf, SourceKind)> {
    let mut out = Vec::new();
    let canon_root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    if canon_root.is_file() {
        if let Some(k) = classify_ext(&canon_root) {
            out.push((canon_root, k));
        }
        return out;
    }
    let mut stack = vec![canon_root];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let path = entry.path();
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            // Never follow nested symlinks during directory walk to avoid loops/duplicates.
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                    if SKIP_DIRS.contains(&name) {
                        continue;
                    }
                }
                stack.push(path);
            } else if ft.is_file() {
                if let Some(kind) = classify_ext(&path) {
                    if let Ok(meta) = entry.metadata() {
                        if meta.len() > 0 && meta.len() <= MAX_FILE_BYTES {
                            out.push((path, kind));
                        }
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

pub fn scan_roots(
    roots: &[(String, PathBuf)],
    threads: usize,
    min_severity: Severity,
) -> ScanResult {
    let workers = threads.max(1);
    let mut work_items: Vec<(usize, PathBuf, SourceKind)> = Vec::new();
    let mut repo_stats: Vec<RepoStats> = Vec::with_capacity(roots.len());

    for (ri, (label, path)) in roots.iter().enumerate() {
        let files = collect_source_files(path);
        repo_stats.push(RepoStats {
            repo: label.clone(),
            root: path.display().to_string(),
            files_scanned: files.len(),
            bytes_scanned: 0,
            patterns_total: 0,
            safe_count: 0,
            polynomial_count: 0,
            exponential_count: 0,
            parse_error_count: 0,
        });
        for (fp, kind) in files {
            work_items.push((ri, fp, kind));
        }
    }

    let t0 = Instant::now();
    let total_items = work_items.len();
    let chunk_size = (total_items + workers - 1) / workers.max(1);

    let mut per_thread: Vec<ThreadAccum> = Vec::with_capacity(workers);

    if workers == 1 || total_items == 0 {
        per_thread.push(process_slice(&work_items, roots, min_severity));
    } else {
        let mut results: Vec<ThreadAccum> = Vec::with_capacity(workers);
        thread::scope(|s| {
            let mut handles = Vec::new();
            for chunk in work_items.chunks(chunk_size.max(1)) {
                handles.push(s.spawn(move || process_slice(chunk, roots, min_severity)));
            }
            for h in handles {
                if let Ok(acc) = h.join() {
                    results.push(acc);
                }
            }
        });
        per_thread = results;
    }

    let elapsed_secs = t0.elapsed().as_secs_f64();
    let mut all_findings: Vec<AuditedRegex> = Vec::new();
    let mut total_bytes = 0u64;
    let mut total_patterns = 0usize;
    let mut safe_count = 0usize;
    let mut polynomial_count = 0usize;
    let mut exponential_count = 0usize;
    let mut parse_error_count = 0usize;

    for acc in per_thread {
        for (ri, r) in acc.per_repo.into_iter().enumerate() {
            if let Some(st) = repo_stats.get_mut(ri) {
                st.bytes_scanned += r.bytes;
                st.patterns_total += r.total;
                st.safe_count += r.safe;
                st.polynomial_count += r.poly;
                st.exponential_count += r.exp;
                st.parse_error_count += r.parse_err;
            }
            total_bytes += r.bytes;
            total_patterns += r.total;
            safe_count += r.safe;
            polynomial_count += r.poly;
            exponential_count += r.exp;
            parse_error_count += r.parse_err;
        }
        all_findings.extend(acc.findings);
    }

    // Sort findings: Exponential first, then Polynomial, then by repo & file & line.
    all_findings.sort_by(|a, b| {
        b.severity
            .cmp(&a.severity)
            .then_with(|| a.repo.cmp(&b.repo))
            .then_with(|| a.file.cmp(&b.file))
            .then_with(|| a.line.cmp(&b.line))
    });

    let patterns_per_sec = if elapsed_secs > 0.0 {
        (total_patterns as f64) / elapsed_secs
    } else {
        0.0
    };
    let mb_per_sec = if elapsed_secs > 0.0 {
        (total_bytes as f64 / (1024.0 * 1024.0)) / elapsed_secs
    } else {
        0.0
    };

    ScanResult {
        threads: workers,
        elapsed_ms: elapsed_secs * 1000.0,
        total_files: total_items,
        total_bytes,
        total_patterns,
        safe_count,
        polynomial_count,
        exponential_count,
        parse_error_count,
        patterns_per_sec,
        mb_per_sec,
        repos: repo_stats,
        findings: all_findings,
    }
}

/// In-memory pure-CPU benchmark across preloaded `(bytes, SourceKind)` corpus for exact 1T vs NT scaling.
pub fn bench_corpus_in_memory(
    corpus: &[(String, String, SourceKind)],
    threads: usize,
) -> (usize, usize, usize, f64) {
    let workers = threads.max(1);
    let t0 = Instant::now();
    let total = corpus.len();
    let chunk_size = (total + workers - 1) / workers.max(1);

    let (pats, exps, polys) = if workers == 1 || total == 0 {
        audit_mem_slice(corpus)
    } else {
        let mut p = 0usize;
        let mut e = 0usize;
        let mut po = 0usize;
        thread::scope(|s| {
            let mut hs = Vec::new();
            for chunk in corpus.chunks(chunk_size.max(1)) {
                hs.push(s.spawn(move || audit_mem_slice(chunk)));
            }
            for h in hs {
                if let Ok((cp, ce, cpo)) = h.join() {
                    p += cp;
                    e += ce;
                    po += cpo;
                }
            }
        });
        (p, e, po)
    };
    (pats, exps, polys, t0.elapsed().as_secs_f64() * 1000.0)
}

fn audit_mem_slice(slice: &[(String, String, SourceKind)]) -> (usize, usize, usize) {
    let mut pats = 0usize;
    let mut exps = 0usize;
    let mut polys = 0usize;
    for (file, content, kind) in slice {
        let extracted = extract_from_source(file, content, *kind);
        for ex in extracted {
            pats += 1;
            let flags = Flags::parse(&ex.flags).unwrap_or_default();
            if let Ok(parsed) = parse_regex(&ex.pattern, flags) {
                let prog = compile(&parsed).ok();
                let rep = analyze(&parsed, prog.as_ref());
                match rep.severity {
                    Severity::Exponential => exps += 1,
                    Severity::Polynomial => polys += 1,
                    Severity::Safe => {}
                }
            }
        }
    }
    (pats, exps, polys)
}

#[derive(Default, Clone)]
struct RepoCounts {
    bytes: u64,
    total: usize,
    safe: usize,
    poly: usize,
    exp: usize,
    parse_err: usize,
}

struct ThreadAccum {
    per_repo: Vec<RepoCounts>,
    findings: Vec<AuditedRegex>,
}

fn process_slice(
    items: &[(usize, PathBuf, SourceKind)],
    roots: &[(String, PathBuf)],
    min_severity: Severity,
) -> ThreadAccum {
    let mut per_repo = vec![RepoCounts::default(); roots.len()];
    let mut findings = Vec::new();

    for (ri, path, kind) in items {
        let Ok(raw) = fs::read(path) else {
            continue;
        };
        if raw.contains(&0) {
            continue;
        }
        let Ok(text) = String::from_utf8(raw) else {
            continue;
        };
        per_repo[*ri].bytes += text.len() as u64;

        let root_canon = fs::canonicalize(&roots[*ri].1).unwrap_or_else(|_| roots[*ri].1.clone());
        let rel = path
            .strip_prefix(&root_canon)
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| path.display().to_string());

        let extracted = extract_from_source(&rel, &text, *kind);
        for ex in extracted {
            per_repo[*ri].total += 1;
            let flags = Flags::parse(&ex.flags).unwrap_or_default();
            match parse_regex(&ex.pattern, flags) {
                Ok(parsed) => {
                    let prog = compile(&parsed).ok();
                    let rep = analyze(&parsed, prog.as_ref());
                    match rep.severity {
                        Severity::Safe => per_repo[*ri].safe += 1,
                        Severity::Polynomial => per_repo[*ri].poly += 1,
                        Severity::Exponential => per_repo[*ri].exp += 1,
                    }
                    if rep.severity >= min_severity {
                        let top = rep.findings.first();
                        let sub = top
                            .map(|f| String::from(crate::json::safe_slice(&ex.pattern, f.span.start, f.span.end)))
                            .unwrap_or_default();
                        let rw = rep.safe_rewrite(&ex.pattern);
                        findings.push(AuditedRegex {
                            repo: roots[*ri].0.clone(),
                            file: ex.file,
                            line: ex.line,
                            col: ex.col,
                            source_kind: ex.source_kind,
                            pattern: ex.pattern,
                            flags: ex.flags,
                            severity: rep.severity,
                            complexity: rep.complexity(),
                            rule: top.map(|f| String::from(f.rule)).unwrap_or_else(|| String::from("SAFE")),
                            subpattern: sub,
                            explanation: top.map(|f| String::from(f.explanation())).unwrap_or_default(),
                            witness_pump: String::from(rep.witness_pump()),
                            witness_suffix: rep.witness_suffix_str(),
                            safe_rewrite: rw,
                            rewrite_pattern: String::from(rep.rewrite_pattern()),
                            nfa_eda_confirmed: rep.nfa_eda_confirmed,
                            parse_error: None,
                        });
                    }
                }
                Err(err) => {
                    per_repo[*ri].parse_err += 1;
                    let _ = err;
                }
            }
        }
    }

    ThreadAccum { per_repo, findings }
}

/// Extract regex literals and constructor calls from a source file.
pub fn extract_from_source(file: &str, src: &str, kind: SourceKind) -> Vec<ExtractedRegex> {
    match kind {
        SourceKind::JsLike => extract_js(file, src),
        SourceKind::Python => extract_python(file, src),
        SourceKind::Rust => extract_rust(file, src),
    }
}

fn extract_js(file: &str, src: &str) -> Vec<ExtractedRegex> {
    let mut out = Vec::new();
    let bytes = src.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
    let mut line = 1usize;
    let mut line_start = 0usize;
    let mut regex_allowed = true;

    while i < n {
        let b = bytes[i];
        if b == b'\n' {
            line += 1;
            i += 1;
            line_start = i;
            continue;
        }
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // Line comment //
        if b == b'/' && i + 1 < n && bytes[i + 1] == b'/' {
            i += 2;
            while i < n && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Block comment /* ... */
        if b == b'/' && i + 1 < n && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < n && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                if bytes[i] == b'\n' {
                    line += 1;
                    line_start = i + 1;
                }
                i += 1;
            }
            i = (i + 2).min(n);
            continue;
        }
        // String / template literals
        if b == b'\'' || b == b'"' || b == b'`' {
            let quote = b;
            i += 1;
            while i < n {
                if bytes[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'\n' {
                    line += 1;
                    line_start = i + 1;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            regex_allowed = false;
            continue;
        }

        // Potential regex literal /pattern/flags
        if b == b'/' && regex_allowed {
            let start_col = i - line_start + 1;
            if let Some((pat, flags, next_i)) = try_read_js_regex_literal(src, i) {
                out.push(ExtractedRegex {
                    file: String::from(file),
                    line,
                    col: start_col,
                    source_kind: "js_literal",
                    pattern: pat,
                    flags,
                });
                i = next_i;
                regex_allowed = false;
                continue;
            }
        }

        // Identifiers & `RegExp("...", "...")`
        if b.is_ascii_alphabetic() || b == b'_' || b == b'$' {
            let start = i;
            while i < n && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'$')
            {
                i += 1;
            }
            let ident = &src[start..i];
            if ident == "RegExp" {
                if let Some((pat, flags, next_i)) = try_read_js_regexp_call(src, i) {
                    out.push(ExtractedRegex {
                        file: String::from(file),
                        line,
                        col: start - line_start + 1,
                        source_kind: "js_regexp",
                        pattern: pat,
                        flags,
                    });
                    i = next_i;
                    regex_allowed = false;
                    continue;
                }
            }
            regex_allowed = matches!(
                ident,
                "return"
                    | "case"
                    | "throw"
                    | "typeof"
                    | "void"
                    | "delete"
                    | "in"
                    | "of"
                    | "new"
                    | "else"
                    | "do"
                    | "yield"
                    | "await"
            );
            continue;
        }

        // Numbers
        if b.is_ascii_digit() {
            while i < n && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'.' || bytes[i] == b'_') {
                i += 1;
            }
            regex_allowed = false;
            continue;
        }

        // Arrow `=>`
        if b == b'=' && i + 1 < n && bytes[i + 1] == b'>' {
            i += 2;
            regex_allowed = true;
            continue;
        }

        // Punctuation (exclude `<` so JSX `</div>` never triggers regex parsing!)
        regex_allowed = matches!(
            b,
            b'(' | b'[' | b'{' | b',' | b';' | b':' | b'=' | b'!' | b'&' | b'|' | b'?' | b'+' | b'-' | b'*' | b'%' | b'^' | b'~'
        );
        i += 1;
    }

    out
}

fn try_read_js_regex_literal(src: &str, start: usize) -> Option<(String, String, usize)> {
    let bytes = src.as_bytes();
    let n = bytes.len();
    let mut i = start + 1; // skip opening '/'
    if i >= n || bytes[i] == b'/' || bytes[i] == b'*' || bytes[i] == b'\n' || bytes[i] == b'\r' {
        return None;
    }
    let mut in_class = false;
    while i < n {
        let b = bytes[i];
        if b == b'\n' || b == b'\r' {
            return None;
        }
        if b == b'\\' {
            i += 2;
            if i > n {
                return None;
            }
            continue;
        }
        if b == b'[' {
            in_class = true;
            i += 1;
            continue;
        }
        if b == b']' && in_class {
            in_class = false;
            i += 1;
            continue;
        }
        if b == b'/' && !in_class {
            let pat = src.get((start + 1)..i)?;
            if pat.is_empty() || pat.len() > 512 {
                return None;
            }
            let mut j = i + 1;
            while j < n && bytes[j].is_ascii_alphabetic() {
                j += 1;
            }
            let flags = src.get((i + 1)..j)?;
            // Reject non-flag trailing alpha (e.g. paths like `/api/v1`) or immediate `/`
            if !flags
                .bytes()
                .all(|f| matches!(f, b'g' | b'i' | b'm' | b's' | b'u' | b'y' | b'd' | b'v'))
            {
                return None;
            }
            if j < n && bytes[j] == b'/' {
                return None;
            }
            // Reject HTML/JSX tag fragment like `/div>` or `/span>`
            if j < n && bytes[j] == b'>' {
                return None;
            }
            return Some((String::from(pat), String::from(flags), j));
        }
        i += 1;
    }
    None
}

fn try_read_js_regexp_call(src: &str, pos: usize) -> Option<(String, String, usize)> {
    let bytes = src.as_bytes();
    let n = bytes.len();
    let mut i = pos;
    while i < n && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i >= n || bytes[i] != b'(' {
        return None;
    }
    i += 1;
    while i < n && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    let (pat, next_i) = read_escaped_string(src, i)?;
    i = next_i;
    let mut flags = String::new();
    while i < n && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i < n && bytes[i] == b',' {
        i += 1;
        while i < n && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if let Some((f, ni)) = read_escaped_string(src, i) {
            if f.bytes()
                .all(|c| matches!(c, b'g' | b'i' | b'm' | b's' | b'u' | b'y' | b'd' | b'v'))
            {
                flags = f;
                i = ni;
            }
        }
    }
    if pat.is_empty() || pat.len() > 512 {
        return None;
    }
    Some((pat, flags, i))
}

fn extract_python(file: &str, src: &str) -> Vec<ExtractedRegex> {
    let mut out = Vec::new();
    let bytes = src.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
    let mut line = 1usize;
    let mut line_start = 0usize;

    while i < n {
        let b = bytes[i];
        if b == b'\n' {
            line += 1;
            i += 1;
            line_start = i;
            continue;
        }
        if b == b'#' {
            while i < n && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'r' && i + 3 < n && bytes[i + 1] == b'e' && bytes[i + 2] == b'.' {
            // Ensure word boundary before `re.`
            if i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_') {
                i += 1;
                continue;
            }
            let col = i - line_start + 1;
            let mut j = i + 3;
            let fn_start = j;
            while j < n && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                j += 1;
            }
            let fn_name = &src[fn_start..j];
            if matches!(
                fn_name,
                "compile" | "search" | "match" | "fullmatch" | "findall" | "finditer" | "sub" | "subn" | "split"
            ) {
                while j < n && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < n && bytes[j] == b'(' {
                    j += 1;
                    while j < n && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if let Some((pat, next_j)) = read_python_string(src, j) {
                        if !pat.is_empty() && pat.len() <= 512 {
                            out.push(ExtractedRegex {
                                file: String::from(file),
                                line,
                                col,
                                source_kind: "py_re",
                                pattern: pat,
                                flags: String::new(),
                            });
                        }
                        i = next_j;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }

    out
}

fn extract_rust(file: &str, src: &str) -> Vec<ExtractedRegex> {
    let mut out = Vec::new();
    let bytes = src.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
    let mut line = 1usize;
    let mut line_start = 0usize;

    while i < n {
        if bytes[i] == b'\n' {
            line += 1;
            i += 1;
            line_start = i;
            continue;
        }
        if bytes[i] == b'/' && i + 1 < n && bytes[i + 1] == b'/' {
            while i < n && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i..].starts_with(b"Regex::new(") {
            let col = i - line_start + 1;
            let mut j = i + "Regex::new(".len();
            while j < n && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if let Some((pat, next_j)) = read_rust_string(src, j) {
                if !pat.is_empty() && pat.len() <= 512 {
                    out.push(ExtractedRegex {
                        file: String::from(file),
                        line,
                        col,
                        source_kind: "rs_regex",
                        pattern: pat,
                        flags: String::new(),
                    });
                }
                i = next_j;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn read_escaped_string(src: &str, pos: usize) -> Option<(String, usize)> {
    let bytes = src.as_bytes();
    if pos >= bytes.len() {
        return None;
    }
    let quote = bytes[pos];
    if quote != b'"' && quote != b'\'' {
        return None;
    }
    let mut i = pos + 1;
    let mut out = String::new();
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\n' || b == b'\r' {
            return None;
        }
        if b == b'\\' && i + 1 < bytes.len() {
            let nxt = bytes[i + 1];
            if nxt >= 0x80 {
                let ch = src.get((i + 1)..)?.chars().next()?;
                out.push('\\');
                out.push(ch);
                i += 1 + ch.len_utf8();
                continue;
            }
            match nxt {
                b'\\' => out.push('\\'),
                b'"' => out.push('"'),
                b'\'' => out.push('\''),
                b'/' => out.push('/'),
                b'n' => out.push('\n'),
                b'r' => out.push('\r'),
                b't' => out.push('\t'),
                other => {
                    out.push('\\');
                    out.push(other as char);
                }
            }
            i += 2;
            continue;
        }
        if b == quote {
            return Some((out, i + 1));
        }
        let ch = src.get(i..)?.chars().next()?;
        out.push(ch);
        i += ch.len_utf8();
    }
    None
}

fn read_python_string(src: &str, pos: usize) -> Option<(String, usize)> {
    let bytes = src.as_bytes();
    let n = bytes.len();
    let mut i = pos;
    let mut is_raw = false;
    while i < n && matches!(bytes[i], b'r' | b'R' | b'u' | b'U' | b'b' | b'B') {
        if matches!(bytes[i], b'r' | b'R') {
            is_raw = true;
        }
        i += 1;
    }
    if i >= n || (bytes[i] != b'"' && bytes[i] != b'\'') {
        return None;
    }
    // Skip triple-quoted verbose regexes for single-line safety unless simple
    if i + 2 < n && bytes[i + 1] == bytes[i] && bytes[i + 2] == bytes[i] {
        return None;
    }
    if !is_raw {
        return read_escaped_string(src, i);
    }
    let quote = bytes[i];
    i += 1;
    let start = i;
    while i < n {
        if bytes[i] == b'\n' || bytes[i] == b'\r' {
            return None;
        }
        if bytes[i] == b'\\' && i + 1 < n {
            i += 2;
            continue;
        }
        if bytes[i] == quote {
            return Some((String::from(src.get(start..i)?), i + 1));
        }
        i += 1;
    }
    None
}

fn read_rust_string(src: &str, pos: usize) -> Option<(String, usize)> {
    let bytes = src.as_bytes();
    let n = bytes.len();
    if pos >= n {
        return None;
    }
    if bytes[pos] == b'"' {
        return read_escaped_string(src, pos);
    }
    if bytes[pos] == b'r' {
        let mut i = pos + 1;
        let mut hashes = 0usize;
        while i < n && bytes[i] == b'#' {
            hashes += 1;
            i += 1;
        }
        if i >= n || bytes[i] != b'"' {
            return None;
        }
        i += 1;
        let start = i;
        while i < n {
            if bytes[i] == b'"' {
                let mut ok = true;
                for h in 0..hashes {
                    if i + 1 + h >= n || bytes[i + 1 + h] != b'#' {
                        ok = false;
                        break;
                    }
                }
                if ok {
                    return Some((String::from(src.get(start..i)?), i + 1 + hashes));
                }
            }
            i += 1;
        }
    }
    None
}
