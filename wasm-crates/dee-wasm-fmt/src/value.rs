#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
    Array(Vec<Value>),
    Map(Vec<(String, Value)>),
}

impl Value {
    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Null => "null",
            Value::Bool(_) => "boolean",
            Value::Int(_) => "integer",
            Value::Float(_) => "float",
            Value::String(_) => "string",
            Value::Array(_) => "array",
            Value::Map(_) => "object",
        }
    }

    pub fn is_tabular(&self) -> bool {
        match self {
            Value::Array(items) => !items.is_empty() && items.iter().all(|v| matches!(v, Value::Map(_))),
            _ => false,
        }
    }

    pub fn tabular_dims(&self) -> Option<(usize, usize)> {
        if let Value::Array(items) = self {
            if items.is_empty() || !items.iter().all(|v| matches!(v, Value::Map(_))) {
                return None;
            }
            let mut cols: Vec<&str> = Vec::new();
            for item in items {
                if let Value::Map(entries) = item {
                    for (k, _) in entries {
                        if !cols.iter().any(|c| *c == k.as_str()) {
                            cols.push(k.as_str());
                        }
                    }
                }
            }
            Some((items.len(), cols.len()))
        } else {
            None
        }
    }

    pub fn total_keys(&self) -> usize {
        match self {
            Value::Map(entries) => {
                entries.len() + entries.iter().map(|(_, v)| v.total_keys()).sum::<usize>()
            }
            Value::Array(items) => items.iter().map(Value::total_keys).sum(),
            _ => 0,
        }
    }

    pub fn max_depth(&self) -> usize {
        match self {
            Value::Map(entries) => {
                1 + entries.iter().map(|(_, v)| v.max_depth()).max().unwrap_or(0)
            }
            Value::Array(items) => 1 + items.iter().map(Value::max_depth).max().unwrap_or(0),
            _ => 0,
        }
    }
}

/// First char of `bytes`. Decodes a 4-byte window: validating the whole rest per char was quadratic.
pub fn next_char(bytes: &[u8]) -> Option<char> {
    let window = &bytes[..bytes.len().min(4)];
    let valid = match core::str::from_utf8(window) {
        Ok(s) => s,
        Err(e) => core::str::from_utf8(&window[..e.valid_up_to()]).ok()?,
    };
    valid.chars().next()
}

pub fn map_insert(map: &mut Vec<(String, Value)>, key: String, val: Value) {
    if let Some((_, existing)) = map.iter_mut().find(|(k, _)| k == &key) {
        *existing = val;
    } else {
        map.push((key, val));
    }
}

pub fn format_float(f: f64) -> String {
    if !f.is_finite() {
        return "null".to_string();
    }
    let s = f.to_string();
    if !s.contains('.') && !s.contains('e') && !s.contains('E') {
        format!("{}.0", s)
    } else {
        s
    }
}
