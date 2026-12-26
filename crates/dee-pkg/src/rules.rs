//! 8 Supply-Chain & Hygiene Rules (PKG-01..08), SPDX license classification,
//! duplicate-version analysis, fan-out scoring, and deterministic JSON reporting.
#![forbid(unsafe_code)]

use alloc::string::String;
use alloc::vec::Vec;

use crate::parser::{git_url_has_pinned_sha, sorted_pkg_indices, Package, ParsedLockfile, SourceKind};
use crate::util::{
    bytes_find, contains_ascii_ci, eq_ascii_ci, join_strings, parse_semver_major_minor,
    push_u64_to_string, sorted_indices, starts_with_any_ci, starts_with_ascii_ci, sub_str,
    trim_ascii, JsonWriter,
};

pub const RULE_CODES: [&str; 8] = [
    "PKG-01", "PKG-02", "PKG-03", "PKG-04", "PKG-05", "PKG-06", "PKG-07", "PKG-08",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Critical,
    High,
    Medium,
    Low,
    Info,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Critical => "critical",
            Severity::High => "high",
            Severity::Medium => "medium",
            Severity::Low => "low",
            Severity::Info => "info",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LicenseClass {
    Permissive,
    WeakCopyleft,
    StrongCopyleft,
    CustomOrProprietary,
    Unknown,
}

pub struct Finding {
    pub rule: &'static str,
    pub severity: Severity,
    pub package: String,
    pub version: String,
    pub is_dev: bool,
    pub message: String,
}

pub struct DuplicateSplit {
    pub name: String,
    pub versions: Vec<String>,
    pub distinct_majors: usize,
    pub is_major_split: bool,
    pub is_semver_breaking: bool,
    pub instance_count: usize,
    pub in_prod: bool,
}

#[derive(Default)]
pub struct LicenseBreakdown {
    pub permissive: usize,
    pub weak_copyleft: usize,
    pub strong_copyleft: usize,
    pub custom_or_proprietary: usize,
    pub unknown: usize,
    pub strong_copyleft_prod: usize,
    pub lgpl_prod: usize,
    pub top_licenses: Vec<(String, usize)>,
}

pub struct AuditReport {
    pub format: &'static str,
    pub ecosystem: &'static str,
    pub lockfile_version: String,
    pub project_name: String,
    pub purl_scheme: &'static str,
    pub total_packages: usize,
    pub unique_packages: usize,
    pub prod_packages: usize,
    pub dev_packages: usize,
    pub workspace_count: usize,
    pub direct_prod_count: usize,
    pub direct_dev_count: usize,
    pub transitive_count: usize,
    pub amplification_ratio: f64,
    pub duplicate_overhead_pct: f64,
    pub major_split_count: usize,
    pub breaking_split_count: usize,
    pub total_duplicate_packages: usize,
    pub missing_integrity_count: usize,
    pub insecure_url_count: usize,
    pub install_script_count: usize,
    pub install_script_prod_count: usize,
    pub deprecated_count: usize,
    pub sbom_with_hashes: usize,
    pub sbom_with_licenses: usize,
    pub score: u32,
    pub grade: &'static str,
    pub licenses: LicenseBreakdown,
    pub duplicates: Vec<DuplicateSplit>,
    pub findings: Vec<Finding>,
    pub rule_counts: [usize; 8],
}

impl AuditReport {
    pub fn rule_count(&self, code: &str) -> usize {
        for (i, c) in RULE_CODES.iter().enumerate() {
            if *c == code {
                return self.rule_counts.get(i).copied().unwrap_or(0);
            }
        }
        0
    }
}

const MAX_SPDX_DEPTH: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SpdxToken<'a> {
    LParen,
    RParen,
    Or,
    And,
    With,
    Atom(&'a str),
}

fn flush_spdx_atom<'a>(
    raw: &'a str,
    pending: &mut Option<(usize, usize)>,
    out: &mut Vec<SpdxToken<'a>>,
) {
    if let Some((start, end)) = pending.take() {
        let atom = trim_ascii(sub_str(raw, start, end));
        if !atom.is_empty() {
            out.push(SpdxToken::Atom(atom));
        }
    }
}

