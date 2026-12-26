//! Compact zero-dependency utilities (`no_std` + `alloc` compatible, zero `core::fmt` bloat).
//! Includes exact ASCII f64 parsing, ISO-8601 <-> Unix epoch conversion, non-generic `ByteIndex`
//! hash table, compact Shell sort & introselect quantiles, and a tiny JSON serializer.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cmp::Ordering;

/// Exact IEEE-754 powers of 10 from 10^0 to 10^22.
const POW10: [f64; 23] = [
    1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16,
    1e17, 1e18, 1e19, 1e20, 1e21, 1e22,
];

/// Compact UTF-8 lossy conversion without pulling `alloc::string::String::from_utf8_lossy` tables.
#[inline(never)]
pub fn bytes_to_string(bytes: &[u8]) -> String {
    if let Ok(s) = core::str::from_utf8(bytes) {
        return String::from(s);
    }
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b < 0x80 {
            out.push(b as char);
            i += 1;
        } else {
            let mut matched = false;
            for w in 2..=4 {
                if let Some(sl) = bytes.get(i..i + w) {
                    if let Ok(s) = core::str::from_utf8(sl) {
                        out.push_str(s);
                        i += w;
                        matched = true;
                        break;
                    }
                }
            }
            if !matched {
                out.push('\u{FFFD}');
                i += 1;
            }
        }
    }
    out
}

/// Fast exact ASCII JSON number parser to `f64` (avoids `core::num::dec2flt` tables in WASM).
#[inline(never)]
pub fn parse_f64(bytes: &[u8]) -> Option<f64> {
    if bytes.is_empty() {
        return None;
    }
    let mut i = 0usize;
    let neg = if bytes[0] == b'-' {
        i = 1;
        true
    } else {
        false
    };
    if i >= bytes.len() {
        return None;
    }

    let mut mantissa: u64 = 0;
    let mut sig_digits: u32 = 0;
    let mut extra_int_digits: i32 = 0;
    let mut frac_digits: i32 = 0;
    let mut saw_digit = false;

    while i < bytes.len() && bytes[i].is_ascii_digit() {
        let d = (bytes[i] - b'0') as u64;
        saw_digit = true;
        if mantissa != 0 || d != 0 {
            if sig_digits < 18 {
                mantissa = mantissa * 10 + d;
                sig_digits += 1;
            } else {
                extra_int_digits += 1;
            }
        }
        i += 1;
    }

    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        let frac_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            let d = (bytes[i] - b'0') as u64;
            saw_digit = true;
            if mantissa != 0 || d != 0 {
                if sig_digits < 18 {
                    mantissa = mantissa * 10 + d;
                    sig_digits += 1;
                    frac_digits += 1;
                }
            } else {
                frac_digits += 1;
            }
            i += 1;
        }
        if i == frac_start {
            return None;
        }
    }

    if !saw_digit {
        return None;
    }

    let mut exp: i32 = extra_int_digits - frac_digits;
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        i += 1;
        let exp_neg = if i < bytes.len() && bytes[i] == b'-' {
            i += 1;
            true
        } else {
            if i < bytes.len() && bytes[i] == b'+' {
                i += 1;
            }
            false
        };
        let exp_start = i;
        let mut e_val: i32 = 0;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            if e_val < 10_000 {
                e_val = e_val * 10 + (bytes[i] - b'0') as i32;
            }
            i += 1;
        }
        if i == exp_start {
            return None;
        }
        exp = if exp_neg { exp - e_val } else { exp + e_val };
    }

    if i != bytes.len() {
        return None;
    }
    if mantissa == 0 {
        return Some(if neg { -0.0 } else { 0.0 });
    }

    let mut val = mantissa as f64;
    if exp > 0 {
        let mut e = exp;
        while e > 22 {
            val *= 1e22;
            e -= 22;
            if !val.is_finite() {
                return None;
            }
        }
        val *= POW10[e as usize];
    } else if exp < 0 {
        let mut e = -exp;
        while e > 22 {
            val /= 1e22;
            e -= 22;
            if val == 0.0 {
                return Some(if neg { -0.0 } else { 0.0 });
            }
        }
        val /= POW10[e as usize];
    }

    if neg {
        val = -val;
    }
    if val.is_finite() {
        Some(val)
    } else {
        None
    }
}

