use std::alloc::{alloc as std_alloc, dealloc as std_dealloc, Layout};
use std::cell::UnsafeCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Write as _;

const MAX_DEPTH: usize = 256;
const MAX_PATHS: usize = 30;
const MAX_DUP_WARNINGS: usize = 20;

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
            run_json(input_str, opt_str)
        }
        Err(_) => format_error("invalid_json", "Line 1, col 1: Input is not valid UTF-8"),
    };
    set_result(response.into_bytes());
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Pretty,
    Minify,
    Sort,
}

impl Mode {
    fn parse(opt: &str) -> Result<Self, String> {
        match opt.trim().to_ascii_lowercase().as_str() {
            "" | "pretty" => Ok(Mode::Pretty),
            "minify" => Ok(Mode::Minify),
            "sort" => Ok(Mode::Sort),
            other => Err(format!(
                "Unknown mode '{}'. Expected pretty, minify, or sort.",
                other
            )),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Mode::Pretty => "pretty",
            Mode::Minify => "minify",
            Mode::Sort => "sort",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsonValue {
    Null,
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

impl JsonValue {
    fn type_name(&self) -> &'static str {
        match self {
            JsonValue::Null => "null",
            JsonValue::Bool(_) => "boolean",
            JsonValue::Number(_) => "number",
            JsonValue::String(_) => "string",
            JsonValue::Array(_) => "array",
            JsonValue::Object(_) => "object",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub line: usize,
    pub col: usize,
    pub message: String,
}

impl ParseError {
    fn formatted(&self) -> String {
        format!("Line {}, col {}: {}", self.line, self.col, self.message)
    }
}

struct Parser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    idx: usize,
    line: usize,
    col: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            idx: 0,
            line: 1,
            col: 1,
            depth: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.idx).copied()
    }

    fn err_here(&self, msg: impl Into<String>) -> ParseError {
        ParseError {
            line: self.line,
            col: self.col,
            message: msg.into(),
        }
    }

    fn err_at(&self, line: usize, col: usize, msg: impl Into<String>) -> ParseError {
        ParseError {
            line,
            col,
            message: msg.into(),
        }
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            match b {
                b' ' | b'\t' => {
                    self.idx += 1;
                    self.col += 1;
                }
                b'\n' => {
                    self.idx += 1;
                    self.line += 1;
                    self.col = 1;
                }
                b'\r' => {
                    self.idx += 1;
                    if self.peek() == Some(b'\n') {
                        self.idx += 1;
                    }
                    self.line += 1;
                    self.col = 1;
                }
                _ => break,
            }
        }
    }

    fn parse_document(&mut self) -> Result<JsonValue, ParseError> {
        self.skip_ws();
        if self.peek().is_none() {
            return Err(self.err_here("Empty input; expected a JSON value"));
        }
        let val = self.parse_value()?;
        self.skip_ws();
        if let Some(b) = self.peek() {
            let msg = if b == 0xEF {
                "Unexpected trailing byte or BOM"
            } else {
                "Unexpected trailing content after JSON value"
            };
            return Err(self.err_here(msg));
        }
        Ok(val)
    }

    fn parse_value(&mut self) -> Result<JsonValue, ParseError> {
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.parse_object(),
            Some(b'[') => self.parse_array(),
            Some(b'"') => self.parse_string().map(JsonValue::String),
            Some(b't') => self.parse_literal(b"true", JsonValue::Bool(true)),
            Some(b'f') => self.parse_literal(b"false", JsonValue::Bool(false)),
            Some(b'n') => self.parse_literal(b"null", JsonValue::Null),
            Some(b'-' | b'0'..=b'9') => self.parse_number(),
            Some(b) => {
                if b == 0xEF && self.bytes.get(self.idx..self.idx + 3) == Some(&[0xEF, 0xBB, 0xBF]) {
                    return Err(self.err_here("Unexpected UTF-8 BOM; remove leading byte order mark"));
                }
                let ch = self.src[self.idx..].chars().next().unwrap_or('?');
                Err(self.err_here(format!("Unexpected character '{}'", ch)))
            }
            None => Err(self.err_here("Unexpected end of input; expected a JSON value")),
        }
    }