fn tokenize_spdx(raw: &str) -> Vec<SpdxToken<'_>> {
    let s = trim_ascii(raw);
    let bytes = s.as_bytes();
    let allow_bare_slash = bytes_find(bytes, b"://").is_none()
        && !starts_with_ascii_ci(s, "see license");
    let mut out: Vec<SpdxToken<'_>> = Vec::new();
    let mut pending: Option<(usize, usize)> = None;
    let mut i = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'(' {
            flush_spdx_atom(s, &mut pending, &mut out);
            out.push(SpdxToken::LParen);
            i += 1;
            continue;
        }
        if b == b')' {
            flush_spdx_atom(s, &mut pending, &mut out);
            out.push(SpdxToken::RParen);
            i += 1;
            continue;
        }
        let spaced_slash = b == b'/'
            && i > 0
            && bytes[i - 1].is_ascii_whitespace()
            && bytes.get(i + 1).is_some_and(|c| c.is_ascii_whitespace());
        if b == b'/' && (allow_bare_slash || spaced_slash) {
            flush_spdx_atom(s, &mut pending, &mut out);
            out.push(SpdxToken::Or);
            i += 1;
            continue;
        }

        let word_start = i;
        while let Some(&c) = bytes.get(i) {
            if c.is_ascii_whitespace() || c == b'(' || c == b')' || (c == b'/' && allow_bare_slash) {
                break;
            }
            i += 1;
        }
        let word = sub_str(s, word_start, i);
        if eq_ascii_ci(word, "OR") {
            flush_spdx_atom(s, &mut pending, &mut out);
            out.push(SpdxToken::Or);
        } else if eq_ascii_ci(word, "AND") {
            flush_spdx_atom(s, &mut pending, &mut out);
            out.push(SpdxToken::And);
        } else if eq_ascii_ci(word, "WITH") {
            flush_spdx_atom(s, &mut pending, &mut out);
            out.push(SpdxToken::With);
        } else {
            match &mut pending {
                Some((_, end)) => *end = i,
                None => pending = Some((word_start, i)),
            }
        }
    }
    flush_spdx_atom(s, &mut pending, &mut out);
    out
}

fn license_and_rank(lic: (LicenseClass, bool)) -> u8 {
    match lic {
        (LicenseClass::Unknown, _) => 0,
        (LicenseClass::Permissive, _) => 1,
        (LicenseClass::CustomOrProprietary, _) => 2,
        (LicenseClass::WeakCopyleft, false) => 3,
        (LicenseClass::WeakCopyleft, true) => 4,
        (LicenseClass::StrongCopyleft, _) => 5,
    }
}

fn license_or_rank(lic: (LicenseClass, bool)) -> u8 {
    match lic {
        (LicenseClass::Permissive, _) => 0,
        (LicenseClass::CustomOrProprietary, _) => 1,
        (LicenseClass::WeakCopyleft, false) => 2,
        (LicenseClass::WeakCopyleft, true) => 3,
        (LicenseClass::StrongCopyleft, _) => 4,
        (LicenseClass::Unknown, _) => 5,
    }
}

fn min_license_risk(a: (LicenseClass, bool), b: (LicenseClass, bool)) -> (LicenseClass, bool) {
    if license_or_rank(b) < license_or_rank(a) {
        b
    } else {
        a
    }
}

fn max_license_risk(a: (LicenseClass, bool), b: (LicenseClass, bool)) -> (LicenseClass, bool) {
    if license_and_rank(b) > license_and_rank(a) {
        b
    } else {
        a
    }
}

fn is_linking_exception(exc: &str) -> bool {
    starts_with_any_ci(
        trim_ascii(exc),
        &[
            "classpath-exception",
            "gcc-exception",
            "autoconf-exception",
            "bison-exception",
            "linux-syscall-note",
            "font-exception",
            "wxwindows-exception",
            "universal-foss-exception",
            "ocaml-lgpl-linking-exception",
            "freertos-exception",
            "ecos-exception",
            "mif-exception",
            "llvm-exception",
            "swift-exception",
        ],
    )
}

fn can_relax_with_linking_exception(atom: &str) -> bool {
    !contains_ascii_ci(atom, "agpl")
        && !contains_ascii_ci(atom, "sspl")
        && !starts_with_any_ci(atom, &["osl-", "busl-"])
        && !contains_ascii_ci(atom, "eupl")
}

