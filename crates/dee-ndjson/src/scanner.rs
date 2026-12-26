//! Zero-allocation single-pass field-projecting JSON line scanner.
//! Supports dotted nested paths (`a.b.c`), flat dotted keys (`"a.b"`), escaped strings & `\uXXXX`
//! surrogate pairs, strict structural JSON validation, and zero-copy fast-skip of unneeded fields.

use alloc::string::String;
use alloc::vec::Vec;

use crate::util::bytes_to_string;

const MAX_JSON_DEPTH: usize = 64;
const MAX_SCHEMA_DEPTH: usize = 8;

#[derive(Clone, Debug)]
pub struct CompiledPath {
    pub full: Vec<u8>,
    pub segs: Vec<Vec<u8>>,
}

impl CompiledPath {
    pub fn parse(path: &str) -> Self {
        let trimmed = path.trim();
        let full = trimmed.as_bytes().to_vec();
        let mut segs = Vec::new();
        for part in trimmed.split('.') {
            if !part.is_empty() {
                segs.push(part.as_bytes().to_vec());
            }
        }
        if segs.is_empty() {
            segs.push(full.clone());
        }
        Self { full, segs }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldKind {
    String,
    Number,
    Bool,
    Null,
    Object,
    Array,
}

#[derive(Clone, Copy, Debug)]
pub enum RawVal<'a> {
    Str { raw: &'a [u8], escaped: bool },
    Num(&'a [u8]),
    Bool(bool),
    Null,
    RawJson(&'a [u8]),
}

impl<'a> RawVal<'a> {
    /// Materialize string/scalar representation into `buf`, returning the byte slice.
    pub fn as_text_bytes<'b>(&self, buf: &'b mut Vec<u8>) -> &'b [u8]
    where
        'a: 'b,
    {
        match *self {
            RawVal::Str { raw, escaped } => {
                if !escaped {
                    raw
                } else {
                    buf.clear();
                    unescape_json_str(raw, buf);
                    buf.as_slice()
                }
            }
            RawVal::Num(b) => b,
            RawVal::Bool(true) => b"true",
            RawVal::Bool(false) => b"false",
            RawVal::Null => b"null",
            RawVal::RawJson(b) => b,
        }
    }

    pub fn to_owned_string(&self) -> String {
        let mut buf = Vec::new();
        let b = self.as_text_bytes(&mut buf);
        bytes_to_string(b)
    }
}

/// Unescape JSON string interior bytes (without surrounding quotes) into `out`.
pub fn unescape_json_str(raw: &[u8], out: &mut Vec<u8>) -> bool {
    let mut i = 0usize;
    let n = raw.len();
    while i < n {
        let b = raw[i];
        if b != b'\\' {
            out.push(b);
            i += 1;
            continue;
        }
        i += 1;
        if i >= n {
            return false;
        }
        match raw[i] {
            b'"' => {
                out.push(b'"');
                i += 1;
            }
            b'\\' => {
                out.push(b'\\');
                i += 1;
            }
            b'/' => {
                out.push(b'/');
                i += 1;
            }
            b'b' => {
                out.push(0x08);
                i += 1;
            }
            b'f' => {
                out.push(0x0c);
                i += 1;
            }
            b'n' => {
                out.push(b'\n');
                i += 1;
            }
            b'r' => {
                out.push(b'\r');
                i += 1;
            }
            b't' => {
                out.push(b'\t');
                i += 1;
            }
            b'u' => {
                if i + 4 >= n {
                    return false;
                }
                let Some(u1) = parse_hex4(&raw[i + 1..i + 5]) else {
                    return false;
                };
                i += 5;
                let cp: u32 = if (0xD800..=0xDBFF).contains(&u1) {
                    // Surrogate pair
                    if i + 5 < n && raw[i] == b'\\' && raw[i + 1] == b'u' {
                        if let Some(u2) = parse_hex4(&raw[i + 2..i + 6]) {
                            if (0xDC00..=0xDFFF).contains(&u2) {
                                i += 6;
                                0x10000 + (((u1 as u32 - 0xD800) << 10) | (u2 as u32 - 0xDC00))
                            } else {
                                0xFFFD
                            }
                        } else {
                            return false;
                        }
                    } else {
                        0xFFFD
                    }
                } else if (0xDC00..=0xDFFF).contains(&u1) {
                    0xFFFD
                } else {
                    u1 as u32
                };
                if let Some(ch) = char::from_u32(cp) {
                    let mut utf8 = [0u8; 4];
                    out.extend_from_slice(ch.encode_utf8(&mut utf8).as_bytes());
                } else {
                    out.extend_from_slice("\u{FFFD}".as_bytes());
                }
            }
            _ => return false,
        }
    }
    true
}

#[inline]
fn hex_val(b: u8) -> Option<u16> {
    match b {
        b'0'..=b'9' => Some((b - b'0') as u16),
        b'a'..=b'f' => Some((b - b'a' + 10) as u16),
        b'A'..=b'F' => Some((b - b'A' + 10) as u16),
        _ => None,
    }
}

#[inline]
fn parse_hex4(b: &[u8]) -> Option<u16> {
    if b.len() < 4 {
        return None;
    }
    let a = hex_val(b[0])?;
    let c = hex_val(b[1])?;
    let d = hex_val(b[2])?;
    let e = hex_val(b[3])?;
    Some((a << 12) | (c << 8) | (d << 4) | e)
}

#[inline]
fn is_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n')
}

struct Cursor<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Cursor<'a> {
    #[inline]
    fn new(b: &'a [u8]) -> Self {
        Self { b, i: 0 }
    }

    #[inline]
    fn skip_ws(&mut self) {
        let len = self.b.len();
        while self.i < len && is_ws(self.b[self.i]) {
            self.i += 1;
        }
    }

    #[inline]
    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    /// Scan a JSON string starting at opening `"`. Returns `(raw_interior, has_escape)`.
    #[inline]
    fn scan_string(&mut self) -> Option<(&'a [u8], bool)> {
        if self.peek() != Some(b'"') {
            return None;
        }
        self.i += 1;
        let start = self.i;
        let bytes = self.b;
        let len = bytes.len();
        let mut escaped = false;
        while self.i < len {
            let c = bytes[self.i];
            if c == b'"' {
                let end = self.i;
                self.i += 1;
                return Some((&bytes[start..end], escaped));
            }
            if c == b'\\' {
                escaped = true;
                self.i += 1;
                if self.i >= len {
                    return None;
                }
                match bytes[self.i] {
                    b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => {
                        self.i += 1;
                    }
                    b'u' => {
                        if self.i + 4 >= len {
                            return None;
                        }
                        if hex_val(bytes[self.i + 1]).is_none()
                            || hex_val(bytes[self.i + 2]).is_none()
                            || hex_val(bytes[self.i + 3]).is_none()
                            || hex_val(bytes[self.i + 4]).is_none()
                        {
                            return None;
                        }
                        self.i += 5;
                    }
                    _ => return None,
                }
                continue;
            }
            if c < 0x20 {
                return None;
            }
            self.i += 1;
        }
        None
    }

    /// Scan and strictly validate a JSON number, returning its raw ASCII slice.
    #[inline]
    fn scan_number(&mut self) -> Option<&'a [u8]> {
        let start = self.i;
        let bytes = self.b;
        let len = bytes.len();
        if self.i < len && bytes[self.i] == b'-' {
            self.i += 1;
        }
        if self.i >= len {
            return None;
        }
        match bytes[self.i] {
            b'0' => {
                self.i += 1;
            }
            b'1'..=b'9' => {
                self.i += 1;
                while self.i < len && bytes[self.i].is_ascii_digit() {
                    self.i += 1;
                }
            }
            _ => return None,
        }
        if self.i < len && bytes[self.i] == b'.' {
            self.i += 1;
            let frac_start = self.i;
            while self.i < len && bytes[self.i].is_ascii_digit() {
                self.i += 1;
            }
            if self.i == frac_start {
                return None;
            }
        }
        if self.i < len && (bytes[self.i] == b'e' || bytes[self.i] == b'E') {
            self.i += 1;
            if self.i < len && (bytes[self.i] == b'+' || bytes[self.i] == b'-') {
                self.i += 1;
            }
            let exp_start = self.i;
            while self.i < len && bytes[self.i].is_ascii_digit() {
                self.i += 1;
            }
            if self.i == exp_start {
                return None;
            }
        }
        Some(&bytes[start..self.i])
    }

