use crate::value::{format_float, map_insert, Value};
use std::fmt::Write as _;

const MAX_DEPTH: usize = 256;

struct RawLine<'a> {
    line_no: usize,
    raw: &'a str,
}

struct Parser<'a> {
    lines: Vec<RawLine<'a>>,
    idx: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn new(input: &'a str) -> Self {
        let s = input.strip_prefix('\u{feff}').unwrap_or(input);
        let lines = s
            .split('\n')
            .enumerate()
            .map(|(i, l)| RawLine {
                line_no: i + 1,
                raw: l.strip_suffix('\r').unwrap_or(l),
            })
            .collect();
        Self {
            lines,
            idx: 0,
            depth: 0,
        }
    }

    fn skip_ignored(&mut self) -> Result<(), String> {
        while self.idx < self.lines.len() {
            let raw = self.lines[self.idx].raw;
            let trimmed = strip_comment(raw).trim();
            if trimmed.is_empty() {
                self.idx += 1;
            } else {
                break;
            }
        }
        Ok(())
    }

    fn peek_line(&self) -> Result<Option<(usize, usize, &'a str)>, String> {
        let mut i = self.idx;
        while i < self.lines.len() {
            let rl = &self.lines[i];
            let no_comment = strip_comment(rl.raw);
            let trimmed = no_comment.trim();
            if trimmed.is_empty() {
                i += 1;
                continue;
            }
            let indent = count_indent(rl.raw)
                .map_err(|msg| format!("YAML error at line {}: {}", rl.line_no, msg))?;
            if trimmed == "..." && indent == 0 {
                return Ok(None);
            }
            return Ok(Some((rl.line_no, indent, no_comment.trim_end())));
        }
        Ok(None)
    }

    fn current_indent(&self) -> Result<usize, String> {
        let rl = &self.lines[self.idx];
        count_indent(rl.raw).map_err(|msg| format!("YAML error at line {}: {}", rl.line_no, msg))
    }

    fn parse_document(&mut self) -> Result<Value, String> {
        self.skip_ignored()?;
        if self.idx < self.lines.len() {
            let trimmed = strip_comment(self.lines[self.idx].raw).trim();
            if trimmed == "---" {
                self.idx += 1;
                self.skip_ignored()?;
            } else if let Some(rest) = trimmed.strip_prefix("--- ") {
                let line_no = self.lines[self.idx].line_no;
                self.idx += 1;
                return parse_flow_or_scalar(rest.trim(), line_no);
            }
        }
        if self.peek_line()?.is_none() {
            return Err("YAML error: empty document".to_string());
        }
        let indent = self.current_indent()?;
        let val = self.parse_node(indent)?;
        self.skip_ignored()?;
        if self.idx < self.lines.len() {
            let trimmed = strip_comment(self.lines[self.idx].raw).trim();
            if trimmed != "..." {
                return Err(format!(
                    "YAML error at line {}: unexpected trailing content '{}'",
                    self.lines[self.idx].line_no, trimmed
                ));
            }
        }
        Ok(val)
    }

    fn parse_node(&mut self, expected_indent: usize) -> Result<Value, String> {
        self.nested(|p| p.parse_node_inner(expected_indent))
    }

    /// Counts a nesting level. Compact sequences recurse without passing through `parse_node`.
    fn nested(&mut self, f: impl FnOnce(&mut Self) -> Result<Value, String>) -> Result<Value, String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err("YAML error: maximum nesting depth exceeded".to_string());
        }
        let res = f(self);
        self.depth -= 1;
        res
    }

    fn parse_node_inner(&mut self, expected_indent: usize) -> Result<Value, String> {
        self.skip_ignored()?;
        let Some((line_no, indent, line_trimmed_end)) = self.peek_line()? else {
            return Ok(Value::Null);
        };
        if indent < expected_indent {
            return Ok(Value::Null);
        }
        let content = &line_trimmed_end[indent..];

        if content.starts_with('[') || content.starts_with('{') {
            return self.parse_multiline_flow();
        }
        if is_seq_item(content) {
            return self.parse_sequence(indent);
        }
        if find_mapping_colon(content).is_some() {
            return self.parse_mapping(indent);
        }
        if is_block_scalar_header(content) {
            self.idx += 1;
            return self.parse_block_scalar(content, indent, line_no);
        }

        self.idx += 1;
        parse_scalar(content.trim(), line_no)
    }

    fn parse_sequence(&mut self, seq_indent: usize) -> Result<Value, String> {
        let mut items = Vec::new();
        loop {
            self.skip_ignored()?;
            let Some((line_no, indent, line_trimmed_end)) = self.peek_line()? else {
                break;
            };
            if indent < seq_indent {
                break;
            }
            if indent > seq_indent {
                return Err(format!(
                    "YAML error at line {}: unexpected indentation in sequence",
                    line_no
                ));
            }
            let content = &line_trimmed_end[indent..];
            if !is_seq_item(content) {
                break;
            }
            self.idx += 1;

            let after_dash = if content.len() == 1 {
                ""
            } else {
                &content[1..]
            };
            let spaces_after = after_dash.len() - after_dash.trim_start_matches(' ').len();
            let rest = after_dash.trim_start_matches(' ');

            if rest.is_empty() {
                // Value is on subsequent indented line(s)
                if let Some((_, next_indent, _)) = self.peek_line()? {
                    if next_indent > seq_indent {
                        items.push(self.parse_node(next_indent)?);
                    } else {
                        items.push(Value::Null);
                    }
                } else {
                    items.push(Value::Null);
                }
                continue;
            }

            let item_col = seq_indent + 1 + spaces_after;

            if is_block_scalar_header(rest) {
                items.push(self.parse_block_scalar(rest, seq_indent, line_no)?);
            } else if rest.starts_with('[') || rest.starts_with('{') {
                let flow_str = self.collect_flow_text(rest, line_no)?;
                items.push(parse_flow_value(&flow_str, line_no)?);
            } else if is_seq_item(rest) {
                // Inline nested sequence: "- - a"
                let mut nested = Vec::new();
                let inner_rest = rest[1..].trim_start_matches(' ');
                if inner_rest.is_empty() {
                    nested.push(Value::Null);
                } else {
                    nested.push(parse_flow_or_scalar(inner_rest, line_no)?);
                }
                // Check for sibling items at item_col
                loop {
                    self.skip_ignored()?;
                    let Some((_, next_indent, next_line)) = self.peek_line()? else {
                        break;
                    };
                    if next_indent == item_col && is_seq_item(&next_line[next_indent..]) {
                        let more = self.nested(|p| p.parse_sequence(item_col))?;
                        if let Value::Array(mut extra) = more {
                            nested.append(&mut extra);
                        }
                    }
                    break;
                }
                items.push(Value::Array(nested));
            } else if let Some((key_raw, val_raw)) = split_mapping_entry(rest) {
                // Compact mapping inside sequence item:
                // - name: Ada
                //   age: 36
                let mut map = Vec::new();
                let key = parse_key(key_raw, line_no)?;
                let val = self.parse_mapping_value(val_raw, item_col, line_no)?;
                map_insert(&mut map, key, val);

                // Parse remaining sibling keys at indent == item_col
                self.parse_mapping_entries_into(&mut map, item_col)?;
                items.push(Value::Map(map));
            } else {
                items.push(parse_scalar(rest, line_no)?);
            }
        }
        Ok(Value::Array(items))
    }

    fn parse_mapping(&mut self, map_indent: usize) -> Result<Value, String> {
        let mut map = Vec::new();
        self.parse_mapping_entries_into(&mut map, map_indent)?;
        Ok(Value::Map(map))
    }

    fn parse_mapping_entries_into(
        &mut self,
        map: &mut Vec<(String, Value)>,
        map_indent: usize,
    ) -> Result<(), String> {
        loop {
            self.skip_ignored()?;
            let Some((line_no, indent, line_trimmed_end)) = self.peek_line()? else {
                break;
            };
            if indent < map_indent {
                break;
            }
            if indent > map_indent {
                return Err(format!(
                    "YAML error at line {}: unexpected indentation in mapping",
                    line_no
                ));
            }
            let content = &line_trimmed_end[indent..];
            if is_seq_item(content) {
                break;
            }
            let Some((key_raw, val_raw)) = split_mapping_entry(content) else {
                return Err(format!(
                    "YAML error at line {}: expected 'key: value' mapping entry",
                    line_no
                ));
            };
            self.idx += 1;
            let key = parse_key(key_raw, line_no)?;
            let val = self.parse_mapping_value(val_raw, map_indent, line_no)?;
            map_insert(map, key, val);
        }
        Ok(())
    }

    fn parse_mapping_value(
        &mut self,
        val_raw: &str,
        parent_indent: usize,
        line_no: usize,
    ) -> Result<Value, String> {
        let v = val_raw.trim();
        if v.is_empty() {
            if let Some((_, next_indent, next_line)) = self.peek_line()? {
                if next_indent > parent_indent {
                    return self.parse_node(next_indent);
                }
                // Allow same-indent sequence directly under a mapping key:
                // items:
                // - a
                if next_indent == parent_indent && is_seq_item(&next_line[next_indent..]) {
                    return self.nested(|p| p.parse_sequence(next_indent));
                }
            }
            return Ok(Value::Null);
        }
        if is_block_scalar_header(v) {
            return self.parse_block_scalar(v, parent_indent, line_no);
        }
        if v.starts_with('[') || v.starts_with('{') {
            let flow_str = self.collect_flow_text(v, line_no)?;
            return parse_flow_value(&flow_str, line_no);
        }
        parse_scalar(v, line_no)
    }

    fn parse_block_scalar(
        &mut self,
        header: &str,
        parent_indent: usize,
        _line_no: usize,
    ) -> Result<Value, String> {
        let folded = header.starts_with('>');
        let chomp = if header.contains('-') {
            Chomp::Strip
        } else if header.contains('+') {
            Chomp::Keep
        } else {
            Chomp::Clip
        };

        let mut block_indent: Option<usize> = None;
        let mut raw_lines: Vec<String> = Vec::new();

        while self.idx < self.lines.len() {
            let raw = self.lines[self.idx].raw;
            if raw.trim().is_empty() {
                raw_lines.push(String::new());
                self.idx += 1;
                continue;
            }
            let ind = count_indent(raw).unwrap_or(0);
            match block_indent {
                None => {
                    if ind <= parent_indent {
                        break;
                    }
                    block_indent = Some(ind);
                    raw_lines.push(raw[ind..].to_string());
                    self.idx += 1;
                }
                Some(bi) => {
                    if ind < bi {
                        break;
                    }
                    raw_lines.push(raw[bi..].to_string());
                    self.idx += 1;
                }
            }
        }

        // Trim trailing empty lines according to chomp mode
        let mut trailing_empty = 0usize;
        while raw_lines.last().is_some_and(|l| l.is_empty()) {
            raw_lines.pop();
            trailing_empty += 1;
        }

        let mut text = if folded {
            fold_lines(&raw_lines)
        } else {
            raw_lines.join("\n")
        };

        match chomp {
            Chomp::Strip => {}
            Chomp::Clip => {
                if !raw_lines.is_empty() {
                    text.push('\n');
                }
            }
            Chomp::Keep => {
                if !raw_lines.is_empty() {
                    text.push('\n');
                }
                for _ in 0..trailing_empty {
                    text.push('\n');
                }
            }
        }

        Ok(Value::String(text))
    }

    fn parse_multiline_flow(&mut self) -> Result<Value, String> {
        let line_no = self.lines[self.idx].line_no;
        let first = strip_comment(self.lines[self.idx].raw).trim();
        self.idx += 1;
        let flow_str = self.collect_flow_text(first, line_no)?;
        parse_flow_value(&flow_str, line_no)
    }

    fn collect_flow_text(&mut self, first: &str, start_line: usize) -> Result<String, String> {
        let mut buf = String::from(first);
        // Rescanning the whole buffer per line was quadratic; carry the scan state instead.
        let mut scan = FlowScan::default();
        scan.feed(first);
        while !scan.balanced() {
            if self.idx >= self.lines.len() {
                return Err(format!(
                    "YAML error at line {}: unclosed flow collection",
                    start_line
                ));
            }
            let next = strip_comment(self.lines[self.idx].raw).trim();
            self.idx += 1;
            if !next.is_empty() {
                let start = buf.len();
                buf.push(' ');
                buf.push_str(next);
                scan.feed(&buf[start..]);
            }
        }
        Ok(buf)
    }
}