struct SpdxParser<'a, 't> {
    tokens: &'t [SpdxToken<'a>],
    pos: usize,
}

impl<'a, 't> SpdxParser<'a, 't> {
    fn peek(&self) -> Option<SpdxToken<'a>> {
        self.tokens.get(self.pos).copied()
    }

    fn parse_or(&mut self, depth: usize) -> Result<(LicenseClass, bool), ()> {
        if depth > MAX_SPDX_DEPTH {
            return Err(());
        }
        let mut best = self.parse_and(depth)?;
        while self.peek() == Some(SpdxToken::Or) {
            self.pos += 1;
            let rhs = self.parse_and(depth)?;
            best = min_license_risk(best, rhs);
        }
        Ok(best)
    }

    fn parse_and(&mut self, depth: usize) -> Result<(LicenseClass, bool), ()> {
        let mut worst = self.parse_with(depth)?;
        while self.peek() == Some(SpdxToken::And) {
            self.pos += 1;
            let rhs = self.parse_with(depth)?;
            worst = max_license_risk(worst, rhs);
        }
        Ok(worst)
    }

    fn parse_with(&mut self, depth: usize) -> Result<(LicenseClass, bool), ()> {
        let (base, relaxable) = self.parse_primary(depth)?;
        if self.peek() == Some(SpdxToken::With) {
            self.pos += 1;
            let Some(SpdxToken::Atom(exc)) = self.peek() else {
                return Err(());
            };
            self.pos += 1;
            if relaxable && is_linking_exception(exc) {
                let relaxed = match base {
                    (LicenseClass::StrongCopyleft, _) => (LicenseClass::WeakCopyleft, false),
                    (LicenseClass::WeakCopyleft, _) => (LicenseClass::WeakCopyleft, false),
                    other => other,
                };
                Ok(relaxed)
            } else {
                Ok(base)
            }
        } else {
            Ok(base)
        }
    }

    fn parse_primary(&mut self, depth: usize) -> Result<((LicenseClass, bool), bool), ()> {
        match self.peek() {
            Some(SpdxToken::LParen) => {
                if depth >= MAX_SPDX_DEPTH {
                    return Err(());
                }
                self.pos += 1;
                let inner = self.parse_or(depth + 1)?;
                if self.peek() != Some(SpdxToken::RParen) {
                    return Err(());
                }
                self.pos += 1;
                Ok((inner, false))
            }
            Some(SpdxToken::Atom(atom)) => {
                self.pos += 1;
                Ok((classify_license_atom(atom), can_relax_with_linking_exception(atom)))
            }
            _ => Err(()),
        }
    }
}

pub fn classify_license(raw: &str) -> (LicenseClass, bool) {
    let s = trim_ascii(raw);
    if s.is_empty() {
        return (LicenseClass::Unknown, false);
    }
    let tokens = tokenize_spdx(s);
    if tokens.is_empty() {
        return (LicenseClass::Unknown, false);
    }
    let mut parser = SpdxParser {
        tokens: &tokens,
        pos: 0,
    };
    if let Ok(res) = parser.parse_or(0) {
        if parser.pos == tokens.len() {
            return res;
        }
    }
    let mut fallback = (LicenseClass::Unknown, false);
    for tok in &tokens {
        if let SpdxToken::Atom(atom) = *tok {
            fallback = max_license_risk(fallback, classify_license_atom(atom));
        }
    }
    fallback
}

fn classify_license_atom(atom: &str) -> (LicenseClass, bool) {
    if atom.is_empty() {
        return (LicenseClass::Unknown, false);
    }
    if contains_ascii_ci(atom, "lgpl") {
        return (LicenseClass::WeakCopyleft, true);
    }
    if ["agpl", "sspl", "gpl", "eupl"].iter().any(|k| contains_ascii_ci(atom, k))
        || starts_with_any_ci(atom, &["osl-", "busl-"])
    {
        return (LicenseClass::StrongCopyleft, false);
    }
    if starts_with_any_ci(atom, &["mpl", "epl", "cddl", "cpl-"]) {
        return (LicenseClass::WeakCopyleft, false);
    }
    if contains_ascii_ci(atom, "bsd")
        || starts_with_any_ci(
            atom,
            &[
                "mit", "apache", "isc", "cc0", "cc-by", "unlicense", "zlib", "wtfpl", "blueoak",
                "python-2", "psf", "artistic", "bsl-1",
            ],
        )
    {
        return (LicenseClass::Permissive, false);
    }
    (LicenseClass::CustomOrProprietary, false)
}

