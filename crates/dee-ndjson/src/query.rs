//! Core NDJSON query primitives (`schema`, `agg`, `spikes`, `filter`) with chunk-invariant
//! map-reduce monoids guaranteeing byte-for-byte identical output across 1T, 12T, and WASM.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::scanner::{
    scan_project_line, scan_schema_line, scan_top_level_keys, CompiledPath, FieldKind,
    ProjectScratch, RawVal, SchemaScratch,
};
use crate::util::{
    bytes_to_string, exact_median_f64, fnv1a_64, format_iso8601, parse_f64, parse_timestamp_sec,
    quantiles_p50_p95_p99, sort_indices, sqrt_f64, FastByteMap, FastI64Map, JsonBuf,
};

const CARD_CAP: usize = 512;
const HLL_REGS: usize = 64;

/// Split raw NDJSON bytes cleanly on `\n` boundaries into `<= max_chunks` contiguous slices.
#[cfg(not(target_arch = "wasm32"))]
pub fn split_newline_chunks(data: &[u8], max_chunks: usize) -> Vec<&[u8]> {
    if data.is_empty() {
        return Vec::new();
    }
    if max_chunks <= 1 || data.len() < 4096 {
        return vec![data];
    }
    let target = data.len() / max_chunks;
    let mut chunks = Vec::with_capacity(max_chunks);
    let mut start = 0usize;
    for i in 1..max_chunks {
        let approx = i * target;
        if approx <= start {
            continue;
        }
        if approx >= data.len() {
            break;
        }
        let end = match data[approx..].iter().position(|&b| b == b'\n') {
            Some(rel) => approx + rel + 1,
            None => data.len(),
        };
        if end > start {
            chunks.push(&data[start..end]);
            start = end;
        }
    }
    if start < data.len() {
        chunks.push(&data[start..]);
    }
    chunks
}

/// Non-generic line iterator over raw bytes (compiled ONCE across all 4 commands).
pub struct LineScanner<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> LineScanner<'a> {
    #[inline]
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    #[inline(never)]
    pub fn next_line(&mut self) -> Option<&'a [u8]> {
        let len = self.data.len();
        if self.pos >= len {
            return None;
        }
        let start = self.pos;
        let nl = match self.data[start..].iter().position(|&b| b == b'\n') {
            Some(rel) => start + rel,
            None => len,
        };
        let mut end = nl;
        if end > start && self.data[end - 1] == b'\r' {
            end -= 1;
        }
        self.pos = if nl < len { nl + 1 } else { len };
        Some(&self.data[start..end])
    }
}

#[inline]
fn is_blank_line(line: &[u8]) -> bool {
    for &b in line {
        if !matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
            return false;
        }
    }
    true
}

#[inline]
fn trim_ascii_bytes(mut b: &[u8]) -> &[u8] {
    while let Some(&first) = b.first() {
        if matches!(first, b' ' | b'\t' | b'\r' | b'\n') {
            b = &b[1..];
        } else {
            break;
        }
    }
    while let Some(&last) = b.last() {
        if matches!(last, b' ' | b'\t' | b'\r' | b'\n') {
            b = &b[..b.len() - 1];
        } else {
            break;
        }
    }
    b
}

// ============================================================================
// Predicates (--where)
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WhereOp {
    Eq,
    Ne,
    Gt,
    Ge,
    Lt,
    Le,
    Contains,
}

#[derive(Clone, Debug)]
pub struct WhereClause {
    pub field: String,
    pub path: CompiledPath,
    pub op: WhereOp,
    pub rhs: String,
    pub rhs_num: Option<f64>,
}

fn parse_where_hex4(b: &[u8]) -> Option<u32> {
    if b.len() < 4 {
        return None;
    }
    let mut v: u32 = 0;
    for &hb in &b[..4] {
        let d = match hb {
            b'0'..=b'9' => (hb - b'0') as u32,
            b'a'..=b'f' => (hb - b'a' + 10) as u32,
            b'A'..=b'F' => (hb - b'A' + 10) as u32,
            _ => return None,
        };
        v = (v << 4) | d;
    }
    Some(v)
}

fn unescape_where_quoted(raw: &[u8]) -> Result<Vec<u8>, String> {
    let Some(&quote) = raw.first() else {
        return Err(String::from("Unterminated quoted value in --where"));
    };
    let mut out = Vec::with_capacity(raw.len().saturating_sub(2));
    let mut i = 1usize;
    let n = raw.len();
    while i < n {
        let b = raw[i];
        if b == quote {
            if i + 1 != n {
                return Err(String::from(
                    "Unexpected trailing characters after quoted --where value",
                ));
            }
            return Ok(out);
        }
        if b != b'\\' {
            out.push(b);
            i += 1;
            continue;
        }
        i += 1;
        if i >= n {
            break;
        }
        match raw[i] {
            b'"' => {
                out.push(b'"');
                i += 1;
            }
            b'\'' => {
                out.push(b'\'');
                i += 1;
            }
            b'\\' => {
                out.push(b'\\');
                i += 1;
            }
            b'/' => {
                out.push(b'/');
                i += 1;
            }
            b'b' => {
                out.push(0x08);
                i += 1;
            }
            b'f' => {
                out.push(0x0c);
                i += 1;
            }
            b'n' => {
                out.push(b'\n');
                i += 1;
            }
            b'r' => {
                out.push(b'\r');
                i += 1;
            }
            b't' => {
                out.push(b'\t');
                i += 1;
            }
            b'u' => {
                let Some(hex_slice) = raw.get(i + 1..i + 5) else {
                    return Err(String::from("Invalid \\u escape in --where"));
                };
                let Some(u1) = parse_where_hex4(hex_slice) else {
                    return Err(String::from("Invalid \\u escape in --where"));
                };
                i += 5;
                let ch = if (0xD800..=0xDBFF).contains(&u1) {
                    if raw.get(i..i + 2) != Some(b"\\u") {
                        return Err(String::from("Unpaired high surrogate in --where"));
                    }
                    let Some(lo_slice) = raw.get(i + 2..i + 6) else {
                        return Err(String::from("Invalid \\u escape in --where"));
                    };
                    let Some(u2) = parse_where_hex4(lo_slice) else {
                        return Err(String::from("Invalid \\u escape in --where"));
                    };
                    if !(0xDC00..=0xDFFF).contains(&u2) {
                        return Err(String::from("Invalid low surrogate in --where"));
                    }
                    i += 6;
                    let cp = 0x10000 + ((u1 - 0xD800) << 10) + (u2 - 0xDC00);
                    char::from_u32(cp)
                        .ok_or_else(|| String::from("Invalid \\u escape in --where"))?
                } else if (0xDC00..=0xDFFF).contains(&u1) {
                    return Err(String::from("Unpaired low surrogate in --where"));
                } else {
                    char::from_u32(u1)
                        .ok_or_else(|| String::from("Invalid \\u escape in --where"))?
                };
                let mut utf8 = [0u8; 4];
                out.extend_from_slice(ch.encode_utf8(&mut utf8).as_bytes());
            }
            _ => return Err(String::from("Invalid escape sequence in --where")),
        }
    }
    Err(String::from("Unterminated quoted value in --where"))
}

