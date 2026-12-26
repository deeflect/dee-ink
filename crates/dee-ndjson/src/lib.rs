//! `dee-ndjson` (`ndjson-xray-rs`): Zero-dependency pure-Rust parallel NDJSON/JSONL telemetry
//! query, schema drift, exact percentile, and Z-score/MAD anomaly engine.
//!
//! Native builds enforce `#![forbid(unsafe_code)]`; `wasm32-unknown-unknown` builds compile
//! `no_std` + `alloc` with all FFI/allocator `unsafe` isolated to `src/wasm.rs`.

#![cfg_attr(target_arch = "wasm32", no_std)]
#![cfg_attr(not(target_arch = "wasm32"), forbid(unsafe_code))]

extern crate alloc;

pub mod query;
pub mod scanner;
pub mod util;
#[cfg(target_arch = "wasm32")]
pub mod wasm;

use alloc::string::String;
#[cfg(not(target_arch = "wasm32"))]
use alloc::vec::Vec;
#[cfg(target_arch = "wasm32")]
use alloc::vec;

use crate::query::{
    finalize_agg_chunk, finalize_filter_chunks, finalize_schema_chunk, finalize_spikes_chunk,
    format_agg_json, format_filter_json, format_schema_json, format_spikes_json, infer_first_keys,
    scan_agg_chunk, scan_filter_chunk, scan_schema_chunk, scan_spikes_chunk, AggConfig, AggReport,
    FilterConfig, FilterFormat, FilterReport, SchemaReport, SpikesConfig, SpikesReport,
};
#[cfg(not(target_arch = "wasm32"))]
use crate::query::{
    reduce_agg_chunks, reduce_schema_chunks, reduce_spikes_chunks, split_newline_chunks,
};

pub const VERSION: &str = "0.1.0";

#[cfg(not(target_arch = "wasm32"))]
fn map_chunks<T: Send, F: Fn(&[u8]) -> T + Sync>(data: &[u8], threads: usize, f: F) -> Vec<T> {
    let chunks = split_newline_chunks(data, threads.max(1));
    if chunks.is_empty() {
        return Vec::new();
    }
    if threads > 1 && chunks.len() > 1 {
        return std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(chunks.len());
            for ch in chunks {
                let f_ref = &f;
                handles.push(scope.spawn(move || f_ref(ch)));
            }
            let mut results = Vec::with_capacity(handles.len());
            for h in handles {
                results.push(h.join().expect("worker thread panicked"));
            }
            results
        });
    }
    chunks.into_iter().map(f).collect()
}

pub fn run_schema(data: &[u8], threads: usize) -> SchemaReport {
    #[cfg(not(target_arch = "wasm32"))]
    let reduced = reduce_schema_chunks(map_chunks(data, threads, scan_schema_chunk));
    #[cfg(target_arch = "wasm32")]
    let reduced = {
        let _ = threads;
        scan_schema_chunk(data)
    };
    finalize_schema_chunk(reduced)
}

pub fn run_schema_json(data: &[u8], threads: usize) -> String {
    format_schema_json(&run_schema(data, threads))
}

pub fn run_agg(data: &[u8], cfg: &AggConfig, threads: usize) -> AggReport {
    #[cfg(not(target_arch = "wasm32"))]
    let reduced = reduce_agg_chunks(map_chunks(data, threads, |ch| scan_agg_chunk(ch, cfg)));
    #[cfg(target_arch = "wasm32")]
    let reduced = scan_agg_chunk(data, cfg);
    finalize_agg_chunk(reduced, cfg, threads)
}

pub fn run_agg_json(data: &[u8], cfg: &AggConfig, threads: usize) -> String {
    format_agg_json(&run_agg(data, cfg, threads))
}

pub fn run_spikes(data: &[u8], cfg: &SpikesConfig, threads: usize) -> SpikesReport {
    #[cfg(not(target_arch = "wasm32"))]
    let reduced = reduce_spikes_chunks(map_chunks(data, threads, |ch| scan_spikes_chunk(ch, cfg)));
    #[cfg(target_arch = "wasm32")]
    let reduced = {
        let _ = threads;
        scan_spikes_chunk(data, cfg)
    };
    finalize_spikes_chunk(reduced, cfg)
}

pub fn run_spikes_json(data: &[u8], cfg: &SpikesConfig, threads: usize) -> String {
    format_spikes_json(&run_spikes(data, cfg, threads))
}

pub fn run_filter(data: &[u8], cfg: &FilterConfig, threads: usize) -> FilterReport {
    let effective_select = if cfg.format == FilterFormat::Csv && cfg.select.is_empty() {
        infer_first_keys(data)
    } else {
        cfg.select.clone()
    };
    let sel_ref = &effective_select;
    #[cfg(not(target_arch = "wasm32"))]
    let chunks = map_chunks(data, threads, |ch| scan_filter_chunk(ch, cfg, sel_ref));
    #[cfg(target_arch = "wasm32")]
    let chunks = {
        let _ = threads;
        vec![scan_filter_chunk(data, cfg, sel_ref)]
    };
    finalize_filter_chunks(chunks, cfg, effective_select)
}

