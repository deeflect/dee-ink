#![forbid(unsafe_code)]

use std::collections::hash_map::RandomState;
use std::env;
use std::fs::{self, File, OpenOptions};
use std::hash::{BuildHasher, Hasher};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use dee_faststart::json::{
    error_json, faststart_error_json, push_bool, push_json_str, push_scaled_100, push_u64,
    report_to_json,
};
use dee_faststart::{
    check_bytes, check_file, relocate_bytes, relocate_file, relocate_file_exclusive,
    relocate_to_file, verify_files, RelocateReport, RelocateStatus, VerifyReport,
};

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn print_help() {
    println!(
        r##"dee-faststart (faststart-rs) - Zero-crate pure-Rust MP4/MOV faststart relocator

USAGE:
  dee-faststart <command> [args...] [options]

COMMANDS:
  check <file|->            Inspect ISO-BMFF layout and check whether moov precedes mdat
  fix <input> [output]      Move moov before mdat, patch stco/co64 offsets, verify mdat SHA-256
  verify <orig> <fixed>     Verify bit-exact mdat SHA-256 parity and faststart layout
  bench <file...>           Benchmark native streaming and in-memory relocation throughput

OPTIONS:
  -j, --json                Output structured JSON envelope
  -q, --quiet               Suppress decorative headers and tips
  -v, --verbose             Print timing and diagnostic details to stderr
  --dry-run                 Plan relocation and check stco/co64 overflow without writing output
  --in-place                Atomically replace <input> after SHA-256 verification (requires no [output])
  --force                   Overwrite an existing [output] file
  --strict                  Exit 2 from `check` when moov sits after mdat (needs faststart)
  --hash                    Compute mdat SHA-256 during `check` (reads full mdat payload)
  --iters <N>               Warm benchmark iterations for `bench` (default: 5)
  -h, --help                Show this help
  -V, --version             Show version

EXAMPLES:
  dee-faststart check hero.mp4 --json
  dee-faststart check hero.mp4 --strict
  dee-faststart fix tail-moov.mp4 fixed-faststart.mp4 --json
  dee-faststart fix tail-moov.mp4 --dry-run --json
  dee-faststart verify tail-moov.mp4 fixed-faststart.mp4 --json
  dee-faststart bench clip-a.mp4 clip-b.mp4 --iters 5 --json"##
    );
}

fn fail(as_json: bool, code: &str, msg: &str) -> ! {
    if as_json {
        println!("{}", error_json(code, msg));
    } else {
        eprintln!("error [{code}]: {msg}");
    }
    process::exit(1);
}

fn format_bytes(n: u64) -> String {
    if n >= 1024 * 1024 * 1024 {
        let v = (n as u128 * 100) / (1024 * 1024 * 1024);
        format!("{}.{:02} GiB", v / 100, v % 100)
    } else if n >= 1024 * 1024 {
        let v = (n as u128 * 100) / (1024 * 1024);
        format!("{}.{:02} MiB", v / 100, v % 100)
    } else if n >= 1024 {
        let v = (n as u128 * 100) / 1024;
        format!("{}.{:02} KiB", v / 100, v % 100)
    } else {
        format!("{n} B")
    }
}

