//! `dee-pkg` native CLI: single-file audit, CycloneDX 1.5 SBOM export, multi-threaded
//! portfolio lockfile sweep, and 1T/12T throughput benchmark.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process;
use std::time::Instant;

use dee_pkg::parser::parse_lockfile;
use dee_pkg::rules::{format_audit_json, format_error_json, AuditReport, Severity};
use dee_pkg::sbom::format_cyclonedx_json;
use dee_pkg::util::JsonWriter;
use dee_pkg::{analyze_bytes, VERSION};

const SKIP_DIRS: &[&str] = &[
    "node_modules",
    ".git",
    "target",
    ".venv",
    "venv",
    "__pycache__",
    ".next",
    ".nuxt",
    ".svelte-kit",
    ".wrangler",
    ".cache",
    "dist",
    "build",
    "out",
    ".turbo",
    ".parcel-cache",
    "vendor",
    "Pods",
    ".repos",
    ".claude",
    ".bench",
    ".opencode",
    ".local",
    ".worktrees",
    "worktrees",
    "_archive",
    "archive",
    // Safety guard: never sweep WIP slot games or archived repos
    "alley-heist",
    "breadwinner",
    "santas-out",
    "mayo-starter",
    "dud-slot-starter",
];

fn usage() {
    eprintln!(
        "dee-pkg v{VERSION} — Zero-crate multi-ecosystem lockfile SBOM & supply-chain X-Ray\n\
         \n\
         USAGE:\n\
         \tdee-pkg audit <file|-> [--json]\n\
         \tdee-pkg sbom <file|->\n\
         \tdee-pkg sweep <path>... [--threads N] [--include-requirements] [--json]\n\
         \tdee-pkg bench <path>... [--threads 1,12] [--iters 20] [--include-requirements] [--json]"
    );
}

const MAX_INPUT_BYTES: u64 = 64 * 1024 * 1024; // 64 MiB safety cap

fn read_bounded<R: Read>(reader: R, max_bytes: u64) -> io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    reader.take(max_bytes + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("input exceeds maximum size of {max_bytes} bytes"),
        ));
    }
    Ok(buf)
}

fn read_input(path: &str) -> io::Result<(Vec<u8>, String)> {
    if path == "-" {
        let buf = read_bounded(io::stdin().lock(), MAX_INPUT_BYTES)?;
        Ok((buf, String::new()))
    } else {
        let file = fs::File::open(path)?;
        if let Ok(meta) = file.metadata() {
            if meta.len() > MAX_INPUT_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("input exceeds maximum size of {MAX_INPUT_BYTES} bytes"),
                ));
            }
        }
        let buf = read_bounded(file, MAX_INPUT_BYTES)?;
        Ok((buf, String::from(path)))
    }
}

fn parse_thread_count(raw: &str) -> Result<usize, String> {
    let trimmed = raw.trim();
    match trimmed.parse::<usize>() {
        Ok(n) if n >= 1 => Ok(n),
        _ => Err(format!(
            "invalid --threads value '{raw}' (expected positive integer >= 1)"
        )),
    }
}

fn parse_thread_list(raw: &str) -> Result<Vec<usize>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(String::from(
            "invalid --threads value '' (expected comma-separated positive integers)",
        ));
    }
    let mut out = Vec::new();
    for part in trimmed.split(',') {
        out.push(parse_thread_count(part)?);
    }
    Ok(out)
}

fn is_lockfile_name(name: &str, include_req: bool) -> bool {
    matches!(
        name,
        "package-lock.json"
            | "pnpm-lock.yaml"
            | "pnpm-lock.yml"
            | "Cargo.lock"
            | "bun.lock"
            | "uv.lock"
    ) || (include_req && name == "requirements.txt")
}