    #[inline]
    fn scan_literal(&mut self, lit: &[u8]) -> bool {
        if self.b.len().saturating_sub(self.i) < lit.len() {
            return false;
        }
        if &self.b[self.i..self.i + lit.len()] == lit {
            self.i += lit.len();
            true
        } else {
            false
        }
    }

    /// Strictly skip any JSON value without heap allocation.
    fn skip_value(&mut self, depth: usize) -> bool {
        if depth > MAX_JSON_DEPTH {
            return false;
        }
        self.skip_ws();
        let Some(c) = self.peek() else {
            return false;
        };
        match c {
            b'"' => self.scan_string().is_some(),
            b'-' | b'0'..=b'9' => self.scan_number().is_some(),
            b't' => self.scan_literal(b"true"),
            b'f' => self.scan_literal(b"false"),
            b'n' => self.scan_literal(b"null"),
            b'{' => {
                self.i += 1;
                self.skip_ws();
                if self.peek() == Some(b'}') {
                    self.i += 1;
                    return true;
                }
                loop {
                    self.skip_ws();
                    if self.scan_string().is_none() {
                        return false;
                    }
                    self.skip_ws();
                    if self.peek() != Some(b':') {
                        return false;
                    }
                    self.i += 1;
                    if !self.skip_value(depth + 1) {
                        return false;
                    }
                    self.skip_ws();
                    match self.peek() {
                        Some(b',') => {
                            self.i += 1;
                        }
                        Some(b'}') => {
                            self.i += 1;
                            return true;
                        }
                        _ => return false,
                    }
                }
            }
            b'[' => {
                self.i += 1;
                self.skip_ws();
                if self.peek() == Some(b']') {
                    self.i += 1;
                    return true;
                }
                loop {
                    if !self.skip_value(depth + 1) {
                        return false;
                    }
                    self.skip_ws();
                    match self.peek() {
                        Some(b',') => {
                            self.i += 1;
                        }
                        Some(b']') => {
                            self.i += 1;
                            return true;
                        }
                        _ => return false,
                    }
                }
            }
            _ => false,
        }
    }