fn print_report_human(rep: &RelocateReport, quiet: bool, action: &str) {
    if quiet {
        println!(
            "{} faststart_before={} faststart_after={} offset_delta={} stco={} co64={} mdat_verified={}",
            rep.status.as_str(),
            rep.faststart_before,
            rep.faststart_after,
            rep.offset_delta,
            rep.stco_entries_patched,
            rep.co64_entries_patched,
            rep.mdat_verified
        );
        return;
    }

    println!("dee-faststart {VERSION} ({action})");
    println!("  status:            {}", rep.status.as_str());
    println!(
        "  faststart:         {} -> {}",
        rep.faststart_before, rep.faststart_after
    );
    println!(
        "  size:              {} ({} B)",
        format_bytes(rep.input_bytes),
        rep.input_bytes
    );
    println!(
        "  moov:              offset {} -> {} ({})",
        rep.moov_old_offset,
        rep.moov_new_offset,
        format_bytes(rep.moov_bytes)
    );
    println!(
        "  mdat:              offset {} -> {} ({} payload, {} box(es))",
        rep.mdat_old_offset,
        rep.mdat_new_offset,
        format_bytes(rep.mdat_payload_bytes),
        rep.mdat_count
    );
    println!(
        "  offsets patched:   tracks={} stco={}/{} co64={}/{} delta=+{} B",
        rep.tracks_found,
        rep.stco_atoms_patched,
        rep.stco_entries_patched,
        rep.co64_atoms_patched,
        rep.co64_entries_patched,
        rep.offset_delta
    );
    if rep.seek_overhead_saved_bytes > 0 {
        println!(
            "  seek saved:        {} ({} B)",
            format_bytes(rep.seek_overhead_saved_bytes),
            rep.seek_overhead_saved_bytes
        );
    }
    if !rep.mdat_sha256_before.is_empty() {
        println!("  mdat sha256 in:    {}", rep.mdat_sha256_before);
    }
    if !rep.mdat_sha256_after.is_empty() {
        println!("  mdat sha256 out:   {}", rep.mdat_sha256_after);
        println!("  mdat verified:     {}", rep.mdat_verified);
    }
    println!("  note:              {}", rep.note);
}

fn verify_report_json(v: &VerifyReport) -> String {
    let mut out = String::with_capacity(384);
    out.push_str("{\"ok\":true,\"item\":{");
    out.push_str("\"mdat_verified\":");
    push_bool(&mut out, v.mdat_verified);
    out.push_str(",\"original_bytes\":");
    push_u64(&mut out, v.original_bytes);
    out.push_str(",\"fixed_bytes\":");
    push_u64(&mut out, v.fixed_bytes);
    out.push_str(",\"original_faststart\":");
    push_bool(&mut out, v.original_faststart);
    out.push_str(",\"fixed_faststart\":");
    push_bool(&mut out, v.fixed_faststart);
    out.push_str(",\"mdat_payload_bytes_before\":");
    push_u64(&mut out, v.mdat_payload_bytes_before);
    out.push_str(",\"mdat_payload_bytes_after\":");
    push_u64(&mut out, v.mdat_payload_bytes_after);
    out.push_str(",\"mdat_sha256_before\":");
    push_json_str(&mut out, &v.mdat_sha256_before);
    out.push_str(",\"mdat_sha256_after\":");
    push_json_str(&mut out, &v.mdat_sha256_after);
    out.push_str("}}");
    out
}

fn same_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

const MAX_TMP_ATTEMPTS: u32 = 64;
static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn next_tmp_nonce(attempt: u32) -> u64 {
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut h = RandomState::new().build_hasher();
    h.write_u32(process::id());
    h.write_u64(seq);
    h.write_u64(nanos);
    h.write_u32(attempt);
    h.finish()
}

/// Atomically creates a brand-new temp file via `OpenOptions::create_new(true)` (`O_EXCL`),
/// retrying on `AlreadyExists` so pre-existing files and symlinks are never clobbered or followed.
fn create_unique_tmp_with<F: FnMut(u32) -> PathBuf>(mut make_path: F) -> io::Result<(PathBuf, File)> {
    for attempt in 0..MAX_TMP_ATTEMPTS {
        let candidate = make_path(attempt);
        match OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "Exhausted retries creating unique temporary file",
    ))
}

fn create_unique_tmp_in(dir: &Path, prefix: &str, suffix: &str) -> io::Result<(PathBuf, File)> {
    let pid = process::id();
    create_unique_tmp_with(|attempt| {
        let nonce = next_tmp_nonce(attempt);
        dir.join(format!("{prefix}.{pid}.{nonce:016x}.{attempt}{suffix}"))
    })
}

