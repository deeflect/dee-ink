mod format;
mod lexer;
mod lint;

use std::alloc::{alloc as std_alloc, dealloc as std_dealloc, Layout};
use std::cell::UnsafeCell;
use std::fmt::Write as _;

use crate::format::{format_sql, minify_sql};
use crate::lexer::tokenize;
use crate::lint::analyze_sql;

struct ResultBuffer(UnsafeCell<Vec<u8>>);
unsafe impl Sync for ResultBuffer {}

static RESULT: ResultBuffer = ResultBuffer(UnsafeCell::new(Vec::new()));

#[no_mangle]
pub extern "C" fn alloc(len: usize) -> *mut u8 {
    if len == 0 {
        return core::ptr::NonNull::<u8>::dangling().as_ptr();
    }
    let layout = match Layout::from_size_align(len, 1) {
        Ok(l) => l,
        Err(_) => return core::ptr::null_mut(),
    };
    // SAFETY: layout has non-zero size and alignment 1.
    unsafe { std_alloc(layout) }
}

#[no_mangle]
pub extern "C" fn dealloc(ptr: *mut u8, len: usize) {
    if ptr.is_null() || len == 0 {
        return;
    }
    if let Ok(layout) = Layout::from_size_align(len, 1) {
        // SAFETY: caller passes pointer/length previously returned by `alloc`.
        unsafe { std_dealloc(ptr, layout) };
    }
}

#[no_mangle]
pub extern "C" fn result_ptr() -> *const u8 {
    // SAFETY: WASM execution is single-threaded; buffer lives in static storage.
    unsafe { (*RESULT.0.get()).as_ptr() }
}

#[no_mangle]
pub extern "C" fn result_len() -> usize {
    // SAFETY: WASM execution is single-threaded; buffer lives in static storage.
    unsafe { (*RESULT.0.get()).len() }
}

fn set_result(bytes: Vec<u8>) {
    // SAFETY: WASM execution is single-threaded.
    unsafe {
        *RESULT.0.get() = bytes;
    }
}

#[no_mangle]
pub extern "C" fn wasm_run(ptr: *const u8, len: usize, opt_ptr: *const u8, opt_len: usize) {
    let input_bytes = if ptr.is_null() || len == 0 {
        &[][..]
    } else {
        // SAFETY: caller provides valid slice of `len` bytes in linear memory.
        unsafe { core::slice::from_raw_parts(ptr, len) }
    };
    let opt_bytes = if opt_ptr.is_null() || opt_len == 0 {
        &[][..]
    } else {
        // SAFETY: caller provides valid slice of `opt_len` bytes in linear memory.
        unsafe { core::slice::from_raw_parts(opt_ptr, opt_len) }
    };

    let response = match core::str::from_utf8(input_bytes) {
        Ok(input_str) => {
            let opt_str = core::str::from_utf8(opt_bytes).unwrap_or("");
            run_sql(input_str, opt_str)
        }
        Err(_) => format_error("sql_error", "Input is not valid UTF-8"),
    };
    set_result(response.into_bytes());
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Format,
    Minify,
}

impl Mode {
    fn parse(opt: &str) -> Result<Self, String> {
        match opt.trim().to_ascii_lowercase().as_str() {
            "" | "format" => Ok(Mode::Format),
            "minify" => Ok(Mode::Minify),
            other => Err(format!(
                "Unknown mode '{}'. Expected 'format' or 'minify'.",
                other
            )),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Mode::Format => "formatted",
            Mode::Minify => "minified",
        }
    }
}

const MAX_PAREN_DEPTH: usize = 64;

