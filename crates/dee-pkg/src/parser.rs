//! Zero-crate multi-ecosystem lockfile auto-detector and parsers.
//! Compact unified JSON/JSONC + TOML + PEP 508 parsers hitting <25 KiB gz no_std WASM.
#![forbid(unsafe_code)]

use alloc::string::String;
use alloc::vec::Vec;

use crate::util::{
    bytes_find, bytes_rfind, contains_ascii_ci, ends_with_ascii, eq_ascii_ci, find_any_byte,
    has_any_substr, is_pinned_git_sha, next_line, push_slice, push_u64_to_string, set_slice,
    sort_strings_dedup, sorted_str_index, starts_with_any_ci, starts_with_ascii_ci, str_contains,
    str_find_byte, str_rfind_byte, strip_prefix_bytes, sub_str, trim_ascii,
};

const MAX_JSON_DEPTH: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ecosystem {
    Npm,
    Pnpm,
    Cargo,
    Bun,
    Uv,
    Pip,
}

impl Ecosystem {
    pub fn as_str(self) -> &'static str {
        match self {
            Ecosystem::Npm => "npm",
            Ecosystem::Pnpm => "pnpm",
            Ecosystem::Cargo => "cargo",
            Ecosystem::Bun => "bun",
            Ecosystem::Uv => "uv",
            Ecosystem::Pip => "pip",
        }
    }

    pub fn purl_type(self) -> &'static str {
        match self {
            Ecosystem::Npm | Ecosystem::Pnpm | Ecosystem::Bun => "npm",
            Ecosystem::Cargo => "cargo",
            Ecosystem::Uv | Ecosystem::Pip => "pypi",
        }
    }

    pub fn purl_scheme(self) -> &'static str {
        match self {
            Ecosystem::Npm | Ecosystem::Pnpm | Ecosystem::Bun => "pkg:npm",
            Ecosystem::Cargo => "pkg:cargo",
            Ecosystem::Uv | Ecosystem::Pip => "pkg:pypi",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockFormat {
    PackageLockV1,
    PackageLockV2,
    PackageLockV3,
    PnpmLockV6,
    PnpmLockV9,
    PnpmLock,
    CargoLockV3,
    CargoLockV4,
    CargoLock,
    BunLock,
    UvLock,
    RequirementsTxt,
}

impl LockFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            LockFormat::PackageLockV1 => "package-lock.json (v1)",
            LockFormat::PackageLockV2 => "package-lock.json (v2)",
            LockFormat::PackageLockV3 => "package-lock.json (v3)",
            LockFormat::PnpmLockV6 => "pnpm-lock.yaml (v6)",
            LockFormat::PnpmLockV9 => "pnpm-lock.yaml (v9)",
            LockFormat::PnpmLock => "pnpm-lock.yaml",
            LockFormat::CargoLockV3 => "Cargo.lock (v3)",
            LockFormat::CargoLockV4 => "Cargo.lock (v4)",
            LockFormat::CargoLock => "Cargo.lock",
            LockFormat::BunLock => "bun.lock (JSONC)",
            LockFormat::UvLock => "uv.lock",
            LockFormat::RequirementsTxt => "requirements.txt",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    Registry,
    Git,
    HttpTarball,
    Local,
    Unknown,
}

pub struct Package {
    pub name: String,
    pub version: String,
    pub ecosystem: Ecosystem,
    pub resolved: String,
    pub integrity: String,
    pub license: String,
    pub is_dev: bool,
    pub is_optional: bool,
    pub is_local: bool,
    pub has_install_script: bool,
    pub deprecated: String,
    pub unpinned_spec: String,
    pub source_kind: SourceKind,
}

impl Package {
    #[inline(never)]
    fn new(ecosystem: Ecosystem, source_kind: SourceKind, is_local: bool) -> Self {
        Self {
            name: String::new(),
            version: String::new(),
            ecosystem,
            resolved: String::new(),
            integrity: String::new(),
            license: String::new(),
            is_dev: false,
            is_optional: false,
            is_local,
            has_install_script: false,
            deprecated: String::new(),
            unpinned_spec: String::new(),
            source_kind,
        }
    }
}

pub struct ParsedLockfile {
    pub format: LockFormat,
    pub ecosystem: Ecosystem,
    pub lockfile_version: String,
    pub project_name: String,
    pub direct_prod_count: usize,
    pub direct_dev_count: usize,
    pub workspace_count: usize,
    pub packages: Vec<Package>,
    pub extra_insecure_urls: Vec<String>,
}

impl ParsedLockfile {
    fn empty(format: LockFormat, ecosystem: Ecosystem) -> Self {
        Self {
            format,
            ecosystem,
            lockfile_version: String::new(),
            project_name: String::new(),
            direct_prod_count: 0,
            direct_dev_count: 0,
            workspace_count: 0,
            packages: Vec::new(),
            extra_insecure_urls: Vec::new(),
        }
    }
}

struct ParseState {
    out: ParsedLockfile,
    direct_prod: Vec<String>,
    direct_dev: Vec<String>,
    bun_edges: Vec<(String, String)>,
    lock_ver_num: u64,
    has_packages_map: bool,
}

impl ParseState {
    fn new(format: LockFormat, ecosystem: Ecosystem) -> Self {
        Self {
            out: ParsedLockfile::empty(format, ecosystem),
            direct_prod: Vec::new(),
            direct_dev: Vec::new(),
            bun_edges: Vec::new(),
            lock_ver_num: 0,
            has_packages_map: false,
        }
    }

    fn finalize_directs(&mut self) {
        sort_strings_dedup(&mut self.direct_prod);
        sort_strings_dedup(&mut self.direct_dev);
        let mut dev_only = 0usize;
        for d in &self.direct_dev {
            if sorted_str_index(&self.direct_prod, d).is_none() {
                dev_only += 1;
            }
        }
        self.out.direct_prod_count = self.direct_prod.len();
        self.out.direct_dev_count = dev_only;
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ParseError {
    pub message: &'static str,
}

impl ParseError {
    #[inline]
    pub const fn new(message: &'static str) -> Self {
        Self { message }
    }
}

fn strip_utf8_bom(data: &[u8]) -> &[u8] {
    if data.starts_with(&[0xEF, 0xBB, 0xBF]) {
        data.get(3..).unwrap_or(data)
    } else {
        data
    }
}

fn basename(path: &str) -> &str {
    let b = path.as_bytes();
    let mut i = b.len();
    while i > 0 {
        i -= 1;
        if matches!(b.get(i), Some(b'/' | b'\\')) {
            return sub_str(path, i + 1, b.len());
        }
    }
    path
}

const ERR_IN: ParseError = ParseError::new("invalid input");
const ERR_UTF8: ParseError = ParseError::new("invalid UTF-8");
const ERR_JSON: ParseError = ParseError::new("invalid JSON");

pub fn detect_format(filename_hint: &str, raw: &[u8]) -> Result<LockFormat, ParseError> {
    let data = strip_utf8_bom(raw);
    if data.is_empty() || data.get(..data.len().min(4096)).unwrap_or(data).iter().any(|&b| b == 0) {
        return Err(ERR_IN);
    }
    let text = core::str::from_utf8(data).map_err(|_| ERR_UTF8)?;
    let trimmed = trim_ascii(text);
    if trimmed.is_empty() {
        return Err(ERR_IN);
    }

    let is_json = starts_with_any_ci(trimmed, &["{", "//", "/*"]);
    let head = sub_str(trimmed, 0, trimmed.len().min(8192));
    let is_pnpm = !is_json
        && str_contains(head, "lockfileVersion:")
        && has_any_substr(text, &["packages:", "importers:", "dependencies:", "devDependencies:"]);
    let has_toml = !is_pnpm && has_any_substr(text, &["[[package]]", "version ="]);
    let base = basename(filename_hint);
    let hint_fmt = if eq_ascii_ci(base, "bun.lock") || ends_with_ascii(base, ".bun.lock") {
        Some((is_json, LockFormat::BunLock))
    } else if eq_ascii_ci(base, "pnpm-lock.yaml") || eq_ascii_ci(base, "pnpm-lock.yml") {
        Some((is_pnpm, LockFormat::PnpmLock))
    } else if eq_ascii_ci(base, "package-lock.json") || eq_ascii_ci(base, "npm-shrinkwrap.json") {
        Some((trimmed.as_bytes().first() == Some(&b'{'), LockFormat::PackageLockV3))
    } else if eq_ascii_ci(base, "uv.lock") {
        Some((has_toml, LockFormat::UvLock))
    } else if eq_ascii_ci(base, "Cargo.lock") {
        Some((has_toml, LockFormat::CargoLock))
    } else if (starts_with_ascii_ci(base, "requirements") && ends_with_ascii(base, ".txt"))
        || ends_with_ascii(base, ".req")
    {
        Some((true, LockFormat::RequirementsTxt))
    } else {
        None
    };
    if let Some((ok, fmt)) = hint_fmt {
        return if ok { Ok(fmt) } else { Err(ERR_IN) };
    }

    if is_json {
        if str_contains(head, "\"workspaces\"")
            && has_any_substr(
                head,
                &["\"configVersion\"", "\"lockfileVersion\": 1", "\"lockfileVersion\": 0", ": [\""],
            )
        {
            return Ok(LockFormat::BunLock);
        }
        return if has_any_substr(head, &["\"lockfileVersion\"", "\"packages\"", "\"dependencies\""]) {
            Ok(LockFormat::PackageLockV3)
        } else {
            Err(ERR_IN)
        };
    }
    if is_pnpm {
        return Ok(LockFormat::PnpmLock);
    }
    if has_toml {
        return Ok(if has_any_substr(head, &["requires-python", "revision =", "source = {"])
            || has_any_substr(text, &["wheels = [", "sdist = {"])
        {
            LockFormat::UvLock
        } else {
            LockFormat::CargoLock
        });
    }
    if looks_like_requirements(trimmed) {
        return Ok(LockFormat::RequirementsTxt);
    }
    Err(ParseError::new("unrecognized format"))
}

fn looks_like_requirements(mut rest: &str) -> bool {
    let mut valid = 0usize;
    let mut checked = 0usize;
    while let Some(raw) = next_line(&mut rest) {
        let line = trim_ascii(raw);
        if line.is_empty() || line.as_bytes().first() == Some(&b'#') {
            continue;
        }
        checked += 1;
        if starts_with_any_ci(line, &["-r ", "-e ", "--", "git+", "http://", "https://"])
            || (line.as_bytes().first().is_some_and(|c| c.is_ascii_alphabetic())
                && (has_any_substr(line, &["==", ">=", "<=", "~=", "!=", " @ "])
                    || line
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))))
        {
            valid += 1;
        }
        if checked >= 8 {
            break;
        }
    }
    valid > 0 && valid * 2 >= checked
}

