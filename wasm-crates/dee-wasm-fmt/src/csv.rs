use crate::value::{format_float, next_char, Value};
use std::collections::HashMap;

/// Objects with distinct keys multiply into rows × columns cells (15k one-key rows = 225M cells).
const MAX_CSV_CELLS: usize = 1_000_000;

#[derive(Debug, Clone)]
pub struct CsvCell {
    pub text: String,
    pub quoted: bool,
}

pub fn scan_rows(input: &str) -> Result<Vec<Vec<CsvCell>>, String> {
    let s = input.strip_prefix('\u{feff}').unwrap_or(input);
    let bytes = s.as_bytes();
    let mut rows: Vec<Vec<CsvCell>> = Vec::new();
    let mut row: Vec<CsvCell> = Vec::new();
    let mut pos = 0usize;
    let mut line = 1usize;

    while pos < bytes.len() {
        // Parse one field
        if bytes[pos] == b'"' {
            let start_line = line;
            pos += 1;
            let mut buf = String::new();
            let mut closed = false;
            while pos < bytes.len() {
                if bytes[pos] == b'"' {
                    if pos + 1 < bytes.len() && bytes[pos + 1] == b'"' {
                        buf.push('"');
                        pos += 2;
                    } else {
                        pos += 1;
                        closed = true;
                        break;
                    }
                } else {
                    let ch = next_char(&bytes[pos..])
                        .ok_or_else(|| format!("CSV error at line {}: invalid UTF-8", line))?;
                    if ch == '\n' {
                        line += 1;
                        buf.push('\n');
                    } else if ch == '\r' {
                        if bytes.get(pos + 1) == Some(&b'\n') {
                            // normalize CRLF inside quoted field to LF
                        } else {
                            buf.push('\n');
                            line += 1;
                        }
                    } else {
                        buf.push(ch);
                    }
                    pos += ch.len_utf8();
                }
            }
            if !closed {
                return Err(format!(
                    "CSV error at line {}: unterminated quoted field",
                    start_line
                ));
            }
            row.push(CsvCell {
                text: buf,
                quoted: true,
            });
            // After closing quote: must be ',', '\r', '\n', or EOF
            if pos < bytes.len() {
                match bytes[pos] {
                    b',' => {
                        pos += 1;
                        if pos == bytes.len() {
                            row.push(CsvCell {
                                text: String::new(),
                                quoted: false,
                            });
                        }
                    }
                    b'\r' => {
                        pos += 1;
                        if pos < bytes.len() && bytes[pos] == b'\n' {
                            pos += 1;
                        }
                        line += 1;
                        rows.push(core::mem::take(&mut row));
                    }
                    b'\n' => {
                        pos += 1;
                        line += 1;
                        rows.push(core::mem::take(&mut row));
                    }
                    other => {
                        return Err(format!(
                            "CSV error at line {}: unexpected character '{}' after closing quote",
                            line, other as char
                        ));
                    }
                }
            }
        } else {
            let start = pos;
            while pos < bytes.len() && !matches!(bytes[pos], b',' | b'\r' | b'\n') {
                if bytes[pos] == b'"' {
                    return Err(format!(
                        "CSV error at line {}: unexpected quote inside unquoted field",
                        line
                    ));
                }
                pos += 1;
            }
            let text = core::str::from_utf8(&bytes[start..pos])
                .map_err(|_| format!("CSV error at line {}: invalid UTF-8", line))?
                .to_string();
            row.push(CsvCell {
                text,
                quoted: false,
            });
            if pos < bytes.len() {
                match bytes[pos] {
                    b',' => {
                        pos += 1;
                        if pos == bytes.len() {
                            row.push(CsvCell {
                                text: String::new(),
                                quoted: false,
                            });
                        }
                    }
                    b'\r' => {
                        pos += 1;
                        if pos < bytes.len() && bytes[pos] == b'\n' {
                            pos += 1;
                        }
                        line += 1;
                        rows.push(core::mem::take(&mut row));
                    }
                    b'\n' => {
                        pos += 1;
                        line += 1;
                        rows.push(core::mem::take(&mut row));
                    }
                    _ => {}
                }
            }
        }
    }

    if !row.is_empty() {
        rows.push(row);
    }

    // Drop trailing completely empty rows
    while rows
        .last()
        .is_some_and(|r| r.len() == 1 && !r[0].quoted && r[0].text.trim().is_empty())
    {
        rows.pop();
    }

    Ok(rows)
}