fn collect_lockfiles(
    roots: &[(String, PathBuf)],
    include_req: bool,
) -> Vec<(String, PathBuf, PathBuf)> {
    let mut seen_real: BTreeSet<PathBuf> = BTreeSet::new();
    let mut out: Vec<(String, PathBuf, PathBuf)> = Vec::new();

    for (label, root) in roots {
        if root.is_file() {
            if let Ok(rp) = fs::canonicalize(root) {
                if seen_real.insert(rp.clone()) {
                    out.push((label.clone(), root.clone(), rp));
                }
            }
            continue;
        }
        let real_root = match fs::canonicalize(root) {
            Ok(r) => r,
            Err(_) => continue,
        };
        let mut stack: Vec<PathBuf> = vec![real_root.clone()];
        while let Some(dir) = stack.pop() {
            let entries = match fs::read_dir(&dir) {
                Ok(e) => e,
                Err(_) => continue,
            };
            for ent in entries.flatten() {
                let p = ent.path();
                let name = match ent.file_name().into_string() {
                    Ok(s) => s,
                    Err(_) => continue,
                };
                let ft = match ent.file_type() {
                    Ok(t) => t,
                    Err(_) => continue,
                };
                if ft.is_dir() {
                    if SKIP_DIRS.contains(&name.as_str())
                        || name.ends_with(".app")
                        || name.starts_with(".git")
                    {
                        continue;
                    }
                    stack.push(p);
                } else if ft.is_file() && is_lockfile_name(&name, include_req) {
                    if let Ok(rp) = fs::canonicalize(&p) {
                        if seen_real.insert(rp.clone()) {
                            let rel = p.strip_prefix(&real_root).unwrap_or(&p).to_path_buf();
                            out.push((label.clone(), rel, rp));
                        }
                    }
                }
            }
        }
    }

    out.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    out
}

fn parse_labeled_roots(args: &[String]) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    for a in args {
        if let Some((label, path)) = a.split_once('=') {
            out.push((String::from(label), PathBuf::from(path)));
        } else {
            let p = PathBuf::from(a);
            let label = p
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(a)
                .to_string();
            out.push((label, p));
        }
    }
    out
}

struct FileAudit {
    repo: String,
    rel_path: String,
    bytes: usize,
    parse_us: u64,
    report: Result<AuditReport, String>,
}

fn run_parallel_sweep(
    files: &[(String, PathBuf, PathBuf)],
    threads: usize,
) -> Vec<FileAudit> {
    let n = files.len();
    if n == 0 {
        return Vec::new();
    }
    let t = threads.max(1).min(n);
    if t == 1 {
        return files.iter().map(audit_one).collect();
    }

    let chunk_size = n.div_ceil(t);
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for chunk in files.chunks(chunk_size) {
            handles.push(scope.spawn(move || {
                chunk.iter().map(audit_one).collect::<Vec<FileAudit>>()
            }));
        }
        let mut all = Vec::with_capacity(n);
        for h in handles {
            all.extend(h.join().expect("sweep worker panicked"));
        }
        all
    })
}

fn audit_one(item: &(String, PathBuf, PathBuf)) -> FileAudit {
    let (repo, rel, real) = item;
    let rel_str = rel.to_string_lossy().into_owned();
    let t0 = Instant::now();
    let data = match fs::read(real) {
        Ok(b) => b,
        Err(e) => {
            return FileAudit {
                repo: repo.clone(),
                rel_path: rel_str,
                bytes: 0,
                parse_us: t0.elapsed().as_micros() as u64,
                report: Err(format!("read error: {e}")),
            }
        }
    };
    let len = data.len();
    let res = analyze_bytes(&data, &rel_str)
        .map(|(_, r)| r)
        .map_err(|e| String::from(e.message));
    FileAudit {
        repo: repo.clone(),
        rel_path: rel_str,
        bytes: len,
        parse_us: t0.elapsed().as_micros() as u64,
        report: res,
    }
}

fn print_human_audit(path: &str, r: &AuditReport) {
    println!(
        "dee-pkg v{VERSION} | {} | {} | Grade {} ({}/100)",
        path, r.format, r.grade, r.score
    );
    println!(
        "  Packages: {} total ({} unique, {} prod, {} dev) | Direct: {} prod + {} dev | Amplification: {:.2}x",
        r.total_packages,
        r.unique_packages,
        r.prod_packages,
        r.dev_packages,
        r.direct_prod_count,
        r.direct_dev_count,
        r.amplification_ratio
    );
    println!(
        "  Splits: {} major ({} breaking, {} total dup pkgs) | Strong copyleft prod: {} | LGPL prod: {} | Missing integrity: {} | Insecure/unpinned: {} | Install scripts: {} ({} prod) | Deprecated: {}",
        r.major_split_count,
        r.breaking_split_count,
        r.total_duplicate_packages,
        r.licenses.strong_copyleft_prod,
        r.licenses.lgpl_prod,
        r.missing_integrity_count,
        r.insecure_url_count,
        r.install_script_count,
        r.install_script_prod_count,
        r.deprecated_count
    );
    for f in r.findings.iter().take(25) {
        if f.severity == Severity::Info {
            continue;
        }
        println!(
            "  [{:8}] {} {} {} — {}",
            f.severity.as_str(),
            f.rule,
            f.package,
            f.version,
            f.message
        );
    }
}