#[derive(Clone, Copy)]
enum Chomp {
    Strip,
    Clip,
    Keep,
}

fn fold_lines(lines: &[String]) -> String {
    let mut out = String::new();
    for (i, line) in lines.iter().enumerate() {
        if i == 0 {
            out.push_str(line);
        } else if line.is_empty() {
            out.push('\n');
        } else if lines[i - 1].is_empty() {
            out.push_str(line);
        } else {
            out.push(' ');
            out.push_str(line);
        }
    }
    out
}

fn count_indent(line: &str) -> Result<usize, &'static str> {
    let mut n = 0;
    for b in line.bytes() {
        match b {
            b' ' => n += 1,
            b'\t' => return Err("tabs are not allowed for YAML indentation"),
            _ => break,
        }
    }
    Ok(n)
}

fn is_seq_item(content: &str) -> bool {
    content == "-" || content.starts_with("- ")
}

fn is_block_scalar_header(s: &str) -> bool {
    matches!(s, "|" | "|-" | "|+" | ">" | ">-" | ">+")
}

pub fn strip_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if in_double {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
        } else if in_single {
            if b == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 1;
                } else {
                    in_single = false;
                }
            }
        } else {
            match b {
                b'"' => in_double = true,
                b'\'' => in_single = true,
                b'#' => {
                    if i == 0 || bytes[i - 1] == b' ' || bytes[i - 1] == b'\t' {
                        return &line[..i];
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    line
}

pub fn find_mapping_colon(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut bracket_depth: usize = 0;
    let mut brace_depth: usize = 0;
    let mut i = 0;

    while i < bytes.len() {
        let b = bytes[i];
        if in_double {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
        } else if in_single {
            if b == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 1;
                } else {
                    in_single = false;
                }
            }
        } else {
            match b {
                b'"' => in_double = true,
                b'\'' => in_single = true,
                b'[' => bracket_depth += 1,
                b']' => bracket_depth = bracket_depth.saturating_sub(1),
                b'{' => brace_depth += 1,
                b'}' => brace_depth = brace_depth.saturating_sub(1),
                b':' if bracket_depth == 0 && brace_depth == 0 => {
                    let next = bytes.get(i + 1).copied();
                    if next.is_none() || matches!(next, Some(b' ' | b'\t')) {
                        return Some(i);
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    None
}

fn split_mapping_entry(s: &str) -> Option<(&str, &str)> {
    let pos = find_mapping_colon(s)?;
    let key = s[..pos].trim();
    if key.is_empty() {
        return None;
    }
    let val = &s[pos + 1..];
    Some((key, val))
}

#[derive(Default)]
struct FlowScan {
    in_single: bool,
    in_double: bool,
    escaped: bool,
    depth: i32,
}

impl FlowScan {
    fn feed(&mut self, s: &str) {
        let bytes = s.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            let b = bytes[i];
            if self.in_double {
                if self.escaped {
                    self.escaped = false;
                } else if b == b'\\' {
                    self.escaped = true;
                } else if b == b'"' {
                    self.in_double = false;
                }
            } else if self.in_single {
                if b == b'\'' {
                    if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                        i += 1;
                    } else {
                        self.in_single = false;
                    }
                }
            } else {
                match b {
                    b'"' => self.in_double = true,
                    b'\'' => self.in_single = true,
                    b'[' | b'{' => self.depth += 1,
                    b']' | b'}' => self.depth -= 1,
                    _ => {}
                }
            }
            i += 1;
        }
    }

    fn balanced(&self) -> bool {
        !self.in_single && !self.in_double && self.depth <= 0
    }
}

fn parse_key(raw: &str, line_no: usize) -> Result<String, String> {
    let t = raw.trim();
    if t.starts_with('"') {
        return parse_double_quoted(t, line_no);
    }
    if t.starts_with('\'') {
        return parse_single_quoted(t, line_no);
    }
    Ok(t.to_string())
}

fn parse_flow_or_scalar(s: &str, line_no: usize) -> Result<Value, String> {
    let t = s.trim();
    if t.starts_with('[') || t.starts_with('{') {
        parse_flow_value(t, line_no)
    } else {
        parse_scalar(t, line_no)
    }
}

fn parse_scalar(s: &str, line_no: usize) -> Result<Value, String> {
    let t = s.trim();
    if t.is_empty() {
        return Ok(Value::Null);
    }
    if t.starts_with('"') {
        return parse_double_quoted(t, line_no).map(Value::String);
    }
    if t.starts_with('\'') {
        return parse_single_quoted(t, line_no).map(Value::String);
    }
    match t {
        "null" | "Null" | "NULL" | "~" => return Ok(Value::Null),
        "true" | "True" | "TRUE" => return Ok(Value::Bool(true)),
        "false" | "False" | "FALSE" => return Ok(Value::Bool(false)),
        _ => {}
    }

    // Hex / octal integers
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        if !hex.is_empty() {
            if let Ok(i) = i64::from_str_radix(hex, 16) {
                return Ok(Value::Int(i));
            }
        }
    }
    if let Some(oct) = t.strip_prefix("0o").or_else(|| t.strip_prefix("0O")) {
        if !oct.is_empty() {
            if let Ok(i) = i64::from_str_radix(oct, 8) {
                return Ok(Value::Int(i));
            }
        }
    }

    // Decimal integer (avoid stripping leading zeros from IDs/zip codes like 007)
    let unsigned = t.strip_prefix('-').or_else(|| t.strip_prefix('+')).unwrap_or(t);
    if !unsigned.is_empty()
        && unsigned.bytes().all(|b| b.is_ascii_digit())
        && (unsigned.len() == 1 || !unsigned.starts_with('0'))
    {
        if let Ok(i) = t.parse::<i64>() {
            return Ok(Value::Int(i));
        }
    }

    // Float
    if (t.contains('.') || t.contains('e') || t.contains('E'))
        && !t.starts_with('.')
        && !t.ends_with('.')
    {
        let f_unsigned = t.strip_prefix('-').or_else(|| t.strip_prefix('+')).unwrap_or(t);
        if f_unsigned.bytes().next().is_some_and(|b| b.is_ascii_digit()) {
            if let Ok(f) = t.parse::<f64>() {
                if f.is_finite() {
                    return Ok(Value::Float(f));
                }
            }
        }
    }

    Ok(Value::String(t.to_string()))
}

fn parse_double_quoted(s: &str, line_no: usize) -> Result<String, String> {
    if !s.starts_with('"') || !s.ends_with('"') || s.len() < 2 {
        return Err(format!(
            "YAML error at line {}: unterminated double-quoted string",
            line_no
        ));
    }
    let inner = &s[1..s.len() - 1];
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        let esc = chars.next().ok_or_else(|| {
            format!(
                "YAML error at line {}: unterminated escape sequence",
                line_no
            )
        })?;
        match esc {
            '"' => out.push('"'),
            '\\' => out.push('\\'),
            '/' => out.push('/'),
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            'b' => out.push('\u{0008}'),
            'f' => out.push('\u{000C}'),
            '0' => out.push('\0'),
            'u' => {
                let hex: String = chars.by_ref().take(4).collect();
                if hex.len() != 4 {
                    return Err(format!(
                        "YAML error at line {}: truncated \\u escape",
                        line_no
                    ));
                }
                let code = u32::from_str_radix(&hex, 16).map_err(|_| {
                    format!("YAML error at line {}: invalid \\u escape", line_no)
                })?;
                let c = char::from_u32(code).ok_or_else(|| {
                    format!("YAML error at line {}: invalid unicode scalar", line_no)
                })?;
                out.push(c);
            }
            other => out.push(other),
        }
    }
    Ok(out)
}

fn parse_single_quoted(s: &str, line_no: usize) -> Result<String, String> {
    if !s.starts_with('\'') || !s.ends_with('\'') || s.len() < 2 {
        return Err(format!(
            "YAML error at line {}: unterminated single-quoted string",
            line_no
        ));
    }
    let inner = &s[1..s.len() - 1];
    Ok(inner.replace("''", "'"))
}

struct FlowParser<'a> {
    src: &'a [u8],
    pos: usize,
    line_no: usize,
    depth: usize,
}

impl<'a> FlowParser<'a> {
    fn new(s: &'a str, line_no: usize) -> Self {
        Self {
            src: s.as_bytes(),
            pos: 0,
            line_no,
            depth: 0,
        }
    }

    fn err(&self, msg: &str) -> String {
        format!("YAML error at line {}: {}", self.line_no, msg)
    }

    fn skip_ws(&mut self) {
        while self.pos < self.src.len()
            && matches!(self.src[self.pos], b' ' | b'\t' | b'\r' | b'\n')
        {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }

    fn parse_value(&mut self) -> Result<Value, String> {
        self.skip_ws();
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(self.err("maximum nesting depth exceeded"));
        }
        let res = match self.peek() {
            Some(b'[') => self.parse_array(),
            Some(b'{') => self.parse_map(),
            Some(b'"') => self.parse_dq().map(Value::String),
            Some(b'\'') => self.parse_sq().map(Value::String),
            Some(_) => self.parse_plain_scalar(false),
            None => Err(self.err("unexpected end of flow value")),
        };
        self.depth -= 1;
        res
    }

    fn parse_array(&mut self) -> Result<Value, String> {
        self.pos += 1; // '['
        self.skip_ws();
        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(Value::Array(items));
        }
        loop {
            self.skip_ws();
            if self.peek() == Some(b']') {
                self.pos += 1;
                return Ok(Value::Array(items));
            }
            items.push(self.parse_value()?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(Value::Array(items));
                }
                _ => return Err(self.err("expected ',' or ']' in flow sequence")),
            }
        }
    }

    fn parse_map(&mut self) -> Result<Value, String> {
        self.pos += 1; // '{'
        self.skip_ws();
        let mut map = Vec::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(Value::Map(map));
        }
        loop {
            self.skip_ws();
            if self.peek() == Some(b'}') {
                self.pos += 1;
                return Ok(Value::Map(map));
            }
            let key = match self.peek() {
                Some(b'"') => self.parse_dq()?,
                Some(b'\'') => self.parse_sq()?,
                Some(_) => match self.parse_plain_scalar(true)? {
                    Value::String(s) => s,
                    Value::Int(i) => i.to_string(),
                    Value::Float(f) => format_float(f),
                    Value::Bool(b) => b.to_string(),
                    Value::Null => "null".to_string(),
                    _ => return Err(self.err("invalid flow mapping key")),
                },
                None => return Err(self.err("unterminated flow mapping")),
            };
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(self.err("expected ':' in flow mapping"));
            }
            self.pos += 1;
            let val = self.parse_value()?;
            map_insert(&mut map, key, val);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(Value::Map(map));
                }
                _ => return Err(self.err("expected ',' or '}' in flow mapping")),
            }
        }
    }

    fn parse_dq(&mut self) -> Result<String, String> {
        let start = self.pos;
        self.pos += 1;
        let mut escaped = false;
        while self.pos < self.src.len() {
            let b = self.src[self.pos];
            self.pos += 1;
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                let slice = core::str::from_utf8(&self.src[start..self.pos])
                    .map_err(|_| self.err("invalid UTF-8"))?;
                return parse_double_quoted(slice, self.line_no);
            }
        }
        Err(self.err("unterminated double-quoted string"))
    }

    fn parse_sq(&mut self) -> Result<String, String> {
        let start = self.pos;
        self.pos += 1;
        while self.pos < self.src.len() {
            if self.src[self.pos] == b'\'' {
                if self.pos + 1 < self.src.len() && self.src[self.pos + 1] == b'\'' {
                    self.pos += 2;
                    continue;
                }
                self.pos += 1;
                let slice = core::str::from_utf8(&self.src[start..self.pos])
                    .map_err(|_| self.err("invalid UTF-8"))?;
                return parse_single_quoted(slice, self.line_no);
            }
            self.pos += 1;
        }
        Err(self.err("unterminated single-quoted string"))
    }

    fn parse_plain_scalar(&mut self, stop_on_colon: bool) -> Result<Value, String> {
        let start = self.pos;
        while self.pos < self.src.len() {
            let b = self.src[self.pos];
            if matches!(b, b',' | b']' | b'}') {
                break;
            }
            if stop_on_colon && b == b':' {
                break;
            }
            self.pos += 1;
        }
        let slice = core::str::from_utf8(&self.src[start..self.pos])
            .map_err(|_| self.err("invalid UTF-8"))?
            .trim();
        parse_scalar(slice, self.line_no)
    }
}