pub fn parse_lockfile(filename_hint: &str, raw: &[u8]) -> Result<ParsedLockfile, ParseError> {
    let fmt = detect_format(filename_hint, raw)?;
    let data = strip_utf8_bom(raw);
    let eco = match fmt {
        LockFormat::PackageLockV1 | LockFormat::PackageLockV2 | LockFormat::PackageLockV3 => {
            Ecosystem::Npm
        }
        LockFormat::PnpmLockV6 | LockFormat::PnpmLockV9 | LockFormat::PnpmLock => Ecosystem::Pnpm,
        LockFormat::BunLock => Ecosystem::Bun,
        LockFormat::CargoLockV3 | LockFormat::CargoLockV4 | LockFormat::CargoLock => {
            Ecosystem::Cargo
        }
        LockFormat::UvLock => Ecosystem::Uv,
        LockFormat::RequirementsTxt => Ecosystem::Pip,
    };
    let mut st = ParseState::new(fmt, eco);
    match eco {
        Ecosystem::Npm => {
            let mut c = JsonCursor::new(data, false);
            parse_npm_root(&mut c, &mut st)?;
            st.out.format = match st.lock_ver_num {
                1 => LockFormat::PackageLockV1,
                2 => LockFormat::PackageLockV2,
                _ => LockFormat::PackageLockV3,
            };
            push_u64_to_string(
                &mut st.out.lockfile_version,
                if st.lock_ver_num == 0 { 3 } else { st.lock_ver_num },
            );
            st.finalize_directs();
        }
        Ecosystem::Pnpm => parse_pnpm_lock(data, &mut st)?,
        Ecosystem::Bun => {
            st.lock_ver_num = 1;
            let mut c = JsonCursor::new(data, true);
            parse_bun_root(&mut c, &mut st)?;
            st.finalize_directs();
            if st.out.direct_dev_count > 0 && !st.out.packages.is_empty() {
                tag_dev_packages(&mut st.out.packages, &st.direct_prod, &mut st.bun_edges);
            }
            push_u64_to_string(&mut st.out.lockfile_version, st.lock_ver_num);
        }
        Ecosystem::Cargo | Ecosystem::Uv => parse_toml_lock(data, eco == Ecosystem::Uv, &mut st)?,
        Ecosystem::Pip => parse_requirements_txt(data, &mut st.out)?,
    }
    Ok(st.out)
}

// ============================================================================
// Compact Zero-Crate JSON / JSONC Scanner
// ============================================================================

struct JsonCursor<'a> {
    b: &'a [u8],
    i: usize,
    jsonc: bool,
}

impl<'a> JsonCursor<'a> {
    fn new(b: &'a [u8], jsonc: bool) -> Self {
        Self { b, i: 0, jsonc }
    }

    #[inline]
    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    fn skip_ws(&mut self) -> Result<(), ParseError> {
        loop {
            while let Some(c) = self.peek() {
                if matches!(c, b' ' | b'\t' | b'\n' | b'\r') {
                    self.i += 1;
                } else {
                    break;
                }
            }
            if !self.jsonc || self.peek() != Some(b'/') {
                return Ok(());
            }
            match self.b.get(self.i + 1) {
                Some(&b'/') => {
                    self.i += 2;
                    while let Some(c) = self.peek() {
                        if c == b'\n' {
                            break;
                        }
                        self.i += 1;
                    }
                }
                Some(&b'*') => {
                    self.i += 2;
                    while self.i + 1 < self.b.len() {
                        if self.b.get(self.i..self.i + 2) == Some(b"*/") {
                            self.i += 2;
                            return self.skip_ws();
                        }
                        self.i += 1;
                    }
                    return Err(ERR_JSON);
                }
                _ => return Ok(()),
            }
        }
    }

    fn expect_byte(&mut self, expected: u8) -> Result<(), ParseError> {
        self.skip_ws()?;
        if self.peek() == Some(expected) {
            self.i += 1;
            Ok(())
        } else {
            Err(ERR_JSON)
        }
    }

    fn next_sep(&mut self, first: &mut bool, close: u8) -> Result<bool, ParseError> {
        self.skip_ws()?;
        if *first {
            *first = false;
            if self.peek() == Some(close) {
                self.i += 1;
                return Ok(false);
            }
            return Ok(true);
        }
        match self.peek() {
            Some(b',') => {
                self.i += 1;
                self.skip_ws()?;
                if self.jsonc && self.peek() == Some(close) {
                    self.i += 1;
                    return Ok(false);
                }
                Ok(true)
            }
            Some(c) if c == close => {
                self.i += 1;
                Ok(false)
            }
            _ => Err(ERR_JSON),
        }
    }

    fn skip_quoted(&mut self) -> Result<(usize, usize), ParseError> {
        self.expect_byte(b'"')?;
        let start = self.i;
        while let Some(c) = self.peek() {
            if c == b'"' {
                let end = self.i;
                self.i += 1;
                return Ok((start, end));
            }
            if c == b'\\' {
                self.i += 1;
                if self.i >= self.b.len() {
                    return Err(ERR_JSON);
                }
            }
            self.i += 1;
        }
        Err(ERR_JSON)
    }