/// Parse a `--where` expression in a single pass over `&[u8]` (compact WASM + zero `&str` slicing).
#[inline(never)]
pub fn parse_where(expr: &str) -> Result<WhereClause, String> {
    let raw = trim_ascii_bytes(expr.as_bytes());
    if raw.is_empty() {
        return Err(String::from("Empty --where expression"));
    }

    let mut quote: u8 = 0;
    let mut found: Option<(usize, usize, WhereOp)> = None;
    let mut i = 0usize;
    let n = raw.len();
    while i < n {
        let b = raw[i];
        if quote != 0 {
            if b == b'\\' && i + 1 < n {
                i += 2;
                continue;
            }
            if b == quote {
                quote = 0;
            }
            i += 1;
            continue;
        }
        if b == b'"' || b == b'\'' {
            quote = b;
            i += 1;
            continue;
        }
        let next = raw.get(i + 1).copied().unwrap_or(0);
        match (b, next) {
            (b'>', b'=') => { found = Some((i, 2, WhereOp::Ge)); break; }
            (b'<', b'=') => { found = Some((i, 2, WhereOp::Le)); break; }
            (b'!', b'=') => { found = Some((i, 2, WhereOp::Ne)); break; }
            (b'=', b'=') => { found = Some((i, 2, WhereOp::Eq)); break; }
            (b'~', b'=') => { found = Some((i, 2, WhereOp::Contains)); break; }
            (b'>', _) => { found = Some((i, 1, WhereOp::Gt)); break; }
            (b'<', _) => { found = Some((i, 1, WhereOp::Lt)); break; }
            (b'=', _) => { found = Some((i, 1, WhereOp::Eq)); break; }
            (b' ', _) if i + 10 <= n && raw[i + 9] == b' ' && raw[i + 1..i + 9].eq_ignore_ascii_case(b"contains") => {
                found = Some((i, 10, WhereOp::Contains));
                break;
            }
            _ => i += 1,
        }
    }

    let Some((op_idx, op_len, op)) = found else {
        return Err(String::from("Invalid --where operator"));
    };

    let field_b = trim_ascii_bytes(&raw[..op_idx]);
    let rhs_b = trim_ascii_bytes(&raw[op_idx + op_len..]);
    if field_b.is_empty() {
        return Err(String::from("Missing field name in --where"));
    }

    let field_unescaped: Vec<u8>;
    let field_slice: &[u8] = if matches!(field_b.first(), Some(&b'"' | &b'\'')) {
        field_unescaped = unescape_where_quoted(field_b)?;
        if field_unescaped.is_empty() {
            return Err(String::from("Missing field name in --where"));
        }
        &field_unescaped
    } else {
        field_b
    };

    let rhs_unescaped: Vec<u8>;
    let rhs_slice: &[u8] = if matches!(rhs_b.first(), Some(&b'"' | &b'\'')) {
        rhs_unescaped = unescape_where_quoted(rhs_b)?;
        &rhs_unescaped
    } else {
        rhs_b
    };

    let field = bytes_to_string(field_slice);
    let rhs = bytes_to_string(rhs_slice);
    let rhs_num = parse_f64(rhs_slice);
    let path = CompiledPath::parse(&field);
    Ok(WhereClause {
        field,
        path,
        op,
        rhs,
        rhs_num,
    })
}

fn bytes_contains(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.len() > haystack.len() {
        return false;
    }
    let first = needle[0];
    let limit = haystack.len() - needle.len();
    let mut i = 0usize;
    while i <= limit {
        if haystack[i] == first && &haystack[i..i + needle.len()] == needle {
            return true;
        }
        i += 1;
    }
    false
}

/// Evaluate a single `--where` clause against a projected `RawVal`.
#[inline(never)]
pub fn eval_where(val: Option<RawVal<'_>>, clause: &WhereClause, tmp: &mut Vec<u8>) -> bool {
    let Some(v) = val else {
        return matches!(clause.op, WhereOp::Ne);
    };
    match clause.op {
        WhereOp::Eq | WhereOp::Ne => {
            let eq = if let (RawVal::Num(nb), Some(rn)) = (v, clause.rhs_num) {
                parse_f64(nb).map(|ln| ln == rn).unwrap_or(false)
            } else {
                v.as_text_bytes(tmp) == clause.rhs.as_bytes()
            };
            if clause.op == WhereOp::Eq { eq } else { !eq }
        }
        WhereOp::Gt | WhereOp::Ge | WhereOp::Lt | WhereOp::Le => {
            if let Some(rn) = clause.rhs_num {
                let ln = match v {
                    RawVal::Num(nb) => parse_f64(nb),
                    RawVal::Str { .. } => parse_f64(v.as_text_bytes(tmp)),
                    _ => None,
                };
                if let Some(ln) = ln {
                    return match clause.op {
                        WhereOp::Gt => ln > rn,
                        WhereOp::Ge => ln >= rn,
                        WhereOp::Lt => ln < rn,
                        WhereOp::Le => ln <= rn,
                        _ => false,
                    };
                }
            }
            if matches!(v, RawVal::Null) {
                return false;
            }
            let lb = v.as_text_bytes(tmp);
            let rb = clause.rhs.as_bytes();
            match clause.op {
                WhereOp::Gt => lb > rb,
                WhereOp::Ge => lb >= rb,
                WhereOp::Lt => lb < rb,
                WhereOp::Le => lb <= rb,
                _ => false,
            }
        }
        WhereOp::Contains => {
            if matches!(v, RawVal::Null) {
                return false;
            }
            bytes_contains(v.as_text_bytes(tmp), clause.rhs.as_bytes())
        }
    }
}

