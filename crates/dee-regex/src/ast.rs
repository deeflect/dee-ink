//! Regex AST, flags, byte spans, and compact ASCII/Unicode character-set algebra.

use alloc::string::String;
use alloc::vec::Vec;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Flags {
    pub ignore_case: bool,
    pub multiline: bool,
    pub dot_all: bool,
    pub global: bool,
}

impl Flags {
    pub fn parse(s: &str) -> Result<Self, &'static str> {
        let mut f = Flags::default();
        for b in s.bytes() {
            match b {
                b'i' => f.ignore_case = true,
                b'm' => f.multiline = true,
                b's' => f.dot_all = true,
                b'g' => f.global = true,
                b'u' | b'y' | b'd' | b'v' | b'x' => {}
                _ => return Err("unknown regex flag"),
            }
        }
        Ok(f)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    #[inline]
    pub const fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssertKind {
    StartLine,
    EndLine,
    StartText,
    EndText,
    WordBoundary,
    NonWordBoundary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuantMode {
    Greedy,
    Lazy,
    Possessive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LookKind {
    PosAhead,
    NegAhead,
    PosBehind,
    NegBehind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupKind {
    Capturing(u16),
    Named(u16, String),
    NonCapturing,
}

/// Inclusive Unicode scalar ranges `[lo, hi]`, normalized sorted and non-overlapping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CharClass {
    pub negated: bool,
    pub ranges: Vec<(u32, u32)>,
    pub span: Span,
}

impl CharClass {
    pub fn normalize(&mut self) {
        // Tiny in-place insertion sort avoids std driftsort bloat in WASM.
        let len = self.ranges.len();
        for i in 1..len {
            let cur = self.ranges[i];
            let mut j = i;
            while j > 0 && self.ranges[j - 1].0 > cur.0 {
                self.ranges[j] = self.ranges[j - 1];
                j -= 1;
            }
            self.ranges[j] = cur;
        }
        if len <= 1 {
            return;
        }
        let mut out: Vec<(u32, u32)> = Vec::with_capacity(len);
        for (lo, hi) in self.ranges.iter().copied() {
            if let Some(last) = out.last_mut() {
                if lo <= last.1.saturating_add(1) {
                    if hi > last.1 {
                        last.1 = hi;
                    }
                    continue;
                }
            }
            out.push((lo, hi));
        }
        self.ranges = out;
    }

    pub fn add_case_fold(&mut self) {
        let orig = self.ranges.len();
        for i in 0..orig {
            let (lo, hi) = self.ranges[i];
            let a = lo.max(b'A' as u32);
            let b = hi.min(b'Z' as u32);
            if a <= b {
                self.ranges.push((a + 32, b + 32));
            }
            let c = lo.max(b'a' as u32);
            let d = hi.min(b'z' as u32);
            if c <= d {
                self.ranges.push((c - 32, d - 32));
            }
        }
        self.normalize();
    }

    #[inline]
    pub fn matches(&self, ch: char) -> bool {
        let cp = ch as u32;
        let mut hit = false;
        for &(lo, hi) in &self.ranges {
            if cp < lo {
                break;
            }
            if cp <= hi {
                hit = true;
                break;
            }
        }
        if self.negated { !hit } else { hit }
    }

    pub fn to_charset(&self) -> Charset {
        let mut lo: u64 = 0;
        let mut hi: u64 = 0;
        for &(a, b) in &self.ranges {
            if b >= 127 {
                hi |= Charset::NON_ASCII_BIT;
            }
            if a < 127 {
                let end = b.min(126);
                for c in a..=end {
                    if c < 64 {
                        lo |= 1u64 << c;
                    } else {
                        hi |= 1u64 << (c - 64);
                    }
                }
            }
        }
        if self.negated {
            Charset {
                lo: !lo,
                hi: (!hi) | Charset::NON_ASCII_BIT,
            }
        } else {
            Charset { lo, hi }
        }
    }
}

/// Compact 16-byte 128-bit charset: bits 0..126 = ASCII 0..126, bit 127 (hi bit 63) = non-ASCII/DEL.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Charset {
    pub lo: u64,
    pub hi: u64,
}

impl Charset {
    pub const NON_ASCII_BIT: u64 = 1u64 << 63;

    pub const EMPTY: Self = Self { lo: 0, hi: 0 };

    pub const ALL: Self = Self {
        lo: u64::MAX,
        hi: u64::MAX,
    };

    #[inline(never)]
    pub fn from_char(c: char, ignore_case: bool) -> Self {
        let cp = c as u32;
        if cp < 127 {
            let mut cs = Self::EMPTY;
            cs.set_ascii(cp as u8);
            if ignore_case {
                if (b'a' as u32..=b'z' as u32).contains(&cp) {
                    cs.set_ascii((cp - 32) as u8);
                } else if (b'A' as u32..=b'Z' as u32).contains(&cp) {
                    cs.set_ascii((cp + 32) as u8);
                }
            }
            cs
        } else {
            Self {
                lo: 0,
                hi: Self::NON_ASCII_BIT,
            }
        }
    }

    #[inline]
    fn set_ascii(&mut self, b: u8) {
        if b < 64 {
            self.lo |= 1u64 << b;
        } else if b < 127 {
            self.hi |= 1u64 << (b - 64);
        }
    }

    #[inline]
    pub fn dot(dot_all: bool) -> Self {
        if dot_all {
            Self::ALL
        } else {
            Self {
                lo: !(1u64 << (b'\n' as u32)),
                hi: u64::MAX,
            }
        }
    }

    #[inline]
    pub fn union(self, other: Self) -> Self {
        Self {
            lo: self.lo | other.lo,
            hi: self.hi | other.hi,
        }
    }

    #[inline]
    pub fn intersect(self, other: Self) -> Self {
        Self {
            lo: self.lo & other.lo,
            hi: self.hi & other.hi,
        }
    }

    #[inline]
    pub fn is_empty(self) -> bool {
        (self.lo | self.hi) == 0
    }

    #[inline]
    pub fn has_ascii(self) -> bool {
        (self.lo | (self.hi & !Self::NON_ASCII_BIT)) != 0
    }

    #[inline]
    pub fn overlaps(self, other: Self) -> bool {
        ((self.lo & other.lo) | (self.hi & other.hi)) != 0
    }

    #[inline]
    pub fn is_subset_of(self, sup: Self) -> bool {
        ((self.lo & !sup.lo) | (self.hi & !sup.hi)) == 0
    }

    #[inline]
    pub fn contains_char(self, c: char) -> bool {
        let cp = c as u32;
        if cp < 127 {
            self.contains_ascii(cp as u8)
        } else {
            (self.hi & Self::NON_ASCII_BIT) != 0
        }
    }

    #[inline]
    pub fn contains_ascii(self, b: u8) -> bool {
        if b < 64 {
            ((self.lo >> b) & 1) != 0
        } else if b < 127 {
            ((self.hi >> (b - 64)) & 1) != 0
        } else {
            false
        }
    }

    #[inline(never)]
    pub fn pick_witness(self) -> Option<char> {
        for &b in b"ab0x _-/.:@#!<>=,+*?;|[](){}" {
            if self.contains_ascii(b) {
                return Some(b as char);
            }
        }
        if self.lo != 0 {
            return char::from_u32(self.lo.trailing_zeros());
        }
        let hi_ascii = self.hi & !Self::NON_ASCII_BIT;
        if hi_ascii != 0 {
            return char::from_u32(64 + hi_ascii.trailing_zeros());
        }
        ((self.hi & Self::NON_ASCII_BIT) != 0).then_some('é')
    }

    #[inline(never)]
    pub fn pick_non_member(self) -> char {
        for &b in b"!#?@~\n" {
            if !self.contains_ascii(b) {
                return b as char;
            }
        }
        for b in 33u8..127u8 {
            if !self.contains_ascii(b) {
                return b as char;
            }
        }
        '\n'
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub kind: Expr,
    pub span: Span,
}

impl Node {
    pub fn new(kind: Expr, span: Span) -> Self {
        Self { kind, span }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expr {
    Empty,
    Literal {
        ch: char,
        ignore_case: bool,
    },
    Any {
        dot_all: bool,
    },
    Class(CharClass),
    Assert(AssertKind),
    Seq(Vec<Node>),
    Alt(Vec<Node>),
    Repeat {
        inner: alloc::boxed::Box<Node>,
        min: u32,
        max: Option<u32>,
        mode: QuantMode,
    },
    Group {
        kind: GroupKind,
        inner: alloc::boxed::Box<Node>,
    },
    Lookaround {
        kind: LookKind,
        inner: alloc::boxed::Box<Node>,
    },
    Backref(u16),
}

#[derive(Debug, Clone)]
pub struct ParsedRegex {
    pub pattern: String,
    pub flags: Flags,
    pub root: Node,
    pub num_groups: u16,
    pub group_names: Vec<(u16, String)>,
    pub has_lookaround: bool,
    pub has_backref: bool,
    pub has_possessive: bool,
    pub ast_nodes: usize,
}

#[inline]
pub fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

#[inline]
pub fn ascii_fold_eq(a: char, b: char) -> bool {
    a == b || a.to_ascii_lowercase() == b.to_ascii_lowercase()
}