    fn next_obj_key_raw(&mut self, first: &mut bool) -> Result<Option<&'a str>, ParseError> {
        if !self.next_sep(first, b'}')? {
            return Ok(None);
        }
        let (start, end) = self.skip_quoted()?;
        let s = core::str::from_utf8(self.b.get(start..end).unwrap_or(&[])).map_err(|_| ERR_UTF8)?;
        self.expect_byte(b':')?;
        Ok(Some(s))
    }

    fn parse_hex4(&mut self) -> Result<u32, ParseError> {
        let end = self.i.checked_add(4).ok_or(ERR_JSON)?;
        let sl = self.b.get(self.i..end).ok_or(ERR_JSON)?;
        self.i = end;
        let mut v: u32 = 0;
        for &hb in sl {
            let d = match hb {
                b'0'..=b'9' => (hb - b'0') as u32,
                b'a'..=b'f' => (hb - b'a' + 10) as u32,
                b'A'..=b'F' => (hb - b'A' + 10) as u32,
                _ => return Err(ERR_JSON),
            };
            v = (v << 4) | d;
        }
        Ok(v)
    }

    fn read_string_into(&mut self, out: &mut String) -> Result<(), ParseError> {
        self.expect_byte(b'"')?;
        out.clear();
        let mut seg = self.i;
        while let Some(c) = self.peek() {
            if c == b'"' || c == b'\\' {
                if self.i > seg {
                    let s = core::str::from_utf8(self.b.get(seg..self.i).unwrap_or(&[]))
                        .map_err(|_| ERR_UTF8)?;
                    out.push_str(s);
                }
                self.i += 1;
                if c == b'"' {
                    return Ok(());
                }
                let esc = *self.b.get(self.i).ok_or(ERR_JSON)?;
                self.i += 1;
                match esc {
                    b'"' | b'\\' | b'/' => out.push(esc as char),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let v = self.parse_hex4()?;
                        let ch = if (0xD800..=0xDBFF).contains(&v) {
                            let next_end = self.i.checked_add(2).ok_or(ERR_JSON)?;
                            if self.b.get(self.i..next_end) != Some(b"\\u") {
                                return Err(ERR_JSON);
                            }
                            self.i = next_end;
                            let lo = self.parse_hex4()?;
                            if !(0xDC00..=0xDFFF).contains(&lo) {
                                return Err(ERR_JSON);
                            }
                            let cp = 0x10000 + ((v - 0xD800) << 10) + (lo - 0xDC00);
                            char::from_u32(cp).ok_or(ERR_JSON)?
                        } else if (0xDC00..=0xDFFF).contains(&v) {
                            return Err(ERR_JSON);
                        } else {
                            char::from_u32(v).ok_or(ERR_JSON)?
                        };
                        out.push(ch);
                    }
                    _ => return Err(ERR_JSON),
                }
                seg = self.i;
                continue;
            }
            if c < 0x20 {
                return Err(ERR_JSON);
            }
            self.i += 1;
        }
        Err(ERR_JSON)
    }

    fn read_opt_str_into(&mut self, depth: usize, dst: &mut String) -> Result<(), ParseError> {
        self.skip_ws()?;
        if self.peek() == Some(b'"') {
            self.read_string_into(dst)
        } else {
            self.skip_value(depth)
        }
    }

    fn read_bool(&mut self) -> Result<bool, ParseError> {
        self.skip_ws()?;
        let rest = self.b.get(self.i..).unwrap_or(&[]);
        if rest.starts_with(b"true") {
            self.i += 4;
            Ok(true)
        } else if rest.starts_with(b"false") {
            self.i += 5;
            Ok(false)
        } else {
            Err(ERR_JSON)
        }
    }

    fn read_u64(&mut self) -> Result<u64, ParseError> {
        self.skip_ws()?;
        let start = self.i;
        let mut v: u64 = 0;
        while let Some(c) = self.peek() {
            if !c.is_ascii_digit() {
                break;
            }
            v = v.saturating_mul(10).saturating_add((c - b'0') as u64);
            self.i += 1;
        }
        if self.i == start {
            return Err(ERR_JSON);
        }
        Ok(v)
    }

    fn skip_value(&mut self, depth: usize) -> Result<(), ParseError> {
        if depth > MAX_JSON_DEPTH {
            return Err(ERR_JSON);
        }
        self.skip_ws()?;
        let rest = self.b.get(self.i..).unwrap_or(&[]);
        match rest.first().copied() {
            Some(b'"') => self.skip_quoted().map(|_| ()),
            Some(b'{') => {
                self.i += 1;
                let mut first = true;
                while self.next_obj_key_raw(&mut first)?.is_some() {
                    self.skip_value(depth + 1)?;
                }
                Ok(())
            }
            Some(b'[') => {
                self.i += 1;
                let mut first = true;
                while self.next_sep(&mut first, b']')? {
                    self.skip_value(depth + 1)?;
                }
                Ok(())
            }
            Some(b't') if rest.starts_with(b"true") => {
                self.i += 4;
                Ok(())
            }
            Some(b'f') if rest.starts_with(b"false") => {
                self.i += 5;
                Ok(())
            }
            Some(b'n') if rest.starts_with(b"null") => {
                self.i += 4;
                Ok(())
            }
            Some(c) if c == b'-' || c.is_ascii_digit() => {
                while let Some(ch) = self.peek() {
                    if ch.is_ascii_digit() || matches!(ch, b'-' | b'+' | b'.' | b'e' | b'E') {
                        self.i += 1;
                    } else {
                        break;
                    }
                }
                Ok(())
            }
            _ => Err(ERR_JSON),
        }
    }

    fn read_object_keys_into(&mut self, depth: usize, out: &mut Vec<String>) -> Result<(), ParseError> {
        self.skip_ws()?;
        if self.peek() != Some(b'{') {
            return self.skip_value(depth);
        }
        if depth > MAX_JSON_DEPTH {
            return Err(ERR_JSON);
        }
        self.i += 1;
        let mut first = true;
        while let Some(k) = self.next_obj_key_raw(&mut first)? {
            self.skip_value(depth + 1)?;
            push_slice(out, k);
        }
        Ok(())
    }

    fn read_license_into(&mut self, depth: usize, dst: &mut String) -> Result<(), ParseError> {
        self.skip_ws()?;
        match self.peek() {
            Some(b'"') => self.read_string_into(dst)?,
            Some(b'[') => {
                self.i += 1;
                dst.clear();
                let mut item = String::new();
                let mut first = true;
                while self.next_sep(&mut first, b']')? {
                    item.clear();
                    self.read_license_into(depth + 1, &mut item)?;
                    if !item.is_empty() {
                        if !dst.is_empty() {
                            dst.push_str(" OR ");
                        }
                        dst.push_str(&item);
                    }
                }
            }
            Some(b'{') => {
                self.i += 1;
                let mut first = true;
                while let Some(k) = self.next_obj_key_raw(&mut first)? {
                    if k == "type" {
                        self.read_opt_str_into(depth + 1, dst)?;
                    } else {
                        self.skip_value(depth + 1)?;
                    }
                }
            }
            _ => self.skip_value(depth + 1)?,
        }
        Ok(())
    }
}

// ============================================================================
// 1. npm package-lock.json (v1, v2, v3)
// ============================================================================

fn classify_npm_source(resolved: &str, is_local: bool) -> SourceKind {
    if is_local || starts_with_ascii_ci(resolved, "file:") {
        SourceKind::Local
    } else if resolved.is_empty() {
        SourceKind::Registry
    } else if starts_with_any_ci(resolved, &["git+", "git://", "github:", "ssh://"])
        || contains_ascii_ci(resolved, ".git")
    {
        SourceKind::Git
    } else if str_contains(resolved, "/-/")
        || contains_ascii_ci(resolved, "registry.npmjs.org")
        || contains_ascii_ci(resolved, "registry.yarnpkg.com")
    {
        SourceKind::Registry
    } else if starts_with_any_ci(resolved, &["http://", "https://"]) {
        SourceKind::HttpTarball
    } else {
        SourceKind::Unknown
    }
}

pub fn sorted_pkg_indices(pkgs: &[Package]) -> Vec<usize> {
    crate::util::sorted_indices(pkgs.len(), &|a, b| {
        let (Some(pa), Some(pb)) = (pkgs.get(a), pkgs.get(b)) else {
            return core::cmp::Ordering::Equal;
        };
        pa.name.cmp(&pb.name).then_with(|| pa.version.cmp(&pb.version))
    })
}

fn finish_js_pkg(pkg: &mut Package, is_link: bool) {
    pkg.is_local = is_link || starts_with_ascii_ci(&pkg.resolved, "file:");
    if pkg.source_kind != SourceKind::Git || pkg.is_local {
        pkg.source_kind = classify_npm_source(&pkg.resolved, pkg.is_local);
    }
    if pkg.version == "latest" || pkg.version == "*" {
        set_slice(&mut pkg.unpinned_spec, if pkg.version == "*" { "*" } else { "latest" });
    }
}

#[cfg_attr(target_arch = "wasm32", inline(never))]
fn parse_npm_root(c: &mut JsonCursor<'_>, st: &mut ParseState) -> Result<(), ParseError> {
    c.expect_byte(b'{')?;
    let mut first = true;
    while let Some(key) = c.next_obj_key_raw(&mut first)? {
        match key {
            "name" => c.read_opt_str_into(1, &mut st.out.project_name)?,
            "lockfileVersion" => st.lock_ver_num = c.read_u64()?,
            "packages" => {
                st.has_packages_map = true;
                st.out.packages.clear();
                parse_npm_packages_map(c, st)?;
            }
            "dependencies" if !st.has_packages_map => parse_npm_v1_deps(c, 1, st)?,
            _ => c.skip_value(1)?,
        }
    }
    Ok(())
}

