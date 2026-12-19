use std::collections::BTreeSet;

use crate::lexer::{split_statements, Token, TokenKind};

#[derive(Debug, Default)]
pub struct Analysis {
    pub statement_count: usize,
    pub tables: Vec<String>,
    pub notes: Vec<String>,
}

pub fn analyze_sql(tokens: &[Token]) -> Analysis {
    let mut analysis = Analysis::default();
    let mut seen_tables: BTreeSet<String> = BTreeSet::new();

    for stmt in split_statements(tokens) {
        let code: Vec<&Token> = stmt
            .iter()
            .filter(|t| !t.is_comment() && !t.is_punct(";"))
            .collect();
        if code.is_empty() {
            continue;
        }
        analysis.statement_count += 1;
        let stmt_idx = analysis.statement_count;

        let cte_names = collect_cte_names(&code);
        extract_tables(&code, &cte_names, &mut seen_tables, &mut analysis.tables);
        lint_statement(&code, stmt_idx, &mut analysis.notes);
    }

    analysis
}

fn collect_cte_names(code: &[&Token]) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let mut i = 0;
    if !code.first().map(|t| t.is_word_ci("WITH")).unwrap_or(false) {
        return names;
    }
    i += 1;
    if code.get(i).map(|t| t.is_word_ci("RECURSIVE")).unwrap_or(false) {
        i += 1;
    }

    while i < code.len() {
        let name_tok = code[i];
        if !matches!(name_tok.kind, TokenKind::Word | TokenKind::QuotedIdent) {
            break;
        }
        let candidate = strip_quotes(&name_tok.text).to_ascii_lowercase();
        let mut j = i + 1;
        // Optional column list: cte_name (col1, col2) AS (...)
        if code.get(j).map(|t| t.is_punct("(")).unwrap_or(false) {
            j = skip_parens(code, j);
        }
        if !code.get(j).map(|t| t.is_word_ci("AS")).unwrap_or(false) {
            break;
        }
        j += 1;
        // Optional MATERIALIZED / NOT MATERIALIZED
        if code.get(j).map(|t| t.is_word_ci("NOT")).unwrap_or(false) {
            j += 1;
        }
        if code.get(j).map(|t| t.is_word_ci("MATERIALIZED")).unwrap_or(false) {
            j += 1;
        }
        if !code.get(j).map(|t| t.is_punct("(")).unwrap_or(false) {
            break;
        }
        names.insert(candidate);
        j = skip_parens(code, j);
        if code.get(j).map(|t| t.is_punct(",")).unwrap_or(false) {
            i = j + 1;
        } else {
            break;
        }
    }

    names
}

fn skip_parens(code: &[&Token], open_idx: usize) -> usize {
    let mut depth = 0usize;
    let mut i = open_idx;
    while i < code.len() {
        if code[i].is_punct("(") {
            depth += 1;
        } else if code[i].is_punct(")") {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return i + 1;
            }
        }
        i += 1;
    }
    code.len()
}

fn strip_quotes(s: &str) -> String {
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"'))
            || (s.starts_with('`') && s.ends_with('`')))
    {
        let quote = &s[..1];
        let doubled = format!("{}{}", quote, quote);
        s[1..s.len() - 1].replace(&doubled, quote)
    } else {
        s.to_string()
    }
}

fn read_table_name(code: &[&Token], mut i: usize) -> Option<(String, usize)> {
    // Skip optional modifiers like ONLY or LATERAL
    while let Some(tok) = code.get(i) {
        if tok.is_word_ci("ONLY") || tok.is_word_ci("LATERAL") {
            i += 1;
        } else {
            break;
        }
    }
    let first = *code.get(i)?;
    if !matches!(first.kind, TokenKind::Word | TokenKind::QuotedIdent) {
        return None;
    }
    if first.kind == TokenKind::Word && is_clause_stopper(&first.text) {
        return None;
    }
    let mut name = strip_quotes(&first.text);
    i += 1;
    // Handle schema.table or db.schema.table
    while i + 1 < code.len() && code[i].is_punct(".") {
        let seg = code[i + 1];
        if matches!(seg.kind, TokenKind::Word | TokenKind::QuotedIdent) {
            name.push('.');
            name.push_str(&strip_quotes(&seg.text));
            i += 2;
        } else {
            break;
        }
    }
    Some((name, i))
}