    /// Capture any JSON value as a typed `RawVal<'a>`.
    fn scan_value(&mut self, depth: usize) -> Option<RawVal<'a>> {
        if depth > MAX_JSON_DEPTH {
            return None;
        }
        self.skip_ws();
        let c = self.peek()?;
        match c {
            b'"' => {
                let (raw, escaped) = self.scan_string()?;
                Some(RawVal::Str { raw, escaped })
            }
            b'-' | b'0'..=b'9' => {
                let raw = self.scan_number()?;
                Some(RawVal::Num(raw))
            }
            b't' => {
                if self.scan_literal(b"true") {
                    Some(RawVal::Bool(true))
                } else {
                    None
                }
            }
            b'f' => {
                if self.scan_literal(b"false") {
                    Some(RawVal::Bool(false))
                } else {
                    None
                }
            }
            b'n' => {
                if self.scan_literal(b"null") {
                    Some(RawVal::Null)
                } else {
                    None
                }
            }
            b'{' | b'[' => {
                let start = self.i;
                if !self.skip_value(depth) {
                    return None;
                }
                Some(RawVal::RawJson(&self.b[start..self.i]))
            }
            _ => None,
        }
    }
}

/// Reusable scratch buffers for zero-allocation line projection.
pub struct ProjectScratch {
    pub key_buf: Vec<u8>,
    leaf_stack: Vec<usize>,
    desc_stack: Vec<usize>,
}

