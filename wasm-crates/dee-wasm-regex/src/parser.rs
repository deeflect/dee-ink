use crate::ast::{AssertKind, Ast, CharClass, ClassItem, Flags, ParsedPattern, Shorthand};

pub const MAX_GROUPS: usize = 16;
pub const MAX_QUANTIFIER: usize = 200;
const MAX_DEPTH: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError {
    pub pos: usize,
    pub message: String,
}

impl ParseError {
    pub fn new(pos: usize, message: impl Into<String>) -> Self {
        Self {
            pos,
            message: message.into(),
        }
    }

    pub fn format(&self) -> String {
        format!("Position {}: {}", self.pos, self.message)
    }
}

pub fn parse_pattern(raw: &str) -> Result<ParsedPattern, ParseError> {
    if raw.is_empty() {
        return Err(ParseError::new(0, "pattern cannot be empty"));
    }

    let (source, flags) = split_delimited_pattern(raw);
    if source.is_empty() {
        return Err(ParseError::new(1, "pattern cannot be empty"));
    }

    let chars: Vec<char> = source.chars().collect();
    let mut parser = Parser {
        chars: &chars,
        pos: 0,
        flags,
        group_count: 0,
        depth: 0,
    };

    let ast = parser.parse_alt()?;
    if parser.pos < parser.chars.len() {
        let ch = parser.chars[parser.pos];
        return Err(ParseError::new(
            parser.pos,
            format!("unexpected '{ch}'"),
        ));
    }

    Ok(ParsedPattern {
        ast,
        source: source.to_string(),
        flags,
        group_count: parser.group_count,
    })
}

fn split_delimited_pattern(raw: &str) -> (&str, Flags) {
    if !raw.starts_with('/') || raw.len() < 2 {
        return (raw, Flags::default());
    }
    let Some(last_slash) = raw[1..].rfind('/').map(|i| i + 1) else {
        return (raw, Flags::default());
    };
    // Ensure the closing slash is not escaped by an odd number of backslashes.
    let backslashes = raw[..last_slash]
        .chars()
        .rev()
        .take_while(|&c| c == '\\')
        .count();
    if backslashes % 2 == 1 {
        return (raw, Flags::default());
    }

    let flag_str = &raw[last_slash + 1..];
    if !flag_str.chars().all(|c| matches!(c, 'i' | 'm' | 'g')) {
        return (raw, Flags::default());
    }

    let mut flags = Flags::default();
    for c in flag_str.chars() {
        match c {
            'i' => flags.case_insensitive = true,
            'm' => flags.multiline = true,
            'g' => {}
            _ => {}
        }
    }
    (&raw[1..last_slash], flags)
}