fn check_pkg04(pkg: &Package) -> Option<(Severity, &'static str, &str)> {
    let url = pkg.resolved.as_str();
    if starts_with_ascii_ci(url, "http://") {
        return Some((Severity::Critical, "non-HTTPS URL: ", url));
    }
    if starts_with_ascii_ci(url, "git://") || starts_with_ascii_ci(url, "git+http://") {
        return Some((Severity::Critical, "unencrypted git URL: ", url));
    }
    if (pkg.source_kind == SourceKind::Git || starts_with_ascii_ci(url, "github:"))
        && !git_url_has_pinned_sha(url)
    {
        return Some((Severity::High, "unpinned git ref: ", url));
    }
    if !pkg.unpinned_spec.is_empty() {
        let sev = if pkg.unpinned_spec == "latest" || pkg.unpinned_spec == "*" {
            Severity::High
        } else {
            Severity::Medium
        };
        return Some((sev, "unpinned spec: ", pkg.unpinned_spec.as_str()));
    }
    for branch in ["#main", "#master", "#head", "#dev"] {
        if contains_ascii_ci(url, branch) {
            return Some((Severity::High, "floating branch ref: ", url));
        }
    }
    None
}

#[inline(never)]
fn add_finding(
    findings: &mut Vec<Finding>,
    rule_counts: &mut [usize; 8],
    rule_idx: usize,
    severity: Severity,
    package: &str,
    version: &str,
    is_dev: bool,
    pfx: &str,
    sfx: &str,
) {
    if let Some(slot) = rule_counts.get_mut(rule_idx) {
        *slot += 1;
    }
    let mut message = String::with_capacity(pfx.len() + sfx.len());
    message.push_str(pfx);
    message.push_str(sfx);
    findings.push(Finding {
        rule: RULE_CODES.get(rule_idx).copied().unwrap_or("PKG-00"),
        severity,
        package: String::from(package),
        version: String::from(version),
        is_dev,
        message,
    });
}

#[inline(never)]
fn add_pkg_finding(
    findings: &mut Vec<Finding>,
    rule_counts: &mut [usize; 8],
    rule_idx: usize,
    severity: Severity,
    pkg: &Package,
    pfx: &str,
    sfx: &str,
) {
    add_finding(
        findings,
        rule_counts,
        rule_idx,
        severity,
        &pkg.name,
        &pkg.version,
        pkg.is_dev,
        pfx,
        sfx,
    );
}