fn read_js_ws_deps(c: &mut JsonCursor<'_>, is_root: bool, st: &mut ParseState) -> Result<(), ParseError> {
    c.expect_byte(b'{')?;
    let mut ff = true;
    while let Some(fk) = c.next_obj_key_raw(&mut ff)? {
        match fk {
            "name" if is_root && st.out.project_name.is_empty() => {
                c.read_opt_str_into(3, &mut st.out.project_name)?;
            }
            "dependencies" | "optionalDependencies" => {
                c.read_object_keys_into(3, &mut st.direct_prod)?;
            }
            "devDependencies" => c.read_object_keys_into(3, &mut st.direct_dev)?,
            _ => c.skip_value(3)?,
        }
    }
    Ok(())
}

fn parse_npm_packages_map(c: &mut JsonCursor<'_>, st: &mut ParseState) -> Result<(), ParseError> {
    c.expect_byte(b'{')?;
    let mut fp = true;
    while let Some(pkg_path) = c.next_obj_key_raw(&mut fp)? {
        let is_root = pkg_path.is_empty();
        let is_rel_local = starts_with_any_ci(pkg_path, &["../", "./"]);
        let nm_pos = bytes_rfind(pkg_path.as_bytes(), b"node_modules/");
        let is_ws = !is_root && !is_rel_local && nm_pos.is_none();

        if is_root || is_ws {
            if is_ws {
                st.out.workspace_count += 1;
            }
            read_js_ws_deps(c, is_root, st)?;
        } else {
            c.expect_byte(b'{')?;
            st.out.packages.push(Package::new(Ecosystem::Npm, SourceKind::Registry, false));
            let Some(pkg) = st.out.packages.last_mut() else { continue; };
            let mut is_link = false;
            let mut ff = true;
            while let Some(fk) = c.next_obj_key_raw(&mut ff)? {
                match fk {
                    "name" => c.read_opt_str_into(3, &mut pkg.name)?,
                    "version" => c.read_opt_str_into(3, &mut pkg.version)?,
                    "resolved" => c.read_opt_str_into(3, &mut pkg.resolved)?,
                    "integrity" => c.read_opt_str_into(3, &mut pkg.integrity)?,
                    "license" => c.read_license_into(3, &mut pkg.license)?,
                    "dev" => pkg.is_dev |= c.read_bool()?,
                    "devOptional" => {
                        if c.read_bool()? {
                            pkg.is_dev = true;
                            pkg.is_optional = true;
                        }
                    }
                    "optional" => pkg.is_optional |= c.read_bool()?,
                    "link" | "inBundle" | "bundled" => is_link |= c.read_bool()?,
                    "hasInstallScript" => pkg.has_install_script |= c.read_bool()?,
                    "deprecated" => {
                        c.skip_ws()?;
                        if c.peek() == Some(b'"') {
                            c.read_string_into(&mut pkg.deprecated)?;
                        } else if c.peek() == Some(b't') {
                            let _ = c.read_bool()?;
                            set_slice(&mut pkg.deprecated, "deprecated");
                        } else {
                            c.skip_value(3)?;
                        }
                    }
                    _ => c.skip_value(3)?,
                }
            }
            if pkg.name.is_empty() {
                let inferred = match nm_pos {
                    Some(pos) => sub_str(pkg_path, pos + 13, pkg_path.len()),
                    None => pkg_path,
                };
                set_slice(&mut pkg.name, inferred);
            }
            finish_js_pkg(pkg, is_link || is_rel_local);
        }
    }
    Ok(())
}

fn parse_npm_v1_deps(c: &mut JsonCursor<'_>, depth: usize, st: &mut ParseState) -> Result<(), ParseError> {
    if depth > MAX_JSON_DEPTH {
        return Err(ERR_JSON);
    }
    c.expect_byte(b'{')?;
    let mut fp = true;
    while let Some(pkg_name) = c.next_obj_key_raw(&mut fp)? {
        c.expect_byte(b'{')?;
        let mut pkg = Package::new(Ecosystem::Npm, SourceKind::Registry, false);
        set_slice(&mut pkg.name, pkg_name);
        let mut is_bundled = false;
        let mut ff = true;
        while let Some(fk) = c.next_obj_key_raw(&mut ff)? {
            match fk {
                "version" => c.read_opt_str_into(depth + 2, &mut pkg.version)?,
                "resolved" => c.read_opt_str_into(depth + 2, &mut pkg.resolved)?,
                "integrity" => c.read_opt_str_into(depth + 2, &mut pkg.integrity)?,
                "dev" => pkg.is_dev = c.read_bool()?,
                "optional" => pkg.is_optional = c.read_bool()?,
                "bundled" => is_bundled = c.read_bool()?,
                "dependencies" => parse_npm_v1_deps(c, depth + 2, st)?,
                _ => c.skip_value(depth + 2)?,
            }
        }
        if depth == 1 {
            push_slice(if pkg.is_dev { &mut st.direct_dev } else { &mut st.direct_prod }, pkg_name);
        }
        finish_js_pkg(&mut pkg, is_bundled);
        st.out.packages.push(pkg);
    }
    Ok(())
}

// ============================================================================
// 2. bun.lock (JSONC)
// ============================================================================

const LOCAL_PFX: &[&str] = &["workspace:", "file:", "link:"];
const URL_PFX: &[&str] = &["http://", "https://", "git+", "git://", "github.com/", "github:", "file:"];

fn split_bun_spec<'a>(spec: &'a str, fallback_key: &'a str) -> (&'a str, &'a str, bool) {
    let bytes = spec.as_bytes();
    let mut i = bytes.len();
    while i > 1 {
        i -= 1;
        if bytes.get(i) == Some(&b'@') {
            let name = sub_str(spec, 0, i);
            let ver = sub_str(spec, i + 1, bytes.len());
            if let Some(real) = strip_prefix_bytes(ver, "npm:") {
                return split_bun_spec(real, fallback_key);
            }
            return (name, ver, starts_with_any_ci(ver, LOCAL_PFX));
        }
    }
    let clean = match str_rfind_byte(fallback_key, b'/') {
        Some(idx)
            if !fallback_key.as_bytes().starts_with(b"@")
                || str_find_byte(sub_str(fallback_key, 0, idx), b'/').is_some() =>
        {
            sub_str(fallback_key, idx + 1, fallback_key.len())
        }
        _ => fallback_key,
    };
    (clean, "", false)
}

#[cfg_attr(target_arch = "wasm32", inline(never))]
fn parse_bun_root(c: &mut JsonCursor<'_>, st: &mut ParseState) -> Result<(), ParseError> {
    c.expect_byte(b'{')?;
    let mut first = true;
    while let Some(key) = c.next_obj_key_raw(&mut first)? {
        match key {
            "lockfileVersion" => st.lock_ver_num = c.read_u64()?,
            "workspaces" => {
                c.expect_byte(b'{')?;
                let mut fw = true;
                while let Some(ws_key) = c.next_obj_key_raw(&mut fw)? {
                    if !ws_key.is_empty() {
                        st.out.workspace_count += 1;
                    }
                    read_js_ws_deps(c, ws_key.is_empty(), st)?;
                }
            }
            "packages" => parse_bun_packages(c, st)?,
            _ => c.skip_value(1)?,
        }
    }
    Ok(())
}