pub fn run_sql(input: &str, opt: &str) -> String {
    let mode = match Mode::parse(opt) {
        Ok(m) => m,
        Err(e) => return format_error("sql_error", &e),
    };

    if input.trim().is_empty() {
        return format_error("sql_error", "SQL input is empty");
    }

    let tokens = match tokenize(input) {
        Ok(t) => t,
        Err(e) => return format_error("sql_error", &e),
    };

    // Formatting and lint rescan each nested scope and indent per level, so work grows with depth × size.
    let mut depth = 0usize;
    for tok in &tokens {
        if tok.is_punct("(") {
            depth += 1;
            if depth > MAX_PAREN_DEPTH {
                return format_error("sql_error", &format!("Parentheses nest more than {MAX_PAREN_DEPTH} levels deep"));
            }
        } else if tok.is_punct(")") {
            depth = depth.saturating_sub(1);
        }
    }

    let output = match mode {
        Mode::Format => format_sql(&tokens),
        Mode::Minify => minify_sql(&tokens),
    };

    let analysis = analyze_sql(&tokens);

    let stmt_str = plural(analysis.statement_count, "statement", "statements");
    let table_str = plural(analysis.tables.len(), "table", "tables");
    let lint_str = if analysis.notes.is_empty() {
        "Clean".to_string()
    } else {
        plural(analysis.notes.len(), "lint warning", "lint warnings")
    };
    let title = format!("{} · {} · {}", stmt_str, table_str, lint_str);

    let tables_part = if analysis.tables.is_empty() {
        "No tables referenced".to_string()
    } else {
        format!("Tables: {}", analysis.tables.join(", "))
    };
    let description = format!(
        "{} · {} B → {} B {}",
        tables_part,
        input.len(),
        output.len(),
        mode.label()
    );

    format_ok(&title, &description, &output, &analysis.notes)
}

fn plural(n: usize, singular: &str, plural: &str) -> String {
    if n == 1 {
        format!("1 {}", singular)
    } else {
        format!("{} {}", n, plural)
    }
}

fn format_ok(title: &str, description: &str, output: &str, notes: &[String]) -> String {
    let mut s = String::with_capacity(output.len() + title.len() + description.len() + 96);
    s.push_str("{\"ok\":true,\"item\":{\"title\":");
    push_json_str(&mut s, title);
    s.push_str(",\"description\":");
    push_json_str(&mut s, description);
    s.push_str(",\"output\":");
    push_json_str(&mut s, output);
    s.push_str(",\"notes\":[");
    for (idx, note) in notes.iter().enumerate() {
        if idx > 0 {
            s.push(',');
        }
        push_json_str(&mut s, note);
    }
    s.push_str("]}}");
    s
}

fn format_error(code: &str, message: &str) -> String {
    let mut s = String::with_capacity(code.len() + message.len() + 48);
    s.push_str("{\"ok\":false,\"error\":{\"code\":");
    push_json_str(&mut s, code);
    s.push_str(",\"message\":");
    push_json_str(&mut s, message);
    s.push_str("}}");
    s
}

fn push_json_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::{format_sql, minify_sql};
    use crate::lexer::tokenize;
    use crate::lint::analyze_sql;

    #[test]
    fn formats_complex_cte_join_where_group_by() {
        let sql = "with active_users as (select u.id, u.email, count(o.id) as order_count from users u left join orders o on u.id = o.user_id where u.active = true and o.status != 'cancelled' or o.total > 100 group by u.id, u.email having count(o.id) > 1 order by order_count desc limit 20 offset 0) select id, email, order_count from active_users;";
        let tokens = tokenize(sql).unwrap();
        let formatted = format_sql(&tokens);
        let expected = "\
WITH active_users AS (
  SELECT
    u.id,
    u.email,
    COUNT(o.id) AS order_count
  FROM users u
  LEFT JOIN orders o
    ON u.id = o.user_id
  WHERE u.active = TRUE
    AND o.status != 'cancelled'
    OR o.total > 100
  GROUP BY
    u.id,
    u.email
  HAVING COUNT(o.id) > 1
  ORDER BY order_count DESC
  LIMIT 20
  OFFSET 0
)
SELECT
  id,
  email,
  order_count