#[inline(never)]
fn eval_all_wheres(
    vals: &[Option<RawVal<'_>>],
    where_start: usize,
    wheres: &[WhereClause],
    tmp: &mut Vec<u8>,
) -> bool {
    for (i, w) in wheres.iter().enumerate() {
        if !eval_where(vals[where_start + i], w, tmp) {
            return false;
        }
    }
    true
}

// ============================================================================
// 1. SCHEMA INFERENCE + DRIFT DETECTION + 64-REG HLL
// ============================================================================

pub struct FieldAcc {
    pub present: u64,
    pub nulls: u64,
    pub type_counts: [u64; 6],
    pub first_line: u64, // 0-based within chunk; converted to 1-based global during finalize/merge
    pub last_line: u64,
    pub num_count: u64,
    pub num_min: f64,
    pub num_max: f64,
    pub val_counts: FastByteMap<u64>,
    pub card_overflow: bool,
    pub hll: [u8; HLL_REGS],
}

impl FieldAcc {
    fn new(line_idx: u64) -> Self {
        Self {
            present: 0,
            nulls: 0,
            type_counts: [0; 6],
            first_line: line_idx,
            last_line: line_idx,
            num_count: 0,
            num_min: f64::INFINITY,
            num_max: f64::NEG_INFINITY,
            val_counts: FastByteMap::new(),
            card_overflow: false,
            hll: [0u8; HLL_REGS],
        }
    }

    #[inline]
    fn record_hll(&mut self, val_bytes: &[u8]) {
        let h = fnv1a_64(val_bytes);
        let reg = (h & ((HLL_REGS - 1) as u64)) as usize;
        let rem = (h >> 6) | (1u64 << 58);
        let rho = (rem.trailing_zeros() as u8) + 1;
        if rho > self.hll[reg] {
            self.hll[reg] = rho;
        }
    }
}

pub struct SchemaChunk {
    pub total_lines: u64,
    pub valid_lines: u64,
    pub malformed_lines: u64,
    pub blank_lines: u64,
    pub fields: FastByteMap<FieldAcc>,
}

pub fn scan_schema_chunk(chunk: &[u8]) -> SchemaChunk {
    let mut out = SchemaChunk {
        total_lines: 0,
        valid_lines: 0,
        malformed_lines: 0,
        blank_lines: 0,
        fields: FastByteMap::with_capacity(32),
    };
    let mut scratch = SchemaScratch::new();
    let mut val_tmp = Vec::with_capacity(128);
    let mut lines = LineScanner::new(chunk);

    while let Some(line) = lines.next_line() {
        if is_blank_line(line) {
            out.blank_lines += 1;
            continue;
        }
        out.total_lines += 1;
        if !scan_schema_line(line, &mut scratch) {
            out.malformed_lines += 1;
            continue;
        }
        let line_idx = out.valid_lines;
        out.valid_lines += 1;

        for vf in &scratch.fields {
            let path = &scratch.key_arena[vf.path_start..vf.path_start + vf.path_len];
            let acc = out.fields.get_or_insert_with(path, || FieldAcc::new(line_idx));
            acc.present += 1;
            if line_idx < acc.first_line {
                acc.first_line = line_idx;
            }
            if line_idx > acc.last_line {
                acc.last_line = line_idx;
            }
            let kind_idx = match vf.kind {
                FieldKind::String => 0,
                FieldKind::Number => 1,
                FieldKind::Bool => 2,
                FieldKind::Null => 3,
                FieldKind::Object => 4,
                FieldKind::Array => 5,
            };
            acc.type_counts[kind_idx] += 1;
            if vf.kind == FieldKind::Null {
                acc.nulls += 1;
                continue;
            }
            if let RawVal::Num(nb) = vf.val {
                if let Some(num) = parse_f64(nb) {
                    acc.num_count += 1;
                    if num < acc.num_min {
                        acc.num_min = num;
                    }
                    if num > acc.num_max {
                        acc.num_max = num;
                    }
                }
            }
            if !matches!(vf.kind, FieldKind::Object | FieldKind::Array) {
                let vbytes = vf.val.as_text_bytes(&mut val_tmp);
                acc.record_hll(vbytes);
                if !acc.card_overflow {
                    if let Some(idx) = acc.val_counts.get_index(vbytes) {
                        acc.val_counts.vals[idx] += 1;
                    } else if acc.val_counts.len() >= CARD_CAP {
                        acc.card_overflow = true;
                        acc.val_counts.clear();
                    } else {
                        let c = acc.val_counts.get_or_insert_with(vbytes, || 0);
                        *c += 1;
                    }
                }
            }
        }
    }

    out
}

pub const TYPE_NAMES: [&str; 6] = ["string", "number", "boolean", "null", "object", "array"];
pub const DRIFT_NAMES: [&str; 4] = [
    "type_conflict",
    "late_introduction",
    "early_deprecation",
    "sparse",
];
pub const REASON_NAMES: [&str; 3] = ["latency_spike", "error_burst", "throughput_anomaly"];

pub struct SchemaFieldSummary {
    pub path: String,
    pub present: u64,
    pub presence_pct: f64,
    pub nulls: u64,
    pub type_counts: [u64; 6],
    pub first_line: u64,
    pub last_line: u64,
    pub num_min: Option<f64>,
    pub num_max: Option<f64>,
    pub cardinality: u64,
    pub cardinality_exact: bool,
    pub top_values: Vec<(String, u64)>,
    pub drift_mask: u8,
}

impl SchemaFieldSummary {
    pub fn has_drift(&self, name: &str) -> bool {
        for (i, &n) in DRIFT_NAMES.iter().enumerate() {
            if n == name {
                return (self.drift_mask & (1 << i)) != 0;
            }
        }
        false
    }
}

pub struct SchemaReport {
    pub total_lines: u64,
    pub valid_lines: u64,
    pub malformed_lines: u64,
    pub blank_lines: u64,
    pub drift_count: u64,
    pub fields: Vec<SchemaFieldSummary>,
}

fn ln_f64(x: f64) -> f64 {
    if x <= 0.0 || !x.is_finite() {
        return 0.0;
    }
    let bits = x.to_bits();
    let e = ((bits >> 52) & 0x7ff) as i32 - 1023;
    let m_bits = (bits & 0x000f_ffff_ffff_ffff) | 0x3ff0_0000_0000_0000;
    let mut m = f64::from_bits(m_bits);
    let mut exp = e as f64;
    if m > core::f64::consts::SQRT_2 {
        m *= 0.5;
        exp += 1.0;
    }
    let y = (m - 1.0) / (m + 1.0);
    let y2 = y * y;
    let poly = 2.0
        * y
        * (1.0
            + y2 * (1.0 / 3.0
                + y2 * (1.0 / 5.0 + y2 * (1.0 / 7.0 + y2 * (1.0 / 9.0 + y2 * (1.0 / 11.0))))));
    poly + exp * core::f64::consts::LN_2
}

fn hll_estimate(regs: &[u8; HLL_REGS]) -> u64 {
    let mut sum = 0.0f64;
    let mut zeros = 0u32;
    for &r in regs {
        if r == 0 {
            zeros += 1;
            sum += 1.0;
        } else {
            let mut pow2 = 1.0f64;
            for _ in 0..r {
                pow2 *= 0.5;
            }
            sum += pow2;
        }
    }
    let m = HLL_REGS as f64;
    let raw = 0.709 * m * m / sum;
    let est = if raw <= 2.5 * m && zeros > 0 {
        m * ln_f64(m / (zeros as f64))
    } else {
        raw
    };
    if est < 0.0 { 0 } else { (est + 0.5) as u64 }
}

/// Fold multiple native chunks in exact file order into chunk 0 (only compiled on native).
#[cfg(not(target_arch = "wasm32"))]
pub fn reduce_schema_chunks(mut chunks: Vec<SchemaChunk>) -> SchemaChunk {
    if chunks.is_empty() {
        return SchemaChunk {
            total_lines: 0,
            valid_lines: 0,
            malformed_lines: 0,
            blank_lines: 0,
            fields: FastByteMap::new(),
        };
    }
    let mut acc_chunk = chunks.remove(0);
    for ch in chunks {
        let valid_offset = acc_chunk.valid_lines;
        acc_chunk.total_lines += ch.total_lines;
        acc_chunk.valid_lines += ch.valid_lines;
        acc_chunk.malformed_lines += ch.malformed_lines;
        acc_chunk.blank_lines += ch.blank_lines;

        for (k, src) in ch.fields.index.keys.into_iter().zip(ch.fields.vals.into_iter()) {
            let src_first = valid_offset + src.first_line;
            let src_last = valid_offset + src.last_line;
            if let Some(idx) = acc_chunk.fields.get_index(&k) {
                let dst = &mut acc_chunk.fields.vals[idx];
                dst.present += src.present;
                dst.nulls += src.nulls;
                for i in 0..6 {
                    dst.type_counts[i] += src.type_counts[i];
                }
                if src_first < dst.first_line {
                    dst.first_line = src_first;
                }
                if src_last > dst.last_line {
                    dst.last_line = src_last;
                }
                if src.num_count > 0 {
                    dst.num_count += src.num_count;
                    if src.num_min < dst.num_min {
                        dst.num_min = src.num_min;
                    }
                    if src.num_max > dst.num_max {
                        dst.num_max = src.num_max;
                    }
                }
                for i in 0..HLL_REGS {
                    if src.hll[i] > dst.hll[i] {
                        dst.hll[i] = src.hll[i];
                    }
                }
                if dst.card_overflow || src.card_overflow {
                    dst.card_overflow = true;
                    dst.val_counts.clear();
                } else {
                    for (vk, vc) in src
                        .val_counts
                        .index
                        .keys
                        .into_iter()
                        .zip(src.val_counts.vals.into_iter())
                    {
                        if let Some(vidx) = dst.val_counts.get_index(&vk) {
                            dst.val_counts.vals[vidx] += vc;
                        } else if dst.val_counts.len() >= CARD_CAP {
                            dst.card_overflow = true;
                            dst.val_counts.clear();
                            break;
                        } else {
                            let slot = dst.val_counts.get_or_insert_with(&vk, || 0);
                            *slot += vc;
                        }
                    }
                }
            } else {
                let mut f = src;
                f.first_line = src_first;
                f.last_line = src_last;
                let slot = acc_chunk.fields.get_or_insert_with(&k, || FieldAcc::new(src_first));
                *slot = f;
            }
        }
    }
    acc_chunk
}

/// Finalize a single reduced `SchemaChunk` into a sorted `SchemaReport` (shared by native + WASM).
pub fn finalize_schema_chunk(ch: SchemaChunk) -> SchemaReport {
    let valid_lines = ch.valid_lines;
    let keys = ch.fields.index.keys;
    let vals = ch.fields.vals;
    let order = sort_indices(keys.len(), &mut |a, b| keys[a].cmp(&keys[b]));

    let mut fields = Vec::with_capacity(keys.len());
    let mut drift_count = 0u64;

    for idx in order {
        let k = &keys[idx];
        let acc = &vals[idx];
        let path = bytes_to_string(k);
        let presence_pct = if valid_lines > 0 {
            (acc.present as f64) * 100.0 / (valid_lines as f64)
        } else {
            0.0
        };
        let mut non_null_types = 0u32;
        for i in 0..6 {
            if acc.type_counts[i] > 0 && i != 3 {
                non_null_types += 1;
            }
        }

        let (cardinality, cardinality_exact, top_values) = if acc.card_overflow {
            (hll_estimate(&acc.hll).max((CARD_CAP + 1) as u64), false, Vec::new())
        } else {
            let vkeys = &acc.val_counts.index.keys;
            let vcnts = &acc.val_counts.vals;
            let vorder = sort_indices(vkeys.len(), &mut |a, b| {
                vcnts[b].cmp(&vcnts[a]).then_with(|| vkeys[a].cmp(&vkeys[b]))
            });
            let mut top = Vec::new();
            for &vi in vorder.iter().take(5) {
                top.push((bytes_to_string(&vkeys[vi]), vcnts[vi]));
            }
            (vkeys.len() as u64, true, top)
        };

        let first_line = acc.first_line + 1;
        let last_line = acc.last_line + 1;
        let mut drift_mask = 0u8;
        if non_null_types > 1 {
            drift_mask |= 1;
        }
        let late = valid_lines >= 20 && first_line > 1 && first_line > (valid_lines / 20);
        let early = valid_lines >= 20
            && last_line < valid_lines
            && (valid_lines - last_line) > (valid_lines / 20);
        if late {
            drift_mask |= 2;
        }
        if early {
            drift_mask |= 4;
        }
        if !late && !early && presence_pct < 95.0 {
            drift_mask |= 8;
        }
        if drift_mask != 0 {
            drift_count += 1;
        }

        fields.push(SchemaFieldSummary {
            path,
            present: acc.present,
            presence_pct,
            nulls: acc.nulls,
            type_counts: acc.type_counts,
            first_line,
            last_line,
            num_min: if acc.num_count > 0 { Some(acc.num_min) } else { None },
            num_max: if acc.num_count > 0 { Some(acc.num_max) } else { None },
            cardinality,
            cardinality_exact,
            top_values,
            drift_mask,
        });
    }

    SchemaReport {
        total_lines: ch.total_lines,
        valid_lines,
        malformed_lines: ch.malformed_lines,
        blank_lines: ch.blank_lines,
        drift_count,
        fields,
    }
}

#[inline(never)]
fn write_bitmask_names(jb: &mut JsonBuf, key: &str, mask: u8, names: &[&str]) {
    jb.ckey(key);
    jb.ch('[');
    let mut first = true;
    for (i, &name) in names.iter().enumerate() {
        if (mask & (1 << i)) != 0 {
            if !first {
                jb.ch(',');
            }
            jb.str(name);
            first = false;
        }
    }
    jb.ch(']');
}

#[inline(never)]
fn write_envelope_head(jb: &mut JsonBuf, cmd: &str, total: u64, valid: u64, malformed: u64) {
    jb.ch('{');
    jb.kv_bool(false, "ok", true);
    jb.kv_str(true, "command", cmd);
    jb.kv_u64(true, "total_lines", total);
    jb.kv_u64(true, "valid_lines", valid);
    jb.kv_u64(true, "malformed_lines", malformed);
}

pub fn format_schema_json(rep: &SchemaReport) -> String {
    let mut jb = JsonBuf::with_capacity(512 + rep.fields.len() * 192);
    write_envelope_head(&mut jb, "schema", rep.total_lines, rep.valid_lines, rep.malformed_lines);
    jb.kv_u64(true, "blank_lines", rep.blank_lines);
    jb.kv_u64(true, "count", rep.fields.len() as u64);
    jb.kv_u64(true, "drift_count", rep.drift_count);
    jb.ckey("items");
    jb.ch('[');
    for (i, f) in rep.fields.iter().enumerate() {
        if i > 0 {
            jb.ch(',');
        }
        jb.ch('{');
        jb.kv_str(false, "path", &f.path);
        jb.kv_u64(true, "present", f.present);
        jb.kv_f64(true, "presence_pct", f.presence_pct);
        jb.kv_u64(true, "nulls", f.nulls);
        jb.kv_u64(true, "first_line", f.first_line);
        jb.kv_u64(true, "last_line", f.last_line);
        jb.kv_u64(true, "cardinality", f.cardinality);
        jb.kv_bool(true, "cardinality_exact", f.cardinality_exact);
        if let Some(mn) = f.num_min {
            jb.kv_f64(true, "min", mn);
        }
        if let Some(mx) = f.num_max {
            jb.kv_f64(true, "max", mx);
        }
        jb.ckey("types");
        jb.ch('{');
        let mut first_t = true;
        for (ti, &tname) in TYPE_NAMES.iter().enumerate() {
            let tcnt = f.type_counts[ti];
            if tcnt > 0 {
                jb.kv_u64(!first_t, tname, tcnt);
                first_t = false;
            }
        }
        jb.ch('}');
        jb.ckey("top_values");
        jb.ch('[');
        for (vi, (val, cnt)) in f.top_values.iter().enumerate() {
            if vi > 0 {
                jb.ch(',');
            }
            jb.ch('{');
            jb.kv_str(false, "value", val);
            jb.kv_u64(true, "count", *cnt);
            jb.ch('}');
        }
        jb.ch(']');
        write_bitmask_names(&mut jb, "drift_flags", f.drift_mask, &DRIFT_NAMES);
        jb.ch('}');
    }
    jb.raw("]}");
    jb.into_string()
}

// ============================================================================
// 2. AGGREGATION (--group-by + --metric + --where + EXACT p50/p95/p99)
// ============================================================================

pub struct AggConfig {
    pub group_by: Option<String>,
    pub metric: String,
    pub wheres: Vec<WhereClause>,
}

pub struct AggChunk {
    pub total_lines: u64,
    pub valid_lines: u64,
    pub malformed_lines: u64,
    pub matched_lines: u64,
    pub missing_metric_lines: u64,
    pub groups: FastByteMap<Vec<f64>>,
}

pub fn scan_agg_chunk(chunk: &[u8], cfg: &AggConfig) -> AggChunk {
    let mut out = AggChunk {
        total_lines: 0,
        valid_lines: 0,
        malformed_lines: 0,
        matched_lines: 0,
        missing_metric_lines: 0,
        groups: FastByteMap::with_capacity(16),
    };

    let has_group = cfg
        .group_by
        .as_deref()
        .map(|s| !s.is_empty() && s != "*")
        .unwrap_or(false);
    let mut paths = Vec::with_capacity(2 + cfg.wheres.len());
    paths.push(CompiledPath::parse(&cfg.metric));
    let group_idx = if has_group {
        paths.push(CompiledPath::parse(cfg.group_by.as_deref().unwrap_or("")));
        1usize
    } else {
        0usize
    };
    let where_start = paths.len();
    for w in &cfg.wheres {
        paths.push(w.path.clone());
    }

    let mut projected: Vec<Option<RawVal<'_>>> = vec![None; paths.len()];
    let mut scratch = ProjectScratch::new();
    let mut tmp = Vec::with_capacity(64);
    let mut gbuf = Vec::with_capacity(64);
    let mut lines = LineScanner::new(chunk);

    while let Some(line) = lines.next_line() {
        if is_blank_line(line) {
            continue;
        }
        out.total_lines += 1;
        if !scan_project_line(line, &paths, &mut projected, &mut scratch) {
            out.malformed_lines += 1;
            continue;
        }
        out.valid_lines += 1;

        if !cfg.wheres.is_empty() && !eval_all_wheres(&projected, where_start, &cfg.wheres, &mut tmp) {
            continue;
        }
        out.matched_lines += 1;

        let metric_val = match projected[0] {
            Some(RawVal::Num(nb)) => parse_f64(nb),
            Some(v @ RawVal::Str { .. }) => parse_f64(v.as_text_bytes(&mut tmp)),
            _ => None,
        };
        let Some(num) = metric_val else {
            out.missing_metric_lines += 1;
            continue;
        };

        let gkey: &[u8] = if has_group {
            match projected[group_idx] {
                Some(RawVal::Null) | None => b"(missing)",
                Some(v) => v.as_text_bytes(&mut gbuf),
            }
        } else {
            b"*"
        };

        let vec_ref = out.groups.get_or_insert_with(gkey, || Vec::with_capacity(64));
        vec_ref.push(num);
    }

    out
}

pub struct StatSummary {
    pub group: String,
    pub count: u64,
    pub sum: f64,
    pub mean: f64,
    pub min: f64,
    pub max: f64,
    pub p50: f64,
    pub p95: f64,
    pub p99: f64,
}

fn summarize_values(group: String, vals: &mut [f64]) -> StatSummary {
    let n = vals.len() as u64;
    if n == 0 {
        return StatSummary {
            group,
            count: 0,
            sum: 0.0,
            mean: 0.0,
            min: 0.0,
            max: 0.0,
            p50: 0.0,
            p95: 0.0,
            p99: 0.0,
        };
    }
    let mut sum = 0.0f64;
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    for &v in vals.iter() {
        sum += v;
        if v < min {
            min = v;
        }
        if v > max {
            max = v;
        }
    }
    let mean = sum / (n as f64);
    let (p50, p95, p99) = quantiles_p50_p95_p99(vals);
    StatSummary {
        group,
        count: n,
        sum,
        mean,
        min,
        max,
        p50,
        p95,
        p99,
    }
}

pub struct AggReport {
    pub group_by: String,
    pub metric: String,
    pub total_lines: u64,
    pub valid_lines: u64,
    pub malformed_lines: u64,
    pub matched_lines: u64,
    pub missing_metric_lines: u64,
    pub overall: StatSummary,
    pub groups: Vec<StatSummary>,
}

/// Pre-sized exact-order multi-chunk reduction (only compiled on native).
#[cfg(not(target_arch = "wasm32"))]
pub fn reduce_agg_chunks(chunks: Vec<AggChunk>) -> AggChunk {
    let mut total_lines = 0u64;
    let mut valid_lines = 0u64;
    let mut malformed_lines = 0u64;
    let mut matched_lines = 0u64;
    let mut missing_metric_lines = 0u64;

    // First pass: count exact lengths per group key so each merged Vec allocates ONCE!
    let mut counts: FastByteMap<usize> = FastByteMap::with_capacity(16);
    for ch in &chunks {
        total_lines += ch.total_lines;
        valid_lines += ch.valid_lines;
        malformed_lines += ch.malformed_lines;
        matched_lines += ch.matched_lines;
        missing_metric_lines += ch.missing_metric_lines;
        for (k, v) in ch.groups.index.keys.iter().zip(ch.groups.vals.iter()) {
            let slot = counts.get_or_insert_with(k, || 0);
            *slot += v.len();
        }
    }

    let mut groups: FastByteMap<Vec<f64>> = FastByteMap::with_capacity(counts.len().max(4));
    for (k, &cap) in counts.index.keys.iter().zip(counts.vals.iter()) {
        groups.get_or_insert_with(k, || Vec::with_capacity(cap));
    }

    for ch in chunks {
        for (k, v) in ch.groups.index.keys.iter().zip(ch.groups.vals.iter()) {
            if let Some(idx) = groups.get_index(k) {
                groups.vals[idx].extend_from_slice(v);
            }
        }
    }

    AggChunk {
        total_lines,
        valid_lines,
        malformed_lines,
        matched_lines,
        missing_metric_lines,
        groups,
    }
}

/// Finalize a single reduced `AggChunk`, parallelizing independent group quantiles on native!
pub fn finalize_agg_chunk(ch: AggChunk, cfg: &AggConfig, threads: usize) -> AggReport {
    let keys = ch.groups.index.keys;
    let mut vals = ch.groups.vals;
    let key_order = sort_indices(keys.len(), &mut |a, b| keys[a].cmp(&keys[b]));

    let mut total_vals = 0usize;
    for v in &vals {
        total_vals += v.len();
    }
    let mut all_vals = Vec::with_capacity(total_vals);
    let mut ordered_pairs: Vec<(String, Vec<f64>)> = Vec::with_capacity(key_order.len());
    for &idx in &key_order {
        all_vals.extend_from_slice(&vals[idx]);
        let gname = bytes_to_string(&keys[idx]);
        let gvals = core::mem::take(&mut vals[idx]);
        ordered_pairs.push((gname, gvals));
    }

    #[cfg(not(target_arch = "wasm32"))]
    let (overall, groups) = if threads > 1 && ordered_pairs.len() >= 2 && total_vals >= 8192 {
        std::thread::scope(|scope| {
            let overall_h = scope.spawn(move || summarize_values(String::from("*"), &mut all_vals));
            let mut handles = Vec::with_capacity(ordered_pairs.len());
            for (gname, mut gvals) in ordered_pairs {
                handles.push(scope.spawn(move || summarize_values(gname, &mut gvals)));
            }
            let overall = overall_h.join().expect("overall agg thread panicked");
            let mut groups = Vec::with_capacity(handles.len());
            for h in handles {
                groups.push(h.join().expect("group agg thread panicked"));
            }
            (overall, groups)
        })
    } else {
        let overall = summarize_values(String::from("*"), &mut all_vals);
        let groups = ordered_pairs
            .into_iter()
            .map(|(gname, mut gvals)| summarize_values(gname, &mut gvals))
            .collect();
        (overall, groups)
    };

    #[cfg(target_arch = "wasm32")]
    let (overall, groups) = {
        let _ = threads;
        let overall = summarize_values(String::from("*"), &mut all_vals);
        let groups: Vec<StatSummary> = ordered_pairs
            .into_iter()
            .map(|(gname, mut gvals)| summarize_values(gname, &mut gvals))
            .collect();
        (overall, groups)
    };

    #[cfg(not(target_arch = "wasm32"))]
    let groups = {
        let mut g = groups;
        let out_order = sort_indices(g.len(), &mut |a, b| {
            g[b].count
                .cmp(&g[a].count)
                .then_with(|| g[a].group.cmp(&g[b].group))
        });
        let mut sorted_groups = Vec::with_capacity(g.len());
        let mut slots: Vec<Option<StatSummary>> = g.drain(..).map(Some).collect();
        for idx in out_order {
            if let Some(s) = slots[idx].take() {
                sorted_groups.push(s);
            }
        }
        sorted_groups
    };
    #[cfg(target_arch = "wasm32")]
    let groups = {
        let mut g = groups;
        // Tiny in-place selection/insertion sort for group summary list (typically <64 groups)
        for i in 1..g.len() {
            let mut j = i;
            while j > 0
                && (g[j].count > g[j - 1].count
                    || (g[j].count == g[j - 1].count && g[j].group < g[j - 1].group))
            {
                g.swap(j, j - 1);
                j -= 1;
            }
        }
        g
    };

    AggReport {
        group_by: cfg
            .group_by
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| String::from("*")),
        metric: cfg.metric.clone(),
        total_lines: ch.total_lines,
        valid_lines: ch.valid_lines,
        malformed_lines: ch.malformed_lines,
        matched_lines: ch.matched_lines,
        missing_metric_lines: ch.missing_metric_lines,
        overall,
        groups,
    }
}