fn create_sibling_tmp(target: &Path) -> io::Result<(PathBuf, File)> {
    let parent = match target.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let stem = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("output");
    create_unique_tmp_in(parent, &format!(".{stem}.faststart"), ".tmp")
}

struct TempFileGuard {
    path: Option<PathBuf>,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn path(&self) -> &Path {
        self.path.as_deref().unwrap_or_else(|| Path::new(""))
    }

    fn disarm(&mut self) {
        self.path = None;
    }

    fn remove_now(&mut self) {
        if let Some(p) = self.path.take() {
            let _ = fs::remove_file(p);
        }
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        self.remove_now();
    }
}

fn cmd_check(
    args: &[String],
    as_json: bool,
    quiet: bool,
    verbose: bool,
    strict: bool,
    hash_mdat: bool,
) {
    if args.is_empty() {
        fail(as_json, "MISSING_ARGUMENT", "Missing required argument: <file|->");
    }
    let target = &args[0];
    let t0 = Instant::now();
    let res = if target == "-" {
        let mut buf = Vec::new();
        if let Err(e) = io::stdin().read_to_end(&mut buf) {
            fail(as_json, "STDIN_READ_FAILED", &format!("Failed reading stdin: {e}"));
        }
        check_bytes(&buf)
    } else {
        check_file(Path::new(target), hash_mdat)
    };

    let rep = match res {
        Ok(r) => r,
        Err(err) => {
            if as_json {
                println!("{}", faststart_error_json(&err));
            } else {
                eprintln!("error [{}]: {}", err.code, err.message);
            }
            process::exit(1);
        }
    };

    if verbose {
        eprintln!(
            "[verbose] check {} finished in {:.3} ms (status={})",
            target,
            t0.elapsed().as_secs_f64() * 1000.0,
            rep.status.as_str()
        );
    }

    if as_json {
        println!("{}", report_to_json(&rep));
    } else {
        print_report_human(&rep, quiet, "check");
    }

    if strict && rep.status == RelocateStatus::Relocated {
        process::exit(2);
    }
}