fn parse_bun_packages(c: &mut JsonCursor<'_>, st: &mut ParseState) -> Result<(), ParseError> {
    c.expect_byte(b'{')?;
    let mut fp = true;
    let mut tmp_deps: Vec<String> = Vec::new();
    let mut raw_spec = String::new();
    while let Some(pkg_key) = c.next_obj_key_raw(&mut fp)? {
        c.expect_byte(b'[')?;
        st.out.packages.push(Package::new(Ecosystem::Bun, SourceKind::Registry, false));
        let Some(pkg) = st.out.packages.last_mut() else { continue; };
        let mut is_bundled = false;
        let mut idx = 0usize;
        let mut fa = true;
        tmp_deps.clear();
        raw_spec.clear();
        while c.next_sep(&mut fa, b']')? {
            c.skip_ws()?;
            match (idx, c.peek()) {
                (0, Some(b'"')) => c.read_string_into(&mut raw_spec)?,
                (1, Some(b'"')) => c.read_string_into(&mut pkg.resolved)?,
                (1 | 2, Some(b'{')) => {
                    c.i += 1;
                    let mut fm = true;
                    while let Some(mk) = c.next_obj_key_raw(&mut fm)? {
                        match mk {
                            "dependencies" | "optionalDependencies" => {
                                c.read_object_keys_into(4, &mut tmp_deps)?;
                            }
                            "bundled" => is_bundled |= c.read_bool()?,
                            _ => c.skip_value(4)?,
                        }
                    }
                }
                (2 | 3, Some(b'"')) => c.read_string_into(&mut pkg.integrity)?,
                _ => c.skip_value(3)?,
            }
            idx += 1;
        }
        let (name, version, is_ws) = split_bun_spec(&raw_spec, pkg_key);
        if pkg.resolved.is_empty() && starts_with_any_ci(version, URL_PFX) {
            set_slice(&mut pkg.resolved, version);
        }
        set_slice(&mut pkg.name, name);
        set_slice(&mut pkg.version, version);
        finish_js_pkg(pkg, is_ws || is_bundled);
        while let Some(d) = tmp_deps.pop() {
            push_edge(&mut st.bun_edges, &pkg.name, &d);
        }
    }
    Ok(())
}

fn tag_dev_packages(
    packages: &mut [Package],
    direct_prod: &[String],
    edges: &mut [(String, String)],
) {
    let mut prod: Vec<String> = direct_prod.to_vec();
    sort_strings_dedup(&mut prod);
    let mut active = edges.len();
    let mut newly: Vec<String> = Vec::new();
    loop {
        newly.clear();
        let mut i = 0;
        while i < active {
            let hit = match edges.get(i) {
                Some((src, dst)) if sorted_str_index(&prod, src).is_some() => {
                    if sorted_str_index(&prod, dst).is_none() {
                        newly.push(dst.clone());
                    }
                    true
                }
                _ => false,
            };
            if hit {
                active -= 1;
                if i < active {
                    if let Some((head, tail)) = edges.split_at_mut_checked(active) {
                        if let (Some(a), Some(b)) = (head.get_mut(i), tail.first_mut()) {
                            core::mem::swap(a, b);
                        }
                    }
                }
            } else {
                i += 1;
            }
        }
        if newly.is_empty() {
            break;
        }
        while let Some(x) = newly.pop() {
            prod.push(x);
        }
        sort_strings_dedup(&mut prod);
    }
    for pkg in packages.iter_mut() {
        if !pkg.is_local && sorted_str_index(&prod, &pkg.name).is_none() {
            pkg.is_dev = true;
        }
    }
}

// ============================================================================
// 2b. pnpm-lock.yaml (v6 & v9, including multi-doc v10)
// ============================================================================

fn unquote_slice(s: &str) -> &str {
    let t = trim_ascii(s);
    let b = t.as_bytes();
    if b.len() >= 2 && matches!(b.first(), Some(b'"' | b'\'')) && b.last() == b.first() {
        sub_str(t, 1, b.len() - 1)
    } else {
        t
    }
}

#[cfg_attr(target_arch = "wasm32", inline(never))]
fn push_edge(edges: &mut Vec<(String, String)>, src: &str, dst: &str) {
    edges.push((String::from(src), String::from(dst)));
}

fn split_yaml_kv(s: &str) -> Option<(&str, &str)> {
    let b = s.as_bytes();
    let first = *b.first()?;
    if first == b'\'' || first == b'"' {
        let mut i = 1;
        while let Some(&c) = b.get(i) {
            if c == first && b.get(i + 1) == Some(&b':') {
                return Some((sub_str(s, 1, i), trim_ascii(sub_str(s, i + 2, b.len()))));
            }
            i += if first == b'"' && c == b'\\' { 2 } else { 1 };
        }
        return None;
    }
    let mut i = 0;
    while let Some(&c) = b.get(i) {
        if c == b':' && b.get(i + 1).map_or(true, |x| *x == b' ' || *x == b'\t') {
            return Some((trim_ascii(sub_str(s, 0, i)), trim_ascii(sub_str(s, i + 1, b.len()))));
        }
        i += 1;
    }
    None
}

fn split_pnpm_pkg_key(raw: &str) -> (&str, &str, bool) {
    let mut k = raw;
    if k.as_bytes().first() == Some(&b'/') {
        k = sub_str(k, 1, k.len());
    }
    if let Some(p) = str_find_byte(k, b'(') {
        k = sub_str(k, 0, p);
    }
    if starts_with_any_ci(k, URL_PFX) {
        return ("", k, true);
    }
    let b = k.as_bytes();
    let mut i = if b.first() == Some(&b'@') { 1 } else { 0 };
    while let Some(&c) = b.get(i) {
        if c == b'@' {
            let name = sub_str(k, 0, i);
            let ver = sub_str(k, i + 1, b.len());
            if let Some(real) = strip_prefix_bytes(ver, "npm:") {
                return split_pnpm_pkg_key(real);
            }
            return (name, ver, false);
        }
        i += 1;
    }
    (k, "", false)
}

#[cfg_attr(target_arch = "wasm32", inline(never))]
fn dep_sec(k: &str) -> u8 {
    match k {
        "dependencies" | "optionalDependencies" => 1,
        "devDependencies" | "packageManagerDependencies" => 2,
        _ => 0,
    }
}

#[cfg_attr(target_arch = "wasm32", inline(never))]
fn apply_pnpm_res_kv(
    pkg: &mut Package,
    k: &str,
    raw_v: &str,
    is_local_res: &mut bool,
    git_commit: &mut String,
) {
    let v = unquote_slice(raw_v);
    match k {
        "integrity" => set_slice(&mut pkg.integrity, v),
        "tarball" => set_slice(&mut pkg.resolved, v),
        "directory" => *is_local_res = true,
        "type" => {
            if eq_ascii_ci(v, "directory") {
                *is_local_res = true;
            } else if eq_ascii_ci(v, "git") {
                pkg.source_kind = SourceKind::Git;
            }
        }
        "repo" => {
            pkg.source_kind = SourceKind::Git;
            set_slice(&mut pkg.resolved, v);
        }
        "commit" => set_slice(git_commit, v),
        _ => {}
    }
}

fn parse_pnpm_res_inline(
    val: &str,
    pkg: &mut Package,
    is_local_res: &mut bool,
    git_commit: &mut String,
) {
    let mut rem = trim_ascii(sub_str(val, 1, val.len().saturating_sub(1)));
    while !rem.is_empty() {
        let (part, next) = match str_find_byte(rem, b',') {
            Some(i) => (sub_str(rem, 0, i), sub_str(rem, i + 1, rem.len())),
            None => (rem, ""),
        };
        if let Some((rk, rv)) = split_yaml_kv(trim_ascii(part)) {
            apply_pnpm_res_kv(pkg, rk, rv, is_local_res, git_commit);
        }
        rem = trim_ascii(next);
    }
}

fn close_pnpm_pkg(
    st: &mut ParseState,
    has_open: &mut bool,
    cur_local: &mut bool,
    git_commit: &mut String,
) {
    if !*has_open {
        return;
    }
    if let Some(pkg) = st.out.packages.last_mut() {
        if !git_commit.is_empty()
            && !pkg.resolved.is_empty()
            && str_find_byte(&pkg.resolved, b'#').is_none()
        {
            pkg.resolved.push('#');
            pkg.resolved.push_str(git_commit);
        }
        if pkg.resolved.is_empty() && starts_with_any_ci(&pkg.version, URL_PFX) {
            pkg.resolved.push_str(&pkg.version);
        }
        if pkg.name.is_empty() && !pkg.resolved.is_empty() {
            set_slice(&mut pkg.name, extract_egg_or_repo_name(&pkg.resolved));
        }
        let is_loc = *cur_local
            || starts_with_any_ci(&pkg.version, LOCAL_PFX)
            || starts_with_any_ci(&pkg.resolved, LOCAL_PFX);
        finish_js_pkg(pkg, is_loc);
    }
    *has_open = false;
    *cur_local = false;
    git_commit.clear();
}