impl ProjectScratch {
    pub fn new() -> Self {
        Self {
            key_buf: Vec::with_capacity(64),
            leaf_stack: Vec::new(),
            desc_stack: Vec::new(),
        }
    }
}

impl Default for ProjectScratch {
    fn default() -> Self {
        Self::new()
    }
}

/// Scan a single JSON object line, projecting only `paths` into `out` (`out.len() == paths.len()`).
/// Validates the entire JSON line strictly. Returns `false` if malformed or not a JSON object.
pub fn scan_project_line<'a>(
    line: &'a [u8],
    paths: &[CompiledPath],
    out: &mut [Option<RawVal<'a>>],
    scratch: &mut ProjectScratch,
) -> bool {
    for slot in out.iter_mut() {
        *slot = None;
    }
    let mut cur = Cursor::new(line);
    cur.skip_ws();
    if cur.peek() != Some(b'{') {
        return false;
    }
    let paths = &paths[..paths.len().min(out.len())];
    let mut top_len_mask: u64 = 0;
    for p in paths {
        top_len_mask |= 1u64 << p.segs[0].len().min(63);
        if p.segs.len() > 1 {
            top_len_mask |= 1u64 << p.full.len().min(63);
        }
    }
    let ok = if paths.len() <= 64 {
        let active_mask: u64 = if paths.len() == 64 {
            u64::MAX
        } else {
            (1u64 << paths.len()) - 1
        };
        scan_project_obj(&mut cur, paths, out, scratch, 0, active_mask, top_len_mask)
    } else {
        scratch.leaf_stack.clear();
        scratch.desc_stack.clear();
        scan_project_obj_wide(&mut cur, paths, out, scratch, 0, None, top_len_mask)
    };
    if !ok {
        return false;
    }
    cur.skip_ws();
    cur.i == line.len()
}

fn scan_project_obj<'a>(
    cur: &mut Cursor<'a>,
    paths: &[CompiledPath],
    out: &mut [Option<RawVal<'a>>],
    scratch: &mut ProjectScratch,
    depth: usize,
    active_mask: u64,
    top_len_mask: u64,
) -> bool {
    if depth > MAX_JSON_DEPTH {
        return false;
    }
    if cur.peek() != Some(b'{') {
        return false;
    }
    cur.i += 1;
    cur.skip_ws();
    if cur.peek() == Some(b'}') {
        cur.i += 1;
        return true;
    }
    loop {
        cur.skip_ws();
        let Some((raw_key, key_escaped)) = cur.scan_string() else {
            return false;
        };
        cur.skip_ws();
        if cur.peek() != Some(b':') {
            return false;
        }
        cur.i += 1;

        let mut leaf_mask: u64 = 0;
        let mut descend_mask: u64 = 0;

        let maybe_hit = active_mask != 0
            && (depth > 0
                || key_escaped
                || (top_len_mask & (1u64 << raw_key.len().min(63))) != 0);

        if maybe_hit {
            let key_bytes: &[u8] = if !key_escaped {
                raw_key
            } else {
                scratch.key_buf.clear();
                if !unescape_json_str(raw_key, &mut scratch.key_buf) {
                    return false;
                }
                scratch.key_buf.as_slice()
            };
            for (idx, p) in paths.iter().enumerate() {
                if (active_mask & (1u64 << idx)) == 0 {
                    continue;
                }
                if depth == 0 && p.segs.len() > 1 && p.full.as_slice() == key_bytes {
                    leaf_mask |= 1u64 << idx;
                    continue;
                }
                if depth < p.segs.len() && p.segs[depth].as_slice() == key_bytes {
                    if depth + 1 == p.segs.len() {
                        leaf_mask |= 1u64 << idx;
                    } else {
                        descend_mask |= 1u64 << idx;
                    }
                }
            }
        }

        if leaf_mask == 0 && descend_mask == 0 {
            if !cur.skip_value(depth + 1) {
                return false;
            }
        } else if descend_mask != 0 {
            cur.skip_ws();
            if cur.peek() == Some(b'{') {
                let start_obj = cur.i;
                if !scan_project_obj(cur, paths, out, scratch, depth + 1, descend_mask, u64::MAX) {
                    return false;
                }
                if leaf_mask != 0 {
                    assign_leaf_matches(out, leaf_mask, RawVal::RawJson(&cur.b[start_obj..cur.i]));
                }
            } else {
                let Some(val) = cur.scan_value(depth + 1) else {
                    return false;
                };
                if leaf_mask != 0 {
                    assign_leaf_matches(out, leaf_mask, val);
                }
            }
        } else {
            let Some(val) = cur.scan_value(depth + 1) else {
                return false;
            };
            assign_leaf_matches(out, leaf_mask, val);
        }

        cur.skip_ws();
        match cur.peek() {
            Some(b',') => {
                cur.i += 1;
            }
            Some(b'}') => {
                cur.i += 1;
                return true;
            }
            _ => return false,
        }
    }
}

