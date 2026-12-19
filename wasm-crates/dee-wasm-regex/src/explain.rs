use crate::ast::{AssertKind, Ast, CharClass, ParsedPattern, Shorthand};

const MAX_NOTES: usize = 120;

pub fn explain_pattern(parsed: &ParsedPattern) -> Vec<String> {
    let mut notes = Vec::new();

    let mut flag_desc = Vec::new();
    if parsed.flags.case_insensitive {
        flag_desc.push("case-insensitive (i)");
    }
    if parsed.flags.multiline {
        flag_desc.push("multiline anchors (m)");
    }
    if !flag_desc.is_empty() {
        notes.push(format!("Flags: {}", flag_desc.join(", ")));
    }

    explain_node(&parsed.ast, 0, &mut notes);

    if notes.is_empty() {
        notes.push("Match empty string".to_string());
    }
    notes
}

fn push_note(notes: &mut Vec<String>, depth: usize, text: String) {
    if notes.len() >= MAX_NOTES {
        return;
    }
    if depth == 0 {
        notes.push(text);
    } else {
        let indent = "  ".repeat(depth);
        notes.push(format!("{indent}↳ {text}"));
    }
}

fn explain_node(ast: &Ast, depth: usize, notes: &mut Vec<String>) {
    if notes.len() >= MAX_NOTES {
        return;
    }

    match ast {
        Ast::Empty => push_note(notes, depth, "Match empty string".to_string()),
        Ast::Literal { ch, ci } => {
            let suffix = if *ci { " (case-insensitive)" } else { "" };
            push_note(
                notes,
                depth,
                format!("Match literal \"{}\"{suffix}", format_char(*ch)),
            );
        }
        Ast::Any => push_note(notes, depth, "Match any character except newline (.)".to_string()),
        Ast::Shorthand(sh) => push_note(notes, depth, explain_shorthand(*sh).to_string()),
        Ast::Class(cls) => push_note(notes, depth, explain_class(cls)),
        Ast::Assert(kind) => push_note(notes, depth, explain_assert(*kind).to_string()),
        Ast::FlagChange { label } => {
            push_note(notes, depth, format!("Update inline flags {label}"));
        }
        Ast::Concat(items) => {
            let mut i = 0;
            while i < items.len() && notes.len() < MAX_NOTES {
                if let Ast::Literal { ci, .. } = items[i] {
                    let mut buf = String::new();
                    while i < items.len() {
                        if let Ast::Literal { ch, ci: next_ci } = items[i] {
                            if next_ci == ci {
                                buf.push_str(&format_char(ch));
                                i += 1;
                                continue;
                            }
                        }
                        break;
                    }
                    let suffix = if ci { " (case-insensitive)" } else { "" };
                    push_note(notes, depth, format!("Match literal \"{buf}\"{suffix}"));
                } else {
                    explain_node(&items[i], depth, notes);
                    i += 1;
                }
            }
        }
        Ast::Alt(branches) => {
            let summaries: Vec<String> = branches.iter().map(summarize_inline).collect();
            if summaries.iter().all(|s| s.len() <= 40) && branches.len() <= 4 {
                push_note(
                    notes,
                    depth,
                    format!("Match either: {}", summaries.join(" OR ")),
                );
            } else {
                push_note(
                    notes,
                    depth,
                    format!("Match any of {} alternatives:", branches.len()),
                );
                for (idx, branch) in branches.iter().enumerate() {
                    push_note(notes, depth + 1, format!("Option {}:", idx + 1));
                    explain_node(branch, depth + 2, notes);
                }
            }
        }
        Ast::Group { index, body } => {
            let header = match index {
                Some(g) => format!("Capture group #{g}:"),
                None => "Non-capturing group:".to_string(),
            };
            let inline = summarize_inline(body);
            if is_simple(body) && inline.len() <= 60 {
                push_note(notes, depth, format!("{header} {inline}"));
            } else {
                push_note(notes, depth, header);
                explain_node(body, depth + 1, notes);
            }
        }
        Ast::Repeat {
            body,
            min,
            max,
            lazy,
        } => {
            let quant = describe_quantifier(*min, *max, *lazy);
            if is_simple(body) {
                push_note(notes, depth, format!("{} — {quant}", summarize_inline(body)));
            } else {
                push_note(notes, depth, format!("Repeat {quant}:"));
                explain_node(body, depth + 1, notes);
            }
        }
    }
}