    fn parse_literal(&mut self, expected: &[u8], value: JsonValue) -> Result<JsonValue, ParseError> {
        let start_line = self.line;
        let start_col = self.col;
        for &eb in expected {
            match self.peek() {
                Some(b) if b == eb => {
                    self.idx += 1;
                    self.col += 1;
                }
                _ => {
                    let word = core::str::from_utf8(expected).unwrap_or("");
                    return Err(self.err_at(
                        start_line,
                        start_col,
                        format!("Invalid literal; expected '{}'", word),
                    ));
                }
            }
        }
        Ok(value)
    }

    fn parse_number(&mut self) -> Result<JsonValue, ParseError> {
        let start = self.idx;
        if self.peek() == Some(b'-') {
            self.idx += 1;
            self.col += 1;
        }
        match self.peek() {
            Some(b'0') => {
                self.idx += 1;
                self.col += 1;
                if matches!(self.peek(), Some(b'0'..=b'9')) {
                    return Err(self.err_here("Leading zeros are not allowed in numbers"));
                }
            }
            Some(b'1'..=b'9') => {
                self.idx += 1;
                self.col += 1;
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.idx += 1;
                    self.col += 1;
                }
            }
            _ => return Err(self.err_here("Expected digit in number")),
        }

        if self.peek() == Some(b'.') {
            self.idx += 1;
            self.col += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(self.err_here("Expected digit after decimal point"));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.idx += 1;
                self.col += 1;
            }
        }

        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.idx += 1;
            self.col += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.idx += 1;
                self.col += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(self.err_here("Expected digit in number exponent"));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.idx += 1;
                self.col += 1;
            }
        }

        Ok(JsonValue::Number(self.src[start..self.idx].to_string()))
    }

    fn parse_string(&mut self) -> Result<String, ParseError> {
        // Consume opening quote
        self.idx += 1;
        self.col += 1;
        let mut out = String::new();

        while let Some(b) = self.peek() {
            if b == b'"' {
                self.idx += 1;
                self.col += 1;
                return Ok(out);
            }
            if b == b'\\' {
                let esc_line = self.line;
                let esc_col = self.col;
                self.idx += 1;
                self.col += 1;
                match self.peek() {
                    Some(b'"') => {
                        self.idx += 1;
                        self.col += 1;
                        out.push('"');
                    }
                    Some(b'\\') => {
                        self.idx += 1;
                        self.col += 1;
                        out.push('\\');
                    }
                    Some(b'/') => {
                        self.idx += 1;
                        self.col += 1;
                        out.push('/');
                    }
                    Some(b'b') => {
                        self.idx += 1;
                        self.col += 1;
                        out.push('\u{0008}');
                    }
                    Some(b'f') => {
                        self.idx += 1;
                        self.col += 1;
                        out.push('\u{000C}');
                    }
                    Some(b'n') => {
                        self.idx += 1;
                        self.col += 1;
                        out.push('\n');
                    }
                    Some(b'r') => {
                        self.idx += 1;
                        self.col += 1;
                        out.push('\r');
                    }
                    Some(b't') => {
                        self.idx += 1;
                        self.col += 1;
                        out.push('\t');
                    }
                    Some(b'u') => {
                        self.idx += 1;
                        self.col += 1;
                        let u1 = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&u1) {
                            if self.bytes.get(self.idx..self.idx + 2) != Some(b"\\u") {
                                return Err(self.err_at(
                                    esc_line,
                                    esc_col,
                                    "Lone high surrogate in \\u escape",
                                ));
                            }
                            self.idx += 2;
                            self.col += 2;
                            let u2 = self.parse_hex4()?;
                            if !(0xDC00..=0xDFFF).contains(&u2) {
                                return Err(self.err_at(
                                    esc_line,
                                    esc_col,
                                    "Invalid low surrogate following high surrogate in \\u escape",
                                ));
                            }
                            let cp = 0x10000
                                + (((u1 as u32) - 0xD800) << 10)
                                + ((u2 as u32) - 0xDC00);
                            if let Some(ch) = char::from_u32(cp) {
                                out.push(ch);
                            } else {
                                return Err(self.err_at(
                                    esc_line,
                                    esc_col,
                                    "Invalid Unicode scalar value",
                                ));
                            }
                        } else if (0xDC00..=0xDFFF).contains(&u1) {
                            return Err(self.err_at(
                                esc_line,
                                esc_col,
                                "Lone low surrogate in \\u escape",
                            ));
                        } else if let Some(ch) = char::from_u32(u1 as u32) {
                            out.push(ch);
                        } else {
                            return Err(self.err_at(
                                esc_line,
                                esc_col,
                                "Invalid Unicode scalar value",
                            ));
                        }
                    }
                    Some(other) => {
                        let msg = if (0x20..0x7F).contains(&other) {
                            format!("Invalid escape sequence '\\{}'", other as char)
                        } else {
                            "Invalid escape sequence in string".to_string()
                        };
                        return Err(self.err_at(esc_line, esc_col, msg));
                    }
                    None => {
                        return Err(self.err_at(
                            esc_line,
                            esc_col,
                            "Unterminated escape sequence in string",
                        ));
                    }
                }
            } else if b < 0x20 {
                return Err(self.err_here("Unescaped control character in string"));
            } else if b < 0x80 {
                out.push(b as char);
                self.idx += 1;
                self.col += 1;
            } else {
                let ch = self.src[self.idx..].chars().next().unwrap();
                out.push(ch);
                self.idx += ch.len_utf8();
                self.col += 1;
            }
        }

        Err(self.err_here("Unterminated string"))
    }

    fn parse_hex4(&mut self) -> Result<u16, ParseError> {
        let mut val: u16 = 0;
        for _ in 0..4 {
            match self.peek() {
                Some(b) => {
                    let digit = match b {
                        b'0'..=b'9' => (b - b'0') as u16,
                        b'a'..=b'f' => (b - b'a' + 10) as u16,
                        b'A'..=b'F' => (b - b'A' + 10) as u16,
                        _ => {
                            return Err(
                                self.err_here("Invalid hex digit in \\u escape sequence")
                            );
                        }
                    };
                    val = (val << 4) | digit;
                    self.idx += 1;
                    self.col += 1;
                }
                None => {
                    return Err(self.err_here("Incomplete \\u escape sequence"));
                }
            }
        }
        Ok(val)
    }

    fn parse_array(&mut self) -> Result<JsonValue, ParseError> {
        if self.depth >= MAX_DEPTH {
            return Err(self.err_here(format!(
                "Maximum nesting depth ({}) exceeded",
                MAX_DEPTH
            )));
        }
        self.depth += 1;
        // Consume '['
        self.idx += 1;
        self.col += 1;
        self.skip_ws();

        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            self.idx += 1;
            self.col += 1;
            self.depth -= 1;
            return Ok(JsonValue::Array(items));
        }

        loop {
            let val = self.parse_value()?;
            items.push(val);
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    let comma_line = self.line;
                    let comma_col = self.col;
                    self.idx += 1;
                    self.col += 1;
                    self.skip_ws();
                    if self.peek() == Some(b']') {
                        return Err(self.err_at(
                            comma_line,
                            comma_col,
                            "Trailing comma in array",
                        ));
                    }
                }
                Some(b']') => {
                    self.idx += 1;
                    self.col += 1;
                    self.depth -= 1;
                    return Ok(JsonValue::Array(items));
                }
                Some(_) => {
                    return Err(self.err_here("Expected ',' or ']' in array"));
                }
                None => {
                    return Err(self.err_here("Unterminated array; expected ']'"));
                }
            }
        }
    }

    fn parse_object(&mut self) -> Result<JsonValue, ParseError> {
        if self.depth >= MAX_DEPTH {
            return Err(self.err_here(format!(
                "Maximum nesting depth ({}) exceeded",
                MAX_DEPTH
            )));
        }
        self.depth += 1;
        // Consume '{'
        self.idx += 1;
        self.col += 1;
        self.skip_ws();

        let mut entries = Vec::new();
        if self.peek() == Some(b'}') {
            self.idx += 1;
            self.col += 1;
            self.depth -= 1;
            return Ok(JsonValue::Object(entries));
        }

        loop {
            if self.peek() != Some(b'"') {
                return Err(self.err_here("Expected string key in object"));
            }
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(self.err_here("Expected ':' after object key"));
            }
            self.idx += 1;
            self.col += 1;
            let val = self.parse_value()?;
            entries.push((key, val));
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    let comma_line = self.line;
                    let comma_col = self.col;
                    self.idx += 1;
                    self.col += 1;
                    self.skip_ws();
                    if self.peek() == Some(b'}') {
                        return Err(self.err_at(
                            comma_line,
                            comma_col,
                            "Trailing comma in object",
                        ));
                    }
                }
                Some(b'}') => {
                    self.idx += 1;
                    self.col += 1;
                    self.depth -= 1;
                    return Ok(JsonValue::Object(entries));
                }
                Some(_) => {
                    return Err(self.err_here("Expected ',' or '}' in object"));
                }
                None => {
                    return Err(self.err_here("Unterminated object; expected '}'"));
                }
            }
        }
    }
}

