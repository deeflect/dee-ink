//! `dee-regex` CLI — FRAMEWORK.md-compliant zero-crate native frontend.
#![forbid(unsafe_code)]

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use dee_regex::ast::Flags;
use dee_regex::json::JsonBuf;
use dee_regex::nfa::compile;
use dee_regex::parser::parse_regex;
use dee_regex::pikevm::{find_all, stress_is_match};
use dee_regex::redos::{analyze, Severity};
use dee_regex::scanner::{bench_corpus_in_memory, collect_source_files, scan_roots, ScanResult};
use dee_regex::{analyze_json, check_json, error_json, match_json, stress_json, VERSION};

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut json_mode = false;
    let mut quiet = false;
    let mut verbose = false;
    let mut positional: Vec<String> = Vec::new();
    let mut flags_opt = String::new();
    let mut threads_opt: usize = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    let mut min_sev = Severity::Polynomial;
    let mut iters: usize = 9;
    let mut stress_args: Option<(String, u32, String)> = None;
    let mut show_help = false;
    let mut show_version = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-j" | "--json" => json_mode = true,
            "-q" | "--quiet" => quiet = true,
            "-v" | "--verbose" => verbose = true,
            "-h" | "--help" => show_help = true,
            "-V" | "--version" => show_version = true,
            "--flags" | "-f" => {
                i += 1;
                if i < args.len() {
                    flags_opt = args[i].clone();
                } else {
                    return fail(json_mode, "MISSING_ARG", "Missing value for --flags");
                }
            }
            "--threads" | "-t" => {
                i += 1;
                if i < args.len() {
                    match args[i].parse::<usize>() {
                        Ok(n) if n >= 1 => threads_opt = n,
                        _ => return fail(json_mode, "INVALID_ARG", "Invalid --threads integer"),
                    }
                } else {
                    return fail(json_mode, "MISSING_ARG", "Missing value for --threads");
                }
            }
            "--iters" => {
                i += 1;
                if i < args.len() {
                    match args[i].parse::<usize>() {
                        Ok(n) if n >= 1 => iters = n,
                        _ => return fail(json_mode, "INVALID_ARG", "Invalid --iters integer"),
                    }
                }
            }
            "--min-severity" => {
                i += 1;
                if i < args.len() {
                    min_sev = match args[i].to_ascii_lowercase().as_str() {
                        "safe" => Severity::Safe,
                        "polynomial" | "poly" => Severity::Polynomial,
                        "exponential" | "exp" => Severity::Exponential,
                        _ => {
                            return fail(
                                json_mode,
                                "INVALID_ARG",
                                "Invalid --min-severity (expected safe|polynomial|exponential)",
                            )
                        }
                    };
                }
            }
            "--stress" => {
                if i + 3 < args.len() {
                    let pump = args[i + 1].clone();
                    let Ok(rep) = args[i + 2].parse::<u32>() else {
                        return fail(json_mode, "INVALID_ARG", "Invalid --stress repeat count");
                    };
                    let suf = args[i + 3].clone();
                    stress_args = Some((pump, rep, suf));
                    i += 3;
                } else {
                    return fail(
                        json_mode,
                        "MISSING_ARG",
                        "--stress requires 3 args: <pump> <repeat> <suffix>",
                    );
                }
            }
            other if other.starts_with('-') && positional.is_empty() => {
                return fail(json_mode, "UNKNOWN_FLAG", &format!("Unknown flag: {other}"));
            }
            other => positional.push(String::from(other)),
        }
        i += 1;
    }

    if show_version {
        if json_mode {
            println!("{{\"ok\":true,\"name\":\"dee-regex\",\"version\":\"{VERSION}\"}}");
        } else {
            println!("dee-regex {VERSION}");
        }
        return ExitCode::SUCCESS;
    }

    if show_help || positional.is_empty() {
        print_help();
        return ExitCode::SUCCESS;
    }

    let cmd = positional[0].as_str();
    match cmd {
        "check" => {
            let Some(pat) = positional.get(1) else {
                return fail(json_mode, "MISSING_ARG", "Missing required argument: pattern");
            };
            if json_mode {
                let out = check_json(pat, &flags_opt);
                let ok = out.contains("\"ok\":true");
                println!("{out}");
                return if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE };
            }
            let flags = match Flags::parse(&flags_opt) {
                Ok(f) => f,
                Err(m) => return fail(false, "INVALID_FLAGS", m),
            };
            let parsed = match parse_regex(pat, flags) {
                Ok(p) => p,
                Err(e) => return fail(false, "PARSE_ERROR", &format!("{} at byte {}", e.message, e.pos)),
            };
            let prog = compile(&parsed).ok();
            let rep = analyze(&parsed, prog.as_ref());
            if quiet {
                println!("{} {}", rep.severity.as_str(), rep.complexity());
            } else {
                println!("Pattern:    /{pat}/{flags_opt}");
                println!("Verdict:    {} ({})", rep.severity.as_str(), rep.complexity());
                println!(
                    "NFA Engine: {} states (Thompson O(N*M) safe: {})",
                    prog.as_ref().map(|p| p.insts.len()).unwrap_or(0),
                    rep.safe_in_thompson_nfa
                );
                for f in &rep.findings {
                    println!(
                        "Finding:    [{}] {} at bytes {}..{} (`{}`)",
                        f.rule,
                        f.complexity_str(),
                        f.span.start,
                        f.span.end,
                        dee_regex::json::safe_slice(pat, f.span.start, f.span.end)
                    );
                    println!("  Path:     {}", f.ambiguity_path());
                    println!("  Rewrite:  {}", f.rewrite_advice(pat));
                }
                if !rep.witness_pump().is_empty() {
                    println!(
                        "Witness:    prefix={:?} pump={:?} suffix={:?}",
                        rep.witness_prefix(),
                        rep.witness_pump(),
                        rep.witness_suffix_str()
                    );
                }
            }
            ExitCode::SUCCESS
        }
        "match" => {
            let Some(pat) = positional.get(1) else {
                return fail(json_mode, "MISSING_ARG", "Missing required argument: pattern");
            };
            if let Some((pump, rep, suf)) = stress_args {
                let t0 = Instant::now();
                let out = stress_json(pat, &flags_opt, &pump, rep, &suf);
                let ms = t0.elapsed().as_secs_f64() * 1000.0;
                if verbose {
                    eprintln!("dee-regex stress finished in {ms:.3} ms");
                }
                if json_mode {
                    println!("{out}");
                } else {
                    println!("stress ({ms:.3} ms): {out}");
                }
                return if out.contains("\"ok\":true") {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::FAILURE
                };
            }
            let Some(text) = positional.get(2) else {
                return fail(json_mode, "MISSING_ARG", "Missing required argument: text");
            };
            if json_mode {
                let out = match_json(pat, &flags_opt, text);
                println!("{out}");
                return if out.contains("\"ok\":true") {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::FAILURE
                };
            }
            let flags = match Flags::parse(&flags_opt) {
                Ok(f) => f,
                Err(m) => return fail(false, "INVALID_FLAGS", m),
            };
            let parsed = match parse_regex(pat, flags) {
                Ok(p) => p,
                Err(e) => return fail(false, "PARSE_ERROR", &format!("{} at byte {}", e.message, e.pos)),
            };
            let prog = match compile(&parsed) {
                Ok(p) => p,
                Err(e) => return fail(false, "COMPILE_ERROR", e.message),
            };
            if !prog.linear_eligible {
                return fail(
                    false,
                    "NON_REGULAR",
                    prog.ineligible_reason.unwrap_or("non-regular pattern"),
                );
            }
            let t0 = Instant::now();
            let res = find_all(&prog, text, 500);
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            if verbose {
                eprintln!(
                    "PikeVM: {} states, {} steps, peak {} threads in {:.3} ms",
                    res.nfa_states, res.nfa_steps, res.max_active_threads, ms
                );
            }
            if quiet {
                for m in &res.matches {
                    println!("{}", &text[m.start..m.end]);
                }
            } else {
                println!(
                    "Matches: {} ({} NFA states, {} steps, {:.3} ms)",
                    res.matches.len(),
                    res.nfa_states,
                    res.nfa_steps,
                    ms
                );
                for (idx, m) in res.matches.iter().enumerate() {
                    println!("  [{}] {}..{}: {:?}", idx, m.start, m.end, &text[m.start..m.end]);
                    for (gi, &(s, e)) in m.groups.iter().enumerate().skip(1) {
                        if s >= 0 && e >= s {
                            println!("      group #{gi}: {}..{} {:?}", s, e, &text[s as usize..e as usize]);
                        }
                    }
                }
            }
            ExitCode::SUCCESS
        }
        "graph" => {
            let Some(pat) = positional.get(1) else {
                return fail(json_mode, "MISSING_ARG", "Missing required argument: pattern");
            };
            let out = analyze_json(pat, &flags_opt);
            println!("{out}");
            if out.contains("\"ok\":true") {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        "scan" => {
            if positional.len() < 2 {
                return fail(json_mode, "MISSING_ARG", "Missing required argument: path");
            }
            let roots: Vec<(String, PathBuf)> = positional[1..]
                .iter()
                .map(|arg| {
                    if let Some((label, p)) = arg.split_once('=') {
                        (String::from(label), PathBuf::from(p))
                    } else {
                        let pb = PathBuf::from(arg);
                        let label = pb
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or(arg)
                            .to_string();
                        (label, pb)
                    }
                })
                .collect();

            if verbose {
                eprintln!(
                    "Scanning {} root(s) with {} thread(s)...",
                    roots.len(),
                    threads_opt
                );
            }
            let res = scan_roots(&roots, threads_opt, min_sev);
            if json_mode {
                println!("{}", format_scan_json(&res));
            } else if quiet {
                for f in &res.findings {
                    println!(
                        "{} {} {}:{} /{}/{}",
                        f.severity.as_str(),
                        f.complexity,
                        f.file,
                        f.line,
                        f.pattern,
                        f.flags
                    );
                }
            } else {
                println!(
                    "Scanned {} files ({:.2} MiB) -> {} regexes in {:.1} ms ({} threads, {:.0} pat/s, {:.1} MB/s)",
                    res.total_files,
                    res.total_bytes as f64 / (1024.0 * 1024.0),
                    res.total_patterns,
                    res.elapsed_ms,
                    res.threads,
                    res.patterns_per_sec,
                    res.mb_per_sec
                );
                println!(
                    "Verdicts: {} SAFE | {} POLYNOMIAL | {} EXPONENTIAL | {} parse-skip",
                    res.safe_count, res.polynomial_count, res.exponential_count, res.parse_error_count
                );
                for f in res.findings.iter().take(25) {
                    println!(
                        "  [{} {}] {}:{} ({}) /{}/{}",
                        f.severity.as_str(),
                        f.complexity,
                        f.repo,
                        f.file,
                        f.line,
                        f.pattern,
                        f.flags
                    );
                }
            }
            ExitCode::SUCCESS
        }
        "bench" => {
            // 1. Linear-time Thompson-NFA stress bench on (a+)+b against 50,000 'a's + '!'
            let evil_pat = "(a+)+b";
            let parsed = parse_regex(evil_pat, Flags::default()).unwrap();
            let prog = compile(&parsed).unwrap();
            let payload_50k = format!("{}!", "a".repeat(50_000));
            let mut times_ms: Vec<f64> = Vec::with_capacity(iters);
            let mut last_steps = 0u64;
            let mut last_states = 0usize;
            for _ in 0..iters {
                let t0 = Instant::now();
                let s = stress_is_match(&prog, &payload_50k);
                times_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
                last_steps = s.nfa_steps;
                last_states = s.nfa_states;
            }
            times_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let med_50k_ms = times_ms[times_ms.len() / 2];

            // 2. Optional in-memory corpus scan bench (1-thread vs N-thread)
            let mut corpus_json = String::from("null");
            if positional.len() > 1 {
                let mut corpus = Vec::new();
                let mut total_bytes = 0u64;
                for arg in &positional[1..] {
                    let p = arg.split_once('=').map(|x| x.1).unwrap_or(arg);
                    for (fp, kind) in collect_source_files(&PathBuf::from(p)) {
                        if let Ok(raw) = std::fs::read(&fp) {
                            if !raw.contains(&0) {
                                if let Ok(txt) = String::from_utf8(raw) {
                                    total_bytes += txt.len() as u64;
                                    corpus.push((fp.display().to_string(), txt, kind));
                                }
                            }
                        }
                    }
                }
                let mut t1_list = Vec::with_capacity(iters);
                let mut tn_list = Vec::with_capacity(iters);
                let mut pats = 0usize;
                let mut exps = 0usize;
                let mut polys = 0usize;
                for _ in 0..iters {
                    let (p1, e1, po1, ms1) = bench_corpus_in_memory(&corpus, 1);
                    pats = p1;
                    exps = e1;
                    polys = po1;
                    t1_list.push(ms1);
                    let (_, _, _, msn) = bench_corpus_in_memory(&corpus, threads_opt);
                    tn_list.push(msn);
                }
                t1_list.sort_by(|a, b| a.partial_cmp(b).unwrap());
                tn_list.sort_by(|a, b| a.partial_cmp(b).unwrap());
                let med_1t = t1_list[t1_list.len() / 2];
                let med_nt = tn_list[tn_list.len() / 2];
                let mb = total_bytes as f64 / (1024.0 * 1024.0);
                corpus_json = format!(
                    "{{\"files\":{},\"bytes\":{},\"patterns\":{},\"exponential\":{},\"polynomial\":{},\"iters\":{},\"threads_n\":{},\"median_1t_ms\":{:.3},\"median_nt_ms\":{:.3},\"speedup\":{:.2},\"pat_per_sec_1t\":{:.1},\"pat_per_sec_nt\":{:.1},\"mb_per_sec_1t\":{:.2},\"mb_per_sec_nt\":{:.2}}}",
                    corpus.len(),
                    total_bytes,
                    pats,
                    exps,
                    polys,
                    iters,
                    threads_opt,
                    med_1t,
                    med_nt,
                    if med_nt > 0.0 { med_1t / med_nt } else { 0.0 },
                    if med_1t > 0.0 { pats as f64 / (med_1t / 1000.0) } else { 0.0 },
                    if med_nt > 0.0 { pats as f64 / (med_nt / 1000.0) } else { 0.0 },
                    if med_1t > 0.0 { mb / (med_1t / 1000.0) } else { 0.0 },
                    if med_nt > 0.0 { mb / (med_nt / 1000.0) } else { 0.0 },
                );
            }

            if json_mode {
                println!(
                    "{{\"ok\":true,\"stress_50k\":{{\"pattern\":\"(a+)+b\",\"input_chars\":50001,\"iters\":{},\"median_ms\":{:.3},\"nfa_states\":{},\"nfa_steps\":{},\"throughput_mb_s\":{:.2}}},\"corpus_bench\":{}}}",
                    iters,
                    med_50k_ms,
                    last_states,
                    last_steps,
                    if med_50k_ms > 0.0 {
                        (50001.0 / (1024.0 * 1024.0)) / (med_50k_ms / 1000.0)
                    } else {
                        0.0
                    },
                    corpus_json
                );
            } else {
                println!(
                    "Linear-time PikeVM stress `(a+)+b` on 50,001 chars: median {:.3} ms ({} states, {} steps)",
                    med_50k_ms, last_states, last_steps
                );
                if corpus_json != "null" {
                    println!("Corpus bench: {corpus_json}");
                }
            }
            ExitCode::SUCCESS
        }
        other => fail(
            json_mode,
            "UNKNOWN_COMMAND",
            &format!("Unknown command: {other}. Run `dee-regex --help`."),
        ),
    }
}

