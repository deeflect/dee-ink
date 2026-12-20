use crate::value::{format_float, Value};
use std::fmt::Write as _;

const MAX_DEPTH: usize = 256;

struct Parser<'a> {
    src: &'a [u8],
    pos: usize,
    line: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn new(input: &'a str) -> Self {
        let s = input.strip_prefix('\u{feff}').unwrap_or(input);
        Self {
            src: s.as_bytes(),
            pos: 0,
            line: 1,
            depth: 0,
        }
    }

    fn err(&self, msg: impl Into<String>) -> String {
        format!("TOML error at line {}: {}", self.line, msg.into())
    }

    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<u8> {
        self.src.get(self.pos + offset).copied()
    }

    fn advance(&mut self) -> Option<u8> {
        let b = *self.src.get(self.pos)?;
        self.pos += 1;
        if b == b'\n' {
            self.line += 1;
        }
        Some(b)
    }

    fn skip_inline_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t')) {
            self.advance();
        }
    }

    fn skip_ws_and_comments(&mut self) {
        loop {
            while matches!(self.peek(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
                self.advance();
            }
            if self.peek() == Some(b'#') {
                while let Some(b) = self.peek() {
                    self.advance();
                    if b == b'\n' {
                        break;
                    }
                }
            } else {
                break;
            }
        }
    }

    fn expect_line_end(&mut self) -> Result<(), String> {
        self.skip_inline_ws();
        match self.peek() {
            None => Ok(()),
            Some(b'\n') => {
                self.advance();
                Ok(())
            }
            Some(b'\r') => {
                self.advance();
                if self.peek() == Some(b'\n') {
                    self.advance();
                }
                Ok(())
            }
            Some(b'#') => {
                while let Some(b) = self.peek() {
                    self.advance();
                    if b == b'\n' {
                        break;
                    }
                }
                Ok(())
            }
            Some(other) => Err(self.err(format!(
                "unexpected character '{}' at end of line",
                other as char
            ))),
        }
    }

    fn parse_document(&mut self) -> Result<Value, String> {
        let mut root = Value::Map(Vec::new());
        let mut current_path: Vec<String> = Vec::new();

        loop {
            self.skip_ws_and_comments();
            let Some(b) = self.peek() else {
                break;
            };
            if b == b'[' {
                if self.peek_at(1) == Some(b'[') {
                    // Array of tables: [[a.b]]
                    self.advance();
                    self.advance();
                    let path = self.parse_key_path()?;
                    self.skip_inline_ws();
                    if self.peek() != Some(b']') || self.peek_at(1) != Some(b']') {
                        return Err(self.err("expected ']]' to close array-of-tables header"));
                    }
                    self.advance();
                    self.advance();
                    self.expect_line_end()?;
                    ensure_array_table(&mut root, &path, self.line)?;
                    current_path = path;
                } else {
                    // Standard table: [a.b]
                    self.advance();
                    let path = self.parse_key_path()?;
                    self.skip_inline_ws();
                    if self.peek() != Some(b']') {
                        return Err(self.err("expected ']' to close table header"));
                    }
                    self.advance();
                    self.expect_line_end()?;
                    ensure_table(&mut root, &path, self.line)?;
                    current_path = path;
                }
            } else {
                let key_path = self.parse_key_path()?;
                if current_path.len() + key_path.len() > MAX_DEPTH {
                    return Err(self.err("maximum nesting depth exceeded"));
                }
                self.skip_inline_ws();
                if self.peek() != Some(b'=') {
                    return Err(self.err("expected '=' after key"));
                }
                self.advance();
                self.skip_inline_ws();
                let val = self.parse_value()?;
                self.expect_line_end()?;

                let target = navigate_current_table(&mut root, &current_path, self.line)?;
                insert_dotted_key(target, &key_path, val, self.line)?;
            }
        }

        Ok(root)
    }

    fn parse_key_path(&mut self) -> Result<Vec<String>, String> {
        let mut parts = Vec::new();
        loop {
            self.skip_inline_ws();
            let key = self.parse_single_key()?;
            parts.push(key);
            self.skip_inline_ws();
            if self.peek() == Some(b'.') {
                self.advance();
            } else {
                break;
            }
        }
        if parts.is_empty() {
            return Err(self.err("empty key"));
        }
        // Each dotted part is a nested table; later passes recurse once per level.
        if self.depth + parts.len() > MAX_DEPTH {
            return Err(self.err("maximum nesting depth exceeded"));
        }
        Ok(parts)
    }

    fn parse_single_key(&mut self) -> Result<String, String> {
        match self.peek() {
            Some(b'"') => self.parse_basic_string(),
            Some(b'\'') => self.parse_literal_string(),
            Some(_) => {
                let start = self.pos;
                while let Some(b) = self.peek() {
                    if b.is_ascii_alphanumeric() || b == b'_' || b == b'-' {
                        self.advance();
                    } else {
                        break;
                    }
                }
                if self.pos == start {
                    return Err(self.err("expected valid key"));
                }
                core::str::from_utf8(&self.src[start..self.pos])
                    .map(str::to_string)
                    .map_err(|_| self.err("invalid UTF-8 in key"))
            }
            None => Err(self.err("unexpected end of input while reading key")),
        }
    }

    fn parse_value(&mut self) -> Result<Value, String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(self.err("maximum nesting depth exceeded"));
        }
        let res = self.parse_value_inner();
        self.depth -= 1;
        res
    }

    fn parse_value_inner(&mut self) -> Result<Value, String> {
        self.skip_inline_ws();
        let b = self.peek().ok_or_else(|| self.err("expected value"))?;
        match b {
            b'"' => {
                if self.peek_at(1) == Some(b'"') && self.peek_at(2) == Some(b'"') {
                    self.parse_multiline_basic_string().map(Value::String)
                } else {
                    self.parse_basic_string().map(Value::String)
                }
            }
            b'\'' => {
                if self.peek_at(1) == Some(b'\'') && self.peek_at(2) == Some(b'\'') {
                    self.parse_multiline_literal_string().map(Value::String)
                } else {
                    self.parse_literal_string().map(Value::String)
                }
            }
            b'[' => self.parse_array(),
            b'{' => self.parse_inline_table(),
            _ => self.parse_bare_value(),
        }
    }

    fn parse_basic_string(&mut self) -> Result<String, String> {
        self.advance(); // '"'
        let mut out = String::new();
        while let Some(b) = self.peek() {
            match b {
                b'"' => {
                    self.advance();
                    return Ok(out);
                }
                b'\n' | b'\r' => return Err(self.err("newline in single-line string")),
                b'\\' => {
                    self.advance();
                    self.parse_escape(&mut out)?;
                }
                _ => {
                    let rest = core::str::from_utf8(&self.src[self.pos..])
                        .map_err(|_| self.err("invalid UTF-8 in string"))?;
                    let ch = rest.chars().next().unwrap();
                    out.push(ch);
                    self.pos += ch.len_utf8();
                }
            }
        }
        Err(self.err("unterminated basic string"))
    }

    fn parse_multiline_basic_string(&mut self) -> Result<String, String> {
        self.advance();
        self.advance();
        self.advance();
        // Trim immediate newline after opening """
        if self.peek() == Some(b'\r') {
            self.advance();
        }
        if self.peek() == Some(b'\n') {
            self.advance();
        }
        let mut out = String::new();
        while let Some(b) = self.peek() {
            if b == b'"' && self.peek_at(1) == Some(b'"') && self.peek_at(2) == Some(b'"') {
                self.advance();
                self.advance();
                self.advance();
                // Allow up to 2 extra quotes at the end of multiline basic string
                while self.peek() == Some(b'"') {
                    out.push('"');
                    self.advance();
                }
                return Ok(out);
            }
            if b == b'\\' {
                self.advance();
                // Line-ending backslash trims whitespace and newlines
                if matches!(self.peek(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
                    while matches!(self.peek(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
                        self.advance();
                    }
                } else {
                    self.parse_escape(&mut out)?;
                }
            } else if b == b'\r' {
                self.advance();
            } else {
                let rest = core::str::from_utf8(&self.src[self.pos..])
                    .map_err(|_| self.err("invalid UTF-8 in multiline string"))?;
                let ch = rest.chars().next().unwrap();
                if ch == '\n' {
                    self.line += 1;
                }
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err(self.err("unterminated multiline basic string"))
    }

    fn parse_escape(&mut self, out: &mut String) -> Result<(), String> {
        let esc = self.advance().ok_or_else(|| self.err("unterminated escape"))?;
        match esc {
            b'b' => out.push('\u{0008}'),
            b't' => out.push('\t'),
            b'n' => out.push('\n'),
            b'f' => out.push('\u{000C}'),
            b'r' => out.push('\r'),
            b'"' => out.push('"'),
            b'\\' => out.push('\\'),
            b'u' => {
                let code = self.parse_hex(4)?;
                let ch = char::from_u32(code)
                    .ok_or_else(|| self.err("invalid \\u unicode scalar"))?;
                out.push(ch);
            }
            b'U' => {
                let code = self.parse_hex(8)?;
                let ch = char::from_u32(code)
                    .ok_or_else(|| self.err("invalid \\U unicode scalar"))?;
                out.push(ch);
            }
            other => return Err(self.err(format!("invalid escape '\\{}'", other as char))),
        }
        Ok(())
    }

    fn parse_hex(&mut self, digits: usize) -> Result<u32, String> {
        let mut val: u32 = 0;
        for _ in 0..digits {
            let b = self.advance().ok_or_else(|| self.err("truncated unicode escape"))?;
            let d = match b {
                b'0'..=b'9' => (b - b'0') as u32,
                b'a'..=b'f' => (b - b'a' + 10) as u32,
                b'A'..=b'F' => (b - b'A' + 10) as u32,
                _ => return Err(self.err("invalid hex digit in unicode escape")),
            };
            val = (val << 4) | d;
        }
        Ok(val)
    }

    fn parse_literal_string(&mut self) -> Result<String, String> {
        self.advance(); // '\''
        let start = self.pos;
        while let Some(b) = self.peek() {
            match b {
                b'\'' => {
                    let s = core::str::from_utf8(&self.src[start..self.pos])
                        .map(str::to_string)
                        .map_err(|_| self.err("invalid UTF-8 in literal string"))?;
                    self.advance();
                    return Ok(s);
                }
                b'\n' | b'\r' => return Err(self.err("newline in single-line literal string")),
                _ => {
                    self.advance();
                }
            }
        }
        Err(self.err("unterminated literal string"))
    }

    fn parse_multiline_literal_string(&mut self) -> Result<String, String> {
        self.advance();
        self.advance();
        self.advance();
        if self.peek() == Some(b'\r') {
            self.advance();
        }
        if self.peek() == Some(b'\n') {
            self.advance();
        }
        let mut out = String::new();
        while let Some(b) = self.peek() {
            if b == b'\'' && self.peek_at(1) == Some(b'\'') && self.peek_at(2) == Some(b'\'') {
                self.advance();
                self.advance();
                self.advance();
                while self.peek() == Some(b'\'') {
                    out.push('\'');
                    self.advance();
                }
                return Ok(out);
            }
            if b == b'\r' {
                self.advance();
            } else {
                let rest = core::str::from_utf8(&self.src[self.pos..])
                    .map_err(|_| self.err("invalid UTF-8 in multiline literal string"))?;
                let ch = rest.chars().next().unwrap();
                if ch == '\n' {
                    self.line += 1;
                }
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err(self.err("unterminated multiline literal string"))
    }

    fn parse_array(&mut self) -> Result<Value, String> {
        self.advance(); // '['
        let mut items = Vec::new();
        loop {
            self.skip_ws_and_comments();
            if self.peek() == Some(b']') {
                self.advance();
                return Ok(Value::Array(items));
            }
            items.push(self.parse_value()?);
            self.skip_ws_and_comments();
            match self.peek() {
                Some(b',') => {
                    self.advance();
                }
                Some(b']') => {
                    self.advance();
                    return Ok(Value::Array(items));
                }
                _ => return Err(self.err("expected ',' or ']' in array")),
            }
        }
    }

    fn parse_inline_table(&mut self) -> Result<Value, String> {
        self.advance(); // '{'
        let mut map = Value::Map(Vec::new());
        self.skip_inline_ws();
        if self.peek() == Some(b'}') {
            self.advance();
            return Ok(map);
        }
        loop {
            self.skip_inline_ws();
            let key_path = self.parse_key_path()?;
            self.skip_inline_ws();
            if self.peek() != Some(b'=') {
                return Err(self.err("expected '=' in inline table"));
            }
            self.advance();
            self.skip_inline_ws();
            let val = self.parse_value()?;
            insert_dotted_key(&mut map, &key_path, val, self.line)?;
            self.skip_inline_ws();
            match self.peek() {
                Some(b',') => {
                    self.advance();
                }
                Some(b'}') => {
                    self.advance();
                    return Ok(map);
                }
                _ => return Err(self.err("expected ',' or '}' in inline table")),
            }
        }
    }

    fn parse_bare_value(&mut self) -> Result<Value, String> {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if matches!(b, b',' | b']' | b'}' | b'#' | b'\n' | b'\r') {
                break;
            }
            self.advance();
        }
        let raw = core::str::from_utf8(&self.src[start..self.pos])
            .map_err(|_| self.err("invalid UTF-8 in value"))?
            .trim();
        if raw.is_empty() {
            return Err(self.err("missing value"));
        }
        if raw == "true" {
            return Ok(Value::Bool(true));
        }
        if raw == "false" {
            return Ok(Value::Bool(false));
        }
        if looks_like_datetime(raw) {
            return Ok(Value::String(raw.to_string()));
        }

        let cleaned = raw.replace('_', "");
        if let Some(hex) = cleaned.strip_prefix("0x") {
            let i = i64::from_str_radix(hex, 16)
                .map_err(|_| self.err(format!("invalid hex integer '{}'", raw)))?;
            return Ok(Value::Int(i));
        }
        if let Some(oct) = cleaned.strip_prefix("0o") {
            let i = i64::from_str_radix(oct, 8)
                .map_err(|_| self.err(format!("invalid octal integer '{}'", raw)))?;
            return Ok(Value::Int(i));
        }
        if let Some(bin) = cleaned.strip_prefix("0b") {
            let i = i64::from_str_radix(bin, 2)
                .map_err(|_| self.err(format!("invalid binary integer '{}'", raw)))?;
            return Ok(Value::Int(i));
        }

        if !cleaned.contains('.') && !cleaned.contains('e') && !cleaned.contains('E') {
            if let Ok(i) = cleaned.parse::<i64>() {
                return Ok(Value::Int(i));
            }
        }
        if let Ok(f) = cleaned.parse::<f64>() {
            if f.is_finite() {
                return Ok(Value::Float(f));
            }
        }
        Err(self.err(format!("invalid value '{}'", raw)))
    }
}

fn looks_like_datetime(s: &str) -> bool {
    let b = s.as_bytes();
    // YYYY-MM-DD...
    if b.len() >= 10
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[7] == b'-'
        && b[8..10].iter().all(u8::is_ascii_digit)
    {
        return true;
    }
    // HH:MM:SS...
    if b.len() >= 8
        && b[0..2].iter().all(u8::is_ascii_digit)
        && b[2] == b':'
        && b[3..5].iter().all(u8::is_ascii_digit)
        && b[5] == b':'
        && b[6..8].iter().all(u8::is_ascii_digit)
    {
        return true;
    }
    false
}

fn ensure_table(root: &mut Value, path: &[String], line: usize) -> Result<(), String> {
    let mut cur = root;
    for seg in path {
        cur = match cur {
            Value::Map(entries) => {
                if let Some(pos) = entries.iter().position(|(k, _)| k == seg) {
                    match &mut entries[pos].1 {
                        m @ Value::Map(_) => m,
                        Value::Array(arr) => arr.last_mut().ok_or_else(|| {
                            format!("TOML error at line {}: empty array table '{}'", line, seg)
                        })?,
                        _ => {
                            return Err(format!(
                                "TOML error at line {}: '{}' is already defined as a non-table",
                                line, seg
                            ))
                        }
                    }
                } else {
                    entries.push((seg.clone(), Value::Map(Vec::new())));
                    &mut entries.last_mut().unwrap().1
                }
            }
            _ => {
                return Err(format!(
                    "TOML error at line {}: cannot define table under non-table '{}'",
                    line, seg
                ))
            }
        };
    }
    Ok(())
}

fn ensure_array_table(root: &mut Value, path: &[String], line: usize) -> Result<(), String> {
    if path.is_empty() {
        return Err(format!("TOML error at line {}: empty table path", line));
    }
    let mut cur = root;
    for seg in &path[..path.len() - 1] {
        cur = match cur {
            Value::Map(entries) => {
                if let Some(pos) = entries.iter().position(|(k, _)| k == seg) {
                    match &mut entries[pos].1 {
                        m @ Value::Map(_) => m,
                        Value::Array(arr) => arr.last_mut().ok_or_else(|| {
                            format!("TOML error at line {}: empty array table '{}'", line, seg)
                        })?,
                        _ => {
                            return Err(format!(
                                "TOML error at line {}: '{}' is not a table",
                                line, seg
                            ))
                        }
                    }
                } else {
                    entries.push((seg.clone(), Value::Map(Vec::new())));
                    &mut entries.last_mut().unwrap().1
                }
            }
            _ => {
                return Err(format!(
                    "TOML error at line {}: cannot navigate non-table '{}'",
                    line, seg
                ))
            }
        };
    }
    let last = path.last().unwrap();
    if let Value::Map(entries) = cur {
        if let Some(pos) = entries.iter().position(|(k, _)| k == last) {
            if let Value::Array(arr) = &mut entries[pos].1 {
                arr.push(Value::Map(Vec::new()));
                return Ok(());
            }
            return Err(format!(
                "TOML error at line {}: '{}' is already defined as a non-array",
                line, last
            ));
        }
        entries.push((last.clone(), Value::Array(vec![Value::Map(Vec::new())])));
        Ok(())
    } else {
        Err(format!(
            "TOML error at line {}: cannot define array-of-tables under non-table",
            line
        ))
    }
}

fn navigate_current_table<'a>(
    root: &'a mut Value,
    path: &[String],
    line: usize,
) -> Result<&'a mut Value, String> {
    let mut cur = root;
    for seg in path {
        cur = match cur {
            Value::Map(entries) => {
                let pos = entries.iter().position(|(k, _)| k == seg).ok_or_else(|| {
                    format!("TOML error at line {}: missing table '{}'", line, seg)
                })?;
                match &mut entries[pos].1 {
                    m @ Value::Map(_) => m,
                    Value::Array(arr) => arr.last_mut().ok_or_else(|| {
                        format!("TOML error at line {}: empty array table '{}'", line, seg)
                    })?,
                    _ => {
                        return Err(format!(
                            "TOML error at line {}: '{}' is not a table",
                            line, seg
                        ))
                    }
                }
            }
            _ => {
                return Err(format!(
                    "TOML error at line {}: expected table for '{}'",
                    line, seg
                ))
            }
        };
    }
    Ok(cur)
}

fn insert_dotted_key(
    table: &mut Value,
    path: &[String],
    val: Value,
    line: usize,
) -> Result<(), String> {
    let mut cur = table;
    for seg in &path[..path.len() - 1] {
        cur = match cur {
            Value::Map(entries) => {
                if let Some(pos) = entries.iter().position(|(k, _)| k == seg) {
                    if !matches!(entries[pos].1, Value::Map(_)) {
                        return Err(format!(
                            "TOML error at line {}: key '{}' conflicts with existing non-table",
                            line, seg
                        ));
                    }
                    &mut entries[pos].1
                } else {
                    entries.push((seg.clone(), Value::Map(Vec::new())));
                    &mut entries.last_mut().unwrap().1
                }
            }
            _ => {
                return Err(format!(
                    "TOML error at line {}: cannot set key under non-table",
                    line
                ))
            }
        };
    }
    let last = path.last().unwrap();
    if let Value::Map(entries) = cur {
        if entries.iter().any(|(k, _)| k == last) {
            return Err(format!(
                "TOML error at line {}: duplicate key '{}'",
                line, last
            ));
        }
        entries.push((last.clone(), val));
        Ok(())
    } else {
        Err(format!(
            "TOML error at line {}: target is not a table",
            line
        ))
    }
}

pub fn parse(input: &str) -> Result<Value, String> {
    let mut p = Parser::new(input);
    p.parse_document()
}

pub fn serialize(val: &Value, notes: &mut Vec<String>) -> Result<String, String> {
    let Value::Map(entries) = val else {
        return Err(format!(
            "TOML requires a top-level object/map (got {}). Wrap arrays in a key first.",
            val.type_name()
        ));
    };
    let mut out = String::new();
    let mut skipped_nulls: usize = 0;
    write_table(entries, &[], &mut out, &mut skipped_nulls);
    if skipped_nulls > 0 {
        notes.push(format!(
            "Skipped {} null value(s) (TOML has no null type)",
            skipped_nulls
        ));
    }
    while out.ends_with("\n\n") {
        out.pop();
    }
    if out.ends_with('\n') {
        out.pop();
    }
    Ok(out)
}

fn is_bare_key(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn format_key(k: &str) -> String {
    if is_bare_key(k) {
        k.to_string()
    } else {
        let mut s = String::new();
        crate::json::escape_string(k, &mut s);
        s
    }
}

fn format_path(path: &[String]) -> String {
    path.iter()
        .map(|s| format_key(s))
        .collect::<Vec<_>>()
        .join(".")
}

fn is_array_of_tables(val: &Value) -> bool {
    match val {
        Value::Array(items) => !items.is_empty() && items.iter().all(|v| matches!(v, Value::Map(_))),
        _ => false,
    }
}

fn write_table(
    entries: &[(String, Value)],
    prefix: &[String],
    out: &mut String,
    skipped_nulls: &mut usize,
) {
    // Pass 1: scalar & non-table-array keys first (required by TOML spec before subtables)
    for (k, v) in entries {
        match v {
            Value::Null => {
                *skipped_nulls += 1;
            }
            Value::Map(_) => {}
            arr if is_array_of_tables(arr) => {}
            _ => {
                out.push_str(&format_key(k));
                out.push_str(" = ");
                write_inline_value(v, out, skipped_nulls);
                out.push('\n');
            }
        }
    }

    // Pass 2: nested tables [a.b] and array of tables [[a.items]]
    for (k, v) in entries {
        match v {
            Value::Map(sub) => {
                let mut sub_path = prefix.to_vec();
                sub_path.push(k.clone());
                if !out.is_empty() && !out.ends_with("\n\n") {
                    out.push('\n');
                }
                let _ = writeln!(out, "[{}]", format_path(&sub_path));
                write_table(sub, &sub_path, out, skipped_nulls);
            }
            Value::Array(items) if is_array_of_tables(v) => {
                let mut sub_path = prefix.to_vec();
                sub_path.push(k.clone());
                for item in items {
                    if let Value::Map(sub) = item {
                        if !out.is_empty() && !out.ends_with("\n\n") {
                            out.push('\n');
                        }
                        let _ = writeln!(out, "[[{}]]", format_path(&sub_path));
                        write_table(sub, &sub_path, out, skipped_nulls);
                    }
                }
            }
            _ => {}
        }
    }
}

fn write_inline_value(val: &Value, out: &mut String, skipped_nulls: &mut usize) {
    match val {
        Value::Null => {
            *skipped_nulls += 1;
        }
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Int(i) => {
            let _ = write!(out, "{}", i);
        }
        Value::Float(f) => out.push_str(&format_float(*f)),
        Value::String(s) => crate::json::escape_string(s, out),
        Value::Array(items) => {
            out.push('[');
            let mut wrote = 0usize;
            for item in items {
                if matches!(item, Value::Null) {
                    *skipped_nulls += 1;
                    continue;
                }
                if wrote > 0 {
                    out.push_str(", ");
                }
                write_inline_value(item, out, skipped_nulls);
                wrote += 1;
            }
            out.push(']');
        }
        Value::Map(entries) => {
            out.push('{');
            let mut wrote = 0usize;
            for (k, v) in entries {
                if matches!(v, Value::Null) {
                    *skipped_nulls += 1;
                    continue;
                }
                if wrote > 0 {
                    out.push_str(", ");
                } else {
                    out.push(' ');
                }
                out.push_str(&format_key(k));
                out.push_str(" = ");
                write_inline_value(v, out, skipped_nulls);
                wrote += 1;
            }
            if wrote > 0 {
                out.push(' ');
            }
            out.push('}');
        }
    }
}