fn parse_flow_value(s: &str, line_no: usize) -> Result<Value, String> {
    let mut fp = FlowParser::new(s, line_no);
    let val = fp.parse_value()?;
    fp.skip_ws();
    if fp.pos < fp.src.len() {
        return Err(format!(
            "YAML error at line {}: unexpected trailing characters in flow value",
            line_no
        ));
    }
    Ok(val)
}

pub fn parse(input: &str) -> Result<Value, String> {
    let mut p = Parser::new(input);
    p.parse_document()
}

pub fn serialize(val: &Value) -> String {
    let mut out = String::new();
    write_node(val, 0, &mut out);
    out
}

fn push_spaces(out: &mut String, n: usize) {
    for _ in 0..n {
        out.push(' ');
    }
}

fn write_node(val: &Value, indent: usize, out: &mut String) {
    match val {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Int(i) => {
            let _ = write!(out, "{}", i);
        }
        Value::Float(f) => out.push_str(&format_float(*f)),
        Value::String(s) => write_yaml_string(s, indent, out),
        Value::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push('\n');
                    push_spaces(out, indent);
                }
                match item {
                    Value::Map(entries) if !entries.is_empty() => {
                        out.push_str("- ");
                        write_map_entries(entries, indent + 2, true, out);
                    }
                    Value::Array(sub) if !sub.is_empty() => {
                        out.push_str("-\n");
                        push_spaces(out, indent + 2);
                        write_node(item, indent + 2, out);
                    }
                    _ => {
                        out.push_str("- ");
                        write_node(item, indent + 2, out);
                    }
                }
            }
        }
        Value::Map(entries) => {
            if entries.is_empty() {
                out.push_str("{}");
                return;
            }
            write_map_entries(entries, indent, false, out);
        }
    }
}