fn format_sweep_json(audits: &[FileAudit], wall_ms: f64, threads: usize) -> String {
    let mut total_bytes = 0usize;
    let mut parsed_ok = 0usize;
    let mut parse_errors = 0usize;
    let mut total_packages = 0usize;
    let mut prod_packages = 0usize;
    let mut dev_packages = 0usize;
    let mut total_major_splits = 0usize;
    let mut total_breaking_splits = 0usize;
    let mut total_missing_integrity = 0usize;
    let mut total_insecure = 0usize;
    let mut total_install_scripts = 0usize;
    let mut total_install_scripts_prod = 0usize;
    let mut total_deprecated = 0usize;
    let mut total_strong_copyleft_prod = 0usize;
    let mut total_lgpl_prod = 0usize;
    let mut format_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut dup_culprits: BTreeMap<String, (usize, usize, BTreeSet<String>, BTreeSet<String>)> =
        BTreeMap::new();
    let mut copyleft_hits: Vec<(String, String, String, String, String, bool)> = Vec::new();
    let mut install_script_pkgs: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut lic_totals = [0usize; 5]; // perm, weak, strong, custom, unknown

    for a in audits {
        total_bytes += a.bytes;
        match &a.report {
            Ok(r) => {
                parsed_ok += 1;
                *format_counts.entry(String::from(r.format)).or_insert(0) += 1;
                total_packages += r.total_packages;
                prod_packages += r.prod_packages;
                dev_packages += r.dev_packages;
                total_major_splits += r.major_split_count;
                total_breaking_splits += r.breaking_split_count;
                total_missing_integrity += r.missing_integrity_count;
                total_insecure += r.insecure_url_count;
                total_install_scripts += r.install_script_count;
                total_install_scripts_prod += r.install_script_prod_count;
                total_deprecated += r.deprecated_count;
                total_strong_copyleft_prod += r.licenses.strong_copyleft_prod;
                total_lgpl_prod += r.licenses.lgpl_prod;
                lic_totals[0] += r.licenses.permissive;
                lic_totals[1] += r.licenses.weak_copyleft;
                lic_totals[2] += r.licenses.strong_copyleft;
                lic_totals[3] += r.licenses.custom_or_proprietary;
                lic_totals[4] += r.licenses.unknown;

                for d in &r.duplicates {
                    if d.is_semver_breaking {
                        let e = dup_culprits
                            .entry(d.name.clone())
                            .or_insert_with(|| (0, 0, BTreeSet::new(), BTreeSet::new()));
                        e.0 += 1;
                        if d.is_major_split {
                            e.1 += 1;
                        }
                        for v in &d.versions {
                            e.2.insert(v.clone());
                        }
                        e.3.insert(a.repo.clone());
                    }
                }
                for f in &r.findings {
                    if f.rule == "PKG-02" {
                        copyleft_hits.push((
                            a.repo.clone(),
                            a.rel_path.clone(),
                            f.package.clone(),
                            f.version.clone(),
                            f.message.clone(),
                            f.is_dev,
                        ));
                    } else if f.rule == "PKG-05" {
                        let e = install_script_pkgs.entry(f.package.clone()).or_insert((0, 0));
                        e.0 += 1;
                        if !f.is_dev {
                            e.1 += 1;
                        }
                    }
                }
            }
            Err(_) => {
                parse_errors += 1;
            }
        }
    }

    type DupCulpritRow = (String, usize, usize, Vec<String>, Vec<String>);
    let mut top_dups: Vec<DupCulpritRow> = dup_culprits
        .into_iter()
        .map(|(k, (locks, maj_locks, vers, repos))| {
            (
                k,
                locks,
                maj_locks,
                vers.into_iter().collect(),
                repos.into_iter().collect(),
            )
        })
        .collect();
    top_dups.sort_by(|a, b| {
        b.2.cmp(&a.2)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| b.3.len().cmp(&a.3.len()))
            .then_with(|| a.0.cmp(&b.0))
    });

    let mut top_scripts: Vec<(String, usize, usize)> = install_script_pkgs
        .into_iter()
        .map(|(k, (tot, prod))| (k, tot, prod))
        .collect();
    top_scripts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.2.cmp(&a.2)).then_with(|| a.0.cmp(&b.0)));

    let mb_per_sec = if wall_ms > 0.0 {
        (total_bytes as f64 / (1024.0 * 1024.0)) / (wall_ms / 1000.0)
    } else {
        0.0
    };
    let pkgs_per_sec = if wall_ms > 0.0 {
        total_packages as f64 / (wall_ms / 1000.0)
    } else {
        0.0
    };

    let mut w = JsonWriter::with_capacity(16384);
    w.push_ch('{');
    w.push_key("tool");
    w.push_str("dee-pkg");
    w.push_ch(',');
    w.push_key("version");
    w.push_str(VERSION);
    w.push_ch(',');
    w.push_key("threads");
    w.push_usize(threads);
    w.push_ch(',');
    w.push_key("wall_ms");
    w.push_f64_2(wall_ms);
    w.push_ch(',');
    w.push_key("total_bytes");
    w.push_usize(total_bytes);
    w.push_ch(',');
    w.push_key("throughput_mib_s");
    w.push_f64_2(mb_per_sec);
    w.push_ch(',');
    w.push_key("throughput_pkgs_s");
    w.push_f64_2(pkgs_per_sec);
    w.push_ch(',');
    w.push_key("lockfiles_total");
    w.push_usize(audits.len());
    w.push_ch(',');
    w.push_key("lockfiles_parsed_ok");
    w.push_usize(parsed_ok);
    w.push_ch(',');
    w.push_key("parse_errors");
    w.push_usize(parse_errors);
    w.push_ch(',');
    w.push_key("total_packages");
    w.push_usize(total_packages);
    w.push_ch(',');
    w.push_key("prod_packages");
    w.push_usize(prod_packages);
    w.push_ch(',');
    w.push_key("dev_packages");
    w.push_usize(dev_packages);
    w.push_ch(',');
    w.push_key("total_major_splits");
    w.push_usize(total_major_splits);
    w.push_ch(',');
    w.push_key("total_breaking_splits");
    w.push_usize(total_breaking_splits);
    w.push_ch(',');
    w.push_key("total_strong_copyleft_prod");
    w.push_usize(total_strong_copyleft_prod);
    w.push_ch(',');
    w.push_key("total_lgpl_prod");
    w.push_usize(total_lgpl_prod);
    w.push_ch(',');
    w.push_key("total_missing_integrity");
    w.push_usize(total_missing_integrity);
    w.push_ch(',');
    w.push_key("total_insecure_or_unpinned");
    w.push_usize(total_insecure);
    w.push_ch(',');
    w.push_key("total_install_scripts");
    w.push_usize(total_install_scripts);
    w.push_ch(',');
    w.push_key("total_install_scripts_prod");
    w.push_usize(total_install_scripts_prod);
    w.push_ch(',');
    w.push_key("total_deprecated");
    w.push_usize(total_deprecated);
    w.push_ch(',');

    w.push_key("formats");
    w.push_ch('{');
    for (i, (k, v)) in format_counts.iter().enumerate() {
        if i > 0 {
            w.push_ch(',');
        }
        w.push_key(k);
        w.push_usize(*v);
    }
    w.push_ch('}');
    w.push_ch(',');

    w.push_key("license_totals");
    w.push_ch('{');
    w.push_key("permissive");
    w.push_usize(lic_totals[0]);
    w.push_ch(',');
    w.push_key("weak_copyleft");
    w.push_usize(lic_totals[1]);
    w.push_ch(',');
    w.push_key("strong_copyleft");
    w.push_usize(lic_totals[2]);
    w.push_ch(',');
    w.push_key("custom_or_proprietary");
    w.push_usize(lic_totals[3]);
    w.push_ch(',');
    w.push_key("unknown");
    w.push_usize(lic_totals[4]);
    w.push_ch('}');
    w.push_ch(',');

    w.push_key("top_duplicate_culprits");
    w.push_ch('[');
    for (i, (name, locks, maj_locks, vers, repos)) in top_dups.iter().take(25).enumerate() {
        if i > 0 {
            w.push_ch(',');
        }
        w.push_ch('{');
        w.push_key("package");
        w.push_str(name);
        w.push_ch(',');
        w.push_key("lockfiles_affected");
        w.push_usize(*locks);
        w.push_ch(',');
        w.push_key("major_split_lockfiles");
        w.push_usize(*maj_locks);
        w.push_ch(',');
        w.push_key("distinct_versions");
        w.push_ch('[');
        for (vi, v) in vers.iter().enumerate() {
            if vi > 0 {
                w.push_ch(',');
            }
            w.push_str(v);
        }
        w.push_ch(']');
        w.push_ch(',');
        w.push_key("repos");
        w.push_ch('[');
        for (ri, r) in repos.iter().enumerate() {
            if ri > 0 {
                w.push_ch(',');
            }
            w.push_str(r);
        }
        w.push_ch(']');
        w.push_ch('}');
    }
    w.push_ch(']');
    w.push_ch(',');

    w.push_key("copyleft_hits");
    w.push_ch('[');
    for (i, (repo, rel, pkg, ver, msg, is_dev)) in copyleft_hits.iter().enumerate() {
        if i > 0 {
            w.push_ch(',');
        }
        w.push_ch('{');
        w.push_key("repo");
        w.push_str(repo);
        w.push_ch(',');
        w.push_key("lockfile");
        w.push_str(rel);
        w.push_ch(',');
        w.push_key("package");
        w.push_str(pkg);
        w.push_ch(',');
        w.push_key("version");
        w.push_str(ver);
        w.push_ch(',');
        w.push_key("is_dev");
        w.push_bool(*is_dev);
        w.push_ch(',');
        w.push_key("message");
        w.push_str(msg);
        w.push_ch('}');
    }
    w.push_ch(']');
    w.push_ch(',');

    w.push_key("top_install_script_packages");
    w.push_ch('[');
    for (i, (name, tot, prod)) in top_scripts.iter().take(20).enumerate() {
        if i > 0 {
            w.push_ch(',');
        }
        w.push_ch('{');
        w.push_key("package");
        w.push_str(name);
        w.push_ch(',');
        w.push_key("occurrences");
        w.push_usize(*tot);
        w.push_ch(',');
        w.push_key("prod_occurrences");
        w.push_usize(*prod);
        w.push_ch('}');
    }
    w.push_ch(']');
    w.push_ch(',');

    w.push_key("lockfiles");
    w.push_ch('[');
    for (i, a) in audits.iter().enumerate() {
        if i > 0 {
            w.push_ch(',');
        }
        w.push_ch('{');
        w.push_key("repo");
        w.push_str(&a.repo);
        w.push_ch(',');
        w.push_key("path");
        w.push_str(&a.rel_path);
        w.push_ch(',');
        w.push_key("bytes");
        w.push_usize(a.bytes);
        w.push_ch(',');
        w.push_key("parse_us");
        w.push_u64(a.parse_us);
        w.push_ch(',');
        match &a.report {
            Ok(r) => {
                w.push_key("ok");
                w.push_bool(true);
                w.push_ch(',');
                w.push_key("format");
                w.push_str(r.format);
                w.push_ch(',');
                w.push_key("ecosystem");
                w.push_str(r.ecosystem);
                w.push_ch(',');
                w.push_key("score");
                w.push_u64(r.score as u64);
                w.push_ch(',');
                w.push_key("grade");
                w.push_str(r.grade);
                w.push_ch(',');
                w.push_key("total_packages");
                w.push_usize(r.total_packages);
                w.push_ch(',');
                w.push_key("unique_packages");
                w.push_usize(r.unique_packages);
                w.push_ch(',');
                w.push_key("prod_packages");
                w.push_usize(r.prod_packages);
                w.push_ch(',');
                w.push_key("dev_packages");
                w.push_usize(r.dev_packages);
                w.push_ch(',');
                w.push_key("direct_total");
                w.push_usize(r.direct_prod_count + r.direct_dev_count);
                w.push_ch(',');
                w.push_key("amplification_ratio");
                w.push_f64_2(r.amplification_ratio);
                w.push_ch(',');
                w.push_key("major_splits");
                w.push_usize(r.major_split_count);
                w.push_ch(',');
                w.push_key("breaking_splits");
                w.push_usize(r.breaking_split_count);
                w.push_ch(',');
                w.push_key("strong_copyleft_prod");
                w.push_usize(r.licenses.strong_copyleft_prod);
                w.push_ch(',');
                w.push_key("lgpl_prod");
                w.push_usize(r.licenses.lgpl_prod);
                w.push_ch(',');
                w.push_key("missing_integrity");
                w.push_usize(r.missing_integrity_count);
                w.push_ch(',');
                w.push_key("insecure_or_unpinned");
                w.push_usize(r.insecure_url_count);
                w.push_ch(',');
                w.push_key("install_scripts");
                w.push_usize(r.install_script_count);
                w.push_ch(',');
                w.push_key("install_scripts_prod");
                w.push_usize(r.install_script_prod_count);
                w.push_ch(',');
                w.push_key("deprecated");
                w.push_usize(r.deprecated_count);
            }
            Err(err) => {
                w.push_key("ok");
                w.push_bool(false);
                w.push_ch(',');
                w.push_key("error");
                w.push_str(err);
            }
        }
        w.push_ch('}');
    }
    w.push_ch(']');
    w.push_ch('}');
    w.into_string()
}

