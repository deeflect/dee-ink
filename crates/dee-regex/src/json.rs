//! Compact zero-dependency JSON builder (no_std, zero UTF-8 re-encoding overhead).

use alloc::string::String;

#[inline]
pub fn safe_slice(s: &str, start: usize, end: usize) -> &str {
    s.get(start..end).unwrap_or("")
}

#[inline]
pub fn utf8_char_count(s: &str) -> usize {
    let mut n = 0usize;
    for &b in s.as_bytes() {
        if (b & 0xc0) != 0x80 {
            n += 1;
        }
    }
    n
}

#[inline]
pub fn find_bytes2(hay: &[u8], a: u8, b: u8) -> Option<usize> {
    let mut i = 0;
    while i + 1 < hay.len() {
        if hay[i] == a && hay[i + 1] == b {
            return Some(i);
        }
        i += 1;
    }
    None
}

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
    pub fn kv_bool(&mut self, comma: bool, k: &str, v: bool) {
        self.prefix(comma, k);
        self.bool_val(v);
    }

    #[inline(never)]
    pub fn kv_i32(&mut self, comma: bool, k: &str, v: i32) {
        self.prefix(comma, k);
        if v < 0 {
            self.out.push('-');
            push_u64_str(&mut self.out, v.unsigned_abs() as u64);
        } else {
            push_u64_str(&mut self.out, v as u64);
        }
    }

    #[inline(never)]
    pub fn kv_u32(&mut self, comma: bool, k: &str, v: u32) {
        self.prefix(comma, k);
        push_u64_str(&mut self.out, v as u64);
    }

    #[inline(never)]
    pub fn kv_u64(&mut self, comma: bool, k: &str, v: u64) {
        self.prefix(comma, k);
        push_u64_str(&mut self.out, v);
    }

    /// Byte-oriented JSON string escaper (valid UTF-8 bytes >= 0x80 pass through directly).
    #[inline(never)]
    pub fn str(&mut self, s: &str) {
        self.out.push('"');
        let bytes = s.as_bytes();
        let mut flush_from = 0usize;
        let mut i = 0usize;
        while i < bytes.len() {
            let b = bytes[i];
            if b < 0x20 || b == b'"' || b == b'\\' {
                if i > flush_from {
                    self.out.push_str(safe_slice(s, flush_from, i));
                }
                match b {
                    b'"' => self.out.push_str("\\\""),
                    b'\\' => self.out.push_str("\\\\"),
                    b'\n' => self.out.push_str("\\n"),
                    b'\r' => self.out.push_str("\\r"),
                    b'\t' => self.out.push_str("\\t"),
                    b'\x08' => self.out.push_str("\\b"),
                    b'\x0c' => self.out.push_str("\\f"),
                    c => {
                        let hex = b"0123456789abcdef";
                        self.out.push_str("\\u00");
                        self.out.push(hex[(c >> 4) as usize] as char);
                        self.out.push(hex[(c & 0xf) as usize] as char);
                    }
                }
                flush_from = i + 1;
            }
            i += 1;
        }
        if flush_from < bytes.len() {
            self.out.push_str(safe_slice(s, flush_from, bytes.len()));
        }
        self.out.push('"');
    }

    pub fn bool_val(&mut self, v: bool) {
        self.out.push_str(if v { "true" } else { "false" });
    }

    pub fn u64_val(&mut self, v: u64) {
        push_u64_str(&mut self.out, v);
    }

    #[inline]
    pub fn usize_val(&mut self, v: usize) {
        push_u64_str(&mut self.out, v as u64);
    }

    pub fn into_string(self) -> String {
        self.out
    }
}

#[inline(never)]
pub fn push_u64_str(out: &mut String, mut v: u64) {
    if v == 0 {
        out.push('0');
        return;
    }
    let mut buf = [0u8; 20];
    let mut i = 20;
    while v > 0 {
        i -= 1;
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
    }
    for &b in &buf[i..] {
        out.push(b as char);
    }
}

#[inline]
pub fn push_u32_str(out: &mut String, v: u32) {
    push_u64_str(out, v as u64);
}