pub fn evaluate_rules(parsed: &ParsedLockfile) -> AuditReport {
    let mut findings: Vec<Finding> = Vec::new();
    let mut rule_counts = [0usize; 8];
    let mut lic_counts: Vec<(String, usize)> = Vec::new();

    let mut total_packages = 0usize;
    let mut prod_packages = 0usize;
    let mut dev_packages = 0usize;
    let mut missing_integrity_count = 0usize;
    let mut insecure_url_count = 0usize;
    let mut install_script_count = 0usize;
    let mut install_script_prod_count = 0usize;
    let mut deprecated_count = 0usize;
    let mut sbom_with_hashes = 0usize;
    let mut sbom_with_licenses = 0usize;
    let mut licenses = LicenseBreakdown::default();

    for pkg in &parsed.packages {
        if pkg.is_local {
            continue;
        }
        total_packages += 1;
        if pkg.is_dev {
            dev_packages += 1;
        } else {
            prod_packages += 1;
        }
        if !pkg.integrity.is_empty() {
            sbom_with_hashes += 1;
        }
        let lic_key = if pkg.license.is_empty() {
            "(not in lockfile)"
        } else {
            sbom_with_licenses += 1;
            pkg.license.as_str()
        };
        if let Some(slot) = lic_counts.iter_mut().find(|(k, _)| k.as_str() == lic_key) {
            slot.1 += 1;
        } else {
            lic_counts.push((String::from(lic_key), 1));
        }

        let (lclass, is_lgpl) = classify_license(&pkg.license);
        match lclass {
            LicenseClass::Permissive => licenses.permissive += 1,
            LicenseClass::WeakCopyleft => {
                licenses.weak_copyleft += 1;
                if is_lgpl {
                    if !pkg.is_dev {
                        licenses.lgpl_prod += 1;
                    }
                    add_pkg_finding(
                        &mut findings,
                        &mut rule_counts,
                        1,
                        if pkg.is_dev { Severity::Low } else { Severity::High },
                        pkg,
                        "LGPL license: ",
                        &pkg.license,
                    );
                }
            }
            LicenseClass::StrongCopyleft => {
                licenses.strong_copyleft += 1;
                if !pkg.is_dev {
                    licenses.strong_copyleft_prod += 1;
                }
                add_pkg_finding(
                    &mut findings,
                    &mut rule_counts,
                    1,
                    if pkg.is_dev { Severity::Medium } else { Severity::Critical },
                    pkg,
                    "strong copyleft license: ",
                    &pkg.license,
                );
            }
            LicenseClass::CustomOrProprietary => licenses.custom_or_proprietary += 1,
            LicenseClass::Unknown => licenses.unknown += 1,
        }

        if pkg.integrity.is_empty() {
            missing_integrity_count += 1;
            add_pkg_finding(
                &mut findings,
                &mut rule_counts,
                2,
                if pkg.is_dev { Severity::Medium } else { Severity::High },
                pkg,
                "missing integrity hash",
                "",
            );
        } else if starts_with_ascii_ci(&pkg.integrity, "sha1-") {
            add_pkg_finding(
                &mut findings,
                &mut rule_counts,
                2,
                Severity::Medium,
                pkg,
                "weak SHA-1 integrity hash",
                "",
            );
        }

        if let Some((sev, pfx, sfx)) = check_pkg04(pkg) {
            insecure_url_count += 1;
            add_pkg_finding(&mut findings, &mut rule_counts, 3, sev, pkg, pfx, sfx);
        }

        if pkg.has_install_script {
            install_script_count += 1;
            if !pkg.is_dev {
                install_script_prod_count += 1;
            }
            add_pkg_finding(
                &mut findings,
                &mut rule_counts,
                4,
                if pkg.is_dev { Severity::Medium } else { Severity::High },
                pkg,
                "lifecycle install/build script",
                "",
            );
        }

        if !pkg.deprecated.is_empty() {
            deprecated_count += 1;
            add_pkg_finding(
                &mut findings,
                &mut rule_counts,
                5,
                if pkg.is_dev { Severity::Low } else { Severity::Medium },
                pkg,
                "deprecated: ",
                truncate_str(&pkg.deprecated, 140),
            );
        }
    }

    for bad in &parsed.extra_insecure_urls {
        insecure_url_count += 1;
        add_finding(
            &mut findings,
            &mut rule_counts,
            3,
            Severity::High,
            "(lockfile-index)",
            "",
            false,
            "insecure index/wheel URL: ",
            bad,
        );
    }

    // PKG-01
    let order = sorted_pkg_indices(&parsed.packages);

    let mut unique_packages = 0usize;
    let mut duplicates: Vec<DuplicateSplit> = Vec::new();
    let mut major_split_count = 0usize;
    let mut breaking_split_count = 0usize;

    let mut pos = 0usize;
    while let Some(&oi) = order.get(pos) {
        let Some(first) = parsed.packages.get(oi) else {
            break;
        };
        if first.is_local {
            pos += 1;
            continue;
        }
        let name = first.name.as_str();
        unique_packages += 1;
        let mut versions: Vec<String> = Vec::new();
        let mut inst_count = 0usize;
        let mut in_prod = false;
        while let Some(&pi) = order.get(pos) {
            let Some(p) = parsed.packages.get(pi) else {
                break;
            };
            if p.name.as_str() != name {
                break;
            }
            if !p.is_local {
                inst_count += 1;
                in_prod |= !p.is_dev;
                if !p.version.is_empty()
                    && versions.last().map(|s| s.as_str()) != Some(p.version.as_str())
                {
                    versions.push(p.version.clone());
                }
            }
            pos += 1;
        }
        if versions.len() >= 2 {
            let mut majors: Vec<usize> = Vec::new();
            let mut tracks: Vec<usize> = Vec::new();
            for v in &versions {
                if let Some((maj, min)) = parse_semver_major_minor(v) {
                    let m = maj.min(65535) as usize;
                    push_uniq(&mut majors, m);
                    let tr = if m == 0 { min.min(65535) as usize } else { (m << 16) | 0xffff };
                    push_uniq(&mut tracks, tr);
                }
            }
            let distinct_majors = majors.len();
            let is_major_split = distinct_majors >= 2;
            let is_semver_breaking = tracks.len() >= 2;
            if is_major_split {
                major_split_count += 1;
            }
            if is_semver_breaking {
                breaking_split_count += 1;
                let joined = join_strings(&versions, ", ");
                let ver_pipe = join_strings(&versions, " | ");
                add_finding(
                    &mut findings,
                    &mut rule_counts,
                    0,
                    if is_major_split && in_prod {
                        Severity::High
                    } else {
                        Severity::Medium
                    },
                    name,
                    &ver_pipe,
                    !in_prod,
                    if is_major_split {
                        "major-version split: "
                    } else {
                        "0.x SemVer-breaking split: "
                    },
                    &joined,
                );
            }
            duplicates.push(DuplicateSplit {
                name: String::from(name),
                versions,
                distinct_majors,
                is_major_split,
                is_semver_breaking,
                instance_count: inst_count,
                in_prod,
            });
        }
    }

    // Top licenses
    let lc_order = sorted_indices(lic_counts.len(), &|a, b| {
        match (lic_counts.get(a), lic_counts.get(b)) {
            (Some(la), Some(lb)) => lb.1.cmp(&la.1).then_with(|| la.0.cmp(&lb.0)),
            _ => core::cmp::Ordering::Equal,
        }
    });
    for &i in lc_order.iter().take(12) {
        if let Some((k, c)) = lic_counts.get(i) {
            licenses.top_licenses.push((k.clone(), *c));
        }
    }

    // PKG-07 & PKG-08
    let direct_total = parsed.direct_prod_count + parsed.direct_dev_count;
    let transitive_count = total_packages.saturating_sub(direct_total);
    let amplification_ratio = if direct_total > 0 {
        total_packages as f64 / direct_total as f64
    } else {
        total_packages as f64
    };
    let duplicate_overhead_pct = if total_packages > 0 {
        ((total_packages.saturating_sub(unique_packages)) as f64 / total_packages as f64) * 100.0
    } else {
        0.0
    };
    let root_name = if parsed.project_name.is_empty() {
        "(root)"
    } else {
        parsed.project_name.as_str()
    };
    if amplification_ratio >= 20.0 || (total_packages >= 500 && amplification_ratio >= 12.0) {
        let mut msg = String::new();
        push_num_str(&mut msg, total_packages, " pkgs / ");
        push_num_str(&mut msg, direct_total, " direct (");
        let sc = (amplification_ratio * 10.0 + 0.5) as usize;
        push_num_str(&mut msg, sc / 10, ".");
        push_num_str(&mut msg, sc % 10, "x)");
        add_finding(
            &mut findings,
            &mut rule_counts,
            6,
            if amplification_ratio >= 40.0 || total_packages >= 1000 {
                Severity::High
            } else {
                Severity::Medium
            },
            root_name,
            &parsed.lockfile_version,
            false,
            "high fan-out: ",
            &msg,
        );
    }

    let mut sbom_s = String::new();
    push_num_str(&mut sbom_s, total_packages, " components (");
    push_num_str(&mut sbom_s, sbom_with_hashes, " hashed, ");
    push_num_str(&mut sbom_s, sbom_with_licenses, " licensed)");
    add_finding(&mut findings, &mut rule_counts, 7, Severity::Info, root_name, "1.5", false, "CycloneDX 1.5 SBOM: ", &sbom_s);

    let (mut c0, mut c1, mut c2, mut c3) = (0u32, 0u32, 0u32, 0u32);
    for f in &findings {
        match f.severity {
            Severity::Critical => c0 = c0.saturating_add(1),
            Severity::High => c1 = c1.saturating_add(1),
            Severity::Medium => c2 = c2.saturating_add(1),
            Severity::Low => c3 = c3.saturating_add(1),
            Severity::Info => {}
        }
    }
    let pen = (c0.saturating_mul(20)).min(60)
        + (c1.saturating_mul(6)).min(30)
        + (c2.saturating_mul(2)).min(20)
        + c3.min(10);
    let score = 100u32.saturating_sub(pen);
    let grade = match score {
        90..=100 => "A",
        80..=89 => "B",
        70..=79 => "C",
        60..=69 => "D",
        _ => "F",
    };

    let total_duplicate_packages = duplicates.len();
    AuditReport {
        format: parsed.format.as_str(),
        ecosystem: parsed.ecosystem.as_str(),
        lockfile_version: parsed.lockfile_version.clone(),
        project_name: parsed.project_name.clone(),
        purl_scheme: parsed.ecosystem.purl_scheme(),
        total_packages,
        unique_packages,
        prod_packages,
        dev_packages,
        workspace_count: parsed.workspace_count,
        direct_prod_count: parsed.direct_prod_count,
        direct_dev_count: parsed.direct_dev_count,
        transitive_count,
        amplification_ratio,
        duplicate_overhead_pct,
        major_split_count,
        breaking_split_count,
        total_duplicate_packages,
        missing_integrity_count,
        insecure_url_count,
        install_script_count,
        install_script_prod_count,
        deprecated_count,
        sbom_with_hashes,
        sbom_with_licenses,
        score,
        grade,
        licenses,
        duplicates,
        findings,
        rule_counts,
    }
}