fn run_bench(
    files: &[(String, PathBuf, PathBuf)],
    thread_counts: &[usize],
    iters: usize,
) -> String {
    // Pre-load all lockfiles into RAM to benchmark pure parse + PKG-01..08 audit throughput
    let mut corpus: Vec<(String, Vec<u8>)> = Vec::with_capacity(files.len());
    let mut total_bytes = 0usize;
    for (_, rel, real) in files {
        if let Ok(b) = fs::read(real) {
            total_bytes += b.len();
            corpus.push((rel.to_string_lossy().into_owned(), b));
        }
    }
    // LPT scheduling: largest lockfiles first maximizes multi-core load balance
    corpus.sort_by_key(|a| std::cmp::Reverse(a.1.len()));
    // Warmup & exact package count
    let mut total_packages = 0usize;
    let mut parse_errors = 0usize;
    for (name, bytes) in &corpus {
        match analyze_bytes(bytes, name) {
            Ok((_, r)) => total_packages += r.total_packages,
            Err(_) => parse_errors += 1,
        }
    }

    let mut results: Vec<(usize, f64, f64, f64, f64)> = Vec::new();
    for &threads in thread_counts {
        let mut times_ms: Vec<f64> = Vec::with_capacity(iters);
        for _ in 0..iters {
            let t0 = Instant::now();
            if threads <= 1 || corpus.len() <= 1 {
                let mut acc = 0usize;
                for (name, bytes) in &corpus {
                    if let Ok((_, r)) = analyze_bytes(bytes, name) {
                        acc += r.total_packages;
                    }
                }
                std::hint::black_box(acc);
            } else {
                // Work-stealing style index atomic for load balance across uneven lockfile sizes
                use std::sync::atomic::{AtomicUsize, Ordering};
                let next_idx = AtomicUsize::new(0);
                let workers = threads.min(corpus.len());
                std::thread::scope(|scope| {
                    let mut handles = Vec::with_capacity(workers);
                    for _ in 0..workers {
                        let corpus_ref = &corpus;
                        let idx_ref = &next_idx;
                        handles.push(scope.spawn(move || {
                            let mut local = 0usize;
                            loop {
                                let i = idx_ref.fetch_add(1, Ordering::Relaxed);
                                if i >= corpus_ref.len() {
                                    break;
                                }
                                let (name, bytes) = &corpus_ref[i];
                                if let Ok((_, r)) = analyze_bytes(bytes, name) {
                                    local += r.total_packages;
                                }
                            }
                            local
                        }));
                    }
                    let mut total = 0usize;
                    for h in handles {
                        total += h.join().expect("bench worker panicked");
                    }
                    std::hint::black_box(total);
                });
            }
            times_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        times_ms.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let median_ms = times_ms[times_ms.len() / 2];
        let min_ms = times_ms[0];
        let mib = total_bytes as f64 / (1024.0 * 1024.0);
        let mb_s = if median_ms > 0.0 {
            mib / (median_ms / 1000.0)
        } else {
            0.0
        };
        let pkgs_s = if median_ms > 0.0 {
            total_packages as f64 / (median_ms / 1000.0)
        } else {
            0.0
        };
        results.push((threads, median_ms, min_ms, mb_s, pkgs_s));
    }

    let mut w = JsonWriter::with_capacity(2048);
    w.push_ch('{');
    w.push_key("tool");
    w.push_str("dee-pkg");
    w.push_ch(',');
    w.push_key("corpus_files");
    w.push_usize(corpus.len());
    w.push_ch(',');
    w.push_key("corpus_bytes");
    w.push_usize(total_bytes);
    w.push_ch(',');
    w.push_key("corpus_packages");
    w.push_usize(total_packages);
    w.push_ch(',');
    w.push_key("parse_errors");
    w.push_usize(parse_errors);
    w.push_ch(',');
    w.push_key("iterations");
    w.push_usize(iters);
    w.push_ch(',');
    w.push_key("runs");
    w.push_ch('[');
    for (i, (th, med, min_ms, mb_s, pkgs_s)) in results.iter().enumerate() {
        if i > 0 {
            w.push_ch(',');
        }
        w.push_ch('{');
        w.push_key("threads");
        w.push_usize(*th);
        w.push_ch(',');
        w.push_key("median_ms");
        w.push_f64_2(*med);
        w.push_ch(',');
        w.push_key("min_ms");
        w.push_f64_2(*min_ms);
        w.push_ch(',');
        w.push_key("throughput_mib_s");
        w.push_f64_2(*mb_s);
        w.push_ch(',');
        w.push_key("throughput_mb_s_decimal");
        w.push_f64_2((total_bytes as f64 / 1_000_000.0) / (*med / 1000.0));
        w.push_ch(',');
        w.push_key("throughput_pkgs_s");
        w.push_f64_2(*pkgs_s);
        w.push_ch('}');
    }
    w.push_ch(']');
    w.push_ch('}');
    w.into_string()
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        usage();
        return;
    }

    match args[0].as_str() {
        "audit" => {
            let mut file = None;
            let mut json_out = false;
            for a in &args[1..] {
                if a == "--json" {
                    json_out = true;
                } else if file.is_none() {
                    file = Some(a.as_str());
                }
            }
            let Some(path) = file else {
                usage();
                process::exit(2);
            };
            let (bytes, hint) = match read_input(path) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("dee-pkg: failed to read {path}: {e}");
                    process::exit(1);
                }
            };
            match analyze_bytes(&bytes, &hint) {
                Ok((_, report)) => {
                    if json_out {
                        println!("{}", format_audit_json(&report));
                    } else {
                        print_human_audit(path, &report);
                    }
                }
                Err(e) => {
                    if json_out {
                        println!("{}", format_error_json(e.message));
                    } else {
                        eprintln!("dee-pkg: parse error: {}", e.message);
                    }
                    process::exit(1);
                }
            }
        }
        "sbom" => {
            let mut file = None;
            for a in &args[1..] {
                if a == "--json" {
                    continue;
                } else if file.is_none() {
                    file = Some(a.as_str());
                } else {
                    usage();
                    process::exit(2);
                }
            }
            let Some(path) = file else {
                usage();
                process::exit(2);
            };
            let (bytes, hint) = match read_input(path) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("dee-pkg: failed to read {path}: {e}");
                    process::exit(1);
                }
            };
            match parse_lockfile(&hint, &bytes) {
                Ok(parsed) => println!("{}", format_cyclonedx_json(&parsed)),
                Err(e) => {
                    println!("{}", format_error_json(e.message));
                    eprintln!("dee-pkg: parse error: {}", e.message);
                    process::exit(1);
                }
            }
        }
        "sweep" => {
            let mut paths = Vec::new();
            let mut threads = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4);
            let mut include_req = false;
            let mut json_out = false;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--threads" => {
                        let Some(v) = args.get(i + 1) else {
                            eprintln!("dee-pkg: missing value for --threads");
                            process::exit(2);
                        };
                        threads = match parse_thread_count(v) {
                            Ok(n) => n,
                            Err(msg) => {
                                eprintln!("dee-pkg: {msg}");
                                process::exit(2);
                            }
                        };
                        i += 2;
                        continue;
                    }
                    arg if arg.starts_with("--threads=") => {
                        let v = &arg["--threads=".len()..];
                        threads = match parse_thread_count(v) {
                            Ok(n) => n,
                            Err(msg) => {
                                eprintln!("dee-pkg: {msg}");
                                process::exit(2);
                            }
                        };
                    }
                    "--include-requirements" => include_req = true,
                    "--json" => json_out = true,
                    other => paths.push(String::from(other)),
                }
                i += 1;
            }
            if paths.is_empty() {
                usage();
                process::exit(2);
            }
            let roots = parse_labeled_roots(&paths);
            let files = collect_lockfiles(&roots, include_req);
            let t0 = Instant::now();
            let audits = run_parallel_sweep(&files, threads);
            let wall_ms = t0.elapsed().as_secs_f64() * 1000.0;
            if json_out {
                println!("{}", format_sweep_json(&audits, wall_ms, threads));
            } else {
                let ok = audits.iter().filter(|a| a.report.is_ok()).count();
                let pkgs: usize = audits
                    .iter()
                    .filter_map(|a| a.report.as_ref().ok().map(|r| r.total_packages))
                    .sum();
                println!(
                    "dee-pkg sweep: {ok}/{} lockfiles parsed, {pkgs} packages in {:.2} ms ({threads}T)",
                    audits.len(),
                    wall_ms
                );
            }
        }
        "bench" => {
            let mut paths = Vec::new();
            let mut threads_list: Vec<usize> = vec![1, 12];
            let mut iters: usize = 25;
            let mut include_req = false;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--threads" => {
                        let Some(v) = args.get(i + 1) else {
                            eprintln!("dee-pkg: missing value for --threads");
                            process::exit(2);
                        };
                        threads_list = match parse_thread_list(v) {
                            Ok(list) => list,
                            Err(msg) => {
                                eprintln!("dee-pkg: {msg}");
                                process::exit(2);
                            }
                        };
                        i += 2;
                        continue;
                    }
                    arg if arg.starts_with("--threads=") => {
                        let v = &arg["--threads=".len()..];
                        threads_list = match parse_thread_list(v) {
                            Ok(list) => list,
                            Err(msg) => {
                                eprintln!("dee-pkg: {msg}");
                                process::exit(2);
                            }
                        };
                    }
                    "--iters" => {
                        let Some(v) = args.get(i + 1) else {
                            eprintln!("dee-pkg: missing value for --iters");
                            process::exit(2);
                        };
                        iters = match v.trim().parse::<usize>() {
                            Ok(n) if n >= 1 => n,
                            _ => {
                                eprintln!(
                                    "dee-pkg: invalid --iters value '{v}' (expected positive integer >= 1)"
                                );
                                process::exit(2);
                            }
                        };
                        i += 2;
                        continue;
                    }
                    "--include-requirements" => include_req = true,
                    "--json" => {}
                    other => paths.push(String::from(other)),
                }
                i += 1;
            }
            if paths.is_empty() {
                usage();
                process::exit(2);
            }
            let roots = parse_labeled_roots(&paths);
            let files = collect_lockfiles(&roots, include_req);
            if files.is_empty() {
                eprintln!("dee-pkg bench: no lockfiles found under given paths");
                process::exit(1);
            }
            println!("{}", run_bench(&files, &threads_list, iters));
        }
        other => {
            // Allow `dee-pkg <file>` shorthand if file exists
            if Path::new(other).exists() {
                let (bytes, hint) = read_input(other).unwrap_or_else(|e| {
                    eprintln!("dee-pkg: {e}");
                    process::exit(1);
                });
                match analyze_bytes(&bytes, &hint) {
                    Ok((_, report)) => print_human_audit(other, &report),
                    Err(e) => {
                        eprintln!("dee-pkg: parse error: {}", e.message);
                        process::exit(1);
                    }
                }
            } else {
                usage();
                process::exit(2);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_bounded_enforces_exact_cap() {
        let ok_data = vec![b'x'; 1024];
        let got = read_bounded(io::Cursor::new(&ok_data), 1024).unwrap();
        assert_eq!(got.len(), 1024);

        let over_data = vec![b'x'; 1025];
        let err = read_bounded(io::Cursor::new(&over_data), 1024).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn thread_validators_reject_zero_empty_and_non_numeric() {
        assert_eq!(parse_thread_count("1").unwrap(), 1);
        assert_eq!(parse_thread_count("12").unwrap(), 12);
        assert!(parse_thread_count("0").is_err());
        assert!(parse_thread_count("").is_err());
        assert!(parse_thread_count("-2").is_err());
        assert!(parse_thread_count("abc").is_err());

        assert_eq!(parse_thread_list("1,4,12").unwrap(), vec![1, 4, 12]);
        assert!(parse_thread_list("").is_err());
        assert!(parse_thread_list("0").is_err());
        assert!(parse_thread_list("1,0,4").is_err());
        assert!(parse_thread_list("1,,4").is_err());
        assert!(parse_thread_list("1,abc").is_err());
    }
}