fn is_clause_stopper(word: &str) -> bool {
    matches!(
        word.to_ascii_uppercase().as_str(),
        "SELECT"
            | "WHERE"
            | "JOIN"
            | "INNER"
            | "LEFT"
            | "RIGHT"
            | "FULL"
            | "OUTER"
            | "CROSS"
            | "NATURAL"
            | "ON"
            | "USING"
            | "GROUP"
            | "HAVING"
            | "ORDER"
            | "LIMIT"
            | "OFFSET"
            | "UNION"
            | "INTERSECT"
            | "EXCEPT"
            | "SET"
            | "VALUES"
            | "RETURNING"
            | "WINDOW"
            | "FETCH"
            | "FOR"
            | "INTO"
    )
}

fn record_table(
    name: String,
    cte_names: &BTreeSet<String>,
    seen: &mut BTreeSet<String>,
    tables: &mut Vec<String>,
) {
    let key = name.to_ascii_lowercase();
    if cte_names.contains(&key) {
        return;
    }
    if seen.insert(key) {
        tables.push(name);
    }
}

fn extract_tables(
    code: &[&Token],
    cte_names: &BTreeSet<String>,
    seen: &mut BTreeSet<String>,
    tables: &mut Vec<String>,
) {
    // Track paren frames that belong to EXTRACT/SUBSTRING/TRIM where `FROM` is not a table clause.
    let mut special_from_depths: Vec<usize> = Vec::new();
    let mut depth = 0usize;
    let mut i = 0;

    while i < code.len() {
        let tok = code[i];

        if tok.is_punct("(") {
            depth += 1;
            if i > 0
                && (code[i - 1].is_word_ci("EXTRACT")
                    || code[i - 1].is_word_ci("SUBSTRING")
                    || code[i - 1].is_word_ci("TRIM"))
            {
                special_from_depths.push(depth);
            }
            i += 1;
            continue;
        }
        if tok.is_punct(")") {
            if special_from_depths.last() == Some(&depth) {
                special_from_depths.pop();
            }
            depth = depth.saturating_sub(1);
            i += 1;
            continue;
        }

        if tok.is_word_ci("FROM") {
            if special_from_depths.last() == Some(&depth) {
                i += 1;
                continue;
            }
            let mut j = i + 1;
            loop {
                if let Some((tbl, next_j)) = read_table_name(code, j) {
                    record_table(tbl, cte_names, seen, tables);
                    j = next_j;
                } else if code.get(j).map(|t| t.is_punct("(")).unwrap_or(false) {
                    // Subquery in FROM; let outer loop inspect inside it
                    break;
                } else {
                    break;
                }
                // Skip optional alias (`AS alias` or `alias`)
                if code.get(j).map(|t| t.is_word_ci("AS")).unwrap_or(false) {
                    j += 1;
                    if j < code.len()
                        && matches!(code[j].kind, TokenKind::Word | TokenKind::QuotedIdent)
                    {
                        j += 1;
                    }
                } else if let Some(alias_tok) = code.get(j) {
                    if matches!(alias_tok.kind, TokenKind::Word | TokenKind::QuotedIdent)
                        && !(alias_tok.kind == TokenKind::Word
                            && is_clause_stopper(&alias_tok.text))
                    {
                        j += 1;
                    }
                }
                // Comma-separated FROM list: FROM a, b
                if code.get(j).map(|t| t.is_punct(",")).unwrap_or(false) {
                    j += 1;
                    continue;
                }
                break;
            }
            i += 1;
            continue;
        }

        if tok.is_word_ci("JOIN") || tok.is_word_ci("INTO") {
            if let Some((tbl, _)) = read_table_name(code, i + 1) {
                record_table(tbl, cte_names, seen, tables);
            }
            i += 1;
            continue;
        }

        if tok.is_word_ci("UPDATE") {
            let prev = if i > 0 { Some(code[i - 1]) } else { None };
            let is_modifier = prev
                .map(|p| p.is_word_ci("ON") || p.is_word_ci("FOR") || p.is_word_ci("DO"))
                .unwrap_or(false);
            if !is_modifier {
                if let Some((tbl, _)) = read_table_name(code, i + 1) {
                    record_table(tbl, cte_names, seen, tables);
                }
            }
            i += 1;
            continue;
        }

        i += 1;
    }
}