fn parse_cell_value(cell: &CsvCell) -> Value {
    if cell.quoted {
        return Value::String(cell.text.clone());
    }
    let t = cell.text.trim();
    if t.is_empty() {
        return Value::String(String::new());
    }
    if t == "true" {
        return Value::Bool(true);
    }
    if t == "false" {
        return Value::Bool(false);
    }
    let unsigned = t.strip_prefix('-').unwrap_or(t);
    if !unsigned.is_empty()
        && unsigned.bytes().all(|b| b.is_ascii_digit())
        && (unsigned.len() == 1 || !unsigned.starts_with('0'))
    {
        if let Ok(i) = t.parse::<i64>() {
            return Value::Int(i);
        }
    }
    if (t.contains('.') || t.contains('e') || t.contains('E'))
        && !t.starts_with('.')
        && !t.ends_with('.')
    {
        let f_unsigned = t.strip_prefix('-').unwrap_or(t);
        if f_unsigned.bytes().next().is_some_and(|b| b.is_ascii_digit()) {
            if let Ok(f) = t.parse::<f64>() {
                if f.is_finite() {
                    return Value::Float(f);
                }
            }
        }
    }
    Value::String(cell.text.clone())
}

pub fn parse(input: &str) -> Result<Value, String> {
    let rows = scan_rows(input)?;
    if rows.is_empty() {
        return Err("CSV error: input is empty".to_string());
    }
    let headers: Vec<String> = rows[0]
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let name = c.text.trim();
            if name.is_empty() {
                format!("column_{}", i + 1)
            } else {
                name.to_string()
            }
        })
        .collect();

    let mut out = Vec::with_capacity(rows.len().saturating_sub(1));
    for data_row in rows.iter().skip(1) {
        let mut obj = Vec::with_capacity(headers.len());
        for (i, h) in headers.iter().enumerate() {
            let val = match data_row.get(i) {
                Some(cell) => parse_cell_value(cell),
                None => Value::String(String::new()),
            };
            obj.push((h.clone(), val));
        }
        for (i, cell) in data_row.iter().enumerate().skip(headers.len()) {
            obj.push((format!("column_{}", i + 1), parse_cell_value(cell)));
        }
        out.push(Value::Map(obj));
    }
    Ok(Value::Array(out))
}

pub fn serialize(val: &Value, notes: &mut Vec<String>) -> Result<String, String> {
    let Value::Array(items) = val else {
        return Err(format!(
            "CSV output requires a non-empty array of objects (got {}).",
            val.type_name()
        ));
    };
    if items.is_empty() {
        return Err("CSV output requires a non-empty array of objects (got empty array).".to_string());
    }
    if !items.iter().all(|v| matches!(v, Value::Map(_))) {
        return Err(
            "CSV output requires tabular data (an array of objects, not scalars or mixed types)."
                .to_string(),
        );
    }

    // Collect header union preserving first-seen insertion order
    let mut headers: Vec<&str> = Vec::new();
    let mut col_of: HashMap<&str, usize> = HashMap::new();
    for item in items {
        if let Value::Map(entries) = item {
            for (k, _) in entries {
                col_of.entry(k).or_insert_with(|| {
                    headers.push(k);
                    headers.len() - 1
                });
            }
        }
    }
    if headers.is_empty() {
        return Err("CSV output requires objects with at least one key.".to_string());
    }
    if headers.len().saturating_mul(items.len()) > MAX_CSV_CELLS {
        return Err(format!(
            "CSV output would need {} rows × {} columns. The limit is {} cells.",
            items.len(),
            headers.len(),
            MAX_CSV_CELLS
        ));
    }

    let mut out = String::new();
    for (i, h) in headers.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        write_csv_field(h, &mut out);
    }
    out.push('\n');

    let mut flattened_nested: usize = 0;
    let mut row: Vec<Option<&Value>> = vec![None; headers.len()];
    for (row_idx, item) in items.iter().enumerate() {
        if let Value::Map(entries) = item {
            row.fill(None);
            for (k, v) in entries {
                row[col_of[k.as_str()]].get_or_insert(v);
            }
            for (col_idx, cell) in row.iter().enumerate() {
                if col_idx > 0 {
                    out.push(',');
                }
                if let Some(v) = cell {
                    match v {
                        Value::Null => {}
                        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
                        Value::Int(n) => out.push_str(&n.to_string()),
                        Value::Float(f) => out.push_str(&format_float(*f)),
                        Value::String(s) => write_csv_field(s, &mut out),
                        Value::Array(_) | Value::Map(_) => {
                            flattened_nested += 1;
                            let json_str = crate::json::serialize_compact(v);
                            write_csv_field(&json_str, &mut out);
                        }
                    }
                }
            }
        }
        if row_idx + 1 < items.len() {
            out.push('\n');
        }
    }

    if flattened_nested > 0 {
        notes.push(format!(
            "Serialized {} nested object/array cell(s) as JSON strings for CSV",
            flattened_nested
        ));
    }

    Ok(out)
}

fn write_csv_field(s: &str, out: &mut String) {
    let needs_quote = s.bytes().any(|b| matches!(b, b',' | b'"' | b'\n' | b'\r'));
    if !needs_quote {
        out.push_str(s);
        return;
    }
    out.push('"');
    for ch in s.chars() {
        if ch == '"' {
            out.push_str("\"\"");
        } else {
            out.push(ch);
        }
    }
    out.push('"');
}