fn write_stat_obj(jb: &mut JsonBuf, s: &StatSummary, include_group: bool) {
    jb.ch('{');
    let mut comma = false;
    if include_group {
        jb.kv_str(false, "group", &s.group);
        comma = true;
    }
    jb.kv_u64(comma, "count", s.count);
    jb.kv_f64(true, "sum", s.sum);
    jb.kv_f64(true, "mean", s.mean);
    jb.kv_f64(true, "min", s.min);
    jb.kv_f64(true, "max", s.max);
    jb.kv_f64(true, "p50", s.p50);
    jb.kv_f64(true, "p95", s.p95);
    jb.kv_f64(true, "p99", s.p99);
    jb.ch('}');
}

pub fn format_agg_json(rep: &AggReport) -> String {
    let mut jb = JsonBuf::with_capacity(512 + rep.groups.len() * 140);
    write_envelope_head(&mut jb, "agg", rep.total_lines, rep.valid_lines, rep.malformed_lines);
    jb.kv_str(true, "group_by", &rep.group_by);
    jb.kv_str(true, "metric", &rep.metric);
    jb.kv_u64(true, "matched_lines", rep.matched_lines);
    jb.kv_u64(true, "missing_metric_lines", rep.missing_metric_lines);
    jb.kv_u64(true, "count", rep.groups.len() as u64);
    jb.ckey("overall");
    write_stat_obj(&mut jb, &rep.overall, false);
    jb.ckey("items");
    jb.ch('[');
    for (i, g) in rep.groups.iter().enumerate() {
        if i > 0 {
            jb.ch(',');
        }
        write_stat_obj(&mut jb, g, true);
    }
    jb.raw("]}");
    jb.into_string()
}

