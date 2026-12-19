//! `dee-ndjson` (`ndjson-xray-rs`) — FRAMEWORK.md-compliant zero-dependency parallel native CLI.

#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::io::{self, Read, Write};
use std::process::ExitCode;
use std::thread;
use std::time::Instant;

use dee_ndjson::query::{
    error_json, format_agg_json, format_filter_json, format_schema_json, format_spikes_json,
    parse_where, AggConfig, FilterConfig, FilterFormat, SpikesConfig, WhereClause, DRIFT_NAMES,
    REASON_NAMES, TYPE_NAMES,
};
use dee_ndjson::{run_agg, run_filter, run_schema, run_spikes, VERSION};

struct GlobalFlags {
    json: bool,
    quiet: bool,
    verbose: bool,
    help: bool,
    version: bool,
    from_stdin: bool,
    threads: usize,
}

fn default_threads() -> usize {
    thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
}

fn print_root_help() {
    println!(
        "\
dee-ndjson - Zero-dependency parallel NDJSON/JSONL telemetry query, percentile & anomaly engine

USAGE:
  dee-ndjson <command> [file] [options]

COMMANDS:
  schema     Infer union schema, null counts, top-5 cardinality & schema drift
  agg        Parallel group-by aggregation with exact count, mean, min, max, p50, p95, p99
  spikes     Time-bucketed latency, error-burst & throughput Z-score / MAD anomaly detector
  filter     High-speed parallel filter & projection outputting NDJSON or CSV

OPTIONS:
  -t, --threads <N>  Worker threads (default: all logical cores)
      --from-stdin   Read NDJSON input from stdin (or pass '-' as FILE)
  -j, --json         Output as JSON
  -q, --quiet        Suppress decorative output
  -v, --verbose      Debug timing and throughput to stderr
  -h, --help         Show this help
  -V, --version      Show version

EXAMPLES:
  dee-ndjson schema telemetry.ndjson --json
  dee-ndjson agg telemetry.ndjson --group-by provider --metric latency_ms --json
  dee-ndjson agg telemetry.ndjson --group-by model --metric latency_ms --where \"status>=400\"
  dee-ndjson spikes telemetry.ndjson --ts ts --metric latency_ms --bucket-sec 60 --json
  dee-ndjson filter telemetry.ndjson --where \"status==429\" --select ts,provider,latency_ms --format csv"
    );
}

