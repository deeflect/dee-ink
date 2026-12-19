use crate::lexer::{split_statements, Token, TokenKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Clause {
    None,
    With,
    Select,
    From,
    Join,
    On,
    Where,
    GroupBy,
    Having,
    OrderBy,
    Limit,
    Offset,
    Insert,
    Values,
    Update,
    Set,
    Delete,
    Returning,
}

#[derive(Debug, Clone, Copy)]
struct ParenFrame {
    is_subquery: bool,
    saved_clause: Clause,
    saved_multiline: bool,
    saved_in_between: bool,
    saved_in_cast: bool,
}

pub fn format_sql(tokens: &[Token]) -> String {
    let stmts = split_statements(tokens);
    let mut parts: Vec<String> = Vec::with_capacity(stmts.len());
    for stmt in stmts {
        let formatted = format_statement(stmt);
        if !formatted.is_empty() {
            parts.push(formatted);
        }
    }
    parts.join("\n\n")
}

fn format_statement(tokens: &[Token]) -> String {
    let mut out = String::new();
    let mut base_indent = 0usize;
    let mut clause = Clause::None;
    let mut multiline = false;
    let mut in_between = false;
    let mut in_cast = false;
    let mut case_depth = 0usize;
    let mut paren_stack: Vec<ParenFrame> = Vec::new();
    let mut at_line_start = true;
    let mut prev_non_comment: Option<&Token> = None;
    let mut prev_was_unary_op = false;
    let mut i = 0;

    while i < tokens.len() {
        let tok = &tokens[i];

        // Comments
        if tok.kind == TokenKind::LineComment {
            if !at_line_start {
                out.push(' ');
            } else if !out.is_empty() {
                push_indent(&mut out, current_comment_indent(base_indent, clause, multiline));
            }
            out.push_str(tok.text.trim_end());
            out.push('\n');
            at_line_start = true;
            i += 1;
            continue;
        }
        if tok.kind == TokenKind::BlockComment {
            if !at_line_start {
                out.push(' ');
            } else if !out.is_empty() {
                push_indent(&mut out, current_comment_indent(base_indent, clause, multiline));
            }
            out.push_str(&tok.text);
            at_line_start = false;
            i += 1;
            continue;
        }

        // Semicolon
        if tok.is_punct(";") {
            // Trim trailing spaces/newlines before `;`? Only trailing spaces on current line.
            while out.ends_with(' ') {
                out.pop();
            }
            out.push(';');
            at_line_start = false;
            prev_non_comment = Some(tok);
            prev_was_unary_op = false;
            i += 1;
            continue;
        }

        // Opening parenthesis
        if tok.is_punct("(") {
            let is_subquery = next_non_comment(tokens, i + 1)
                .map(|t| t.is_word_ci("SELECT") || t.is_word_ci("WITH"))
                .unwrap_or(false);
            let opening_cast = prev_non_comment
                .map(|p| p.is_word_ci("CAST"))
                .unwrap_or(false);

            if at_line_start {
                push_indent(&mut out, item_indent(base_indent, clause, multiline));
            } else if clause == Clause::Insert
                || needs_space_before_open_paren(prev_non_comment, prev_was_unary_op)
            {
                out.push(' ');
            }
            out.push('(');

            paren_stack.push(ParenFrame {
                is_subquery,
                saved_clause: clause,
                saved_multiline: multiline,
                saved_in_between: in_between,
                saved_in_cast: in_cast,
            });

            if is_subquery {
                base_indent += 1;
                clause = Clause::None;
                multiline = false;
                in_between = false;
                in_cast = false;
                out.push('\n');
                at_line_start = true;
            } else {
                in_cast = opening_cast;
                at_line_start = false;
            }

            prev_non_comment = Some(tok);
            prev_was_unary_op = false;
            i += 1;
            continue;
        }

        // Closing parenthesis
        if tok.is_punct(")") {
            let frame = paren_stack.pop();
            if let Some(f) = frame {
                if f.is_subquery {
                    base_indent = base_indent.saturating_sub(1);
                    if !at_line_start {
                        out.push('\n');
                    }
                    push_indent(&mut out, base_indent);
                    out.push(')');
                } else {
                    if at_line_start {
                        push_indent(&mut out, base_indent);
                    }
                    out.push(')');
                }
                clause = f.saved_clause;
                multiline = f.saved_multiline;
                in_between = f.saved_in_between;
                in_cast = f.saved_in_cast;
            } else {
                out.push(')');
            }
            at_line_start = false;
            prev_non_comment = Some(tok);
            prev_was_unary_op = false;
            i += 1;
            continue;
        }

        // Comma
        if tok.is_punct(",") {
            out.push(',');
            let at_clause_depth = paren_stack.iter().all(|f| f.is_subquery);
            if at_clause_depth && multiline && matches!(clause, Clause::Select | Clause::GroupBy | Clause::Set) {
                out.push('\n');
                at_line_start = true;
            } else if at_clause_depth && clause == Clause::With {
                out.push('\n');
                at_line_start = true;
            } else {
                at_line_start = false;
            }
            prev_non_comment = Some(tok);
            prev_was_unary_op = false;
            i += 1;
            continue;
        }

        // Major clauses (only when not immediately after `.` and not inside an inline paren)
        let in_inline_paren = paren_stack.iter().any(|f| !f.is_subquery);
        let after_dot = prev_non_comment.map(|p| p.is_punct(".")).unwrap_or(false);

        if tok.kind == TokenKind::Word && !after_dot && !in_inline_paren {
            if let Some((kw_str, consumed, next_clause)) = match_major_clause(tokens, i) {
                if !out.is_empty() && !at_line_start {
                    out.push('\n');
                }
                push_indent(&mut out, base_indent);
                out.push_str(kw_str);
                clause = next_clause;
                in_between = false;
                prev_non_comment = Some(&tokens[i + consumed - 1]);
                prev_was_unary_op = false;
                i += consumed;

                // Handle SELECT DISTINCT / SELECT ALL on the same line
                if clause == Clause::Select {
                    if let Some(next_tok) = tokens.get(i) {
                        if next_tok.is_word_ci("DISTINCT") || next_tok.is_word_ci("ALL") {
                            out.push(' ');
                            out.push_str(&next_tok.text.to_ascii_uppercase());
                            prev_non_comment = Some(next_tok);
                            i += 1;
                        }
                    }
                    multiline = has_comma_in_clause(tokens, i, Clause::Select);
                    if multiline {
                        out.push('\n');
                        at_line_start = true;
                    } else {
                        at_line_start = false;
                    }
                } else if matches!(clause, Clause::GroupBy | Clause::Set) {
                    multiline = has_comma_in_clause(tokens, i, clause);
                    if multiline {
                        out.push('\n');
                        at_line_start = true;
                    } else {
                        at_line_start = false;
                    }
                } else {
                    multiline = false;
                    at_line_start = false;
                }
                continue;
            }

            // Indented ON after JOIN
            if tok.is_word_ci("ON") && clause == Clause::Join {
                if !at_line_start {
                    out.push('\n');
                }
                push_indent(&mut out, base_indent + 1);
                out.push_str("ON");
                clause = Clause::On;
                multiline = false;
                in_between = false;
                at_line_start = false;
                prev_non_comment = Some(tok);
                prev_was_unary_op = false;
                i += 1;
                continue;
            }

            // Indented AND / OR inside WHERE / HAVING / ON
            if (tok.is_word_ci("AND") || tok.is_word_ci("OR"))
                && matches!(clause, Clause::Where | Clause::Having | Clause::On)
                && case_depth == 0
            {
                if tok.is_word_ci("AND") && in_between {
                    in_between = false;
                } else {
                    if !at_line_start {
                        out.push('\n');
                    }
                    push_indent(&mut out, base_indent + 1);
                    out.push_str(&tok.text.to_ascii_uppercase());
                    at_line_start = false;
                    prev_non_comment = Some(tok);
                    prev_was_unary_op = false;
                    i += 1;
                    continue;
                }
            }
        }

        // Track BETWEEN and CASE/END
        if tok.kind == TokenKind::Word && !after_dot {
            if tok.is_word_ci("BETWEEN") {
                in_between = true;
            } else if tok.is_word_ci("CASE") {
                case_depth += 1;
            } else if tok.is_word_ci("END") {
                case_depth = case_depth.saturating_sub(1);
            }
        }

        // Regular token emission
        let rendered = render_token(tok, prev_non_comment, in_cast, tokens.get(i + 1));
        let is_unary = is_unary_op(tok, prev_non_comment);

        if at_line_start {
            push_indent(&mut out, item_indent(base_indent, clause, multiline));
            out.push_str(&rendered);
        } else {
            if needs_space_between(prev_non_comment, tok, prev_was_unary_op) {
                out.push(' ');
            }
            out.push_str(&rendered);
        }

        at_line_start = false;
        prev_non_comment = Some(tok);
        prev_was_unary_op = is_unary;
        i += 1;
    }

    out.trim_end().to_string()
}

fn push_indent(out: &mut String, level: usize) {
    for _ in 0..level {
        out.push_str("  ");
    }
}

fn item_indent(base_indent: usize, clause: Clause, multiline: bool) -> usize {
    if multiline && matches!(clause, Clause::Select | Clause::GroupBy | Clause::Set) {
        base_indent + 1
    } else if matches!(clause, Clause::On) {
        base_indent + 1
    } else {
        base_indent
    }
}

fn current_comment_indent(base_indent: usize, clause: Clause, multiline: bool) -> usize {
    if multiline && matches!(clause, Clause::Select | Clause::GroupBy | Clause::Set) {
        base_indent + 1
    } else {
        base_indent
    }
}

fn next_non_comment(tokens: &[Token], mut i: usize) -> Option<&Token> {
    while i < tokens.len() {
        if !tokens[i].is_comment() {
            return Some(&tokens[i]);
        }
        i += 1;
    }
    None
}

fn match_major_clause(tokens: &[Token], i: usize) -> Option<(&'static str, usize, Clause)> {
    let w0 = tokens.get(i)?;
    if w0.kind != TokenKind::Word {
        return None;
    }
    let w1 = tokens.get(i + 1).filter(|t| t.kind == TokenKind::Word);
    let w2 = tokens.get(i + 2).filter(|t| t.kind == TokenKind::Word);

    // 3-word clauses
    if let (Some(t1), Some(t2)) = (w1, w2) {
        if w0.is_word_ci("FULL") && t1.is_word_ci("OUTER") && t2.is_word_ci("JOIN") {
            return Some(("FULL OUTER JOIN", 3, Clause::Join));
        }
        if w0.is_word_ci("LEFT") && t1.is_word_ci("OUTER") && t2.is_word_ci("JOIN") {
            return Some(("LEFT OUTER JOIN", 3, Clause::Join));
        }
        if w0.is_word_ci("RIGHT") && t1.is_word_ci("OUTER") && t2.is_word_ci("JOIN") {
            return Some(("RIGHT OUTER JOIN", 3, Clause::Join));
        }
    }

    // 2-word clauses
    if let Some(t1) = w1 {
        if w0.is_word_ci("WITH") && t1.is_word_ci("RECURSIVE") {
            return Some(("WITH RECURSIVE", 2, Clause::With));
        }
        if w0.is_word_ci("LEFT") && t1.is_word_ci("JOIN") {
            return Some(("LEFT JOIN", 2, Clause::Join));
        }
        if w0.is_word_ci("RIGHT") && t1.is_word_ci("JOIN") {
            return Some(("RIGHT JOIN", 2, Clause::Join));
        }
        if w0.is_word_ci("INNER") && t1.is_word_ci("JOIN") {
            return Some(("INNER JOIN", 2, Clause::Join));
        }
        if w0.is_word_ci("FULL") && t1.is_word_ci("JOIN") {
            return Some(("FULL JOIN", 2, Clause::Join));
        }
        if w0.is_word_ci("CROSS") && t1.is_word_ci("JOIN") {
            return Some(("CROSS JOIN", 2, Clause::Join));
        }
        if w0.is_word_ci("NATURAL") && t1.is_word_ci("JOIN") {
            return Some(("NATURAL JOIN", 2, Clause::Join));
        }
        if w0.is_word_ci("GROUP") && t1.is_word_ci("BY") {
            return Some(("GROUP BY", 2, Clause::GroupBy));
        }
        if w0.is_word_ci("ORDER") && t1.is_word_ci("BY") {
            return Some(("ORDER BY", 2, Clause::OrderBy));
        }
        if w0.is_word_ci("UNION") && t1.is_word_ci("ALL") {
            return Some(("UNION ALL", 2, Clause::None));
        }
        if w0.is_word_ci("INSERT") && t1.is_word_ci("INTO") {
            return Some(("INSERT INTO", 2, Clause::Insert));
        }
        if w0.is_word_ci("DELETE") && t1.is_word_ci("FROM") {
            return Some(("DELETE FROM", 2, Clause::Delete));
        }
        if w0.is_word_ci("ON") && t1.is_word_ci("CONFLICT") {
            return Some(("ON CONFLICT", 2, Clause::None));
        }
    }

    // 1-word clauses
    if w0.is_word_ci("WITH") {
        return Some(("WITH", 1, Clause::With));
    }
    if w0.is_word_ci("SELECT") {
        return Some(("SELECT", 1, Clause::Select));
    }
    if w0.is_word_ci("FROM") {
        return Some(("FROM", 1, Clause::From));
    }
    if w0.is_word_ci("JOIN") {
        return Some(("JOIN", 1, Clause::Join));
    }
    if w0.is_word_ci("WHERE") {
        return Some(("WHERE", 1, Clause::Where));
    }
    if w0.is_word_ci("HAVING") {
        return Some(("HAVING", 1, Clause::Having));
    }
    if w0.is_word_ci("LIMIT") {
        return Some(("LIMIT", 1, Clause::Limit));
    }
    if w0.is_word_ci("OFFSET") {
        return Some(("OFFSET", 1, Clause::Offset));
    }
    if w0.is_word_ci("UNION") {
        return Some(("UNION", 1, Clause::None));
    }
    if w0.is_word_ci("INTERSECT") {
        return Some(("INTERSECT", 1, Clause::None));
    }
    if w0.is_word_ci("EXCEPT") {
        return Some(("EXCEPT", 1, Clause::None));
    }
    if w0.is_word_ci("VALUES") {
        return Some(("VALUES", 1, Clause::Values));
    }
    if w0.is_word_ci("UPDATE") {
        return Some(("UPDATE", 1, Clause::Update));
    }
    if w0.is_word_ci("SET") {
        return Some(("SET", 1, Clause::Set));
    }
    if w0.is_word_ci("RETURNING") {
        return Some(("RETURNING", 1, Clause::Returning));
    }

    None
}

fn has_comma_in_clause(tokens: &[Token], start: usize, clause: Clause) -> bool {
    let mut depth = 0usize;
    for tok in &tokens[start..] {
        if tok.is_comment() {
            continue;
        }
        if tok.is_punct("(") {
            depth += 1;
            continue;
        }
        if tok.is_punct(")") {
            if depth == 0 {
                return false;
            }
            depth -= 1;
            continue;
        }
        if depth > 0 {
            continue;
        }
        if tok.is_punct(";") {
            return false;
        }
        if tok.is_punct(",") {
            return true;
        }
        if tok.kind == TokenKind::Word {
            let stop = match clause {
                Clause::Select => {
                    tok.is_word_ci("FROM")
                        || tok.is_word_ci("INTO")
                        || tok.is_word_ci("WHERE")
                        || tok.is_word_ci("UNION")
                        || tok.is_word_ci("INTERSECT")
                        || tok.is_word_ci("EXCEPT")
                }
                Clause::GroupBy => {
                    tok.is_word_ci("HAVING")
                        || tok.is_word_ci("ORDER")
                        || tok.is_word_ci("LIMIT")
                        || tok.is_word_ci("OFFSET")
                        || tok.is_word_ci("UNION")
                        || tok.is_word_ci("INTERSECT")
                        || tok.is_word_ci("EXCEPT")
                        || tok.is_word_ci("WINDOW")
                }
                Clause::Set => {
                    tok.is_word_ci("WHERE")
                        || tok.is_word_ci("FROM")
                        || tok.is_word_ci("RETURNING")
                }
                _ => false,
            };
            if stop {
                return false;
            }
        }
    }
    false
}

fn needs_space_before_open_paren(prev: Option<&Token>, prev_was_unary_op: bool) -> bool {
    if prev_was_unary_op {
        return false;
    }
    let Some(p) = prev else {
        return false;
    };
    if p.is_punct("(") || p.is_punct("[") || p.is_punct(".") {
        return false;
    }
    if p.is_punct(",") {
        return true;
    }
    if p.kind == TokenKind::Operator {
        return !matches!(p.text.as_str(), "::" | "->" | "->>" | "#>" | "#>>");
    }
    if p.kind == TokenKind::Word {
        return matches!(
            p.text.to_ascii_uppercase().as_str(),
            "IN" | "NOT"
                | "AND"
                | "OR"
                | "WHERE"
                | "ON"
                | "HAVING"
                | "AS"
                | "VALUES"
                | "FROM"
                | "JOIN"
                | "SET"
                | "USING"
                | "WHEN"
                | "THEN"
                | "ELSE"
                | "CASE"
                | "RETURNING"
                | "OVER"
                | "CHECK"
                | "DEFAULT"
                | "REFERENCES"
                | "SELECT"
                | "DISTINCT"
                | "INTO"
        );
    }
    false
}

fn is_unary_op(tok: &Token, prev: Option<&Token>) -> bool {
    if !(tok.is_op("+") || tok.is_op("-")) {
        return false;
    }
    match prev {
        None => true,
        Some(p) => {
            p.is_punct("(")
                || p.is_punct(",")
                || p.is_punct("[")
                || p.kind == TokenKind::Operator
                || (p.kind == TokenKind::Word
                    && matches!(
                        p.text.to_ascii_uppercase().as_str(),
                        "SELECT"
                            | "DISTINCT"
                            | "WHERE"
                            | "AND"
                            | "OR"
                            | "NOT"
                            | "IN"
                            | "ON"
                            | "HAVING"
                            | "SET"
                            | "VALUES"
                            | "LIMIT"
                            | "OFFSET"
                            | "CASE"
                            | "WHEN"
                            | "THEN"
                            | "ELSE"
                            | "BETWEEN"
                            | "RETURNING"
                            | "BY"
                            | "AS"
                    ))
        }
    }
}

fn needs_space_between(prev: Option<&Token>, curr: &Token, prev_was_unary_op: bool) -> bool {
    if prev_was_unary_op {
        return false;
    }
    let Some(p) = prev else {
        return false;
    };
    if p.is_punct("(") || p.is_punct("[") || p.is_punct(".") {
        return false;
    }
    if curr.is_punct(".") || curr.is_punct("]") || curr.is_punct(")") || curr.is_punct(",") || curr.is_punct(";") {
        return false;
    }
    if curr.is_punct("[") {
        return false;
    }
    if p.is_op("::") || curr.is_op("::") {
        return false;
    }
    if matches!(p.text.as_str(), "->" | "->>" | "#>" | "#>>") && p.kind == TokenKind::Operator {
        return false;
    }
    if matches!(curr.text.as_str(), "->" | "->>" | "#>" | "#>>") && curr.kind == TokenKind::Operator {
        return false;
    }
    true
}

fn render_token(
    tok: &Token,
    prev: Option<&Token>,
    in_cast: bool,
    next: Option<&Token>,
) -> String {
    if tok.kind != TokenKind::Word {
        return tok.text.clone();
    }
    // Never uppercase member access after `.`
    if let Some(p) = prev {
        if p.is_punct(".") {
            return tok.text.clone();
        }
        // Preserve column/table alias after AS (except inside CAST(x AS type))
        if p.is_word_ci("AS") && !in_cast {
            return tok.text.clone();
        }
    }
    let upper = tok.text.to_ascii_uppercase();
    // Uppercase contextual keywords when paired (e.g. PRIMARY KEY, NULLS FIRST/LAST)
    if let Some(p) = prev {
        if (p.is_word_ci("PRIMARY") || p.is_word_ci("FOREIGN")) && upper == "KEY" {
            return upper;
        }
        if p.is_word_ci("NULLS") && matches!(upper.as_str(), "FIRST" | "LAST") {
            return upper;
        }
        if p.is_word_ci("FETCH") && matches!(upper.as_str(), "NEXT" | "FIRST") {
            return upper;
        }
        if p.is_word_ci("OR") && upper == "REPLACE" {
            return upper;
        }
        if p.is_op("::") && is_type_keyword(&upper) {
            return upper;
        }
    }
    if in_cast && is_type_keyword(&upper) {
        return upper;
    }
    // Aggregate / SQL built-in functions followed by `(`
    if next.map(|n| n.is_punct("(")).unwrap_or(false) && is_sql_func(&upper) {
        return upper;
    }
    if is_sql_keyword(&upper) {
        return upper;
    }
    tok.text.clone()
}

fn is_sql_func(upper: &str) -> bool {
    matches!(
        upper,
        "COUNT"
            | "SUM"
            | "AVG"
            | "MIN"
            | "MAX"
            | "COALESCE"
            | "NULLIF"
            | "GREATEST"
            | "LEAST"
            | "CAST"
            | "EXTRACT"
            | "EXISTS"
            | "ROW_NUMBER"
            | "RANK"
            | "DENSE_RANK"
            | "LAG"
            | "LEAD"
            | "FIRST_VALUE"
            | "LAST_VALUE"
            | "STRING_AGG"
            | "ARRAY_AGG"
            | "JSON_AGG"
            | "JSONB_AGG"
            | "LOWER"
            | "UPPER"
            | "TRIM"
            | "SUBSTRING"
            | "LENGTH"
            | "CONCAT"
            | "NOW"
            | "DATE_TRUNC"
    )
}

fn is_type_keyword(upper: &str) -> bool {
    matches!(
        upper,
        "INT"
            | "INTEGER"
            | "BIGINT"
            | "SMALLINT"
            | "NUMERIC"
            | "DECIMAL"
            | "FLOAT"
            | "REAL"
            | "DOUBLE"
            | "PRECISION"
            | "BOOLEAN"
            | "BOOL"
            | "CHAR"
            | "VARCHAR"
            | "TEXT"
            | "BYTEA"
            | "DATE"
            | "TIME"
            | "TIMESTAMP"
            | "TIMESTAMPTZ"
            | "INTERVAL"
            | "UUID"
            | "JSON"
            | "JSONB"
            | "SERIAL"
            | "BIGSERIAL"
    )
}

fn is_sql_keyword(upper: &str) -> bool {
    matches!(
        upper,
        "SELECT"
            | "FROM"
            | "WHERE"
            | "AS"
            | "AND"
            | "OR"
            | "NOT"
            | "IN"
            | "IS"
            | "NULL"
            | "TRUE"
            | "FALSE"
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
            | "BY"
            | "HAVING"
            | "ORDER"
            | "ASC"
            | "DESC"
            | "NULLS"
            | "LIMIT"
            | "OFFSET"
            | "FETCH"
            | "UNION"
            | "INTERSECT"
            | "EXCEPT"
            | "ALL"
            | "DISTINCT"
            | "WITH"
            | "RECURSIVE"
            | "INSERT"
            | "INTO"
            | "VALUES"
            | "DEFAULT"
            | "UPDATE"
            | "SET"
            | "DELETE"
            | "RETURNING"
            | "MERGE"
            | "CREATE"
            | "ALTER"
            | "DROP"
            | "TABLE"
            | "VIEW"
            | "INDEX"
            | "SCHEMA"
            | "DATABASE"
            | "TRIGGER"
            | "FUNCTION"
            | "PROCEDURE"
            | "SEQUENCE"
            | "EXTENSION"
            | "IF"
            | "EXISTS"
            | "TEMPORARY"
            | "UNIQUE"
            | "PRIMARY"
            | "FOREIGN"
            | "REFERENCES"
            | "CONSTRAINT"
            | "CASCADE"
            | "RESTRICT"
            | "ADD"
            | "COLUMN"
            | "RENAME"
            | "TO"
            | "CASE"
            | "WHEN"
            | "THEN"
            | "ELSE"
            | "END"
            | "CAST"
            | "BETWEEN"
            | "LIKE"
            | "ILIKE"
            | "SIMILAR"
            | "ESCAPE"
            | "OVER"
            | "PARTITION"
            | "WINDOW"
            | "WITHIN"
            | "ANY"
            | "SOME"
            | "LATERAL"
            | "CONFLICT"
            | "DO"
            | "NOTHING"
            | "EXCLUDED"
            | "BEGIN"
            | "COMMIT"
            | "ROLLBACK"
            | "TRANSACTION"
            | "SAVEPOINT"
            | "EXPLAIN"
            | "ANALYZE"
            | "TRUNCATE"
            | "GRANT"
            | "REVOKE"
            | "CURRENT_TIMESTAMP"
            | "CURRENT_DATE"
            | "CURRENT_TIME"
            | "FOR"
            | "SHARE"
            | "NOWAIT"
            | "SKIP"
            | "LOCKED"
            | "GENERATED"
            | "ALWAYS"
            | "IDENTITY"
    )
}

/// Minifies SQL by stripping comments and collapsing whitespace safely without breaking strings or adjacent tokens.
pub fn minify_sql(tokens: &[Token]) -> String {
    let mut out = String::new();
    let mut prev: Option<&Token> = None;

    for tok in tokens {
        if tok.is_comment() {
            continue;
        }
        if let Some(p) = prev {
            if minify_needs_space(p, tok) {
                out.push(' ');
            }
        }
        out.push_str(&tok.text);
        prev = Some(tok);
    }

    out
}

fn is_word_like(kind: TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Word
            | TokenKind::Number
            | TokenKind::Param
            | TokenKind::QuotedIdent
            | TokenKind::StringLiteral
    )
}