#[cfg_attr(target_arch = "wasm32", inline(never))]
fn parse_pnpm_lock(data: &[u8], st: &mut ParseState) -> Result<(), ParseError> {
    let mut rest = core::str::from_utf8(data).map_err(|_| ERR_UTF8)?;
    let mut sec: u8 = 0; // 0=Top/Skip, 1=importers, 2=packages, 3=snapshots, 4=root deps (v6)
    let mut sub_sec: u8 = 0;
    let mut saw_explicit_dev = false;
    let mut cur_local = false;
    let mut cur_commit = String::new();
    let mut has_open_pkg = false;
    let mut cur_snap = "";

    while let Some(raw_line) = next_line(&mut rest) {
        let stripped = strip_line_comment(raw_line, true);
        let b = stripped.as_bytes();
        let mut indent = 0usize;
        while b.get(indent) == Some(&b' ') {
            indent += 1;
        }
        let line = trim_ascii(sub_str(stripped, indent, b.len()));
        if line.is_empty() {
            continue;
        }
        if indent == 0 {
            close_pnpm_pkg(st, &mut has_open_pkg, &mut cur_local, &mut cur_commit);
            sub_sec = 0;
            cur_snap = "";
            if line == "---" || line == "..." {
                sec = 0;
                continue;
            }
            let Some((k, v)) = split_yaml_kv(line) else {
                sec = 0;
                continue;
            };
            match k {
                "lockfileVersion" => set_slice(&mut st.out.lockfile_version, unquote_slice(v)),
                "importers" => sec = 1,
                "packages" => sec = 2,
                "snapshots" => sec = 3,
                _ => {
                    sub_sec = dep_sec(k);
                    sec = if sub_sec > 0 { 4 } else { 0 };
                }
            }
            continue;
        }

        let Some((k, v)) = split_yaml_kv(line) else {
            continue;
        };
        match (sec, indent) {
            (1, 2) => {
                if k != "." && !k.is_empty() {
                    st.out.workspace_count += 1;
                }
                sub_sec = 0;
            }
            (1, 4) => sub_sec = dep_sec(k),
            (1, 6) | (4, 2) => {
                if sub_sec == 1 {
                    push_slice(&mut st.direct_prod, k);
                } else if sub_sec == 2 {
                    push_slice(&mut st.direct_dev, k);
                }
            }
            (2, 2) => {
                close_pnpm_pkg(st, &mut has_open_pkg, &mut cur_local, &mut cur_commit);
                st.out.packages.push(Package::new(Ecosystem::Pnpm, SourceKind::Registry, false));
                has_open_pkg = true;
                sub_sec = 0;
                let Some(pkg) = st.out.packages.last_mut() else { continue; };
                let (nm, ver, is_url) = split_pnpm_pkg_key(k);
                if is_url {
                    if starts_with_ascii_ci(ver, "github.com/") {
                        pkg.source_kind = SourceKind::Git;
                    }
                    set_slice(&mut pkg.resolved, ver);
                } else {
                    set_slice(&mut pkg.name, nm);
                    set_slice(&mut pkg.version, ver);
                }
            }
            (2, 4) if has_open_pkg => {
                sub_sec = 0;
                let Some(pkg) = st.out.packages.last_mut() else { continue; };
                let u = unquote_slice(v);
                match k {
                    "resolution" => {
                        if v.as_bytes().first() == Some(&b'{') {
                            parse_pnpm_res_inline(v, pkg, &mut cur_local, &mut cur_commit);
                        } else {
                            sub_sec = 1;
                        }
                    }
                    "name" if !u.is_empty() => set_slice(&mut pkg.name, u),
                    "version" if !u.is_empty() => set_slice(&mut pkg.version, u),
                    "dev" => {
                        saw_explicit_dev = true;
                        pkg.is_dev = eq_ascii_ci(u, "true");
                    }
                    "optional" => pkg.is_optional |= eq_ascii_ci(u, "true"),
                    "requiresBuild" | "hasInstallScript" => {
                        pkg.has_install_script |= eq_ascii_ci(u, "true");
                    }
                    "deprecated" if !u.is_empty() && !eq_ascii_ci(u, "false") => {
                        set_slice(&mut pkg.deprecated, u);
                    }
                    "license" if !u.is_empty() => set_slice(&mut pkg.license, u),
                    _ if dep_sec(k) == 1 => sub_sec = 2,
                    _ => {}
                }
            }
            (2, 6) if has_open_pkg => {
                if let Some(pkg) = st.out.packages.last_mut() {
                    if sub_sec == 1 {
                        apply_pnpm_res_kv(pkg, k, v, &mut cur_local, &mut cur_commit);
                    } else if sub_sec == 2 && !pkg.name.is_empty() {
                        push_edge(&mut st.bun_edges, &pkg.name, k);
                    }
                }
            }
            (3, 2) => {
                cur_snap = split_pnpm_pkg_key(k).0;
                sub_sec = 0;
            }
            (3, 4) => sub_sec = if dep_sec(k) == 1 { 1 } else { 0 },
            (3, 6) if sub_sec == 1 && !cur_snap.is_empty() => {
                push_edge(&mut st.bun_edges, cur_snap, k);
            }
            _ => {}
        }
    }
    close_pnpm_pkg(st, &mut has_open_pkg, &mut cur_local, &mut cur_commit);

    st.finalize_directs();
    if !saw_explicit_dev && st.out.direct_dev_count > 0 && !st.out.packages.is_empty() {
        tag_dev_packages(&mut st.out.packages, &st.direct_prod, &mut st.bun_edges);
    }
    st.out.format = match st.out.lockfile_version.as_bytes().first() {
        Some(b'6') => LockFormat::PnpmLockV6,
        Some(b'9') => LockFormat::PnpmLockV9,
        _ => LockFormat::PnpmLock,
    };
    if st.out.lockfile_version.is_empty() {
        set_slice(&mut st.out.lockfile_version, "9.0");
    }
    Ok(())
}

// ============================================================================
// 3 & 4. Unified TOML Lockfile Parser (Cargo.lock v3/v4 & uv.lock)
// ============================================================================

fn strip_line_comment(line: &str, yaml: bool) -> &str {
    let bytes = line.as_bytes();
    let mut in_dq = false;
    let mut in_sq = false;
    let mut i = 0;
    while let Some(&c) = bytes.get(i) {
        if c == b'\\' && in_dq {
            i += 2;
            continue;
        }
        if c == b'"' && !in_sq {
            in_dq = !in_dq;
        } else if c == b'\'' && !in_dq {
            in_sq = !in_sq;
        } else if c == b'#'
            && !in_dq
            && !in_sq
            && (!yaml || i == 0 || matches!(bytes.get(i - 1), Some(b' ' | b'\t')))
        {
            return sub_str(line, 0, i);
        }
        i += 1;
    }
    line
}

fn collect_toml_dep_names(line: &str, is_uv: bool, out: &mut Vec<String>) {
    if is_uv {
        if let Some(nm) = extract_inline_field(line, "name") {
            push_slice(out, nm);
        }
        return;
    }
    let bytes = line.as_bytes();
    let mut i = 0;
    while let Some(&c) = bytes.get(i) {
        if c == b'"' {
            i += 1;
            let start = i;
            while bytes.get(i).is_some_and(|&ch| ch != b'"') {
                i += 1;
            }
            let raw = sub_str(line, start, i);
            let end = str_find_byte(raw, b' ').unwrap_or(raw.len());
            if end > 0 {
                push_slice(out, sub_str(raw, 0, end));
            }
        }
        i += 1;
    }
}

fn extract_inline_field<'a>(line: &'a str, field: &str) -> Option<&'a str> {
    let bytes = line.as_bytes();
    let fb = field.as_bytes();
    let mut i = 0;
    while i + fb.len() < bytes.len() {
        let ok = i == 0 || matches!(bytes.get(i - 1), Some(b'{' | b',' | b' ' | b'\t' | b'['));
        if ok && bytes.get(i..i + fb.len()) == Some(fb) {
            let mut j = i + fb.len();
            while bytes.get(j).is_some_and(|&ch| matches!(ch, b' ' | b'\t' | b'=')) {
                j += 1;
            }
            if bytes.get(j) == Some(&b'"') {
                j += 1;
                let start = j;
                while bytes.get(j).is_some_and(|&ch| ch != b'"') {
                    j += 1;
                }
                return Some(sub_str(line, start, j));
            }
        }
        i += 1;
    }
    None
}

fn apply_uv_artifact(line: &str, p: &mut Package, extra_insecure: &mut Vec<String>) {
    if let Some(url) = extract_inline_field(line, "url") {
        if starts_with_ascii_ci(url, "http://") {
            push_slice(extra_insecure, url);
        }
        if p.resolved.is_empty() {
            set_slice(&mut p.resolved, url);
        }
    }
    if let Some(h) = extract_inline_field(line, "hash") {
        if p.integrity.is_empty() {
            set_slice(&mut p.integrity, h);
        }
    }
}