fn cmd_fix(
    args: &[String],
    as_json: bool,
    quiet: bool,
    verbose: bool,
    dry_run: bool,
    in_place: bool,
    force: bool,
) {
    if args.is_empty() {
        fail(as_json, "MISSING_ARGUMENT", "Missing required argument: <input>");
    }
    let in_path = Path::new(&args[0]);
    if !in_path.exists() {
        fail(
            as_json,
            "NOT_FOUND",
            &format!("Input file not found: {}", in_path.display()),
        );
    }

    let t0 = Instant::now();

    if dry_run {
        let rep = match check_file(in_path, false) {
            Ok(r) => r,
            Err(err) => {
                if as_json {
                    println!("{}", faststart_error_json(&err));
                } else {
                    eprintln!("error [{}]: {}", err.code, err.message);
                }
                process::exit(1);
            }
        };
        if verbose {
            eprintln!(
                "[verbose] fix --dry-run {} finished in {:.3} ms",
                in_path.display(),
                t0.elapsed().as_secs_f64() * 1000.0
            );
        }
        if as_json {
            println!("{}", report_to_json(&rep));
        } else {
            print_report_human(&rep, quiet, "fix --dry-run");
        }
        return;
    }

    if in_place {
        if args.len() > 1 {
            fail(
                as_json,
                "INVALID_ARGS",
                "Cannot supply an [output] path together with --in-place",
            );
        }
        // Fast O(1) pre-check: avoid touching disk for already-faststart or fragmented containers.
        let pre = match check_file(in_path, false) {
            Ok(r) => r,
            Err(err) => {
                if as_json {
                    println!("{}", faststart_error_json(&err));
                } else {
                    eprintln!("error [{}]: {}", err.code, err.message);
                }
                process::exit(1);
            }
        };
        if pre.status != RelocateStatus::Relocated {
            if as_json {
                println!("{}", report_to_json(&pre));
            } else {
                print_report_human(&pre, quiet, "fix --in-place (no-op)");
            }
            return;
        }

        let (tmp_path, tmp_file) = match create_sibling_tmp(in_path) {
            Ok(pair) => pair,
            Err(e) => fail(
                as_json,
                "IO_CREATE_FAILED",
                &format!("Failed creating temporary file: {e}"),
            ),
        };
        let mut tmp_guard = TempFileGuard::new(tmp_path);

        let rep = match relocate_to_file(in_path, tmp_file) {
            Ok(r) => r,
            Err(err) => {
                tmp_guard.remove_now();
                if as_json {
                    println!("{}", faststart_error_json(&err));
                } else {
                    eprintln!("error [{}]: {}", err.code, err.message);
                }
                process::exit(1);
            }
        };

        if let Ok(meta) = fs::metadata(in_path) {
            let _ = fs::set_permissions(tmp_guard.path(), meta.permissions());
        }
        if let Err(e) = fs::rename(tmp_guard.path(), in_path) {
            tmp_guard.remove_now();
            fail(
                as_json,
                "IO_RENAME_FAILED",
                &format!("Atomic rename failed: {e}"),
            );
        }
        tmp_guard.disarm();

        if verbose {
            eprintln!(
                "[verbose] fix --in-place {} finished in {:.3} ms",
                in_path.display(),
                t0.elapsed().as_secs_f64() * 1000.0
            );
        }
        if as_json {
            println!("{}", report_to_json(&rep));
        } else {
            print_report_human(&rep, quiet, "fix --in-place");
        }
        return;
    }

    if args.len() < 2 {
        fail(
            as_json,
            "MISSING_ARGUMENT",
            "Missing required argument: <output> (or pass --dry-run / --in-place)",
        );
    }
    let out_path = Path::new(&args[1]);
    if same_path(in_path, out_path) {
        fail(
            as_json,
            "SAME_PATH",
            "Output resolves to input path; pass --in-place for atomic replacement",
        );
    }
    if !force && out_path.symlink_metadata().is_ok() {
        fail(
            as_json,
            "OUTPUT_EXISTS",
            &format!(
                "Output file already exists (pass --force to overwrite): {}",
                out_path.display()
            ),
        );
    }

    let rep = match if force {
        relocate_file(in_path, out_path)
    } else {
        relocate_file_exclusive(in_path, out_path)
    } {
        Ok(r) => r,
        Err(err) => {
            if as_json {
                println!("{}", faststart_error_json(&err));
            } else {
                eprintln!("error [{}]: {}", err.code, err.message);
            }
            process::exit(1);
        }
    };

    if verbose {
        let secs = t0.elapsed().as_secs_f64();
        let mb_s = if secs > 0.0 {
            (rep.output_bytes as f64 / (1024.0 * 1024.0)) / secs
        } else {
            0.0
        };
        eprintln!(
            "[verbose] fix {} -> {} in {:.3} ms ({:.1} MiB/s)",
            in_path.display(),
            out_path.display(),
            secs * 1000.0,
            mb_s
        );
    }

    if as_json {
        println!("{}", report_to_json(&rep));
    } else {
        print_report_human(&rep, quiet, "fix");
    }
}

fn cmd_verify(args: &[String], as_json: bool, quiet: bool, verbose: bool) {
    if args.len() < 2 {
        fail(
            as_json,
            "MISSING_ARGUMENT",
            "Missing required arguments: <original> <fixed>",
        );
    }
    let t0 = Instant::now();
    let v = match verify_files(Path::new(&args[0]), Path::new(&args[1])) {
        Ok(r) => r,
        Err(err) => {
            if as_json {
                println!("{}", faststart_error_json(&err));
            } else {
                eprintln!("error [{}]: {}", err.code, err.message);
            }
            process::exit(1);
        }
    };

    if verbose {
        eprintln!(
            "[verbose] verify finished in {:.3} ms (mdat_verified={})",
            t0.elapsed().as_secs_f64() * 1000.0,
            v.mdat_verified
        );
    }

    if as_json {
        println!("{}", verify_report_json(&v));
    } else if quiet {
        println!(
            "mdat_verified={} faststart={}->{}",
            v.mdat_verified, v.original_faststart, v.fixed_faststart
        );
    } else {
        println!("dee-faststart {VERSION} (verify)");
        println!("  mdat verified:     {}", v.mdat_verified);
        println!(
            "  faststart:         {} -> {}",
            v.original_faststart, v.fixed_faststart
        );
        println!(
            "  file bytes:        {} -> {}",
            v.original_bytes, v.fixed_bytes
        );
        println!("  mdat sha256 in:    {}", v.mdat_sha256_before);
        println!("  mdat sha256 out:   {}", v.mdat_sha256_after);
    }

    if !v.mdat_verified || !v.fixed_faststart {
        process::exit(2);
    }
}