fn scan_project_obj_wide<'a>(
    cur: &mut Cursor<'a>,
    paths: &[CompiledPath],
    out: &mut [Option<RawVal<'a>>],
    scratch: &mut ProjectScratch,
    depth: usize,
    active_range: Option<(usize, usize)>,
    top_len_mask: u64,
) -> bool {
    if depth > MAX_JSON_DEPTH {
        return false;
    }
    if cur.peek() != Some(b'{') {
        return false;
    }
    cur.i += 1;
    cur.skip_ws();
    if cur.peek() == Some(b'}') {
        cur.i += 1;
        return true;
    }
    let has_active = match active_range {
        None => !paths.is_empty(),
        Some((s, e)) => s < e,
    };
    loop {
        cur.skip_ws();
        let Some((raw_key, key_escaped)) = cur.scan_string() else {
            return false;
        };
        cur.skip_ws();
        if cur.peek() != Some(b':') {
            return false;
        }
        cur.i += 1;

        let leaf_base = scratch.leaf_stack.len();
        let desc_base = scratch.desc_stack.len();

        let maybe_hit = has_active
            && (depth > 0
                || key_escaped
                || (top_len_mask & (1u64 << raw_key.len().min(63))) != 0);

        if maybe_hit {
            let key_bytes: &[u8] = if !key_escaped {
                raw_key
            } else {
                scratch.key_buf.clear();
                if !unescape_json_str(raw_key, &mut scratch.key_buf) {
                    return false;
                }
                scratch.key_buf.as_slice()
            };
            let (start_i, end_i, from_stack) = match active_range {
                None => (0, paths.len(), false),
                Some((s, e)) => (s, e, true),
            };
            for pos in start_i..end_i {
                let idx = if from_stack {
                    scratch.desc_stack[pos]
                } else {
                    pos
                };
                let p = &paths[idx];
                if depth == 0 && p.segs.len() > 1 && p.full.as_slice() == key_bytes {
                    scratch.leaf_stack.push(idx);
                    continue;
                }
                if depth < p.segs.len() && p.segs[depth].as_slice() == key_bytes {
                    if depth + 1 == p.segs.len() {
                        scratch.leaf_stack.push(idx);
                    } else {
                        scratch.desc_stack.push(idx);
                    }
                }
            }
        }

        let has_leaf = scratch.leaf_stack.len() > leaf_base;
        let has_desc = scratch.desc_stack.len() > desc_base;

        if !has_leaf && !has_desc {
            if !cur.skip_value(depth + 1) {
                scratch.leaf_stack.truncate(leaf_base);
                scratch.desc_stack.truncate(desc_base);
                return false;
            }
        } else if has_desc {
            cur.skip_ws();
            if cur.peek() == Some(b'{') {
                let start_obj = cur.i;
                let desc_end = scratch.desc_stack.len();
                if !scan_project_obj_wide(
                    cur,
                    paths,
                    out,
                    scratch,
                    depth + 1,
                    Some((desc_base, desc_end)),
                    u64::MAX,
                ) {
                    scratch.leaf_stack.truncate(leaf_base);
                    scratch.desc_stack.truncate(desc_base);
                    return false;
                }
                if has_leaf {
                    let raw_obj = RawVal::RawJson(&cur.b[start_obj..cur.i]);
                    for &idx in &scratch.leaf_stack[leaf_base..] {
                        out[idx] = Some(raw_obj);
                    }
                }
            } else {
                let Some(val) = cur.scan_value(depth + 1) else {
                    scratch.leaf_stack.truncate(leaf_base);
                    scratch.desc_stack.truncate(desc_base);
                    return false;
                };
                if has_leaf {
                    for &idx in &scratch.leaf_stack[leaf_base..] {
                        out[idx] = Some(val);
                    }
                }
            }
        } else {
            let Some(val) = cur.scan_value(depth + 1) else {
                scratch.leaf_stack.truncate(leaf_base);
                scratch.desc_stack.truncate(desc_base);
                return false;
            };
            for &idx in &scratch.leaf_stack[leaf_base..] {
                out[idx] = Some(val);
            }
        }

        scratch.leaf_stack.truncate(leaf_base);
        scratch.desc_stack.truncate(desc_base);

        cur.skip_ws();
        match cur.peek() {
            Some(b',') => {
                cur.i += 1;
            }
            Some(b'}') => {
                cur.i += 1;
                return true;
            }
            _ => return false,
        }
    }
}

