//! Zero-fmt utility helpers, byte-level substring search, and single-monomorphization
//! index sorting for ultra-compact (<25 KiB gz) no_std WASM.
#![forbid(unsafe_code)]

use alloc::string::String;
use alloc::vec::Vec;
use core::cmp::Ordering;

#[cfg_attr(target_arch = "wasm32", inline(never))]
#[cfg_attr(not(target_arch = "wasm32"), inline)]
pub fn sub_str(s: &str, start: usize, end: usize) -> &str {
    let a = start.min(s.len());
    let z = end.min(s.len());
    if a >= z {
        return "";
    }
    s.get(a..z).unwrap_or("")
}

pub fn bytes_find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    if haystack.len() < needle.len() {
        return None;
    }
    let limit = haystack.len() - needle.len();
    let mut i = 0;
    while i <= limit {
        if haystack.get(i..i + needle.len()) == Some(needle) {
            return Some(i);
        }
        i += 1;
    }
    None
}

pub fn bytes_rfind(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(haystack.len());
    }
    if haystack.len() < needle.len() {
        return None;
    }
    let mut i = haystack.len() - needle.len() + 1;
    while i > 0 {
        i -= 1;
        if haystack.get(i..i + needle.len()) == Some(needle) {
            return Some(i);
        }
    }
    None
}

#[inline]
pub fn str_contains(haystack: &str, needle: &str) -> bool {
    bytes_find(haystack.as_bytes(), needle.as_bytes()).is_some()
}

pub fn has_any_substr(haystack: &str, needles: &[&str]) -> bool {
    for n in needles {
        if str_contains(haystack, n) {
            return true;
        }
    }
    false
}

pub fn starts_with_any_ci(s: &str, prefixes: &[&str]) -> bool {
    for p in prefixes {
        if starts_with_ascii_ci(s, p) {
            return true;
        }
    }
    false
}

pub fn next_line<'a>(rest: &mut &'a str) -> Option<&'a str> {
    if rest.is_empty() {
        return None;
    }
    let b = rest.as_bytes();
    let mut i = 0;
    while let Some(&c) = b.get(i) {
        if c == b'\n' {
            break;
        }
        i += 1;
    }
    let end = if i > 0 && b.get(i - 1) == Some(&b'\r') { i - 1 } else { i };
    let line = sub_str(rest, 0, end);
    *rest = if i < b.len() {
        sub_str(rest, i + 1, b.len())
    } else {
        ""
    };
    Some(line)
}

#[cfg_attr(target_arch = "wasm32", inline(never))]
pub fn set_slice(dst: &mut String, val: &str) {
    dst.clear();
    dst.push_str(val);
}

#[cfg_attr(target_arch = "wasm32", inline(never))]
pub fn push_slice(vec: &mut Vec<String>, val: &str) {
    vec.push(String::from(val));
}

pub fn str_find_byte(s: &str, ch: u8) -> Option<usize> {
    find_any_byte(s, &[ch])
}

pub fn find_any_byte(s: &str, chars: &[u8]) -> Option<usize> {
    for (i, &c) in s.as_bytes().iter().enumerate() {
        if chars.iter().any(|&x| x == c) {
            return Some(i);
        }
    }
    None
}

pub fn str_rfind_byte(s: &str, ch: u8) -> Option<usize> {
    let b = s.as_bytes();
    let mut i = b.len();
    while i > 0 {
        i -= 1;
        if b.get(i) == Some(&ch) {
            return Some(i);
        }
    }
    None
}

pub fn trim_ascii(s: &str) -> &str {
    let b = s.as_bytes();
    let mut start = 0;
    while b.get(start).is_some_and(|c| c.is_ascii_whitespace()) {
        start += 1;
    }
    let mut end = b.len();
    while end > start && b.get(end - 1).is_some_and(|c| c.is_ascii_whitespace()) {
        end -= 1;
    }
    sub_str(s, start, end)
}

pub fn join_strings(items: &[String], sep: &str) -> String {
    let mut out = String::new();
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push_str(sep);
        }
        out.push_str(item);
    }
    out
}