// ============================================================================
// 3. SPIKES (Time-Bucketed Z-Score & MAD Latency / Error / Throughput Anomaly)
// ============================================================================

pub struct SpikesConfig {
    pub ts_field: String,
    pub metric: String,
    pub error_field: String,
    pub bucket_sec: i64,
    pub z_threshold: f64,
    pub wheres: Vec<WhereClause>,
}

pub struct BucketAcc {
    pub count: u64,
    pub error_count: u64,
    pub vals: Vec<f64>,
}

pub struct SpikesChunk {
    pub total_lines: u64,
    pub valid_lines: u64,
    pub malformed_lines: u64,
    pub matched_lines: u64,
    pub invalid_ts_lines: u64,
    pub buckets: FastI64Map<BucketAcc>,
}

#[inline(never)]
fn is_error_val(val: Option<RawVal<'_>>, is_status_field: bool, tmp: &mut Vec<u8>) -> bool {
    let Some(v) = val else {
        return false;
    };
    if is_status_field {
        match v {
            RawVal::Num(nb) => parse_f64(nb).map(|n| n >= 400.0).unwrap_or(false),
            RawVal::Bool(b) => !b,
            RawVal::Null => false,
            _ => {
                let s = v.as_text_bytes(tmp);
                if let Some(n) = parse_f64(s) {
                    return n >= 400.0;
                }
                s.eq_ignore_ascii_case(b"error")
                    || s.eq_ignore_ascii_case(b"err")
                    || s.eq_ignore_ascii_case(b"failed")
                    || s.eq_ignore_ascii_case(b"fail")
                    || s.eq_ignore_ascii_case(b"timeout")
                    || s.eq_ignore_ascii_case(b"rate_limited")
                    || s.eq_ignore_ascii_case(b"5xx")
                    || s.eq_ignore_ascii_case(b"4xx")
            }
        }
    } else {
        match v {
            RawVal::Null => false,
            RawVal::Bool(b) => b,
            RawVal::Num(nb) => parse_f64(nb).map(|n| n != 0.0).unwrap_or(false),
            _ => !v.as_text_bytes(tmp).is_empty(),
        }
    }
}