/// Parse an integer `i64` strictly from ASCII digits with optional leading `-`.
#[inline(never)]
pub fn parse_i64(bytes: &[u8]) -> Option<i64> {
    if bytes.is_empty() {
        return None;
    }
    let mut i = 0;
    let neg = if bytes[0] == b'-' {
        i = 1;
        true
    } else {
        false
    };
    if i >= bytes.len() {
        return None;
    }
    let mut acc: i64 = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if !b.is_ascii_digit() {
            return None;
        }
        acc = acc.checked_mul(10)?.checked_add((b - b'0') as i64)?;
        i += 1;
    }
    if neg {
        acc.checked_neg()
    } else {
        Some(acc)
    }
}

/// Howard Hinnant civil-to-days algorithm (days since 1970-01-01).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let m64 = m as u64;
    let d64 = d as u64;
    let doy = (153 * (if m64 > 2 { m64 - 3 } else { m64 + 9 }) + 2) / 5 + d64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// Howard Hinnant days-to-civil algorithm (inverse of `days_from_civil`).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}

#[inline(never)]
fn parse_2d(b: &[u8], off: usize) -> Option<u32> {
    let a = *b.get(off)?;
    let c = *b.get(off + 1)?;
    if !a.is_ascii_digit() || !c.is_ascii_digit() {
        return None;
    }
    Some(((a - b'0') * 10 + (c - b'0')) as u32)
}

/// Parse timestamp bytes (ISO-8601 string or numeric Unix sec/ms) into Unix seconds (`i64`).
#[inline(never)]
pub fn parse_timestamp_sec(bytes: &[u8]) -> Option<i64> {
    if bytes.is_empty() {
        return None;
    }
    if bytes.len() >= 19
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && (bytes[10] == b'T' || bytes[10] == b't' || bytes[10] == b' ')
        && bytes[13] == b':'
        && bytes[16] == b':'
    {
        let year = (parse_2d(bytes, 0)? as i64) * 100 + (parse_2d(bytes, 2)? as i64);
        let month = parse_2d(bytes, 5)?;
        let day = parse_2d(bytes, 8)?;
        let hour = parse_2d(bytes, 11)?;
        let min = parse_2d(bytes, 14)?;
        let sec = parse_2d(bytes, 17)?;
        if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || min > 59 || sec > 60
        {
            return None;
        }
        let mut i = 19usize;
        if bytes.get(i) == Some(&b'.') {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
        }
        let mut tz_offset_sec: i64 = 0;
        if let Some(&tz) = bytes.get(i) {
            match tz {
                b'Z' | b'z' => {}
                b'+' | b'-' => {
                    let sign = if tz == b'+' { 1i64 } else { -1i64 };
                    i += 1;
                    let oh = parse_2d(bytes, i)? as i64;
                    i += 2;
                    if bytes.get(i) == Some(&b':') {
                        i += 1;
                    }
                    let om = parse_2d(bytes, i).unwrap_or(0) as i64;
                    tz_offset_sec = sign * (oh * 3600 + om * 60);
                }
                _ => return None,
            }
        }
        let days = days_from_civil(year, month, day);
        return Some(
            days * 86_400 + (hour as i64) * 3600 + (min as i64) * 60 + (sec as i64) - tz_offset_sec,
        );
    }

    if let Some(n) = parse_i64(bytes) {
        return Some(normalize_epoch_sec(n));
    }
    const MAX_SAFE_EPOCH_F64: f64 = 1e18;
    parse_f64(bytes).and_then(|f| {
        if f.is_finite() && (-MAX_SAFE_EPOCH_F64..=MAX_SAFE_EPOCH_F64).contains(&f) {
            Some(normalize_epoch_sec(f as i64))
        } else {
            None
        }
    })
}

#[inline]
fn normalize_epoch_sec(n: i64) -> i64 {
    let abs = n.unsigned_abs();
    if abs >= 1_000_000_000_000_000 {
        n / 1_000_000
    } else if abs >= 1_000_000_000_000 {
        n / 1_000
    } else {
        n
    }
}

