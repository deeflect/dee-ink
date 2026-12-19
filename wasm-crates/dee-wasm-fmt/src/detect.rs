use crate::{csv, json, yaml};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Json,
    Yaml,
    Toml,
    Csv,
}

impl Format {
    pub fn parse_target(opt: &str) -> Result<Option<Self>, String> {
        match opt.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Ok(None),
            "json" => Ok(Some(Format::Json)),
            "yaml" | "yml" => Ok(Some(Format::Yaml)),
            "toml" => Ok(Some(Format::Toml)),
            "csv" => Ok(Some(Format::Csv)),
            other => Err(format!(
                "Unknown target format '{}'. Expected json, yaml, toml, or csv.",
                other
            )),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Format::Json => "JSON",
            Format::Yaml => "YAML",
            Format::Toml => "TOML",
            Format::Csv => "CSV",
        }
    }

    pub fn auto_target(self) -> Self {
        match self {
            Format::Json => Format::Yaml,
            Format::Yaml | Format::Toml | Format::Csv => Format::Json,
        }
    }
}

pub fn detect_format(input: &str) -> Format {
    let trimmed = input.strip_prefix('\u{feff}').unwrap_or(input).trim();
    if trimmed.is_empty() {
        return Format::Yaml;
    }

    if trimmed.starts_with('{') {
        return Format::Json;
    }

    if trimmed.starts_with('[') {
        if json::parse(trimmed).is_ok() {
            return Format::Json;
        }
        let first_line = trimmed.lines().next().unwrap_or("").trim();
        if is_toml_table_header(first_line) {
            return Format::Toml;
        }
        return Format::Json;
    }

    // Inspect significant non-comment lines
    let mut first_sig: Option<&str> = None;
    let mut first_is_toml = false;
    let mut toml_headers = 0usize;
    let mut toml_assigns = 0usize;
    let mut yaml_signals = 0usize;

    for raw_line in trimmed.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let is_header = is_toml_table_header(line);
        let is_assign = !is_header && is_toml_assignment(line);
        if first_sig.is_none() {
            first_sig = Some(line);
            if line == "---" || line.starts_with("--- ") {
                return Format::Yaml;
            }
            first_is_toml = is_header || is_assign;
        }
        if is_header {
            toml_headers += 1;
        } else if is_assign {
            toml_assigns += 1;
        } else if line == "-" || line.starts_with("- ") || yaml::find_mapping_colon(line).is_some()
        {
            yaml_signals += 1;
        }
    }

    if first_is_toml && (toml_headers > 0 || (toml_assigns > 0 && yaml_signals == 0)) {
        return Format::Toml;
    }

    if looks_like_csv(trimmed) {
        return Format::Csv;
    }

    Format::Yaml
}

fn is_toml_table_header(line: &str) -> bool {
    let no_comment = yaml::strip_comment(line).trim();
    let inner = if let Some(s) = no_comment.strip_prefix("[[").and_then(|s| s.strip_suffix("]]")) {
        s.trim()
    } else if let Some(s) = no_comment.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        s.trim()
    } else {
        return false;
    };
    is_valid_toml_key_path(inner)
}

fn is_toml_assignment(line: &str) -> bool {
    let bytes = line.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate() {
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
                in_single = false;
            }
        } else {
            match b {
                b'"' => in_double = true,
                b'\'' => in_single = true,
                b'=' => {
                    let lhs = line[..i].trim();
                    let rhs = line[i + 1..].trim();
                    return !rhs.is_empty() && is_valid_toml_key_path(lhs);
                }
                b':' | b',' | b'#' => return false,
                _ => {}
            }
        }
    }
    false
}

fn is_valid_toml_key_path(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut segments = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
            i += 1;
        }
        if i >= bytes.len() {
            return false;
        }
        match bytes[i] {
            b'"' => {
                i += 1;
                let mut esc = false;
                let mut closed = false;
                while i < bytes.len() {
                    if esc {
                        esc = false;
                    } else if bytes[i] == b'\\' {
                        esc = true;
                    } else if bytes[i] == b'"' {
                        i += 1;
                        closed = true;
                        break;
                    }
                    i += 1;
                }
                if !closed {
                    return false;
                }
            }
            b'\'' => {
                i += 1;
                let mut closed = false;
                while i < bytes.len() {
                    if bytes[i] == b'\'' {
                        i += 1;
                        closed = true;
                        break;
                    }
                    i += 1;
                }
                if !closed {
                    return false;
                }
            }
            _ => {
                let start = i;
                while i < bytes.len()
                    && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'-')
                {
                    i += 1;
                }
                if i == start {
                    return false;
                }
            }
        }
        segments += 1;
        while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
            i += 1;
        }
        if i < bytes.len() {
            if bytes[i] == b'.' {
                i += 1;
                if i >= bytes.len() {
                    return false;
                }
            } else {
                return false;
            }
        }
    }
    segments > 0
}

fn looks_like_csv(input: &str) -> bool {
    let Ok(rows) = csv::scan_rows(input) else {
        return false;
    };
    if rows.len() < 2 {
        return false;
    }
    let cols = rows[0].len();
    if cols < 2 {
        return false;
    }
    if !rows.iter().all(|r| r.len() == cols) {
        return false;
    }
    // Guard against YAML lines that happen to contain commas
    let first_cell = rows[0][0].text.trim();
    if first_cell.starts_with("- ") || first_cell == "-" || first_cell.ends_with(':') {
        return false;
    }
    if !rows[0][0].quoted && yaml::find_mapping_colon(first_cell).is_some() {
        return false;
    }
    true
}