pub fn scan_spikes_chunk(chunk: &[u8], cfg: &SpikesConfig) -> SpikesChunk {
    let mut out = SpikesChunk {
        total_lines: 0,
        valid_lines: 0,
        malformed_lines: 0,
        matched_lines: 0,
        invalid_ts_lines: 0,
        buckets: FastI64Map::new(),
    };

    let bsec = cfg.bucket_sec.max(1);
    let has_err = !cfg.error_field.is_empty();
    let is_status_field = cfg.error_field.eq_ignore_ascii_case("status")
        || cfg.error_field.ends_with(".status")
        || cfg.error_field.eq_ignore_ascii_case("status_code");

    let mut paths = Vec::with_capacity(3 + cfg.wheres.len());
    paths.push(CompiledPath::parse(&cfg.ts_field));
    paths.push(CompiledPath::parse(&cfg.metric));
    let err_idx = if has_err {
        paths.push(CompiledPath::parse(&cfg.error_field));
        2usize
    } else {
        0usize
    };
    let where_start = paths.len();
    for w in &cfg.wheres {
        paths.push(w.path.clone());
    }

    let mut projected: Vec<Option<RawVal<'_>>> = vec![None; paths.len()];
    let mut scratch = ProjectScratch::new();
    let mut tmp = Vec::with_capacity(64);
    let mut lines = LineScanner::new(chunk);

    while let Some(line) = lines.next_line() {
        if is_blank_line(line) {
            continue;
        }
        out.total_lines += 1;
        if !scan_project_line(line, &paths, &mut projected, &mut scratch) {
            out.malformed_lines += 1;
            continue;
        }
        out.valid_lines += 1;

        if !cfg.wheres.is_empty() && !eval_all_wheres(&projected, where_start, &cfg.wheres, &mut tmp) {
            continue;
        }
        out.matched_lines += 1;

        let ts_sec = match projected[0] {
            Some(v @ (RawVal::Str { .. } | RawVal::Num(_))) => {
                parse_timestamp_sec(v.as_text_bytes(&mut tmp))
            }
            _ => None,
        };
        let Some(t) = ts_sec else {
            out.invalid_ts_lines += 1;
            continue;
        };

        let bucket_ts = t.div_euclid(bsec) * bsec;
        let is_err = if has_err {
            is_error_val(projected[err_idx], is_status_field, &mut tmp)
        } else {
            false
        };
        let metric_val = match projected[1] {
            Some(RawVal::Num(nb)) => parse_f64(nb),
            Some(v @ RawVal::Str { .. }) => parse_f64(v.as_text_bytes(&mut tmp)),
            _ => None,
        };

        let b = out.buckets.get_or_insert_with(bucket_ts, || BucketAcc {
            count: 0,
            error_count: 0,
            vals: Vec::with_capacity(32),
        });
        b.count += 1;
        if is_err {
            b.error_count += 1;
        }
        if let Some(m) = metric_val {
            b.vals.push(m);
        }
    }

    out
}

struct SeriesStats {
    mean: f64,
    std: f64,
    median: f64,
    mad: f64,
    mean_ad: f64,
}

#[inline(never)]
fn compute_series_stats(vals: &[f64]) -> SeriesStats {
    let n = vals.len();
    if n == 0 {
        return SeriesStats {
            mean: 0.0,
            std: 0.0,
            median: 0.0,
            mad: 0.0,
            mean_ad: 0.0,
        };
    }
    let mut sum = 0.0f64;
    for &v in vals {
        sum += v;
    }
    let mean = sum / (n as f64);
    let mut var = 0.0f64;
    for &v in vals {
        let d = v - mean;
        var += d * d;
    }
    let std = sqrt_f64(var / (n as f64));

    let mut copy = vals.to_vec();
    let median = exact_median_f64(&mut copy);
    let mut abs_dev = Vec::with_capacity(n);
    let mut abs_sum = 0.0f64;
    for &v in vals {
        let d = (v - median).abs();
        abs_sum += d;
        abs_dev.push(d);
    }
    let mean_ad = abs_sum / (n as f64);
    let mad = exact_median_f64(&mut abs_dev);
    SeriesStats {
        mean,
        std,
        median,
        mad,
        mean_ad,
    }
}

#[inline(never)]
fn score_z_and_mad(x: f64, st: &SeriesStats) -> (f64, f64) {
    let z = if st.std > 1e-12 { (x - st.mean) / st.std } else { 0.0 };
    let mad_z = if st.mad > 1e-12 {
        0.674_489_75 * (x - st.median) / st.mad
    } else if st.mean_ad > 1e-12 {
        0.797_884_56 * (x - st.median) / st.mean_ad
    } else if (x - st.median).abs() > 1e-9 {
        if x > st.median { 99.0 } else { -99.0 }
    } else {
        0.0
    };
    (z, mad_z)
}

pub struct BucketSummary {
    pub bucket_ts: i64,
    pub bucket_iso: String,
    pub count: u64,
    pub error_count: u64,
    pub error_rate: f64,
    pub mean: f64,
    pub p50: f64,
    pub p95: f64,
    pub p99: f64,
    pub max: f64,
    pub z_score: f64,
    pub mad_z: f64,
    pub error_z_score: f64,
    pub error_mad_z: f64,
    pub throughput_z_score: f64,
    pub throughput_mad_z: f64,
    pub is_spike: bool,
    pub reason_mask: u8,
}

impl BucketSummary {
    pub fn has_reason(&self, name: &str) -> bool {
        for (i, &n) in REASON_NAMES.iter().enumerate() {
            if n == name {
                return (self.reason_mask & (1 << i)) != 0;
            }
        }
        false
    }
}

pub struct SpikesReport {
    pub ts_field: String,
    pub metric: String,
    pub error_field: String,
    pub bucket_sec: i64,
    pub z_threshold: f64,
    pub total_lines: u64,
    pub valid_lines: u64,
    pub malformed_lines: u64,
    pub matched_lines: u64,
    pub invalid_ts_lines: u64,
    pub baseline_median_p95: f64,
    pub baseline_mad_p95: f64,
    pub baseline_mean_p95: f64,
    pub baseline_std_p95: f64,
    pub baseline_median_error_rate: f64,
    pub baseline_median_throughput: f64,
    pub buckets: Vec<BucketSummary>,
    pub spike_indices: Vec<usize>,
}

#[cfg(not(target_arch = "wasm32"))]
pub fn reduce_spikes_chunks(mut chunks: Vec<SpikesChunk>) -> SpikesChunk {
    if chunks.is_empty() {
        return SpikesChunk {
            total_lines: 0,
            valid_lines: 0,
            malformed_lines: 0,
            matched_lines: 0,
            invalid_ts_lines: 0,
            buckets: FastI64Map::new(),
        };
    }
    let mut acc = chunks.remove(0);
    for ch in chunks {
        acc.total_lines += ch.total_lines;
        acc.valid_lines += ch.valid_lines;
        acc.malformed_lines += ch.malformed_lines;
        acc.matched_lines += ch.matched_lines;
        acc.invalid_ts_lines += ch.invalid_ts_lines;
        for (ts, mut b) in ch.buckets.keys.into_iter().zip(ch.buckets.vals.into_iter()) {
            let slot = acc.buckets.get_or_insert_with(ts, || BucketAcc {
                count: 0,
                error_count: 0,
                vals: Vec::new(),
            });
            slot.count += b.count;
            slot.error_count += b.error_count;
            slot.vals.append(&mut b.vals);
        }
    }
    acc
}