fn median_us(samples: &mut [u64]) -> u64 {
    samples.sort_unstable();
    let n = samples.len();
    if n == 0 {
        return 0;
    }
    samples[n / 2]
}

fn cmd_bench(args: &[String], as_json: bool, quiet: bool, iters: usize) {
    if args.is_empty() {
        fail(as_json, "MISSING_ARGUMENT", "Missing required argument: <file...>");
    }
    let iters = iters.max(1);
    let mut loaded: Vec<(String, PathBuf, Vec<u8>)> = Vec::new();
    let mut total_bytes = 0u64;
    for a in args {
        let p = PathBuf::from(a);
        let data = match fs::read(&p) {
            Ok(d) => d,
            Err(e) => fail(as_json, "IO_READ_FAILED", &format!("Failed reading {a}: {e}")),
        };
        total_bytes = total_bytes.saturating_add(data.len() as u64);
        loaded.push((a.clone(), p, data));
    }

    // Warmup + timed in-memory SliceSource relocation
    for (_, _, data) in &loaded {
        if let Err(err) = relocate_bytes(data) {
            fail(as_json, err.code, &err.message);
        }
    }
    let mut mem_samples = Vec::with_capacity(iters);
    for _ in 0..iters {
        let t0 = Instant::now();
        for (_, _, data) in &loaded {
            let _ = relocate_bytes(data).unwrap_or_else(|e| fail(as_json, e.code, &e.message));
        }
        mem_samples.push(t0.elapsed().as_micros() as u64);
    }
    let mem_med_us = median_us(&mut mem_samples).max(1);
    let mem_mb_s_x100 =
        ((total_bytes as u128 * 1_000_000 * 100) / (1024 * 1024 * mem_med_us as u128)) as u64;
    let mem_ms_x100 = (mem_med_us * 100) / 1000;

    // Streaming file-to-file relocation into an exclusively created temp file (strictly read-only on inputs)
    let (tmp_out, tmp_file) = match create_unique_tmp_in(&env::temp_dir(), "dee-faststart-bench", ".mp4") {
        Ok(pair) => pair,
        Err(e) => fail(
            as_json,
            "IO_CREATE_FAILED",
            &format!("Failed creating benchmark temporary file: {e}"),
        ),
    };
    let mut tmp_guard = TempFileGuard::new(tmp_out);
    let mut stream_samples = Vec::with_capacity(iters);
    for _ in 0..iters {
        let t0 = Instant::now();
        for (_, path, _) in &loaded {
            let out_handle = match tmp_file.try_clone() {
                Ok(f) => f,
                Err(e) => {
                    drop(tmp_file);
                    tmp_guard.remove_now();
                    fail(
                        as_json,
                        "IO_CREATE_FAILED",
                        &format!("Failed cloning benchmark temp handle: {e}"),
                    );
                }
            };
            if let Err(err) = relocate_to_file(path, out_handle) {
                drop(tmp_file);
                tmp_guard.remove_now();
                fail(as_json, err.code, &err.message);
            }
        }
        stream_samples.push(t0.elapsed().as_micros() as u64);
    }
    drop(tmp_file);
    tmp_guard.remove_now();

    let stream_med_us = median_us(&mut stream_samples).max(1);
    let stream_mb_s_x100 =
        ((total_bytes as u128 * 1_000_000 * 100) / (1024 * 1024 * stream_med_us as u128)) as u64;
    let stream_ms_x100 = (stream_med_us * 100) / 1000;

    if as_json {
        let mut out = String::with_capacity(256);
        out.push_str("{\"ok\":true,\"item\":{");
        out.push_str("\"files\":");
        push_u64(&mut out, loaded.len() as u64);
        out.push_str(",\"total_bytes\":");
        push_u64(&mut out, total_bytes);
        out.push_str(",\"iters\":");
        push_u64(&mut out, iters as u64);
        out.push_str(",\"in_memory_median_ms\":");
        push_scaled_100(&mut out, mem_ms_x100);
        out.push_str(",\"in_memory_mib_s\":");
        push_scaled_100(&mut out, mem_mb_s_x100);
        out.push_str(",\"streaming_median_ms\":");
        push_scaled_100(&mut out, stream_ms_x100);
        out.push_str(",\"streaming_mib_s\":");
        push_scaled_100(&mut out, stream_mb_s_x100);
        out.push_str("}}");
        println!("{out}");
    } else if quiet {
        println!(
            "files={} bytes={} in_memory={}.{:02}ms({}.{:02}MiB/s) streaming={}.{:02}ms({}.{:02}MiB/s)",
            loaded.len(),
            total_bytes,
            mem_ms_x100 / 100,
            mem_ms_x100 % 100,
            mem_mb_s_x100 / 100,
            mem_mb_s_x100 % 100,
            stream_ms_x100 / 100,
            stream_ms_x100 % 100,
            stream_mb_s_x100 / 100,
            stream_mb_s_x100 % 100,
        );
    } else {
        println!("dee-faststart {VERSION} (bench, {iters} warm iters)");
        println!(
            "  corpus:      {} file(s), {}",
            loaded.len(),
            format_bytes(total_bytes)
        );
        println!(
            "  in-memory:   {}.{:02} ms median ({}.{:02} MiB/s)",
            mem_ms_x100 / 100,
            mem_ms_x100 % 100,
            mem_mb_s_x100 / 100,
            mem_mb_s_x100 % 100
        );
        println!(
            "  streaming:   {}.{:02} ms median ({}.{:02} MiB/s, includes readback SHA-256)",
            stream_ms_x100 / 100,
            stream_ms_x100 % 100,
            stream_mb_s_x100 / 100,
            stream_mb_s_x100 % 100
        );
    }
}