pub fn sorted_indices(len: usize, cmp: &dyn Fn(usize, usize) -> Ordering) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..len).collect();
    if len <= 1 {
        return idx;
    }
    let mut gap = 1usize;
    while gap < len / 3 {
        gap = gap * 3 + 1;
    }
    while gap > 0 {
        let mut i = gap;
        while i < len {
            let cur = idx.get(i).copied().unwrap_or(0);
            let mut j = i;
            while j >= gap {
                let prev = idx.get(j - gap).copied().unwrap_or(0);
                if cmp(prev, cur) != Ordering::Greater {
                    break;
                }
                if let Some(slot) = idx.get_mut(j) {
                    *slot = prev;
                }
                j -= gap;
            }
            if let Some(slot) = idx.get_mut(j) {
                *slot = cur;
            }
            i += 1;
        }
        gap /= 3;
    }
    idx
}

pub fn sort_strings_dedup(v: &mut Vec<String>) {
    let len = v.len();
    if len <= 1 {
        return;
    }
    let mut gap = 1usize;
    while gap < len / 3 {
        gap = gap * 3 + 1;
    }
    while gap > 0 {
        let mut i = gap;
        while i < len {
            let mut j = i;
            while j >= gap {
                let swapped = if let Some((head, tail)) = v.split_at_mut_checked(j) {
                    if let (Some(a), Some(b)) = (head.get_mut(j - gap), tail.first_mut()) {
                        if *a > *b {
                            core::mem::swap(a, b);
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                } else {
                    false
                };
                if !swapped {
                    break;
                }
                j -= gap;
            }
            i += 1;
        }
        gap /= 3;
    }
    let mut w = 0usize;
    for r in 0..v.len() {
        let dup = w > 0 && v.get(r) == v.get(w - 1);
        if !dup {
            if r != w {
                if let Some((head, tail)) = v.split_at_mut_checked(r) {
                    if let (Some(a), Some(b)) = (head.get_mut(w), tail.first_mut()) {
                        core::mem::swap(a, b);
                    }
                }
            }
            w += 1;
        }
    }
    v.truncate(w);
}

pub fn sorted_str_index(sorted: &[String], target: &str) -> Option<usize> {
    let mut lo = 0usize;
    let mut hi = sorted.len();
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let Some(item) = sorted.get(mid) else {
            return None;
        };
        match item.as_str().cmp(target) {
            Ordering::Equal => return Some(mid),
            Ordering::Less => lo = mid + 1,
            Ordering::Greater => hi = mid,
        }
    }
    None
}

pub struct JsonWriter {
    buf: String,
}

impl JsonWriter {
    pub fn with_capacity(cap: usize) -> Self {
        Self {
            buf: String::with_capacity(cap),
        }
    }

    #[inline]
    pub fn push_raw(&mut self, s: &str) {
        self.buf.push_str(s);
    }

    #[inline]
    pub fn push_ch(&mut self, c: char) {
        self.buf.push(c);
    }

    #[inline]
    pub fn push_key(&mut self, key: &str) {
        self.push_str(key);
        self.buf.push(':');
    }

    #[inline(never)]
    pub fn kv_str(&mut self, prefix: &str, v: &str) {
        self.buf.push_str(prefix);
        self.push_str(v);
    }

    #[inline(never)]
    pub fn kv_usize(&mut self, prefix: &str, v: usize) {
        self.buf.push_str(prefix);
        push_u64_to_string(&mut self.buf, v as u64);
    }

    #[inline(never)]
    pub fn kv_bool(&mut self, prefix: &str, v: bool) {
        self.buf.push_str(prefix);
        self.buf.push_str(if v { "true" } else { "false" });
    }

    #[inline(never)]
    pub fn kv_f64_2(&mut self, prefix: &str, v: f64) {
        self.buf.push_str(prefix);
        self.push_f64_2(v);
    }

    #[inline(never)]
    pub fn push_str(&mut self, s: &str) {
        self.buf.push('"');
        let bytes = s.as_bytes();
        let mut start = 0;
        for (i, &b) in bytes.iter().enumerate() {
            if b == b'"' || b == b'\\' || b < 0x20 {
                if start < i {
                    self.buf.push_str(sub_str(s, start, i));
                }
                match b {
                    b'"' => self.buf.push_str("\\\""),
                    b'\\' => self.buf.push_str("\\\\"),
                    b'\n' => self.buf.push_str("\\n"),
                    b'\r' => self.buf.push_str("\\r"),
                    b'\t' => self.buf.push_str("\\t"),
                    _ => {
                        self.buf.push_str("\\u00");
                        const HEX: &[u8; 16] = b"0123456789abcdef";
                        self.buf.push(HEX.get((b >> 4) as usize).copied().unwrap_or(b'0') as char);
                        self.buf.push(HEX.get((b & 0x0f) as usize).copied().unwrap_or(b'0') as char);
                    }
                }
                start = i + 1;
            }
        }
        if start < bytes.len() {
            self.buf.push_str(sub_str(s, start, bytes.len()));
        }
        self.buf.push('"');
    }

    pub fn push_u64(&mut self, v: u64) {
        push_u64_to_string(&mut self.buf, v);
    }

    #[inline]
    pub fn push_usize(&mut self, v: usize) {
        push_u64_to_string(&mut self.buf, v as u64);
    }

    #[inline]
    pub fn push_bool(&mut self, b: bool) {
        self.buf.push_str(if b { "true" } else { "false" });
    }

    pub fn push_f64_2(&mut self, v: f64) {
        if !v.is_finite() || v <= 0.0 {
            self.buf.push_str("0.00");
            return;
        }
        let scaled = (v * 100.0 + 0.5) as u64;
        self.push_u64(scaled / 100);
        self.buf.push('.');
        let frac = scaled % 100;
        if frac < 10 {
            self.buf.push('0');
        }
        self.push_u64(frac);
    }

    pub fn into_string(self) -> String {
        self.buf
    }
}

fn bytes_starts_with_ci(sb: &[u8], pb: &[u8]) -> bool {
    if sb.len() < pb.len() {
        return false;
    }
    let mut i = 0;
    while let (Some(&a), Some(&b)) = (sb.get(i), pb.get(i)) {
        if a.to_ascii_lowercase() != b.to_ascii_lowercase() {
            return false;
        }
        i += 1;
    }
    true
}

pub fn starts_with_ascii_ci(s: &str, prefix: &str) -> bool {
    bytes_starts_with_ci(s.as_bytes(), prefix.as_bytes())
}

pub fn ends_with_ascii(s: &str, suffix: &str) -> bool {
    let sb = s.as_bytes();
    let sf = suffix.as_bytes();
    sb.len() >= sf.len() && sb.get(sb.len() - sf.len()..) == Some(sf)
}

pub fn contains_ascii_ci(haystack: &str, needle: &str) -> bool {
    let hb = haystack.as_bytes();
    let nb = needle.as_bytes();
    if nb.is_empty() {
        return true;
    }
    if hb.len() < nb.len() {
        return false;
    }
    let limit = hb.len() - nb.len();
    let mut i = 0;
    while i <= limit {
        if let Some(sl) = hb.get(i..) {
            if bytes_starts_with_ci(sl, nb) {
                return true;
            }
        }
        i += 1;
    }
    false
}

pub fn eq_ascii_ci(a: &str, b: &str) -> bool {
    a.len() == b.len() && starts_with_ascii_ci(a, b)
}

pub fn parse_semver_major_minor(ver: &str) -> Option<(u64, u64)> {
    let mut bytes = trim_ascii(ver).as_bytes();
    if matches!(bytes.first(), Some(b'v' | b'V')) {
        bytes = bytes.get(1..).unwrap_or(&[]);
    }
    let mut i = 0;
    let mut major: u64 = 0;
    let mut saw_major = false;
    while let Some(&c) = bytes.get(i) {
        if !c.is_ascii_digit() {
            break;
        }
        saw_major = true;
        major = major.saturating_mul(10).saturating_add((c - b'0') as u64);
        i += 1;
    }
    if !saw_major {
        return None;
    }
    let mut minor: u64 = 0;
    if bytes.get(i) == Some(&b'.') {
        i += 1;
        while let Some(&c) = bytes.get(i) {
            if !c.is_ascii_digit() {
                break;
            }
            minor = minor.saturating_mul(10).saturating_add((c - b'0') as u64);
            i += 1;
        }
    }
    Some((major, minor))
}

pub fn is_pinned_git_sha(s: &str) -> bool {
    let len = s.len();
    (len == 40 || len == 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn base64_to_hex(b64: &str) -> Option<String> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut hex = String::with_capacity((b64.len() * 3) / 2);
    let mut val: u32 = 0;
    let mut bits: i32 = -8;
    for b in b64.bytes() {
        if matches!(b, b'=' | b'\r' | b'\n' | b' ') {
            continue;
        }
        let d = match b {
            b'A'..=b'Z' => (b - b'A') as u32,
            b'a'..=b'z' => (b - b'a' + 26) as u32,
            b'0'..=b'9' => (b - b'0' + 52) as u32,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        val = (val << 6) | d;
        bits += 6;
        if bits >= 0 {
            let byte = ((val >> bits) & 0xff) as usize;
            hex.push(HEX.get(byte >> 4).copied().unwrap_or(b'0') as char);
            hex.push(HEX.get(byte & 0x0f).copied().unwrap_or(b'0') as char);
            bits -= 8;
        }
    }
    if hex.is_empty() { None } else { Some(hex) }
}

fn lower_hex_if_valid(s: &str) -> Option<String> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        out.push(b.to_ascii_lowercase() as char);
    }
    Some(out)
}

pub fn integrity_to_cdx_hash(integrity: &str) -> Option<(&'static str, String)> {
    let s = trim_ascii(integrity);
    for (pref, alg, is_b64) in [
        ("sha512-", "SHA-512", true),
        ("sha384-", "SHA-384", true),
        ("sha256-", "SHA-256", true),
        ("sha1-", "SHA-1", true),
        ("sha256:", "SHA-256", false),
        ("sha512:", "SHA-512", false),
        ("sha384:", "SHA-384", false),
    ] {
        if let Some(rest) = strip_prefix_bytes(s, pref) {
            let h = if is_b64 { base64_to_hex(rest) } else { lower_hex_if_valid(trim_ascii(rest)) };
            return h.map(|x| (alg, x));
        }
    }
    if s.len() == 64 || s.len() == 128 {
        return lower_hex_if_valid(s).map(|x| (if s.len() == 64 { "SHA-256" } else { "SHA-512" }, x));
    }
    None
}

#[cfg_attr(target_arch = "wasm32", inline(never))]
#[cfg_attr(not(target_arch = "wasm32"), inline)]
pub fn strip_prefix_bytes<'a>(s: &'a str, pref: &str) -> Option<&'a str> {
    if s.as_bytes().starts_with(pref.as_bytes()) {
        Some(sub_str(s, pref.len(), s.len()))
    } else {
        None
    }
}