fn fail(json_mode: bool, code: &str, msg: &str) -> ExitCode {
    if json_mode {
        println!("{}", error_json(code, msg, 0));
    } else {
        eprintln!("error [{code}]: {msg}");
    }
    ExitCode::FAILURE
}

fn print_help() {
    print!(
        "dee-regex - Linear-time Thompson-NFA regex engine, static ReDoS auditor & SVG visualizer

USAGE:
  dee-regex <command> [args] [options]

COMMANDS:
  check <pattern>           Audit pattern for ReDoS complexity, witness & safe rewrite
  match <pattern> <text>    Run O(N*M) linear-time PikeVM match with capture groups
  graph <pattern>           Emit combined ReDoS + Railroad SVG + NFA graph JSON
  scan <path>...            Multi-threaded read-only ReDoS sweep across source repos
  bench [path...]           Benchmark 50k-char Thompson-NFA stress & corpus scan speed

OPTIONS:
  -f, --flags <f>           Regex flags (i, m, s, g)
  -t, --threads <n>         Worker threads for scan/bench (default: CPU cores)
      --min-severity <lvl>  Scan report threshold: safe | polynomial | exponential
      --stress <p> <n> <s>  Match stress payload: repeat <p> <n> times + suffix <s>
      --iters <n>           Benchmark iterations (default: 9)
  -j, --json                Output as JSON
  -q, --quiet               Suppress decorative output
  -v, --verbose             Debug output to stderr
  -h, --help                Show this help
  -V, --version             Show version

EXAMPLES:
  dee-regex check '(a+)+b' --json
  dee-regex match '(\\d{{4}})-(\\d{{2}})-(\\d{{2}})' 'shipped 2026-12-18' --json
  dee-regex match '(a+)+b' --stress a 50000 '!' --json
  dee-regex graph '^([a-z0-9]+[-._]?)+@[a-z0-9.-]+\\.[a-z]{{2,}}$' --json
  dee-regex scan ./src --threads 12 --min-severity polynomial --json
"
    );
}