struct Parser<'a> {
    chars: &'a [char],
    pos: usize,
    flags: Flags,
    group_count: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += 1;
        Some(ch)
    }

    fn parse_alt(&mut self) -> Result<Ast, ParseError> {
        let mut branches = vec![self.parse_concat()?];
        while self.peek() == Some('|') {
            self.pos += 1;
            branches.push(self.parse_concat()?);
        }
        if branches.len() == 1 {
            Ok(branches.pop().unwrap())
        } else {
            Ok(Ast::Alt(branches))
        }
    }

    fn parse_concat(&mut self) -> Result<Ast, ParseError> {
        let mut items = Vec::new();
        while let Some(ch) = self.peek() {
            if ch == ')' || ch == '|' {
                break;
            }
            items.push(self.parse_quantified()?);
        }
        match items.len() {
            0 => Ok(Ast::Empty),
            1 => Ok(items.pop().unwrap()),
            _ => Ok(Ast::Concat(items)),
        }
    }

    fn parse_quantified(&mut self) -> Result<Ast, ParseError> {
        let atom_pos = self.pos;
        let atom = self.parse_atom()?;

        let q_pos = self.pos;
        let Some((min, max)) = self.try_parse_quantifier()? else {
            return Ok(atom);
        };

        if matches!(atom, Ast::Assert(_) | Ast::FlagChange { .. } | Ast::Empty) {
            return Err(ParseError::new(
                atom_pos,
                "cannot apply quantifier to zero-width assertion or flag",
            ));
        }

        let lazy = if self.peek() == Some('?') {
            self.pos += 1;
            true
        } else {
            false
        };

        if let Some(next @ ('*' | '+' | '?' | '{')) = self.peek() {
            return Err(ParseError::new(
                self.pos,
                format!("unexpected stacked quantifier '{next}' after quantifier at position {q_pos}"),
            ));
        }

        Ok(Ast::Repeat {
            body: Box::new(atom),
            min,
            max,
            lazy,
        })
    }

    fn try_parse_quantifier(&mut self) -> Result<Option<(usize, Option<usize>)>, ParseError> {
        match self.peek() {
            Some('*') => {
                self.pos += 1;
                Ok(Some((0, None)))
            }
            Some('+') => {
                self.pos += 1;
                Ok(Some((1, None)))
            }
            Some('?') => {
                self.pos += 1;
                Ok(Some((0, Some(1))))
            }
            Some('{') => self.parse_counted_quantifier().map(Some),
            _ => Ok(None),
        }
    }

    fn parse_counted_quantifier(&mut self) -> Result<(usize, Option<usize>), ParseError> {
        let start = self.pos;
        self.pos += 1; // consume '{'
        let min = self.parse_uint(start)?;
        if min > MAX_QUANTIFIER {
            return Err(ParseError::new(
                start,
                format!("quantifier min {min} exceeds limit ({MAX_QUANTIFIER})"),
            ));
        }

        match self.peek() {
            Some('}') => {
                self.pos += 1;
                Ok((min, Some(min)))
            }
            Some(',') => {
                self.pos += 1;
                if self.peek() == Some('}') {
                    self.pos += 1;
                    Ok((min, None))
                } else {
                    let max = self.parse_uint(start)?;
                    if max > MAX_QUANTIFIER {
                        return Err(ParseError::new(
                            start,
                            format!("quantifier max {max} exceeds limit ({MAX_QUANTIFIER})"),
                        ));
                    }
                    if max < min {
                        return Err(ParseError::new(
                            start,
                            format!("quantifier range {{{min},{max}}} has max < min"),
                        ));
                    }
                    if self.peek() != Some('}') {
                        return Err(ParseError::new(
                            self.pos,
                            "expected '}' to close quantifier",
                        ));
                    }
                    self.pos += 1;
                    Ok((min, Some(max)))
                }
            }
            _ => Err(ParseError::new(
                self.pos,
                "invalid quantifier syntax; expected ',' or '}'",
            )),
        }
    }

    fn parse_uint(&mut self, err_pos: usize) -> Result<usize, ParseError> {
        let start = self.pos;
        let mut val: usize = 0;
        while let Some(c) = self.peek() {
            if let Some(d) = c.to_digit(10) {
                val = val
                    .saturating_mul(10)
                    .saturating_add(d as usize);
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start {
            return Err(ParseError::new(
                err_pos,
                "expected number inside '{...}' quantifier",
            ));
        }
        Ok(val)
    }

    fn parse_atom(&mut self) -> Result<Ast, ParseError> {
        let pos = self.pos;
        let ch = self
            .bump()
            .ok_or_else(|| ParseError::new(pos, "unexpected end of pattern"))?;

        match ch {
            '(' => self.parse_group(pos),
            '[' => self.parse_class(pos),
            '\\' => self.parse_escape(pos),
            '.' => Ok(Ast::Any),
            '^' => Ok(Ast::Assert(if self.flags.multiline {
                AssertKind::StartLine
            } else {
                AssertKind::StartText
            })),
            '$' => Ok(Ast::Assert(if self.flags.multiline {
                AssertKind::EndLine
            } else {
                AssertKind::EndText
            })),
            '*' | '+' | '?' | '{' => Err(ParseError::new(
                pos,
                format!("nothing to repeat before '{ch}'"),
            )),
            ')' => Err(ParseError::new(pos, "unexpected ')'")),
            other => Ok(Ast::Literal {
                ch: other,
                ci: self.flags.case_insensitive,
            }),
        }
    }

    fn parse_group(&mut self, open_pos: usize) -> Result<Ast, ParseError> {
        if self.depth >= MAX_DEPTH {
            return Err(ParseError::new(
                open_pos,
                format!("group nesting exceeds maximum depth ({MAX_DEPTH})"),
            ));
        }
        self.depth += 1;
        let res = self.parse_group_inner(open_pos);
        self.depth -= 1;
        res
    }

    fn parse_group_inner(&mut self, open_pos: usize) -> Result<Ast, ParseError> {
        if self.peek() == Some('?') {
            self.pos += 1;
            match self.peek() {
                Some(':') => {
                    self.pos += 1;
                    let saved = self.flags;
                    let body = self.parse_alt()?;
                    self.flags = saved;
                    self.expect_close_paren(open_pos)?;
                    return Ok(Ast::Group {
                        index: None,
                        body: Box::new(body),
                    });
                }
                Some('=' | '!' | '<') => {
                    return Err(ParseError::new(
                        open_pos,
                        "lookaround assertions are not supported in linear-time NFA",
                    ));
                }
                Some('i' | 'm' | '-') => {
                    return self.parse_inline_flags(open_pos);
                }
                _ => {
                    return Err(ParseError::new(
                        open_pos,
                        "unsupported group modifier after '(?'",
                    ));
                }
            }
        }

        self.group_count += 1;
        if self.group_count > MAX_GROUPS {
            return Err(ParseError::new(
                open_pos,
                format!("maximum {MAX_GROUPS} capture groups exceeded"),
            ));
        }
        let index = self.group_count;
        let saved = self.flags;
        let body = self.parse_alt()?;
        self.flags = saved;
        self.expect_close_paren(open_pos)?;
        Ok(Ast::Group {
            index: Some(index),
            body: Box::new(body),
        })
    }

    fn parse_inline_flags(&mut self, open_pos: usize) -> Result<Ast, ParseError> {
        let mut next_flags = self.flags;
        let mut negating = false;
        let mut label = String::from("(?");

        while let Some(c) = self.peek() {
            match c {
                'i' => {
                    next_flags.case_insensitive = !negating;
                    label.push('i');
                    self.pos += 1;
                }
                'm' => {
                    next_flags.multiline = !negating;
                    label.push('m');
                    self.pos += 1;
                }
                '-' if !negating => {
                    negating = true;
                    label.push('-');
                    self.pos += 1;
                }
                ')' => {
                    self.pos += 1;
                    label.push(')');
                    self.flags = next_flags;
                    return Ok(Ast::FlagChange { label });
                }
                ':' => {
                    self.pos += 1;
                    let saved = self.flags;
                    self.flags = next_flags;
                    let body = self.parse_alt()?;
                    self.flags = saved;
                    self.expect_close_paren(open_pos)?;
                    return Ok(Ast::Group {
                        index: None,
                        body: Box::new(body),
                    });
                }
                _ => {
                    return Err(ParseError::new(
                        self.pos,
                        format!("unsupported inline flag '{c}' (supported: i, m)"),
                    ));
                }
            }
        }
        Err(ParseError::new(open_pos, "unclosed inline flag group"))
    }

    fn expect_close_paren(&mut self, open_pos: usize) -> Result<(), ParseError> {
        if self.peek() == Some(')') {
            self.pos += 1;
            Ok(())
        } else {
            Err(ParseError::new(open_pos, "unclosed '(' group"))
        }
    }

    fn parse_class(&mut self, open_pos: usize) -> Result<Ast, ParseError> {
        let negated = if self.peek() == Some('^') {
            self.pos += 1;
            true
        } else {
            false
        };

        let raw_start = self.pos;
        let mut items = Vec::new();

        while let Some(ch) = self.peek() {
            if ch == ']' {
                if items.is_empty() {
                    return Err(ParseError::new(open_pos, "empty character class"));
                }
                let raw: String = self.chars[raw_start..self.pos].iter().collect();
                self.pos += 1; // consume ']'
                return Ok(Ast::Class(CharClass {
                    negated,
                    ci: self.flags.case_insensitive,
                    items,
                    raw,
                }));
            }

            let item_pos = self.pos;
            let first = self.parse_class_atom()?;

            if self.peek() == Some('-') && self.chars.get(self.pos + 1).copied() != Some(']') {
                let dash_pos = self.pos;
                self.pos += 1; // consume '-'
                let second = self.parse_class_atom()?;
                match (first, second) {
                    (ClassAtom::Char(lo), ClassAtom::Char(hi)) => {
                        if hi < lo {
                            return Err(ParseError::new(
                                item_pos,
                                format!("invalid character range '{lo}-{hi}'"),
                            ));
                        }
                        items.push(ClassItem::Range(lo, hi));
                    }
                    _ => {
                        return Err(ParseError::new(
                            dash_pos,
                            "character range endpoints cannot be shorthand classes",
                        ));
                    }
                }
            } else {
                match first {
                    ClassAtom::Char(c) => items.push(ClassItem::Char(c)),
                    ClassAtom::Shorthand(sh) => items.push(ClassItem::Shorthand(sh)),
                }
            }
        }

        Err(ParseError::new(open_pos, "unclosed '[' character class"))
    }

    fn parse_class_atom(&mut self) -> Result<ClassAtom, ParseError> {
        let pos = self.pos;
        let ch = self
            .bump()
            .ok_or_else(|| ParseError::new(pos, "unclosed '[' character class"))?;
        if ch != '\\' {
            return Ok(ClassAtom::Char(ch));
        }

        let esc = self
            .bump()
            .ok_or_else(|| ParseError::new(pos, "trailing backslash in character class"))?;
        match esc {
            'd' => Ok(ClassAtom::Shorthand(Shorthand::Digit)),
            'D' => Ok(ClassAtom::Shorthand(Shorthand::NonDigit)),
            'w' => Ok(ClassAtom::Shorthand(Shorthand::Word)),
            'W' => Ok(ClassAtom::Shorthand(Shorthand::NonWord)),
            's' => Ok(ClassAtom::Shorthand(Shorthand::Space)),
            'S' => Ok(ClassAtom::Shorthand(Shorthand::NonSpace)),
            'n' => Ok(ClassAtom::Char('\n')),
            'r' => Ok(ClassAtom::Char('\r')),
            't' => Ok(ClassAtom::Char('\t')),
            'f' => Ok(ClassAtom::Char('\x0C')),
            'v' => Ok(ClassAtom::Char('\x0B')),
            '0' => Ok(ClassAtom::Char('\0')),
            c if c.is_ascii_punctuation() => Ok(ClassAtom::Char(c)),
            other => Err(ParseError::new(
                pos,
                format!("unknown escape '\\{other}' in character class"),
            )),
        }
    }

    fn parse_escape(&mut self, pos: usize) -> Result<Ast, ParseError> {
        let esc = self
            .bump()
            .ok_or_else(|| ParseError::new(pos, "trailing backslash"))?;

        match esc {
            'd' => Ok(Ast::Shorthand(Shorthand::Digit)),
            'D' => Ok(Ast::Shorthand(Shorthand::NonDigit)),
            'w' => Ok(Ast::Shorthand(Shorthand::Word)),
            'W' => Ok(Ast::Shorthand(Shorthand::NonWord)),
            's' => Ok(Ast::Shorthand(Shorthand::Space)),
            'S' => Ok(Ast::Shorthand(Shorthand::NonSpace)),
            'b' => Ok(Ast::Assert(AssertKind::WordBoundary)),
            'B' => Ok(Ast::Assert(AssertKind::NonWordBoundary)),
            'n' => Ok(Ast::Literal { ch: '\n', ci: false }),
            'r' => Ok(Ast::Literal { ch: '\r', ci: false }),
            't' => Ok(Ast::Literal { ch: '\t', ci: false }),
            'f' => Ok(Ast::Literal { ch: '\x0C', ci: false }),
            'v' => Ok(Ast::Literal { ch: '\x0B', ci: false }),
            '0' => Ok(Ast::Literal { ch: '\0', ci: false }),
            '1'..='9' => Err(ParseError::new(
                pos,
                "backreferences are not supported in linear-time NFA",
            )),
            c if c.is_ascii_punctuation() => Ok(Ast::Literal {
                ch: c,
                ci: self.flags.case_insensitive,
            }),
            other => Err(ParseError::new(pos, format!("unknown escape '\\{other}'"))),
        }
    }
}

enum ClassAtom {
    Char(char),
    Shorthand(Shorthand),
}