fn write_map_entries(
    entries: &[(String, Value)],
    indent: usize,
    first_inline: bool,
    out: &mut String,
) {
    for (idx, (k, v)) in entries.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
            push_spaces(out, indent);
        } else if !first_inline && !out.is_empty() && out.ends_with('\n') {
            push_spaces(out, indent);
        }
        write_yaml_key(k, out);
        match v {
            Value::Map(sub) if !sub.is_empty() => {
                out.push_str(":\n");
                push_spaces(out, indent + 2);
                write_map_entries(sub, indent + 2, false, out);
            }
            Value::Array(sub) if !sub.is_empty() => {
                out.push_str(":\n");
                push_spaces(out, indent + 2);
                write_node(v, indent + 2, out);
            }
            _ => {
                out.push_str(": ");
                write_node(v, indent + 2, out);
            }
        }
    }
}

fn needs_yaml_quotes(s: &str, is_key: bool) -> bool {
    if s.is_empty() {
        return true;
    }
    if s.starts_with(' ') || s.ends_with(' ') || s.starts_with('\t') || s.ends_with('\t') {
        return true;
    }
    if s.chars().any(|c| (c as u32) < 0x20 || c == '\x7f') {
        return true;
    }
    let lower = s.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "null" | "~" | "true" | "false" | "yes" | "no" | "on" | "off" | ".inf" | "-.inf" | ".nan"
    ) {
        return true;
    }
    // Quote strings that could be re-parsed as numbers
    if s.parse::<i64>().is_ok()
        || s.parse::<f64>().is_ok()
        || s.starts_with("0x")
        || s.starts_with("0X")
        || s.starts_with("0o")
        || s.starts_with("0O")
    {
        return true;
    }
    let first = s.as_bytes()[0];
    if matches!(
        first,
        b'-' | b'?' | b':' | b',' | b'[' | b']' | b'{' | b'}' | b'#' | b'&' | b'*' | b'!' | b'|'
            | b'>' | b'\'' | b'"' | b'%' | b'@' | b'`'
    ) {
        return true;
    }
    if s.contains(": ") || s.contains(" #") || s.ends_with(':') {
        return true;
    }
    if is_key
        && s.bytes()
            .any(|b| matches!(b, b':' | b'#' | b'{' | b'}' | b'[' | b']' | b',' | b'"' | b'\''))
    {
        return true;
    }
    false
}

fn write_yaml_key(k: &str, out: &mut String) {
    if needs_yaml_quotes(k, true) {
        crate::json::escape_string(k, out);
    } else {
        out.push_str(k);
    }
}

fn write_yaml_string(s: &str, indent: usize, out: &mut String) {
    // Use literal block scalar for clean multi-line strings without control chars
    let has_newline = s.contains('\n');
    let has_other_ctrl = s
        .chars()
        .any(|c| c != '\n' && ((c as u32) < 0x20 || c == '\x7f'));
    if has_newline && !has_other_ctrl && !s.starts_with(' ') && !s.starts_with('\n') {
        let trailing_nl = s.ends_with('\n');
        let body = if trailing_nl { &s[..s.len() - 1] } else { s };
        // Avoid ambiguity if body ends with another newline
        if !body.ends_with('\n') {
            out.push_str(if trailing_nl { "|" } else { "|-" });
            for line in body.split('\n') {
                out.push('\n');
                if !line.is_empty() {
                    push_spaces(out, indent);
                    out.push_str(line);
                }
            }
            return;
        }
    }
    if needs_yaml_quotes(s, false) {
        crate::json::escape_string(s, out);
    } else {
        out.push_str(s);
    }
}