#[inline]
fn assign_leaf_matches<'a>(out: &mut [Option<RawVal<'a>>], mut leaf_mask: u64, val: RawVal<'a>) {
    while leaf_mask != 0 {
        let idx = leaf_mask.trailing_zeros() as usize;
        out[idx] = Some(val);
        leaf_mask &= leaf_mask - 1;
    }
}

/// Captured field entry from one validated JSON object line (for atomic `schema` ingestion).
#[derive(Clone, Copy)]
pub struct VisitedField<'a> {
    pub path_start: usize,
    pub path_len: usize,
    pub kind: FieldKind,
    pub val: RawVal<'a>,
}

/// Per-thread reusable scratch arena for schema line scanning.
pub struct SchemaScratch<'a> {
    pub path_stack: Vec<u8>,
    pub key_arena: Vec<u8>,
    pub key_tmp: Vec<u8>,
    pub fields: Vec<VisitedField<'a>>,
}

impl<'a> SchemaScratch<'a> {
    pub fn new() -> Self {
        Self {
            path_stack: Vec::with_capacity(128),
            key_arena: Vec::with_capacity(512),
            key_tmp: Vec::with_capacity(64),
            fields: Vec::with_capacity(32),
        }
    }

    #[inline]
    pub fn clear_line(&mut self) {
        self.path_stack.clear();
        self.key_arena.clear();
        self.fields.clear();
    }
}

/// Strictly scan one JSON object line and populate `scratch.fields` atomically.
/// Returns `true` only if the entire JSON line is structurally valid.
pub fn scan_schema_line<'a>(line: &'a [u8], scratch: &mut SchemaScratch<'a>) -> bool {
    scratch.clear_line();
    let mut cur = Cursor::new(line);
    cur.skip_ws();
    if cur.peek() != Some(b'{') {
        return false;
    }
    if !scan_schema_obj(&mut cur, scratch, 0) {
        scratch.fields.clear();
        return false;
    }
    cur.skip_ws();
    if cur.i != line.len() {
        scratch.fields.clear();
        return false;
    }
    true
}