pub fn build_purl(purl_type: &str, name: &str, version: &str) -> String {
    let mut out = String::with_capacity(16 + name.len() + version.len());
    out.push_str("pkg:");
    out.push_str(purl_type);
    out.push('/');
    match purl_type {
        "npm" => {
            if let Some(rest) = strip_prefix_bytes(name, "@") {
                out.push_str("%40");
                out.push_str(rest);
            } else {
                out.push_str(name);
            }
        }
        "pypi" => {
            let mut last_dash = false;
            for b in name.bytes() {
                if b == b'_' || b == b'.' || b == b'-' {
                    if !last_dash {
                        out.push('-');
                        last_dash = true;
                    }
                } else {
                    out.push(b.to_ascii_lowercase() as char);
                    last_dash = false;
                }
            }
        }
        _ => out.push_str(name),
    }
    if !version.is_empty() {
        out.push('@');
        out.push_str(version);
    }
    out
}

pub fn push_u64_to_string(out: &mut String, mut v: u64) {
    if v == 0 {
        out.push('0');
        return;
    }
    let mut tmp = [0u8; 20];
    let mut idx = 20;
    while v > 0 && idx > 0 {
        idx -= 1;
        if let Some(slot) = tmp.get_mut(idx) {
            *slot = b'0' + (v % 10) as u8;
        }
        v /= 10;
    }
    if let Some(sl) = tmp.get(idx..) {
        for &b in sl {
            out.push(b as char);
        }
    }
}