pub fn finalize_spikes_chunk(ch: SpikesChunk, cfg: &SpikesConfig) -> SpikesReport {
    let keys = ch.buckets.keys;
    let mut vals = ch.buckets.vals;
    let order = sort_indices(keys.len(), &mut |a, b| keys[a].cmp(&keys[b]));

    let mut buckets = Vec::with_capacity(order.len());
    let mut p95_series = Vec::with_capacity(order.len());
    let mut err_series = Vec::with_capacity(order.len());
    let mut tput_series = Vec::with_capacity(order.len());

    for idx in order {
        let ts = keys[idx];
        let acc = &mut vals[idx];
        let error_rate = if acc.count > 0 {
            (acc.error_count as f64) / (acc.count as f64)
        } else {
            0.0
        };
        let stat = summarize_values(String::new(), &mut acc.vals);
        p95_series.push(stat.p95);
        err_series.push(error_rate);
        tput_series.push(acc.count as f64);

        buckets.push(BucketSummary {
            bucket_ts: ts,
            bucket_iso: format_iso8601(ts),
            count: acc.count,
            error_count: acc.error_count,
            error_rate,
            mean: stat.mean,
            p50: stat.p50,
            p95: stat.p95,
            p99: stat.p99,
            max: stat.max,
            z_score: 0.0,
            mad_z: 0.0,
            error_z_score: 0.0,
            error_mad_z: 0.0,
            throughput_z_score: 0.0,
            throughput_mad_z: 0.0,
            is_spike: false,
            reason_mask: 0,
        });
    }

    let p95_st = compute_series_stats(&p95_series);
    let err_st = compute_series_stats(&err_series);
    let tput_st = compute_series_stats(&tput_series);

    let thr = cfg.z_threshold.max(0.1);
    let mut spike_indices = Vec::new();

    for (i, b) in buckets.iter_mut().enumerate() {
        let (z, mz) = score_z_and_mad(b.p95, &p95_st);
        let (ez, emz) = score_z_and_mad(b.error_rate, &err_st);
        let (tz, tmz) = score_z_and_mad(b.count as f64, &tput_st);
        b.z_score = z;
        b.mad_z = mz;
        b.error_z_score = ez;
        b.error_mad_z = emz;
        b.throughput_z_score = tz;
        b.throughput_mad_z = tmz;

        if (mz >= thr || z >= thr) && b.p95 > p95_st.median {
            b.reason_mask |= 1;
        }
        if (emz >= thr || ez >= thr) && b.error_count > 0 && b.error_rate > err_st.median + 0.01 {
            b.reason_mask |= 2;
        }
        if (tmz.abs() >= thr || tz.abs() >= thr)
            && tput_st.median >= 5.0
            && ((b.count as f64) - tput_st.median).abs() > tput_st.median * 0.35
        {
            b.reason_mask |= 4;
        }

        if b.reason_mask != 0 {
            b.is_spike = true;
            spike_indices.push(i);
        }
    }

    SpikesReport {
        ts_field: cfg.ts_field.clone(),
        metric: cfg.metric.clone(),
        error_field: cfg.error_field.clone(),
        bucket_sec: cfg.bucket_sec.max(1),
        z_threshold: thr,
        total_lines: ch.total_lines,
        valid_lines: ch.valid_lines,
        malformed_lines: ch.malformed_lines,
        matched_lines: ch.matched_lines,
        invalid_ts_lines: ch.invalid_ts_lines,
        baseline_median_p95: p95_st.median,
        baseline_mad_p95: p95_st.mad,
        baseline_mean_p95: p95_st.mean,
        baseline_std_p95: p95_st.std,
        baseline_median_error_rate: err_st.median,
        baseline_median_throughput: tput_st.median,
        buckets,
        spike_indices,
    }
}

fn write_bucket_obj(jb: &mut JsonBuf, b: &BucketSummary) {
    jb.ch('{');
    jb.kv_i64(false, "bucket_ts", b.bucket_ts);
    jb.kv_str(true, "bucket_iso", &b.bucket_iso);
    jb.kv_u64(true, "count", b.count);
    jb.kv_u64(true, "error_count", b.error_count);
    jb.kv_f64(true, "error_rate", b.error_rate);
    jb.kv_f64(true, "mean", b.mean);
    jb.kv_f64(true, "p50", b.p50);
    jb.kv_f64(true, "p95", b.p95);
    jb.kv_f64(true, "p99", b.p99);
    jb.kv_f64(true, "max", b.max);
    jb.kv_f64(true, "z_score", b.z_score);
    jb.kv_f64(true, "mad_z", b.mad_z);
    jb.kv_f64(true, "error_z_score", b.error_z_score);
    jb.kv_f64(true, "error_mad_z", b.error_mad_z);
    jb.kv_f64(true, "throughput_z_score", b.throughput_z_score);
    jb.kv_f64(true, "throughput_mad_z", b.throughput_mad_z);
    jb.kv_bool(true, "is_spike", b.is_spike);
    write_bitmask_names(jb, "reasons", b.reason_mask, &REASON_NAMES);
    jb.ch('}');
}

pub fn format_spikes_json(rep: &SpikesReport) -> String {
    let mut jb = JsonBuf::with_capacity(512 + rep.buckets.len() * 240);
    write_envelope_head(&mut jb, "spikes", rep.total_lines, rep.valid_lines, rep.malformed_lines);
    jb.kv_str(true, "ts_field", &rep.ts_field);
    jb.kv_str(true, "metric", &rep.metric);
    jb.kv_str(true, "error_field", &rep.error_field);
    jb.kv_i64(true, "bucket_sec", rep.bucket_sec);
    jb.kv_f64(true, "z_threshold", rep.z_threshold);
    jb.kv_u64(true, "matched_lines", rep.matched_lines);
    jb.kv_u64(true, "invalid_ts_lines", rep.invalid_ts_lines);
    jb.kv_u64(true, "bucket_count", rep.buckets.len() as u64);
    jb.kv_u64(true, "count", rep.spike_indices.len() as u64);

    jb.ckey("baseline");
    jb.ch('{');
    jb.kv_f64(false, "median_p95", rep.baseline_median_p95);
    jb.kv_f64(true, "mad_p95", rep.baseline_mad_p95);
    jb.kv_f64(true, "mean_p95", rep.baseline_mean_p95);
    jb.kv_f64(true, "std_p95", rep.baseline_std_p95);
    jb.kv_f64(true, "median_error_rate", rep.baseline_median_error_rate);
    jb.kv_f64(true, "median_throughput", rep.baseline_median_throughput);
    jb.ch('}');

    jb.ckey("items");
    jb.ch('[');
    for (i, &idx) in rep.spike_indices.iter().enumerate() {
        if i > 0 {
            jb.ch(',');
        }
        write_bucket_obj(&mut jb, &rep.buckets[idx]);
    }
    jb.ch(']');

    jb.ckey("buckets");
    jb.ch('[');
    for (i, b) in rep.buckets.iter().enumerate() {
        if i > 0 {
            jb.ch(',');
        }
        write_bucket_obj(&mut jb, b);
    }
    jb.raw("]}");
    jb.into_string()
}

// ============================================================================
// 4. FILTER (Streaming NDJSON / CSV + --json Envelope)
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterFormat {
    Ndjson,
    Csv,
}

pub struct FilterConfig {
    pub wheres: Vec<WhereClause>,
    pub select: Vec<String>,
    pub format: FilterFormat,
    pub limit: usize,
}

pub struct FilterChunk {
    pub total_lines: u64,
    pub valid_lines: u64,
    pub malformed_lines: u64,
    pub matched_lines: u64,
    pub out_rows: Vec<u8>,
    pub row_ends: Vec<usize>,
}

pub fn infer_first_keys(data: &[u8]) -> Vec<String> {
    let mut lines = LineScanner::new(data);
    while let Some(line) = lines.next_line() {
        if !is_blank_line(line) {
            if let Some(k) = scan_top_level_keys(line) {
                return k;
            }
        }
    }
    Vec::new()
}

#[inline(never)]
fn push_csv_cell(out: &mut Vec<u8>, bytes: &[u8]) {
    let needs_quote = bytes
        .iter()
        .any(|&b| b == b',' || b == b'"' || b == b'\n' || b == b'\r');
    if !needs_quote {
        out.extend_from_slice(bytes);
    } else {
        out.push(b'"');
        for &b in bytes {
            if b == b'"' {
                out.push(b'"');
            }
            out.push(b);
        }
        out.push(b'"');
    }
}

fn push_json_val(out: &mut Vec<u8>, val: Option<RawVal<'_>>) {
    match val {
        None | Some(RawVal::Null) => out.extend_from_slice(b"null"),
        Some(RawVal::Bool(true)) => out.extend_from_slice(b"true"),
        Some(RawVal::Bool(false)) => out.extend_from_slice(b"false"),
        Some(RawVal::Num(nb)) => out.extend_from_slice(nb),
        Some(RawVal::RawJson(rb)) => out.extend_from_slice(rb),
        Some(RawVal::Str { raw, .. }) => {
            out.push(b'"');
            out.extend_from_slice(raw);
            out.push(b'"');
        }
    }
}