fn move_strings(dst: &mut Vec<String>, src: &mut Vec<String>) {
    while let Some(x) = src.pop() {
        dst.push(x);
    }
}

fn flush_toml_pkg(
    st: &mut ParseState,
    cur_deps: &mut Vec<String>,
    cur_dev: &mut Vec<String>,
    referenced: &mut Vec<String>,
    local_names: &mut Vec<String>,
) {
    if let Some(p) = st.out.packages.last() {
        if p.is_local {
            st.out.workspace_count += 1;
            if st.out.project_name.is_empty() {
                set_slice(&mut st.out.project_name, &p.name);
            }
            push_slice(local_names, &p.name);
            move_strings(&mut st.direct_prod, cur_deps);
            move_strings(&mut st.direct_dev, cur_dev);
        } else {
            move_strings(referenced, cur_deps);
            cur_dev.clear();
        }
    }
}

#[cfg_attr(target_arch = "wasm32", inline(never))]
fn parse_toml_lock(data: &[u8], is_uv: bool, st: &mut ParseState) -> Result<(), ParseError> {
    let mut rest = core::str::from_utf8(data).map_err(|_| ERR_UTF8)?;
    let eco = if is_uv { Ecosystem::Uv } else { Ecosystem::Cargo };
    let mut cur_deps: Vec<String> = Vec::new();
    let mut cur_dev: Vec<String> = Vec::new();
    let mut referenced: Vec<String> = Vec::new();
    let mut local_names: Vec<String> = Vec::new();
    let mut sec: u8 = 0; // 0=Header, 1=Pkg, 2=Deps, 3=Wheels, 4=DevDeps, 5=Other

    while let Some(raw_line) = next_line(&mut rest) {
        let line = trim_ascii(strip_line_comment(raw_line, false));
        if line.is_empty() {
            continue;
        }
        if line == "[[package]]" {
            flush_toml_pkg(st, &mut cur_deps, &mut cur_dev, &mut referenced, &mut local_names);
            st.out.packages.push(Package::new(
                eco,
                if is_uv { SourceKind::Registry } else { SourceKind::Local },
                !is_uv,
            ));
            sec = 1;
            continue;
        }
        if line.as_bytes().first() == Some(&b'[') {
            sec = if is_uv && starts_with_ascii_ci(line, "[package.dev-dependencies") {
                4
            } else if is_uv && starts_with_any_ci(line, &["[package.", "[[package."]) {
                5
            } else {
                0
            };
            continue;
        }

        if sec == 2 {
            collect_toml_dep_names(line, is_uv, &mut cur_deps);
            if line == "]" || (ends_with_ascii(line, "]") && (!is_uv || str_find_byte(line, b'{').is_none())) {
                sec = 1;
            }
            continue;
        }
        if sec == 3 {
            if let Some(p) = st.out.packages.last_mut() {
                apply_uv_artifact(line, p, &mut st.out.extra_insecure_urls);
            }
            if line == "]" || (ends_with_ascii(line, "]") && str_find_byte(line, b'{').is_none()) {
                sec = 1;
            }
            continue;
        }
        if sec == 4 {
            if let Some(nm) = extract_inline_field(line, "name") {
                push_slice(&mut cur_dev, nm);
            }
            continue;
        }
        if sec == 5 {
            continue;
        }
        let Some(eq) = str_find_byte(line, b'=') else {
            continue;
        };
        let k = trim_ascii(sub_str(line, 0, eq));
        let v = trim_ascii(sub_str(line, eq + 1, line.len()));
        if sec == 0 {
            if k == "version" {
                set_slice(&mut st.out.lockfile_version, unquote_slice(v));
            }
            continue;
        }
        let Some(p) = st.out.packages.last_mut() else {
            continue;
        };
        match k {
            "name" => set_slice(&mut p.name, unquote_slice(v)),
            "version" => set_slice(&mut p.version, unquote_slice(v)),
            "checksum" if !is_uv => set_slice(&mut p.integrity, unquote_slice(v)),
            "source" if !is_uv => {
                let src = unquote_slice(v);
                p.is_local = false;
                p.source_kind = if starts_with_ascii_ci(src, "registry+") {
                    SourceKind::Registry
                } else if starts_with_ascii_ci(src, "git+") {
                    SourceKind::Git
                } else {
                    SourceKind::Unknown
                };
                set_slice(&mut p.resolved, src);
            }
            "source" => {
                if has_any_substr(v, &["virtual", "editable", "directory", "path"]) {
                    p.is_local = true;
                    p.source_kind = SourceKind::Local;
                } else if let Some(git) = extract_inline_field(v, "git") {
                    p.source_kind = SourceKind::Git;
                    set_slice(&mut p.resolved, git);
                } else if let Some(url) = extract_inline_field(v, "url") {
                    p.source_kind = SourceKind::HttpTarball;
                    set_slice(&mut p.resolved, url);
                } else if let Some(reg) = extract_inline_field(v, "registry") {
                    if starts_with_ascii_ci(reg, "http://") {
                        set_slice(&mut p.resolved, reg);
                    }
                }
            }
            "sdist" if is_uv => apply_uv_artifact(v, p, &mut st.out.extra_insecure_urls),
            "wheels" if is_uv => {
                apply_uv_artifact(v, p, &mut st.out.extra_insecure_urls);
                if str_find_byte(v, b'[').is_some() && !ends_with_ascii(v, "]") {
                    sec = 3;
                }
            }
            "dependencies" => {
                collect_toml_dep_names(v, is_uv, &mut cur_deps);
                if str_find_byte(v, b'[').is_some() && !ends_with_ascii(v, "]") {
                    sec = 2;
                }
            }
            _ => {}
        }
    }
    flush_toml_pkg(st, &mut cur_deps, &mut cur_dev, &mut referenced, &mut local_names);

    sort_strings_dedup(&mut local_names);
    let mut kept: Vec<String> = Vec::new();
    while let Some(d) = st.direct_prod.pop() {
        if sorted_str_index(&local_names, &d).is_none() {
            kept.push(d);
        }
    }
    st.direct_prod = kept;
    if st.direct_prod.is_empty() && !st.out.packages.is_empty() {
        sort_strings_dedup(&mut referenced);
        for p in &st.out.packages {
            if !p.is_local && sorted_str_index(&referenced, &p.name).is_none() {
                push_slice(&mut st.direct_prod, &p.name);
            }
        }
    }
    st.finalize_directs();
    if !is_uv {
        st.out.format = match st.out.lockfile_version.as_str() {
            "3" => LockFormat::CargoLockV3,
            "4" => LockFormat::CargoLockV4,
            _ => LockFormat::CargoLock,
        };
    }
    if st.out.lockfile_version.is_empty() {
        set_slice(&mut st.out.lockfile_version, if is_uv { "1" } else { "3" });
    }
    Ok(())
}

// ============================================================================
// 5. requirements.txt (PEP 508 / pip)
// ============================================================================

#[cfg_attr(target_arch = "wasm32", inline(never))]
fn parse_requirements_txt(data: &[u8], out: &mut ParsedLockfile) -> Result<(), ParseError> {
    let mut rest = core::str::from_utf8(data).map_err(|_| ERR_UTF8)?;
    set_slice(&mut out.lockfile_version, "pip");
    set_slice(&mut out.project_name, "requirements.txt");
    let mut acc = String::new();

    while let Some(raw) = next_line(&mut rest) {
        let trimmed = trim_ascii(raw);
        if ends_with_ascii(trimmed, "\\") {
            acc.push_str(sub_str(trimmed, 0, trimmed.len() - 1));
            acc.push(' ');
            continue;
        }
        let full = if acc.is_empty() {
            trimmed
        } else {
            acc.push_str(trimmed);
            acc.as_str()
        };
        let line = trim_ascii(strip_line_comment(full, true));
        if !line.is_empty() {
            parse_req_line(line, out);
        }
        acc.clear();
    }
    out.direct_prod_count = out.packages.len();
    Ok(())
}

fn assign_req_url(pkg: &mut Package, url: &str) {
    let is_git = starts_with_ascii_ci(url, "git+") || contains_ascii_ci(url, ".git");
    pkg.is_local = starts_with_ascii_ci(url, "file:");
    pkg.source_kind = if is_git {
        SourceKind::Git
    } else if pkg.is_local {
        SourceKind::Local
    } else {
        SourceKind::HttpTarball
    };
    set_slice(&mut pkg.resolved, url);
    if is_git && !git_url_has_pinned_sha(url) {
        set_slice(&mut pkg.unpinned_spec, url);
    }
}

