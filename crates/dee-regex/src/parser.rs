//! Compact recursive-descent regex parser with byte spans and hard safety bounds.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use crate::ast::{
    AssertKind, CharClass, Expr, Flags, GroupKind, LookKind, Node, ParsedRegex, QuantMode, Span,
};
use crate::json::safe_slice;

pub const MAX_PATTERN_BYTES: usize = 16_384;
pub const MAX_NESTING_DEPTH: usize = 64;
pub const MAX_AST_NODES: usize = 4_096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParseError {
    pub message: &'static str,
    pub pos: usize,
}

impl ParseError {
    #[inline]
    const fn new(msg: &'static str, pos: usize) -> Self {
        Self { message: msg, pos }
    }
}

#[inline(never)]
pub fn parse_regex(pattern: &str, flags: Flags) -> Result<ParsedRegex, ParseError> {
    if pattern.len() > MAX_PATTERN_BYTES {
        return Err(ParseError::new("pattern exceeds 16 KiB limit", 0));
    }
    let mut p = Parser {
        src: pattern,
        bytes: pattern.as_bytes(),
        pos: 0,
        flags,
        depth: 0,
        nodes: 0,
        num_groups: 0,
        group_names: Vec::new(),
        has_lookaround: false,
        has_backref: false,
        has_possessive: false,
    };
    let root = p.parse_alt()?;
    if p.pos < p.bytes.len() {
        return Err(ParseError::new("unexpected ')'", p.pos));
    }
    Ok(ParsedRegex {
        pattern: String::from(pattern),
        flags,
        root,
        num_groups: p.num_groups,
        group_names: p.group_names,
        has_lookaround: p.has_lookaround,
        has_backref: p.has_backref,
        has_possessive: p.has_possessive,
        ast_nodes: p.nodes,
    })
}

struct Parser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    flags: Flags,
    depth: usize,
    nodes: usize,
    num_groups: u16,
    group_names: Vec<(u16, String)>,
    has_lookaround: bool,
    has_backref: bool,
    has_possessive: bool,
}

impl<'a> Parser<'a> {
    fn mk(&mut self, expr: Expr, start: usize) -> Result<Node, ParseError> {
        self.nodes += 1;
        if self.nodes > MAX_AST_NODES {
            return Err(ParseError::new("AST node limit exceeded", self.pos));
        }
        Ok(Node::new(expr, Span::new(start, self.pos)))
    }