fn format_scan_json(res: &ScanResult) -> String {
    let mut j = JsonBuf::with_capacity(4096);
    j.ch('{');
    j.key("ok");
    j.bool_val(true);
    j.ch(',');
    j.key("threads");
    j.usize_val(res.threads);
    j.ch(',');
    j.key("elapsed_ms");
    j.raw(&format!("{:.3}", res.elapsed_ms));
    j.ch(',');
    j.key("total_files");
    j.usize_val(res.total_files);
    j.ch(',');
    j.key("total_bytes");
    j.u64_val(res.total_bytes);
    j.ch(',');
    j.key("total_patterns");
    j.usize_val(res.total_patterns);
    j.ch(',');
    j.key("safe_count");
    j.usize_val(res.safe_count);
    j.ch(',');
    j.key("polynomial_count");
    j.usize_val(res.polynomial_count);
    j.ch(',');
    j.key("exponential_count");
    j.usize_val(res.exponential_count);
    j.ch(',');
    j.key("parse_error_count");
    j.usize_val(res.parse_error_count);
    j.ch(',');
    j.key("patterns_per_sec");
    j.raw(&format!("{:.1}", res.patterns_per_sec));
    j.ch(',');
    j.key("mb_per_sec");
    j.raw(&format!("{:.2}", res.mb_per_sec));
    j.ch(',');
    j.key("count");
    j.usize_val(res.findings.len());
    j.ch(',');
    j.key("repos");
    j.ch('[');
    for (i, r) in res.repos.iter().enumerate() {
        if i > 0 {
            j.ch(',');
        }
        j.ch('{');
        j.key("repo");
        j.str(&r.repo);
        j.ch(',');
        j.key("files_scanned");
        j.usize_val(r.files_scanned);
        j.ch(',');
        j.key("bytes_scanned");
        j.u64_val(r.bytes_scanned);
        j.ch(',');
        j.key("patterns_total");
        j.usize_val(r.patterns_total);
        j.ch(',');
        j.key("safe_count");
        j.usize_val(r.safe_count);
        j.ch(',');
        j.key("polynomial_count");
        j.usize_val(r.polynomial_count);
        j.ch(',');
        j.key("exponential_count");
        j.usize_val(r.exponential_count);
        j.ch(',');
        j.key("parse_error_count");
        j.usize_val(r.parse_error_count);
        j.ch('}');
    }
    j.ch(']');
    j.ch(',');
    j.key("items");
    j.ch('[');
    for (i, f) in res.findings.iter().enumerate() {
        if i > 0 {
            j.ch(',');
        }
        j.ch('{');
        j.key("repo");
        j.str(&f.repo);
        j.ch(',');
        j.key("file");
        j.str(&f.file);
        j.ch(',');
        j.key("line");
        j.usize_val(f.line);
        j.ch(',');
        j.key("col");
        j.usize_val(f.col);
        j.ch(',');
        j.key("source_kind");
        j.str(f.source_kind);
        j.ch(',');
        j.key("pattern");
        j.str(&f.pattern);
        j.ch(',');
        j.key("flags");
        j.str(&f.flags);
        j.ch(',');
        j.key("severity");
        j.str(f.severity.as_str());
        j.ch(',');
        j.key("complexity");
        j.str(&f.complexity);
        j.ch(',');
        j.key("rule");
        j.str(&f.rule);
        j.ch(',');
        j.key("subpattern");
        j.str(&f.subpattern);
        j.ch(',');
        j.key("explanation");
        j.str(&f.explanation);
        j.ch(',');
        j.key("witness_pump");
        j.str(&f.witness_pump);
        j.ch(',');
        j.key("witness_suffix");
        j.str(&f.witness_suffix);
        j.ch(',');
        j.key("safe_rewrite");
        j.str(&f.safe_rewrite);
        j.ch(',');
        j.key("rewrite_pattern");
        j.str(&f.rewrite_pattern);
        j.ch(',');
        j.key("nfa_eda_confirmed");
        j.bool_val(f.nfa_eda_confirmed);
        j.ch('}');
    }
    j.ch(']');
    j.ch('}');
    j.into_string()
}