FROM active_users;";
        assert_eq!(formatted, expected);

        let analysis = analyze_sql(&tokens);
        assert_eq!(analysis.statement_count, 1);
        assert_eq!(analysis.tables, vec!["users", "orders"]);
        assert!(analysis.notes.is_empty(), "unexpected notes: {:?}", analysis.notes);
    }

    #[test]
    fn preserves_keywords_inside_strings_comments_and_quoted_idents() {
        let sql = "select 'select from where ''it''s'' not a keyword' as \"select\", `from`, u.where -- select from comment\nfrom users u /* join on */ where u.note = 'order by limit';";
        let tokens = tokenize(sql).unwrap();
        let formatted = format_sql(&tokens);
        assert!(formatted.contains("'select from where ''it''s'' not a keyword'"));
        assert!(formatted.contains("\"select\""));
        assert!(formatted.contains("`from`"));
        assert!(formatted.contains("u.where"));
        assert!(formatted.contains("-- select from comment"));
        assert!(formatted.contains("/* join on */"));
        assert!(formatted.contains("'order by limit'"));
    }

    #[test]
    fn minifies_sql_and_strips_comments_preserving_strings() {
        let sql = "-- header comment\nSELECT  u.id,  u.name /* inline */ FROM users u WHERE u.bio = 'select   from  -- not a comment' AND u.id != $1 AND u.meta->>'k' = :val;";
        let tokens = tokenize(sql).unwrap();
        let min = minify_sql(&tokens);
        assert!(!min.contains("header comment"));
        assert!(!min.contains("inline"));
        assert!(min.contains("'select   from  -- not a comment'"));
        assert_eq!(
            min,
            "SELECT u.id,u.name FROM users u WHERE u.bio='select   from  -- not a comment' AND u.id!=$1 AND u.meta->>'k'=:val;"
        );
    }

    #[test]
    fn lints_delete_and_update_without_where() {
        let sql = "DELETE FROM sessions; UPDATE users SET active = false; DELETE FROM logs WHERE id = 1;";
        let tokens = tokenize(sql).unwrap();
        let analysis = analyze_sql(&tokens);
        assert_eq!(analysis.statement_count, 3);
        assert_eq!(analysis.tables, vec!["sessions", "users", "logs"]);
        assert_eq!(analysis.notes.len(), 2, "notes: {:?}", analysis.notes);
        assert!(analysis.notes[0].contains("DELETE without WHERE"));
        assert!(analysis.notes[1].contains("UPDATE without WHERE"));
    }

    #[test]
    fn lints_select_star_without_false_positive_on_count_star() {
        let sql = "SELECT COUNT(*), price * qty FROM orders; SELECT * FROM users; SELECT u.* FROM accounts u;";
        let tokens = tokenize(sql).unwrap();
        let analysis = analyze_sql(&tokens);
        assert_eq!(analysis.notes.len(), 2, "notes: {:?}", analysis.notes);
        assert!(analysis.notes[0].contains("stmt 2"));
        assert!(analysis.notes[0].contains("SELECT *"));
        assert!(analysis.notes[1].contains("stmt 3"));
        assert!(analysis.notes[1].contains("SELECT *"));
    }

    #[test]
    fn lints_like_and_ilike_leading_wildcard() {
        let sql = "SELECT id FROM users WHERE email LIKE '%@gmail.com' OR name ILIKE '%alice%' OR code LIKE 'ABC%';";
        let tokens = tokenize(sql).unwrap();
        let analysis = analyze_sql(&tokens);
        assert_eq!(analysis.notes.len(), 2, "notes: {:?}", analysis.notes);
        assert!(analysis.notes[0].contains("LIKE with leading wildcard"));
        assert!(analysis.notes[1].contains("ILIKE with leading wildcard"));
    }

    #[test]
    fn lints_not_in_subquery_null_trap() {
        let sql = "SELECT id FROM users WHERE id NOT IN (SELECT user_id FROM bans);";
        let tokens = tokenize(sql).unwrap();
        let analysis = analyze_sql(&tokens);
        assert_eq!(analysis.notes.len(), 1, "notes: {:?}", analysis.notes);
        assert!(analysis.notes[0].contains("NOT IN (SELECT ...)"));
        assert!(analysis.notes[0].contains("NOT EXISTS"));
    }

    #[test]
    fn lints_order_by_offset_pagination_and_missing_limit() {
        let sql = "SELECT id FROM events ORDER BY created_at DESC LIMIT 20 OFFSET 500; SELECT id FROM events ORDER BY id OFFSET 10;";
        let tokens = tokenize(sql).unwrap();
        let analysis = analyze_sql(&tokens);
        assert_eq!(analysis.notes.len(), 2, "notes: {:?}", analysis.notes);
        assert!(analysis.notes[0].contains("Large OFFSET (500)"));
        assert!(analysis.notes[1].contains("OFFSET without LIMIT"));
    }

    #[test]
    fn errors_on_unterminated_string_and_block_comment() {
        let err_str = tokenize("SELECT 'unterminated").unwrap_err();
        assert!(err_str.contains("Unterminated string literal"));

        let err_cmt = tokenize("SELECT 1 /* never closed").unwrap_err();
        assert!(err_cmt.contains("Unterminated block comment"));

        let resp = run_sql("SELECT 'oops", "format");
        assert!(resp.starts_with("{\"ok\":false,\"error\":{\"code\":\"sql_error\""));
    }

    #[test]
    fn errors_on_unbalanced_parentheses() {
        let err_open = tokenize("SELECT (1 + 2 FROM t").unwrap_err();
        assert!(err_open.contains("Unclosed parenthesis"));

        let err_close = tokenize("SELECT 1) FROM t").unwrap_err();
        assert!(err_close.contains("Unmatched closing parenthesis"));
    }

    #[test]
    fn handles_multi_statement_formatting_and_json_envelope() {
        let sql = "insert into users (id, email) values (1, 'a@b.com') returning id; update users set email = 'x@y.com', active = true where id = 1;";
        let json = run_sql(sql, "format");
        assert!(json.contains("\"ok\":true"));
        assert!(json.contains("\"title\":\"2 statements · 1 table · Clean\""));
        assert!(json.contains("Tables: users"));
        assert!(json.contains("formatted"));
        assert!(json.contains("\"notes\":[]"));
    }

    #[test]
    fn handles_between_and_operators_and_params() {
        let sql = "select id::text, data->>'name', data->'meta' from items where price between 10 and 20 and qty >= ? and owner = :owner_id and score <> $1;";
        let tokens = tokenize(sql).unwrap();
        let formatted = format_sql(&tokens);
        assert!(formatted.contains("id::TEXT"));
        assert!(formatted.contains("data->>'name'"));
        assert!(formatted.contains("data->'meta'"));
        assert!(formatted.contains("WHERE price BETWEEN 10 AND 20\n  AND qty >= ?"));
        assert!(formatted.contains(":owner_id"));
        assert!(formatted.contains("$1"));
    }

    #[test]
    fn edge_cases_update_subquery_where_and_extract_from_and_union_all() {
        // UPDATE with WHERE only inside subquery must still trigger missing WHERE
        let sql1 = "UPDATE users SET score = (SELECT MAX(s) FROM scores WHERE scores.uid = users.id);";
        let a1 = analyze_sql(&tokenize(sql1).unwrap());
        assert_eq!(a1.tables, vec!["users", "scores"]);
        assert_eq!(a1.notes.len(), 1);
        assert!(a1.notes[0].contains("UPDATE without WHERE"));

        // EXTRACT(EPOCH FROM created_at) must not extract `created_at` as a table
        let sql2 = "SELECT EXTRACT(EPOCH FROM created_at) FROM events UNION ALL SELECT 0 FROM archive;";
        let t2 = tokenize(sql2).unwrap();
        let a2 = analyze_sql(&t2);
        assert_eq!(a2.tables, vec!["events", "archive"]);
        let f2 = format_sql(&t2);
        assert!(f2.contains("EXTRACT(EPOCH FROM created_at)"));
        assert!(f2.contains("\nUNION ALL\nSELECT 0\nFROM archive;"));
    }

    #[test]
    fn deeply_nested_subqueries_are_rejected_quickly() {
        let deep = "(SELECT ".repeat(15000) + "1" + &")".repeat(15000);
        let t0 = std::time::Instant::now();
        let resp = run_sql(&deep, "format");
        assert!(resp.contains("\"ok\":false") && resp.contains("nest"), "{}", &resp[..resp.len().min(200)]);
        assert!(t0.elapsed().as_millis() < 1000);
        let ok = "SELECT ".to_string() + &"(SELECT ".repeat(60) + "1" + &")".repeat(60);
        assert!(run_sql(&ok, "format").contains("\"ok\":true"));
    }
}
