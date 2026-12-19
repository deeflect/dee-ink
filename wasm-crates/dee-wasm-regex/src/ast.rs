#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Flags {
    pub case_insensitive: bool,
    pub multiline: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shorthand {
    Digit,
    NonDigit,
    Word,
    NonWord,
    Space,
    NonSpace,
}

impl Shorthand {
    pub fn matches(self, c: char) -> bool {
        match self {
            Shorthand::Digit => c.is_ascii_digit(),
            Shorthand::NonDigit => !c.is_ascii_digit(),
            Shorthand::Word => is_word_char(c),
            Shorthand::NonWord => !is_word_char(c),
            Shorthand::Space => is_space_char(c),
            Shorthand::NonSpace => !is_space_char(c),
        }
    }
}

#[inline]
pub fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

#[inline]
pub fn is_space_char(c: char) -> bool {
    c.is_whitespace()
}

#[inline]
pub fn eq_char(a: char, b: char, ci: bool) -> bool {
    if a == b {
        return true;
    }
    if !ci {
        return false;
    }
    if a.is_ascii() && b.is_ascii() {
        return a.eq_ignore_ascii_case(&b);
    }
    a.to_lowercase().eq(b.to_lowercase())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClassItem {
    Char(char),
    Range(char, char),
    Shorthand(Shorthand),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CharClass {
    pub negated: bool,
    pub ci: bool,
    pub items: Vec<ClassItem>,
    pub raw: String,
}

impl CharClass {
    pub fn matches(&self, c: char) -> bool {
        let mut hit = false;
        for item in &self.items {
            let matched = match *item {
                ClassItem::Char(ch) => eq_char(c, ch, self.ci),
                ClassItem::Range(lo, hi) => range_matches(c, lo, hi, self.ci),
                ClassItem::Shorthand(sh) => sh.matches(c),
            };
            if matched {
                hit = true;
                break;
            }
        }
        if self.negated {
            !hit
        } else {
            hit
        }
    }
}

fn range_matches(c: char, lo: char, hi: char, ci: bool) -> bool {
    if c >= lo && c <= hi {
        return true;
    }
    if !ci {
        return false;
    }
    if c.is_ascii() {
        let lower = c.to_ascii_lowercase();
        let upper = c.to_ascii_uppercase();
        return (lower >= lo && lower <= hi) || (upper >= lo && upper <= hi);
    }
    for lc in c.to_lowercase() {
        if lc >= lo && lc <= hi {
            return true;
        }
    }
    for uc in c.to_uppercase() {
        if uc >= lo && uc <= hi {
            return true;
        }
    }
    false
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssertKind {
    StartText,
    EndText,
    StartLine,
    EndLine,
    WordBoundary,
    NonWordBoundary,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ast {
    Empty,
    Literal {
        ch: char,
        ci: bool,
    },
    Any,
    Shorthand(Shorthand),
    Class(CharClass),
    Assert(AssertKind),
    Concat(Vec<Ast>),
    Alt(Vec<Ast>),
    Group {
        index: Option<usize>,
        body: Box<Ast>,
    },
    Repeat {
        body: Box<Ast>,
        min: usize,
        max: Option<usize>,
        lazy: bool,
    },
    FlagChange {
        label: String,
    },
}

#[derive(Clone, Debug)]
pub struct ParsedPattern {
    pub ast: Ast,
    pub source: String,
    pub flags: Flags,
    pub group_count: usize,
}