fn print_cmd_help(cmd: &str) {
    match cmd {
        "schema" => println!(
            "\
dee-ndjson schema - Infer union schema, presence %, null counts, top-5 values & schema drift

USAGE:
  dee-ndjson schema [FILE] [options]

OPTIONS:
  -t, --threads <N>  Worker threads (default: all cores)
      --from-stdin   Read NDJSON from stdin
  -j, --json         Output as JSON
  -q, --quiet        Suppress decorative output
  -v, --verbose      Debug output to stderr
  -h, --help         Show this help

EXAMPLES:
  dee-ndjson schema telemetry.ndjson
  dee-ndjson schema telemetry.ndjson --json
  cat events.jsonl | dee-ndjson schema --from-stdin --json"
        ),
        "agg" => println!(
            "\
dee-ndjson agg - Parallel group-by exact quantiles (p50, p95, p99) and summary statistics

USAGE:
  dee-ndjson agg [FILE] --metric <FIELD> [--group-by <FIELD>] [--where <EXPR>] [options]

OPTIONS:
  -g, --group-by <FIELD>  Dotted field path to group by (default: '*' global)
  -m, --metric <FIELD>    Numeric dotted field path to aggregate (default: latency_ms)
  -w, --where <EXPR>      Filter predicate (repeatable; ==, =, !=, >, >=, <, <=, contains, ~=)
  -t, --threads <N>       Worker threads (default: all cores)
      --from-stdin        Read NDJSON from stdin
  -j, --json              Output as JSON
  -q, --quiet             Suppress decorative output
  -v, --verbose           Debug output to stderr
  -h, --help              Show this help

EXAMPLES:
  dee-ndjson agg telemetry.ndjson --group-by provider --metric latency_ms --json
  dee-ndjson agg telemetry.ndjson --group-by model --metric cost_usd --where \"status==200\"
  dee-ndjson agg telemetry.ndjson --metric latency_ms --where \"latency_ms>500\" --threads 12"
        ),
        "spikes" => println!(
            "\
dee-ndjson spikes - Time-bucketed Z-score & MAD latency, error-burst & throughput anomaly detector

USAGE:
  dee-ndjson spikes [FILE] [--ts <FIELD>] [--metric <FIELD>] [--bucket-sec <N>] [options]

OPTIONS:
      --ts <FIELD>           Timestamp field (ISO-8601 or Unix sec/ms, default: ts)
  -m, --metric <FIELD>       Numeric metric field (default: latency_ms)
      --error-field <FIELD>  Error/status field (default: status)
      --bucket-sec <N>       Time bucket width in seconds (default: 60)
      --z-threshold <F>      Z-score / MAD-Z threshold (default: 3.0)
  -w, --where <EXPR>         Filter predicate (repeatable)
  -t, --threads <N>          Worker threads (default: all cores)
      --from-stdin           Read NDJSON from stdin
  -j, --json                 Output as JSON
  -q, --quiet                Suppress decorative output
  -v, --verbose              Debug output to stderr
  -h, --help                 Show this help

EXAMPLES:
  dee-ndjson spikes telemetry.ndjson --ts ts --metric latency_ms --bucket-sec 60 --json
  dee-ndjson spikes edge.jsonl --ts timestamp --metric duration_ms --z-threshold 3.5"
        ),
        "filter" => println!(
            "\
dee-ndjson filter - High-speed parallel NDJSON/CSV filter and field projection

USAGE:
  dee-ndjson filter [FILE] [--where <EXPR>] [--select f1,f2] [--format ndjson|csv] [options]

OPTIONS:
  -w, --where <EXPR>         Filter predicate (repeatable)
  -s, --select <FIELDS>      Comma-separated dotted field paths to project
  -f, --format <ndjson|csv>  Output format (default: ndjson)
  -l, --limit <N>            Maximum rows to emit (0 = unlimited, default: 0)
  -t, --threads <N>          Worker threads (default: all cores)
      --from-stdin           Read NDJSON from stdin
  -j, --json                 Wrap output in FRAMEWORK.md JSON envelope
  -q, --quiet                Suppress decorative output
  -v, --verbose              Debug output to stderr
  -h, --help                 Show this help

EXAMPLES:
  dee-ndjson filter telemetry.ndjson --where \"status>=400\" --select ts,provider,status
  dee-ndjson filter telemetry.ndjson --where \"latency_ms>1000\" --format csv --limit 50
  dee-ndjson filter telemetry.ndjson --where \"model contains opus\" --json"
        ),
        _ => print_root_help(),
    }
}

fn emit_error(json: bool, code: &str, msg: &str) -> ExitCode {
    if json {
        println!("{}", error_json(code, msg));
    } else {
        eprintln!("error: {msg}");
    }
    ExitCode::from(1)
}

fn read_input(file: Option<&str>, from_stdin: bool) -> Result<Vec<u8>, (&'static str, String)> {
    match file {
        Some(path) if path != "-" && !from_stdin => fs::read(path).map_err(|e| {
            (
                "IO_ERROR",
                format!("Failed to read input file \"{path}\": {e}"),
            )
        }),
        _ => {
            let mut buf = Vec::new();
            io::stdin()
                .read_to_end(&mut buf)
                .map_err(|e| ("IO_ERROR", format!("Failed to read stdin: {e}")))?;
            Ok(buf)
        }
    }
}