/// Format Unix epoch seconds into exact ISO-8601 UTC string `"YYYY-MM-DDTHH:MM:SSZ"`.
#[inline(never)]
pub fn format_iso8601(epoch_sec: i64) -> String {
    let days = epoch_sec.div_euclid(86_400);
    let rem = epoch_sec.rem_euclid(86_400) as u32;
    let (year, month, day) = civil_from_days(days);
    let y = year.max(0) as u32;
    let mut b = *b"0000-00-00T00:00:00Z";
    b[0] = b'0' + ((y / 1000) % 10) as u8;
    b[1] = b'0' + ((y / 100) % 10) as u8;
    b[2] = b'0' + ((y / 10) % 10) as u8;
    b[3] = b'0' + (y % 10) as u8;
    put2(&mut b, 5, month);
    put2(&mut b, 8, day);
    put2(&mut b, 11, rem / 3600);
    put2(&mut b, 14, (rem % 3600) / 60);
    put2(&mut b, 17, rem % 60);
    bytes_to_string(&b)
}

#[inline]
fn put2(b: &mut [u8; 20], off: usize, v: u32) {
    b[off] = b'0' + ((v / 10) % 10) as u8;
    b[off + 1] = b'0' + (v % 10) as u8;
}

/// 64-bit FNV-1a hash for byte slices (deterministic; used for cross-chunk/WASM HLL).
#[inline]
pub fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

#[inline]
fn sip_round(v0: &mut u64, v1: &mut u64, v2: &mut u64, v3: &mut u64) {
    *v0 = v0.wrapping_add(*v1);
    *v1 = v1.rotate_left(13);
    *v1 ^= *v0;
    *v0 = v0.rotate_left(32);
    *v2 = v2.wrapping_add(*v3);
    *v3 = v3.rotate_left(16);
    *v3 ^= *v2;
    *v0 = v0.wrapping_add(*v3);
    *v3 = v3.rotate_left(21);
    *v3 ^= *v0;
    *v2 = v2.wrapping_add(*v1);
    *v1 = v1.rotate_left(17);
    *v1 ^= *v2;
    *v2 = v2.rotate_left(32);
}

/// Keyed SipHash-1-3 for HashDoS-resistant table indexing (`no_std`, zero dependencies).
#[inline]
pub fn siphash13(k0: u64, k1: u64, bytes: &[u8]) -> u64 {
    let mut v0 = 0x736f_6d65_7073_6575u64 ^ k0;
    let mut v1 = 0x646f_7261_6e64_6f6du64 ^ k1;
    let mut v2 = 0x6c79_6765_6e65_7261u64 ^ k0;
    let mut v3 = 0x7465_6462_7974_6573u64 ^ k1;

    let len = bytes.len();
    let mut i = 0usize;
    while i + 8 <= len {
        let m = u64::from_le_bytes([
            bytes[i],
            bytes[i + 1],
            bytes[i + 2],
            bytes[i + 3],
            bytes[i + 4],
            bytes[i + 5],
            bytes[i + 6],
            bytes[i + 7],
        ]);
        v3 ^= m;
        sip_round(&mut v0, &mut v1, &mut v2, &mut v3);
        v0 ^= m;
        i += 8;
    }

    let mut b = ((len as u64) & 0xff) << 56;
    let rem = &bytes[i..];
    if rem.len() >= 7 {
        b |= (rem[6] as u64) << 48;
    }
    if rem.len() >= 6 {
        b |= (rem[5] as u64) << 40;
    }
    if rem.len() >= 5 {
        b |= (rem[4] as u64) << 32;
    }
    if rem.len() >= 4 {
        b |= (rem[3] as u64) << 24;
    }
    if rem.len() >= 3 {
        b |= (rem[2] as u64) << 16;
    }
    if rem.len() >= 2 {
        b |= (rem[1] as u64) << 8;
    }
    if !rem.is_empty() {
        b |= rem[0] as u64;
    }

    v3 ^= b;
    sip_round(&mut v0, &mut v1, &mut v2, &mut v3);
    v0 ^= b;

    v2 ^= 0xff;
    sip_round(&mut v0, &mut v1, &mut v2, &mut v3);
    sip_round(&mut v0, &mut v1, &mut v2, &mut v3);
    sip_round(&mut v0, &mut v1, &mut v2, &mut v3);

    v0 ^ v1 ^ v2 ^ v3
}

#[cfg(not(target_arch = "wasm32"))]
fn next_hash_seed() -> (u64, u64) {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};

    let rs = RandomState::new();
    let mut h0 = rs.build_hasher();
    h0.write_u64(0x9e37_79b9_7f4a_7c15);
    let k0 = h0.finish();
    let mut h1 = rs.build_hasher();
    h1.write_u64(0xbf58_476d_1ce4_e5b9);
    let k1 = h1.finish();
    (k0, k1)
}