fn minify_needs_space(prev: &Token, curr: &Token) -> bool {
    // Two word-like tokens must stay separated (e.g. `SELECT a`, `'foo' AND`, `100 OFFSET`)
    if is_word_like(prev.kind) && is_word_like(curr.kind) {
        return true;
    }
    // Closing paren followed by word-like token (e.g. `FROM (SELECT 1) t`, `IN (1,2) AND`)
    if prev.is_punct(")") && is_word_like(curr.kind) {
        return true;
    }
    // Prevent adjacent operators from merging into comments (`--`, `/*`) or compound operators (`!=`, `::`, `<>`)
    if prev.kind == TokenKind::Operator && curr.kind == TokenKind::Operator {
        return true;
    }
    // Prevent `:name` right after `:` or `=` etc.? `:` alone is Operator, `:name` is Param
    if prev.is_op(":") && curr.kind == TokenKind::Param {
        return true;
    }
    // Prevent `$` or keyword before negative number merging oddly? `a-1` is valid, `AND -1` -> `AND-1` is invalid!
    if prev.kind == TokenKind::Word && (curr.is_op("-") || curr.is_op("+")) && is_sql_keyword(&prev.text.to_ascii_uppercase()) {
        return true;
    }
    // Prevent `*` after `SELECT` -> `SELECT*` works in some dialects, safer as `SELECT *`
    if prev.kind == TokenKind::Word && curr.is_op("*") && matches!(prev.text.to_ascii_uppercase().as_str(), "SELECT" | "DISTINCT" | "ALL") {
        return true;
    }
    // Prevent operator before keyword? e.g. `SELECT *FROM` -> `*` followed by `FROM` MUST have a space!
    if prev.kind == TokenKind::Operator && is_word_like(curr.kind) {
        // `::text`, `->'a'`, `->>'a'` don't need space; `* FROM` DOES!
        if prev.is_op("*") {
            return true;
        }
    }
    false
}
