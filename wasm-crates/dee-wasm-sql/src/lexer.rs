#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    Word,
    Number,
    StringLiteral,
    QuotedIdent,
    Param,
    Operator,
    Punct,
    LineComment,
    BlockComment,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub text: String,
    pub line: usize,
    pub col: usize,
}

impl Token {
    pub fn is_word_ci(&self, kw: &str) -> bool {
        self.kind == TokenKind::Word && self.text.eq_ignore_ascii_case(kw)
    }

    pub fn is_comment(&self) -> bool {
        matches!(self.kind, TokenKind::LineComment | TokenKind::BlockComment)
    }

    pub fn is_punct(&self, p: &str) -> bool {
        self.kind == TokenKind::Punct && self.text == p
    }

    pub fn is_op(&self, op: &str) -> bool {
        self.kind == TokenKind::Operator && self.text == op
    }
}

pub fn tokenize(input: &str) -> Result<Vec<Token>, String> {
    let chars: Vec<char> = input.chars().collect();
    let len = chars.len();
    let mut i = 0;
    let mut line = 1usize;
    let mut col = 1usize;
    let mut tokens = Vec::new();
    let mut paren_stack: Vec<(usize, usize)> = Vec::new();

    while i < len {
        let ch = chars[i];

        // Whitespace
        if ch.is_whitespace() {
            if ch == '\n' {
                line += 1;
                col = 1;
            } else if ch == '\r' {
                if i + 1 < len && chars[i + 1] == '\n' {
                    i += 1;
                }
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
            i += 1;
            continue;
        }

        let start_line = line;
        let start_col = col;

        // Line comment: -- ...
        if ch == '-' && i + 1 < len && chars[i + 1] == '-' {
            let start = i;
            while i < len && chars[i] != '\n' && chars[i] != '\r' {
                i += 1;
                col += 1;
            }
            let text: String = chars[start..i].iter().collect();
            tokens.push(Token {
                kind: TokenKind::LineComment,
                text,
                line: start_line,
                col: start_col,
            });
            continue;
        }

        // Block comment: /* ... */
        if ch == '/' && i + 1 < len && chars[i + 1] == '*' {
            let start = i;
            i += 2;
            col += 2;
            let mut closed = false;
            while i + 1 < len {
                if chars[i] == '*' && chars[i + 1] == '/' {
                    i += 2;
                    col += 2;
                    closed = true;
                    break;
                }
                if chars[i] == '\n' {
                    line += 1;
                    col = 1;
                } else if chars[i] == '\r' {
                    if i + 1 < len && chars[i + 1] == '\n' {
                        i += 1;
                    }
                    line += 1;
                    col = 1;
                } else {
                    col += 1;
                }
                i += 1;
            }
            if !closed {
                return Err(format!(
                    "Unterminated block comment starting at line {}, col {}",
                    start_line, start_col
                ));
            }
            let text: String = chars[start..i].iter().collect();
            tokens.push(Token {
                kind: TokenKind::BlockComment,
                text,
                line: start_line,
                col: start_col,
            });
            continue;
        }

        // PostgreSQL escape string E'...' or e'...'
        if (ch == 'E' || ch == 'e') && i + 1 < len && chars[i + 1] == '\'' {
            let start = i;
            i += 2;
            col += 2;
            let mut closed = false;
            while i < len {
                let c = chars[i];
                if c == '\\' && i + 1 < len {
                    i += 1;
                    col += 1;
                    if chars[i] == '\n' {
                        line += 1;
                        col = 1;
                    } else {
                        col += 1;
                    }
                    i += 1;
                    continue;
                }
                if c == '\'' {
                    if i + 1 < len && chars[i + 1] == '\'' {
                        i += 2;
                        col += 2;
                        continue;
                    }
                    i += 1;
                    col += 1;
                    closed = true;
                    break;
                }
                if c == '\n' {
                    line += 1;
                    col = 1;
                } else {
                    col += 1;
                }
                i += 1;
            }
            if !closed {
                return Err(format!(
                    "Unterminated string literal starting at line {}, col {}",
                    start_line, start_col
                ));
            }
            tokens.push(Token {
                kind: TokenKind::StringLiteral,
                text: chars[start..i].iter().collect(),
                line: start_line,
                col: start_col,
            });
            continue;
        }

        // Single-quoted string literal ('it''s')
        if ch == '\'' {
            let start = i;
            i += 1;
            col += 1;
            let mut closed = false;
            while i < len {
                let c = chars[i];
                if c == '\'' {
                    if i + 1 < len && chars[i + 1] == '\'' {
                        i += 2;
                        col += 2;
                        continue;
                    }
                    i += 1;
                    col += 1;
                    closed = true;
                    break;
                }
                if c == '\n' {
                    line += 1;
                    col = 1;
                } else {
                    col += 1;
                }
                i += 1;
            }
            if !closed {
                return Err(format!(
                    "Unterminated string literal starting at line {}, col {}",
                    start_line, start_col
                ));
            }
            tokens.push(Token {
                kind: TokenKind::StringLiteral,
                text: chars[start..i].iter().collect(),
                line: start_line,
                col: start_col,
            });
            continue;
        }

        // Double-quoted or backtick identifier
        if ch == '"' || ch == '`' {
            let quote = ch;
            let start = i;
            i += 1;
            col += 1;
            let mut closed = false;
            while i < len {
                let c = chars[i];
                if c == quote {
                    if i + 1 < len && chars[i + 1] == quote {
                        i += 2;
                        col += 2;
                        continue;
                    }
                    i += 1;
                    col += 1;
                    closed = true;
                    break;
                }
                if c == '\n' {
                    line += 1;
                    col = 1;
                } else {
                    col += 1;
                }
                i += 1;
            }
            if !closed {
                return Err(format!(
                    "Unterminated quoted identifier starting at line {}, col {}",
                    start_line, start_col
                ));
            }
            tokens.push(Token {
                kind: TokenKind::QuotedIdent,
                text: chars[start..i].iter().collect(),
                line: start_line,
                col: start_col,
            });
            continue;
        }

        // Numeric literal: digits or .digits
        if ch.is_ascii_digit() || (ch == '.' && i + 1 < len && chars[i + 1].is_ascii_digit()) {
            let start = i;
            if ch == '0' && i + 1 < len && (chars[i + 1] == 'x' || chars[i + 1] == 'X') {
                i += 2;
                col += 2;
                while i < len && chars[i].is_ascii_hexdigit() {
                    i += 1;
                    col += 1;
                }
            } else {
                let mut seen_dot = ch == '.';
                i += 1;
                col += 1;
                while i < len {
                    let c = chars[i];
                    if c.is_ascii_digit() {
                        i += 1;
                        col += 1;
                    } else if c == '.' && !seen_dot {
                        seen_dot = true;
                        i += 1;
                        col += 1;
                    } else {
                        break;
                    }
                }
                if i < len && (chars[i] == 'e' || chars[i] == 'E') {
                    let exp_start = i;
                    let exp_col = col;
                    i += 1;
                    col += 1;
                    if i < len && (chars[i] == '+' || chars[i] == '-') {
                        i += 1;
                        col += 1;
                    }
                    let digits_start = i;
                    while i < len && chars[i].is_ascii_digit() {
                        i += 1;
                        col += 1;
                    }
                    if i == digits_start {
                        // Roll back malformed exponent so it tokenizes separately
                        i = exp_start;
                        col = exp_col;
                    }
                }
            }
            tokens.push(Token {
                kind: TokenKind::Number,
                text: chars[start..i].iter().collect(),
                line: start_line,
                col: start_col,
            });
            continue;
        }

        // Positional parameter: $1, $2 ...
        if ch == '$' && i + 1 < len && chars[i + 1].is_ascii_digit() {
            let start = i;
            i += 1;
            col += 1;
            while i < len && chars[i].is_ascii_digit() {
                i += 1;
                col += 1;
            }
            tokens.push(Token {
                kind: TokenKind::Param,
                text: chars[start..i].iter().collect(),
                line: start_line,
                col: start_col,
            });
            continue;
        }

        // Multi-char operators (longest match first)
        if let Some(op_len) = match_multi_char_op(&chars, i) {
            let text: String = chars[i..i + op_len].iter().collect();
            i += op_len;
            col += op_len;
            tokens.push(Token {
                kind: TokenKind::Operator,
                text,
                line: start_line,
                col: start_col,
            });
            continue;
        }

        // Named parameter: :name (note :: was already matched above)
        if ch == ':'
            && i + 1 < len
            && (chars[i + 1].is_ascii_alphabetic() || chars[i + 1] == '_')
        {
            let start = i;
            i += 1;
            col += 1;
            while i < len && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
                col += 1;
            }
            tokens.push(Token {
                kind: TokenKind::Param,
                text: chars[start..i].iter().collect(),
                line: start_line,
                col: start_col,
            });
            continue;
        }

        // Positional ? parameter (note ?& and ?| were already matched above)
        if ch == '?' {
            i += 1;
            col += 1;
            tokens.push(Token {
                kind: TokenKind::Param,
                text: "?".to_string(),
                line: start_line,
                col: start_col,
            });
            continue;
        }

        // Punctuation
        if matches!(ch, '(' | ')' | ',' | ';' | '.' | '[' | ']') {
            if ch == '(' {
                paren_stack.push((start_line, start_col));
            } else if ch == ')' {
                if paren_stack.pop().is_none() {
                    return Err(format!(
                        "Unmatched closing parenthesis ')' at line {}, col {}",
                        start_line, start_col
                    ));
                }
            }
            i += 1;
            col += 1;
            tokens.push(Token {
                kind: TokenKind::Punct,
                text: ch.to_string(),
                line: start_line,
                col: start_col,
            });
            continue;
        }

        // Word (keyword or identifier)
        if ch.is_alphabetic() || ch == '_' {
            let start = i;
            i += 1;
            col += 1;
            while i < len && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '$') {
                i += 1;
                col += 1;
            }
            tokens.push(Token {
                kind: TokenKind::Word,
                text: chars[start..i].iter().collect(),
                line: start_line,
                col: start_col,
            });
            continue;
        }

        // Single-char operators & fallback symbols
        if matches!(
            ch,
            '=' | '<' | '>' | '+' | '-' | '*' | '/' | '%' | '^' | '~' | '!' | '&' | '|' | '#' | '@' | ':'
        ) {
            i += 1;
            col += 1;
            tokens.push(Token {
                kind: TokenKind::Operator,
                text: ch.to_string(),
                line: start_line,
                col: start_col,
            });
            continue;
        }

        return Err(format!(
            "Unexpected character '{}' at line {}, col {}",
            ch, start_line, start_col
        ));
    }

    if let Some((open_line, open_col)) = paren_stack.pop() {
        return Err(format!(
            "Unclosed parenthesis '(' opened at line {}, col {}",
            open_line, open_col
        ));
    }

    Ok(tokens)
}