#[cfg_attr(target_arch = "wasm32", inline(never))]
fn parse_req_line(line: &str, out: &mut ParsedLockfile) {
    if starts_with_ascii_ci(line, "--trusted-host")
        || (starts_with_any_ci(line, &["-i ", "--index-url", "--extra-index-url", "-f ", "--find-links"])
            && contains_ascii_ci(line, "http://"))
    {
        push_slice(&mut out.extra_insecure_urls, line);
        return;
    }
    if starts_with_any_ci(line, &["-r ", "-c ", "-i ", "-f ", "--"]) {
        return;
    }

    let mut integrity = "";
    let spec_end = match bytes_find(line.as_bytes(), b"--hash=") {
        Some(pos) => {
            let after = sub_str(line, pos + 7, line.len());
            let end = find_any_byte(after, b" \t").unwrap_or(after.len());
            integrity = sub_str(after, 0, end);
            pos
        }
        None => line.len(),
    };
    let mut clean = trim_ascii(sub_str(line, 0, spec_end));
    if let Some(r) = strip_prefix_bytes(clean, "-e ") {
        clean = trim_ascii(r);
    }
    if let Some(semi) = str_find_byte(clean, b';') {
        clean = trim_ascii(sub_str(clean, 0, semi));
    }
    if clean.is_empty() {
        return;
    }

    out.packages.push(Package::new(Ecosystem::Pip, SourceKind::Registry, false));
    let Some(pkg) = out.packages.last_mut() else {
        return;
    };
    if !integrity.is_empty() {
        set_slice(&mut pkg.integrity, integrity);
    }

    if starts_with_any_ci(clean, &["git+", "http://", "https://"]) {
        set_slice(&mut pkg.name, extract_egg_or_repo_name(clean));
        assign_req_url(pkg, clean);
    } else if let Some(at_pos) = bytes_find(clean.as_bytes(), b" @ ") {
        set_slice(&mut pkg.name, strip_extras(sub_str(clean, 0, at_pos)));
        assign_req_url(pkg, trim_ascii(sub_str(clean, at_pos + 3, clean.len())));
    } else {
        let (raw_name, spec) = match find_any_byte(clean, b"=><~!") {
            Some(pos) => (sub_str(clean, 0, pos), trim_ascii(sub_str(clean, pos, clean.len()))),
            None => (clean, ""),
        };
        let name = strip_extras(raw_name);
        if name.is_empty() {
            out.packages.pop();
            return;
        }
        set_slice(&mut pkg.name, name);
        if let Some(v) = strip_prefix_bytes(spec, "===") {
            set_slice(&mut pkg.version, trim_ascii(v));
        } else if let Some(v) = strip_prefix_bytes(spec, "==") {
            let vt = trim_ascii(v);
            set_slice(&mut pkg.version, vt);
            if vt.is_empty() || find_any_byte(vt, b"*,").is_some() {
                set_slice(&mut pkg.unpinned_spec, spec);
            }
        } else {
            set_slice(
                &mut pkg.unpinned_spec,
                if spec.is_empty() { "* (unpinned)" } else { spec },
            );
        }
    }
}

fn strip_extras(s: &str) -> &str {
    match str_find_byte(s, b'[') {
        Some(idx) => trim_ascii(sub_str(s, 0, idx)),
        None => trim_ascii(s),
    }
}

fn extract_egg_or_repo_name(url: &str) -> &str {
    if let Some(pos) = bytes_find(url.as_bytes(), b"egg=") {
        let rest = sub_str(url, pos + 4, url.len());
        return sub_str(rest, 0, find_any_byte(rest, b"& ;").unwrap_or(rest.len()));
    }
    let base = sub_str(url, 0, find_any_byte(url, b"#@?").unwrap_or(url.len()));
    let tail = match str_rfind_byte(base, b'/') {
        Some(idx) => sub_str(base, idx + 1, base.len()),
        None => base,
    };
    if ends_with_ascii(tail, ".git") {
        sub_str(tail, 0, tail.len() - 4)
    } else {
        tail
    }
}

pub fn git_url_has_pinned_sha(url: &str) -> bool {
    if let Some(hash_pos) = str_rfind_byte(url, b'#') {
        if is_pinned_git_sha(sub_str(url, hash_pos + 1, url.len())) {
            return true;
        }
    }
    if let Some(at_pos) = str_rfind_byte(url, b'@') {
        let tail = sub_str(url, at_pos + 1, url.len());
        if is_pinned_git_sha(sub_str(tail, 0, find_any_byte(tail, b"#?&").unwrap_or(tail.len()))) {
            return true;
        }
    }
    if let Some(sl_pos) = str_rfind_byte(url, b'/') {
        let tail = sub_str(url, sl_pos + 1, url.len());
        if is_pinned_git_sha(sub_str(tail, 0, find_any_byte(tail, b"#?&").unwrap_or(tail.len()))) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_json_str(raw: &str) -> Result<String, ParseError> {
        let mut cur = JsonCursor::new(raw.as_bytes(), false);
        let mut out = String::new();
        cur.read_string_into(&mut out)?;
        Ok(out)
    }

    #[test]
    fn json_unicode_surrogate_pairs_decode_properly() {
        // Emoji: U+1F600 (😀) and U+1F680 (🚀)
        assert_eq!(decode_json_str(r#""\uD83D\uDE00""#).unwrap(), "😀");
        assert_eq!(decode_json_str(r#""hi \ud83d\ude80!""#).unwrap(), "hi 🚀!");
        // CJK Extension B: U+20000 (𠀀) and U+2000B (𠀋)
        assert_eq!(decode_json_str(r#""\uD840\uDC00""#).unwrap(), "\u{20000}");
        assert_eq!(decode_json_str(r#""\uD840\uDC0B""#).unwrap(), "\u{2000B}");
        // Max Unicode scalar: U+10FFFF
        assert_eq!(decode_json_str(r#""\uDBFF\uDFFF""#).unwrap(), "\u{10FFFF}");
        // Mixed BMP + multiple surrogate pairs
        assert_eq!(
            decode_json_str(r#""\u0041-\uD83D\uDE00-\uD840\uDC00-\u2603""#).unwrap(),
            "A-😀-\u{20000}-☃"
        );
    }

    #[test]
    fn json_unpaired_surrogates_fail_cleanly() {
        let invalid_cases = [
            r#""\uD83D""#,         // lone high surrogate at end of string
            r#""\uD83Dabc""#,      // lone high surrogate followed by text
            r#""\uD83D\n""#,       // lone high surrogate followed by non-\u escape
            r#""\uD83D\u0041""#,   // high surrogate followed by BMP escape
            r#""\uD83D\uD83D""#,   // two high surrogates
            r#""\uD83D\uDE""#,     // high surrogate followed by truncated low surrogate
            r#""\uDE00""#,         // lone low surrogate
            r#""\uDC00""#,         // lone low surrogate (lower bound)
            r#""\uDFFF""#,         // lone low surrogate (upper bound)
            r#""\uDE00\uD83D""#,   // reversed low+high surrogate order
        ];
        for raw in invalid_cases {
            let err = decode_json_str(raw).expect_err(raw);
            assert_eq!(err.message, ERR_JSON.message, "unexpected error for {raw}");
        }
    }

    #[test]
    fn npm_lockfile_decodes_surrogate_pairs_and_rejects_unpaired() {
        let valid_lock = r#"{
          "name": "app-\uD83D\uDE00",
          "lockfileVersion": 3,
          "packages": {
            "node_modules/demo": {
              "version": "1.0.0",
              "integrity": "sha512-AA==",
              "deprecated": "Use v2 \uD83D\uDE00 \uD840\uDC00"
            }
          }
        }"#;
        let parsed = parse_lockfile("package-lock.json", valid_lock.as_bytes()).unwrap();
        assert_eq!(parsed.project_name, "app-😀");
        assert_eq!(parsed.packages.len(), 1);
        assert_eq!(parsed.packages[0].deprecated, "Use v2 😀 \u{20000}");

        let invalid_lock = r#"{
          "name": "bad-\uD83D",
          "lockfileVersion": 3,
          "packages": {}
        }"#;
        assert!(parse_lockfile("package-lock.json", invalid_lock.as_bytes()).is_err());
    }
}