pub fn scan_filter_chunk(chunk: &[u8], cfg: &FilterConfig, effective_select: &[String]) -> FilterChunk {
    let mut out = FilterChunk {
        total_lines: 0,
        valid_lines: 0,
        malformed_lines: 0,
        matched_lines: 0,
        out_rows: Vec::with_capacity(chunk.len().min(65_536) / 4),
        row_ends: Vec::new(),
    };

    let select_count = effective_select.len();
    let mut paths = Vec::with_capacity(select_count + cfg.wheres.len());
    for s in effective_select {
        paths.push(CompiledPath::parse(s));
    }
    let where_start = paths.len();
    for w in &cfg.wheres {
        paths.push(w.path.clone());
    }

    let mut pre_keys: Vec<Vec<u8>> = Vec::with_capacity(select_count);
    if cfg.format == FilterFormat::Ndjson && select_count > 0 {
        for s in effective_select {
            let mut jb = JsonBuf::with_capacity(s.len() + 3);
            jb.key(s);
            pre_keys.push(jb.into_string().into_bytes());
        }
    }

    let mut projected: Vec<Option<RawVal<'_>>> = vec![None; paths.len()];
    let mut scratch = ProjectScratch::new();
    let mut tmp = Vec::with_capacity(64);
    let track_ends = cfg.limit > 0;
    let mut lines = LineScanner::new(chunk);

    while let Some(line) = lines.next_line() {
        if is_blank_line(line) {
            continue;
        }
        out.total_lines += 1;
        if !scan_project_line(line, &paths, &mut projected, &mut scratch) {
            out.malformed_lines += 1;
            continue;
        }
        out.valid_lines += 1;

        if !cfg.wheres.is_empty() && !eval_all_wheres(&projected, where_start, &cfg.wheres, &mut tmp) {
            continue;
        }
        out.matched_lines += 1;

        if cfg.limit > 0 && out.row_ends.len() >= cfg.limit {
            continue;
        }

        match cfg.format {
            FilterFormat::Ndjson => {
                if select_count == 0 {
                    out.out_rows.extend_from_slice(trim_ascii_bytes(line));
                    out.out_rows.push(b'\n');
                } else {
                    out.out_rows.push(b'{');
                    for idx in 0..select_count {
                        if idx > 0 {
                            out.out_rows.push(b',');
                        }
                        out.out_rows.extend_from_slice(&pre_keys[idx]);
                        push_json_val(&mut out.out_rows, projected[idx]);
                    }
                    out.out_rows.extend_from_slice(b"}\n");
                }
            }
            FilterFormat::Csv => {
                for idx in 0..select_count {
                    if idx > 0 {
                        out.out_rows.push(b',');
                    }
                    match projected[idx] {
                        None | Some(RawVal::Null) => {}
                        Some(v) => {
                            let cell = v.as_text_bytes(&mut tmp);
                            push_csv_cell(&mut out.out_rows, cell);
                        }
                    }
                }
                out.out_rows.push(b'\n');
            }
        }

        if track_ends {
            out.row_ends.push(out.out_rows.len());
        }
    }

    out
}

pub struct FilterReport {
    pub format: FilterFormat,
    pub total_lines: u64,
    pub valid_lines: u64,
    pub malformed_lines: u64,
    pub matched_lines: u64,
    pub emitted_lines: u64,
    pub truncated: bool,
    pub columns: Vec<String>,
    pub output: String,
}

#[cfg(target_arch = "wasm32")]
pub fn finalize_filter_chunks(
    mut chunks: Vec<FilterChunk>,
    cfg: &FilterConfig,
    effective_select: Vec<String>,
) -> FilterReport {
    let ch = chunks.pop().unwrap_or(FilterChunk {
        total_lines: 0,
        valid_lines: 0,
        malformed_lines: 0,
        matched_lines: 0,
        out_rows: Vec::new(),
        row_ends: Vec::new(),
    });
    let mut out_bytes = Vec::with_capacity(ch.out_rows.len() + 64);
    if cfg.format == FilterFormat::Csv && !effective_select.is_empty() {
        for (i, col) in effective_select.iter().enumerate() {
            if i > 0 {
                out_bytes.push(b',');
            }
            push_csv_cell(&mut out_bytes, col.as_bytes());
        }
        out_bytes.push(b'\n');
    }
    out_bytes.extend_from_slice(&ch.out_rows);
    let emitted = if cfg.limit == 0 {
        ch.matched_lines
    } else {
        ch.row_ends.len() as u64
    };
    FilterReport {
        format: cfg.format,
        total_lines: ch.total_lines,
        valid_lines: ch.valid_lines,
        malformed_lines: ch.malformed_lines,
        matched_lines: ch.matched_lines,
        emitted_lines: emitted,
        truncated: cfg.limit > 0 && ch.matched_lines > emitted,
        columns: effective_select,
        output: bytes_to_string(&out_bytes),
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn finalize_filter_chunks(
    chunks: Vec<FilterChunk>,
    cfg: &FilterConfig,
    effective_select: Vec<String>,
) -> FilterReport {
    let mut total_lines = 0u64;
    let mut valid_lines = 0u64;
    let mut malformed_lines = 0u64;
    let mut matched_lines = 0u64;

    let mut total_bytes = 0usize;
    for ch in &chunks {
        total_bytes += ch.out_rows.len();
    }
    let mut out_bytes = Vec::with_capacity(total_bytes + 128);

    if cfg.format == FilterFormat::Csv && !effective_select.is_empty() {
        for (i, col) in effective_select.iter().enumerate() {
            if i > 0 {
                out_bytes.push(b',');
            }
            push_csv_cell(&mut out_bytes, col.as_bytes());
        }
        out_bytes.push(b'\n');
    }

    let mut emitted = 0u64;
    let mut truncated = false;

    for ch in chunks {
        total_lines += ch.total_lines;
        valid_lines += ch.valid_lines;
        malformed_lines += ch.malformed_lines;
        matched_lines += ch.matched_lines;

        if cfg.limit == 0 {
            out_bytes.extend_from_slice(&ch.out_rows);
            emitted += ch.matched_lines;
        } else {
            let rem = (cfg.limit as u64).saturating_sub(emitted) as usize;
            if rem == 0 {
                if ch.matched_lines > 0 {
                    truncated = true;
                }
                continue;
            }
            let avail = ch.row_ends.len();
            if avail == 0 {
                continue;
            }
            if avail <= rem {
                out_bytes.extend_from_slice(&ch.out_rows);
                emitted += avail as u64;
                if ch.matched_lines > avail as u64 {
                    truncated = true;
                }
            } else {
                let cut = ch.row_ends[rem - 1];
                out_bytes.extend_from_slice(&ch.out_rows[..cut]);
                emitted += rem as u64;
                truncated = true;
            }
        }
    }

    if cfg.limit > 0 && matched_lines > emitted {
        truncated = true;
    }

    FilterReport {
        format: cfg.format,
        total_lines,
        valid_lines,
        malformed_lines,
        matched_lines,
        emitted_lines: emitted,
        truncated,
        columns: effective_select,
        output: bytes_to_string(&out_bytes),
    }
}

pub fn format_filter_json(rep: &FilterReport) -> String {
    let mut jb = JsonBuf::with_capacity(256 + rep.output.len());
    write_envelope_head(&mut jb, "filter", rep.total_lines, rep.valid_lines, rep.malformed_lines);
    jb.kv_str(
        true,
        "format",
        match rep.format {
            FilterFormat::Ndjson => "ndjson",
            FilterFormat::Csv => "csv",
        },
    );
    jb.kv_u64(true, "matched_lines", rep.matched_lines);
    jb.kv_u64(true, "count", rep.emitted_lines);
    jb.kv_bool(true, "truncated", rep.truncated);
    match rep.format {
        FilterFormat::Ndjson => {
            jb.ckey("items");
            jb.ch('[');
            let mut first = true;
            for line in rep.output.lines() {
                let t = line.trim();
                if t.is_empty() {
                    continue;
                }
                if !first {
                    jb.ch(',');
                }
                jb.raw(t);
                first = false;
            }
            jb.ch(']');
        }
        FilterFormat::Csv => {
            jb.kv_str(true, "csv", &rep.output);
        }
    }
    jb.ch('}');
    jb.into_string()
}

pub fn error_json(code: &str, message: &str) -> String {
    let mut jb = JsonBuf::with_capacity(64 + code.len() + message.len());
    jb.ch('{');
    jb.kv_bool(false, "ok", false);
    jb.kv_str(true, "error", message);
    jb.kv_str(true, "code", code);
    jb.ch('}');
    jb.into_string()
}
