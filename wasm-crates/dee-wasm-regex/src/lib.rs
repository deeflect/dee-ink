mod ast;
mod explain;
mod parser;
mod vm;

use crate::explain::explain_pattern;
use crate::parser::parse_pattern;
use crate::vm::{Match, Program};

static mut RESULT: Vec<u8> = Vec::new();

#[no_mangle]
pub extern "C" fn alloc(len: usize) -> *mut u8 {
    if len == 0 {
        return core::ptr::NonNull::<u8>::dangling().as_ptr();
    }
    let Ok(layout) = std::alloc::Layout::from_size_align(len, 1) else {
        return core::ptr::null_mut();
    };
    unsafe { std::alloc::alloc(layout) }
}

#[no_mangle]
pub extern "C" fn dealloc(ptr: *mut u8, len: usize) {
    if ptr.is_null() || len == 0 {
        return;
    }
    if let Ok(layout) = std::alloc::Layout::from_size_align(len, 1) {
        unsafe { std::alloc::dealloc(ptr, layout) };
    }
}

#[no_mangle]
pub extern "C" fn result_ptr() -> *const u8 {
    unsafe {
        let buf = core::ptr::addr_of!(RESULT);
        (*buf).as_ptr()
    }
}

#[no_mangle]
pub extern "C" fn result_len() -> usize {
    unsafe {
        let buf = core::ptr::addr_of!(RESULT);
        (*buf).len()
    }
}

#[no_mangle]
pub extern "C" fn wasm_run(ptr: *const u8, len: usize, opt_ptr: *const u8, opt_len: usize) {
    let text_bytes = if ptr.is_null() || len == 0 {
        &[]
    } else {
        unsafe { core::slice::from_raw_parts(ptr, len) }
    };
    let pat_bytes = if opt_ptr.is_null() || opt_len == 0 {
        &[]
    } else {
        unsafe { core::slice::from_raw_parts(opt_ptr, opt_len) }
    };

    let text = String::from_utf8_lossy(text_bytes);
    let pattern = String::from_utf8_lossy(pat_bytes);
    let json = run_regex(&text, &pattern);

    unsafe {
        let buf = core::ptr::addr_of_mut!(RESULT);
        (*buf) = json.into_bytes();
    }
}

pub fn run_regex(text: &str, pattern: &str) -> String {
    let parsed = match parse_pattern(pattern) {
        Ok(p) => p,
        Err(err) => return format_error("invalid_regex", &err.format()),
    };

    let program = match Program::compile(&parsed) {
        Ok(p) => p,
        Err(err) => return format_error("invalid_regex", &err.format()),
    };

    let search = program.find_all(text);
    let notes = explain_pattern(&parsed);
    let states = program.state_count();

    let count = search.matches.len();
    let match_label = if search.truncated {
        format!("{count} matches (limit reached)")
    } else if count == 1 {
        "1 match".to_string()
    } else {
        format!("{count} matches")
    };
    let title = format!("{match_label} · {states} NFA states · ReDoS-safe");

    let mut flag_str = String::new();
    if parsed.flags.case_insensitive {
        flag_str.push('i');
    }
    if parsed.flags.multiline {
        flag_str.push('m');
    }
    let description = format!(
        "Linear-time PikeVM · pattern /{}/{}",
        parsed.source, flag_str
    );

    let output = format_matches_output(&search.matches);

    let mut out = String::with_capacity(256 + output.len());
    out.push_str("{\"ok\":true,\"item\":{\"title\":");
    push_json_str(&mut out, &title);
    out.push_str(",\"description\":");
    push_json_str(&mut out, &description);
    out.push_str(",\"output\":");
    push_json_str(&mut out, &output);
    out.push_str(",\"notes\":[");
    for (i, note) in notes.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_json_str(&mut out, note);
    }
    out.push_str("],\"matches\":[");
    for (i, m) in search.matches.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str("{\"start\":");
        out.push_str(&m.start.to_string());
        out.push_str(",\"end\":");
        out.push_str(&m.end.to_string());
        out.push_str(",\"text\":");
        push_json_str(&mut out, &m.text);
        out.push_str(",\"groups\":[");
        for (gi, g) in m.groups.iter().enumerate() {
            if gi > 0 {
                out.push(',');
            }
            push_json_str(&mut out, g);
        }
        out.push_str("]}");
    }
    out.push_str("]}}");
    out
}