pub fn parse_json(input: &str) -> Result<JsonValue, ParseError> {
    Parser::new(input).parse_document()
}

fn push_escaped_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn write_indent(out: &mut String, level: usize) {
    for _ in 0..level {
        out.push_str("  ");
    }
}

pub fn format_minified(val: &JsonValue, out: &mut String) {
    match val {
        JsonValue::Null => out.push_str("null"),
        JsonValue::Bool(true) => out.push_str("true"),
        JsonValue::Bool(false) => out.push_str("false"),
        JsonValue::Number(n) => out.push_str(n),
        JsonValue::String(s) => push_escaped_str(out, s),
        JsonValue::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                format_minified(item, out);
            }
            out.push(']');
        }
        JsonValue::Object(entries) => {
            out.push('{');
            for (i, (k, v)) in entries.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                push_escaped_str(out, k);
                out.push(':');
                format_minified(v, out);
            }
            out.push('}');
        }
    }
}

pub fn format_pretty(val: &JsonValue, sort_keys: bool, indent: usize, out: &mut String) {
    match val {
        JsonValue::Null => out.push_str("null"),
        JsonValue::Bool(true) => out.push_str("true"),
        JsonValue::Bool(false) => out.push_str("false"),
        JsonValue::Number(n) => out.push_str(n),
        JsonValue::String(s) => push_escaped_str(out, s),
        JsonValue::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push_str("[\n");
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(",\n");
                }
                write_indent(out, indent + 1);
                format_pretty(item, sort_keys, indent + 1, out);
            }
            out.push('\n');
            write_indent(out, indent);
            out.push(']');
        }
        JsonValue::Object(entries) => {
            if entries.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push_str("{\n");
            if sort_keys {
                let mut indices: Vec<usize> = (0..entries.len()).collect();
                indices.sort_by(|&a, &b| entries[a].0.cmp(&entries[b].0));
                for (pos, idx) in indices.into_iter().enumerate() {
                    if pos > 0 {
                        out.push_str(",\n");
                    }
                    let (k, v) = &entries[idx];
                    write_indent(out, indent + 1);
                    push_escaped_str(out, k);
                    out.push_str(": ");
                    format_pretty(v, sort_keys, indent + 1, out);
                }
            } else {
                for (i, (k, v)) in entries.iter().enumerate() {
                    if i > 0 {
                        out.push_str(",\n");
                    }
                    write_indent(out, indent + 1);
                    push_escaped_str(out, k);
                    out.push_str(": ");
                    format_pretty(v, sort_keys, indent + 1, out);
                }
            }
            out.push('\n');
            write_indent(out, indent);
            out.push('}');
        }
    }
}