fn match_multi_char_op(chars: &[char], i: usize) -> Option<usize> {
    let rem = chars.len() - i;
    if rem >= 3 {
        match (chars[i], chars[i + 1], chars[i + 2]) {
            ('-', '>', '>') | ('#', '>', '>') | ('!', '~', '*') => return Some(3),
            _ => {}
        }
    }
    if rem >= 2 {
        match (chars[i], chars[i + 1]) {
            ('!', '=')
            | ('<', '>')
            | ('<', '=')
            | ('>', '=')
            | ('|', '|')
            | (':', ':')
            | ('-', '>')
            | ('#', '>')
            | ('@', '>')
            | ('<', '@')
            | ('?', '&')
            | ('?', '|')
            | ('&', '&')
            | ('<', '<')
            | ('>', '>')
            | ('~', '*')
            | ('!', '~') => return Some(2),
            _ => {}
        }
    }
    None
}

/// Splits a token slice into statements separated by top-level `;`.
/// Trailing `;` is included in each statement slice if present.
/// Statements containing no non-comment tokens are still returned only if the whole input has no SQL tokens.
pub fn split_statements(tokens: &[Token]) -> Vec<&[Token]> {
    let mut stmts = Vec::new();
    let mut start = 0;
    let mut depth = 0usize;

    for (idx, tok) in tokens.iter().enumerate() {
        if tok.is_punct("(") {
            depth += 1;
        } else if tok.is_punct(")") {
            depth = depth.saturating_sub(1);
        } else if tok.is_punct(";") && depth == 0 {
            let slice = &tokens[start..=idx];
            if slice.iter().any(|t| !t.is_punct(";")) {
                stmts.push(slice);
            }
            start = idx + 1;
        }
    }

    if start < tokens.len() {
        let slice = &tokens[start..];
        if slice.iter().any(|t| !t.is_punct(";")) {
            stmts.push(slice);
        }
    }

    stmts
}