fn format_matches_output(matches: &[Match]) -> String {
    if matches.is_empty() {
        return "No matches found.".to_string();
    }
    let mut lines = Vec::with_capacity(matches.len());
    for (idx, m) in matches.iter().enumerate() {
        let mut line = format!(
            "#{} [{}..{}] \"{}\"",
            idx + 1,
            m.start,
            m.end,
            escape_display(&m.text)
        );
        if !m.groups.is_empty() {
            line.push_str(" (");
            for (gi, g) in m.groups.iter().enumerate() {
                if gi > 0 {
                    line.push_str(", ");
                }
                line.push_str(&format!("${}=\"{}\"", gi + 1, escape_display(g)));
            }
            line.push(')');
        }
        lines.push(line);
    }
    lines.join("\n")
}

fn escape_display(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            other => out.push(other),
        }
    }
    out
}

fn format_error(code: &str, message: &str) -> String {
    let mut out = String::with_capacity(64 + code.len() + message.len());
    out.push_str("{\"ok\":false,\"error\":{\"code\":");
    push_json_str(&mut out, code);
    out.push_str(",\"message\":");
    push_json_str(&mut out, message);
    out.push_str("}}");
    out
}

fn push_json_str(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x08' => out.push_str("\\b"),
            '\x0C' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use core::fmt::Write;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            other => out.push(other),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn exec(text: &str, pattern: &str) -> Vec<Match> {
        let parsed = parse_pattern(pattern).expect("pattern should parse");
        let prog = Program::compile(&parsed).expect("pattern should compile");
        prog.find_all(text).matches
    }

    #[test]
    fn redos_evil_patterns_finish_instantly() {
        let evil1 = format!("{}!", "a".repeat(40));
        let t0 = Instant::now();
        let m1 = exec(&evil1, "(a+)+$");
        let d1 = t0.elapsed();
        assert!(m1.is_empty());
        assert!(d1.as_millis() < 50, "took {d1:?}");

        let evil2 = format!("{}c", "a".repeat(35));
        let t1 = Instant::now();
        let m2 = exec(&evil2, "(a+)+b");
        let d2 = t1.elapsed();
        assert!(m2.is_empty());
        assert!(d2.as_millis() < 50, "took {d2:?}");

        let evil3 = format!("{}c", "a".repeat(40));
        let t2 = Instant::now();
        let m3 = exec(&evil3, "(a*)*b");
        let d3 = t2.elapsed();
        assert!(m3.is_empty());
        assert!(d3.as_millis() < 50, "took {d3:?}");
    }

    #[test]
    fn captures_and_non_capturing_groups() {
        let matches = exec(
            "2026-12-19 and 2025-01-05",
            r"(?:(\d{4})-(\d{2})-(\d{2}))",
        );
        assert_eq!(matches.len(), 2);
        assert_eq!(matches[0].start, 0);
        assert_eq!(matches[0].end, 10);
        assert_eq!(matches[0].text, "2026-12-19");
        assert_eq!(matches[0].groups, vec!["2026", "12", "19"]);
        assert_eq!(matches[1].text, "2025-01-05");
        assert_eq!(matches[1].groups, vec!["2025", "01", "05"]);

        // Optional unmatched capture group returns empty string in groups array.
        let opt = exec("cat", "(c)(a)?(z)?(t)");
        assert_eq!(opt.len(), 1);
        assert_eq!(opt[0].groups, vec!["c", "a", "", "t"]);
    }

    #[test]
    fn character_classes_and_shorthands() {
        let m = exec("foo_bar-123 !@# baz-9", r"[a-z0-9_-]+");
        let texts: Vec<&str> = m.iter().map(|x| x.text.as_str()).collect();
        assert_eq!(texts, vec!["foo_bar-123", "baz-9"]);

        // Negated class and shorthands inside [...]
        let neg = exec("a1 b2\tc3", r"[^\s\d]+");
        let neg_texts: Vec<&str> = neg.iter().map(|x| x.text.as_str()).collect();
        assert_eq!(neg_texts, vec!["a", "b", "c"]);

        // Outside shorthands \d \D \w \W \s \S
        assert_eq!(exec("a1_!", r"\d")[0].text, "1");
        assert_eq!(exec("12a", r"\D")[0].text, "a");
        assert_eq!(exec("!a_1", r"\w+")[0].text, "a_1");
        assert_eq!(exec("ab!cd", r"\W")[0].text, "!");
        assert_eq!(exec("a \tb", r"\s+")[0].text, " \t");
        assert_eq!(exec("  hi ", r"\S+")[0].text, "hi");
    }

    #[test]
    fn quantifiers_greedy_lazy_and_counted() {
        assert_eq!(exec("<b>one</b><b>two</b>", "<.+>")[0].text, "<b>one</b><b>two</b>");
        let lazy = exec("<b>one</b><b>two</b>", "<.+?>");
        let lazy_texts: Vec<&str> = lazy.iter().map(|x| x.text.as_str()).collect();
        assert_eq!(lazy_texts, vec!["<b>", "</b>", "<b>", "</b>"]);

        assert_eq!(exec("aaa", "a*?")[0].text, "");
        assert_eq!(exec("aa", "a??")[0].text, "");
        assert_eq!(exec("aaaaa", "a{2,4}")[0].text, "aaaa");
        assert_eq!(exec("aaaaa", "a{2,4}?")[0].text, "aa");
        assert_eq!(exec("aaaaa", "a{3}")[0].text, "aaa");
        assert_eq!(exec("aaaaa", "a{3,}")[0].text, "aaaaa");
    }

    #[test]
    fn alternation_leftmost_first() {
        assert_eq!(exec("ab", "a|ab")[0].text, "a");
        assert_eq!(exec("ab", "ab|a")[0].text, "ab");
        let m = exec("cat dog bird", "cat|bird");
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].text, "cat");
        assert_eq!(m[1].text, "bird");
    }

    #[test]
    fn anchors_multiline_and_word_boundaries() {
        let text = "alpha\nbeta\ngamma";
        assert_eq!(exec(text, r"^\w+$").len(), 0);
        let ml = exec(text, r"/^\w+$/m");
        let ml_texts: Vec<&str> = ml.iter().map(|x| x.text.as_str()).collect();
        assert_eq!(ml_texts, vec!["alpha", "beta", "gamma"]);

        let inline_ml = exec(text, r"(?m)^\w+$");
        assert_eq!(inline_ml.len(), 3);

        let wb = exec("cat scatter bobcat cat!", r"\bcat\b");
        assert_eq!(wb.len(), 2);
        assert_eq!(wb[0].start, 0);
        assert_eq!(wb[1].start, 19);

        let nwb = exec("cat scatter", r"\Bcat\B");
        assert_eq!(nwb.len(), 1);
        assert_eq!(nwb[0].start, 5);
    }

    #[test]
    fn case_insensitive_flags() {
        let m1 = exec("Hello WORLD hello", "/hello/i");
        assert_eq!(m1.len(), 2);
        assert_eq!(m1[0].text, "Hello");
        assert_eq!(m1[1].text, "hello");

        let m2 = exec("AbC abc", "(?i)[a-z]+");
        assert_eq!(m2.len(), 2);
        assert_eq!(m2[0].text, "AbC");

        let m3 = exec("AbC abc", "(?i:ab)c");
        assert_eq!(m3.len(), 1);
        assert_eq!(m3[0].text, "abc");
    }

    #[test]
    fn escapes_and_wildcard() {
        let m = exec("a.b*c+d?e(f)[g]{h}^i$j|k/l\\m\t\n\r", r"a\.b\*c\+d\?e\(f\)\[g\]\{h\}\^i\$j\|k\/l\\m\t\n\r");
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].start, 0);

        let lines = exec("abc\ndef", ".+");
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "abc");
        assert_eq!(lines[1].text, "def");
    }

    #[test]
    fn unicode_text_and_char_offsets() {
        let text = "🚀 café 日本語 café!";
        let m = exec(text, "/café/i");
        assert_eq!(m.len(), 2);
        // '🚀' is char 0, ' ' is char 1, "café" is chars 2..6
        assert_eq!(m[0].start, 2);
        assert_eq!(m[0].end, 6);
        assert_eq!(m[0].text, "café");
        // ' ' (6), '日' (7), '本' (8), '語' (9), ' ' (10), "café" (11..15)
        assert_eq!(m[1].start, 11);
        assert_eq!(m[1].end, 15);
    }

    #[test]
    fn invalid_patterns_return_structured_errors() {
        let cases = [
            "",
            "//",
            "(abc",
            "abc)",
            "[a-z",
            "[]",
            "[z-a]",
            "*abc",
            "a**",
            "a{5,2}",
            "a{201}",
            r"abc\",
            r"(?=foo)",
            r"(a)\1",
            "(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)(k)(l)(m)(n)(o)(p)(q)",
        ];
        for pat in cases {
            let res = run_regex("test", pat);
            assert!(
                res.contains("\"ok\":false")
                    && res.contains("\"code\":\"invalid_regex\"")
                    && res.contains("Position "),
                "expected error for pattern `{pat}`, got: {res}"
            );
        }
    }

    #[test]
    fn json_output_and_explainer_notes() {
        let json = run_regex("Order #42 and #99", r"/#(\d+)/i");
        assert!(json.contains("\"ok\":true"));
        assert!(json.contains("2 matches"));
        assert!(json.contains("NFA states · ReDoS-safe"));
        assert!(json.contains("Linear-time PikeVM · pattern /#(\\\\d+)/i"));
        assert!(json.contains("Flags: case-insensitive (i)"));
        assert!(json.contains("Capture group #1:"));
        assert!(json.contains("\"groups\":[\"42\"]"));
        assert!(json.contains("\"groups\":[\"99\"]"));

        let none = run_regex("hello", "xyz");
        assert!(none.contains("0 matches"));
        assert!(none.contains("\"output\":\"No matches found.\""));
    }

    #[test]
    fn match_limit_caps_at_200() {
        let text = "a".repeat(250);
        let parsed = parse_pattern("a").unwrap();
        let prog = Program::compile(&parsed).unwrap();
        let res = prog.find_all(&text);
        assert_eq!(res.matches.len(), 200);
        assert!(res.truncated);
    }

    #[test]
    fn edge_cases_empty_and_escaped_slash_and_nfa_cap() {
        let empty = exec("", "^$");
        assert_eq!(empty.len(), 1);
        assert_eq!(empty[0].start, 0);
        assert_eq!(empty[0].end, 0);

        let url = exec("see https://dee.ink/tools now", r"/https?:\/\/([\w.-]+)/i");
        assert_eq!(url.len(), 1);
        assert_eq!(url[0].text, "https://dee.ink");
        assert_eq!(url[0].groups, vec!["dee.ink"]);

        let back = exec("abc", "(a|ab)c");
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].text, "abc");
        assert_eq!(back[0].groups, vec!["ab"]);

        let huge = run_regex("a", "((a{100}){100})");
        assert!(huge.contains("\"ok\":false"));
        assert!(huge.contains("4096 NFA states"));
    }

    #[test]
    fn nested_empty_repeats_and_huge_classes_fail_fast() {
        for pattern in [
            "(?:(?:(?:(?:){200}){200}){200}){200}".to_string(),
            format!("[{}]{{200}}", "a".repeat(100_000)),
        ] {
            let t0 = Instant::now();
            let parsed = parse_pattern(&pattern).expect("pattern should parse");
            assert!(Program::compile(&parsed).is_err(), "{}", &pattern[..20]);
            assert!(t0.elapsed().as_millis() < 1000);
        }
        assert!(Program::compile(&parse_pattern("(?:ab){200}").unwrap()).is_ok());
    }
}