fn is_simple(ast: &Ast) -> bool {
    match ast {
        Ast::Empty
        | Ast::Literal { .. }
        | Ast::Any
        | Ast::Shorthand(_)
        | Ast::Class(_)
        | Ast::Assert(_)
        | Ast::FlagChange { .. } => true,
        Ast::Concat(items) => items.iter().all(|x| matches!(x, Ast::Literal { .. })),
        _ => false,
    }
}

fn summarize_inline(ast: &Ast) -> String {
    match ast {
        Ast::Empty => "empty string".to_string(),
        Ast::Literal { ch, ci } => {
            let suffix = if *ci { " (case-insensitive)" } else { "" };
            format!("literal \"{}\"{suffix}", format_char(*ch))
        }
        Ast::Any => "any char except newline (.)".to_string(),
        Ast::Shorthand(sh) => explain_shorthand(*sh).to_string(),
        Ast::Class(cls) => explain_class(cls),
        Ast::Assert(kind) => explain_assert(*kind).to_string(),
        Ast::FlagChange { label } => format!("inline flags {label}"),
        Ast::Concat(items) => {
            if items.iter().all(|x| matches!(x, Ast::Literal { .. })) {
                let mut s = String::new();
                for item in items {
                    if let Ast::Literal { ch, .. } = item {
                        s.push_str(&format_char(*ch));
                    }
                }
                format!("literal \"{s}\"")
            } else {
                let parts: Vec<String> = items.iter().map(summarize_inline).collect();
                parts.join(", then ")
            }
        }
        Ast::Alt(branches) => {
            let parts: Vec<String> = branches.iter().map(summarize_inline).collect();
            parts.join(" OR ")
        }
        Ast::Group { index, body } => match index {
            Some(g) => format!("group #{g} ({})", summarize_inline(body)),
            None => format!("({})", summarize_inline(body)),
        },
        Ast::Repeat {
            body,
            min,
            max,
            lazy,
        } => format!(
            "{} ({})",
            summarize_inline(body),
            describe_quantifier(*min, *max, *lazy)
        ),
    }
}

fn describe_quantifier(min: usize, max: Option<usize>, lazy: bool) -> String {
    let mode = if lazy { "lazy" } else { "greedy" };
    match (min, max) {
        (0, None) => format!("zero or more times ({mode})"),
        (1, None) => format!("one or more times ({mode})"),
        (0, Some(1)) => format!("optionally / 0 or 1 time ({mode})"),
        (m, Some(n)) if m == n => {
            if m == 1 {
                "exactly 1 time".to_string()
            } else {
                format!("exactly {m} times")
            }
        }
        (m, None) => format!("at least {m} times ({mode})"),
        (m, Some(n)) => format!("between {m} and {n} times ({mode})"),
    }
}

fn explain_shorthand(sh: Shorthand) -> &'static str {
    match sh {
        Shorthand::Digit => "Match any digit (\\d, 0-9)",
        Shorthand::NonDigit => "Match any non-digit (\\D)",
        Shorthand::Word => "Match any word character (\\w, A-Z, a-z, 0-9, _)",
        Shorthand::NonWord => "Match any non-word character (\\W)",
        Shorthand::Space => "Match any whitespace character (\\s)",
        Shorthand::NonSpace => "Match any non-whitespace character (\\S)",
    }
}

fn explain_class(cls: &CharClass) -> String {
    let prefix = if cls.negated {
        "Match any character NOT in"
    } else {
        "Match any character in"
    };
    let bracket = if cls.negated { "[^" } else { "[" };
    let ci = if cls.ci { " (case-insensitive)" } else { "" };
    format!("{prefix} {bracket}{}]{ci}", cls.raw)
}

fn explain_assert(kind: AssertKind) -> &'static str {
    match kind {
        AssertKind::StartText => "Assert start of string (^)",
        AssertKind::EndText => "Assert end of string ($)",
        AssertKind::StartLine => "Assert start of line or string (^, multiline)",
        AssertKind::EndLine => "Assert end of line or string ($, multiline)",
        AssertKind::WordBoundary => "Assert word boundary (\\b)",
        AssertKind::NonWordBoundary => "Assert non-word boundary (\\B)",
    }
}

fn format_char(c: char) -> String {
    match c {
        '\n' => "\\n".to_string(),
        '\r' => "\\r".to_string(),
        '\t' => "\\t".to_string(),
        '\x0C' => "\\f".to_string(),
        '\x0B' => "\\v".to_string(),
        '\0' => "\\0".to_string(),
        '\\' => "\\\\".to_string(),
        '"' => "\\\"".to_string(),
        other => other.to_string(),
    }
}