fn main() {
    let raw_args: Vec<String> = env::args().skip(1).collect();
    if raw_args.is_empty() {
        print_help();
        process::exit(0);
    }

    let mut as_json = false;
    let mut quiet = false;
    let mut verbose = false;
    let mut dry_run = false;
    let mut in_place = false;
    let mut force = false;
    let mut strict = false;
    let mut hash_mdat = false;
    let mut iters: usize = 5;
    let mut pos: Vec<String> = Vec::new();

    let mut i = 0;
    while i < raw_args.len() {
        let a = &raw_args[i];
        match a.as_str() {
            "-h" | "--help" => {
                print_help();
                process::exit(0);
            }
            "-V" | "--version" => {
                println!("dee-faststart {VERSION}");
                process::exit(0);
            }
            "-j" | "--json" => as_json = true,
            "-q" | "--quiet" => quiet = true,
            "-v" | "--verbose" => verbose = true,
            "--dry-run" => dry_run = true,
            "--in-place" => in_place = true,
            "--force" => force = true,
            "--strict" => strict = true,
            "--hash" => hash_mdat = true,
            "--iters" => {
                i += 1;
                let Some(val) = raw_args.get(i) else {
                    fail(as_json, "MISSING_VALUE", "--iters requires a positive integer");
                };
                match val.parse::<usize>() {
                    Ok(n) if n > 0 => iters = n,
                    _ => fail(as_json, "INVALID_VALUE", "--iters must be a positive integer"),
                }
            }
            other if other.starts_with('-') && other != "-" => {
                fail(
                    as_json,
                    "UNKNOWN_FLAG",
                    &format!("Unknown option: {other}"),
                );
            }
            _ => pos.push(a.clone()),
        }
        i += 1;
    }

    if pos.is_empty() {
        print_help();
        process::exit(0);
    }

    let cmd = pos[0].as_str();
    let rest = &pos[1..];
    match cmd {
        "check" => cmd_check(rest, as_json, quiet, verbose, strict, hash_mdat),
        "fix" => cmd_fix(rest, as_json, quiet, verbose, dry_run, in_place, force),
        "verify" => cmd_verify(rest, as_json, quiet, verbose),
        "bench" => cmd_bench(rest, as_json, quiet, iters),
        other => fail(
            as_json,
            "UNKNOWN_COMMAND",
            &format!("Unknown command: {other} (expected: check, fix, verify, bench)"),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn create_unique_tmp_skips_preexisting_files_and_symlinks() {
        let dir = env::temp_dir().join(format!(
            "dee-faststart-tmp-safety-{}-{}",
            process::id(),
            next_tmp_nonce(0)
        ));
        fs::create_dir_all(&dir).expect("mkdir");

        let victim = dir.join("victim.txt");
        fs::write(&victim, b"DO_NOT_CLOBBER").expect("write victim");

        let pre_file = dir.join("cand-0.tmp");
        fs::write(&pre_file, b"EXISTING_TMP").expect("write pre_file");

        let link_to_victim = dir.join("cand-1.tmp");
        let dangling_link = dir.join("cand-2.tmp");
        let dangling_target = dir.join("should-not-be-created.txt");
        let free_slot = dir.join("cand-3.tmp");

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&victim, &link_to_victim).expect("symlink victim");
            std::os::unix::fs::symlink(&dangling_target, &dangling_link).expect("symlink dangling");
        }
        #[cfg(not(unix))]
        {
            fs::write(&link_to_victim, b"OCCUPIED_1").expect("write occupied 1");
            fs::write(&dangling_link, b"OCCUPIED_2").expect("write occupied 2");
        }

        let candidates = [
            pre_file.clone(),
            link_to_victim.clone(),
            dangling_link.clone(),
            free_slot.clone(),
        ];

        let (chosen, mut f) = create_unique_tmp_with(|attempt| candidates[attempt as usize].clone())
            .expect("must retry past collisions and symlinks");
        assert_eq!(chosen, free_slot);
        f.write_all(b"NEW_DATA").expect("write new tmp");
        drop(f);

        assert_eq!(fs::read(&pre_file).unwrap(), b"EXISTING_TMP");
        assert_eq!(fs::read(&victim).unwrap(), b"DO_NOT_CLOBBER");
        assert!(!dangling_target.exists(), "dangling symlink target must never be created");
        assert_eq!(fs::read(&free_slot).unwrap(), b"NEW_DATA");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn create_sibling_tmp_is_unique_and_avoids_predictable_pid_path() {
        let dir = env::temp_dir().join(format!(
            "dee-faststart-sibling-{}-{}",
            process::id(),
            next_tmp_nonce(1)
        ));
        fs::create_dir_all(&dir).expect("mkdir");
        let target = dir.join("clip.mp4");
        let predictable = dir.join(format!(".clip.mp4.faststart.{}.tmp", process::id()));
        fs::write(&predictable, b"SENTINEL").expect("write predictable");

        let (p1, f1) = create_sibling_tmp(&target).expect("first sibling tmp");
        let (p2, f2) = create_sibling_tmp(&target).expect("second sibling tmp");
        drop(f1);
        drop(f2);

        assert_ne!(p1, predictable);
        assert_ne!(p2, predictable);
        assert_ne!(p1, p2);
        assert_eq!(fs::read(&predictable).unwrap(), b"SENTINEL");

        let _ = fs::remove_dir_all(&dir);
    }
}