pub fn run_filter_json(data: &[u8], cfg: &FilterConfig, threads: usize) -> String {
    format_filter_json(&run_filter(data, cfg, threads))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query::parse_where;
    use crate::scanner::{scan_project_line, CompiledPath, ProjectScratch};
    use crate::util::{format_iso8601, parse_f64, parse_timestamp_sec, quantiles_p50_p95_p99};

    fn sample_telemetry_corpus(n: usize) -> Vec<u8> {
        let mut out = String::with_capacity(n * 160);
        let providers = ["anthropic", "openai", "google", "local"];
        let models = ["claude-sonnet", "gpt-5", "gemini-neon", "qwen-local"];
        for i in 0..n {
            let p = providers[i % 4];
            let m = models[i % 4];
            let bucket = i / 20;
            let ts = 1_766_000_000i64 + (bucket as i64) * 60 + (i % 20) as i64;
            let is_spike_bucket = bucket == 15;
            let lat = if is_spike_bucket {
                2400.0 + ((i % 7) * 110) as f64
            } else {
                100.0 + ((i * 17) % 80) as f64
            };
            let status = if is_spike_bucket && i % 2 == 0 {
                429
            } else if i % 40 == 0 {
                500
            } else {
                200
            };
            if i == n / 2 {
                // Inject malformed line
                out.push_str("{\"ts\": 1766000000, \"provider\": \"broken\", \"latency_ms\": \n");
            }
            if i >= n / 2 {
                // Inject late-introduced schema drift field `cache_hit`
                out.push_str(&format!(
                    "{{\"ts\":{},\"provider\":\"{}\",\"meta\":{{\"model\":\"{}\",\"note\":\"say \\\"hi\\\" ok\"}},\"status\":{},\"latency_ms\":{:.2},\"cost_usd\":0.00125,\"cache_hit\":true}}\n",
                    ts, p, m, status, lat
                ));
            } else {
                out.push_str(&format!(
                    "{{\"ts\":{},\"provider\":\"{}\",\"meta\":{{\"model\":\"{}\",\"note\":\"say \\\"hi\\\" ok\"}},\"status\":{},\"latency_ms\":{:.2},\"cost_usd\":0.00125}}\n",
                    ts, p, m, status, lat
                ));
            }
        }
        out.into_bytes()
    }

    #[test]
    fn test_01_nested_dotted_paths_and_flat_dotted_keys() {
        let line = br#"{"a":{"b":{"c":42.5,"msg":"nested"}},"x.y":"flat_dot","extra":[1,2,{"z":9}]}"#;
        let paths = vec![
            CompiledPath::parse("a.b.c"),
            CompiledPath::parse("a.b.msg"),
            CompiledPath::parse("x.y"),
            CompiledPath::parse("missing.key"),
        ];
        let mut out = vec![None; paths.len()];
        let mut sc = ProjectScratch::new();
        assert!(scan_project_line(line, &paths, &mut out, &mut sc));
        assert_eq!(out[0].unwrap().to_owned_string(), "42.5");
        assert_eq!(out[1].unwrap().to_owned_string(), "nested");
        assert_eq!(out[2].unwrap().to_owned_string(), "flat_dot");
        assert!(out[3].is_none());
    }

    #[test]
    fn test_02_escaped_quotes_and_unicode_surrogates() {
        let line = br#"{"msg":"hello \"world\" \\ path\nline2 \u0041 \uD83D\uDE80","lat":12.5}"#;
        let paths = vec![CompiledPath::parse("msg"), CompiledPath::parse("lat")];
        let mut out = vec![None; 2];
        let mut sc = ProjectScratch::new();
        assert!(scan_project_line(line, &paths, &mut out, &mut sc));
        assert_eq!(out[0].unwrap().to_owned_string(), "hello \"world\" \\ path\nline2 A \u{1F680}");
        assert_eq!(out[1].unwrap().to_owned_string(), "12.5");
    }

    #[test]
    fn test_03_malformed_line_resilience() {
        let data = concat!(
            "{\"provider\":\"a\",\"latency_ms\":10}\n",
            "not json at all\n",
            "[1,2,3]\n",
            "{\"provider\":\"b\",\"latency_ms\":20,}\n",
            "{\"provider\":\"c\",\"latency_ms\":30} trailing\n",
            "{\"provider\":\"d\",\"latency_ms\":\"unterminated\n",
            "   \n",
            "{\"provider\":\"a\",\"latency_ms\":50}\n"
        )
        .as_bytes();
        let cfg = AggConfig {
            group_by: Some(String::from("provider")),
            metric: String::from("latency_ms"),
            wheres: vec![],
        };
        let rep = run_agg(data, &cfg, 1);
        assert_eq!(rep.total_lines, 7);
        assert_eq!(rep.valid_lines, 2);
        assert_eq!(rep.malformed_lines, 5);
        assert_eq!(rep.overall.count, 2);
        assert_eq!(rep.overall.sum, 60.0);
    }

    #[test]
    fn test_04_exact_quantiles_p50_p95_p99() {
        let mut vals: Vec<f64> = (1..=101).rev().map(|x| x as f64).collect();
        let (p50, p95, p99) = quantiles_p50_p95_p99(&mut vals);
        assert!((p50 - 51.0).abs() < 1e-9, "p50={p50}");
        assert!((p95 - 96.0).abs() < 1e-9, "p95={p95}");
        assert!((p99 - 100.0).abs() < 1e-9, "p99={p99}");
    }

    #[test]
    fn test_05_exact_quantiles_linear_interpolation() {
        let mut vals = vec![40.0, 10.0, 30.0, 20.0];
        let (p50, p95, p99) = quantiles_p50_p95_p99(&mut vals);
        // pos50 = 0.5 * 3 = 1.5 -> 25.0
        // pos95 = 0.95 * 3 = 2.85 -> 30 + 0.85 * 10 = 38.5
        // pos99 = 0.99 * 3 = 2.97 -> 30 + 0.97 * 10 = 39.7
        assert!((p50 - 25.0).abs() < 1e-9, "p50={p50}");
        assert!((p95 - 38.5).abs() < 1e-9, "p95={p95}");
        assert!((p99 - 39.7).abs() < 1e-9, "p99={p99}");
    }

    #[test]
    fn test_06_agg_groupby_and_nested_metric() {
        let data = concat!(
            "{\"provider\":\"alpha\",\"m\":{\"lat\":10}}\n",
            "{\"provider\":\"alpha\",\"m\":{\"lat\":20}}\n",
            "{\"provider\":\"alpha\",\"m\":{\"lat\":30}}\n",
            "{\"provider\":\"beta\",\"m\":{\"lat\":100}}\n",
            "{\"provider\":\"beta\",\"m\":{\"lat\":200}}\n"
        )
        .as_bytes();
        let cfg = AggConfig {
            group_by: Some(String::from("provider")),
            metric: String::from("m.lat"),
            wheres: vec![],
        };
        let rep = run_agg(data, &cfg, 1);
        assert_eq!(rep.groups.len(), 2);
        assert_eq!(rep.groups[0].group, "alpha");
        assert_eq!(rep.groups[0].count, 3);
        assert!((rep.groups[0].mean - 20.0).abs() < 1e-9);
        assert!((rep.groups[0].p50 - 20.0).abs() < 1e-9);
        assert_eq!(rep.groups[1].group, "beta");
        assert!((rep.groups[1].sum - 300.0).abs() < 1e-9);
        assert!((rep.groups[1].p50 - 150.0).abs() < 1e-9);
    }

    #[test]
    fn test_07_1t_vs_12t_byte_identical_agg() {
        let data = sample_telemetry_corpus(1200);
        let cfg = AggConfig {
            group_by: Some(String::from("provider")),
            metric: String::from("latency_ms"),
            wheres: vec![parse_where("status >= 200").unwrap()],
        };
        let j1 = run_agg_json(&data, &cfg, 1);
        let j4 = run_agg_json(&data, &cfg, 4);
        let j12 = run_agg_json(&data, &cfg, 12);
        assert_eq!(j1, j4, "1T != 4T agg output");
        assert_eq!(j1, j12, "1T != 12T agg output");
        assert!(j1.contains("\"ok\":true"));
        assert!(j1.contains("\"malformed_lines\":1"));
    }

    #[test]
    fn test_08_1t_vs_12t_byte_identical_schema_and_drift() {
        let data = sample_telemetry_corpus(1200);
        let s1 = run_schema_json(&data, 1);
        let s12 = run_schema_json(&data, 12);
        assert_eq!(s1, s12, "1T != 12T schema output");
        assert!(s1.contains("\"late_introduction\""), "expected late_introduction drift flag: {s1}");
        assert!(s1.contains("\"meta.model\""));
        assert!(s1.contains("\"malformed_lines\":1"));
    }

    #[test]
    fn test_09_1t_vs_12t_byte_identical_spikes() {
        let data = sample_telemetry_corpus(600);
        let cfg = SpikesConfig {
            ts_field: String::from("ts"),
            metric: String::from("latency_ms"),
            error_field: String::from("status"),
            bucket_sec: 60,
            z_threshold: 3.0,
            wheres: vec![],
        };
        let k1 = run_spikes_json(&data, &cfg, 1);
        let k12 = run_spikes_json(&data, &cfg, 12);
        assert_eq!(k1, k12, "1T != 12T spikes output");
        let rep = run_spikes(&data, &cfg, 12);
        assert!(rep.spike_indices.len() >= 1, "expected spike detected");
        let sp = &rep.buckets[rep.spike_indices[0]];
        assert!(sp.has_reason("latency_spike"));
        assert!(sp.has_reason("error_burst"));
        assert!(sp.mad_z >= 3.0);
    }

    #[test]
    fn test_10_1t_vs_12t_byte_identical_filter_ndjson_and_csv() {
        let data = sample_telemetry_corpus(800);
        let cfg_nd = FilterConfig {
            wheres: vec![
                parse_where("status >= 400").unwrap(),
                parse_where("meta.model contains sonnet").unwrap(),
            ],
            select: vec![
                String::from("ts"),
                String::from("provider"),
                String::from("meta.model"),
                String::from("latency_ms"),
            ],
            format: FilterFormat::Ndjson,
            limit: 15,
        };
        let f1 = run_filter_json(&data, &cfg_nd, 1);
        let f12 = run_filter_json(&data, &cfg_nd, 12);
        assert_eq!(f1, f12, "1T != 12T filter ndjson");

        let cfg_csv = FilterConfig {
            wheres: vec![parse_where("status == 429").unwrap()],
            select: vec![
                String::from("provider"),
                String::from("meta.note"),
                String::from("latency_ms"),
            ],
            format: FilterFormat::Csv,
            limit: 0,
        };
        let c1 = run_filter(&data, &cfg_csv, 1).output;
        let c12 = run_filter(&data, &cfg_csv, 12).output;
        assert_eq!(c1, c12, "1T != 12T filter csv");
        // Verify RFC-4180 quote doubling on escaped quotes inside CSV cell
        assert!(c1.contains("\"say \"\"hi\"\" ok\""), "CSV quote escaping missing: {c1}");
    }

    #[test]
    fn test_11_all_where_operators() {
        let data = concat!(
            "{\"k\":\"claude-opus\",\"n\":10,\"ok\":true}\n",
            "{\"k\":\"claude-sonnet\",\"n\":20,\"ok\":true}\n",
            "{\"k\":\"gpt-5\",\"n\":30,\"ok\":false}\n",
            "{\"k\":\"gemini-neon\",\"n\":40,\"ok\":true}\n"
        )
        .as_bytes();

        let count_where = |expr: &str| -> u64 {
            let cfg = FilterConfig {
                wheres: vec![parse_where(expr).unwrap()],
                select: vec![],
                format: FilterFormat::Ndjson,
                limit: 0,
            };
            run_filter(data, &cfg, 1).matched_lines
        };

        assert_eq!(count_where("k == claude-opus"), 1);
        assert_eq!(count_where("k = gpt-5"), 1);
        assert_eq!(count_where("k != gpt-5"), 3);
        assert_eq!(count_where("n > 20"), 2);
        assert_eq!(count_where("n >= 20"), 3);
        assert_eq!(count_where("n < 30"), 2);
        assert_eq!(count_where("n <= 30"), 3);
        assert_eq!(count_where("k contains claude"), 2);
        assert_eq!(count_where("k ~= gemini"), 1);
        assert_eq!(count_where("ok == false"), 1);
    }

    #[test]
    fn test_12_schema_type_conflict_and_early_deprecation() {
        let mut lines = String::new();
        for i in 0..100 {
            if i < 20 {
                lines.push_str(&format!("{{\"id\":{},\"legacy\":\"v1\",\"mix\":10}}\n", i));
            } else if i == 50 {
                lines.push_str(&format!("{{\"id\":{},\"mix\":\"oops_str\"}}\n", i));
            } else {
                lines.push_str(&format!("{{\"id\":{},\"mix\":12}}\n", i));
            }
        }
        let rep = run_schema(lines.as_bytes(), 4);
        let legacy = rep.fields.iter().find(|f| f.path == "legacy").unwrap();
        assert!(legacy.has_drift("early_deprecation"));
        let mix = rep.fields.iter().find(|f| f.path == "mix").unwrap();
        assert!(mix.has_drift("type_conflict"));
    }

    #[test]
    fn test_13_schema_cardinality_overflow_chunk_invariant() {
        // 700 unique values > CARD_CAP (512): 1T overflows mid-stream, 8T overflows during merge.
        let mut lines = String::new();
        for i in 0..700 {
            lines.push_str(&format!("{{\"req_id\":\"req_{:04}\",\"tag\":\"ok\"}}\n", i));
        }
        let s1 = run_schema_json(lines.as_bytes(), 1);
        let s8 = run_schema_json(lines.as_bytes(), 8);
        assert_eq!(s1, s8, "cardinality overflow must be 100% chunk-invariant");
        let rep = run_schema(lines.as_bytes(), 8);
        let req = rep.fields.iter().find(|f| f.path == "req_id").unwrap();
        assert!(!req.cardinality_exact);
        assert!(req.top_values.is_empty());
        assert!(req.cardinality > 512);
    }

    #[test]
    fn test_14_iso8601_and_epoch_ms_timestamps() {
        let iso = b"2026-12-18T21:51:39Z";
        let sec = parse_timestamp_sec(iso).unwrap();
        assert_eq!(format_iso8601(sec), "2026-12-18T21:51:39Z");

        let iso_tz = b"2026-12-18T13:51:39.456-08:00";
        assert_eq!(parse_timestamp_sec(iso_tz).unwrap(), sec);

        let ms_str = format!("{}", sec * 1000 + 789);
        assert_eq!(parse_timestamp_sec(ms_str.as_bytes()).unwrap(), sec);
    }

    #[test]
    fn test_15_parse_f64_accuracy() {
        let cases = [
            "0",
            "-0",
            "42",
            "-123456",
            "0.000125",
            "142.735",
            "9999999.123456",
            "1.5e-4",
            "2.5E+6",
            "-3.1415926535",
        ];
        for s in cases {
            let got = parse_f64(s.as_bytes()).unwrap();
            let exp: f64 = s.parse().unwrap();
            assert!((got - exp).abs() <= exp.abs() * 1e-14 + 1e-15, "{s}: got {got}, exp {exp}");
        }
        assert!(parse_f64(b"abc").is_none());
        assert!(parse_f64(b"").is_none());
        assert!(parse_f64(b"1.").is_none());
    }

    #[test]
    fn test_16_empty_and_whitespace_only_input_safety() {
        let empty = b"";
        let ws = b"   \n\t\r\n  \n";
        for input in [empty.as_slice(), ws.as_slice()] {
            let sr = run_schema(input, 4);
            assert_eq!(sr.total_lines, 0);
            assert_eq!(sr.fields.len(), 0);

            let ar = run_agg(
                input,
                &AggConfig {
                    group_by: None,
                    metric: String::from("lat"),
                    wheres: vec![],
                },
                4,
            );
            assert_eq!(ar.overall.count, 0);

            let kr = run_spikes(
                input,
                &SpikesConfig {
                    ts_field: String::from("ts"),
                    metric: String::from("lat"),
                    error_field: String::from("status"),
                    bucket_sec: 60,
                    z_threshold: 3.0,
                    wheres: vec![],
                },
                4,
            );
            assert_eq!(kr.buckets.len(), 0);
            assert_eq!(kr.spike_indices.len(), 0);

            let fr = run_filter(
                input,
                &FilterConfig {
                    wheres: vec![],
                    select: vec![],
                    format: FilterFormat::Csv,
                    limit: 0,
                },
                4,
            );
            assert_eq!(fr.matched_lines, 0);
            assert!(fr.output.is_empty());
        }
    }

    #[test]
    fn test_17_spikes_iso_timestamps_and_mad_robustness() {
        // 19 normal buckets around 120ms + 1 massive 15000ms spike + 1 medium 900ms spike
        // MAD stays uncontaminated by the 15000ms outlier and catches BOTH spikes!
        let mut s = String::new();
        for b in 0..21 {
            let sec = 1_766_000_000i64 + b * 60;
            let iso = format_iso8601(sec);
            let lat = match b {
                10 => 15000.0,
                16 => 900.0,
                _ => 115.0 + (b % 3) as f64 * 5.0,
            };
            s.push_str(&format!(
                "{{\"ts\":\"{}\",\"latency_ms\":{},\"status\":200}}\n",
                iso, lat
            ));
        }
        let cfg = SpikesConfig {
            ts_field: String::from("ts"),
            metric: String::from("latency_ms"),
            error_field: String::from("status"),
            bucket_sec: 60,
            z_threshold: 3.0,
            wheres: vec![],
        };
        let rep = run_spikes(s.as_bytes(), &cfg, 1);
        assert_eq!(rep.spike_indices.len(), 2, "MAD must catch both huge and medium spikes");
        assert_eq!(rep.spike_indices[0], 10);
        assert_eq!(rep.spike_indices[1], 16);
    }

    #[test]
    fn test_18_filter_passthrough_preserves_raw_json() {
        let data = b"{\"a\":1,\"b\":\"ok\"}\n{\"a\":2,\"b\":\"drop\"}\n{\"a\":3,\"b\":\"ok\"}\n";
        let cfg = FilterConfig {
            wheres: vec![parse_where("b == ok").unwrap()],
            select: vec![],
            format: FilterFormat::Ndjson,
            limit: 0,
        };
        let rep = run_filter(data, &cfg, 1);
        assert_eq!(rep.output, "{\"a\":1,\"b\":\"ok\"}\n{\"a\":3,\"b\":\"ok\"}\n");
    }

    #[test]
    fn test_19_filter_csv_auto_header_inference() {
        let data = b"{\"ts\":\"2026-12-18T00:00:00Z\",\"host\":\"edge-1\",\"ms\":12}\n{\"ts\":\"2026-12-18T00:00:01Z\",\"host\":\"edge-2\",\"ms\":95}\n";
        let cfg = FilterConfig {
            wheres: vec![parse_where("ms > 20").unwrap()],
            select: vec![],
            format: FilterFormat::Csv,
            limit: 0,
        };
        let rep = run_filter(data, &cfg, 1);
        assert_eq!(rep.output, "ts,host,ms\n2026-12-18T00:00:01Z,edge-2,95\n");
    }

    #[test]
    fn test_20_framework_json_contract_and_no_nulls() {
        let data = sample_telemetry_corpus(200);
        let sj = run_schema_json(&data, 4);
        let aj = run_agg_json(
            &data,
            &AggConfig {
                group_by: Some(String::from("provider")),
                metric: String::from("latency_ms"),
                wheres: vec![],
            },
            4,
        );
        let kj = run_spikes_json(
            &data,
            &SpikesConfig {
                ts_field: String::from("ts"),
                metric: String::from("latency_ms"),
                error_field: String::from("status"),
                bucket_sec: 60,
                z_threshold: 3.0,
                wheres: vec![],
            },
            4,
        );
        for (name, j) in [("schema", &sj), ("agg", &aj), ("spikes", &kj)] {
            assert!(j.starts_with("{\"ok\":true,"), "{name} missing ok:true");
            assert!(j.contains("\"count\":"), "{name} missing count");
            assert!(!j.contains(":null"), "{name} emitted JSON null violating FRAMEWORK.md");
        }
        let ej = crate::query::error_json("INVALID_WHERE", "Bad operator");
        assert_eq!(ej, "{\"ok\":false,\"error\":\"Bad operator\",\"code\":\"INVALID_WHERE\"}");
    }

    #[test]
    fn test_21_native_12t_vs_wasm_byte_identical_json_parity() {
        let wasm_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target/wasm32-unknown-unknown/release/dee_ndjson.wasm");
        if !wasm_path.exists() {
            // Skip gracefully only if wasm32 artifact hasn't been compiled yet
            return;
        }
        let data = sample_telemetry_corpus(400);
        let native_schema = run_schema_json(&data, 12);
        let native_agg = run_agg_json(
            &data,
            &AggConfig {
                group_by: Some(String::from("provider")),
                metric: String::from("latency_ms"),
                wheres: vec![parse_where("status >= 200").unwrap()],
            },
            12,
        );
        let native_spikes = run_spikes_json(
            &data,
            &SpikesConfig {
                ts_field: String::from("ts"),
                metric: String::from("latency_ms"),
                error_field: String::from("status"),
                bucket_sec: 60,
                z_threshold: 3.0,
                wheres: vec![],
            },
            12,
        );
        let native_filter = run_filter_json(
            &data,
            &FilterConfig {
                wheres: vec![parse_where("status >= 400").unwrap()],
                select: vec![
                    String::from("ts"),
                    String::from("provider"),
                    String::from("meta.model"),
                    String::from("latency_ms"),
                ],
                format: FilterFormat::Ndjson,
                limit: 20,
            },
            12,
        );

        let js = r#"
const fs = require('fs');
const wasmBytes = fs.readFileSync(process.argv[1]);
const data = fs.readFileSync(0);
(async () => {
  const { instance } = await WebAssembly.instantiate(wasmBytes, {});
  const e = instance.exports;
  function writeBuf(buf) {
    const p = e.wasm_alloc(buf.length || 1);
    new Uint8Array(e.memory.buffer, p, buf.length).set(buf);
    return p;
  }
  function readRes() {
    const p = e.wasm_result_ptr();
    const n = e.wasm_result_len();
    return Buffer.from(new Uint8Array(e.memory.buffer, p, n)).toString('utf8');
  }
  const dp = writeBuf(data);
  e.wasm_schema(dp, data.length);
  const s = readRes();

  const p1 = Buffer.from('group_by=provider\nmetric=latency_ms\nwhere=status >= 200\n');
  const pp1 = writeBuf(p1);
  e.wasm_agg(dp, data.length, pp1, p1.length);
  const a = readRes();
  e.wasm_dealloc(pp1, p1.length);

  const p2 = Buffer.from('ts=ts\nmetric=latency_ms\nerror_field=status\nbucket_sec=60\nz_threshold=3.0\n');
  const pp2 = writeBuf(p2);
  e.wasm_spikes(dp, data.length, pp2, p2.length);
  const k = readRes();
  e.wasm_dealloc(pp2, p2.length);

  const p3 = Buffer.from('where=status >= 400\nselect=ts,provider,meta.model,latency_ms\nformat=ndjson\nlimit=20\n');
  const pp3 = writeBuf(p3);
  e.wasm_filter(dp, data.length, pp3, p3.length);
  const f = readRes();
  e.wasm_dealloc(pp3, p3.length);
  e.wasm_dealloc(dp, data.length);

  process.stdout.write(JSON.stringify({ s, a, k, f }));
})();
"#;
        use std::io::Write;
        let mut child = std::process::Command::new("node")
            .arg("-e")
            .arg(js)
            .arg(&wasm_path)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("spawn node for wasm parity check");
        child.stdin.as_mut().unwrap().write_all(&data).unwrap();
        let out = child.wait_with_output().expect("wait node");
        assert!(out.status.success(), "node failed: {}", String::from_utf8_lossy(&out.stderr));
        let txt = String::from_utf8(out.stdout).unwrap();
        // Verify each of the 4 exact JSON strings matches byte-for-byte
        let expected_bundle = {
            let mut jb = crate::util::JsonBuf::with_capacity(txt.len() + 64);
            jb.ch('{');
            jb.kv_str(false, "s", &native_schema);
            jb.kv_str(true, "a", &native_agg);
            jb.kv_str(true, "k", &native_spikes);
            jb.kv_str(true, "f", &native_filter);
            jb.ch('}');
            jb.into_string()
        };
        assert_eq!(txt, expected_bundle, "12T native JSON != V8 WASM JSON!");
    }

    #[test]
    fn test_22_project_and_where_over_64_paths() {
        // Build a JSON object with 75 top-level keys + nested path + flat dotted key past index 64.
        let mut line = String::from("{");
        for i in 0..75 {
            if i > 0 {
                line.push(',');
            }
            line.push_str(&format!("\"c{i}\":{i}"));
        }
        line.push_str(",\"deep\":{\"leaf\":\"ok_deep\"},\"a\":{\"b\":\"ok_ab\",\"c\":1},\"flat.dot\":\"ok_flat\",\"status\":\"drop\"}");

        let mut paths: Vec<CompiledPath> = (0..75)
            .map(|i| CompiledPath::parse(&format!("c{i}")))
            .collect();
        paths.push(CompiledPath::parse("deep.leaf"));
        paths.push(CompiledPath::parse("a"));
        paths.push(CompiledPath::parse("a.b"));
        paths.push(CompiledPath::parse("flat.dot"));
        paths.push(CompiledPath::parse("status"));

        let mut out = vec![None; paths.len()];
        let mut sc = ProjectScratch::new();
        // Reuse `ProjectScratch` across a malformed nested line followed by a valid wide line.
        let malformed = br#"{"deep":{"leaf":"broken"#;
        assert!(!scan_project_line(malformed, &paths, &mut out, &mut sc));
        assert!(scan_project_line(line.as_bytes(), &paths, &mut out, &mut sc));
        for (i, slot) in out.iter().enumerate().take(75) {
            assert_eq!(
                slot.unwrap().to_owned_string(),
                i.to_string(),
                "column c{i} was truncated or corrupted"
            );
        }
        assert_eq!(out[75].unwrap().to_owned_string(), "ok_deep");
        assert_eq!(out[76].unwrap().to_owned_string(), r#"{"b":"ok_ab","c":1}"#);
        assert_eq!(out[77].unwrap().to_owned_string(), "ok_ab");
        assert_eq!(out[78].unwrap().to_owned_string(), "ok_flat");
        assert_eq!(out[79].unwrap().to_owned_string(), "drop");

        // End-to-end `run_filter` with 70 `--select` columns + `--where` predicates past index 64.
        // Previously, index >= 64 projected as None, emitting `null` and inverting `!=`!
        let mut ndjson = String::new();
        for row_idx in 0..2 {
            ndjson.push('{');
            for c in 0..72 {
                if c > 0 {
                    ndjson.push(',');
                }
                ndjson.push_str(&format!("\"k{c}\":{}", row_idx * 100 + c));
            }
            let tag = if row_idx == 0 { "blocked" } else { "allowed" };
            ndjson.push_str(&format!(",\"tag\":\"{tag}\"}}\n"));
        }
        let select: Vec<String> = (0..72).map(|c| format!("k{c}")).collect();
        let cfg = FilterConfig {
            wheres: vec![
                parse_where("tag != blocked").unwrap(),
                parse_where("k71 == 171").unwrap(),
            ],
            select,
            format: FilterFormat::Ndjson,
            limit: 0,
        };
        let rep = run_filter(ndjson.as_bytes(), &cfg, 1);
        assert_eq!(rep.matched_lines, 1, "expected only row 1 to match, got: {}", rep.output);
        assert!(!rep.output.contains(":null"), "columns >= 64 must not silently emit null: {}", rep.output);
        assert!(rep.output.contains("\"k64\":164"));
        assert!(rep.output.contains("\"k71\":171"));
    }

    #[test]
    fn test_23_extreme_timestamps_no_panic() {
        let data = concat!(
            "{\"ts\":-9223372036854775808,\"latency_ms\":10,\"status\":200}\n",
            "{\"ts\":-9223372036854775808.0,\"latency_ms\":20,\"status\":200}\n",
            "{\"ts\":-1e30,\"latency_ms\":30,\"status\":200}\n",
            "{\"ts\":1e30,\"latency_ms\":40,\"status\":200}\n",
            "{\"ts\":1766000000.5,\"latency_ms\":50,\"status\":200}\n"
        )
        .as_bytes();
        let cfg = SpikesConfig {
            ts_field: String::from("ts"),
            metric: String::from("latency_ms"),
            error_field: String::from("status"),
            bucket_sec: 60,
            z_threshold: 3.0,
            wheres: vec![],
        };
        let rep = run_spikes(data, &cfg, 1);
        assert_eq!(rep.valid_lines, 5);
        assert_eq!(rep.invalid_ts_lines, 4);
        assert_eq!(rep.buckets.len(), 1);
    }

    #[test]
    fn test_24_seeded_hash_index_and_maps() {
        use crate::util::{siphash13, ByteIndex, FastByteMap, FastI64Map};

        // Distinct keys produce distinct SipHash-1-3 digests for the same message
        let h_a = siphash13(0x0706_0504_0302_0100, 0x0f0e_0d0c_0b0a_0908, b"collision-probe");
        let h_b = siphash13(0x1111_2222_3333_4444, 0x5555_6666_7777_8888, b"collision-probe");
        assert_ne!(h_a, h_b);

        // Two ByteIndex instances draw independent random seeds
        let idx1 = ByteIndex::new();
        let idx2 = ByteIndex::new();
        assert_ne!(
            idx1.hash_key(b"latency_ms"),
            idx2.hash_key(b"latency_ms"),
            "ByteIndex instances must use per-instance random seeds"
        );

        // Exercise insertions, lookups, updates, and multiple resizes
        let mut map: FastByteMap<u64> = FastByteMap::new();
        assert!(map.is_empty());
        for i in 0..200u64 {
            let key = format!("field_{i:04}");
            *map.get_or_insert_with(key.as_bytes(), || 0) += i + 1;
        }
        assert_eq!(map.len(), 200);
        for i in 0..200u64 {
            let key = format!("field_{i:04}");
            let pos = map.get_index(key.as_bytes()).expect("key must exist");
            assert_eq!(map.vals[pos], i + 1);
            // Insertion order is preserved deterministically regardless of hash seed
            assert_eq!(map.index.keys[pos], key.as_bytes());
        }
        assert!(map.get_index(b"nonexistent").is_none());

        // Exercise seeded FastI64Map across resizes and negative timestamps
        let mut imap: FastI64Map<u64> = FastI64Map::new();
        for k in -50i64..150i64 {
            *imap.get_or_insert_with(k * 60, || 0) += 1;
        }
        assert_eq!(imap.keys.len(), 200);
        assert_eq!(*imap.get_or_insert_with(-600, || 99), 1);
        assert_eq!(*imap.get_or_insert_with(6000, || 99), 1);
    }

    #[test]
    fn test_25_parse_where_quoted_string_unescaping() {
        // Double-quoted escaped quotes, backslashes, newlines, tabs, CR, and Unicode surrogates
        let c1 = parse_where(r#"meta.note == "say \"hi\" ok""#).unwrap();
        assert_eq!(c1.rhs, r#"say "hi" ok"#);

        let c2 = parse_where(r#"path == "C:\\Users\\dee\\""#).unwrap();
        assert_eq!(c2.rhs, r#"C:\Users\dee\"#);

        let c3 = parse_where(r#"msg == "line1\nline2\tcol\r""#).unwrap();
        assert_eq!(c3.rhs, "line1\nline2\tcol\r");

        // Single-quoted escapes
        let c4 = parse_where(r#"msg == 'it\'s a \\test\n'"#).unwrap();
        assert_eq!(c4.rhs, "it's a \\test\n");

        // Unicode escapes & surrogate pairs inside --where
        let c5 = parse_where(r#"msg == "hi \u0041 \uD83D\uDE80""#).unwrap();
        assert_eq!(c5.rhs, "hi A 🚀");

        // Empty quoted string & numeric quoted string
        let c6 = parse_where(r#"msg == """#).unwrap();
        assert_eq!(c6.rhs, "");
        assert!(c6.rhs_num.is_none());

        let c7 = parse_where(r#"status == "200""#).unwrap();
        assert_eq!(c7.rhs, "200");
        assert_eq!(c7.rhs_num, Some(200.0));

        // End-to-end filter match against escaped JSON values
        let data = concat!(
            "{\"id\":1,\"meta\":{\"note\":\"say \\\"hi\\\" ok\"},\"body\":\"line1\\nline2\",\"path\":\"C:\\\\a\\\\b\\\\\"}\n",
            "{\"id\":2,\"meta\":{\"note\":\"other\"},\"body\":\"plain\",\"path\":\"/tmp\"}\n"
        )
        .as_bytes();

        for expr in [
            r#"meta.note == "say \"hi\" ok""#,
            r#"meta.note contains "\"hi\"""#,
            r#"body == "line1\nline2""#,
            r#"path == "C:\\a\\b\\""#,
        ] {
            let cfg = FilterConfig {
                wheres: vec![parse_where(expr).unwrap()],
                select: vec![],
                format: FilterFormat::Ndjson,
                limit: 0,
            };
            let rep = run_filter(data, &cfg, 1);
            assert_eq!(rep.matched_lines, 1, "expected 1 match for {expr}");
            assert!(rep.output.contains("\"id\":1"), "wrong row matched for {expr}");
        }

        // Malformed quoted --where values fail cleanly
        for bad in [
            r#"msg == "unterminated"#,
            r#"msg == "escaped quote at end\""#,
            r#"msg == 'unterminated\'"#,
            r#"msg == "ok" trailing"#,
            r#"msg == "bad \q escape""#,
            r#"msg == "lone \uD83D""#,
            r#"msg == "lone \uDE00""#,
            r#"msg == "short \u12""#,
        ] {
            assert!(parse_where(bad).is_err(), "expected error for: {bad}");
        }
    }
}