    #[inline]
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn next_char(&mut self) -> Option<char> {
        let ch = self.src.get(self.pos..)?.chars().next()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    fn parse_alt(&mut self) -> Result<Node, ParseError> {
        let start = self.pos;
        let first = self.parse_seq()?;
        if self.peek() != Some(b'|') {
            return Ok(first);
        }
        let mut branches = Vec::new();
        branches.push(first);
        while self.peek() == Some(b'|') {
            self.pos += 1;
            branches.push(self.parse_seq()?);
        }
        self.mk(Expr::Alt(branches), start)
    }

    fn parse_seq(&mut self) -> Result<Node, ParseError> {
        let start = self.pos;
        let mut items = Vec::new();
        while let Some(b) = self.peek() {
            if b == b'|' || b == b')' {
                break;
            }
            items.push(self.parse_quantified()?);
        }
        match items.len() {
            0 => self.mk(Expr::Empty, start),
            1 => Ok(items.pop().unwrap_or_else(|| Node::new(Expr::Empty, Span::new(start, self.pos)))),
            _ => self.mk(Expr::Seq(items), start),
        }
    }

    fn parse_quantified(&mut self) -> Result<Node, ParseError> {
        let mut atom = self.parse_atom()?;
        loop {
            let q_start = atom.span.start;
            let (min, max) = match self.peek() {
                Some(b'*') => {
                    self.pos += 1;
                    (0, None)
                }
                Some(b'+') => {
                    self.pos += 1;
                    (1, None)
                }
                Some(b'?') => {
                    self.pos += 1;
                    (0, Some(1))
                }
                Some(b'{') => {
                    if let Some(q) = self.try_parse_brace_quant()? {
                        q
                    } else {
                        break;
                    }
                }
                _ => break,
            };
            if matches!(atom.kind, Expr::Assert(_)) {
                return Err(ParseError::new("cannot quantify assertion", q_start));
            }
            let mode = match self.peek() {
                Some(b'?') => {
                    self.pos += 1;
                    QuantMode::Lazy
                }
                Some(b'+') => {
                    self.pos += 1;
                    self.has_possessive = true;
                    QuantMode::Possessive
                }
                _ => QuantMode::Greedy,
            };
            atom = self.mk(
                Expr::Repeat {
                    inner: Box::new(atom),
                    min,
                    max,
                    mode,
                },
                q_start,
            )?;
        }
        Ok(atom)
    }

    fn try_parse_brace_quant(&mut self) -> Result<Option<(u32, Option<u32>)>, ParseError> {
        let save = self.pos;
        self.pos += 1;
        let Some(min) = self.read_u32() else {
            self.pos = save;
            return Ok(None);
        };
        let res = match self.peek() {
            Some(b'}') => {
                self.pos += 1;
                Some((min, Some(min)))
            }
            Some(b',') => {
                self.pos += 1;
                if self.peek() == Some(b'}') {
                    self.pos += 1;
                    Some((min, None))
                } else if let Some(max) = self.read_u32() {
                    if self.peek() == Some(b'}') {
                        self.pos += 1;
                        if max < min {
                            return Err(ParseError::new("quantifier max < min", save));
                        }
                        Some((min, Some(max)))
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            _ => None,
        };
        if res.is_none() {
            self.pos = save;
        }
        Ok(res)
    }

    fn read_u32(&mut self) -> Option<u32> {
        let start = self.pos;
        let mut val: u32 = 0;
        while let Some(b) = self.peek() {
            if !b.is_ascii_digit() {
                break;
            }
            val = val.saturating_mul(10).saturating_add((b - b'0') as u32);
            self.pos += 1;
        }
        (self.pos > start).then_some(val)
    }

    fn parse_atom(&mut self) -> Result<Node, ParseError> {
        let start = self.pos;
        let Some(b) = self.peek() else {
            return Err(ParseError::new("unexpected end", start));
        };
        let expr = match b {
            b'^' => {
                self.pos += 1;
                Expr::Assert(if self.flags.multiline { AssertKind::StartLine } else { AssertKind::StartText })
            }
            b'$' => {
                self.pos += 1;
                Expr::Assert(if self.flags.multiline { AssertKind::EndLine } else { AssertKind::EndText })
            }
            b'.' => {
                self.pos += 1;
                Expr::Any { dot_all: self.flags.dot_all }
            }
            b'(' => return self.parse_group(),
            b'[' => return self.parse_class(),
            b'\\' => return self.parse_escape(),
            b'*' | b'+' | b'?' => return Err(ParseError::new("dangling quantifier", start)),
            _ => {
                let Some(ch) = self.next_char() else {
                    return Err(ParseError::new("unexpected end", start));
                };
                Expr::Literal {
                    ch,
                    ignore_case: self.flags.ignore_case,
                }
            }
        };
        self.mk(expr, start)
    }

    #[inline(never)]
    fn parse_group(&mut self) -> Result<Node, ParseError> {
        let start = self.pos;
        self.depth += 1;
        if self.depth > MAX_NESTING_DEPTH {
            return Err(ParseError::new("nesting depth limit exceeded", start));
        }
        self.pos += 1;
        let saved_flags = self.flags;

        enum Wrap {
            Group(GroupKind),
            Look(LookKind),
            InlineEmpty,
            Backref(u16),
        }

        let wrap = if self.peek() == Some(b'?') {
            self.pos += 1;
            if self.peek() == Some(b'P') && self.bytes.get(self.pos + 1) == Some(&b'<') {
                self.pos += 1; // normalize Python `(?P<name>...)` to `(?<name>...)`
            }
            match self.peek() {
                Some(b':' | b'>') => {
                    self.pos += 1;
                    Wrap::Group(GroupKind::NonCapturing)
                }
                Some(b'=') => {
                    self.pos += 1;
                    self.has_lookaround = true;
                    Wrap::Look(LookKind::PosAhead)
                }
                Some(b'!') => {
                    self.pos += 1;
                    self.has_lookaround = true;
                    Wrap::Look(LookKind::NegAhead)
                }
                Some(b'<') => {
                    self.pos += 1;
                    match self.peek() {
                        Some(b'=') => {
                            self.pos += 1;
                            self.has_lookaround = true;
                            Wrap::Look(LookKind::PosBehind)
                        }
                        Some(b'!') => {
                            self.pos += 1;
                            self.has_lookaround = true;
                            Wrap::Look(LookKind::NegBehind)
                        }
                        _ => Wrap::Group(self.parse_named_group()?),
                    }
                }
                Some(b'P') => {
                    self.pos += 1;
                    if self.peek() == Some(b'=') {
                        self.pos += 1;
                        let name_pos = self.pos;
                        let name = self.read_group_name(b')')?;
                        let idx = self.resolve_group_name(&name, name_pos)?;
                        self.has_backref = true;
                        Wrap::Backref(idx)
                    } else {
                        return Err(ParseError::new("unsupported (?...)", start));
                    }
                }
                Some(b'i' | b'm' | b's' | b'u' | b'x' | b'-') => {
                    let mut setting = true;
                    let mut scoped = false;
                    loop {
                        match self.peek() {
                            Some(b'-') => setting = false,
                            Some(b'i') => self.flags.ignore_case = setting,
                            Some(b'm') => self.flags.multiline = setting,
                            Some(b's') => self.flags.dot_all = setting,
                            Some(b'u' | b'x') => {}
                            Some(b':') => {
                                self.pos += 1;
                                scoped = true;
                                break;
                            }
                            Some(b')') => {
                                self.pos += 1;
                                break;
                            }
                            _ => return Err(ParseError::new("invalid inline flag", self.pos)),
                        }
                        self.pos += 1;
                    }
                    if scoped { Wrap::Group(GroupKind::NonCapturing) } else { Wrap::InlineEmpty }
                }
                _ => return Err(ParseError::new("unsupported (?...)", start)),
            }
        } else {
            self.num_groups = self.num_groups.saturating_add(1);
            Wrap::Group(GroupKind::Capturing(self.num_groups))
        };

        let expr = match wrap {
            Wrap::InlineEmpty => Expr::Empty,
            Wrap::Backref(idx) => {
                self.flags = saved_flags;
                Expr::Backref(idx)
            }
            Wrap::Group(kind) => {
                let inner = self.parse_alt()?;
                self.expect_close(start)?;
                self.flags = saved_flags;
                Expr::Group { kind, inner: Box::new(inner) }
            }
            Wrap::Look(kind) => {
                let inner = self.parse_alt()?;
                self.expect_close(start)?;
                self.flags = saved_flags;
                Expr::Lookaround { kind, inner: Box::new(inner) }
            }
        };
        self.depth -= 1;
        self.mk(expr, start)
    }

    fn parse_named_group(&mut self) -> Result<GroupKind, ParseError> {
        let name_pos = self.pos;
        let name = self.read_group_name(b'>')?;
        if self.group_names.iter().any(|(_, existing)| existing == &name) {
            return Err(ParseError::new("duplicate group name", name_pos));
        }
        self.num_groups = self.num_groups.saturating_add(1);
        let idx = self.num_groups;
        self.group_names.push((idx, name.clone()));
        Ok(GroupKind::Named(idx, name))
    }

    fn resolve_group_name(&self, name: &str, pos: usize) -> Result<u16, ParseError> {
        for &(idx, ref existing) in &self.group_names {
            if existing == name {
                return Ok(idx);
            }
        }
        Err(ParseError::new("unknown group name", pos))
    }

    fn read_group_name(&mut self, term: u8) -> Result<String, ParseError> {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if b == term {
                let s = safe_slice(self.src, start, self.pos);
                self.pos += 1;
                if s.is_empty() {
                    return Err(ParseError::new("invalid group name", start));
                }
                return Ok(String::from(s));
            }
            if !(b.is_ascii_alphanumeric() || b == b'_') {
                return Err(ParseError::new("invalid group name", self.pos));
            }
            self.pos += 1;
        }
        Err(ParseError::new("invalid group name", start))
    }

    fn expect_close(&mut self, open_pos: usize) -> Result<(), ParseError> {
        if self.peek() == Some(b')') {
            self.pos += 1;
            Ok(())
        } else {
            Err(ParseError::new("unclosed '('", open_pos))
        }
    }

    #[inline(never)]
    fn parse_class(&mut self) -> Result<Node, ParseError> {
        let start = self.pos;
        self.pos += 1;
        let negated = self.peek() == Some(b'^');
        if negated {
            self.pos += 1;
        }
        let mut ranges: Vec<(u32, u32)> = Vec::new();
        let mut first = true;
        while let Some(b) = self.peek() {
            if b == b']' && !first {
                self.pos += 1;
                let mut cls = CharClass {
                    negated,
                    ranges,
                    span: Span::new(start, self.pos),
                };
                if self.flags.ignore_case {
                    cls.add_case_fold();
                } else {
                    cls.normalize();
                }
                return self.mk(Expr::Class(cls), start);
            }
            first = false;
            match self.parse_class_item()? {
                ClassItem::Single(lo) => {
                    if self.peek() == Some(b'-')
                        && self.bytes.get(self.pos + 1).copied().map(|x| x != b']').unwrap_or(false)
                    {
                        self.pos += 1;
                        match self.parse_class_item()? {
                            ClassItem::Single(hi) => {
                                if hi < lo {
                                    return Err(ParseError::new("class range out of order", self.pos));
                                }
                                ranges.push((lo as u32, hi as u32));
                            }
                            ClassItem::Ranges(rs) => {
                                ranges.push((lo as u32, lo as u32));
                                ranges.push((b'-' as u32, b'-' as u32));
                                for r in rs {
                                    ranges.push(r);
                                }
                            }
                        }
                    } else {
                        ranges.push((lo as u32, lo as u32));
                    }
                }
                ClassItem::Ranges(rs) => {
                    for r in rs {
                        ranges.push(r);
                    }
                }
            }
        }
        Err(ParseError::new("unclosed '['", start))
    }

    fn parse_class_item(&mut self) -> Result<ClassItem, ParseError> {
        if self.peek() == Some(b'\\') {
            self.pos += 1;
            let Some(ch) = self.next_char() else {
                return Err(ParseError::new("trailing '\\'", self.pos));
            };
            return Ok(match ch {
                'd' | 'w' | 's' => ClassItem::Ranges(shorthand_ranges(ch as u8).to_vec()),
                'D' | 'W' | 'S' => {
                    ClassItem::Ranges(invert_ranges(shorthand_ranges(ch.to_ascii_lowercase() as u8)))
                }
                'b' => ClassItem::Single('\x08'),
                other => ClassItem::Single(self.resolve_lit_escape(other)?.0),
            });
        }
        let Some(ch) = self.next_char() else {
            return Err(ParseError::new("unclosed '['", self.pos));
        };
        Ok(ClassItem::Single(ch))
    }

    #[inline(never)]
    fn parse_escape(&mut self) -> Result<Node, ParseError> {
        let start = self.pos;
        self.pos += 1;
        let Some(ch) = self.next_char() else {
            return Err(ParseError::new("trailing '\\'", start));
        };
        let expr = match ch {
            'd' | 'D' | 'w' | 'W' | 's' | 'S' => Expr::Class(CharClass {
                negated: ch.is_ascii_uppercase(),
                ranges: shorthand_ranges(ch.to_ascii_lowercase() as u8).to_vec(),
                span: Span::new(start, self.pos),
            }),
            'b' => Expr::Assert(AssertKind::WordBoundary),
            'B' => Expr::Assert(AssertKind::NonWordBoundary),
            'A' => Expr::Assert(AssertKind::StartText),
            'z' | 'Z' => Expr::Assert(AssertKind::EndText),
            '1'..='9' => {
                self.has_backref = true;
                Expr::Backref((ch as u8 - b'0') as u16)
            }
            'k' => {
                if self.peek() != Some(b'<') {
                    return Err(ParseError::new("expected '<' after \\k", self.pos));
                }
                self.pos += 1;
                let name_pos = self.pos;
                let name = self.read_group_name(b'>')?;
                let idx = self.resolve_group_name(&name, name_pos)?;
                self.has_backref = true;
                Expr::Backref(idx)
            }
            'p' | 'P' if self.peek() == Some(b'{') => {
                self.pos += 1;
                while let Some(b) = self.peek() {
                    self.pos += 1;
                    if b == b'}' {
                        break;
                    }
                }
                Expr::Class(CharClass {
                    negated: ch == 'P',
                    ranges: shorthand_ranges(b'L').to_vec(),
                    span: Span::new(start, self.pos),
                })
            }
            other => {
                let (c, ic) = self.resolve_lit_escape(other)?;
                Expr::Literal { ch: c, ignore_case: ic }
            }
        };
        self.mk(expr, start)
    }

    fn resolve_lit_escape(&mut self, ch: char) -> Result<(char, bool), ParseError> {
        Ok(match ch {
            'x' => (self.parse_hex(2, false)?, self.flags.ignore_case),
            'u' => (self.parse_hex(4, self.peek() == Some(b'{'))?, self.flags.ignore_case),
            _ => match ctrl_escape(ch) {
                Some(c) => (c, false),
                None => (ch, self.flags.ignore_case),
            },
        })
    }

    #[inline(never)]
    fn parse_hex(&mut self, fixed: usize, braced: bool) -> Result<char, ParseError> {
        let start = self.pos;
        if braced {
            self.pos += 1;
        }
        let mut val: u32 = 0;
        let mut count = 0usize;
        let limit = if braced { 6 } else { fixed };
        loop {
            let Some(b) = self.peek() else {
                return Err(ParseError::new("invalid hex escape", start));
            };
            if braced && b == b'}' {
                self.pos += 1;
                if count == 0 {
                    return Err(ParseError::new("invalid hex escape", start));
                }
                break;
            }
            let d = match b {
                b'0'..=b'9' => (b - b'0') as u32,
                b'a'..=b'f' => (b - b'a' + 10) as u32,
                b'A'..=b'F' => (b - b'A' + 10) as u32,
                _ => return Err(ParseError::new("invalid hex escape", self.pos)),
            };
            val = (val << 4) | d;
            self.pos += 1;
            count += 1;
            if !braced && count == fixed {
                break;
            }
            if count > limit {
                return Err(ParseError::new("invalid hex escape", self.pos));
            }
        }
        char::from_u32(val).ok_or_else(|| ParseError::new("invalid hex escape", start))
    }
}

fn ctrl_escape(ch: char) -> Option<char> {
    Some(match ch {
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        'f' => '\x0c',
        'v' => '\x0b',
        '0' => '\0',
        _ => return None,
    })
}

enum ClassItem {
    Single(char),
    Ranges(Vec<(u32, u32)>),
}

fn shorthand_ranges(kind: u8) -> &'static [(u32, u32)] {
    const D: &[(u32, u32)] = &[(b'0' as u32, b'9' as u32)];
    const W: &[(u32, u32)] = &[
        (b'0' as u32, b'9' as u32),
        (b'A' as u32, b'Z' as u32),
        (b'_' as u32, b'_' as u32),
        (b'a' as u32, b'z' as u32),
    ];
    const S: &[(u32, u32)] = &[(0x09, 0x0d), (0x20, 0x20)];
    const L: &[(u32, u32)] = &[
        (b'A' as u32, b'Z' as u32),
        (b'a' as u32, b'z' as u32),
        (0x80, 0x10FFFF),
    ];
    match kind {
        b'd' => D,
        b'w' => W,
        b's' => S,
        b'L' => L,
        _ => &[],
    }
}

fn invert_ranges(rs: &[(u32, u32)]) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    let mut cur: u32 = 0;
    for &(lo, hi) in rs {
        if cur < lo {
            out.push((cur, lo - 1));
        }
        cur = hi.saturating_add(1);
    }
    if cur <= 0x10FFFF {
        out.push((cur, 0x10FFFF));
    }
    out
}
