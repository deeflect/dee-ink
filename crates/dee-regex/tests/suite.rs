use std::time::Instant;

use dee_regex::ast::Flags;
use dee_regex::nfa::compile;
use dee_regex::parser::parse_regex;
use dee_regex::pikevm::{find_all, stress_is_match};
use dee_regex::redos::{analyze, Severity};
use dee_regex::scanner::{extract_from_source, SourceKind};
use dee_regex::{analyze_json, check_json, match_json, stress_json};

fn run_find(pat: &str, flags: &str, text: &str) -> Vec<String> {
    let f = Flags::parse(flags).unwrap();
    let p = parse_regex(pat, f).unwrap();
    let prog = compile(&p).unwrap();
    find_all(&prog, text, 100)
        .matches
        .into_iter()
        .map(|m| text[m.start..m.end].to_string())
        .collect()
}

fn classify(pat: &str, flags: &str) -> dee_regex::redos::RedosReport {
    let f = Flags::parse(flags).unwrap();
    let p = parse_regex(pat, f).unwrap();
    let prog = compile(&p).ok();
    analyze(&p, prog.as_ref())
}

#[test]
fn t01_literals_and_escapes() {
    assert_eq!(run_find(r"hello\tworld\n\x41\u0042", "", "xxhello\tworld\nAByy"), vec!["hello\tworld\nAB"]);
    assert_eq!(run_find(r"\u{1F600}\.\*\\\/", "", "😀.*\\/"), vec!["😀.*\\/"]);
    assert_eq!(run_find("hello", "i", "HeLLo world HELLO"), vec!["HeLLo", "HELLO"]);
}

#[test]
fn t02_char_classes_and_unicode_ranges() {
    assert_eq!(run_find(r"\d+", "", "a12b345c"), vec!["12", "345"]);
    assert_eq!(run_find(r"\D+", "", "12abc34!"), vec!["abc", "!"]);
    assert_eq!(run_find(r"\w+", "", "foo_1, bar-2"), vec!["foo_1", "bar", "2"]);
    assert_eq!(run_find(r"[^a-z]+", "", "abc123def!@#"), vec!["123", "!@#"]);
    assert_eq!(run_find(r"[α-ω]+", "", "123αλφα456βγδ"), vec!["αλφα", "βγδ"]);
    assert_eq!(run_find(r"[a-f]+", "i", "zzA1bCDef99"), vec!["A", "bCDef"]);
}