fn parse_where_list(raw: &[String]) -> Result<Vec<WhereClause>, String> {
    let mut out = Vec::with_capacity(raw.len());
    for expr in raw {
        out.push(parse_where(expr)?);
    }
    Ok(out)
}

fn next_val<'a>(args: &'a [String], i: &mut usize, flag: &str) -> Result<&'a str, String> {
    if *i + 1 >= args.len() {
        return Err(format!("Missing value for {flag}"));
    }
    *i += 1;
    Ok(&args[*i])
}

fn main() -> ExitCode {
    let raw_args: Vec<String> = env::args().skip(1).collect();
    if raw_args.is_empty() {
        print_root_help();
        return ExitCode::SUCCESS;
    }

    // Detect global --json early so even arg parse errors obey --json
    let want_json = raw_args.iter().any(|a| a == "--json" || a == "-j");

    // Check top-level help / version before subcommand
    if matches!(raw_args[0].as_str(), "-h" | "--help" | "help") {
        if raw_args.len() > 1 {
            print_cmd_help(&raw_args[1]);
        } else {
            print_root_help();
        }
        return ExitCode::SUCCESS;
    }
    if matches!(raw_args[0].as_str(), "-V" | "--version") {
        println!("dee-ndjson {VERSION}");
        return ExitCode::SUCCESS;
    }

    let cmd = raw_args[0].as_str();
    if !matches!(cmd, "schema" | "agg" | "spikes" | "filter") {
        return emit_error(
            want_json,
            "UNKNOWN_COMMAND",
            &format!("Unknown command \"{cmd}\". Expected one of: schema, agg, spikes, filter"),
        );
    }

    let mut g = GlobalFlags {
        json: false,
        quiet: false,
        verbose: false,
        help: false,
        version: false,
        from_stdin: false,
        threads: default_threads(),
    };

    let mut file: Option<String> = None;
    let mut group_by: Option<String> = None;
    let mut metric = String::from("latency_ms");
    let mut ts_field = String::from("ts");
    let mut error_field = String::from("status");
    let mut bucket_sec: i64 = 60;
    let mut z_threshold: f64 = 3.0;
    let mut wheres_raw: Vec<String> = Vec::new();
    let mut select: Vec<String> = Vec::new();
    let mut format = FilterFormat::Ndjson;
    let mut limit: usize = 0;

    let mut i = 1usize;
    while i < raw_args.len() {
        let a = raw_args[i].as_str();
        match a {
            "-j" | "--json" => g.json = true,
            "-q" | "--quiet" => g.quiet = true,
            "-v" | "--verbose" => g.verbose = true,
            "-h" | "--help" => g.help = true,
            "-V" | "--version" => g.version = true,
            "--from-stdin" => g.from_stdin = true,
            "-t" | "--threads" => {
                let v = match next_val(&raw_args, &mut i, a) {
                    Ok(v) => v,
                    Err(e) => return emit_error(want_json, "INVALID_ARG", &e),
                };
                match v.parse::<usize>() {
                    Ok(n) if n >= 1 => g.threads = n,
                    _ => return emit_error(want_json, "INVALID_ARG", "--threads must be >= 1"),
                }
            }
            "-g" | "--group-by" => {
                let v = match next_val(&raw_args, &mut i, a) {
                    Ok(v) => v,
                    Err(e) => return emit_error(want_json, "INVALID_ARG", &e),
                };
                group_by = Some(String::from(v));
            }
            "-m" | "--metric" => {
                let v = match next_val(&raw_args, &mut i, a) {
                    Ok(v) => v,
                    Err(e) => return emit_error(want_json, "INVALID_ARG", &e),
                };
                metric = String::from(v);
            }
            "--ts" => {
                let v = match next_val(&raw_args, &mut i, a) {
                    Ok(v) => v,
                    Err(e) => return emit_error(want_json, "INVALID_ARG", &e),
                };
                ts_field = String::from(v);
            }
            "--error-field" => {
                let v = match next_val(&raw_args, &mut i, a) {
                    Ok(v) => v,
                    Err(e) => return emit_error(want_json, "INVALID_ARG", &e),
                };
                error_field = String::from(v);
            }
            "--bucket-sec" => {
                let v = match next_val(&raw_args, &mut i, a) {
                    Ok(v) => v,
                    Err(e) => return emit_error(want_json, "INVALID_ARG", &e),
                };
                match v.parse::<i64>() {
                    Ok(n) if n >= 1 => bucket_sec = n,
                    _ => return emit_error(want_json, "INVALID_ARG", "--bucket-sec must be >= 1"),
                }
            }
            "--z-threshold" => {
                let v = match next_val(&raw_args, &mut i, a) {
                    Ok(v) => v,
                    Err(e) => return emit_error(want_json, "INVALID_ARG", &e),
                };
                match v.parse::<f64>() {
                    Ok(f) if f > 0.0 && f.is_finite() => z_threshold = f,
                    _ => return emit_error(want_json, "INVALID_ARG", "--z-threshold must be > 0"),
                }
            }
            "-w" | "--where" => {
                let v = match next_val(&raw_args, &mut i, a) {
                    Ok(v) => v,
                    Err(e) => return emit_error(want_json, "INVALID_ARG", &e),
                };
                wheres_raw.push(String::from(v));
            }
            "-s" | "--select" => {
                let v = match next_val(&raw_args, &mut i, a) {
                    Ok(v) => v,
                    Err(e) => return emit_error(want_json, "INVALID_ARG", &e),
                };
                for part in v.split(',') {
                    let p = part.trim();
                    if !p.is_empty() {
                        select.push(String::from(p));
                    }
                }
            }
            "-f" | "--format" => {
                let v = match next_val(&raw_args, &mut i, a) {
                    Ok(v) => v,
                    Err(e) => return emit_error(want_json, "INVALID_ARG", &e),
                };
                if v.eq_ignore_ascii_case("csv") {
                    format = FilterFormat::Csv;
                } else if v.eq_ignore_ascii_case("ndjson") || v.eq_ignore_ascii_case("jsonl") {
                    format = FilterFormat::Ndjson;
                } else {
                    return emit_error(
                        want_json,
                        "INVALID_ARG",
                        &format!("Unsupported --format \"{v}\". Expected ndjson or csv"),
                    );
                }
            }
            "-l" | "--limit" => {
                let v = match next_val(&raw_args, &mut i, a) {
                    Ok(v) => v,
                    Err(e) => return emit_error(want_json, "INVALID_ARG", &e),
                };
                match v.parse::<usize>() {
                    Ok(n) => limit = n,
                    Err(_) => return emit_error(want_json, "INVALID_ARG", "--limit must be >= 0"),
                }
            }
            _ if a.starts_with('-') && a != "-" => {
                return emit_error(
                    want_json,
                    "UNKNOWN_FLAG",
                    &format!("Unknown option \"{a}\". Run `dee-ndjson {cmd} --help` for usage."),
                );
            }
            _ => {
                if file.is_none() {
                    file = Some(String::from(a));
                } else {
                    return emit_error(
                        want_json,
                        "EXTRA_ARG",
                        &format!("Unexpected positional argument \"{a}\""),
                    );
                }
            }
        }
        i += 1;
    }

    if g.version {
        println!("dee-ndjson {VERSION}");
        return ExitCode::SUCCESS;
    }
    if g.help {
        print_cmd_help(cmd);
        return ExitCode::SUCCESS;
    }

    let wheres = match parse_where_list(&wheres_raw) {
        Ok(w) => w,
        Err(e) => return emit_error(g.json, "INVALID_WHERE", &e),
    };

    let t_read = Instant::now();
    let data = match read_input(file.as_deref(), g.from_stdin) {
        Ok(d) => d,
        Err((code, msg)) => return emit_error(g.json, code, &msg),
    };
    let read_ms = t_read.elapsed().as_secs_f64() * 1000.0;

    let t_run = Instant::now();
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());

    match cmd {
        "schema" => {
            let rep = run_schema(&data, g.threads);
            let run_ms = t_run.elapsed().as_secs_f64() * 1000.0;
            if g.verbose {
                let mb = data.len() as f64 / (1024.0 * 1024.0);
                let mbps = if run_ms > 0.0 { mb / (run_ms / 1000.0) } else { 0.0 };
                eprintln!(
                    "dee-ndjson schema: {:.2} MiB, {} lines ({} malformed), threads={}, read={:.2}ms, compute={:.2}ms ({:.1} MiB/s)",
                    mb, rep.total_lines, rep.malformed_lines, g.threads, read_ms, run_ms, mbps
                );
            }
            if g.json {
                let _ = writeln!(out, "{}", format_schema_json(&rep));
            } else {
                if !g.quiet {
                    let _ = writeln!(
                        out,
                        "Schema: {} fields | {} valid / {} total ({} malformed) | {} drift alerts",
                        rep.fields.len(),
                        rep.valid_lines,
                        rep.total_lines,
                        rep.malformed_lines,
                        rep.drift_count
                    );
                    let _ = writeln!(
                        out,
                        "{:<24} {:>7} {:>8} {:>10} {:<16} {}",
                        "FIELD", "PRES%", "NULLS", "CARD", "TYPES", "DRIFT / TOP"
                    );
                }
                for f in &rep.fields {
                    let mut types_s = Vec::new();
                    for (ti, &tname) in TYPE_NAMES.iter().enumerate() {
                        if f.type_counts[ti] > 0 {
                            types_s.push(tname);
                        }
                    }
                    let mut drifts_s = Vec::new();
                    for (di, &dname) in DRIFT_NAMES.iter().enumerate() {
                        if (f.drift_mask & (1 << di)) != 0 {
                            drifts_s.push(dname);
                        }
                    }
                    let card_s = if f.cardinality_exact {
                        format!("{}", f.cardinality)
                    } else {
                        format!("~{}", f.cardinality)
                    };
                    let extra = if !drifts_s.is_empty() {
                        format!("DRIFT:[{}]", drifts_s.join(","))
                    } else if let Some((v, c)) = f.top_values.first() {
                        format!("top=\"{v}\"({c})")
                    } else {
                        String::from("-")
                    };
                    let _ = writeln!(
                        out,
                        "{:<24} {:>6.1}% {:>8} {:>10} {:<16} {}",
                        f.path,
                        f.presence_pct,
                        f.nulls,
                        card_s,
                        types_s.join("|"),
                        extra
                    );
                }
            }
        }
        "agg" => {
            let cfg = AggConfig {
                group_by,
                metric,
                wheres,
            };
            let rep = run_agg(&data, &cfg, g.threads);
            let run_ms = t_run.elapsed().as_secs_f64() * 1000.0;
            if g.verbose {
                let mb = data.len() as f64 / (1024.0 * 1024.0);
                let mbps = if run_ms > 0.0 { mb / (run_ms / 1000.0) } else { 0.0 };
                eprintln!(
                    "dee-ndjson agg: {:.2} MiB, {} matched / {} lines ({} malformed), threads={}, read={:.2}ms, compute={:.2}ms ({:.1} MiB/s)",
                    mb, rep.matched_lines, rep.total_lines, rep.malformed_lines, g.threads, read_ms, run_ms, mbps
                );
            }
            if g.json {
                let _ = writeln!(out, "{}", format_agg_json(&rep));
            } else {
                if !g.quiet {
                    let _ = writeln!(
                        out,
                        "Agg metric={} by {} | {} matched / {} valid ({} malformed)",
                        rep.metric, rep.group_by, rep.matched_lines, rep.valid_lines, rep.malformed_lines
                    );
                    let _ = writeln!(
                        out,
                        "{:<22} {:>9} {:>11} {:>10} {:>10} {:>10} {:>10}",
                        "GROUP", "COUNT", "MEAN", "MIN", "P50", "P95", "P99"
                    );
                }
                for grp in &rep.groups {
                    let _ = writeln!(
                        out,
                        "{:<22} {:>9} {:>11.3} {:>10.3} {:>10.3} {:>10.3} {:>10.3}",
                        grp.group, grp.count, grp.mean, grp.min, grp.p50, grp.p95, grp.p99
                    );
                }
            }
        }
        "spikes" => {
            let cfg = SpikesConfig {
                ts_field,
                metric,
                error_field,
                bucket_sec,
                z_threshold,
                wheres,
            };
            let rep = run_spikes(&data, &cfg, g.threads);
            let run_ms = t_run.elapsed().as_secs_f64() * 1000.0;
            if g.verbose {
                let mb = data.len() as f64 / (1024.0 * 1024.0);
                let mbps = if run_ms > 0.0 { mb / (run_ms / 1000.0) } else { 0.0 };
                eprintln!(
                    "dee-ndjson spikes: {:.2} MiB, {} buckets, {} spikes, threads={}, read={:.2}ms, compute={:.2}ms ({:.1} MiB/s)",
                    mb, rep.buckets.len(), rep.spike_indices.len(), g.threads, read_ms, run_ms, mbps
                );
            }
            if g.json {
                let _ = writeln!(out, "{}", format_spikes_json(&rep));
            } else {
                if !g.quiet {
                    let _ = writeln!(
                        out,
                        "Spikes: {} anomalies across {} buckets ({}s) | baseline p95 median={:.2}, MAD={:.2}, z>={:.1}",
                        rep.spike_indices.len(),
                        rep.buckets.len(),
                        rep.bucket_sec,
                        rep.baseline_median_p95,
                        rep.baseline_mad_p95,
                        rep.z_threshold
                    );
                    let _ = writeln!(
                        out,
                        "{:<22} {:>8} {:>8} {:>10} {:>8} {:>8} {}",
                        "BUCKET_UTC", "COUNT", "ERR%", "P95", "Z", "MAD_Z", "REASONS"
                    );
                }
                for &idx in &rep.spike_indices {
                    let b = &rep.buckets[idx];
                    let mut reasons_s = Vec::new();
                    for (ri, &rname) in REASON_NAMES.iter().enumerate() {
                        if (b.reason_mask & (1 << ri)) != 0 {
                            reasons_s.push(rname);
                        }
                    }
                    let _ = writeln!(
                        out,
                        "{:<22} {:>8} {:>7.2}% {:>10.2} {:>8.2} {:>8.2} {}",
                        b.bucket_iso,
                        b.count,
                        b.error_rate * 100.0,
                        b.p95,
                        b.z_score,
                        b.mad_z,
                        reasons_s.join(",")
                    );
                }
            }
        }
        "filter" => {
            let cfg = FilterConfig {
                wheres,
                select,
                format,
                limit,
            };
            let rep = run_filter(&data, &cfg, g.threads);
            let run_ms = t_run.elapsed().as_secs_f64() * 1000.0;
            if g.verbose {
                let mb = data.len() as f64 / (1024.0 * 1024.0);
                let mbps = if run_ms > 0.0 { mb / (run_ms / 1000.0) } else { 0.0 };
                eprintln!(
                    "dee-ndjson filter: {:.2} MiB, {} matched ({} emitted), threads={}, read={:.2}ms, compute={:.2}ms ({:.1} MiB/s)",
                    mb, rep.matched_lines, rep.emitted_lines, g.threads, read_ms, run_ms, mbps
                );
            }
            if g.json {
                let _ = writeln!(out, "{}", format_filter_json(&rep));
            } else {
                let _ = out.write_all(rep.output.as_bytes());
            }
        }
        _ => unreachable!(),
    }

    let _ = out.flush();
    ExitCode::SUCCESS
}