fn lint_statement(code: &[&Token], stmt_idx: usize, notes: &mut Vec<String>) {
    // 1. SELECT * detection
    for i in 0..code.len() {
        if code[i].is_word_ci("SELECT") {
            check_select_star(code, i, stmt_idx, notes);
        }
    }

    // 2. DELETE / UPDATE without WHERE (critical safety warning)
    for i in 0..code.len() {
        let is_delete = code[i].is_word_ci("DELETE");
        let is_update = code[i].is_word_ci("UPDATE");
        if !is_delete && !is_update {
            continue;
        }
        let prev = if i > 0 { Some(code[i - 1]) } else { None };
        let is_modifier = prev
            .map(|p| p.is_word_ci("ON") || p.is_word_ci("FOR") || p.is_word_ci("DO"))
            .unwrap_or(false);
        if is_modifier {
            continue;
        }
        if !has_where_in_scope(code, i + 1) {
            let verb = if is_delete { "DELETE" } else { "UPDATE" };
            let effect = if is_delete {
                "removes every row"
            } else {
                "modifies every row"
            };
            notes.push(format!(
                "Line {} (stmt {}): CRITICAL — {} without WHERE {} in the table",
                code[i].line, stmt_idx, verb, effect
            ));
        }
    }

    // 3. LIKE / ILIKE leading wildcard warning
    for i in 0..code.len() {
        if code[i].is_word_ci("LIKE") || code[i].is_word_ci("ILIKE") {
            if let Some(lit) = code.get(i + 1) {
                if lit.kind == TokenKind::StringLiteral {
                    let inner = unquote_sql_string(&lit.text);
                    if inner.starts_with('%') || inner.starts_with('_') {
                        let kw = code[i].text.to_ascii_uppercase();
                        notes.push(format!(
                            "Line {} (stmt {}): {} with leading wildcard ({}) prevents B-tree index usage",
                            code[i].line, stmt_idx, kw, lit.text
                        ));
                    }
                }
            }
        }
    }

    // 4. NOT IN (SELECT ...) NULL-trap warning
    for i in 0..code.len() {
        if code[i].is_word_ci("NOT")
            && code.get(i + 1).map(|t| t.is_word_ci("IN")).unwrap_or(false)
            && code.get(i + 2).map(|t| t.is_punct("(")).unwrap_or(false)
            && code
                .get(i + 3)
                .map(|t| t.is_word_ci("SELECT") || t.is_word_ci("WITH"))
                .unwrap_or(false)
        {
            notes.push(format!(
                "Line {} (stmt {}): NOT IN (SELECT ...) yields 0 rows if subquery returns NULL; prefer NOT EXISTS",
                code[i].line, stmt_idx
            ));
        }
    }

    // 5. ORDER BY with OFFSET large pagination / missing LIMIT note
    check_pagination(code, stmt_idx, notes);
}

fn check_select_star(code: &[&Token], select_idx: usize, stmt_idx: usize, notes: &mut Vec<String>) {
    let mut depth = 0usize;
    let mut j = select_idx + 1;
    while j < code.len() {
        let tok = code[j];
        if tok.is_punct("(") {
            depth += 1;
            j += 1;
            continue;
        }
        if tok.is_punct(")") {
            if depth == 0 {
                break;
            }
            depth -= 1;
            j += 1;
            continue;
        }
        if depth == 0 {
            if tok.kind == TokenKind::Word
                && (tok.is_word_ci("FROM")
                    || tok.is_word_ci("INTO")
                    || tok.is_word_ci("WHERE")
                    || tok.is_word_ci("UNION")
                    || tok.is_word_ci("INTERSECT")
                    || tok.is_word_ci("EXCEPT"))
            {
                break;
            }
            if tok.is_op("*") {
                let prev = code[j - 1];
                let is_wildcard = prev.is_word_ci("SELECT")
                    || prev.is_word_ci("DISTINCT")
                    || prev.is_word_ci("ALL")
                    || prev.is_punct(",")
                    || prev.is_punct(".");
                if is_wildcard {
                    notes.push(format!(
                        "Line {} (stmt {}): SELECT * fetches all columns; prefer listing explicit columns",
                        tok.line, stmt_idx
                    ));
                    return;
                }
            }
        }
        j += 1;
    }
}