struct Stats {
    total_keys: usize,
    total_values: usize,
    max_depth: usize,
}

fn collect_stats(val: &JsonValue, current_depth: usize, stats: &mut Stats) {
    stats.total_values += 1;
    match val {
        JsonValue::Array(items) => {
            let next_depth = current_depth + 1;
            if next_depth > stats.max_depth {
                stats.max_depth = next_depth;
            }
            for item in items {
                collect_stats(item, next_depth, stats);
            }
        }
        JsonValue::Object(entries) => {
            let next_depth = current_depth + 1;
            if next_depth > stats.max_depth {
                stats.max_depth = next_depth;
            }
            stats.total_keys += entries.len();
            for (_, v) in entries {
                collect_stats(v, next_depth, stats);
            }
        }
        _ => {}
    }
}

fn is_simple_ident(key: &str) -> bool {
    let mut chars = key.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' || c == '$' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

fn format_child_key(parent: &str, key: &str) -> String {
    if is_simple_ident(key) {
        format!("{}.{}", parent, key)
    } else {
        let mut s = String::with_capacity(parent.len() + key.len() + 4);
        s.push_str(parent);
        s.push('[');
        push_escaped_str(&mut s, key);
        s.push(']');
        s
    }
}

fn collect_duplicate_warnings(
    val: &JsonValue,
    path: &str,
    warnings: &mut Vec<String>,
    total_dups: &mut usize,
) {
    match val {
        JsonValue::Object(entries) => {
            let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
            for (k, _) in entries {
                *counts.entry(k.as_str()).or_insert(0) += 1;
            }
            let mut reported: BTreeSet<&str> = BTreeSet::new();
            for (k, _) in entries {
                let count = counts[k.as_str()];
                if count > 1 && reported.insert(k.as_str()) {
                    *total_dups += 1;
                    if warnings.len() < MAX_DUP_WARNINGS {
                        let mut escaped = String::new();
                        push_escaped_str(&mut escaped, k);
                        warnings.push(format!(
                            "Duplicate key {} at {} ({} occurrences)",
                            escaped, path, count
                        ));
                    }
                }
            }
            for (k, v) in entries {
                if matches!(v, JsonValue::Object(_) | JsonValue::Array(_)) {
                    let child_path = format_child_key(path, k);
                    collect_duplicate_warnings(v, &child_path, warnings, total_dups);
                }
            }
        }
        JsonValue::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                if matches!(item, JsonValue::Object(_) | JsonValue::Array(_)) {
                    let child_path = format!("{}[{}]", path, i);
                    collect_duplicate_warnings(item, &child_path, warnings, total_dups);
                }
            }
        }
        _ => {}
    }
}