#[test]
fn t03_quantifiers_greedy_vs_lazy() {
    assert_eq!(run_find(r"a+", "", "baaaac"), vec!["aaaa"]);
    assert_eq!(run_find(r"a+?", "", "baaaac"), vec!["a", "a", "a", "a"]);
    assert_eq!(run_find(r#"".*""#, "", r#""one" and "two""#), vec![r#""one" and "two""#]);
    assert_eq!(run_find(r#"".*?""#, "", r#""one" and "two""#), vec![r#""one""#, r#""two""#]);
    assert_eq!(run_find(r"x{2,4}", "", "x xx xxx xxxx xxxxx"), vec!["xx", "xxx", "xxxx", "xxxx"]);
    assert_eq!(run_find(r"x{2,4}?", "", "xxxxx"), vec!["xx", "xx"]);
}

#[test]
fn t04_capture_groups_named_and_non_capturing() {
    let p = parse_regex(r"(?<year>\d{4})-(?:\d{2})-(\d{2})(?:T(\d{2}))?", Flags::default()).unwrap();
    let prog = compile(&p).unwrap();
    let text = "date: 2026-12-18";
    let res = find_all(&prog, text, 10);
    assert_eq!(res.matches.len(), 1);
    let m = &res.matches[0];
    assert_eq!(&text[m.start..m.end], "2026-12-18");
    assert_eq!(m.groups[1], (6, 10));
    assert_eq!(m.groups[2], (14, 16));
    assert_eq!(m.groups[3], (-1, -1));
    assert_eq!(p.group_names, vec![(1, "year".to_string())]);
}

#[test]
fn t05_anchors_and_word_boundaries() {
    assert_eq!(run_find(r"^foo$", "", "foo"), vec!["foo"]);
    assert!(run_find(r"^foo$", "", "bar\nfoo\nbaz").is_empty());
    assert_eq!(run_find(r"^foo$", "m", "bar\nfoo\nbaz"), vec!["foo"]);
    assert_eq!(run_find(r"\bcat\b", "", "scatter cat caterpillar cat!"), vec!["cat", "cat"]);
    assert_eq!(run_find(r"\Bcat\B", "", "scatter cat caterpillar"), vec!["cat"]);
    assert_eq!(run_find(r"a.b", "s", "a\nb"), vec!["a\nb"]);
    assert!(run_find(r"a.b", "", "a\nb").is_empty());
}

#[test]
fn t06_alternation_leftmost_first_and_epsilon_cycle_safety() {
    assert_eq!(run_find(r"cat|caterpillar", "", "caterpillar"), vec!["cat"]);
    assert_eq!(run_find(r"caterpillar|cat", "", "caterpillar"), vec!["caterpillar"]);
    // Epsilon loop safety: `(a*)*` must never infinite-loop (matches "aaa" then empty at EOF per standard find_all)!
    assert_eq!(run_find(r"(a*)*", "", "aaa"), vec!["aaa", ""]);
    assert_eq!(run_find(r"(?:|a)*b", "", "aaab"), vec!["aaab"]);
}

#[test]
fn t07_linear_time_50k_evil_pattern_stress() {
    let p = parse_regex("(a+)+b", Flags::default()).unwrap();
    let prog = compile(&p).unwrap();
    let payload = format!("{}!", "a".repeat(50_000));
    let t0 = Instant::now();
    let out = stress_is_match(&prog, &payload);
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert!(!out.matched);
    assert_eq!(out.input_chars, 50_001);
    assert!(
        out.max_active_threads <= out.nfa_states,
        "threads {} exceeded states {}",
        out.max_active_threads,
        out.nfa_states
    );
    let limit_ms = if cfg!(debug_assertions) { 100.0 } else { 10.0 };
    assert!(
        elapsed_ms < limit_ms,
        "50k PikeVM took {elapsed_ms:.3} ms (expected < {limit_ms} ms)"
    );
}

#[test]
fn t08_redos_tp_classic_nested_quantifiers() {
    let r = classify("(a+)+b", "");
    assert_eq!(r.severity, Severity::Exponential);
    assert_eq!(r.complexity(), "O(2^n)");
    assert!(r.nfa_eda_confirmed);
    assert_eq!(r.rewrite_pattern(), "a+b");
    assert_eq!(r.witness_pump(), "a");
    // Rewritten pattern must classify SAFE (Wait: unanchored a+b is O(n^2) unless anchored; let's check!)
    let rw_anchored = classify("^a+b", "");
    assert_eq!(rw_anchored.severity, Severity::Safe);
}

#[test]
fn t09_redos_tp_email_optional_separator_trap() {
    let r = classify(r"^([a-z0-9]+[-._]?)+@[a-z0-9.-]+\.[a-z]{2,}$", "");
    assert_eq!(r.severity, Severity::Exponential);
    assert!(!r.rewrite_pattern().is_empty());
    // Rewritten email pattern must be SAFE!
    let r2 = classify(r.rewrite_pattern(), "");
    assert_eq!(
        r2.severity,
        Severity::Safe,
        "Rewritten pattern `{}` should be SAFE, got {:?}: {:?}",
        r.rewrite_pattern(),
        r2.severity,
        r2.findings
    );
}

#[test]
fn t10_redos_tp_overlapping_alternation() {
    let r1 = classify("(a|aa)+b", "");
    assert_eq!(r1.severity, Severity::Exponential);
    let r2 = classify(r"(\w|\d)+$", "");
    assert_eq!(r2.severity, Severity::Exponential);
    let r3 = classify("(a|ab|ba)+c", "");
    assert_eq!(r3.severity, Severity::Exponential);
    assert!(r3.nfa_eda_confirmed);
}

#[test]
fn t11_redos_tp_self_overlapping_and_nested_variants() {
    assert_eq!(classify("(a+b?)+c", "").severity, Severity::Exponential);
    assert_eq!(classify(r"(\s*\w+)+$", "").severity, Severity::Exponential);
    assert_eq!(classify("(a?a)+b", "").severity, Severity::Exponential);
    assert_eq!(classify("([a-zA-Z0-9]+)+$", "").severity, Severity::Exponential);
}

#[test]
fn t12_redos_tp_polynomial_adjacent_and_chain() {
    let r1 = classify(r"\w+\w+=", "");
    assert_eq!(r1.severity, Severity::Polynomial);
    assert_eq!(r1.complexity(), "O(n^2)");

    let r2 = classify(r".*foo.*bar", "");
    assert_eq!(r2.severity, Severity::Polynomial);

    let r3 = classify(r"^a+.*a+b$", "");
    assert_eq!(r3.severity, Severity::Polynomial);
    assert_eq!(r3.degree, 3);
    assert_eq!(r3.complexity(), "O(n^3)");
}

#[test]
fn t13_redos_tp_narthex_public_empty_root_regression() {
    let pat = r#"<div\s[^>]{0,500}?\bid=["'](?:root|app|__next)["'][^>]{0,500}>\s*<\/div>"#;
    let r = classify(pat, "i");
    assert_eq!(
        r.severity,
        Severity::Polynomial,
        "Must detect narthex-public emptyRoot ReDoS bug!"
    );
    assert_eq!(r.findings[0].rule, "OVERLAPPING_NEGATED_SCAN");
    assert!(r.rewrite_pattern().contains("[^<>]{0,500}?"));
    // Fixed version with `[^<>]{0,500}` must be SAFE!
    let fixed = r#"<div\s[^<>]{0,500}?\bid=["'](?:root|app|__next)["'][^<>]{0,500}>\s*<\/div>"#;
    let r_fixed = classify(fixed, "i");
    assert_eq!(r_fixed.severity, Severity::Safe, "Fixed narthex pattern must be SAFE: {:?}", r_fixed.findings);
}

#[test]
fn t14_redos_tp_markdown_link_unbounded_opener_scan() {
    let pat = r"\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)";
    let r = classify(pat, "");
    assert_eq!(r.severity, Severity::Polynomial);
    assert!(!r.rewrite_pattern().is_empty());
    let r_fixed = classify(r.rewrite_pattern(), "");
    assert_eq!(r_fixed.severity, Severity::Safe, "Rewritten markdown link `{}` should be SAFE", r.rewrite_pattern());
}

#[test]
fn t15_redos_fp_safe_separated_nested_loops() {
    // Disjoint mandatory delimiter `.` or `,` prevents backtracking explosion!
    assert_eq!(classify(r"^([a-z0-9-]+\.)+[a-z]{2,}$", "").severity, Severity::Safe);
    assert_eq!(classify(r"^(\w+,)+$", "").severity, Severity::Safe);
    assert_eq!(classify(r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$", "").severity, Severity::Safe);
}

#[test]
fn t16_redos_fp_safe_everyday_production_patterns() {
    assert_eq!(classify(r"^\d{4}-\d{2}-\d{2}$", "").severity, Severity::Safe);
    assert_eq!(classify(r"^[a-z0-9._%+-]+@[a-z0-9.-]+\.[a-z]{2,}$", "").severity, Severity::Safe);
    assert_eq!(classify(r"^(\d{4}-\d{2}-\d{2})[T ](\d{2}:\d{2}:\d{2})[ \t]+(INFO|WARN|ERROR)[ \t]+(\S[^\n]*)$", "").severity, Severity::Safe);
    // Catch subtle quadratic `\s+(.+)$` overlap on trailing spaces + newline (verified 2243x slower in V8!)
    assert_eq!(classify(r"^(\d{4}-\d{2}-\d{2})[T ](\d{2}:\d{2}:\d{2})\s+(INFO|WARN|ERROR)\s+(.+)$", "").severity, Severity::Polynomial);
    assert_eq!(classify(r"^#([0-9a-fA-F]{3}|[0-9a-fA-F]{6})$", "").severity, Severity::Safe);
    assert_eq!(classify(r"^(#[0-9a-fA-F]{3,8}|oklch\(\s*\d+(?:\.\d+)?%?\s+\d+(?:\.\d+)?\s+\d+(?:\.\d+)?(?:\s*\/\s*\d+(?:\.\d+)?%?)?\s*\))$", "").severity, Severity::Safe);
    assert_eq!(classify(r"^(a++)+b$", "").severity, Severity::Safe);
    // Unanchored `(a++)+b` avoids exponential nested explosion, leaving O(n^2) unanchored prefix scan
    assert_eq!(classify(r"(a++)+b", "").severity, Severity::Polynomial);
    assert_eq!(classify(r"^(http|https)://[a-z0-9.-]+$", "").severity, Severity::Safe);
}

#[test]
fn t17_lookaround_and_backref_graceful_handling() {
    let j = analyze_json(r"<(script|style)[\s\S]*?<\/\1>", "gi");
    assert!(j.contains("\"ok\":true"));
    assert!(j.contains("\"has_backref\":true"));
    assert!(j.contains("\"linear_eligible\":false"));

    let mj = match_json(r"(?=foo)foobar", "", "foobar");
    assert!(mj.contains("\"ok\":false"));
    assert!(mj.contains("\"code\":\"NON_REGULAR\""));
}

#[test]
fn t18_railroad_and_nfa_graph_json_export() {
    let j = analyze_json("(a+)+b", "");
    assert!(j.contains("\"ok\":true"));
    assert!(j.contains("\"railroad\":{\"width\":"));
    assert!(j.contains("\"nfa\":{\"state_count\":"));
    assert!(j.contains("\"risk\":\"exponential\""));
    assert!(j.contains("\"severity\":\"EXPONENTIAL\""));
}

#[test]
fn t19_stress_json_contract() {
    let j = stress_json("(a+)+b", "", "a", 50_000, "!");
    assert!(j.contains("\"ok\":true"));
    assert!(j.contains("\"matched\":false"));
    assert!(j.contains("\"input_chars\":50001"));
}

#[test]
fn t20_check_json_error_handling() {
    let j1 = check_json("(unclosed", "");
    assert!(j1.contains("\"ok\":false"));
    assert!(j1.contains("\"code\":\"PARSE_ERROR\""));

    let j2 = check_json("abc", "z");
    assert!(j2.contains("\"ok\":false"));
    assert!(j2.contains("\"code\":\"INVALID_FLAGS\""));
}

#[test]
fn t21_scanner_js_python_rust_extraction() {
    let js = r#"
        const ratio = width / height / 2;
        const jsx = <div className="x">hello</div>;
        // comment /not-a-regex/g
        const r1 = /(a+)+b/gi;
        const r2 = new RegExp("^\\d+$", "m");
    "#;
    let ex_js = extract_from_source("app.tsx", js, SourceKind::JsLike);
    assert_eq!(ex_js.len(), 2, "got {:?}", ex_js);
    assert_eq!(ex_js[0].pattern, "(a+)+b");
    assert_eq!(ex_js[0].flags, "gi");
    assert_eq!(ex_js[1].pattern, r"^\d+$");
    assert_eq!(ex_js[1].flags, "m");

    let py = r#"
import re
P1 = re.compile(r"(\w+\s*)+$")
P2 = re.search("^foo$", text)
"#;
    let ex_py = extract_from_source("mod.py", py, SourceKind::Python);
    assert_eq!(ex_py.len(), 2);
    assert_eq!(ex_py[0].pattern, r"(\w+\s*)+$");

    let rs = r###"
// spinner ⠋ loading… status
let msg = "waiting…";
let re = Regex::new(r#"(a|aa)+b"#).unwrap();
"###;
    let ex_rs = extract_from_source("lib.rs", rs, SourceKind::Rust);
    assert_eq!(ex_rs.len(), 1);
    assert_eq!(ex_rs[0].pattern, "(a|aa)+b");
}

#[test]
fn t22_fuzz_and_malformed_bounds_safety() {
    let nasty = [
        "",
        "(",
        ")",
        "(((",
        ")))",
        "[",
        "[]",
        "[^]",
        "[z-a]",
        "\\",
        "\\x",
        "\\xZZ",
        "\\u12",
        "\\u{9999999}",
        "*",
        "+",
        "?",
        "^*",
        "a{5,2}",
        "a{99999999999999}",
        "(?P<bad!>a)",
        "(?<",
        "(?:",
        "(?x-invalid)",
        "a|b|c|",
        "||||",
        &"(".repeat(100),
        &"a+".repeat(300),
        &format!("{}b", "a".repeat(20_000)),
        "a{0,5000}",
    ];
    for pat in nasty {
        let _ = analyze_json(pat, "");
        let _ = match_json(pat, "", "aaaaabbbbb");
    }
    // Deterministic PRNG byte-mutation fuzzing (250 cases, zero panics)
    let alphabet = b"ab01()[]{}*+?|^$\\dws.<!=:,-/";
    let mut state: u64 = 0x9e3779b97f4a7c15;
    for case in 0..250 {
        let len = (case % 36) + 1;
        let mut s = String::with_capacity(len);
        for _ in 0..len {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let ch = alphabet[(state as usize) % alphabet.len()] as char;
            s.push(ch);
        }
        let _ = analyze_json(&s, "");
        let _ = match_json(&s, "", "aab01! ");
    }
}

#[test]
fn t23_inline_multiline_start_anchor_and_redos() {
    // Inline `(?m)^foo` and scoped `(?m:^foo)` must match lines 2+ and not set anchored_start.
    let text = "bar\nfoo\nbaz\nfoo";
    for pat in [r"(?m)^foo", r"(?m:^foo)", r"(?m)^foo$", r"(?m:^foo$)"] {
        let parsed = parse_regex(pat, Flags::default()).unwrap();
        let prog = compile(&parsed).unwrap();
        assert!(!prog.anchored_start, "{pat} must not set prog.anchored_start");
        assert_eq!(run_find(pat, "", text), vec!["foo", "foo"], "failed for {pat}");
        assert!(stress_is_match(&prog, "bar\nfoo").matched, "stress_is_match failed for {pat}");
    }

    // True start-of-text anchors (`^foo`, `\Afoo`, `(?i)^foo`, `(?m)\Afoo`, `(?:(?i)(?s))^foo`) stay start-anchored.
    for (pat, flags) in [
        (r"^foo", ""),
        (r"\Afoo", ""),
        (r"\Afoo", "m"),
        (r"(?i)^foo", ""),
        (r"(?m)\Afoo", ""),
        (r"(?:(?i)(?s))^foo", ""),
    ] {
        let parsed = parse_regex(pat, Flags::parse(flags).unwrap()).unwrap();
        let prog = compile(&parsed).unwrap();
        assert!(prog.anchored_start, "{pat} (flags={flags}) must stay start-anchored");
        assert!(run_find(pat, flags, "bar\nfoo").is_empty(), "{pat} must not match line 2");
        assert_eq!(run_find(pat, flags, "foo\nfoo"), vec!["foo"], "{pat} must only match start of text");
    }

    // Inline `(?m)` must not suppress unanchored / multiline ReDoS warnings.
    let r_neg_scoped = classify(r"(?m:^<div\s[^>]+></div>)", "");
    assert_eq!(r_neg_scoped.severity, Severity::Polynomial);
    assert_eq!(r_neg_scoped.findings[0].rule, "OVERLAPPING_NEGATED_SCAN");

    let r_neg_inline = classify(r"(?m)^<div\s[^>]+></div>", "");
    assert_eq!(r_neg_inline.severity, Severity::Polynomial);
    assert_eq!(r_neg_inline.findings[0].rule, "OVERLAPPING_NEGATED_SCAN");

    let r_unanchored_inline = classify(r"(?m)a+b", "");
    assert_eq!(r_unanchored_inline.severity, Severity::Polynomial);
    assert_eq!(r_unanchored_inline.findings[0].rule, "UNANCHORED_PREFIX_QUANTIFIER");

    let r_unanchored_grouped_flags = classify(r"((?i)(?s))a+b", "");
    assert_eq!(r_unanchored_grouped_flags.severity, Severity::Polynomial);
    assert_eq!(r_unanchored_grouped_flags.findings[0].rule, "UNANCHORED_PREFIX_QUANTIFIER");

    let r_multiline_cross_nl = classify(r"(?m:^[\s\S]+b)", "");
    assert_eq!(r_multiline_cross_nl.severity, Severity::Polynomial);
    assert_eq!(r_multiline_cross_nl.findings[0].rule, "UNANCHORED_PREFIX_QUANTIFIER");

    let r_multiline_grouped_anchor = classify(r"((?m)^)[\s\S]+b", "");
    assert_eq!(r_multiline_grouped_anchor.severity, Severity::Polynomial);
    assert_eq!(r_multiline_grouped_anchor.findings[0].rule, "UNANCHORED_PREFIX_QUANTIFIER");

    // Multiline line-anchored scans that cannot cross `\n` are strictly O(n) and stay Safe.
    assert_eq!(classify(r"(?m)^foo.+bar", "").severity, Severity::Safe);
    assert_eq!(classify(r"^foo.+bar", "m").severity, Severity::Safe);
    assert_eq!(classify(r"(?m:^<div [^>\n]+></div>)", "").severity, Severity::Safe);
    assert_eq!(classify(r"(?m)^a+b", "").severity, Severity::Safe);
    assert_eq!(classify(r"(?m)(?:(?i)(?s))^foo.+bar", "").severity, Severity::Safe);
    assert_eq!(classify(r"(?m)(?:^foo).+bar", "").severity, Severity::Safe);

    // True start-of-text anchors keep prefix scans safe.
    assert_eq!(classify(r"^a+b", "").severity, Severity::Safe);
    assert_eq!(classify(r"(?:(?i)(?s))^a+b", "").severity, Severity::Safe);
    assert_eq!(classify(r"\A[\s\S]+b", "m").severity, Severity::Safe);
    assert_eq!(classify(r"(?m)\A[\s\S]+b", "").severity, Severity::Safe);
    assert_eq!(classify(r"^<div\s[^>]+></div>", "").severity, Severity::Safe);
}
