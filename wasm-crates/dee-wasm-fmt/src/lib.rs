mod csv;
mod detect;
mod json;
mod toml;
mod value;
mod yaml;

use detect::{detect_format, Format};
use std::alloc::{alloc as std_alloc, dealloc as std_dealloc, Layout};
use std::cell::UnsafeCell;
use value::Value;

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
            run_convert(input_str, opt_str)
        }
        Err(_) => format_error("convert_error", "Input is not valid UTF-8"),
    };
    set_result(response.into_bytes());
}

pub fn run_convert(input: &str, opt: &str) -> String {
    match convert_inner(input, opt) {
        Ok(res) => format_success(&res),
        Err(msg) => format_error("convert_error", &msg),
    }
}

struct ConvertResult {
    title: String,
    description: String,
    output: String,
    notes: Vec<String>,
}

fn convert_inner(input: &str, opt: &str) -> Result<ConvertResult, String> {
    if input.trim().is_empty() {
        return Err("Input is empty. Provide JSON, YAML, TOML, or CSV data.".to_string());
    }

    let explicit_target = Format::parse_target(opt)?;
    let source = detect_format(input);
    let (target, was_auto) = match explicit_target {
        Some(t) => (t, false),
        None => (source.auto_target(), true),
    };

    let value = match source {
        Format::Json => json::parse(input)?,
        Format::Yaml => yaml::parse(input)?,
        Format::Toml => toml::parse(input)?,
        Format::Csv => csv::parse(input)?,
    };

    let mut extra_notes: Vec<String> = Vec::new();
    let output = match target {
        Format::Json => json::serialize_pretty(&value),
        Format::Yaml => yaml::serialize(&value),
        Format::Toml => toml::serialize(&value, &mut extra_notes)?,
        Format::Csv => csv::serialize(&value, &mut extra_notes)?,
    };

    let bytes_before = input.len();
    let bytes_after = output.len();

    let title = build_title(source, target, &value, bytes_after);
    let description = format!(
        "Converted {} to {} ({} B → {} B)",
        source.label(),
        target.label(),
        bytes_before,
        bytes_after
    );

    let mut notes = Vec::new();
    notes.push(format!("Detected source format: {}", source.label()));
    if was_auto {
        notes.push(format!("Target format: {} (auto)", target.label()));
    } else {
        notes.push(format!("Target format: {}", target.label()));
    }

    match &value {
        Value::Map(entries) => {
            let total = value.total_keys();
            let depth = value.max_depth();
            notes.push(format!(
                "Structure: object ({} top-level {}, {} total {}, depth {})",
                entries.len(),
                plural(entries.len(), "key", "keys"),
                total,
                plural(total, "field", "fields"),
                depth
            ));
        }
        Value::Array(items) => {
            if let Some((rows, cols)) = value.tabular_dims() {
                notes.push(format!(
                    "Structure: tabular array ({} {}, {} {})",
                    rows,
                    plural(rows, "row", "rows"),
                    cols,
                    plural(cols, "column", "columns")
                ));
            } else {
                notes.push(format!(
                    "Structure: array ({} {}, depth {})",
                    items.len(),
                    plural(items.len(), "item", "items"),
                    value.max_depth()
                ));
            }
        }
        other => {
            notes.push(format!("Structure: scalar ({})", other.type_name()));
        }
    }

    notes.push(format!("Size: {} B → {} B", bytes_before, bytes_after));
    if source == target {
        notes.push(format!(
            "Formatted {} in place (source and target format match)",
            target.label()
        ));
    }
    notes.extend(extra_notes);

    Ok(ConvertResult {
        title,
        description,
        output,
        notes,
    })
}

fn build_title(source: Format, target: Format, value: &Value, bytes_after: usize) -> String {
    let prefix = format!("{} → {}", source.label(), target.label());
    if (source == Format::Csv || target == Format::Csv || value.is_tabular())
        && value.tabular_dims().is_some()
    {
        let (rows, cols) = value.tabular_dims().unwrap();
        return format!(
            "{} · {} {} · {} {}",
            prefix,
            rows,
            plural(rows, "row", "rows"),
            cols,
            plural(cols, "column", "columns")
        );
    }
    match value {
        Value::Map(_) => {
            let keys = value.total_keys();
            format!(
                "{} · {} {} · {} B",
                prefix,
                keys,
                plural(keys, "key", "keys"),
                bytes_after
            )
        }
        Value::Array(items) => {
            format!(
                "{} · {} {} · {} B",
                prefix,
                items.len(),
                plural(items.len(), "item", "items"),
                bytes_after
            )
        }
        _ => format!("{} · {} B", prefix, bytes_after),
    }
}