fn collect_notes(root: &JsonValue) -> Vec<String> {
    let mut notes = Vec::new();
    let mut total_dups = 0usize;
    collect_duplicate_warnings(root, "$", &mut notes, &mut total_dups);
    if total_dups > MAX_DUP_WARNINGS {
        notes.push(format!(
            "... and {} more duplicate key warnings",
            total_dups - MAX_DUP_WARNINGS
        ));
    }

    let mut path_count = 0usize;
    let mut queue: VecDeque<(String, &JsonValue)> = VecDeque::new();

    match root {
        JsonValue::Object(entries) => {
            if entries.is_empty() {
                notes.push("$ (object, 0 keys)".to_string());
                return notes;
            }
            let mut seen: BTreeSet<&str> = BTreeSet::new();
            for (k, v) in entries {
                if seen.insert(k.as_str()) {
                    queue.push_back((format_child_key("$", k), v));
                }
            }
        }
        JsonValue::Array(_) => {
            queue.push_back(("$".to_string(), root));
        }
        _ => {
            notes.push(format!("$ ({})", root.type_name()));
            return notes;
        }
    }

    while path_count < MAX_PATHS {
        let Some((path, val)) = queue.pop_front() else {
            break;
        };
        match val {
            JsonValue::Object(entries) => {
                let kw = if entries.len() == 1 { "key" } else { "keys" };
                notes.push(format!("{} (object, {} {})", path, entries.len(), kw));
                path_count += 1;
                let mut seen: BTreeSet<&str> = BTreeSet::new();
                for (k, v) in entries {
                    if seen.insert(k.as_str()) {
                        queue.push_back((format_child_key(&path, k), v));
                    }
                }
            }
            JsonValue::Array(items) => {
                match items.len() {
                    0 => {
                        notes.push(format!("{} (array, 0 items)", path));
                    }
                    1 => {
                        notes.push(format!("{}[0] (array, 1 item)", path));
                    }
                    n => {
                        notes.push(format!("{}[0..{}] (array, {} items)", path, n - 1, n));
                    }
                }
                path_count += 1;
                if let Some(first) = items.first() {
                    let elem_path = format!("{}[0]", path);
                    match first {
                        JsonValue::Object(entries) => {
                            let mut seen: BTreeSet<&str> = BTreeSet::new();
                            for (k, v) in entries {
                                if seen.insert(k.as_str()) {
                                    queue.push_back((format_child_key(&elem_path, k), v));
                                }
                            }
                        }
                        JsonValue::Array(_) => {
                            queue.push_back((elem_path, first));
                        }
                        _ => {}
                    }
                }
            }
            _ => {
                notes.push(format!("{} ({})", path, val.type_name()));
                path_count += 1;
            }
        }
    }

    notes
}