fn scan_schema_obj<'a>(
    cur: &mut Cursor<'a>,
    scratch: &mut SchemaScratch<'a>,
    depth: usize,
) -> bool {
    if depth > MAX_JSON_DEPTH {
        return false;
    }
    if cur.peek() != Some(b'{') {
        return false;
    }
    cur.i += 1;
    cur.skip_ws();
    if cur.peek() == Some(b'}') {
        cur.i += 1;
        return true;
    }
    loop {
        cur.skip_ws();
        let Some((raw_key, key_escaped)) = cur.scan_string() else {
            return false;
        };
        cur.skip_ws();
        if cur.peek() != Some(b':') {
            return false;
        }
        cur.i += 1;

        let prev_len = scratch.path_stack.len();
        if prev_len > 0 {
            scratch.path_stack.push(b'.');
        }
        if !key_escaped {
            scratch.path_stack.extend_from_slice(raw_key);
        } else {
            scratch.key_tmp.clear();
            if !unescape_json_str(raw_key, &mut scratch.key_tmp) {
                return false;
            }
            scratch.path_stack.extend_from_slice(&scratch.key_tmp);
        }

        cur.skip_ws();
        let Some(c) = cur.peek() else {
            return false;
        };

        if c == b'{' && depth + 1 < MAX_SCHEMA_DEPTH {
            let obj_start = cur.i;
            let fields_before = scratch.fields.len();
            if !scan_schema_obj(cur, scratch, depth + 1) {
                return false;
            }
            // If nested object was empty `{}`, record the path itself as Object.
            if scratch.fields.len() == fields_before {
                let p_start = scratch.key_arena.len();
                scratch.key_arena.extend_from_slice(&scratch.path_stack);
                let p_len = scratch.path_stack.len();
                scratch.fields.push(VisitedField {
                    path_start: p_start,
                    path_len: p_len,
                    kind: FieldKind::Object,
                    val: RawVal::RawJson(&cur.b[obj_start..cur.i]),
                });
            }
        } else {
            let Some(val) = cur.scan_value(depth + 1) else {
                return false;
            };
            let kind = match val {
                RawVal::Str { .. } => FieldKind::String,
                RawVal::Num(_) => FieldKind::Number,
                RawVal::Bool(_) => FieldKind::Bool,
                RawVal::Null => FieldKind::Null,
                RawVal::RawJson(raw) => {
                    if raw.first() == Some(&b'[') {
                        FieldKind::Array
                    } else {
                        FieldKind::Object
                    }
                }
            };
            let p_start = scratch.key_arena.len();
            scratch.key_arena.extend_from_slice(&scratch.path_stack);
            let p_len = scratch.path_stack.len();
            scratch.fields.push(VisitedField {
                path_start: p_start,
                path_len: p_len,
                kind,
                val,
            });
        }

        scratch.path_stack.truncate(prev_len);

        cur.skip_ws();
        match cur.peek() {
            Some(b',') => {
                cur.i += 1;
            }
            Some(b'}') => {
                cur.i += 1;
                return true;
            }
            _ => return false,
        }
    }
}

/// Extract field paths from a single valid JSON object line (reuses `scan_schema_line`).
pub fn scan_top_level_keys(line: &[u8]) -> Option<Vec<String>> {
    let mut sc = SchemaScratch::new();
    if !scan_schema_line(line, &mut sc) {
        return None;
    }
    let mut keys = Vec::with_capacity(sc.fields.len());
    for vf in &sc.fields {
        keys.push(bytes_to_string(
            &sc.key_arena[vf.path_start..vf.path_start + vf.path_len],
        ));
    }
    Some(keys)
}