#[inline(never)]
fn push_num_str(dst: &mut String, n: usize, sfx: &str) {
    push_u64_to_string(dst, n as u64);
    dst.push_str(sfx);
}

fn push_uniq(v: &mut Vec<usize>, x: usize) {
    if !v.contains(&x) {
        v.push(x);
    }
}

fn truncate_str(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    sub_str(s, 0, end)
}

pub fn format_audit_json(r: &AuditReport) -> String {
    let dup_order = sorted_indices(r.duplicates.len(), &|a, b| {
        let (Some(da), Some(db)) = (r.duplicates.get(a), r.duplicates.get(b)) else {
            return core::cmp::Ordering::Equal;
        };
        db.is_major_split
            .cmp(&da.is_major_split)
            .then_with(|| db.is_semver_breaking.cmp(&da.is_semver_breaking))
            .then_with(|| db.versions.len().cmp(&da.versions.len()))
            .then_with(|| db.instance_count.cmp(&da.instance_count))
            .then_with(|| da.name.cmp(&db.name))
    });
    let f_order = sorted_indices(r.findings.len(), &|a, b| {
        let (Some(fa), Some(fb)) = (r.findings.get(a), r.findings.get(b)) else {
            return core::cmp::Ordering::Equal;
        };
        fa.severity
            .cmp(&fb.severity)
            .then_with(|| fa.rule.cmp(fb.rule))
            .then_with(|| fa.package.cmp(&fb.package))
            .then_with(|| fa.version.cmp(&fb.version))
            .then_with(|| fa.message.cmp(&fb.message))
    });

    let mut w = JsonWriter::with_capacity(4096);
    w.kv_str("{\"ok\":true,\"tool\":\"dee-pkg\",\"version\":\"0.2.0\",\"format\":", r.format);
    w.kv_str(",\"ecosystem\":", r.ecosystem);
    w.kv_str(",\"lockfile_version\":", &r.lockfile_version);
    w.kv_str(",\"project_name\":", &r.project_name);
    w.kv_str(",\"purl_scheme\":", r.purl_scheme);
    w.kv_usize(",\"score\":", r.score as usize);
    w.kv_str(",\"grade\":", r.grade);

    let summary_fields: [(&str, usize); 18] = [
        (",\"summary\":{\"total_packages\":", r.total_packages),
        (",\"unique_packages\":", r.unique_packages),
        (",\"prod_packages\":", r.prod_packages),
        (",\"dev_packages\":", r.dev_packages),
        (",\"workspace_count\":", r.workspace_count),
        (",\"direct_prod_count\":", r.direct_prod_count),
        (",\"direct_dev_count\":", r.direct_dev_count),
        (",\"transitive_count\":", r.transitive_count),
        (",\"major_split_count\":", r.major_split_count),
        (",\"breaking_split_count\":", r.breaking_split_count),
        (",\"total_duplicate_packages\":", r.total_duplicate_packages),
        (",\"missing_integrity_count\":", r.missing_integrity_count),
        (",\"insecure_url_count\":", r.insecure_url_count),
        (",\"install_script_count\":", r.install_script_count),
        (",\"install_script_prod_count\":", r.install_script_prod_count),
        (",\"deprecated_count\":", r.deprecated_count),
        (",\"sbom_with_hashes\":", r.sbom_with_hashes),
        (",\"sbom_with_licenses\":", r.sbom_with_licenses),
    ];
    for (k, v) in summary_fields {
        w.kv_usize(k, v);
    }
    w.kv_f64_2(",\"amplification_ratio\":", r.amplification_ratio);
    w.kv_f64_2(",\"duplicate_overhead_pct\":", r.duplicate_overhead_pct);

    w.push_raw("},\"rule_counts\":{");
    for (idx, (code, &cnt)) in RULE_CODES.iter().zip(r.rule_counts.iter()).enumerate() {
        if idx > 0 {
            w.push_ch(',');
        }
        w.push_key(code);
        w.push_usize(cnt);
    }

    let lic_fields: [(&str, usize); 7] = [
        ("},\"licenses\":{\"permissive\":", r.licenses.permissive),
        (",\"weak_copyleft\":", r.licenses.weak_copyleft),
        (",\"strong_copyleft\":", r.licenses.strong_copyleft),
        (",\"custom_or_proprietary\":", r.licenses.custom_or_proprietary),
        (",\"unknown\":", r.licenses.unknown),
        (",\"strong_copyleft_prod\":", r.licenses.strong_copyleft_prod),
        (",\"lgpl_prod\":", r.licenses.lgpl_prod),
    ];
    for (k, v) in lic_fields {
        w.kv_usize(k, v);
    }
    w.push_raw(",\"top\":[");
    for (idx, (lic, cnt)) in r.licenses.top_licenses.iter().enumerate() {
        if idx > 0 {
            w.push_ch(',');
        }
        w.kv_str("{\"license\":", lic);
        w.kv_usize(",\"count\":", *cnt);
        w.push_ch('}');
    }

    w.push_raw("]},\"duplicates\":[");
    for (idx, &di) in dup_order.iter().enumerate() {
        let Some(d) = r.duplicates.get(di) else { continue; };
        if idx > 0 {
            w.push_ch(',');
        }
        w.kv_str("{\"name\":", &d.name);
        w.push_raw(",\"versions\":[");
        for (vi, v) in d.versions.iter().enumerate() {
            if vi > 0 {
                w.push_ch(',');
            }
            w.push_str(v);
        }
        w.kv_usize("],\"distinct_majors\":", d.distinct_majors);
        w.kv_bool(",\"is_major_split\":", d.is_major_split);
        w.kv_bool(",\"is_semver_breaking\":", d.is_semver_breaking);
        w.kv_usize(",\"instance_count\":", d.instance_count);
        w.kv_bool(",\"in_prod\":", d.in_prod);
        w.push_ch('}');
    }

    w.push_raw("],\"findings\":[");
    for (idx, &fi) in f_order.iter().enumerate() {
        let Some(f) = r.findings.get(fi) else { continue; };
        if idx > 0 {
            w.push_ch(',');
        }
        w.kv_str("{\"rule\":", f.rule);
        w.kv_str(",\"severity\":", f.severity.as_str());
        w.kv_str(",\"package\":", &f.package);
        w.kv_str(",\"version\":", &f.version);
        w.kv_bool(",\"is_dev\":", f.is_dev);
        w.kv_str(",\"message\":", &f.message);
        w.push_ch('}');
    }
    w.push_raw("]}");
    w.into_string()
}

pub fn format_error_json(msg: &str) -> String {
    let mut w = JsonWriter::with_capacity(96);
    w.kv_str("{\"ok\":false,\"error\":", msg);
    w.push_ch('}');
    w.into_string()
}