fn format_error(code: &str, message: &str) -> String {
    let mut out = String::from("{\"ok\":false,\"error\":{\"code\":");
    push_escaped_str(&mut out, code);
    out.push_str(",\"message\":");
    push_escaped_str(&mut out, message);
    out.push_str("}}");
    out
}

pub fn run_json(input: &str, opt: &str) -> String {
    let mode = match Mode::parse(opt) {
        Ok(m) => m,
        Err(msg) => return format_error("invalid_mode", &msg),
    };

    let value = match parse_json(input) {
        Ok(v) => v,
        Err(err) => return format_error("invalid_json", &err.formatted()),
    };

    let mut stats = Stats {
        total_keys: 0,
        total_values: 0,
        max_depth: 0,
    };
    collect_stats(&value, 0, &mut stats);

    let mut minified = String::new();
    format_minified(&value, &mut minified);
    let minified_bytes = minified.len();

    let mut pretty = String::new();
    format_pretty(&value, mode == Mode::Sort, 0, &mut pretty);
    let pretty_bytes = pretty.len();

    let output = match mode {
        Mode::Pretty | Mode::Sort => pretty,
        Mode::Minify => minified,
    };

    let saved = pretty_bytes.saturating_sub(minified_bytes);
    let pct_tenths = if pretty_bytes > 0 {
        ((saved as u64) * 1000 + (pretty_bytes as u64 / 2)) / (pretty_bytes as u64)
    } else {
        0
    };

    let key_word = if stats.total_keys == 1 { "key" } else { "keys" };
    let val_word = if stats.total_values == 1 {
        "value"
    } else {
        "values"
    };

    let title = format!(
        "Valid JSON · {} {} · depth {} · {} B → {} B minified",
        stats.total_keys, key_word, stats.max_depth, pretty_bytes, minified_bytes
    );

    let description = format!(
        "Root: {} · {} {} · {} B pretty vs {} B minified ({}.{}% smaller) · mode: {}",
        value.type_name(),
        stats.total_values,
        val_word,
        pretty_bytes,
        minified_bytes,
        pct_tenths / 10,
        pct_tenths % 10,
        mode.as_str()
    );

    let notes = collect_notes(&value);

    let mut resp = String::with_capacity(output.len() + 256);
    resp.push_str("{\"ok\":true,\"item\":{\"title\":");
    push_escaped_str(&mut resp, &title);
    resp.push_str(",\"description\":");
    push_escaped_str(&mut resp, &description);
    resp.push_str(",\"output\":");
    push_escaped_str(&mut resp, &output);
    resp.push_str(",\"notes\":[");
    for (i, note) in notes.iter().enumerate() {
        if i > 0 {
            resp.push(',');
        }
        push_escaped_str(&mut resp, note);
    }
    resp.push_str("]}}");
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_object_and_array() {
        let input = r#"{"user":{"name":"Ada","age":36},"items":[1,2,3,4],"active":true,"nil":null}"#;
        let val = parse_json(input).expect("should parse");
        assert_eq!(val.type_name(), "object");
        let resp = run_json(input, "pretty");
        assert!(resp.contains(r#""ok":true"#));
        assert!(resp.contains("Valid JSON · 6 keys · depth 2"));
        assert!(resp.contains("$.user.name (string)"));
        assert!(resp.contains("$.items[0..3] (array, 4 items)"));
    }

    #[test]
    fn handles_unicode_escapes_and_surrogate_pairs() {
        // U+1F680 ROCKET = \uD83D\uDE80, U+00E9 = \u00e9
        let input = r#"{"emoji":"\uD83D\uDE80","accent":"\u00e9","ctrl":"\b\f\n\r\t\/\"\\"}"#;
        let val = parse_json(input).expect("should parse surrogates");
        if let JsonValue::Object(entries) = val {
            assert_eq!(entries[0].1, JsonValue::String("🚀".to_string()));
            assert_eq!(entries[1].1, JsonValue::String("é".to_string()));
            assert_eq!(
                entries[2].1,
                JsonValue::String("\u{0008}\u{000C}\n\r\t/\"\\".to_string())
            );
        } else {
            panic!("expected object");
        }
    }

    #[test]
    fn rejects_lone_surrogates() {
        let hi_err = parse_json(r#""\uD83D""#).unwrap_err();
        assert_eq!(hi_err.line, 1);
        assert_eq!(hi_err.col, 2);
        assert!(hi_err.message.contains("high surrogate"));

        let lo_err = parse_json(r#""\uDE80""#).unwrap_err();
        assert_eq!(lo_err.line, 1);
        assert_eq!(lo_err.col, 2);
        assert!(lo_err.message.contains("low surrogate"));
    }

    #[test]
    fn detects_duplicate_keys() {
        let input = r#"{"a":1,"b":{"x":1,"x":2},"a":3}"#;
        let resp = run_json(input, "");
        assert!(resp.contains(r#""ok":true"#));
        assert!(resp.contains(r#"Duplicate key \"a\" at $ (2 occurrences)"#));
        assert!(resp.contains(r#"Duplicate key \"x\" at $.b (2 occurrences)"#));
    }

    #[test]
    fn supports_pretty_minify_and_sort_modes() {
        let input = r#"{ "z": 1, "a": { "d": 2, "b": 3 } }"#;

        let min_resp = run_json(input, "minify");
        assert!(min_resp.contains(r#""output":"{\"z\":1,\"a\":{\"d\":2,\"b\":3}}""#));

        let sort_resp = run_json(input, "sort");
        assert!(sort_resp.contains(r#""output":"{\n  \"a\": {\n    \"b\": 3,\n    \"d\": 2\n  },\n  \"z\": 1\n}""#));

        let default_resp = run_json(input, "");
        assert!(default_resp.contains(r#""output":"{\n  \"z\": 1,\n  \"a\": {\n    \"d\": 2,\n    \"b\": 3\n  }\n}""#));
    }

    #[test]
    fn preserves_exact_numbers_and_rejects_invalid_numbers() {
        let input = r#"{"big":9007199254740993,"exp":-1.25e+10,"zero":0}"#;
        let min_resp = run_json(input, "minify");
        assert!(min_resp.contains("9007199254740993"));
        assert!(min_resp.contains("-1.25e+10"));

        assert!(parse_json("01").is_err());
        assert!(parse_json("-").is_err());
        assert!(parse_json("1.").is_err());
        assert!(parse_json("1e+").is_err());
        assert!(parse_json("+1").is_err());
        assert!(parse_json(".5").is_err());
    }

    #[test]
    fn reports_exact_line_and_col_on_syntax_errors() {
        // Trailing comma on line 3, col 10
        let trailing = "{\n  \"a\": 1,\n  \"b\": 2,\n}";
        let err = parse_json(trailing).unwrap_err();
        assert_eq!(err.line, 3);
        assert_eq!(err.col, 9);
        assert!(err.message.contains("Trailing comma"));

        // Trailing garbage on line 2, col 3
        let garbage = "{}\n  extra";
        let err2 = parse_json(garbage).unwrap_err();
        assert_eq!(err2.line, 2);
        assert_eq!(err2.col, 3);
        assert!(err2.message.contains("trailing"));

        // Unescaped control char inside string on line 1, col 5
        let ctrl = "\"ab\nc\"";
        let err3 = parse_json(ctrl).unwrap_err();
        assert_eq!(err3.line, 1);
        assert_eq!(err3.col, 4);
        assert!(err3.message.contains("control character"));

        // Envelope error format
        let resp = run_json(trailing, "pretty");
        assert!(resp.contains(r#""ok":false"#));
        assert!(resp.contains(r#""code":"invalid_json""#));
        assert!(resp.contains("Line 3, col 9:"));
    }

    #[test]
    fn enforces_recursion_depth_cap() {
        let deep = format!("{}{}", "[".repeat(MAX_DEPTH + 1), "]".repeat(MAX_DEPTH + 1));
        let err = parse_json(&deep).unwrap_err();
        assert_eq!(err.line, 1);
        assert_eq!(err.col, MAX_DEPTH + 1);
        assert!(err.message.contains("Maximum nesting depth"));

        let at_limit = format!("{}{}", "[".repeat(MAX_DEPTH), "]".repeat(MAX_DEPTH));
        assert!(parse_json(&at_limit).is_ok());
    }

    #[test]
    fn caps_inspector_paths_at_thirty() {
        let mut obj = String::from("{");
        for i in 0..50 {
            if i > 0 {
                obj.push(',');
            }
            let _ = write!(obj, "\"k{}\":{}", i, i);
        }
        obj.push('}');
        let val = parse_json(&obj).unwrap();
        let notes = collect_notes(&val);
        assert_eq!(notes.len(), MAX_PATHS);
        assert_eq!(notes[0], "$.k0 (number)");
        assert_eq!(notes[29], "$.k29 (number)");
    }

    #[test]
    fn handles_crlf_and_non_ident_keys_and_root_array() {
        let crlf_err = parse_json("{\r\n  \"a\": 1,\r\n  \"b\": tru\r\n}").unwrap_err();
        assert_eq!(crlf_err.line, 3);
        assert_eq!(crlf_err.col, 8);

        let arr_resp = run_json(r#"[{"first-name":"Ada","ok":true},{"first-name":"Bob"}]"#, "pretty");
        assert!(arr_resp.contains(r#""ok":true"#));
        assert!(arr_resp.contains("$[0..1] (array, 2 items)"));
        assert!(arr_resp.contains(r#"$[0][\"first-name\"] (string)"#));

        let empty_err = run_json("   \n  ", "");
        assert!(empty_err.contains(r#""ok":false"#));
        assert!(empty_err.contains("Line 2, col 3:"));
    }

    #[test]
    fn wasm_abi_roundtrip() {
        let input = br#"{"b":2,"a":1}"#;
        let opt = b"sort";
        let in_ptr = alloc(input.len());
        let opt_ptr = alloc(opt.len());
        unsafe {
            core::ptr::copy_nonoverlapping(input.as_ptr(), in_ptr, input.len());
            core::ptr::copy_nonoverlapping(opt.as_ptr(), opt_ptr, opt.len());
        }
        wasm_run(in_ptr, input.len(), opt_ptr, opt.len());
        let out = unsafe { core::slice::from_raw_parts(result_ptr(), result_len()) };
        let out_str = core::str::from_utf8(out).unwrap();
        assert!(out_str.contains(r#""ok":true"#));
        assert!(out_str.contains(r#""output":"{\n  \"a\": 1,\n  \"b\": 2\n}""#));
        dealloc(in_ptr, input.len());
        dealloc(opt_ptr, opt.len());
    }
}