#[cfg(target_arch = "wasm32")]
fn next_hash_seed() -> (u64, u64) {
    use core::sync::atomic::{AtomicUsize, Ordering};

    #[inline]
    fn splitmix64(mut z: u64) -> u64 {
        z = z.wrapping_add(0x9e37_79b9_7f4a_7c15);
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    static COUNTER: AtomicUsize = AtomicUsize::new(1);
    let c = COUNTER.fetch_add(1, Ordering::Relaxed) as u64;
    let addr = (&c as *const u64) as u64;
    let k0 = splitmix64(c.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ addr.rotate_left(17));
    let k1 = splitmix64(k0 ^ 0xbf58_476d_1ce4_e5b9);
    (k0, k1)
}

/// Non-generic open-addressed byte-key index shared by all byte maps (compiled ONCE!).
/// Uses per-instance randomly seeded SipHash-1-3 so probing cannot be hash-flooded while
/// preserving deterministic insertion order in `keys`.
pub struct ByteIndex {
    pub keys: Vec<Vec<u8>>,
    slots: Vec<u32>,
    k0: u64,
    k1: u64,
}

impl ByteIndex {
    pub fn new() -> Self {
        let (k0, k1) = next_hash_seed();
        Self {
            keys: Vec::new(),
            slots: Vec::new(),
            k0,
            k1,
        }
    }

    pub fn with_capacity(cap: usize) -> Self {
        let mut sz = 16usize;
        while sz < cap * 2 {
            sz <<= 1;
        }
        let (k0, k1) = next_hash_seed();
        Self {
            keys: Vec::with_capacity(cap),
            slots: vec![0u32; sz],
            k0,
            k1,
        }
    }

    #[inline]
    pub fn hash_key(&self, key: &[u8]) -> u64 {
        siphash13(self.k0, self.k1, key)
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.keys.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    pub fn clear(&mut self) {
        self.keys.clear();
        self.slots.clear();
    }

    #[inline(never)]
    fn grow(&mut self) {
        let new_sz = if self.slots.is_empty() {
            16
        } else {
            self.slots.len() * 2
        };
        let mask = new_sz - 1;
        let mut new_slots = vec![0u32; new_sz];
        for (idx, k) in self.keys.iter().enumerate() {
            let mut pos = (self.hash_key(k) as usize) & mask;
            while new_slots[pos] != 0 {
                pos = (pos + 1) & mask;
            }
            new_slots[pos] = (idx + 1) as u32;
        }
        self.slots = new_slots;
    }

    #[inline(never)]
    pub fn get_index(&self, key: &[u8]) -> Option<usize> {
        if self.slots.is_empty() {
            return None;
        }
        let mask = self.slots.len() - 1;
        let mut pos = (self.hash_key(key) as usize) & mask;
        loop {
            let s = self.slots[pos];
            if s == 0 {
                return None;
            }
            let idx = (s - 1) as usize;
            if self.keys[idx].as_slice() == key {
                return Some(idx);
            }
            pos = (pos + 1) & mask;
        }
    }

    /// Returns `(index, inserted_new)`.
    #[inline(never)]
    pub fn find_or_insert(&mut self, key: &[u8]) -> (usize, bool) {
        if self.slots.is_empty() || (self.keys.len() + 1) * 10 >= self.slots.len() * 7 {
            self.grow();
        }
        let mask = self.slots.len() - 1;
        let mut pos = (self.hash_key(key) as usize) & mask;
        loop {
            let s = self.slots[pos];
            if s == 0 {
                let idx = self.keys.len();
                self.keys.push(key.to_vec());
                self.slots[pos] = (idx + 1) as u32;
                return (idx, true);
            }
            let idx = (s - 1) as usize;
            if self.keys[idx].as_slice() == key {
                return (idx, false);
            }
            pos = (pos + 1) & mask;
        }
    }
}

impl Default for ByteIndex {
    fn default() -> Self {
        Self::new()
    }
}

/// Thin generic wrapper over `ByteIndex` (zero hash/probe code duplication across `V`!).
pub struct FastByteMap<V> {
    pub index: ByteIndex,
    pub vals: Vec<V>,
}

impl<V> FastByteMap<V> {
    pub fn new() -> Self {
        Self {
            index: ByteIndex::new(),
            vals: Vec::new(),
        }
    }

    pub fn with_capacity(cap: usize) -> Self {
        Self {
            index: ByteIndex::with_capacity(cap),
            vals: Vec::with_capacity(cap),
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.vals.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.vals.is_empty()
    }

    pub fn clear(&mut self) {
        self.index.clear();
        self.vals.clear();
    }

    #[inline]
    pub fn get_index(&self, key: &[u8]) -> Option<usize> {
        self.index.get_index(key)
    }

    #[inline]
    pub fn get_or_insert_with<F: FnOnce() -> V>(&mut self, key: &[u8], make: F) -> &mut V {
        let (idx, is_new) = self.index.find_or_insert(key);
        if is_new {
            self.vals.push(make());
        }
        &mut self.vals[idx]
    }
}

impl<V> Default for FastByteMap<V> {
    fn default() -> Self {
        Self::new()
    }
}

/// Compact open-addressed `i64`-keyed map for time-bucket aggregation.
pub struct FastI64Map<V> {
    pub keys: Vec<i64>,
    pub vals: Vec<V>,
    slots: Vec<u32>,
    seed: u64,
}

impl<V> FastI64Map<V> {
    pub fn new() -> Self {
        Self {
            keys: Vec::new(),
            vals: Vec::new(),
            slots: Vec::new(),
            seed: next_hash_seed().0,
        }
    }

    #[inline]
    fn hash_i64(seed: u64, x: i64) -> usize {
        let mut z = (x as u64).wrapping_add(seed).wrapping_add(0x9e3779b97f4a7c15);
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        (z ^ (z >> 31)) as usize
    }

    #[inline(never)]
    fn grow(&mut self) {
        let new_sz = if self.slots.is_empty() {
            16
        } else {
            self.slots.len() * 2
        };
        let mask = new_sz - 1;
        let mut new_slots = vec![0u32; new_sz];
        for (idx, &k) in self.keys.iter().enumerate() {
            let mut pos = Self::hash_i64(self.seed, k) & mask;
            while new_slots[pos] != 0 {
                pos = (pos + 1) & mask;
            }
            new_slots[pos] = (idx + 1) as u32;
        }
        self.slots = new_slots;
    }

    pub fn get_or_insert_with<F: FnOnce() -> V>(&mut self, key: i64, make: F) -> &mut V {
        if self.slots.is_empty() || (self.keys.len() + 1) * 10 >= self.slots.len() * 7 {
            self.grow();
        }
        let mask = self.slots.len() - 1;
        let mut pos = Self::hash_i64(self.seed, key) & mask;
        loop {
            let s = self.slots[pos];
            if s == 0 {
                let idx = self.keys.len();
                self.keys.push(key);
                self.vals.push(make());
                self.slots[pos] = (idx + 1) as u32;
                return &mut self.vals[idx];
            }
            let idx = (s - 1) as usize;
            if self.keys[idx] == key {
                return &mut self.vals[idx];
            }
            pos = (pos + 1) & mask;
        }
    }
}

impl<V> Default for FastI64Map<V> {
    fn default() -> Self {
        Self::new()
    }
}

/// Tiny index-based Shell sort (compiled ONCE using dynamic dispatch — zero monomorphization bloat!).
#[inline(never)]
pub fn sort_indices(n: usize, cmp: &mut dyn FnMut(usize, usize) -> Ordering) -> Vec<usize> {
    let mut order: Vec<usize> = (0..n).collect();
    if n < 2 {
        return order;
    }
    let mut gap = 1usize;
    while gap < n / 3 {
        gap = gap * 3 + 1;
    }
    while gap > 0 {
        for i in gap..n {
            let cur = order[i];
            let mut j = i;
            while j >= gap && cmp(order[j - gap], cur) == Ordering::Greater {
                order[j] = order[j - gap];
                j -= gap;
            }
            order[j] = cur;
        }
        gap /= 3;
    }
    order
}

/// Small in-place heapsort specialized strictly for `f64` (used only as introselect fallback).
#[inline(never)]
fn heapsort_f64(slice: &mut [f64]) {
    let n = slice.len();
    if n < 2 {
        return;
    }
    let mut start = n / 2;
    while start > 0 {
        start -= 1;
        sift_down_f64(slice, start, n);
    }
    let mut end = n;
    while end > 1 {
        end -= 1;
        slice.swap(0, end);
        sift_down_f64(slice, 0, end);
    }
}

fn sift_down_f64(slice: &mut [f64], mut root: usize, end: usize) {
    loop {
        let child = 2 * root + 1;
        if child >= end {
            break;
        }
        let mut swap_idx = root;
        if slice[swap_idx] < slice[child] {
            swap_idx = child;
        }
        if child + 1 < end && slice[swap_idx] < slice[child + 1] {
            swap_idx = child + 1;
        }
        if swap_idx == root {
            return;
        }
        slice.swap(root, swap_idx);
        root = swap_idx;
    }
}

/// Fast O(N) average, O(N log N) worst-case introselect for finite `f64` slices (native only).
#[cfg(not(target_arch = "wasm32"))]
#[inline(never)]
pub fn select_nth_f64(a: &mut [f64], k: usize) -> f64 {
    let n = a.len();
    if n == 0 {
        return 0.0;
    }
    let k = k.min(n - 1);
    let mut lo = 0usize;
    let mut hi = n - 1;
    let mut max_depth = 64u32;

    while hi > lo {
        if hi - lo <= 16 {
            for i in (lo + 1)..=hi {
                let x = a[i];
                let mut j = i;
                while j > lo && a[j - 1] > x {
                    a[j] = a[j - 1];
                    j -= 1;
                }
                a[j] = x;
            }
            return a[k];
        }
        if max_depth == 0 {
            heapsort_f64(&mut a[lo..=hi]);
            return a[k];
        }
        max_depth -= 1;

        let mid = lo + ((hi - lo) >> 1);
        if a[mid] < a[lo] {
            a.swap(lo, mid);
        }
        if a[hi] < a[lo] {
            a.swap(lo, hi);
        }
        if a[hi] < a[mid] {
            a.swap(mid, hi);
        }
        let pivot = a[mid];
        let mut lt = lo;
        let mut i = lo;
        let mut gt = hi;
        while i <= gt {
            if a[i] < pivot {
                a.swap(lt, i);
                lt += 1;
                i += 1;
            } else if a[i] > pivot {
                a.swap(i, gt);
                if gt == 0 {
                    break;
                }
                gt -= 1;
            } else {
                i += 1;
            }
        }
        if k < lt {
            if lt == 0 {
                return a[k];
            }
            hi = lt - 1;
        } else if k > gt {
            lo = gt + 1;
        } else {
            return a[k];
        }
    }
    a[k]
}

/// Exact linear-interpolated `(p50, p95, p99)`.
/// Native uses O(N) descending introselect; WASM uses compact in-place heapsort (100% bit-identical).
#[cfg(not(target_arch = "wasm32"))]
#[inline(never)]
pub fn quantiles_p50_p95_p99(vals: &mut [f64]) -> (f64, f64, f64) {
    let n = vals.len();
    if n == 0 {
        return (0.0, 0.0, 0.0);
    }
    if n == 1 {
        let v = vals[0];
        return (v, v, v);
    }
    let (p99, hi99) = quantile_on_prefix(vals, n, 99);
    let (p95, hi95) = quantile_on_prefix(&mut vals[..=hi99], n, 95);
    let (p50, _) = quantile_on_prefix(&mut vals[..=hi95], n, 50);
    (p50, p95, p99)
}

#[cfg(not(target_arch = "wasm32"))]
fn quantile_on_prefix(prefix: &mut [f64], orig_n: usize, pct: usize) -> (f64, usize) {
    let scaled = (orig_n - 1) * pct;
    let lo = scaled / 100;
    let rem = scaled % 100;
    if rem == 0 {
        let v = select_nth_f64(prefix, lo);
        (v, lo)
    } else {
        let hi = lo + 1;
        let v_hi = select_nth_f64(prefix, hi);
        let v_lo = select_nth_f64(&mut prefix[..hi], lo);
        (v_lo + (v_hi - v_lo) * (rem as f64) * 0.01, hi)
    }
}

#[cfg(target_arch = "wasm32")]
#[inline(never)]
pub fn quantiles_p50_p95_p99(vals: &mut [f64]) -> (f64, f64, f64) {
    let n = vals.len();
    if n == 0 {
        return (0.0, 0.0, 0.0);
    }
    if n == 1 {
        let v = vals[0];
        return (v, v, v);
    }
    heapsort_f64(vals);
    let pick = |pct: usize| -> f64 {
        let scaled = (n - 1) * pct;
        let lo = scaled / 100;
        let rem = scaled % 100;
        if rem == 0 {
            vals[lo]
        } else {
            vals[lo] + (vals[lo + 1] - vals[lo]) * (rem as f64) * 0.01
        }
    };
    (pick(50), pick(95), pick(99))
}

/// Exact median of finite `f64` slice (reorders slice in place).
#[inline(never)]
pub fn exact_median_f64(vals: &mut [f64]) -> f64 {
    let n = vals.len();
    if n == 0 {
        return 0.0;
    }
    if n == 1 {
        return vals[0];
    }
    let mid = n / 2;
    #[cfg(not(target_arch = "wasm32"))]
    {
        if n % 2 == 1 {
            select_nth_f64(vals, mid)
        } else {
            let v_hi = select_nth_f64(vals, mid);
            let v_lo = select_nth_f64(&mut vals[..mid], mid - 1);
            0.5 * (v_lo + v_hi)
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        heapsort_f64(vals);
        if n % 2 == 1 {
            vals[mid]
        } else {
            0.5 * (vals[mid - 1] + vals[mid])
        }
    }
}

/// Newton-Raphson `sqrt` for `no_std` (avoids libm dependency in wasm32).
#[inline]
pub fn sqrt_f64(x: f64) -> f64 {
    if x <= 0.0 || !x.is_finite() {
        return 0.0;
    }
    let bits = x.to_bits();
    let approx = ((bits >> 1) + (0x3ff0_0000_0000_0000u64 >> 1)) & 0x7fff_ffff_ffff_ffff;
    let init = f64::from_bits(approx);
    let mut g = if init > 0.0 && init.is_finite() {
        init
    } else {
        x.max(1.0)
    };
    for _ in 0..6 {
        g = 0.5 * (g + x / g);
    }
    g
}

/// Minimal `no_std` JSON serializer with zero `core::fmt` or `&str` slicing bloat.
pub struct JsonBuf {
    out: String,
}

impl JsonBuf {
    pub fn with_capacity(cap: usize) -> Self {
        Self {
            out: String::with_capacity(cap),
        }
    }

    #[inline]
    pub fn raw(&mut self, s: &str) {
        self.out.push_str(s);
    }

    #[inline]
    pub fn ch(&mut self, c: char) {
        self.out.push(c);
    }

    #[inline(never)]
    pub fn key(&mut self, k: &str) {
        self.str(k);
        self.out.push(':');
    }

    #[inline(never)]
    pub fn ckey(&mut self, k: &str) {
        self.out.push(',');
        self.key(k);
    }

    #[inline(never)]
    fn prefix(&mut self, comma: bool, k: &str) {
        if comma {
            self.out.push(',');
        }
        self.key(k);
    }

    #[inline(never)]
    pub fn kv_str(&mut self, comma: bool, k: &str, v: &str) {
        self.prefix(comma, k);
        self.str(v);
    }

    #[inline(never)]
    pub fn kv_u64(&mut self, comma: bool, k: &str, v: u64) {
        self.prefix(comma, k);
        self.u64(v);
    }

    #[inline(never)]
    pub fn kv_i64(&mut self, comma: bool, k: &str, v: i64) {
        self.prefix(comma, k);
        self.i64(v);
    }

    #[inline(never)]
    pub fn kv_f64(&mut self, comma: bool, k: &str, v: f64) {
        self.prefix(comma, k);
        self.f64(v);
    }

    #[inline(never)]
    pub fn kv_bool(&mut self, comma: bool, k: &str, v: bool) {
        self.prefix(comma, k);
        self.bool(v);
    }

    #[inline]
    pub fn bool(&mut self, v: bool) {
        self.out.push_str(if v { "true" } else { "false" });
    }

    /// Encode a JSON string using `chars()` (zero `&str` slicing -> zero `slice_error_fail_rt` in WASM!).
    #[inline(never)]
    pub fn str(&mut self, s: &str) {
        self.out.push('"');
        for ch in s.chars() {
            match ch {
                '"' => self.out.push_str("\\\""),
                '\\' => self.out.push_str("\\\\"),
                '\n' => self.out.push_str("\\n"),
                '\r' => self.out.push_str("\\r"),
                '\t' => self.out.push_str("\\t"),
                '\u{08}' => self.out.push_str("\\b"),
                '\u{0c}' => self.out.push_str("\\f"),
                c if (c as u32) < 0x20 => {
                    let b = c as u8;
                    self.out.push_str("\\u00");
                    const HEX: &[u8; 16] = b"0123456789abcdef";
                    self.out.push(HEX[(b >> 4) as usize] as char);
                    self.out.push(HEX[(b & 0xf) as usize] as char);
                }
                c => self.out.push(c),
            }
        }
        self.out.push('"');
    }

    #[inline(never)]
    pub fn u64(&mut self, mut n: u64) {
        if n == 0 {
            self.out.push('0');
            return;
        }
        let mut buf = [0u8; 20];
        let mut i = 20;
        while n > 0 {
            i -= 1;
            buf[i] = b'0' + (n % 10) as u8;
            n /= 10;
        }
        for &b in &buf[i..] {
            self.out.push(b as char);
        }
    }

    #[inline(never)]
    pub fn i64(&mut self, n: i64) {
        if n < 0 {
            self.out.push('-');
            self.u64(n.wrapping_neg() as u64);
        } else {
            self.u64(n as u64);
        }
    }

    /// Deterministic compact finite float formatting (up to 6 decimals, or 8 for sub-milli values).
    #[inline(never)]
    pub fn f64(&mut self, v: f64) {
        if !v.is_finite() || v == 0.0 {
            self.out.push('0');
            return;
        }
        let neg = v < 0.0;
        let abs = if neg { -v } else { v };
        if abs >= 1e15 {
            if neg {
                self.out.push('-');
            }
            let mut m = abs;
            let mut exp: u64 = 0;
            while m >= 10.0 {
                m /= 10.0;
                exp += 1;
            }
            self.f64_fixed(m, 6);
            self.out.push_str("e+");
            self.u64(exp);
            return;
        }
        if abs < 1e-8 {
            self.out.push('0');
            return;
        }
        let decs: usize = if abs < 0.001 {
            8
        } else if abs < 1e12 {
            6
        } else {
            2
        };
        let scale = POW10[decs];
        let rounded = (abs * scale + 0.5) as u64;
        if rounded == 0 {
            self.out.push('0');
            return;
        }
        if neg {
            self.out.push('-');
        }
        self.emit_scaled(rounded, decs);
    }

    fn f64_fixed(&mut self, abs: f64, decs: usize) {
        let rounded = (abs * POW10[decs] + 0.5) as u64;
        self.emit_scaled(rounded, decs);
    }

    #[inline(never)]
    fn emit_scaled(&mut self, rounded: u64, decs: usize) {
        let scale_u = POW10[decs] as u64;
        self.u64(rounded / scale_u);
        let mut f = rounded % scale_u;
        if f != 0 {
            self.out.push('.');
            let mut buf = [b'0'; 8];
            let mut idx = decs;
            while idx > 0 {
                idx -= 1;
                buf[idx] = b'0' + (f % 10) as u8;
                f /= 10;
            }
            let mut end = decs;
            while end > 0 && buf[end - 1] == b'0' {
                end -= 1;
            }
            for &b in &buf[..end] {
                self.out.push(b as char);
            }
        }
    }

    pub fn into_string(self) -> String {
        self.out
    }
}

#[cfg(test)]
mod tests {
    use super::{normalize_epoch_sec, parse_timestamp_sec};

    #[test]
    fn normalize_epoch_sec_handles_i64_min() {
        assert_eq!(normalize_epoch_sec(i64::MIN), i64::MIN / 1_000_000);
        assert_eq!(normalize_epoch_sec(i64::MAX), i64::MAX / 1_000_000);
        assert_eq!(normalize_epoch_sec(1_766_000_000_123), 1_766_000_000);
        assert_eq!(normalize_epoch_sec(1_766_000_000_123_456), 1_766_000_000);
        assert_eq!(normalize_epoch_sec(-1_766_000_000_123), -1_766_000_000);
    }

    #[test]
    fn parse_timestamp_sec_rejects_extreme_floats() {
        assert_eq!(parse_timestamp_sec(b"-9223372036854775808"), None);
        assert_eq!(parse_timestamp_sec(b"-9223372036854775808.0"), None);
        assert_eq!(parse_timestamp_sec(b"9223372036854775808"), None);
        assert_eq!(parse_timestamp_sec(b"-1e30"), None);
        assert_eq!(parse_timestamp_sec(b"1e30"), None);
        assert_eq!(parse_timestamp_sec(b"-1e308"), None);
        assert_eq!(parse_timestamp_sec(b"1766000000.5"), Some(1_766_000_000));
        assert_eq!(parse_timestamp_sec(b"-86400.25"), Some(-86_400));
    }
}