fn has_where_in_scope(code: &[&Token], start: usize) -> bool {
    let mut depth = 0usize;
    for tok in &code[start..] {
        if tok.is_punct("(") {
            depth += 1;
        } else if tok.is_punct(")") {
            if depth == 0 {
                return false;
            }
            depth -= 1;
        } else if depth == 0 && tok.is_word_ci("WHERE") {
            return true;
        }
    }
    false
}

fn unquote_sql_string(raw: &str) -> String {
    let s = if (raw.starts_with("E'") || raw.starts_with("e'")) && raw.ends_with('\'') && raw.len() >= 3 {
        &raw[2..raw.len() - 1]
    } else if raw.starts_with('\'') && raw.ends_with('\'') && raw.len() >= 2 {
        &raw[1..raw.len() - 1]
    } else {
        raw
    };
    s.replace("''", "'")
}

#[derive(Default)]
struct PaginationScope {
    order_by_line: Option<usize>,
    has_limit: bool,
    offset_line: Option<usize>,
    offset_val: Option<(TokenKind, String)>,
}

fn check_pagination(code: &[&Token], stmt_idx: usize, notes: &mut Vec<String>) {
    let mut stack: Vec<PaginationScope> = vec![PaginationScope::default()];
    let mut i = 0;

    while i < code.len() {
        let tok = code[i];
        if tok.is_punct("(") {
            stack.push(PaginationScope::default());
            i += 1;
            continue;
        }
        if tok.is_punct(")") {
            if let Some(scope) = stack.pop() {
                emit_pagination_note(&scope, stmt_idx, notes);
            }
            i += 1;
            continue;
        }

        if let Some(scope) = stack.last_mut() {
            if tok.is_word_ci("ORDER")
                && code.get(i + 1).map(|t| t.is_word_ci("BY")).unwrap_or(false)
            {
                scope.order_by_line = Some(tok.line);
                i += 2;
                continue;
            }
            if tok.is_word_ci("LIMIT") || tok.is_word_ci("FETCH") {
                scope.has_limit = true;
                i += 1;
                continue;
            }
            if tok.is_word_ci("OFFSET") {
                scope.offset_line = Some(tok.line);
                if let Some(val) = code.get(i + 1) {
                    scope.offset_val = Some((val.kind, val.text.clone()));
                }
                i += 1;
                continue;
            }
            if tok.is_word_ci("UNION")
                || tok.is_word_ci("INTERSECT")
                || tok.is_word_ci("EXCEPT")
            {
                let finished = std::mem::take(scope);
                emit_pagination_note(&finished, stmt_idx, notes);
                i += 1;
                continue;
            }
        }
        i += 1;
    }

    if let Some(root) = stack.pop() {
        emit_pagination_note(&root, stmt_idx, notes);
    }
}

fn emit_pagination_note(scope: &PaginationScope, stmt_idx: usize, notes: &mut Vec<String>) {
    let Some(off_line) = scope.offset_line else {
        return;
    };

    if !scope.has_limit {
        let prefix = if scope.order_by_line.is_some() {
            "ORDER BY with OFFSET without LIMIT"
        } else {
            "OFFSET without LIMIT"
        };
        notes.push(format!(
            "Line {} (stmt {}): {} may return unbounded rows; add a LIMIT or use keyset pagination",
            off_line, stmt_idx, prefix
        ));
        return;
    }

    if let Some((kind, ref val)) = scope.offset_val {
        match kind {
            TokenKind::Number => {
                if let Ok(n) = val.parse::<u64>() {
                    if n >= 100 {
                        notes.push(format!(
                            "Line {} (stmt {}): Large OFFSET ({}) degrades pagination performance; consider keyset pagination",
                            off_line, stmt_idx, n
                        ));
                    }
                }
            }
            TokenKind::Param => {
                notes.push(format!(
                    "Line {} (stmt {}): Dynamic OFFSET ({}) degrades at deep pages; consider keyset pagination",
                    off_line, stmt_idx, val
                ));
            }
            _ => {}
        }
    }
}