fn plural<'a>(n: usize, singular: &'a str, plural: &'a str) -> &'a str {
    if n == 1 {
        singular
    } else {
        plural
    }
}

fn format_success(res: &ConvertResult) -> String {
    let mut out = String::from(r#"{"ok":true,"item":{"title":"#);
    json::escape_string(&res.title, &mut out);
    out.push_str(r#","description":"#);
    json::escape_string(&res.description, &mut out);
    out.push_str(r#","output":"#);
    json::escape_string(&res.output, &mut out);
    out.push_str(r#","notes":["#);
    for (i, note) in res.notes.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        json::escape_string(note, &mut out);
    }
    out.push_str("]}}");
    out
}

fn format_error(code: &str, message: &str) -> String {
    let mut out = String::from(r#"{"ok":false,"error":{"code":"#);
    json::escape_string(code, &mut out);
    out.push_str(r#","message":"#);
    json::escape_string(message, &mut out);
    out.push_str("}}");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_response(resp: &str) -> Value {
        json::parse(resp).expect("response must be valid JSON")
    }

    fn get_field<'a>(val: &'a Value, key: &str) -> Option<&'a Value> {
        if let Value::Map(entries) = val {
            entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
        } else {
            None
        }
    }

    fn expect_ok_output(input: &str, opt: &str) -> (String, String, Vec<String>) {
        let resp = run_convert(input, opt);
        let parsed = parse_response(&resp);
        assert_eq!(
            get_field(&parsed, "ok"),
            Some(&Value::Bool(true)),
            "expected ok=true, got: {}",
            resp
        );
        let item = get_field(&parsed, "item").expect("missing item");
        let title = match get_field(item, "title") {
            Some(Value::String(s)) => s.clone(),
            other => panic!("bad title: {:?}", other),
        };
        let output = match get_field(item, "output") {
            Some(Value::String(s)) => s.clone(),
            other => panic!("bad output: {:?}", other),
        };
        let notes = match get_field(item, "notes") {
            Some(Value::Array(arr)) => arr
                .iter()
                .map(|v| match v {
                    Value::String(s) => s.clone(),
                    _ => panic!("non-string note"),
                })
                .collect(),
            other => panic!("bad notes: {:?}", other),
        };
        (title, output, notes)
    }

    fn expect_err(input: &str, opt: &str) -> String {
        let resp = run_convert(input, opt);
        let parsed = parse_response(&resp);
        assert_eq!(
            get_field(&parsed, "ok"),
            Some(&Value::Bool(false)),
            "expected ok=false, got: {}",
            resp
        );
        let err = get_field(&parsed, "error").expect("missing error");
        assert_eq!(
            get_field(err, "code"),
            Some(&Value::String("convert_error".to_string()))
        );
        match get_field(err, "message") {
            Some(Value::String(s)) => s.clone(),
            other => panic!("bad error message: {:?}", other),
        }
    }

    #[test]
    fn json_to_yaml_and_back_preserves_order_and_types() {
        let src = r#"{
  "z_first": "hello",
  "count": 42,
  "ratio": 3.5,
  "enabled": true,
  "empty_val": null,
  "tags": ["rust", "wasm", "007"],
  "nested": {
    "url": "https://dee.ink/tools?x=1",
    "items": [
      {"id": 1, "name": "Ada"},
      {"id": 2, "name": "Bob"}
    ]
  }
}"#;
        let (title, yaml_out, _) = expect_ok_output(src, "");
        assert!(title.starts_with("JSON → YAML"), "title={}", title);

        let (title2, json_out, _) = expect_ok_output(&yaml_out, "");
        assert!(title2.starts_with("YAML → JSON"), "title2={}", title2);

        let v1 = json::parse(src).unwrap();
        let v2 = json::parse(&json_out).unwrap();
        assert_eq!(v1, v2);
    }

    #[test]
    fn json_to_toml_and_back_with_null_note() {
        let src = r#"{
  "name": "dee-fmt",
  "version": "0.1.0",
  "optional": null,
  "ports": [80, 443],
  "server": {
    "host": "127.0.0.1",
    "tls": true
  },
  "workers": [
    {"id": 1, "role": "edge"},
    {"id": 2, "role": "origin"}
  ]
}"#;
        let (title, toml_out, notes) = expect_ok_output(src, "toml");
        assert!(title.starts_with("JSON → TOML"), "title={}", title);
        assert!(toml_out.contains("[server]"), "toml:\n{}", toml_out);
        assert!(toml_out.contains("[[workers]]"), "toml:\n{}", toml_out);
        assert!(
            notes.iter().any(|n| n.contains("Skipped 1 null")),
            "notes={:?}",
            notes
        );

        let (title2, json_out, _) = expect_ok_output(&toml_out, "json");
        assert!(title2.starts_with("TOML → JSON"), "title2={}", title2);
        let parsed = json::parse(&json_out).unwrap();
        assert_eq!(
            get_field(&parsed, "name"),
            Some(&Value::String("dee-fmt".to_string()))
        );
        assert_eq!(get_field(&parsed, "optional"), None);
    }

    #[test]
    fn toml_features_parse_accurately() {
        let src = r#"
# Top comment
title = "Config"
dotted.key = 99
inline = { a = 1, b = "two", list = [10, 20] }

[database]
host = 'localhost'
ports = [
  5432, # primary
  5433,
]
created = 2026-12-19T10:00:00Z

[[products]]
name = "Hammer"
sku = 738594937

[[products]]
name = "Nail"
sku = 284758393
"#;
        let (title, json_out, _) = expect_ok_output(src, "json");
        assert!(title.starts_with("TOML → JSON"), "title={}", title);
        let val = json::parse(&json_out).unwrap();
        assert_eq!(
            get_field(&val, "title"),
            Some(&Value::String("Config".to_string()))
        );
        let dotted = get_field(&val, "dotted").unwrap();
        assert_eq!(get_field(dotted, "key"), Some(&Value::Int(99)));
        let products = match get_field(&val, "products") {
            Some(Value::Array(a)) => a,
            other => panic!("expected array, got {:?}", other),
        };
        assert_eq!(products.len(), 2);
    }

    #[test]
    fn yaml_to_toml_and_inline_collections() {
        let src = r#"
# App config
service: api
retries: 3
flags: [fast, safe]
meta: {owner: dee, env: prod}
limits:
  timeout: 30.5
  burst: 100
"#;
        let (title, toml_out, _) = expect_ok_output(src, "toml");
        assert!(title.starts_with("YAML → TOML"), "title={}", title);
        let back = toml::parse(&toml_out).unwrap();
        let orig = yaml::parse(src).unwrap();
        assert_eq!(orig, back);
    }

    #[test]
    fn json_to_csv_header_union_and_back() {
        let src = r#"[
  {"name": "Ada", "age": 36},
  {"name": "Bob", "city": "New York, NY", "age": 28}
]"#;
        let (title, csv_out, _) = expect_ok_output(src, "csv");
        assert_eq!(title, "JSON → CSV · 2 rows · 3 columns");
        assert_eq!(
            csv_out,
            "name,age,city\nAda,36,\nBob,28,\"New York, NY\""
        );

        let (title2, json_out, _) = expect_ok_output(&csv_out, "json");
        assert_eq!(title2, "CSV → JSON · 2 rows · 3 columns");
        let parsed = json::parse(&json_out).unwrap();
        if let Value::Array(rows) = parsed {
            assert_eq!(rows.len(), 2);
            assert_eq!(
                get_field(&rows[1], "city"),
                Some(&Value::String("New York, NY".to_string()))
            );
        } else {
            panic!("expected array");
        }
    }

    #[test]
    fn csv_with_quoted_commas_quotes_newlines_to_yaml() {
        let src = "name,quote,bio\nAda,\"She said \"\"hello, world\"\"\",\"Line 1\nLine 2\"\nBob,\"Plain, simple\",Single";
        let (title, yaml_out, _) = expect_ok_output(src, "yaml");
        assert_eq!(title, "CSV → YAML · 2 rows · 3 columns");

        // Parse the emitted YAML back and confirm exact fidelity!
        let parsed = yaml::parse(&yaml_out).expect("emitted YAML must parse");
        let Value::Array(rows) = parsed else {
            panic!("expected array");
        };
        assert_eq!(rows.len(), 2);
        assert_eq!(
            get_field(&rows[0], "quote"),
            Some(&Value::String(r#"She said "hello, world""#.to_string()))
        );
        assert_eq!(
            get_field(&rows[0], "bio"),
            Some(&Value::String("Line 1\nLine 2".to_string()))
        );
    }

    #[test]
    fn csv_with_equals_sign_not_misdetected_as_toml() {
        let src = "expr,result\na=1,1\nb=2,2";
        let (title, json_out, _) = expect_ok_output(src, "json");
        assert!(title.starts_with("CSV → JSON"), "title={}", title);
        let parsed = json::parse(&json_out).unwrap();
        assert!(matches!(parsed, Value::Array(ref a) if a.len() == 2));
    }

    #[test]
    fn toml_starting_with_section_not_misdetected_as_json() {
        let src = "[server]\nhost = \"localhost\"\nport = 8080";
        let (title, json_out, _) = expect_ok_output(src, "json");
        assert!(title.starts_with("TOML → JSON"), "title={}", title);
        let parsed = json::parse(&json_out).unwrap();
        let server = get_field(&parsed, "server").unwrap();
        assert_eq!(get_field(server, "port"), Some(&Value::Int(8080)));
    }

    #[test]
    fn non_tabular_to_csv_returns_clear_error() {
        let err1 = expect_err(r#"{"a": 1, "b": 2}"#, "csv");
        assert!(err1.contains("array of objects"), "err1={}", err1);

        let err2 = expect_err(r#"[1, 2, 3]"#, "csv");
        assert!(err2.contains("tabular"), "err2={}", err2);

        let err3 = expect_err(r#"[]"#, "csv");
        assert!(err3.contains("empty"), "err3={}", err3);
    }

    #[test]
    fn non_object_to_toml_returns_clear_error() {
        let err = expect_err(r#"[{"a": 1}]"#, "toml");
        assert!(err.contains("top-level object"), "err={}", err);
    }

    #[test]
    fn invalid_inputs_return_clear_errors() {
        assert!(expect_err("", "json").contains("empty"));
        assert!(expect_err(r#"{"a": 1,}"#, "yaml").contains("JSON error"));
        assert!(expect_err("a: 1\n\tb: 2", "json").contains("tabs"));
        assert!(expect_err("a = 1\na = 2", "json").contains("duplicate key"));
        assert!(expect_err(r#"{"a": 1}"#, "xml").contains("Unknown target format"));
    }

    #[test]
    fn json_unicode_surrogate_pair_and_csv_nested_flattening() {
        let src = r#"[{"icon": "\uD83D\uDE80", "meta": {"ok": true}}]"#;
        let (_, csv_out, notes) = expect_ok_output(src, "csv");
        assert!(csv_out.contains("🚀"), "csv={}", csv_out);
        assert!(csv_out.contains("\"{\"\"ok\"\":true}\""), "csv={}", csv_out);
        assert!(
            notes.iter().any(|n| n.contains("nested object/array")),
            "notes={:?}",
            notes
        );
    }

    #[test]
    fn yaml_same_indent_seq_doc_markers_and_to_csv() {
        let yaml_rows = "---\n- name: Ada\n  score: 98.5\n- name: Bob\n  score: 87\n...\n";
        let (title, csv_out, _) = expect_ok_output(yaml_rows, "csv");
        assert_eq!(title, "YAML → CSV · 2 rows · 2 columns");
        assert_eq!(csv_out, "name,score\nAda,98.5\nBob,87");

        let yaml_same = "title: 'it''s fine'\nitems:\n- alpha\n- beta\n";
        let (_, json_out, _) = expect_ok_output(yaml_same, "json");
        let parsed = json::parse(&json_out).unwrap();
        assert_eq!(
            get_field(&parsed, "title"),
            Some(&Value::String("it's fine".to_string()))
        );
        assert_eq!(
            get_field(&parsed, "items"),
            Some(&Value::Array(vec![
                Value::String("alpha".to_string()),
                Value::String("beta".to_string())
            ]))
        );
    }

    #[test]
    fn toml_multiline_and_deep_tables_to_yaml() {
        let src = r#"
desc = """
line 1
line 2"""
raw = '''c:\path\no-escape'''

[a.b.c]
flag = true
"#;
        let (title, yaml_out, _) = expect_ok_output(src, "yaml");
        assert!(title.starts_with("TOML → YAML"), "title={}", title);
        let parsed = yaml::parse(&yaml_out).unwrap();
        assert_eq!(
            get_field(&parsed, "desc"),
            Some(&Value::String("line 1\nline 2".to_string()))
        );
        assert_eq!(
            get_field(&parsed, "raw"),
            Some(&Value::String(r#"c:\path\no-escape"#.to_string()))
        );
        let a = get_field(&parsed, "a").unwrap();
        let b = get_field(a, "b").unwrap();
        let c = get_field(b, "c").unwrap();
        assert_eq!(get_field(c, "flag"), Some(&Value::Bool(true)));
    }

    #[test]
    fn wasm_abi_exports_roundtrip() {
        let input = br#"{"hello":"world"}"#;
        let opt = b"yaml";
        let in_ptr = alloc(input.len());
        let opt_ptr = alloc(opt.len());
        unsafe {
            core::ptr::copy_nonoverlapping(input.as_ptr(), in_ptr, input.len());
            core::ptr::copy_nonoverlapping(opt.as_ptr(), opt_ptr, opt.len());
            wasm_run(in_ptr, input.len(), opt_ptr, opt.len());
            let slice = core::slice::from_raw_parts(result_ptr(), result_len());
            let resp = core::str::from_utf8(slice).unwrap();
            assert!(resp.contains(r#""ok":true"#), "resp={}", resp);
            assert!(resp.contains("hello: world"), "resp={}", resp);
        }
        dealloc(in_ptr, input.len());
        dealloc(opt_ptr, opt.len());
    }

    #[test]
    fn deep_toml_key_paths_are_rejected() {
        for input in [
            "a.".repeat(5000) + "b = 1",
            format!("[{}b]\n{}c = 1", "a.".repeat(200), "k.".repeat(100)),
            format!("x = {{ {}b = 1 }}", "a.".repeat(5000)),
        ] {
            let resp = run_convert(&input, "json");
            assert!(resp.contains("\"ok\":false") && resp.contains("depth"), "{resp}");
        }
        expect_ok_output(&("a.".repeat(100) + "b = 1"), "json");
    }

    #[test]
    fn compact_yaml_sequences_count_toward_depth() {
        let nest = |d: usize| (0..d).map(|i| format!("{}- a:", " ".repeat(i * 2))).collect::<Vec<_>>().join("\n") + " 1\n";
        assert!(expect_err(&nest(300), "json").contains("depth"));
        assert!(expect_err(&("- - a\n".to_string() + &(1..300).map(|i| format!("{}- - a", "  ".repeat(i))).collect::<Vec<_>>().join("\n")), "json").contains("depth"));
        expect_ok_output(&nest(100), "json");
    }

    #[test]
    fn long_multiline_yaml_flow_is_linear() {
        let input = format!("a: [\n{}1]\n", "1,\n".repeat(80_000));
        let t0 = std::time::Instant::now();
        let (_, out, _) = expect_ok_output(&input, "json");
        assert!(t0.elapsed().as_millis() < 2000, "{:?}", t0.elapsed());
        assert_eq!(out.matches('1').count(), 80_001);
        let (_, out, _) = expect_ok_output("a: [x, 'it''s',\n  \"q]\", {b: 1}]\nc: 2\n", "json");
        assert!(out.contains("it's") && out.contains("q]") && out.contains("\"c\": 2"), "{out}");
    }

    #[test]
    fn sparse_csv_output_is_capped() {
        let sparse = format!("[{}]", (0..15_000).map(|i| format!("{{\"k{i}\":1}}")).collect::<Vec<_>>().join(","));
        let t0 = std::time::Instant::now();
        assert!(expect_err(&sparse, "csv").contains("limit"));
        assert!(t0.elapsed().as_millis() < 2000, "{:?}", t0.elapsed());
        let rows = format!("[{}]", (0..6000).map(|i| format!("{{\"id\":{i},\"name\":\"n{i}\",\"ok\":true}}")).collect::<Vec<_>>().join(","));
        let (_, csv, _) = expect_ok_output(&rows, "csv");
        assert!(csv.starts_with("id,name,ok\n0,n0,true\n") && csv.ends_with("5999,n5999,true"), "{}", &csv[..40]);
        let (_, csv, _) = expect_ok_output(r#"[{"a":1},{"b":2,"a":3}]"#, "csv");
        assert_eq!(csv, "a,b\n1,\n3,2");
    }

    #[test]
    fn long_strings_parse_in_linear_time() {
        let long = "xé😀".repeat(30_000);
        let rows = format!("a,b\n{}", "\"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\",1\n".repeat(4500));
        for (input, opt) in [
            (format!("{{\"a\":\"{long}\"}}"), "yaml"),
            (format!("a = \"{long}\"\n"), "json"),
            (format!("a = \"\"\"\n{long}\"\"\"\n"), "json"),
            (format!("a = '''\n{long}'''\n"), "json"),
            (format!("a,b\n\"{long}\",1\n"), "json"),
            (rows, "json"),
        ] {
            let t0 = std::time::Instant::now();
            let (_, out, _) = expect_ok_output(&input, opt);
            assert!(t0.elapsed().as_millis() < 1000, "{opt} {:?}", t0.elapsed());
            assert!(out.contains("xé😀xé😀") || out.contains("xxxxxxxx"), "{}", &out[..60]);
        }
    }
}
